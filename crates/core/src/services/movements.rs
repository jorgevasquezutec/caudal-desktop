//! Movimientos: crear, buscar, editar, revisar y borrar.

use crate::dates::{self, to_iso};
use crate::db::new_id;
use crate::error::{Error, Result};
use crate::models::{
    date_column, instant_column, ExclusionReason, Movement, MovementKind, MovementSource, Part, Tag,
};
use crate::money::{Cents, Currency, FxRate};
use crate::services::{accounts, categories, exclusion, fx, receivables, refunds, repeated, rules, tags};
use crate::text::{clean, fold, join_present};
use crate::Db;
use chrono::{DateTime, NaiveDate, Utc};
use rusqlite::types::Value;
use rusqlite::{params, params_from_iter, Row};
use std::collections::HashMap;

const MAX_BULK: usize = 500;
const MAX_PARTS: usize = 19;

fn from_row(r: &Row<'_>) -> rusqlite::Result<Movement> {
    Ok(Movement {
        id: r.get("id")?,
        kind: r.get("kind")?,
        amount: r.get("amount")?,
        currency: r.get("currency")?,
        source: r.get("source")?,
        provider: r.get("provider")?,
        counterparty: r.get("counterparty")?,
        note: r.get("note")?,
        category_id: r.get("category_id")?,
        tags: vec![],
        occurred_at: instant_column(r, "occurred_at")?,
        created_at: instant_column(r, "created_at")?,
        reviewed: r.get::<_, Option<String>>("reviewed_at")?.is_some(),
        excluded: r.get::<_, Option<String>>("excluded_at")?.is_some(),
        excluded_reason: r.get("excluded_reason")?,
        fx_rate: r.get("fx_rate")?,
        fx_rate_date: match r.get::<_, Option<String>>("fx_rate_date")? {
            Some(_) => Some(date_column(r, "fx_rate_date")?),
            None => None,
        },
        recurring_id: r.get("recurring_id")?,
        transfer_of: r.get("transfer_of")?,
        account_id: r.get("account_id")?,
        to_account_id: r.get("to_account_id")?,
        installments: r.get("installments")?,
        parts: vec![],
        refund_of: r.get("refund_of")?,
        refunded: Cents::ZERO,
    })
}

// Buscar -----------------------------------------------------------------------

/// Filtro por algo que un movimiento puede no tener.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Pick {
    None,
    Is(String),
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Filter {
    pub from: Option<DateTime<Utc>>,
    pub to: Option<DateTime<Utc>>,
    pub kind: Option<MovementKind>,
    pub currency: Option<Currency>,
    pub category: Option<Pick>,
    pub tag: Option<Pick>,
    pub provider: Option<Pick>,
    /// Los de una cuenta propia, y lo que llegó a ella.
    pub account: Option<Pick>,
    /// `Some(true)` solo los no contabilizables; `Some(false)` solo los que cuentan.
    pub excluded: Option<bool>,
    pub reviewed: Option<bool>,
    /// Contraparte y nota, sin distinguir tildes ni mayúsculas.
    pub query: Option<String>,
    pub limit: Option<usize>,
    pub offset: usize,
}

impl Filter {
    pub fn month(period: dates::Period) -> Self {
        let (from, to) = period.range();
        Self { from: Some(from), to: Some(to), ..Default::default() }
    }
    /// Días de Lima, ambos inclusive.
    pub fn days(from: NaiveDate, to: NaiveDate) -> Self {
        let end = dates::lima_instant(to, 0, 0).map(|t| t + chrono::Duration::days(1) - chrono::Duration::milliseconds(1));
        Self { from: dates::lima_instant(from, 0, 0), to: end, ..Default::default() }
    }
    /// Lo que suma en los totales.
    pub fn counted(self) -> Self {
        Self { excluded: Some(false), ..self }
    }

    fn sql(&self) -> (String, Vec<Value>) {
        let mut cond = vec!["1".to_owned()];
        let mut args: Vec<Value> = vec![];
        let mut arg = |v: Value| {
            args.push(v);
            format!("?{}", args.len())
        };
        if let Some(t) = self.from {
            cond.push(format!("occurred_at >= {}", arg(to_iso(t).into())));
        }
        if let Some(t) = self.to {
            cond.push(format!("occurred_at <= {}", arg(to_iso(t).into())));
        }
        if let Some(k) = self.kind {
            cond.push(format!("kind = {}", arg(k.as_str().to_owned().into())));
        }
        if let Some(c) = self.currency {
            cond.push(format!("currency = {}", arg(c.code().to_owned().into())));
        }
        match &self.category {
            Some(Pick::None) => cond.push(
                "(category_id is null or id in (select movement_id from movement_parts where category_id is null))".into(),
            ),
            Some(Pick::Is(id)) => {
                let id = arg(id.clone().into());
                cond.push(format!("(category_id = {id} or id in (select movement_id from movement_parts where category_id = {id}))"));
            }
            None => {}
        }
        match &self.provider {
            Some(Pick::None) => cond.push("provider is null".into()),
            Some(Pick::Is(p)) => cond.push(format!("provider = {}", arg(p.clone().into()))),
            None => {}
        }
        match &self.account {
            Some(Pick::None) => cond.push("account_id is null".into()),
            Some(Pick::Is(id)) => {
                let id = arg(id.clone().into());
                cond.push(format!("(account_id = {id} or to_account_id = {id})"));
            }
            None => {}
        }
        match &self.tag {
            Some(Pick::None) => cond.push("id not in (select movement_id from movement_tags)".into()),
            Some(Pick::Is(id)) => cond.push(format!(
                "id in (select movement_id from movement_tags where tag_id = {})",
                arg(id.clone().into())
            )),
            None => {}
        }
        if let Some(x) = self.excluded {
            cond.push(format!("excluded_at is {}null", if x { "not " } else { "" }));
        }
        if let Some(x) = self.reviewed {
            cond.push(format!("reviewed_at is {}null", if x { "not " } else { "" }));
        }
        if let Some(q) = self.query.as_deref().map(str::trim).filter(|q| !q.is_empty()) {
            // instr y no LIKE: "100%" se busca tal cual.
            cond.push(format!(
                "instr(fold(coalesce(counterparty, '') || ' ' || coalesce(note, '')), {}) > 0",
                arg(fold(q).into())
            ));
        }
        (cond.join(" and "), args)
    }
}

