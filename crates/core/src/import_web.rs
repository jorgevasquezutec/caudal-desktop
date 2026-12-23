//! Trae las cuentas de la versión web de Caudal desde un respaldo de PostgreSQL
//! en texto (`pg_dump`, o `pg_restore -f -` sobre uno comprimido).
//!
//! Lee los bloques `COPY` por nombre de columna, así que sirve para respaldos de
//! cualquier época: lo que una versión antigua no tenía toma su valor normal.

use crate::dates::to_iso;
use crate::error::{Error, Result};
use crate::money::{Cents, FxRate, Percent};
use crate::{db::new_id, Db};
use chrono::{DateTime, NaiveDateTime, Utc};
use rusqlite::types::Value;
use std::collections::{BTreeMap, HashMap, HashSet};

type Row = HashMap<String, Option<String>>;

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Report {
    pub movements: usize,
    pub categories: usize,
    pub rules: usize,
    pub emails: usize,
    pub mailboxes: Vec<String>,
    /// Sus archivos estaban en el servidor: el respaldo solo trae la lista.
    pub missing_attachments: usize,
}

/// Los correos de las cuentas que trae el respaldo.
pub fn accounts(dump: &str) -> Result<Vec<String>> {
    let tables = parse(dump)?;
    Ok(tables.get("users").into_iter().flatten().filter_map(|u| u.get("email")?.clone()).collect())
}

/// Copia todo lo de `email` a una base sin movimientos. Todo o nada.
pub fn import(db: &Db, dump: &str, email: &str) -> Result<Report> {
    let tables = parse(dump)?;
    let user = tables
        .get("users")
        .into_iter()
        .flatten()
        .find(|u| text(u, "email").is_some_and(|e| e.eq_ignore_ascii_case(email.trim())))
        .ok_or_else(|| Error::invalid(format!("El respaldo no tiene ninguna cuenta con el correo {email}")))?;
    let used: bool = db.conn.query_row("select exists (select 1 from movements)", [], |r| r.get(0))?;
    if used {
        return Err(Error::invalid("Caudal ya tiene movimientos aquí. Importa en una carpeta de datos nueva"));
    }
    db.tx(|| {
        // Las tablas se apuntan entre sí: las referencias se revisan al final.
        db.conn.execute_batch("pragma defer_foreign_keys = on")?;
        Import { db, tables: &tables, user: need(user, "id")? }.run(user)
    })
}

// Lectura del respaldo ----------------------------------------------------------

fn parse(dump: &str) -> Result<BTreeMap<String, Vec<Row>>> {
    let mut tables = BTreeMap::new();
    let mut lines = dump.lines();
    while let Some(line) = lines.next() {
        let Some(head) = line.strip_prefix("COPY ").and_then(|l| l.strip_suffix(" FROM stdin;")) else { continue };
        let (name, columns) = head.split_once(" (").ok_or_else(|| Error::invalid("El respaldo no se entiende"))?;
        let name = name.rsplit('.').next().unwrap_or(name).trim_matches('"').to_owned();
        let columns: Vec<&str> = columns.trim_end_matches(')').split(", ").map(|c| c.trim_matches('"')).collect();
        let mut rows = vec![];
        loop {
            let line = lines.next().ok_or_else(|| Error::invalid("El respaldo está cortado"))?;
            if line == "\\." {
                break;
            }
            let values: Vec<_> = line.split('\t').map(unescape).collect();
            if values.len() != columns.len() {
                return Err(Error::invalid(format!("Una fila de «{name}» no se entiende")));
            }
            rows.push(columns.iter().map(|c| (*c).to_owned()).zip(values).collect());
        }
        tables.insert(name, rows);
    }
    if !tables.contains_key("movements") {
        return Err(Error::invalid("Esto no parece un respaldo de Caudal web en texto"));
    }
    Ok(tables)
}

fn unescape(raw: &str) -> Option<String> {
    if raw == "\\N" {
        return None;
    }
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars();
    while let Some(c) = chars.next() {
        match (c, c == '\\') {
            (_, false) => out.push(c),
            _ => match chars.next() {
                Some('n') => out.push('\n'),
                Some('t') => out.push('\t'),
                Some('r') => out.push('\r'),
                Some('b') => out.push('\u{8}'),
                Some('f') => out.push('\u{c}'),
                Some('v') => out.push('\u{b}'),
                Some(other) => out.push(other),
                None => {}
            },
        }
    }
    Some(out)
}

/// `{a,"b, c",NULL}`
fn array(raw: &str) -> Vec<String> {
    let inner = raw.trim().trim_start_matches('{').trim_end_matches('}');
    let (mut out, mut item, mut quoted, mut was_quoted) = (vec![], String::new(), false, false);
    let mut chars = inner.chars();
    let mut push = |item: &mut String, was_quoted: &mut bool| {
        if *was_quoted || !(item.is_empty() || item.as_str() == "NULL") {
            out.push(std::mem::take(item));
        }
        item.clear();
        *was_quoted = false;
    };
    while let Some(c) = chars.next() {
        match c {
            '"' => {
                quoted = !quoted;
                was_quoted = true;
            }
            '\\' => item.extend(chars.next()),
            ',' if !quoted => push(&mut item, &mut was_quoted),
            c => item.push(c),
        }
    }
    push(&mut item, &mut was_quoted);
    out
}

