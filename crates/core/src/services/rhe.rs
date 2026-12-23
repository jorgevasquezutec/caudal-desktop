//! Recibos por honorarios: los emitidos (traídos de SUNAT) y los que faltan emitir.
//!
//! Caudal nunca entra a SUNAT ni pide la Clave SOL: el usuario, o su agente, pega
//! la consulta de su propia sesión y `rhe_table` la lee.

use crate::dates::{lima_date, lima_noon};
use crate::db::new_id;
use crate::error::{Error, Result};
use crate::models::{date_column, instant_column, json_column, text_enum, MovementKind};
use crate::money::{Cents, Currency, Percent};
use crate::services::movements::{self, NewMovement};
use crate::services::rhe_table::{parse_receipts, SunatReceipt};
use crate::services::{categories, receivables, rules};
use crate::text::{clean, fold};
use crate::Db;
use chrono::{DateTime, NaiveDate, Utc};
use regex::Regex;
use rusqlite::{params, OptionalExtension, Row};
use serde::{Deserialize, Serialize};
use std::sync::LazyLock;

/// Cuánto antes o después de emitir el recibo puede haber llegado su pago. Los
/// clientes suelen pagar tarde, casi nunca antes.
const PAID_DAYS_BEFORE: i64 = 7;
const PAID_DAYS_AFTER: i64 = 45;
/// Un recibo más nuevo que esto y sin ingreso todavía no se ha cobrado. De uno más
/// viejo no se sabe: seguramente sí, pero eso lo dice la persona.
const RECENT_DAYS: i64 = 45;
/// Distancia máxima entre dejar un recibo en cola y su fecha de emisión.
const DRAFT_MATCH_DAYS: i64 = 45;
/// Retención de 4ta que hace el cliente.
const WITHHOLDING: Percent = Percent(800);
const PROVIDER: &str = "SUNAT";

/// Lo que llega a la cuenta: los honorarios menos la retención.
pub fn net_amount(gross: Cents, withholding: bool) -> Cents {
    if withholding {
        gross - gross.percent(WITHHOLDING)
    } else {
        gross
    }
}

// Recibos emitidos ------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Receipt {
    pub id: String,
    pub serie_numero: String,
    pub issued_on: NaiveDate,
    /// Tal cual lo dice SUNAT: "NO ANULADO", "REVERTIDO"...
    pub status: String,
    pub cancelled: bool,
    pub client_doc_type: Option<String>,
    pub client_doc_number: Option<String>,
    pub client_name: Option<String>,
    pub currency: Currency,
    pub gross_amount: Cents,
    pub income_tax_withheld: Cents,
    pub net_amount: Cents,
    pub movement_id: Option<String>,
    /// El ingreso lo creó Caudal a partir del recibo, no el usuario.
    pub movement_created: bool,
}

fn from_row(r: &Row<'_>) -> rusqlite::Result<Receipt> {
    Ok(Receipt {
        id: r.get("id")?,
        serie_numero: r.get("serie_numero")?,
        issued_on: date_column(r, "issued_on")?,
        status: r.get("status")?,
        cancelled: r.get("cancelled")?,
        client_doc_type: r.get("client_doc_type")?,
        client_doc_number: r.get("client_doc_number")?,
        client_name: r.get("client_name")?,
        currency: r.get("currency")?,
        gross_amount: r.get("gross_amount")?,
        income_tax_withheld: r.get("income_tax_withheld")?,
        net_amount: r.get("net_amount")?,
        movement_id: r.get("movement_id")?,
        movement_created: r.get("movement_created")?,
    })
}

/// Del más reciente al más antiguo; con `year`, solo los emitidos ese año.
pub fn list(db: &Db, year: Option<i32>) -> Result<Vec<Receipt>> {
    // Por largo antes que por texto: E001-10 va después de E001-9.
    let mut st = db.conn.prepare_cached(
        "select * from rhe_receipts where ?1 is null or substr(issued_on, 1, 4) = ?1
          order by issued_on desc, length(serie_numero) desc, serie_numero desc",
    )?;
    let rows = st.query_map([year.map(|y| format!("{y:04}"))], from_row)?.collect::<rusqlite::Result<_>>()?;
    Ok(rows)
}

/// La fila original de SUNAT, para revisar un recibo que se ve raro.
pub fn raw(db: &Db, id: &str) -> Result<Vec<String>> {
    db.conn
        .query_row("select raw from rhe_receipts where id = ?1", [id], |r| json_column(r, "raw"))
        .optional()?
        .ok_or_else(|| Error::not_found("El recibo ya no existe"))
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Imported {
    pub created: usize,
    pub updated: usize,
    #[serde(flatten)]
    pub reconciled: Reconciled,
    /// Recibos antiguos sin ingreso: la persona dirá si ya se los pagaron.
    pub unsettled: usize,
    /// Filas que parecían recibos y no se guardaron, con el motivo.
    pub warnings: Vec<String>,
}

/// Guarda los recibos de la consulta de SUNAT que el usuario pegó (texto o HTML)
/// y los cruza con sus ingresos. Repetirlo no duplica nada.
pub fn import(db: &Db, content: &str) -> Result<Imported> {
    let table = parse_receipts(content);
    if table.receipts.is_empty() && table.warnings.is_empty() {
        return Err(Error::invalid(
            "No encontré recibos en lo que pegaste. Copia la tabla completa de «Consulta de Recibos por Honorarios Electrónicos»",
        ));
    }
    db.tx(|| {
        let mut out = Imported { warnings: table.warnings, ..Default::default() };
        for r in &table.receipts {
            if upsert(db, r)? {
                out.created += 1;
            } else {
                out.updated += 1;
            }
        }
        out.reconciled = reconcile(db)?;
        out.unsettled = unsettled(db)?.len();
        Ok(out)
    })
}

/// Verdadero si es nuevo. Uno conocido se actualiza: SUNAT puede anularlo después.
fn upsert(db: &Db, r: &SunatReceipt) -> Result<bool> {
    let known: bool = db.conn.query_row(
        "select exists (select 1 from rhe_receipts where serie_numero = ?1)",
        [&r.serie_numero],
        |row| row.get(0),
    )?;
    db.conn.execute(
        "insert into rhe_receipts (id, serie_numero, issued_on, status, cancelled, client_doc_type, client_doc_number,
                                   client_name, currency, gross_amount, income_tax_withheld, net_amount, raw,
                                   first_seen_at, updated_at)
         values (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?14)
         on conflict (serie_numero) do update set
           issued_on = excluded.issued_on, status = excluded.status, cancelled = excluded.cancelled,
           client_doc_type = excluded.client_doc_type, client_doc_number = excluded.client_doc_number,
           client_name = excluded.client_name, currency = excluded.currency, gross_amount = excluded.gross_amount,
           income_tax_withheld = excluded.income_tax_withheld, net_amount = excluded.net_amount,
           raw = excluded.raw, updated_at = excluded.updated_at",
        params![
            new_id(),
            r.serie_numero,
            r.issued_on.to_string(),
            r.status,
            r.cancelled,
            r.client_doc_type,
            r.client_doc_number,
            r.client_name,
            r.currency,
            r.gross_amount,
            r.income_tax_withheld,
            r.net_amount,
            serde_json::to_string(&r.raw)?,
            db.now_iso()
        ],
    )?;
    Ok(!known)
}