/// Cuánto de un movimiento cuenta al mirar una sola categoría: su parte, o todo.
pub fn counted(m: &Movement, category: Option<&Pick>) -> Cents {
    let of = |id: Option<&str>| m.shares().into_iter().filter(|(c, _)| *c == id).map(|(_, a)| a).sum();
    match category {
        None => m.net(),
        Some(Pick::None) => of(None),
        Some(Pick::Is(id)) => of(Some(id)),
    }
}

/// Las partes y lo devuelto. Son pocos: se leen todos de una vez.
fn attach_shares(db: &Db, items: &mut [Movement]) -> Result<()> {
    let one = match items {
        [] => return Ok(()),
        [only] => Some(only.id.clone()),
        _ => None,
    };
    let mut parts: HashMap<String, Vec<Part>> = HashMap::new();
    let mut st = db.conn.prepare_cached(
        "select movement_id, category_id, amount from movement_parts where ?1 is null or movement_id = ?1 order by movement_id, position",
    )?;
    for row in st.query_map([&one], |r| Ok((r.get(0)?, Part { category_id: r.get(1)?, amount: r.get(2)? })))? {
        let (id, part) = row?;
        parts.entry(id).or_default().push(part);
    }
    let mut st = db.conn.prepare_cached(match one {
        Some(_) => "select refund_of, sum(amount) from movements where refund_of = ?1 group by 1",
        None => "select refund_of, sum(amount) from movements where refund_of is not null and ?1 is null group by 1",
    })?;
    let refunded: HashMap<String, Cents> =
        st.query_map([&one], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<_>>()?;
    if parts.is_empty() && refunded.is_empty() {
        return Ok(());
    }
    for m in items {
        m.parts = parts.remove(&m.id).unwrap_or_default();
        m.refunded = refunded.get(&m.id).copied().unwrap_or_default();
    }
    Ok(())
}

fn attach_tags(db: &Db, mut items: Vec<Movement>) -> Result<Vec<Movement>> {
    attach_shares(db, &mut items)?;
    let ids: Vec<&str> = items.iter().map(|m| m.id.as_str()).collect();
    let mut by_id: HashMap<String, Vec<Tag>> = tags::of_movements(db, &ids)?;
    for m in &mut items {
        m.tags = by_id.remove(&m.id).unwrap_or_default();
    }
    Ok(items)
}

/// Del más reciente al más antiguo.
pub fn list(db: &Db, filter: &Filter) -> Result<Vec<Movement>> {
    let (cond, args) = filter.sql();
    let page = match filter.limit {
        Some(n) => format!(" limit {n} offset {}", filter.offset),
        None => String::new(),
    };
    let sql = format!("select * from movements where {cond} order by occurred_at desc, id desc{page}");
    let mut st = db.conn.prepare_cached(&sql)?;
    let items = st.query_map(params_from_iter(args), from_row)?.collect::<rusqlite::Result<_>>()?;
    attach_tags(db, items)
}

pub fn count(db: &Db, filter: &Filter) -> Result<usize> {
    let (cond, args) = filter.sql();
    let sql = format!("select count(*) from movements where {cond}");
    let n: i64 = db.conn.prepare_cached(&sql)?.query_row(params_from_iter(args), |r| r.get(0))?;
    Ok(usize::try_from(n).unwrap_or(0))
}

pub fn get(db: &Db, id: &str) -> Result<Movement> {
    let mut st = db.conn.prepare_cached("select * from movements where id = ?1")?;
    let found = st.query_map([id], from_row)?.collect::<rusqlite::Result<Vec<_>>>()?;
    attach_tags(db, found)?.pop().ok_or_else(|| Error::not_found("El movimiento ya no existe"))
}

/// Bancos, tarjetas y billeteras que ya aparecen en los movimientos.
pub fn providers(db: &Db) -> Result<Vec<String>> {
    let mut st = db
        .conn
        .prepare_cached("select distinct provider from movements where provider <> '' order by fold(provider)")?;
    let rows = st.query_map([], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
    Ok(rows)
}

// Crear ------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct NewMovement {
    pub kind: MovementKind,
    pub amount: Cents,
    pub currency: Currency,
    pub source: MovementSource,
    pub provider: Option<String>,
    pub counterparty: Option<String>,
    pub note: Option<String>,
    /// `None` = la ponen las reglas.
    pub category_id: Option<String>,
    pub tag_ids: Vec<String>,
    /// `None` = ahora.
    pub occurred_at: Option<DateTime<Utc>>,
    /// Tipo de cambio que aplicó el banco, si el usuario lo sabe.
    pub fx_rate: Option<FxRate>,
    /// Documento del que salió y su fila dentro de él: identifica al movimiento
    /// para que volver a importar no lo duplique.
    pub document: Option<(String, i64)>,
    pub statement: Option<(String, i64)>,
    pub recurring: Option<(String, dates::Period)>,
    /// `None` = la que corresponda por su banco.
    pub account_id: Option<String>,
}

impl NewMovement {
    pub fn new(kind: MovementKind, amount: Cents) -> Self {
        Self {
            kind,
            amount,
            currency: Currency::Pen,
            source: MovementSource::Manual,
            provider: None,
            counterparty: None,
            note: None,
            category_id: None,
            tag_ids: vec![],
            occurred_at: None,
            fx_rate: None,
            document: None,
            statement: None,
            recurring: None,
            account_id: None,
        }
    }
    pub fn expense(amount: Cents) -> Self {
        Self::new(MovementKind::Expense, amount)
    }
    pub fn income(amount: Cents) -> Self {
        Self::new(MovementKind::Income, amount)
    }
    /// Lo escribió o lo aprobó el usuario, así que no pasa por "Por revisar".
    fn is_manual(&self) -> bool {
        self.source == MovementSource::Manual
    }
}

pub fn create(db: &Db, new: NewMovement) -> Result<Movement> {
    let id = insert(db, new)?.ok_or_else(|| Error::invalid("Ese movimiento ya estaba registrado"))?;
    get(db, &id)
}

/// Inserta con todas las reglas de negocio: categoría y etiquetas automáticas,
/// tipo de cambio, exclusión y espejo. `None` si ya estaba (misma fila del mismo
/// documento, estado de cuenta o recurrente).
pub fn insert(db: &Db, new: NewMovement) -> Result<Option<String>> {
    if !new.amount.is_positive() {
        return Err(Error::invalid("El monto debe ser mayor que cero"));
    }
    if new.fx_rate.is_some() && new.currency != Currency::Usd {
        return Err(Error::invalid("El tipo de cambio solo aplica a movimientos en dólares"));
    }
    let manual = new.is_manual();
    let provider = clean(new.provider.as_deref());
    let counterparty = clean(new.counterparty.as_deref());
    let note = clean(new.note.as_deref());
    let text = join_present(&[counterparty.as_deref(), note.as_deref()]);
    let occurred_at = new.occurred_at.unwrap_or_else(|| db.now());

    db.tx(|| {
        // Lo escrito a mano se respeta tal cual; solo lo importado se excluye solo.
        let excluded = if manual {
            None
        } else {
            exclusion::detect(counterparty.as_deref(), note.as_deref(), &exclusion::own_names(db)?)
        };
        let category_id = match &new.category_id {
            Some(id) => {
                categories::require_kind(db, id, new.kind)?;
                Some(id.clone())
            }
            None => rules::categorize(db, new.kind, text.as_deref())?,
        };
        tags::require_all(db, &new.tag_ids)?;
        let rate = fx::resolve(db, new.currency, occurred_at, new.fx_rate)?;
        let (doc, doc_row) = new.document.clone().map_or((None, 0), |(d, r)| (Some(d), r));
        let (stmt_ref, stmt_row) = new.statement.clone().unzip();
        let (rec_id, rec_period) = new.recurring.clone().unzip();
        let id = new_id();
        let now = db.now_iso();
        let inserted = db.conn.execute(
            "insert into movements (id, kind, amount, currency, source, provider, counterparty, note, category_id,
                                    occurred_at, created_at, reviewed_at, excluded_at, excluded_reason,
                                    fx_rate, fx_rate_date, fx_rate_source, document_id, document_row,
                                    statement_ref, statement_row, recurring_id, recurring_period)
             values (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20, ?21, ?22, ?23)
             on conflict do nothing",
            params![
                id,
                new.kind,
                new.amount,
                new.currency,
                new.source,
                provider,
                counterparty,
                note,
                category_id,
                to_iso(occurred_at),
                now,
                manual.then_some(&now),
                excluded.map(|_| &now),
                excluded,
                rate.as_ref().map(|r| r.rate),
                rate.as_ref().map(|r| r.date.to_string()),
                rate.as_ref().map(|r| r.source.as_str()),
                doc,
                doc_row,
                stmt_ref,
                stmt_row,
                rec_id,
                rec_period,
            ],
        )?;
        if inserted == 0 {
            return Ok(None);
        }
        tags::attach(db, &id, &new.tag_ids)?;
        rules::auto_tag(db, &id, text.as_deref())?;
        if new.account_id.is_some() {
            accounts::assign(db, &get(db, &id)?, new.account_id.as_deref())?;
        }
        accounts::place(db, Some(&id))?;
        if excluded == Some(ExclusionReason::OwnTransfer) && new.kind == MovementKind::Expense {
            exclusion::create_mirrors(db, Some(std::slice::from_ref(&id)))?;
        }
        if !manual && excluded.is_none() && new.kind == MovementKind::Income {
            refunds::recognize(db, &id)?;
        }
        // El recurrente y el aviso del banco del mismo pago son uno solo.
        let may_repeat = excluded.is_none() && (new.document.is_some() || new.statement.is_some() || new.recurring.is_some());
        Ok(Some(if may_repeat { repeated::settle(db, &id)? } else { id }))
    })
}