fn text(row: &Row, column: &str) -> Option<String> {
    row.get(column)?.clone()
}
fn need(row: &Row, column: &str) -> Result<String> {
    text(row, column).ok_or_else(|| Error::invalid(format!("Al respaldo le falta «{column}»")))
}
fn bad(what: &str, value: &str) -> Error {
    Error::invalid(format!("{what} no válido en el respaldo: {value}"))
}

/// "2026-07-14 04:41:00.123+00" -> el formato de Caudal.
fn instant(raw: &str) -> Result<String> {
    let parsed = DateTime::parse_from_str(raw, "%Y-%m-%d %H:%M:%S%.f%#z").map(|d| d.with_timezone(&Utc));
    let utc = parsed.or_else(|_| NaiveDateTime::parse_from_str(raw, "%Y-%m-%d %H:%M:%S%.f").map(|d| d.and_utc()));
    utc.map(to_iso).map_err(|_| bad("Fecha", raw))
}

/// Cómo se guarda cada columna del respaldo en Caudal.
#[derive(Clone, Copy)]
enum As {
    Text,
    Instant,
    Money,
    Rate,
    Percent,
    Flag,
    Number,
    List,
}

fn convert(raw: &str, how: As) -> Result<Value> {
    Ok(match how {
        As::Text => Value::Text(raw.to_owned()),
        As::Instant => Value::Text(instant(raw)?),
        As::Money => Value::Integer(Cents::parse(raw).ok_or_else(|| bad("Monto", raw))?.0),
        As::Rate => Value::Integer(FxRate::parse(raw).ok_or_else(|| bad("Tipo de cambio", raw))?.0),
        As::Percent => Value::Integer(Percent::parse(raw).ok_or_else(|| bad("Porcentaje", raw))?.0),
        As::Flag => Value::Integer(i64::from(raw == "t")),
        As::Number => Value::Integer(raw.parse().map_err(|_| bad("Número", raw))?),
        As::List => Value::Text(serde_json::to_string(&array(raw))?),
    })
}

// Escritura -----------------------------------------------------------------------

/// (columna del respaldo, columna de Caudal, cómo se convierte)
type Map = &'static [(&'static str, &'static str, As)];

const RECURRING: Map = &[
    ("id", "id", As::Text), ("kind", "kind", As::Text), ("amount", "amount", As::Money), ("currency", "currency", As::Text),
    ("counterparty", "counterparty", As::Text), ("note", "note", As::Text), ("category_id", "category_id", As::Text),
    ("day_of_month", "day_of_month", As::Number), ("start_period", "start_period", As::Text),
    ("end_period", "end_period", As::Text), ("ended_at", "ended_at", As::Instant), ("created_at", "created_at", As::Instant),
    ("updated_at", "updated_at", As::Instant),
];
const MOVEMENTS: Map = &[
    ("id", "id", As::Text), ("kind", "kind", As::Text), ("amount", "amount", As::Money), ("currency", "currency", As::Text),
    ("source", "source", As::Text), ("provider", "provider", As::Text), ("counterparty", "counterparty", As::Text),
    ("note", "note", As::Text), ("category_id", "category_id", As::Text), ("occurred_at", "occurred_at", As::Instant),
    ("created_at", "created_at", As::Instant), ("reviewed_at", "reviewed_at", As::Instant),
    ("excluded_at", "excluded_at", As::Instant), ("excluded_reason", "excluded_reason", As::Text),
    ("reincluded_at", "reincluded_at", As::Instant), ("fx_rate_pen", "fx_rate", As::Rate),
    ("fx_rate_date", "fx_rate_date", As::Text), ("fx_rate_source", "fx_rate_source", As::Text),
    ("recurring_movement_id", "recurring_id", As::Text), ("recurring_period", "recurring_period", As::Text),
    ("transfer_of", "transfer_of", As::Text),
];
const RATES: Map = &[
    ("rate_date", "rate_date", As::Text), ("source", "source", As::Text), ("buy", "buy", As::Rate), ("sell", "sell", As::Rate),
    ("fetched_at", "fetched_at", As::Instant),
];
const IGNORED_EMAILS: Map = &[
    ("id", "id", As::Text), ("from_domain", "from_domain", As::Text), ("subject_contains", "subject_contains", As::Text),
    ("note", "note", As::Text), ("created_at", "created_at", As::Instant),
];
const MERCHANTS: Map =
    &[("merchant", "merchant", As::Text), ("concept", "concept", As::Text), ("created_at", "created_at", As::Instant)];