// Cruce con los ingresos ---------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Reconciled {
    /// Recibos unidos a un ingreso que ya existía.
    pub linked: usize,
    /// Ingresos creados por Caudal que dejaron de contar porque el recibo se anuló.
    pub movements_excluded: usize,
    /// Recibos que quedaron como "por cobrar" en vez de como ingreso.
    pub receivables: usize,
}

/// Une cada recibo vigente con su ingreso. En orden: el que se registró al dejarlo
/// en cola, uno del mismo neto exacto en fechas cercanas, un "por cobrar" abierto
/// o uno nuevo si es reciente. De los antiguos no supone nada (ver `unsettled`).
/// Repetirlo no cambia nada.
pub fn reconcile(db: &Db) -> Result<Reconciled> {
    db.tx(|| {
        let mut out = Reconciled { movements_excluded: release_cancelled(db)?, ..Default::default() };
        settle_issued_drafts(db)?;
        out.linked += db.conn.execute(
            "update rhe_receipts set movement_id = d.movement_id, updated_at = ?1
               from rhe_drafts d
              where d.status = 'emitted' and d.serie_numero = rhe_receipts.serie_numero and d.movement_id is not null
                and rhe_receipts.movement_id is null and not rhe_receipts.cancelled
                and not exists (select 1 from rhe_receipts o where o.movement_id = d.movement_id)",
            [db.now_iso()],
        )?;
        for r in unmatched(db)? {
            if attach_to_queued_receivable(db, &r)? {
                out.receivables += 1;
            } else if let Some(id) = matching_income(db, &r)? {
                link(db, &r, &id, false)?;
                out.linked += 1;
            } else if attach_to_open_receivable(db, &r)? {
                out.receivables += 1;
            } else if is_recent(db, &r) {
                owe(db, &r)?;
                out.receivables += 1;
            }
        }
        Ok(out)
    })
}

fn is_recent(db: &Db, r: &Receipt) -> bool {
    (db.today() - r.issued_on).num_days() <= RECENT_DAYS
}

fn owe(db: &Db, r: &Receipt) -> Result<()> {
    let client = clean(r.client_name.as_deref()).unwrap_or_else(|| "Cliente".into());
    let owed = receivables::Input {
        description: Some(format!("Recibo por honorarios {}", r.serie_numero)),
        currency: r.currency,
        category_id: category_for_client(db, r.client_name.as_deref())?,
        ..receivables::Input::new(client, vec![(r.issued_on, r.net_amount)])
    };
    receivables::insert(db, &owed, None, Some(&r.id)).map(drop)
}

/// Recibos de hace tiempo de los que Caudal no vio ningún pago. Darlos por cobrados
/// inventaría ingresos, y ponerlos por cobrar inventaría deudas.
pub fn unsettled(db: &Db) -> Result<Vec<Receipt>> {
    Ok(unmatched(db)?.into_iter().filter(|r| !is_recent(db, r)).collect())
}

/// Qué pasó con un recibo antiguo, según la persona.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Settle {
    /// Se lo pagaron: registra su ingreso con la fecha del recibo.
    Paid,
    /// Todavía se lo deben: pasa a "Por cobrar".
    Owed,
    /// No quiere registrarlo: no se vuelve a preguntar.
    LeaveOut,
}

/// Devuelve cuántos resolvió; los que ya no esperan respuesta se saltan.
pub fn settle_old(db: &Db, ids: &[String], how: Settle) -> Result<usize> {
    db.tx(|| {
        let waiting: Vec<_> = unsettled(db)?.into_iter().filter(|r| ids.contains(&r.id)).collect();
        for r in &waiting {
            match how {
                Settle::Paid => {
                    let id = create_income(db, r)?;
                    link(db, r, &id, true)?;
                }
                Settle::Owed => owe(db, r)?,
                Settle::LeaveOut => {
                    db.conn.execute(
                        "update rhe_receipts set movement_created = 1, updated_at = ?1 where id = ?2",
                        [&db.now_iso(), &r.id],
                    )?;
                }
            }
        }
        Ok(waiting.len())
    })
}

/// Cuándo se cobró cada recibo del que se sabe: es el mes en que SUNAT cuenta el
/// ingreso. Con varios pagos, el último que lo completó.
pub fn collected_on(db: &Db) -> Result<std::collections::HashMap<String, NaiveDate>> {
    let mut st = db.conn.prepare_cached(
        "select id, date(at, '-5 hours') as day from (
           select r.id, coalesce(
             (select occurred_at from movements where id = r.movement_id),
             (select max(m.occurred_at) from receivables v
                join receivable_payments p on p.receivable_id = v.id join movements m on m.id = p.movement_id
               where v.rhe_receipt_id = r.id
                 and (select sum(amount) from receivable_payments where receivable_id = v.id)
                     >= (select sum(amount) from receivable_installments where receivable_id = v.id))) as at
             from rhe_receipts r where not r.cancelled)
          where at is not null",
    )?;
    let rows = st.query_map([], |r| Ok((r.get(0)?, date_column(r, "day")?)))?.collect::<rusqlite::Result<_>>()?;
    Ok(rows)
}