// Editar -----------------------------------------------------------------------

/// Cambios a un movimiento. `None` = no tocar; en los campos opcionales,
/// `Some(None)` = dejar vacío.
#[derive(Debug, Clone, Default)]
pub struct Patch {
    pub amount: Option<Cents>,
    pub occurred_at: Option<DateTime<Utc>>,
    pub counterparty: Option<Option<String>>,
    pub note: Option<Option<String>>,
    pub provider: Option<Option<String>>,
    pub category_id: Option<Option<String>>,
    pub tag_ids: Option<Vec<String>>,
    pub excluded: Option<bool>,
    /// La que aplicó el banco; `Some(None)` = volver a la de SUNAT.
    pub fx_rate: Option<Option<FxRate>>,
    pub kind: Option<MovementKind>,
    pub currency: Option<Currency>,
    pub account_id: Option<Option<String>>,
    /// A qué cuenta propia llegó. Con una, deja de contar como gasto.
    pub to_account_id: Option<Option<String>>,
    pub installments: Option<Option<u32>>,
    /// Cuánto es de otras categorías; vacío = todo de la suya.
    pub parts: Option<Vec<Part>>,
    /// La compra que devuelve. Con una, deja de contar como ingreso.
    pub refund_of: Option<Option<String>>,
}

/// Lo que ata a un movimiento a otra cosa que dejaría de cuadrar si cambiara de
/// tipo o de moneda.
fn tied_to(db: &Db, id: &str) -> Result<Option<&'static str>> {
    for (sql, what) in [
        ("select 1 from receivable_payments where movement_id = ?1", "es el cobro de algo que te deben"),
        ("select 1 from rhe_receipts where movement_id = ?1", "es el ingreso de un recibo por honorarios"),
        ("select 1 from rhe_drafts where movement_id = ?1", "es el ingreso de un recibo por emitir"),
        ("select 1 from donation_receipts where linked_movement_id = ?1", "tiene un recibo de donación"),
        ("select 1 from movements where transfer_of = ?1 or (id = ?1 and transfer_of is not null)", "es un pase entre tus cuentas"),
        ("select 1 from movement_parts where movement_id = ?1", "está repartido entre categorías"),
        ("select 1 from movements where refund_of = ?1", "tiene una devolución"),
        ("select 1 from movements where id = ?1 and refund_of is not null", "es la devolución de una compra"),
    ] {
        if db.conn.prepare_cached(sql)?.exists([id])? {
            return Ok(Some(what));
        }
    }
    Ok(None)
}