const TAX_PAYMENTS: Map = &[
    ("period", "period", As::Text), ("amount", "amount", As::Money), ("paid_on", "paid_on", As::Text),
    ("source", "source", As::Text), ("sunat_reference", "sunat_reference", As::Text), ("formulario", "formulario", As::Text),
    ("tributo", "tributo", As::Text), ("verified_at", "verified_at", As::Instant), ("sunat_parts", "sunat_parts", As::Text),
    ("created_at", "created_at", As::Instant),
];
const SUSPENSIONS: Map =
    &[("year", "year", As::Number), ("granted_on", "granted_on", As::Text), ("updated_at", "updated_at", As::Instant)];
const RECEIPTS: Map = &[
    ("id", "id", As::Text), ("serie_numero", "serie_numero", As::Text), ("issued_on", "issued_on", As::Text),
    ("status", "status", As::Text), ("cancelled", "cancelled", As::Flag), ("client_doc_type", "client_doc_type", As::Text),
    ("client_doc_number", "client_doc_number", As::Text), ("client_name", "client_name", As::Text),
    ("currency", "currency", As::Text), ("gross_amount", "gross_amount", As::Money),
    ("income_tax_withheld", "income_tax_withheld", As::Money), ("net_amount", "net_amount", As::Money),
    ("raw", "raw", As::Text), ("movement_id", "movement_id", As::Text), ("movement_created", "movement_created", As::Flag),
    ("first_seen_at", "first_seen_at", As::Instant), ("updated_at", "updated_at", As::Instant),
];
const DRAFTS: Map = &[
    ("id", "id", As::Text), ("movement_id", "movement_id", As::Text), ("client_doc_type", "client_doc_type", As::Text),
    ("client_doc_number", "client_doc_number", As::Text), ("client_name", "client_name", As::Text),
    ("description", "description", As::Text), ("gross_amount", "gross_amount", As::Money),
    ("withholding", "withholding", As::Flag), ("status", "status", As::Text), ("serie_numero", "serie_numero", As::Text),
    ("created_at", "created_at", As::Instant), ("updated_at", "updated_at", As::Instant),
];
const ALLOCATIONS: Map = &[
    ("id", "id", As::Text), ("name", "name", As::Text), ("percent", "percent", As::Percent), ("enabled", "enabled", As::Flag),
    ("starts_on", "starts_on", As::Text), ("income_scope", "income_scope", As::Text),
    ("rh_tax_first", "rh_tax_first", As::Flag), ("rh_tax_percent", "rh_tax_percent", As::Percent),
    ("excluded_income_category_ids", "excluded_income_category_ids", As::List),
    ("payment_category_ids", "payment_category_ids", As::List),
    ("payment_counterparty_patterns", "payment_counterparty_patterns", As::List),
    ("receipt_concepts", "receipt_concepts", As::List), ("count_sunat_payments", "count_sunat_payments", As::Flag),
    ("sort_order", "sort_order", As::Number), ("created_at", "created_at", As::Instant),
    ("updated_at", "updated_at", As::Instant),
];
const MARKS: Map = &[
    ("allocation_id", "allocation_id", As::Text), ("period", "period", As::Text), ("currency", "currency", As::Text),
    ("amount", "amount", As::Money), ("note", "note", As::Text), ("created_at", "created_at", As::Instant),
];
const DONATIONS: Map = &[
    ("id", "id", As::Text), ("issuer", "issuer", As::Text), ("receipt_number", "receipt_number", As::Text),
    ("received_on", "received_on", As::Text), ("currency", "currency", As::Text), ("total", "total", As::Money),
    ("lines", "lines", As::Text), ("linked_movement_id", "linked_movement_id", As::Text),
    ("created_at", "created_at", As::Instant),
];
const RECEIVABLES: Map = &[
    ("id", "id", As::Text), ("counterparty", "counterparty", As::Text), ("description", "description", As::Text),
    ("currency", "currency", As::Text), ("category_id", "category_id", As::Text), ("rhe_draft_id", "rhe_draft_id", As::Text),
    ("rhe_receipt_id", "rhe_receipt_id", As::Text), ("created_at", "created_at", As::Instant),
    ("closed_at", "closed_at", As::Instant), ("updated_at", "updated_at", As::Instant),
];
const INSTALLMENTS: Map = &[
    ("id", "id", As::Text), ("receivable_id", "receivable_id", As::Text), ("position", "position", As::Number),
    ("due_on", "due_on", As::Text), ("amount", "amount", As::Money), ("promised_on", "promised_on", As::Text),
];
const RECEIVED: Map = &[
    ("id", "id", As::Text), ("receivable_id", "receivable_id", As::Text), ("movement_id", "movement_id", As::Text),
    ("amount", "amount", As::Money), ("created_at", "created_at", As::Instant),
];
const PEOPLE: Map = &[
    ("id", "id", As::Text), ("alias_key", "alias_key", As::Text), ("person_key", "person_key", As::Text),
    ("kind", "kind", As::Text), ("created_at", "created_at", As::Instant),
];
const TAGS: Map = &[("id", "id", As::Text), ("name", "name", As::Text), ("created_at", "created_at", As::Instant)];
const MOVEMENT_TAGS: Map = &[("movement_id", "movement_id", As::Text), ("tag_id", "tag_id", As::Text)];