/// Suelta lo que dependía de un recibo anulado. Devuelve cuántos ingresos excluyó.
fn release_cancelled(db: &Db) -> Result<usize> {
    let now = db.now_iso();
    // El ingreso que registró el usuario, o el cobro de un "por cobrar", sigue
    // contando y queda libre para el recibo que reemplace al anulado.
    db.conn.execute(
        "update rhe_receipts set movement_id = null, updated_at = ?1
          where cancelled and movement_id is not null
            and (not movement_created or movement_id in (select movement_id from receivable_payments))",
        [&now],
    )?;
    db.conn.execute(
        "update receivables set closed_at = ?1, updated_at = ?1
          where closed_at is null and rhe_receipt_id in (select id from rhe_receipts where cancelled)
            and id not in (select receivable_id from receivable_payments)",
        [&now],
    )?;
    Ok(db.conn.execute(
        "update movements set excluded_at = ?1
          where excluded_at is null and reincluded_at is null
            and id in (select movement_id from rhe_receipts where cancelled and movement_created)",
        [&now],
    )?)
}

/// Lo emitido directamente en SUNAT no avisa su número y se quedaría para siempre
/// en "Por emitir". Si aparece un recibo del mismo cliente y por los mismos
/// honorarios, ese borrador ya se emitió. Cada recibo cierra un solo borrador.
fn settle_issued_drafts(db: &Db) -> Result<()> {
    for d in drafts(db, Some(DraftStatus::Pending))?.iter().rev() {
        let number: Option<String> = db
            .conn
            .query_row(
                "select serie_numero from rhe_receipts r
                  where not cancelled and currency = 'PEN' and gross_amount = ?1
                    and case when ?2 is null then fold(trim(client_name)) = fold(trim(?3)) else client_doc_number = ?2 end
                    and abs(julianday(issued_on) - julianday(?4)) <= ?5
                    and not exists (select 1 from rhe_drafts o where o.serie_numero = r.serie_numero)
                  order by abs(julianday(issued_on) - julianday(?4)), length(serie_numero), serie_numero limit 1",
                params![
                    d.gross_amount,
                    d.client_doc_number,
                    d.client_name,
                    lima_date(d.created_at).to_string(),
                    DRAFT_MATCH_DAYS
                ],
                |r| r.get(0),
            )
            .optional()?;
        if let Some(number) = number {
            settle(db, d, &number)?;
        }
    }
    Ok(())
}

/// Recibos vigentes sin ingreso ni "por cobrar", del más antiguo al más nuevo.
fn unmatched(db: &Db) -> Result<Vec<Receipt>> {
    // `movement_created` sin movimiento: el usuario borró ese ingreso o su "por
    // cobrar", y se respeta.
    // Un recibo gratuito no tiene nada que cobrar.
    let mut st = db.conn.prepare_cached(
        "select * from rhe_receipts r
          where not cancelled and movement_id is null and not movement_created and net_amount > 0
            and not exists (select 1 from receivables v where v.rhe_receipt_id = r.id)
          order by issued_on, length(serie_numero), serie_numero",
    )?;
    let rows = st.query_map([], from_row)?.collect::<rusqlite::Result<_>>()?;
    Ok(rows)
}

fn link(db: &Db, r: &Receipt, movement_id: &str, created: bool) -> Result<()> {
    db.conn.execute(
        "update rhe_receipts set movement_id = ?1, movement_created = ?2, updated_at = ?3 where id = ?4",
        params![movement_id, created, db.now_iso(), r.id],
    )?;
    Ok(())
}

/// Ingreso por el neto exacto en fechas cercanas; exigir el céntimo evita llevarse
/// uno parecido. Gana el de fecha más próxima.
fn matching_income(db: &Db, r: &Receipt) -> Result<Option<String>> {
    Ok(db
        .conn
        .query_row(
            "select id from movements m
              where kind = 'income' and excluded_at is null and transfer_of is null
                and currency = ?1 and amount = ?2
                and julianday(date(occurred_at, '-5 hours')) - julianday(?3) between ?4 and ?5
                and not exists (select 1 from rhe_receipts o where o.movement_id = m.id)
              order by abs(julianday(date(occurred_at, '-5 hours')) - julianday(?3)), occurred_at limit 1",
            params![r.currency, r.net_amount, r.issued_on.to_string(), -PAID_DAYS_BEFORE, PAID_DAYS_AFTER],
            |row| row.get(0),
        )
        .optional()?)
}

fn create_income(db: &Db, r: &Receipt) -> Result<String> {
    let mut note = format!("Recibo por honorarios {}", r.serie_numero);
    if r.income_tax_withheld.is_positive() {
        note += &format!(" · bruto {}, retención {}", r.gross_amount, r.income_tax_withheld);
    }
    let m = movements::create(db, NewMovement {
        currency: r.currency,
        provider: Some(PROVIDER.into()),
        counterparty: r.client_name.clone(),
        note: Some(note),
        category_id: category_for_client(db, r.client_name.as_deref())?,
        occurred_at: Some(lima_noon(r.issued_on)),
        ..NewMovement::income(r.net_amount)
    })?;
    Ok(m.id)
}

/// La categoría del último ingreso unido a un recibo de este cliente; si no hay,
/// la de cualquier recibo; si no, la que digan las reglas.
pub fn category_for_client(db: &Db, client_name: Option<&str>) -> Result<Option<String>> {
    let used: Option<String> = db
        .conn
        .query_row(
            "select m.category_id from rhe_receipts r join movements m on m.id = r.movement_id
              where m.category_id is not null
              order by r.client_name is ?1 desc, r.issued_on desc limit 1",
            [client_name],
            |r| r.get(0),
        )
        .optional()?;
    match used {
        Some(id) => Ok(Some(id)),
        None => rules::categorize(db, MovementKind::Income, client_name),
    }
}

// Por cobrar --------------------------------------------------------------------------------

/// El "por cobrar" que nació con el borrador de este recibo.
fn attach_to_queued_receivable(db: &Db, r: &Receipt) -> Result<bool> {
    let n = db.conn.execute(
        "update receivables set rhe_receipt_id = ?1, updated_at = ?2
          where rhe_receipt_id is null and closed_at is null
            and rhe_draft_id in (select id from rhe_drafts where serie_numero = ?3)",
        params![r.id, db.now_iso(), r.serie_numero],
    )?;
    Ok(n > 0)
}