/// Corrige el tipo y la moneda. La categoría es de un tipo, así que al pasar de
/// gasto a ingreso se busca otra vez.
fn retype(db: &Db, m: &Movement, kind: MovementKind, currency: Currency) -> Result<()> {
    if let Some(what) = tied_to(db, &m.id)? {
        return Err(Error::invalid(format!("No se puede cambiar el tipo ni la moneda: {what}")));
    }
    if kind != m.kind {
        let category = rules::categorize(db, kind, rules::searchable(m).as_deref())?;
        db.conn.execute("update movements set kind = ?1, category_id = ?2 where id = ?3", params![kind, category, m.id])?;
    }
    if currency != m.currency {
        db.conn.execute("update movements set currency = ?1 where id = ?2", params![currency, m.id])?;
    }
    Ok(())
}

pub fn update(db: &Db, id: &str, patch: Patch) -> Result<Movement> {
    db.tx(|| {
        let mut current = get(db, id)?;
        let c = &db.conn;
        let (kind, currency) = (patch.kind.unwrap_or(current.kind), patch.currency.unwrap_or(current.currency));
        let other_currency = currency != current.currency;
        if kind != current.kind || other_currency {
            retype(db, &current, kind, currency)?;
            current = get(db, id)?;
        }
        if let Some(amount) = patch.amount {
            if !amount.is_positive() {
                return Err(Error::invalid("El monto debe ser mayor que cero"));
            }
            c.execute("update movements set amount = ?1 where id = ?2", params![amount, id])?;
            receivables::movement_amount_changed(db, id, current.amount, amount)?;
        }
        for (column, value) in
            [("counterparty", &patch.counterparty), ("note", &patch.note), ("provider", &patch.provider)]
        {
            if let Some(v) = value {
                c.execute(
                    &format!("update movements set {column} = ?1 where id = ?2"),
                    params![clean(v.as_deref()), id],
                )?;
            }
        }
        let occurred_at = patch.occurred_at.unwrap_or(current.occurred_at);
        if patch.occurred_at.is_some() {
            c.execute("update movements set occurred_at = ?1 where id = ?2", [&to_iso(occurred_at), id])?;
        }
        if patch.fx_rate.flatten().is_some() && currency != Currency::Usd {
            return Err(Error::invalid("El tipo de cambio solo aplica a movimientos en dólares"));
        }
        // Al cambiar la fecha, la tasa de SUNAT del otro día ya no corresponde; la que
        // escribió la persona, sí.
        if patch.fx_rate.is_some() || patch.occurred_at.is_some() || other_currency {
            let written = match patch.fx_rate {
                Some(rate) => rate,
                None => fx::written(db, id)?,
            };
            fx::store_on(db, id, fx::resolve(db, currency, occurred_at, written)?)?;
        }
        if let Some(ids) = &patch.tag_ids {
            tags::require_all(db, ids)?;
            tags::replace(db, id, ids)?;
        }
        if let Some(category_id) = &patch.category_id {
            set_category(db, &current, category_id.as_deref())?;
        }
        if let Some(excluded) = patch.excluded {
            set_excluded(db, &current, excluded)?;
        }
        if let Some(parts) = &patch.parts {
            set_parts(db, &get(db, id)?, parts)?;
        }
        if let Some(purchase) = &patch.refund_of {
            refunds::set(db, &get(db, id)?, purchase.as_deref())?;
        }
        if let Some(n) = patch.installments {
            let n = n.filter(|n| *n > 1);
            if n.is_some_and(|n| n > 60) {
                return Err(Error::invalid("Las cuotas van de 1 a 60"));
            }
            c.execute("update movements set installments = ?1 where id = ?2", params![n, id])?;
        }
        // Con otro banco u otra moneda, la cuenta de antes ya no es la suya.
        let moved = other_currency || patch.provider.as_ref().is_some_and(|p| clean(p.as_deref()) != current.provider);
        if moved {
            c.execute("update movements set account_id = null, to_account_id = null where id = ?1", [id])?;
        }
        if let Some(account) = &patch.account_id {
            accounts::assign(db, &get(db, id)?, account.as_deref())?;
        }
        if let Some(account) = &patch.to_account_id {
            accounts::send_to(db, &get(db, id)?, account.as_deref())?;
        }
        if moved || patch.excluded.is_some() {
            accounts::place(db, Some(id))?;
        }
        let now = get(db, id)?;
        check_shares(db, &now)?;
        Ok(now)
    })
}