struct Import<'a> {
    db: &'a Db,
    tables: &'a BTreeMap<String, Vec<Row>>,
    user: String,
}

impl Import<'_> {
    fn all(&self, table: &str) -> impl Iterator<Item = &Row> {
        self.tables.get(table).into_iter().flatten()
    }
    /// Las filas de esta cuenta.
    fn own(&self, table: &str) -> impl Iterator<Item = &Row> {
        self.all(table).filter(|r| r.get("user_id").is_some_and(|u| u.as_deref() == Some(&self.user)))
    }
    /// Las de una tabla sin dueño, a través de la fila a la que pertenecen.
    fn under<'s>(&'s self, table: &str, column: &'s str, parents: &str) -> impl Iterator<Item = &'s Row> {
        let ids: HashSet<String> = self.own(parents).filter_map(|r| text(r, "id")).collect();
        self.all(table).filter(move |r| r.get(column).and_then(Option::as_ref).is_some_and(|id| ids.contains(id)))
    }

    fn insert(&self, table: &str, values: &[(&str, Value)]) -> Result<()> {
        // Los nombres salen de este archivo, nunca del respaldo.
        let names: Vec<&str> = values.iter().map(|(c, _)| *c).collect();
        let marks = vec!["?"; values.len()].join(", ");
        let sql = format!("insert into {table} ({}) values ({marks})", names.join(", "));
        self.db
            .conn
            .prepare_cached(&sql)?
            .execute(rusqlite::params_from_iter(values.iter().map(|(_, v)| v)))
            .map_err(|e| Error::invalid(format!("No se pudo importar «{table}»: {e}")))?;
        Ok(())
    }

    /// Solo lo que la fila trae: lo que falta toma el valor por defecto.
    fn map(&self, row: &Row, map: Map) -> Result<Vec<(&'static str, Value)>> {
        let mut out = vec![];
        for (from, to, how) in map {
            if let Some(Some(raw)) = row.get(*from) {
                out.push((*to, convert(raw, *how)?));
            }
        }
        Ok(out)
    }

    fn copy<'r>(&self, rows: impl Iterator<Item = &'r Row>, table: &str, map: Map) -> Result<usize> {
        let mut n = 0;
        for row in rows {
            self.insert(table, &self.map(row, map)?)?;
            n += 1;
        }
        Ok(n)
    }

    fn run(&self, user: &Row) -> Result<Report> {
        let mut report = Report { categories: self.categories()?, ..Default::default() };
        self.copy(self.own("tags"), "tags", TAGS)?;
        report.rules = self.rules()?;
        self.copy(self.own("recurring_movements"), "recurring", RECURRING)?;
        self.copy(self.all("exchange_rates"), "exchange_rates", RATES)?;
        for row in self.all("tax_parameters") {
            let year = convert(&need(row, "year")?, As::Number)?;
            self.db.conn.execute("delete from tax_parameters where year = ?1", [&year])?;
            self.insert("tax_parameters", &[("year", year), ("uit_value", convert(&need(row, "uit_value")?, As::Money)?)])?;
        }
        report.mailboxes = self.mailboxes()?;
        let documents = self.emails()?;
        report.emails = documents.len();
        report.movements = self.movements(&documents)?;

        self.copy(self.under("movement_tags", "movement_id", "movements"), "movement_tags", MOVEMENT_TAGS)?;
        self.copy(self.all("email_ignore_rules"), "email_ignore_rules", IGNORED_EMAILS)?;
        self.copy(self.own("merchant_deduction_concepts"), "merchant_deductions", MERCHANTS)?;
        self.copy(self.own("tax_payments"), "tax_payments", TAX_PAYMENTS)?;
        self.copy(self.own("tax_suspensions"), "tax_suspensions", SUSPENSIONS)?;
        self.copy(self.own("rhe_receipts"), "rhe_receipts", RECEIPTS)?;
        self.copy(self.own("rhe_drafts"), "rhe_drafts", DRAFTS)?;
        self.copy(self.own("allocations"), "allocations", ALLOCATIONS)?;
        self.copy(self.under("allocation_marks", "allocation_id", "allocations"), "allocation_marks", MARKS)?;
        for row in self.own("donation_receipts") {
            let mut values = self.map(row, DONATIONS)?;
            if let Some(id) = text(row, "gmail_message_id").and_then(|m| documents.get(&m).cloned()) {
                values.push(("document_id", Value::Text(id)));
            }
            self.insert("donation_receipts", &values)?;
        }
        self.copy(self.own("receivables"), "receivables", RECEIVABLES)?;
        let parent = |table| self.under(table, "receivable_id", "receivables");
        self.copy(parent("receivable_installments"), "receivable_installments", INSTALLMENTS)?;
        self.copy(parent("receivable_payments"), "receivable_payments", RECEIVED)?;
        self.copy(self.own("person_links"), "person_links", PEOPLE)?;

        if let Some(ruc) = self.own("tax_profiles").next().and_then(|r| text(r, "ruc")) {
            crate::services::taxes::set_ruc(self.db, &ruc)?;
        }
        if let Some(names) = text(user, "own_names") {
            self.db.set_setting("own_names", &array(&names))?;
        }
        if let Some(raw) = text(user, "own_transfer_destinations") {
            let destinations: BTreeMap<String, String> = serde_json::from_str(&raw)?;
            self.db.set_setting("own_transfer_destinations", &destinations)?;
        }
        report.missing_attachments = self.own("movement_attachments").count();
        self.check_references()?;
        Ok(report)
    }

    /// SQLite también lo revisa al guardar, pero sin decir qué tabla falla.
    fn check_references(&self) -> Result<()> {
        let mut st = self.db.conn.prepare("select \"table\", parent, count(*) from pragma_foreign_key_check group by 1, 2")?;
        let broken = st
            .query_map([], |r| Ok(format!("{} de {} sin {}", r.get::<_, i64>(2)?, r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        if !broken.is_empty() {
            return Err(Error::invalid(format!("Al respaldo le faltan datos relacionados: {}", broken.join(", "))));
        }
        Ok(())
    }

    /// Reemplazan a las que Caudal pone al empezar. En la web, las que venían de
    /// fábrica no tienen dueño: las comparten todas las cuentas.
    fn categories(&self) -> Result<usize> {
        self.db.conn.execute("delete from categories", [])?;
        let concepts: HashMap<String, String> = self
            .own("category_deduction_concepts")
            .filter_map(|r| Some((text(r, "category_id")?, text(r, "concept")?)))
            .collect();
        let shared = self.all("categories").filter(|r| text(r, "user_id").is_none());
        let mut taken = HashSet::new();
        for row in shared.chain(self.own("categories")) {
            let (id, original, kind) = (need(row, "id")?, need(row, "name")?, need(row, "kind")?);
            // La web permitía dos con el mismo nombre; aquí no se podrían distinguir.
            let mut name = original.clone();
            let mut copy = 2;
            while !taken.insert((kind.clone(), name.to_lowercase())) {
                name = format!("{original} ({copy})");
                copy += 1;
            }
            let mut values = vec![
                ("name", Value::Text(name)),
                ("kind", Value::Text(kind)),
                ("is_default", Value::Integer(i64::from(text(row, "user_id").is_none()))),
                ("created_at", Value::Text(instant(&need(row, "created_at")?)?)),
            ];
            if let Some(concept) = concepts.get(&id) {
                values.push(("deduction_concept", Value::Text(concept.clone())));
            }
            values.push(("id", Value::Text(id)));
            self.insert("categories", &values)?;
        }
        Ok(taken.len())
    }

    fn rules(&self) -> Result<usize> {
        const RULES: Map = &[
            ("id", "id", As::Text), ("keyword", "keyword", As::Text), ("category_id", "category_id", As::Text),
            ("tag_ids", "tag_ids", As::List), ("created_at", "created_at", As::Instant),
        ];
        self.copy(self.own("categorization_rules"), "rules", RULES)
    }

    /// Los permisos no viajan: cada buzón queda listo para volver a conectarse, y
    /// seguirá desde donde iba.
    fn mailboxes(&self) -> Result<Vec<String>> {
        const MAILBOXES: Map = &[
            ("id", "id", As::Text), ("email", "email", As::Text), ("created_at", "created_at", As::Instant),
            ("last_sync_at", "last_sync_at", As::Instant), ("synced_through", "synced_through", As::Instant),
        ];
        let mut out = vec![];
        for row in self.own("gmail_connections") {
            let email = need(row, "email")?.to_lowercase();
            let mut values = self.map(row, MAILBOXES)?;
            values.retain(|(c, _)| *c != "email");
            values.push(("email", Value::Text(email.clone())));
            values.push(("provider", Value::Text(provider(row))));
            values.push(("needs_reauth_at", Value::Text(self.db.now_iso())));
            values.push(("last_sync_error", Value::Text("Vuelve a conectarlo en esta computadora".into())));
            self.insert("mailboxes", &values)?;
            out.push(email);
        }
        Ok(out)
    }

    /// Los correos ya leídos, para no traerlos de nuevo al reconectar. Devuelve
    /// en qué documento quedó cada uno. Los que nadie entendió no se registran:
    /// si vuelven a llegar, esta vez los puede leer el agente.
    fn emails(&self) -> Result<HashMap<String, String>> {
        let boxes: Vec<(String, String)> = self
            .own("gmail_connections")
            .filter_map(|r| Some((provider(r), text(r, "email")?.to_lowercase())))
            .collect();
        let mut out = HashMap::new();
        for row in self.own("processed_emails") {
            let status = match text(row, "outcome").as_deref() {
                Some("ignored") => "ignored",
                Some("movement_created") | None => "done",
                _ => continue,
            };
            let message = need(row, "gmail_message_id")?;
            // Gmail numera en hexadecimal; los ids de Outlook son mucho más largos.
            let gmail = message.len() <= 20 && message.chars().all(|c| c.is_ascii_hexdigit());
            let of_provider = boxes.iter().filter(|(p, _)| (p == "gmail") == gmail);
            // El respaldo no dice de qué buzón era: vale para cualquiera.
            let mut external: Vec<String> = of_provider.map(|(p, email)| format!("{p}:{email}:{message}")).collect();
            if external.is_empty() {
                external.push(format!("importado:{message}"));
            }
            let received = instant(&need(row, "processed_at")?)?;
            for (i, external) in external.into_iter().enumerate() {
                let id = new_id();
                let mut values = vec![
                    ("id", Value::Text(id.clone())),
                    ("source", Value::Text("email".into())),
                    ("external_id", Value::Text(external)),
                    ("content_type", Value::Text("text/html".into())),
                    ("received_at", Value::Text(received.clone())),
                    ("status", Value::Text(status.into())),
                    ("created_at", Value::Text(received.clone())),
                ];
                for (from, to) in [("from_domain", "sender"), ("subject", "subject"), ("matched_by", "matched_by")] {
                    values.extend(text(row, from).map(|v| (to, Value::Text(v))));
                }
                self.insert("documents", &values)?;
                if i == 0 {
                    out.insert(message.clone(), id);
                }
            }
        }
        Ok(out)
    }

    fn movements(&self, documents: &HashMap<String, String>) -> Result<usize> {
        let mut n = 0;
        for row in self.own("movements") {
            let mut values = self.map(row, MOVEMENTS)?;
            // Un respaldo anterior a "Por revisar": todo lo viejo cuenta como visto.
            if !row.contains_key("reviewed_at") {
                values.push(("reviewed_at", Value::Text(instant(&need(row, "created_at")?)?)));
            }
            let position = text(row, "statement_row").map(|r| convert(&r, As::Number)).transpose()?;
            if let Some(reference) = text(row, "statement_ref") {
                values.push(("statement_ref", Value::Text(reference)));
                values.extend(position.map(|p| ("statement_row", p)));
            } else if let Some(id) = text(row, "gmail_message_id").and_then(|m| documents.get(&m)) {
                values.push(("document_id", Value::Text(id.clone())));
                values.extend(position.map(|p| ("document_row", p)));
            }
            self.insert("movements", &values)?;
            n += 1;
        }
        Ok(n)
    }
}

fn provider(row: &Row) -> String {
    text(row, "provider").unwrap_or_else(|| "gmail".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::services::movements::{self, Filter};
    use crate::services::{allocations, categories, documents, mailboxes, receivables, rules, taxes};

    const ME: &str = "11111111-0000-0000-0000-000000000001";
    const OTHER: &str = "11111111-0000-0000-0000-000000000002";

    /// Un respaldo inventado: `(tabla, columnas, filas)`.
    fn dump(tables: &[(&str, &str, &[String])]) -> String {
        let mut out = String::from("SET client_encoding = 'UTF8';\n\n");
        for (name, columns, rows) in tables {
            out += &format!("COPY public.{name} ({columns}) FROM stdin;\n");
            rows.iter().for_each(|r| out += &format!("{r}\n"));
            out += "\\.\n\n";
        }
        out
    }
    fn users(extra: &str, values: &str) -> (String, Vec<String>) {
        (format!("id, email{extra}"), vec![format!("{ME}\tAna@example.com{values}"), format!("{OTHER}\tluis@example.com{values}")])
    }
    const WHEN: &str = "2026-05-10 15:00:00.5+00";

    fn old() -> String {
        let (columns, rows) = users("", "");
        dump(&[
            ("users", &columns, &rows),
            ("categories", "id, user_id, name, kind, created_at", &[
                format!("c1\t\\N\tComida\texpense\t{WHEN}"),
                format!("c2\t{ME}\tMascotas\texpense\t{WHEN}"),
                format!("c4\t{ME}\tcomida\texpense\t{WHEN}"),
                format!("c3\t{OTHER}\tComida\texpense\t{WHEN}"),
            ]),
            ("categorization_rules", "id, user_id, keyword, category_id, created_at", &[format!("r1\t{ME}\tbodega\tc1\t{WHEN}")]),
            ("gmail_connections", "id, user_id, email, refresh_token, created_at, last_sync_at, synced_through, provider", &[
                format!("g1\t{ME}\tana@example.com\tSECRETO\t{WHEN}\t\\N\t{WHEN}\tgmail"),
            ]),
            ("processed_emails", "id, user_id, gmail_message_id, processed_at, outcome, from_domain, subject, matched_by", &[
                format!("p1\t{ME}\t19c0ffee\t{WHEN}\tmovement_created\tbanco.pe\tCompra\tbcp"),
                format!("p2\t{ME}\t19c0ffef\t{WHEN}\tno_parser\tbanco.pe\tRaro\t\\N"),
                format!("p3\t{ME}\t19c0fff0\t{WHEN}\tignored\tbanco.pe\tPromo\tpromo"),
            ]),
            ("movements", "id, user_id, kind, amount, currency, source, provider, counterparty, note, category_id, occurred_at, created_at, gmail_message_id, statement_row", &[
                format!("m1\t{ME}\texpense\t12.50\tPEN\temail\tBCP\tBodega\\tNorte\t\\N\tc1\t{WHEN}\t{WHEN}\t19c0ffee\t0"),
                format!("m2\t{ME}\tincome\t1000.00\tUSD\tmanual\t\\N\t\\N\tuno\\ndos\t\\N\t2026-06-01 03:00:00+00\t{WHEN}\t\\N\t0"),
                format!("m3\t{OTHER}\texpense\t9.00\tPEN\tmanual\t\\N\tAjeno\t\\N\tc3\t{WHEN}\t{WHEN}\t\\N\t0"),
            ]),
        ])
    }

    #[test]
    fn trae_solo_lo_de_esa_cuenta_de_un_respaldo_antiguo() {
        let db = Db::in_memory().unwrap();
        assert_eq!(accounts(&old()).unwrap(), ["Ana@example.com", "luis@example.com"]);
        let report = import(&db, &old(), "ana@example.com").unwrap();
        assert_eq!((report.movements, report.categories, report.rules, report.emails), (2, 3, 1, 2));
        assert_eq!(report.mailboxes, ["ana@example.com"]);

        let list = movements::list(&db, &Filter::default()).unwrap();
        assert_eq!(list.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(), ["m2", "m1"]);
        assert_eq!((list[1].amount, list[1].counterparty.as_deref()), (Cents(1250), Some("Bodega\tNorte")));
        assert_eq!(list[0].note.as_deref(), Some("uno\ndos"));
        assert!(list.iter().all(|m| m.reviewed), "lo antiguo no llena «Por revisar»");
        let names: Vec<_> = categories::list(&db).unwrap().into_iter().map(|c| (c.name, c.is_default)).collect();
        let named = |name: &str, default| (name.to_owned(), default);
        assert_eq!(names, [named("Comida", true), named("comida (2)", false), named("Mascotas", false)]);
        assert_eq!(rules::list(&db).unwrap().len(), 1);
    }

    #[test]
    fn al_reconectar_no_se_repiten_los_correos_leidos() {
        let db = Db::in_memory().unwrap();
        import(&db, &old(), "ana@example.com").unwrap();
        let mailbox = &mailboxes::list(&db).unwrap()[0];
        assert!(mailbox.needs_reconnect && mailbox.synced_through.is_some());
        let ids: Vec<_> = ["19c0ffee", "19c0ffef", "19c0fff0"].iter().map(|m| mailbox.external_id(m)).collect();
        let known = documents::known_ids(&db, &ids).unwrap();
        // El que nadie entendió sí vuelve: ahora puede leerlo el agente.
        assert_eq!((known.contains(&ids[0]), known.contains(&ids[1]), known.contains(&ids[2])), (true, false, true));
        let text: String = db.conn.query_row("select group_concat(quote(m.email) || quote(m.last_sync_error)) from mailboxes m", [], |r| r.get(0)).unwrap();
        assert!(!text.contains("SECRETO"));
    }

    #[test]
    fn un_respaldo_actual_trae_tambien_apartados_impuestos_y_por_cobrar() {
        let (columns, rows) = users(
            ", own_names, own_transfer_destinations",
            "\t{\"Ana Torres\",\"Torres, Ana\"}\t{\"BCP\": \"Interbank\"}",
        );
        let web = dump(&[
            ("users", &columns, &rows),
            ("categories", "id, user_id, name, kind, created_at", &[format!("c1\t{ME}\tDiezmo\texpense\t{WHEN}")]),
            ("movements", "id, user_id, kind, amount, currency, source, counterparty, occurred_at, created_at, reviewed_at, excluded_at, excluded_reason, fx_rate_pen, fx_rate_date, fx_rate_source, statement_ref, statement_row, transfer_of", &[
                // El espejo llega antes que su origen.
                format!("m2\t{ME}\tincome\t50.00\tPEN\tmanual\tDesde tu BCP\t{WHEN}\t{WHEN}\t\\N\t{WHEN}\town_transfer\t\\N\t\\N\t\\N\t\\N\t0\tm1"),
                format!("m1\t{ME}\texpense\t50.00\tPEN\tstatement\tAna Torres\t{WHEN}\t{WHEN}\t{WHEN}\t{WHEN}\town_transfer\t\\N\t\\N\t\\N\tbcp:1:2026-05-31\t3\t\\N"),
                format!("m3\t{ME}\tincome\t100.00\tUSD\tmanual\tCliente\t{WHEN}\t{WHEN}\t{WHEN}\t\\N\t\\N\t3.7450\t2026-05-10\tsunat\t\\N\t0\t\\N"),
            ]),
            ("tax_profiles", "user_id, ruc, updated_at", &[format!("{ME}\t10123456783\t{WHEN}")]),
            ("tax_parameters", "year, uit_value", &["2026\t5500.00".into()]),
            ("allocations", "id, user_id, name, percent, enabled, starts_on, income_scope, rh_tax_first, rh_tax_percent, excluded_income_category_ids, payment_category_ids, payment_counterparty_patterns, receipt_concepts, count_sunat_payments, sort_order, created_at, updated_at", &[
                format!("a1\t{ME}\tDiezmo\t10.00\tt\t2026-01\tall\tf\t8.00\t{{}}\t{{c1}}\t{{iglesia,\"la, otra\"}}\t{{}}\tf\t0\t{WHEN}\t{WHEN}"),
            ]),
            ("allocation_marks", "allocation_id, period, currency, amount, note, created_at", &[format!("a1\t2026-05\tPEN\t5.00\t\\N\t{WHEN}")]),
            ("receivables", "id, user_id, counterparty, description, currency, category_id, rhe_draft_id, rhe_receipt_id, created_at, closed_at, updated_at", &[
                format!("x1\t{ME}\tCliente\t\\N\tUSD\t\\N\t\\N\t\\N\t{WHEN}\t\\N\t{WHEN}"),
            ]),
            ("receivable_installments", "id, receivable_id, position, due_on, amount, promised_on", &["i1\tx1\t0\t2026-05-30\t300.00\t\\N".into()]),
            ("receivable_payments", "id, receivable_id, movement_id, amount, created_at", &[format!("y1\tx1\tm3\t100.00\t{WHEN}")]),
            ("movement_attachments", "id, user_id, movement_id, storage_key, filename, content_type, size_bytes, created_at", &[format!("z1\t{ME}\tm3\tk\tf.pdf\tapplication/pdf\t10\t{WHEN}")]),
        ]);
        let db = Db::in_memory().unwrap();
        let report = import(&db, &web, "ana@example.com").unwrap();
        assert_eq!((report.movements, report.missing_attachments), (3, 1));

        let get = |id| movements::get(&db, id).unwrap();
        assert_eq!((get("m2").transfer_of.as_deref(), get("m2").reviewed, get("m2").excluded), (Some("m1"), false, true));
        assert_eq!(get("m3").fx_rate, Some(FxRate(37_450)));
        let a = &allocations::list(&db).unwrap()[0];
        assert_eq!((a.percent, a.payment_counterparty_patterns.clone()), (Percent(1000), vec!["iglesia".to_owned(), "la, otra".to_owned()]));
        assert_eq!(receivables::list(&db).unwrap()[0].remaining, Cents(20_000));
        assert_eq!(taxes::ruc(&db).unwrap().as_deref(), Some("10123456783"));
        assert_eq!(crate::services::exclusion::own_names(&db).unwrap(), ["Ana Torres", "Torres, Ana"]);
        assert_eq!(crate::services::exclusion::destinations(&db).unwrap()["BCP"], "Interbank");
    }

    #[test]
    fn no_pisa_una_base_en_uso_ni_deja_nada_a_medias() {
        let db = Db::in_memory().unwrap();
        let before = categories::list(&db).unwrap();
        let broken = old().replace("\t12.50\t", "\tdoce\t");
        assert!(import(&db, &broken, "ana@example.com").unwrap_err().to_string().contains("doce"));
        assert_eq!(categories::list(&db).unwrap(), before);
        let orphan = old().replace("\tuno\\ndos\t\\N\t", "\tuno\tc9\t");
        assert!(import(&db, &orphan, "ana@example.com").unwrap_err().to_string().contains("1 de movements sin categories"));
        assert!(import(&db, &old(), "nadie@example.com").is_err());
        assert!(import(&db, "hola", "ana@example.com").is_err());
        assert!(import(&db, &old().replacen("\\.\n", "", 9), "ana@example.com").is_err());
        import(&db, &old(), "ana@example.com").unwrap();
        assert!(import(&db, &old(), "ana@example.com").unwrap_err().to_string().contains("ya tiene movimientos"));
    }

    #[test]
    fn listas_de_postgres() {
        assert_eq!(array("{}"), Vec::<String>::new());
        assert_eq!(array(r#"{a,"b, \"c\"",NULL,"NULL",""}"#), ["a", "b, \"c\"", "NULL", ""]);
    }
}