/// Un "por cobrar" abierto del mismo cliente por el mismo neto: es esta deuda.
fn attach_to_open_receivable(db: &Db, r: &Receipt) -> Result<bool> {
    let name = r.client_name.as_deref().unwrap_or_default();
    // Las siglas y conectores cortos ("LA", "S.") coincidirían con cualquiera.
    let Some(word) = name.split_whitespace().find(|w| w.chars().filter(|c| c.is_alphanumeric()).count() >= 3) else {
        return Ok(false);
    };
    let n = db.conn.execute(
        "update receivables set rhe_receipt_id = ?1, updated_at = ?2
          where id = (
            select v.id from receivables v join receivable_installments i on i.receivable_id = v.id
             where v.rhe_receipt_id is null and v.closed_at is null and v.currency = ?3
               and instr(fold(v.counterparty), ?4) > 0
             group by v.id
            having sum(i.amount) = ?5 and abs(julianday(min(i.due_on)) - julianday(?6)) <= ?7
             order by v.created_at limit 1)",
        params![r.id, db.now_iso(), r.currency, fold(word), r.net_amount, r.issued_on.to_string(), PAID_DAYS_AFTER],
    )?;
    Ok(n > 0)
}

// Recibos por emitir ----------------------------------------------------------------------------

text_enum!(DocType { Ruc = "RUC", Dni = "DNI", SinDocumento = "SIN_DOCUMENTO" });
text_enum!(DraftStatus { Pending = "pending", Emitted = "emitted", Discarded = "discarded" });

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Client {
    pub doc_type: DocType,
    pub doc_number: Option<String>,
    pub name: String,
    /// Si su último recibo llevó retención.
    pub withholding: bool,
}

/// Clientes a los que ya se les emitió un recibo, el más reciente primero.
pub fn clients(db: &Db) -> Result<Vec<Client>> {
    let mut seen = std::collections::HashSet::new();
    Ok(list(db, None)?
        .into_iter()
        .filter(|r| !r.cancelled)
        .filter_map(|r| {
            let name = r.client_name?;
            seen.insert(r.client_doc_number.clone().unwrap_or_else(|| name.clone())).then(|| Client {
                doc_type: r
                    .client_doc_type
                    .and_then(|t| DocType::parse(&t.to_uppercase()))
                    .unwrap_or(DocType::SinDocumento),
                doc_number: r.client_doc_number,
                name,
                withholding: r.income_tax_withheld.is_positive(),
            })
        })
        .collect())
}

/// Un recibo que el usuario tiene que emitir en SUNAT.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Draft {
    pub id: String,
    pub movement_id: Option<String>,
    pub client_doc_type: DocType,
    pub client_doc_number: Option<String>,
    pub client_name: String,
    pub description: String,
    pub gross_amount: Cents,
    pub withholding: bool,
    pub net_amount: Cents,
    pub status: DraftStatus,
    pub serie_numero: Option<String>,
    pub created_at: DateTime<Utc>,
}

fn draft_from_row(r: &Row<'_>) -> rusqlite::Result<Draft> {
    let (gross_amount, withholding) = (r.get("gross_amount")?, r.get("withholding")?);
    Ok(Draft {
        id: r.get("id")?,
        movement_id: r.get("movement_id")?,
        client_doc_type: r.get("client_doc_type")?,
        client_doc_number: r.get("client_doc_number")?,
        client_name: r.get("client_name")?,
        description: r.get("description")?,
        gross_amount,
        withholding,
        net_amount: net_amount(gross_amount, withholding),
        status: r.get("status")?,
        serie_numero: r.get("serie_numero")?,
        created_at: instant_column(r, "created_at")?,
    })
}

/// Del más nuevo al más antiguo.
pub fn drafts(db: &Db, status: Option<DraftStatus>) -> Result<Vec<Draft>> {
    let mut st = db.conn.prepare_cached(
        "select * from rhe_drafts where ?1 is null or status = ?1 order by created_at desc, rowid desc",
    )?;
    let rows = st.query_map([status], draft_from_row)?.collect::<rusqlite::Result<_>>()?;
    Ok(rows)
}