/// Las partes y las devoluciones caben en lo que se pagó.
fn check_shares(db: &Db, m: &Movement) -> Result<()> {
    let parted: Cents = m.parts.iter().map(|p| p.amount).sum();
    if !m.parts.is_empty() && parted >= m.amount {
        let left = "Las partes deben sumar menos que el total: lo que queda es de la categoría principal";
        return Err(Error::invalid(left));
    }
    if m.refunded > m.amount {
        return Err(Error::invalid("Lo devuelto no puede ser más que la compra"));
    }
    match &m.refund_of {
        Some(purchase) => check_shares(db, &get(db, purchase)?),
        None => Ok(()),
    }
}

/// Reparte un movimiento entre categorías. Decidirlo es haberlo mirado.
fn set_parts(db: &Db, m: &Movement, parts: &[Part]) -> Result<()> {
    if parts.len() > MAX_PARTS {
        return Err(Error::invalid(format!("Hasta {} categorías por movimiento", MAX_PARTS + 1)));
    }
    let mut seen = vec![m.category_id.as_deref()];
    for p in parts {
        if !p.amount.is_positive() {
            return Err(Error::invalid("Cada parte debe ser mayor que cero"));
        }
        let Some(id) = p.category_id.as_deref() else {
            return Err(Error::invalid("Elige la categoría de cada parte"));
        };
        categories::require_kind(db, id, m.kind)?;
        if seen.contains(&Some(id)) {
            return Err(Error::invalid("Cada categoría va una sola vez"));
        }
        seen.push(Some(id));
    }
    db.conn.execute("delete from movement_parts where movement_id = ?1", [&m.id])?;
    let mut st =
        db.conn.prepare_cached("insert into movement_parts (movement_id, position, category_id, amount) values (?1, ?2, ?3, ?4)")?;
    for (i, p) in parts.iter().enumerate() {
        st.execute(params![m.id, i as i64, p.category_id, p.amount])?;
    }
    set_reviewed(db, std::slice::from_ref(&m.id), true)?;
    Ok(())
}

/// Decidir la categoría es haberlo mirado: sale de "Por revisar".
fn set_category(db: &Db, m: &Movement, category_id: Option<&str>) -> Result<()> {
    if m.category_id.as_deref() == category_id {
        return Ok(());
    }
    if let Some(id) = category_id {
        categories::require_kind(db, id, m.kind)?;
    }
    db.conn.execute(
        "update movements set category_id = ?1, reviewed_at = coalesce(reviewed_at, ?2) where id = ?3",
        params![category_id, db.now_iso(), m.id],
    )?;
    // Si ya era una de sus partes, ahora es la principal.
    db.conn.execute("delete from movement_parts where movement_id = ?1 and category_id is ?2", params![m.id, category_id])?;
    Ok(())
}

fn set_excluded(db: &Db, m: &Movement, excluded: bool) -> Result<()> {
    if m.excluded == excluded {
        return Ok(());
    }
    let now = db.now_iso();
    if excluded {
        db.conn.execute(
            "update movements set excluded_at = ?1, excluded_reason = null, reviewed_at = coalesce(reviewed_at, ?1)
              where id = ?2",
            [&now, &m.id],
        )?;
        receivables::movement_excluded(db, &m.id)?;
    } else {
        db.conn.execute(
            "update movements set excluded_at = null, excluded_reason = null, reincluded_at = ?1, to_account_id = null, refund_of = null,
                                  reviewed_at = coalesce(reviewed_at, ?1) where id = ?2",
            [&now, &m.id],
        )?;
        exclusion::delete_mirror(db, &m.id)?;
    }
    Ok(())
}

/// Un mismo cambio sobre varios movimientos.
#[derive(Debug, Clone, Default)]
pub struct Bulk {
    pub category_id: Option<Option<String>>,
    pub add_tag_ids: Vec<String>,
    pub remove_tag_ids: Vec<String>,
    pub excluded: Option<bool>,
    pub reviewed: Option<bool>,
    pub account_id: Option<String>,
}

/// Todo o nada. Devuelve los que no cambiaron: la categoría es del otro tipo, o la
/// cuenta es de otra moneda.
pub fn bulk(db: &Db, ids: &[String], change: &Bulk) -> Result<Vec<String>> {
    if ids.is_empty() || ids.len() > MAX_BULK {
        return Err(Error::invalid(format!("Elige entre 1 y {MAX_BULK} movimientos")));
    }
    tags::require_all(db, &change.add_tag_ids)?;
    db.tx(|| {
        let category_kind = match &change.category_id {
            Some(Some(id)) => Some(categories::get(db, id)?.kind),
            _ => None,
        };
        let account = change.account_id.as_deref().map(|id| accounts::get(db, id)).transpose()?;
        let mut skipped = vec![];
        for id in ids {
            // Un espejo puede haberse borrado al reincluir su salida en este mismo lote.
            let m = match get(db, id) {
                Ok(m) => m,
                Err(Error::NotFound(_)) => continue,
                Err(e) => return Err(e),
            };
            if let Some(category_id) = &change.category_id {
                if category_kind.is_some_and(|k| k != m.kind) {
                    skipped.push(id.clone());
                } else {
                    set_category(db, &m, category_id.as_deref())?;
                }
            }
            if let Some(excluded) = change.excluded {
                set_excluded(db, &m, excluded)?;
                accounts::place(db, Some(id))?;
            }
            match &account {
                Some(a) if a.holds(m.currency) && m.to_account_id.as_ref() != Some(&a.id) => {
                    accounts::assign(db, &m, Some(&a.id))?;
                }
                Some(_) => skipped.push(id.clone()),
                None => {}
            }
            tags::attach(db, id, &change.add_tag_ids)?;
            tags::detach(db, id, &change.remove_tag_ids)?;
        }
        if let Some(reviewed) = change.reviewed {
            set_reviewed(db, ids, reviewed)?;
        }
        Ok(skipped)
    })
}

/// Borra el movimiento y, si tenía un recibo por emitir, lo descarta. Si lo creó
/// un recurrente, ese mes no se vuelve a crear.
pub fn delete(db: &Db, id: &str) -> Result<()> {
    db.tx(|| {
        db.conn.execute(
            "insert or ignore into recurring_skips (recurring_id, period)
             select recurring_id, recurring_period from movements
              where id = ?1 and recurring_id is not null and recurring_period is not null",
            [id],
        )?;
        db.conn.execute(
            "update rhe_drafts set status = 'discarded', updated_at = ?1 where movement_id = ?2 and status = 'pending'",
            [&db.now_iso(), id],
        )?;
        // Sin la compra, su devolución vuelve a ser un ingreso.
        db.conn.execute("update movements set excluded_at = null, refund_of = null where refund_of = ?1", [id])?;
        if db.conn.execute("delete from movements where id = ?1", [id])? == 0 {
            return Err(Error::not_found("El movimiento ya no existe"));
        }
        Ok(())
    })
}

// Por revisar ------------------------------------------------------------------

/// Revisar es dar el visto bueno; nunca cambia los totales.
pub fn set_reviewed(db: &Db, ids: &[String], reviewed: bool) -> Result<usize> {
    db.tx(|| {
        let now = db.now_iso();
        let mut st = db.conn.prepare_cached(if reviewed {
            "update movements set reviewed_at = ?1 where id = ?2 and reviewed_at is null"
        } else {
            "update movements set reviewed_at = null where ?1 <> '' and id = ?2 and reviewed_at is not null"
        })?;
        ids.iter().try_fold(0, |n, id| Ok(n + st.execute([&now, id])?))
    })
}

/// Marca todo lo pendiente y devuelve los ids, para poder deshacer.
pub fn review_all(db: &Db) -> Result<Vec<String>> {
    let ids: Vec<String> = list(db, &Filter { reviewed: Some(false), ..Default::default() })?
        .into_iter()
        .map(|m| m.id)
        .collect();
    set_reviewed(db, &ids, true)?;
    Ok(ids)
}

/// Categoría sugerida para los que no tienen: la última que el usuario usó con
/// la misma contraparte y tipo; si no hay, la que dirían las reglas.
pub fn suggest_categories(db: &Db, items: &[Movement]) -> Result<HashMap<String, String>> {
    let mut out = HashMap::new();
    if items.iter().all(|m| m.category_id.is_some()) {
        return Ok(out);
    }
    // Una sola pasada: `fold` no usa índices y buscar uno por uno recorría la tabla cada vez.
    let mut last: HashMap<(String, MovementKind), String> = HashMap::new();
    let mut stmt = db.conn.prepare_cached(
        "select counterparty, kind, category_id from movements
          where counterparty is not null and category_id is not null
          order by occurred_at desc",
    )?;
    for row in stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get(1)?, r.get(2)?)))? {
        let (who, kind, category) = row?;
        last.entry((fold(&who), kind)).or_insert(category);
    }
    for m in items.iter().filter(|m| m.category_id.is_none()) {
        let by_history = m.counterparty.as_deref().and_then(|c| last.get(&(fold(c), m.kind)).cloned());
        let suggested = match by_history {
            Some(id) => Some(id),
            None => rules::categorize(db, m.kind, rules::searchable(m).as_deref())?,
        };
        if let Some(id) = suggested {
            out.insert(m.id.clone(), id);
        }
    }
    Ok(out)
}