fn draft(db: &Db, id: &str) -> Result<Draft> {
    Ok(db.conn.query_row("select * from rhe_drafts where id = ?1", [id], draft_from_row)?)
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NewDraft {
    pub client_doc_type: DocType,
    pub client_doc_number: Option<String>,
    pub client_name: String,
    pub description: String,
    /// Honorarios completos, antes de la retención.
    pub gross_amount: Cents,
    pub withholding: bool,
    /// Cuándo llegó el dinero, o cuándo se espera si `paid` es falso. `None` = solo
    /// deja el recibo en cola, sin registrar nada más.
    pub occurred_at: Option<DateTime<Utc>>,
    /// `None` = la que se usó antes con ese cliente.
    pub category_id: Option<String>,
    /// Falso: no registra un ingreso sino un "por cobrar".
    pub paid: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CreatedDraft {
    #[serde(flatten)]
    pub draft: Draft,
    pub receivable_id: Option<String>,
}

fn pending_note(description: &str) -> String {
    format!("Recibo por honorarios por emitir · {description}")
}

fn validate_document(kind: DocType, number: Option<&str>) -> Result<Option<String>> {
    let number = clean(number);
    let digits = |n: usize| number.as_deref().is_some_and(|d| d.len() == n && d.bytes().all(|b| b.is_ascii_digit()));
    match kind {
        DocType::SinDocumento => Ok(None),
        DocType::Ruc if digits(11) => Ok(number),
        DocType::Dni if digits(8) => Ok(number),
        _ => Err(Error::invalid("Documento del cliente inválido (RUC de 11 dígitos, DNI de 8 o sin documento)")),
    }
}

/// Deja un recibo en cola y, si se indica la fecha, registra por el neto el
/// ingreso (o el "por cobrar"). Al importar el recibo emitido, se une a ese mismo.
pub fn create_draft(db: &Db, new: &NewDraft) -> Result<CreatedDraft> {
    let doc_number = validate_document(new.client_doc_type, new.client_doc_number.as_deref())?;
    let (name, description) = (new.client_name.trim(), new.description.trim());
    if name.is_empty() || name.chars().count() > 200 || description.is_empty() || description.chars().count() > 500 {
        return Err(Error::invalid("Falta el nombre del cliente o la descripción del servicio, o son muy largos"));
    }
    if !new.gross_amount.is_positive() || new.gross_amount >= Cents(100_000_000_000) {
        return Err(Error::invalid("Monto de honorarios inválido"));
    }
    if let Some(id) = &new.category_id {
        categories::require_kind(db, id, MovementKind::Income)?;
    }
    db.tx(|| {
        let net = net_amount(new.gross_amount, new.withholding);
        let category_id = match &new.category_id {
            Some(id) => Some(id.clone()),
            None => category_for_client(db, Some(name))?,
        };
        let movement_id = match new.occurred_at {
            Some(at) if new.paid => Some(
                movements::create(db, NewMovement {
                    provider: Some(PROVIDER.into()),
                    counterparty: Some(name.into()),
                    note: Some(pending_note(description)),
                    category_id: category_id.clone(),
                    occurred_at: Some(at),
                    ..NewMovement::income(net)
                })?
                .id,
            ),
            _ => None,
        };
        let id = new_id();
        db.conn.execute(
            "insert into rhe_drafts (id, movement_id, client_doc_type, client_doc_number, client_name, description,
                                     gross_amount, withholding, created_at, updated_at)
             values (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?9)",
            params![
                id,
                movement_id,
                new.client_doc_type,
                doc_number,
                name,
                description,
                new.gross_amount,
                new.withholding,
                db.now_iso()
            ],
        )?;
        let receivable_id = match new.occurred_at {
            Some(at) if !new.paid => {
                let owed = receivables::Input {
                    description: Some(description.into()),
                    category_id,
                    ..receivables::Input::new(name, vec![(lima_date(at), net)])
                };
                Some(receivables::insert(db, &owed, Some(&id), None)?)
            }
            _ => None,
        };
        Ok(CreatedDraft { draft: draft(db, &id)?, receivable_id })
    })
}

static SERIE: LazyLock<Regex> = LazyLock::new(|| Regex::new("^[A-Z0-9]{4}-[0-9]{1,8}$").expect("regex"));

fn settle(db: &Db, d: &Draft, serie_numero: &str) -> Result<()> {
    let now = db.now_iso();
    db.conn.execute(
        "update rhe_drafts set status = 'emitted', serie_numero = ?1, updated_at = ?2 where id = ?3",
        [serie_numero, &now, &d.id],
    )?;
    // Solo si la nota sigue siendo la que puso Caudal.
    db.conn.execute(
        "update movements set note = ?1 where id = ?2 and note = ?3",
        params![
            format!("Recibo por honorarios {serie_numero} · {}", d.description),
            d.movement_id,
            pending_note(&d.description)
        ],
    )?;
    Ok(())
}

fn pending_draft(db: &Db, id: &str) -> Result<Draft> {
    drafts(db, Some(DraftStatus::Pending))?
        .into_iter()
        .find(|d| d.id == id)
        .ok_or_else(|| Error::not_found("Ese recibo ya no está por emitir"))
}

/// El usuario ya lo emitió en SUNAT y este es su número. No se puede repetir.
pub fn mark_emitted(db: &Db, id: &str, serie_numero: &str) -> Result<Draft> {
    let serie_numero = serie_numero.trim().to_uppercase();
    if !SERIE.is_match(&serie_numero) {
        return Err(Error::invalid("Número de recibo inválido (ej. E001-22)"));
    }
    db.tx(|| {
        let pending = pending_draft(db, id)?;
        if drafts(db, Some(DraftStatus::Emitted))?.iter().any(|d| d.serie_numero.as_ref() == Some(&serie_numero)) {
            return Err(Error::invalid(format!("Ya marcaste otro recibo como {serie_numero}")));
        }
        settle(db, &pending, &serie_numero)?;
        reconcile(db)?;
        draft(db, id)
    })
}

/// Lo saca de la cola. Su ingreso se queda: el dinero pudo haber llegado igual.
pub fn discard_draft(db: &Db, id: &str) -> Result<()> {
    pending_draft(db, id)?;
    db.conn.execute(
        "update rhe_drafts set status = 'discarded', updated_at = ?1 where id = ?2",
        [&db.now_iso(), id],
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dates::{from_iso, parse_date};
    use crate::money::FxRate;
    use crate::services::fx;
    use crate::services::movements::{Filter, Patch};
    use crate::services::rhe_table::tests::{pasted, row};

    /// Los recibos de prueba son de noviembre de 2026.
    fn db(now: &'static str) -> Db {
        Db::in_memory().unwrap().with_clock(move || from_iso(now).unwrap())
    }
    /// Cuando esos recibos ya no son recientes: sin ingreso, se pregunta.
    fn later() -> Db {
        db("2027-02-15T17:00:00Z")
    }
    fn recent() -> Db {
        db("2026-12-02T17:00:00Z")
    }
    fn bring(db: &Db, rows: &[Vec<String>]) -> Imported {
        import(db, &pasted(rows)).unwrap()
    }
    /// Trae recibos antiguos y dice que ya se los pagaron.
    fn bring_paid(db: &Db, rows: &[Vec<String>]) {
        bring(db, rows);
        confirm_old(db);
    }
    fn confirm_old(db: &Db) -> usize {
        let ids: Vec<_> = unsettled(db).unwrap().into_iter().map(|r| r.id).collect();
        settle_old(db, &ids, Settle::Paid).unwrap()
    }
    fn noon(date: &str) -> Option<DateTime<Utc>> {
        Some(lima_noon(parse_date(date).unwrap()))
    }
    fn income(db: &Db, cents: i64, date: &str) -> String {
        let new = NewMovement { counterparty: Some("Cliente".into()), occurred_at: noon(date), ..NewMovement::income(Cents(cents)) };
        movements::create(db, new).unwrap().id
    }
    fn all(db: &Db) -> Vec<crate::models::Movement> {
        movements::list(db, &Filter::default()).unwrap()
    }
    fn queued() -> NewDraft {
        NewDraft {
            client_doc_type: DocType::Ruc,
            client_doc_number: Some("20111111111".into()),
            client_name: "CLIENTE S.A.C.".into(),
            description: "DESARROLLO DE SOFTWARE".into(),
            gross_amount: Cents(280_150),
            withholding: true,
            occurred_at: noon("2026-12-02"),
            category_id: None,
            paid: true,
        }
    }
    fn unpaid() -> NewDraft {
        NewDraft { paid: false, ..queued() }
    }

    #[test]
    fn la_retencion_es_el_ocho_por_ciento_redondeado_al_centimo() {
        for (gross, withholding, net) in [(425_600, true, 391_552), (100_000, false, 100_000), (10, true, 9), (10_005, true, 9_205)] {
            assert_eq!(net_amount(Cents(gross), withholding), Cents(net));
        }
    }

    // Importar

    #[test]
    fn importar_dos_veces_no_duplica_y_una_anulacion_excluye_el_ingreso_creado() {
        let db = later();
        let second = row(&[(0, "05/11/2026"), (2, "E001-20"), (4, "SIN DOCUMENTO"), (5, "-"), (6, "CLIENTE EXTERIOR"), (11, "0.00"), (16, "2,801.50")]);
        let first = bring(&db, &[row(&[]), second.clone()]);
        assert_eq!((first.created, first.updated, first.warnings.len()), (2, 0, 0));
        // No se inventa ni un ingreso ni una deuda.
        assert_eq!((first.unsettled, first.reconciled), (2, Reconciled::default()));
        assert!(all(&db).is_empty() && receivables::list(&db).unwrap().is_empty());
        assert_eq!(confirm_old(&db), 2);
        assert_eq!(bring(&db, &[row(&[]), second.clone()]), Imported { updated: 2, ..Default::default() });

        let again = bring(&db, &[row(&[(3, "REVERTIDO")]), second]);
        assert_eq!(again.reconciled, Reconciled { movements_excluded: 1, ..Default::default() });
        let receipts = list(&db, Some(2026)).unwrap();
        assert_eq!(receipts.iter().map(|r| (r.serie_numero.as_str(), r.cancelled)).collect::<Vec<_>>(), [("E001-20", false), ("E001-19", true)]);
        assert_eq!(raw(&db, &receipts[0].id).unwrap()[6], "CLIENTE EXTERIOR");

        let m = all(&db);
        assert_eq!((m[0].amount, m[0].excluded, m[0].note.as_deref()), (Cents(280_150), false, Some("Recibo por honorarios E001-20")));
        assert_eq!((m[1].amount, m[1].excluded, m[1].provider.as_deref()), (Cents(257_738), true, Some("SUNAT")));
        assert_eq!(m[1].note.as_deref(), Some("Recibo por honorarios E001-19 · bruto 2801.50, retención 224.12"));
        assert!(m[0].reviewed, "lo confirmó la persona");
    }

    #[test]
    fn de_un_recibo_antiguo_decide_la_persona() {
        let db = later();
        let other = |n: &str| row(&[(2, n)]);
        bring(&db, &[row(&[]), other("E001-20"), other("E001-21")]);
        let ids: Vec<_> = unsettled(&db).unwrap().into_iter().map(|r| r.id).collect();
        for (id, how) in ids.iter().zip([Settle::Paid, Settle::Owed, Settle::LeaveOut]) {
            assert_eq!(settle_old(&db, std::slice::from_ref(id), how).unwrap(), 1);
        }
        assert_eq!((all(&db).len(), receivables::list(&db).unwrap().len()), (1, 1));
        assert!(unsettled(&db).unwrap().is_empty());
        assert_eq!(settle_old(&db, &ids, Settle::Paid).unwrap(), 0, "ya estaban resueltos");
        assert_eq!(reconcile(&db).unwrap(), Reconciled::default());
        assert_eq!(collected_on(&db).unwrap().get(&ids[0]), Some(&parse_date("2026-11-01").unwrap()));
        assert_eq!(collected_on(&db).unwrap().len(), 1);
    }

    #[test]
    fn si_el_usuario_vuelve_a_contar_un_ingreso_excluido_se_respeta() {
        let db = later();
        bring_paid(&db, &[row(&[])]);
        bring(&db, &[row(&[(3, "REVERTIDO")])]);
        let id = all(&db)[0].id.clone();
        movements::update(&db, &id, Patch { excluded: Some(false), ..Default::default() }).unwrap();
        assert_eq!(reconcile(&db).unwrap(), Reconciled::default());
        assert!(!movements::get(&db, &id).unwrap().excluded);
    }

    #[test]
    fn une_el_recibo_al_ingreso_ya_registrado() {
        let db = later();
        let paid = income(&db, 257_738, "2026-11-21");
        income(&db, 257_738, "2026-03-01"); // mismo monto, otra época
        income(&db, 257_739, "2026-11-02"); // un céntimo de diferencia
        let r = bring(&db, &[row(&[])]).reconciled;
        assert_eq!(r, Reconciled { linked: 1, ..Default::default() });
        let receipt = &list(&db, None).unwrap()[0];
        assert_eq!((receipt.movement_id.as_deref(), receipt.movement_created), (Some(paid.as_str()), false));
    }

    #[test]
    fn la_ventana_de_pago_va_de_7_dias_antes_a_45_despues() {
        for (date, linked) in [("2026-10-24", 0), ("2026-10-25", 1), ("2026-12-16", 1), ("2026-12-17", 0)] {
            let db = later();
            income(&db, 257_738, date);
            assert_eq!(bring(&db, &[row(&[])]).reconciled.linked, linked, "{date}");
        }
    }

    #[test]
    fn el_recibo_que_reemplaza_a_uno_anulado_toma_su_ingreso() {
        let db = later();
        let paid = income(&db, 257_738, "2026-11-21");
        bring(&db, &[row(&[])]);
        let r = bring(&db, &[row(&[(3, "REVERTIDO")]), row(&[(0, "03/11/2026"), (2, "E001-20")])]).reconciled;
        assert_eq!(r, Reconciled { linked: 1, ..Default::default() });
        assert_eq!(list(&db, None).unwrap()[0].movement_id.as_deref(), Some(paid.as_str()));
        let m = all(&db);
        assert_eq!((m.len(), m[0].excluded), (1, false));
    }

    #[test]
    fn no_recrea_un_ingreso_que_el_usuario_borro() {
        let db = later();
        bring_paid(&db, &[row(&[])]);
        movements::delete(&db, &all(&db)[0].id).unwrap();
        assert_eq!(reconcile(&db).unwrap(), Reconciled::default());
        assert!(all(&db).is_empty());
    }

    #[test]
    fn un_recibo_gratuito_no_crea_ingreso_ni_frena_a_los_demas() {
        let db = later();
        let free = row(&[(2, "E001-18"), (8, "SI"), (10, "0.00"), (11, "0.00"), (16, "0.00")]);
        let r = bring(&db, &[free, row(&[])]);
        assert_eq!((r.created, r.unsettled), (2, 1));
    }

    #[test]
    fn lo_ilegible_se_avisa_y_no_se_guarda() {
        let db = later();
        let r = bring(&db, &[row(&[(16, "9.99")])]);
        assert_eq!((r.created, r.warnings.len()), (0, 1));
        assert!(list(&db, None).unwrap().is_empty());
        assert!(import(&db, "cualquier otra cosa").is_err());
    }

    #[test]
    fn filtra_por_anio_y_ordena_por_numero() {
        let db = later();
        bring(&db, &[row(&[(2, "E001-9")]), row(&[(2, "E001-10")]), row(&[(0, "15/03/2025"), (2, "E001-1")])]);
        let numbers = |y| list(&db, y).unwrap().into_iter().map(|r| r.serie_numero).collect::<Vec<_>>();
        assert_eq!(numbers(Some(2025)), ["E001-1"]);
        assert_eq!(numbers(None), ["E001-10", "E001-9", "E001-1"]);
    }

    #[test]
    fn un_recibo_en_dolares_guarda_la_tasa_de_su_fecha() {
        let db = later();
        fx::save(&db, parse_date("2026-10-30").unwrap(), FxRate(33_000), FxRate(33_500)).unwrap();
        bring_paid(&db, &[row(&[(9, "DOLARES")])]);
        let m = &all(&db)[0];
        assert_eq!((m.currency, m.fx_rate), (Currency::Usd, Some(FxRate(33_500))));
    }

    #[test]
    fn usa_la_categoria_del_ultimo_ingreso_de_ese_cliente() {
        let db = later();
        let fees = categories::create(&db, "Honorarios", MovementKind::Income).unwrap().id;
        let paid = income(&db, 257_738, "2026-11-02");
        movements::update(&db, &paid, Patch { category_id: Some(Some(fees.clone())), ..Default::default() }).unwrap();
        bring(&db, &[row(&[])]);
        bring_paid(&db, &[row(&[(0, "10/11/2026"), (2, "E001-20")])]);
        assert_eq!(all(&db)[0].category_id, Some(fees));
    }

    // Por cobrar

    #[test]
    fn un_recibo_reciente_sin_ingreso_queda_por_cobrar() {
        let db = recent();
        let r = bring(&db, &[row(&[])]).reconciled;
        assert_eq!(r, Reconciled { receivables: 1, ..Default::default() });
        let v = receivables::list(&db).unwrap().remove(0);
        assert_eq!((v.counterparty.as_str(), v.installments[0].amount), ("CLIENTE S.A.C.", Cents(257_738)));
        assert_eq!(v.rhe_receipt_id, Some(list(&db, None).unwrap()[0].id.clone()));
        assert!(all(&db).is_empty());
        assert_eq!(reconcile(&db).unwrap(), Reconciled::default());
    }

    #[test]
    fn borrar_el_por_cobrar_de_un_recibo_no_lo_hace_volver() {
        let db = recent();
        bring(&db, &[row(&[])]);
        receivables::delete(&db, &receivables::list(&db).unwrap()[0].id).unwrap();
        assert_eq!(reconcile(&db).unwrap(), Reconciled::default());
        assert_eq!(bring(&db, &[row(&[])]).reconciled, Reconciled::default());
        assert!(receivables::list(&db).unwrap().is_empty() && all(&db).is_empty());
    }

    #[test]
    fn pasar_el_ingreso_a_por_cobrar_no_lo_recrea() {
        let db = later();
        bring_paid(&db, &[row(&[])]);
        let v = receivables::from_movement(&db, &all(&db)[0].id, parse_date("2027-03-01").unwrap()).unwrap();
        assert!(v.rhe_receipt_id.is_some());
        assert_eq!(reconcile(&db).unwrap(), Reconciled::default());
        assert!(all(&db).is_empty());
    }

    #[test]
    fn el_recibo_se_une_al_por_cobrar_abierto_del_mismo_cliente() {
        let db = recent();
        let owed = receivables::Input::new("Cliente (proyecto web)", vec![(parse_date("2026-12-10").unwrap(), Cents(257_738))]);
        receivables::insert(&db, &owed, None, None).unwrap();
        assert_eq!(bring(&db, &[row(&[])]).reconciled.receivables, 1);
        let v = receivables::list(&db).unwrap();
        assert_eq!((v.len(), v[0].rhe_receipt_id.is_some()), (1, true));
    }

    #[test]
    fn anular_el_recibo_cierra_su_por_cobrar_sin_cobros() {
        let db = recent();
        bring(&db, &[row(&[])]);
        bring(&db, &[row(&[(3, "ANULADO")])]);
        assert!(receivables::list_open(&db).unwrap().is_empty());
    }

    // Por emitir

    #[test]
    fn deja_el_recibo_en_cola_y_registra_el_neto() {
        let db = recent();
        let d = create_draft(&db, &queued()).unwrap();
        assert_eq!((d.draft.status, d.draft.net_amount, d.receivable_id), (DraftStatus::Pending, Cents(257_738), None));
        let m = movements::get(&db, &d.draft.movement_id.unwrap()).unwrap();
        assert_eq!((m.amount, m.reviewed), (Cents(257_738), true));
        assert_eq!(m.note.as_deref(), Some("Recibo por honorarios por emitir · DESARROLLO DE SOFTWARE"));
        assert_eq!(drafts(&db, Some(DraftStatus::Pending)).unwrap().len(), 1);
    }

    #[test]
    fn valida_el_documento_y_el_monto() {
        let db = recent();
        let long = "x".repeat(501);
        for bad in [
            NewDraft { client_doc_number: Some("123".into()), ..queued() },
            NewDraft { client_doc_type: DocType::Dni, ..queued() },
            NewDraft { client_doc_number: None, ..queued() },
            NewDraft { gross_amount: Cents(-500), ..queued() },
            NewDraft { client_name: "  ".into(), ..queued() },
            NewDraft { description: String::new(), ..queued() },
            NewDraft { description: long, ..queued() },
        ] {
            assert!(create_draft(&db, &bad).is_err(), "{bad:?}");
        }
        assert!(all(&db).is_empty() && drafts(&db, None).unwrap().is_empty());
        let foreign = NewDraft {
            client_doc_type: DocType::SinDocumento,
            client_doc_number: Some(String::new()),
            withholding: false,
            ..queued()
        };
        let d = create_draft(&db, &foreign).unwrap().draft;
        assert_eq!((d.client_doc_number, d.net_amount), (None, Cents(280_150)));
    }

    #[test]
    fn el_recibo_emitido_toma_el_ingreso_de_la_cola_aunque_las_fechas_esten_lejos() {
        let db = later();
        let d = create_draft(&db, &NewDraft { occurred_at: noon("2026-08-01"), ..queued() }).unwrap().draft;
        assert!(mark_emitted(&db, &d.id, "22").is_err());
        let emitted = mark_emitted(&db, &d.id, " e001-19 ").unwrap();
        assert_eq!((emitted.status, emitted.serie_numero.as_deref()), (DraftStatus::Emitted, Some("E001-19")));
        assert!(matches!(mark_emitted(&db, &d.id, "E001-20"), Err(Error::NotFound(_))));
        assert_eq!(bring(&db, &[row(&[])]).reconciled, Reconciled { linked: 1, ..Default::default() });
        let m = all(&db);
        assert_eq!((m.len(), m[0].note.as_deref()), (1, Some("Recibo por honorarios E001-19 · DESARROLLO DE SOFTWARE")));
    }

    #[test]
    fn un_numero_no_sirve_para_dos_recibos_y_la_nota_del_usuario_se_respeta() {
        let db = recent();
        let (a, b) = (create_draft(&db, &queued()).unwrap().draft, create_draft(&db, &queued()).unwrap().draft);
        let mine = Patch { note: Some(Some("mi nota".into())), ..Default::default() };
        let id = a.movement_id.unwrap();
        movements::update(&db, &id, mine).unwrap();
        mark_emitted(&db, &a.id, "E001-22").unwrap();
        assert_eq!(movements::get(&db, &id).unwrap().note.as_deref(), Some("mi nota"));
        assert!(matches!(mark_emitted(&db, &b.id, "E001-22"), Err(Error::Invalid(_))));
    }

    #[test]
    fn reconoce_lo_emitido_directamente_en_sunat() {
        let db = recent();
        let d = create_draft(&db, &queued()).unwrap().draft;
        let twin = create_draft(&db, &NewDraft { occurred_at: None, ..queued() }).unwrap().draft;
        let other = create_draft(&db, &NewDraft { gross_amount: Cents(99_900), occurred_at: None, ..queued() }).unwrap().draft;
        assert_eq!(bring(&db, &[row(&[(0, "01/12/2026"), (2, "E001-22")])]).reconciled.linked, 1);
        let state = |id: &str| {
            let d = draft(&db, id).unwrap();
            (d.status, d.serie_numero)
        };
        assert_eq!(state(&d.id), (DraftStatus::Emitted, Some("E001-22".into())));
        assert_eq!(state(&twin.id), (DraftStatus::Pending, None), "un recibo cierra un solo borrador");
        assert_eq!(state(&other.id), (DraftStatus::Pending, None));
        let m = all(&db);
        assert_eq!((m.len(), m[0].note.as_deref()), (1, Some("Recibo por honorarios E001-22 · DESARROLLO DE SOFTWARE")));
        assert_eq!(list(&db, None).unwrap()[0].movement_id, d.movement_id);
    }

    #[test]
    fn sin_pagar_crea_un_por_cobrar_y_al_cobrarlo_el_recibo_toma_ese_ingreso() {
        let db = recent();
        let d = create_draft(&db, &unpaid()).unwrap();
        assert!(d.draft.movement_id.is_none() && all(&db).is_empty());
        let v = receivables::get(&db, d.receivable_id.as_deref().unwrap()).unwrap();
        assert_eq!((v.rhe_draft_id.as_deref(), v.installments[0].due_on), (Some(d.draft.id.as_str()), parse_date("2026-12-02").unwrap()));

        mark_emitted(&db, &d.draft.id, "E001-19").unwrap();
        assert_eq!(bring(&db, &[row(&[])]).reconciled, Reconciled { receivables: 1, ..Default::default() });
        assert_eq!(reconcile(&db).unwrap(), Reconciled::default());

        let paid = income(&db, 257_738, "2026-12-02");
        receivables::link_payment(&db, &v.id, &paid, None).unwrap();
        assert_eq!(list(&db, None).unwrap()[0].movement_id.as_deref(), Some(paid.as_str()));
        // Aunque se anule, el dinero que entró sigue contando.
        bring(&db, &[row(&[(3, "REVERTIDO")])]);
        assert!(!movements::get(&db, &paid).unwrap().excluded);
    }

    #[test]
    fn un_cobro_de_un_ingreso_pasado_a_por_cobrar_no_se_excluye_al_anular() {
        let db = later();
        bring_paid(&db, &[row(&[])]);
        let v = receivables::from_movement(&db, &all(&db)[0].id, parse_date("2027-03-01").unwrap()).unwrap();
        let paid = income(&db, 257_738, "2027-02-10");
        receivables::link_payment(&db, &v.id, &paid, None).unwrap();
        assert_eq!(bring(&db, &[row(&[(3, "REVERTIDO")])]).reconciled.movements_excluded, 0);
        assert!(!movements::get(&db, &paid).unwrap().excluded);
    }

    #[test]
    fn descartar_conserva_el_ingreso_y_borrar_el_ingreso_descarta() {
        let db = recent();
        let d = create_draft(&db, &queued()).unwrap().draft;
        discard_draft(&db, &d.id).unwrap();
        assert!(matches!(discard_draft(&db, &d.id), Err(Error::NotFound(_))));
        assert_eq!(all(&db).len(), 1);
        let d = create_draft(&db, &queued()).unwrap().draft;
        movements::delete(&db, d.movement_id.as_deref().unwrap()).unwrap();
        assert_eq!(draft(&db, &d.id).unwrap().status, DraftStatus::Discarded);
    }

    #[test]
    fn los_clientes_salen_del_mas_reciente_con_su_ultima_retencion() {
        let db = later();
        bring(&db, &[
            row(&[(0, "01/02/2026"), (2, "E001-1"), (11, "0.00"), (16, "2,801.50")]),
            row(&[]),
            row(&[(0, "10/11/2026"), (2, "E001-21"), (4, "SIN DOCUMENTO"), (5, "-"), (6, "ACME LLC"), (11, "0.00"), (16, "2,801.50")]),
            row(&[(2, "E001-30"), (3, "REVERTIDO"), (5, "20999999999"), (6, "ERROR S.A.C.")]),
        ]);
        let expected = [
            Client { doc_type: DocType::SinDocumento, doc_number: None, name: "ACME LLC".into(), withholding: false },
            Client { doc_type: DocType::Ruc, doc_number: Some("20111111111".into()), name: "CLIENTE S.A.C.".into(), withholding: true },
        ];
        assert_eq!(clients(&db).unwrap(), expected);
    }
}