/// Fecha con la que abre el formulario: hoy, o el mismo día del mes que se mira.
pub fn default_date(viewed: Option<dates::Period>, today: NaiveDate) -> NaiveDate {
    use chrono::Datelike;
    viewed.map_or(today, |p| p.day_clamped(today.day()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dates::{from_iso, lima_noon, parse_date, Period};
    use crate::services::categories as cats;

    fn db() -> Db {
        Db::in_memory().unwrap().with_clock(|| from_iso("2026-07-15T17:00:00Z").unwrap())
    }
    fn cat(db: &Db, name: &str, kind: MovementKind) -> String {
        cats::list(db).unwrap().into_iter().find(|c| c.name == name && c.kind == kind).unwrap().id
    }
    fn on(date: &str) -> Option<DateTime<Utc>> {
        Some(lima_noon(parse_date(date).unwrap()))
    }
    fn who(m: &[Movement]) -> Vec<&str> {
        m.iter().filter_map(|m| m.counterparty.as_deref()).collect()
    }
    fn imported(who: &str, cents: i64) -> NewMovement {
        NewMovement {
            source: MovementSource::Email,
            counterparty: Some(who.into()),
            provider: Some("BCP".into()),
            ..NewMovement::expense(Cents(cents))
        }
    }

    #[test]
    fn valida_monto_categoria_y_tipo_de_cambio() {
        let db = db();
        assert!(create(&db, NewMovement::expense(Cents(0))).is_err());
        let salary = cat(&db, "Sueldo", MovementKind::Income);
        assert!(create(&db, NewMovement { category_id: Some(salary), ..NewMovement::expense(Cents(1)) }).is_err());
        assert!(create(&db, NewMovement { fx_rate: Some(FxRate(37_000)), ..NewMovement::expense(Cents(1)) }).is_err());
        assert_eq!(count(&db, &Filter::default()).unwrap(), 0);
    }

    #[test]
    fn lo_manual_nace_revisado_y_lo_importado_queda_por_revisar() {
        let db = db();
        assert!(create(&db, NewMovement::expense(Cents(100))).unwrap().reviewed);
        assert!(!create(&db, imported("Tambo", 100)).unwrap().reviewed);
    }

    #[test]
    fn lo_manual_nunca_se_excluye_solo() {
        let db = db();
        let text = Some("Pago tarjeta".to_owned());
        assert!(!create(&db, NewMovement { counterparty: text, ..NewMovement::expense(Cents(1)) }).unwrap().excluded);
        let m = create(&db, imported("Pago tarjeta ****1234", 100)).unwrap();
        assert_eq!(m.excluded_reason, Some(ExclusionReason::CardPayment));
        assert!(!m.reviewed, "aparece en Por revisar con su motivo");
    }

    #[test]
    fn la_misma_fila_de_un_documento_no_se_duplica() {
        let db = db();
        db.conn
            .execute(
                "insert into documents (id, source, external_id, content_type, received_at, status, created_at)
                 values ('d', 'email', 'x', 'text/html', '', 'done', '')",
                [],
            )
            .unwrap();
        let row = |n| NewMovement { document: Some(("d".into(), n)), ..imported("Tambo", 100) };
        assert!(insert(&db, row(0)).unwrap().is_some());
        assert!(insert(&db, row(0)).unwrap().is_none());
        assert!(insert(&db, row(1)).unwrap().is_some());
    }

    #[test]
    fn busca_sin_tildes_y_sin_comodines() {
        let db = db();
        create(&db, imported("Café 100%", 100)).unwrap();
        create(&db, NewMovement { note: Some("cafetera".into()), ..imported("Otro", 100) }).unwrap();
        let q = |s: &str| count(&db, &Filter { query: Some(s.into()), ..Default::default() }).unwrap();
        assert_eq!((q("CAFE"), q("100%"), q("%"), q("_"), q("  ")), (2, 1, 1, 0, 2));
    }

    #[test]
    fn filtra_por_mes_de_lima_y_ordena_del_mas_nuevo() {
        let db = db();
        for (name, at) in [("jun", "2026-07-01T04:59:59Z"), ("jul1", "2026-07-01T05:00:00Z"), ("jul2", "2026-08-01T04:59:59Z")] {
            create(&db, NewMovement { occurred_at: from_iso(at), ..imported(name, 100) }).unwrap();
        }
        let july = list(&db, &Filter::month(Period::parse("2026-07").unwrap())).unwrap();
        assert_eq!(who(&july), ["jul2", "jul1"]);
        let page = list(&db, &Filter { limit: Some(1), offset: 1, ..Default::default() }).unwrap();
        assert_eq!(who(&page), ["jul1"]);
    }

    #[test]
    fn filtra_por_lo_que_falta() {
        let db = db();
        let tag = tags::create(&db, "viaje").unwrap();
        create(&db, NewMovement { tag_ids: vec![tag.id.clone()], ..imported("con", 100) }).unwrap();
        create(&db, NewMovement { counterparty: Some("sin".into()), ..NewMovement::expense(Cents(100)) }).unwrap();
        let f = |f: Filter| list(&db, &f).unwrap().into_iter().filter_map(|m| m.counterparty).collect::<Vec<_>>();
        assert_eq!(f(Filter { tag: Some(Pick::None), ..Default::default() }), ["sin"]);
        assert_eq!(f(Filter { tag: Some(Pick::Is(tag.id)), ..Default::default() }), ["con"]);
        assert_eq!(f(Filter { provider: Some(Pick::None), ..Default::default() }), ["sin"]);
        assert_eq!(f(Filter { provider: Some(Pick::Is("BCP".into())), ..Default::default() }), ["con"]);
        assert_eq!(f(Filter { reviewed: Some(false), ..Default::default() }), ["con"]);
    }

    #[test]
    fn editar_solo_cambia_lo_pedido() {
        let db = db();
        let food = cat(&db, "Comida", MovementKind::Expense);
        let m = create(&db, NewMovement {
            note: Some("nota".into()),
            category_id: Some(food.clone()),
            ..imported("Tambo", 100)
        })
        .unwrap();
        let e = update(&db, &m.id, Patch { amount: Some(Cents(250)), ..Default::default() }).unwrap();
        assert_eq!((e.amount, e.note.as_deref(), e.category_id.as_deref()), (Cents(250), Some("nota"), Some(food.as_str())));
        assert!(!e.reviewed, "cambiar el monto no es decidir");
        let e = update(&db, &m.id, Patch { note: Some(None), category_id: Some(None), ..Default::default() }).unwrap();
        assert_eq!((e.note, e.category_id, e.reviewed), (None, None, true));
    }

    #[test]
    fn excluir_a_mano_y_volver_a_contar() {
        let db = db();
        let m = create(&db, imported("Pago tarjeta ****1", 100)).unwrap();
        let on = update(&db, &m.id, Patch { excluded: Some(false), ..Default::default() }).unwrap();
        assert_eq!((on.excluded, on.excluded_reason, on.reviewed), (false, None, true));
        assert!(exclusion::card_payment_candidates(&db).unwrap().is_empty(), "no se vuelve a proponer");
        let off = update(&db, &m.id, Patch { excluded: Some(true), ..Default::default() }).unwrap();
        assert_eq!((off.excluded, off.excluded_reason), (true, None));
    }

    #[test]
    fn una_edicion_que_falla_no_deja_nada_a_medias() {
        let db = db();
        let m = create(&db, imported("Tambo", 100)).unwrap();
        let bad = Patch { amount: Some(Cents(999)), category_id: Some(Some("no-existe".into())), ..Default::default() };
        assert!(update(&db, &m.id, bad).is_err());
        assert_eq!(get(&db, &m.id).unwrap().amount, Cents(100));
    }

    #[test]
    fn el_cambio_masivo_salta_los_del_otro_tipo() {
        let db = db();
        let food = cat(&db, "Comida", MovementKind::Expense);
        let tag = tags::create(&db, "viaje").unwrap();
        let e = create(&db, imported("Tambo", 100)).unwrap();
        let i = create(&db, NewMovement { kind: MovementKind::Income, ..imported("Cliente", 100) }).unwrap();
        let ids = [e.id.clone(), i.id.clone()];
        let change = Bulk { category_id: Some(Some(food.clone())), add_tag_ids: vec![tag.id.clone()], ..Default::default() };
        assert_eq!(bulk(&db, &ids, &change).unwrap(), vec![i.id.clone()]);
        assert_eq!(get(&db, &e.id).unwrap().category_id, Some(food));
        assert_eq!(get(&db, &i.id).unwrap().tags, vec![tag.clone()]);
        // Un "sin revisar" explícito gana sobre la revisión implícita.
        let change = Bulk { excluded: Some(true), reviewed: Some(false), remove_tag_ids: vec![tag.id], ..Default::default() };
        bulk(&db, &ids, &change).unwrap();
        let e = get(&db, &e.id).unwrap();
        assert_eq!((e.excluded, e.reviewed, e.tags.len()), (true, false, 0));
        assert!(bulk(&db, &[], &change).is_err());
    }

    #[test]
    fn revisar_todo_y_deshacer() {
        let db = db();
        create(&db, imported("a", 1)).unwrap();
        create(&db, imported("b", 1)).unwrap();
        let ids = review_all(&db).unwrap();
        assert_eq!(ids.len(), 2);
        assert_eq!(set_reviewed(&db, &ids, false).unwrap(), 2);
        assert_eq!(count(&db, &Filter { reviewed: Some(false), ..Default::default() }).unwrap(), 2);
    }

    #[test]
    fn sugiere_la_ultima_categoria_usada_con_esa_contraparte() {
        let db = db();
        let (food, health) = (cat(&db, "Comida", MovementKind::Expense), cat(&db, "Salud", MovementKind::Expense));
        for (date, c) in [("2026-07-01", &food), ("2026-07-02", &health)] {
            create(&db, NewMovement { category_id: Some(c.clone()), occurred_at: on(date), ..imported("Tambo", 1) }).unwrap();
        }
        let new = create(&db, imported("TAMBO", 1)).unwrap();
        let s = suggest_categories(&db, std::slice::from_ref(&new)).unwrap();
        assert_eq!(s.get(&new.id), Some(&health));
        let income = create(&db, NewMovement { kind: MovementKind::Income, ..imported("Tambo", 1) }).unwrap();
        assert!(suggest_categories(&db, &[income]).unwrap().is_empty());
    }

    #[test]
    fn la_fecha_por_defecto_sigue_al_mes_que_se_mira() {
        let today = parse_date("2026-01-31").unwrap();
        assert_eq!(default_date(None, today), today);
        assert_eq!(default_date(Period::parse("2026-02"), today), parse_date("2026-02-28").unwrap());
    }

    #[test]
    fn borrar_dos_veces_avisa() {
        let db = db();
        let m = create(&db, NewMovement::expense(Cents(1))).unwrap();
        delete(&db, &m.id).unwrap();
        assert!(matches!(delete(&db, &m.id), Err(Error::NotFound(_))));
    }

    #[test]
    fn corrige_el_tipo_y_la_moneda() {
        let db = db();
        fx::save(&db, db.today(), FxRate(37_000), FxRate(37_500)).unwrap();
        let food = cat(&db, "Comida", MovementKind::Expense);
        let m = create(&db, NewMovement { category_id: Some(food), ..NewMovement::expense(Cents(1_000)) }).unwrap();
        let patch = Patch { kind: Some(MovementKind::Income), currency: Some(Currency::Usd), ..Default::default() };
        let fixed = update(&db, &m.id, patch).unwrap();
        assert_eq!((fixed.kind, fixed.currency, fixed.category_id), (MovementKind::Income, Currency::Usd, None));
        assert!(fixed.fx_rate.is_some(), "ahora necesita con qué convertirse");
        let back = update(&db, &m.id, Patch { currency: Some(Currency::Pen), ..Default::default() }).unwrap();
        assert_eq!((back.currency, back.fx_rate), (Currency::Pen, None));
    }

    #[test]
    fn la_tasa_escrita_a_mano_se_conserva_hasta_que_se_borra() {
        let db = db();
        fx::save(&db, parse_date("2026-07-10").unwrap(), FxRate(36_000), FxRate(36_500)).unwrap();
        fx::save(&db, parse_date("2026-07-12").unwrap(), FxRate(37_000), FxRate(37_500)).unwrap();
        let new = NewMovement { currency: Currency::Usd, occurred_at: on("2026-07-10"), ..NewMovement::expense(Cents(1_000)) };
        let m = create(&db, new).unwrap();
        assert_eq!(m.fx_rate, Some(FxRate(36_500)));
        let rate = |r| Patch { fx_rate: Some(r), ..Default::default() };
        let day = |s| Patch { occurred_at: on(s), ..Default::default() };
        assert_eq!(update(&db, &m.id, day("2026-07-12")).unwrap().fx_rate, Some(FxRate(37_500)));
        update(&db, &m.id, rate(Some(FxRate(40_000)))).unwrap();
        assert_eq!(update(&db, &m.id, day("2026-07-10")).unwrap().fx_rate, Some(FxRate(40_000)));
        assert_eq!(update(&db, &m.id, rate(None)).unwrap().fx_rate, Some(FxRate(36_500)), "vuelve a la de SUNAT");
    }
}
