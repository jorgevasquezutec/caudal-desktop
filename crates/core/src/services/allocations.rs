//! Apartados: qué parte de cada ingreso va a algo (diezmo, ahorro, impuestos...).
//!
//! Cada mes tiene lo que corresponde (un porcentaje de los ingresos) y lo ya
//! apartado: gastos que calzan, recibos de donación, marcas a mano y pagos a
//! SUNAT. La diferencia se arrastra desde el mes de inicio, también entre años.

use crate::dates::{lima_date, Period};
use crate::db::new_id;
use crate::error::{Error, Result};
use crate::models::{json_column, text_enum, Category, Movement, MovementKind};
use crate::money::{Cents, Currency, Percent};
use crate::services::movements::Filter;
use crate::services::{categories, donation_receipts, movements};
use crate::text::{clean, fold};
use crate::Db;
use chrono::NaiveDate;
use rusqlite::{params, OptionalExtension, Row};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};

const MAX_PATTERNS: usize = 30;
const MAX_CONCEPTS: usize = 20;
const MAX_NOTE: usize = 200;

text_enum!(
    /// Todo ingreso, o solo los que tienen un recibo por honorarios.
    IncomeScope { All = "all", RhOnly = "rh_only" }
);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Allocation {
    pub id: String,
    pub name: String,
    /// 0 = aún sin definir.
    pub percent: Percent,
    pub enabled: bool,
    /// Los meses anteriores ni deben ni cuentan.
    pub starts_on: Period,
    pub income_scope: IncomeScope,
    /// Descontar `rh_tax_percent` del bruto del recibo antes de aplicar el porcentaje.
    pub rh_tax_first: bool,
    pub rh_tax_percent: Percent,
    pub excluded_income_category_ids: Vec<String>,
    pub payment_category_ids: Vec<String>,
    /// La contraparte del gasto contiene uno de estos textos.
    pub payment_counterparty_patterns: Vec<String>,
    /// Los pagos y retenciones de renta también cuentan como apartado.
    pub count_sunat_payments: bool,
    /// Conceptos de recibo que cuentan aquí. Vacío = no usa recibos.
    pub receipt_concepts: Vec<String>,
    pub sort_order: i64,
}

impl Allocation {
    /// Uno nuevo con los valores por defecto, para que el formulario lo complete.
    pub fn draft(name: impl Into<String>, starts_on: Period) -> Self {
        Self {
            id: String::new(),
            name: name.into(),
            percent: Percent(0),
            enabled: true,
            starts_on,
            income_scope: IncomeScope::All,
            rh_tax_first: false,
            rh_tax_percent: Percent(800),
            excluded_income_category_ids: vec![],
            payment_category_ids: vec![],
            payment_counterparty_patterns: vec![],
            count_sunat_payments: false,
            receipt_concepts: vec![],
            sort_order: 0,
        }
    }

    /// Sobre cuánto se aplica el porcentaje; `None` si ese ingreso no le toca.
    fn base(&self, amount: Cents, from_receipt: bool) -> Option<Cents> {
        match self.income_scope {
            _ if from_receipt && self.rh_tax_first => Some(amount.percent(Percent(10_000 - self.rh_tax_percent.0))),
            IncomeScope::RhOnly if !from_receipt => None,
            _ => Some(amount),
        }
    }
}

fn from_row(r: &Row<'_>) -> rusqlite::Result<Allocation> {
    Ok(Allocation {
        id: r.get("id")?,
        name: r.get("name")?,
        percent: r.get("percent")?,
        enabled: r.get("enabled")?,
        starts_on: r.get("starts_on")?,
        income_scope: r.get("income_scope")?,
        rh_tax_first: r.get("rh_tax_first")?,
        rh_tax_percent: r.get("rh_tax_percent")?,
        excluded_income_category_ids: json_column(r, "excluded_income_category_ids")?,
        payment_category_ids: json_column(r, "payment_category_ids")?,
        payment_counterparty_patterns: json_column(r, "payment_counterparty_patterns")?,
        count_sunat_payments: r.get("count_sunat_payments")?,
        receipt_concepts: json_column(r, "receipt_concepts")?,
        sort_order: r.get("sort_order")?,
    })
}

pub fn list(db: &Db) -> Result<Vec<Allocation>> {
    let mut st = db.conn.prepare_cached("select * from allocations order by sort_order, created_at, rowid")?;
    let rows = st.query_map([], from_row)?.collect::<rusqlite::Result<_>>()?;
    Ok(rows)
}

pub fn get(db: &Db, id: &str) -> Result<Allocation> {
    db.conn
        .query_row("select * from allocations where id = ?1", [id], from_row)
        .optional()?
        .ok_or_else(|| Error::not_found("El apartado ya no existe"))
}

// Guardar ------------------------------------------------------------------------

/// Quita repetidas y comprueba el tipo. Una categoría borrada sale sola de la
/// lista: aquí no hay clave foránea que lo haga.
fn check_categories(ids: &[String], all: &[Category], kind: MovementKind, error: &str) -> Result<Vec<String>> {
    let mut out: Vec<String> = vec![];
    for category in ids.iter().filter_map(|id| all.iter().find(|c| c.id == *id)) {
        if category.kind != kind {
            return Err(Error::invalid(error));
        }
        if !out.contains(&category.id) {
            out.push(category.id.clone());
        }
    }
    Ok(out)
}

fn check_texts(texts: &[String], max_items: usize, max_chars: usize, what: &str) -> Result<Vec<String>> {
    let mut out: Vec<String> = vec![];
    for text in texts.iter().map(|t| t.trim()) {
        if !(3..=max_chars).contains(&text.chars().count()) {
            return Err(Error::invalid(format!("Cada {what} debe tener entre 3 y {max_chars} caracteres")));
        }
        if !out.iter().any(|t| t == text) {
            out.push(text.to_owned());
        }
    }
    if out.len() > max_items {
        return Err(Error::invalid(format!("Máximo {max_items} textos por lista")));
    }
    Ok(out)
}

fn validated(db: &Db, a: &Allocation) -> Result<Allocation> {
    let name = a.name.trim().to_owned();
    if !(1..=60).contains(&name.chars().count()) {
        return Err(Error::invalid("El nombre debe tener entre 1 y 60 caracteres"));
    }
    if list(db)?.iter().any(|o| o.id != a.id && fold(&o.name) == fold(&name)) {
        return Err(Error::invalid("Ya tienes un apartado con ese nombre"));
    }
    if !(0..=10_000).contains(&a.percent.0) {
        return Err(Error::invalid("El porcentaje debe estar entre 0 y 100"));
    }
    if !(0..10_000).contains(&a.rh_tax_percent.0) {
        return Err(Error::invalid("El impuesto que se descuenta debe estar entre 0 y 99.99"));
    }
    let all = categories::list(db)?;
    Ok(Allocation {
        name,
        excluded_income_category_ids: check_categories(
            &a.excluded_income_category_ids,
            &all,
            MovementKind::Income,
            "Las categorías que no cuentan deben ser de ingreso",
        )?,
        payment_category_ids: check_categories(
            &a.payment_category_ids,
            &all,
            MovementKind::Expense,
            "Las categorías con que se paga deben ser de gasto",
        )?,
        payment_counterparty_patterns: check_texts(
            &a.payment_counterparty_patterns,
            MAX_PATTERNS,
            80,
            "texto de la contraparte",
        )?,
        receipt_concepts: check_texts(&a.receipt_concepts, MAX_CONCEPTS, 60, "concepto de recibo")?,
        ..a.clone()
    })
}

fn store(db: &Db, a: &Allocation) -> Result<Allocation> {
    let a = validated(db, a)?;
    db.conn.execute(
        "insert into allocations (id, name, percent, enabled, starts_on, income_scope, rh_tax_first, rh_tax_percent,
                                  excluded_income_category_ids, payment_category_ids, payment_counterparty_patterns,
                                  receipt_concepts, count_sunat_payments, sort_order, created_at, updated_at)
         values (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?15)
         on conflict (id) do update set
           name = excluded.name, percent = excluded.percent, enabled = excluded.enabled, starts_on = excluded.starts_on,
           income_scope = excluded.income_scope, rh_tax_first = excluded.rh_tax_first,
           rh_tax_percent = excluded.rh_tax_percent,
           excluded_income_category_ids = excluded.excluded_income_category_ids,
           payment_category_ids = excluded.payment_category_ids,
           payment_counterparty_patterns = excluded.payment_counterparty_patterns,
           receipt_concepts = excluded.receipt_concepts, count_sunat_payments = excluded.count_sunat_payments,
           sort_order = excluded.sort_order, updated_at = excluded.updated_at",
        params![
            a.id,
            a.name,
            a.percent,
            a.enabled,
            a.starts_on,
            a.income_scope,
            a.rh_tax_first,
            a.rh_tax_percent,
            serde_json::to_string(&a.excluded_income_category_ids)?,
            serde_json::to_string(&a.payment_category_ids)?,
            serde_json::to_string(&a.payment_counterparty_patterns)?,
            serde_json::to_string(&a.receipt_concepts)?,
            a.count_sunat_payments,
            a.sort_order,
            db.now_iso(),
        ],
    )?;
    Ok(a)
}

/// Lo crea al final de la lista; el `id` y el orden del borrador no se usan.
pub fn create(db: &Db, draft: &Allocation) -> Result<Allocation> {
    db.tx(|| {
        let sort_order =
            db.conn.query_row("select coalesce(max(sort_order) + 1, 0) from allocations", [], |r| r.get(0))?;
        store(db, &Allocation { id: new_id(), sort_order, ..draft.clone() })
    })
}

pub fn update(db: &Db, a: &Allocation) -> Result<Allocation> {
    db.tx(|| {
        get(db, &a.id)?;
        store(db, a)
    })
}

pub fn delete(db: &Db, id: &str) -> Result<()> {
    if db.conn.execute("delete from allocations where id = ?1", [id])? == 0 {
        return Err(Error::not_found("El apartado ya no existe"));
    }
    Ok(())
}

/// Los pone en el orden de `ids`.
pub fn reorder(db: &Db, ids: &[String]) -> Result<()> {
    db.tx(|| {
        for (i, id) in ids.iter().enumerate() {
            db.conn.execute(
                "update allocations set sort_order = ?1, updated_at = ?2 where id = ?3",
                params![i as i64, db.now_iso(), id],
            )?;
        }
        Ok(())
    })
}

// Marcas a mano --------------------------------------------------------------------

/// "Ya lo aparté": dinero que salió por fuera de los bancos registrados.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Mark {
    pub period: Period,
    pub currency: Currency,
    pub amount: Cents,
    pub note: Option<String>,
}

/// Una marca por mes y moneda: volver a marcar la reemplaza.
pub fn set_mark(db: &Db, id: &str, mark: &Mark) -> Result<Mark> {
    if mark.period < get(db, id)?.starts_on {
        return Err(Error::invalid("Ese mes es anterior al inicio del apartado"));
    }
    if !mark.amount.is_positive() {
        return Err(Error::invalid("El monto debe ser mayor que cero"));
    }
    let note = clean(mark.note.as_deref()).map(|n| n.chars().take(MAX_NOTE).collect::<String>());
    db.conn.execute(
        "insert into allocation_marks (allocation_id, period, currency, amount, note, created_at)
         values (?1, ?2, ?3, ?4, ?5, ?6)
         on conflict (allocation_id, period, currency) do update set amount = excluded.amount, note = excluded.note",
        params![id, mark.period, mark.currency, mark.amount, note, db.now_iso()],
    )?;
    Ok(Mark { note, ..mark.clone() })
}

pub fn delete_mark(db: &Db, id: &str, period: Period, currency: Currency) -> Result<()> {
    db.conn.execute(
        "delete from allocation_marks where allocation_id = ?1 and period = ?2 and currency = ?3",
        params![id, period, currency],
    )?;
    Ok(())
}

fn marks(db: &Db, id: &str, from: Period, to: Period) -> Result<Vec<Mark>> {
    let mut st = db.conn.prepare_cached(
        "select period, currency, amount, note from allocation_marks
          where allocation_id = ?1 and period between ?2 and ?3 order by period, currency",
    )?;
    let rows = st
        .query_map(params![id, from, to], |r| {
            Ok(Mark { period: r.get(0)?, currency: r.get(1)?, amount: r.get(2)?, note: r.get(3)? })
        })?
        .collect::<rusqlite::Result<_>>()?;
    Ok(rows)
}

// Qué gastos lo pagan ----------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "type", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum MatchedBy {
    Category { category_id: String },
    Pattern { pattern: String },
}

fn normalize(text: &str) -> String {
    fold(text).split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Reconoce los gastos con que se paga un apartado, por categoría o contraparte.
pub(super) struct PaymentMatcher<'a> {
    allocation: &'a Allocation,
    patterns: Vec<(&'a str, String)>,
}

impl<'a> PaymentMatcher<'a> {
    pub(super) fn new(allocation: &'a Allocation) -> Self {
        let patterns = allocation.payment_counterparty_patterns.iter().map(|p| (p.as_str(), normalize(p))).collect();
        Self { allocation, patterns }
    }

    pub(super) fn find(&self, m: &Movement) -> Option<MatchedBy> {
        let mine = m.shares().into_iter().find_map(|(c, _)| self.pays(c));
        if let Some(id) = mine {
            return Some(MatchedBy::Category { category_id: id.to_owned() });
        }
        let text = normalize(m.counterparty.as_deref()?);
        let (pattern, _) = self.patterns.iter().find(|(_, p)| !p.is_empty() && text.contains(p))?;
        Some(MatchedBy::Pattern { pattern: (*pattern).to_owned() })
    }

    fn pays<'m>(&self, category: Option<&'m str>) -> Option<&'m str> {
        category.filter(|id| self.allocation.payment_category_ids.iter().any(|x| x == id))
    }

    /// De lo que coincide por categoría, solo la parte que es de ella.
    fn amount(&self, m: &Movement, by: &MatchedBy) -> Cents {
        match by {
            MatchedBy::Category { .. } => m.shares().into_iter().filter(|(c, _)| self.pays(*c).is_some()).map(|(_, a)| a).sum(),
            MatchedBy::Pattern { .. } => m.net(),
        }
    }
}

// Detalle de un mes --------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct IncomeLine {
    pub movement_id: String,
    pub date: NaiveDate,
    pub counterparty: Option<String>,
    pub currency: Currency,
    /// La base sale del bruto de su recibo por honorarios, no del movimiento.
    pub from_receipt: bool,
    pub base: Cents,
    pub amount: Cents,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PaymentLine {
    pub movement_id: String,
    pub date: NaiveDate,
    pub counterparty: Option<String>,
    pub currency: Currency,
    pub amount: Cents,
    /// Lo que de verdad cuenta: las líneas del recibo ligado, o todo si no tiene.
    pub counted: Cents,
    pub matched_by: MatchedBy,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReceiptConcept {
    pub concept: String,
    pub amount: Cents,
    pub counted: bool,
}

/// Recibo de donación que aporta al apartado.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReceiptLine {
    pub id: String,
    pub number: String,
    pub date: NaiveDate,
    pub currency: Currency,
    pub total: Cents,
    pub lines: Vec<ReceiptConcept>,
    /// Suma de las líneas que cuentan aquí.
    pub counted: Cents,
    /// `None` = en efectivo, o su pago aún no aparece.
    pub linked_movement_id: Option<String>,
}

text_enum!(SunatKind { Payment = "pago", Withholding = "retencion" });

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SunatLine {
    pub kind: SunatKind,
    pub currency: Currency,
    pub amount: Cents,
}

/// Todo lo que entra en la cuenta, cada línea con el mes en que cuenta.
#[derive(Debug, Default)]
struct Ledger {
    incomes: Vec<(Period, IncomeLine)>,
    payments: Vec<(Period, PaymentLine)>,
    receipts: Vec<(Period, ReceiptLine)>,
    marks: Vec<Mark>,
    sunat: Vec<(Period, SunatLine)>,
}

/// Parte de `total` proporcional a `part` de `whole`.
fn prorate(total: Cents, part: Cents, whole: Cents) -> Cents {
    let (n, d) = (i128::from(total.0) * i128::from(part.0), i128::from(whole.0));
    Cents(((2 * n + d) / (2 * d)) as i64)
}

/// Bruto del recibo por honorarios detrás de cada ingreso.
fn receipt_grosses(db: &Db) -> Result<HashMap<String, (Cents, Currency)>> {
    let mut out = HashMap::new();
    // Por un "por cobrar": cada cobro lleva la parte del bruto que cubre.
    let mut st = db.conn.prepare_cached(
        "select p.movement_id, r.gross_amount, p.amount, r.net_amount, r.currency
           from receivable_payments p
           join receivables v on v.id = p.receivable_id
           join rhe_receipts r on r.id = v.rhe_receipt_id
          where not r.cancelled and r.net_amount > 0",
    )?;
    let mut rows = st.query([])?;
    while let Some(r) = rows.next()? {
        out.insert(r.get(0)?, (prorate(r.get(1)?, r.get(2)?, r.get(3)?), r.get(4)?));
    }
    // El recibo ligado directamente al ingreso manda sobre lo anterior.
    let mut st = db.conn.prepare_cached(
        "select movement_id, gross_amount, currency from rhe_receipts where movement_id is not null and not cancelled",
    )?;
    let mut rows = st.query([])?;
    while let Some(r) = rows.next()? {
        out.insert(r.get(0)?, (r.get(1)?, r.get(2)?));
    }
    Ok(out)
}

fn income_line(m: Movement, gross: Option<(Cents, Currency)>, a: &Allocation) -> Option<IncomeLine> {
    let (amount, currency) = gross.unwrap_or((m.amount, m.currency));
    let base = a.base(amount, gross.is_some())?;
    Some(IncomeLine {
        movement_id: m.id,
        date: lima_date(m.occurred_at),
        counterparty: m.counterparty,
        currency,
        from_receipt: gross.is_some(),
        base,
        amount: base.percent(a.percent),
    })
}

/// Un recibo ligado a un pago cuenta en el mes del pago, que es cuando salió el
/// dinero; uno suelto (en efectivo), en el suyo.
fn receipt_lines(db: &Db, a: &Allocation, from: Period, to: Period) -> Result<Vec<(Period, ReceiptLine)>> {
    if a.receipt_concepts.is_empty() {
        return Ok(vec![]);
    }
    let wanted: Vec<String> = a.receipt_concepts.iter().map(|c| normalize(c)).collect();
    let in_range = donation_receipts::list(db)?.into_iter().filter(|r| (from..=to).contains(&r.period()));
    Ok(in_range
        .map(|r| {
            let period = r.period();
            let lines: Vec<ReceiptConcept> = r
                .lines
                .into_iter()
                .map(|l| {
                    let text = normalize(&l.concept);
                    let counted = wanted.iter().any(|w| !w.is_empty() && text.contains(w));
                    ReceiptConcept { concept: l.concept, amount: l.amount, counted }
                })
                .collect();
            let line = ReceiptLine {
                id: r.id,
                number: r.receipt_number,
                date: r.received_on,
                currency: r.currency,
                total: r.total,
                counted: lines.iter().filter(|l| l.counted).map(|l| l.amount).sum(),
                lines,
                linked_movement_id: r.linked_movement_id,
            };
            (period, line)
        })
        .collect())
}

fn sunat_lines(db: &Db, from: Period, to: Period) -> Result<Vec<(Period, SunatLine)>> {
    let mut st = db.conn.prepare_cached(
        "select period, 'pago' as kind, 'PEN' as currency, amount from tax_payments where period between ?1 and ?2
         union all
         select substr(issued_on, 1, 7), 'retencion', currency, sum(income_tax_withheld) from rhe_receipts
          where not cancelled and substr(issued_on, 1, 7) between ?1 and ?2
          group by 1, 3 having sum(income_tax_withheld) > 0
         order by 1, 2, 3",
    )?;
    let rows = st
        .query_map(params![from, to], |r| {
            Ok((r.get(0)?, SunatLine { kind: r.get(1)?, currency: r.get(2)?, amount: r.get(3)? }))
        })?
        .collect::<rusqlite::Result<_>>()?;
    Ok(rows)
}

fn ledger(db: &Db, a: &Allocation, from: Period, to: Period) -> Result<Ledger> {
    let from = from.max(a.starts_on);
    if from > to {
        return Ok(Ledger::default());
    }
    // Del más antiguo al más nuevo.
    let movements_of = |kind| -> Result<Vec<Movement>> {
        let filter = Filter { from: Some(from.range().0), to: Some(to.range().1), kind: Some(kind), ..Default::default() };
        let mut items = movements::list(db, &filter.counted())?;
        items.reverse();
        Ok(items)
    };

    let grosses = receipt_grosses(db)?;
    let mut incomes = vec![];
    for mut m in movements_of(MovementKind::Income)? {
        let left_out = |c: Option<&str>| c.is_some_and(|id| a.excluded_income_category_ids.iter().any(|x| x == id));
        let base: Cents = m.shares().into_iter().filter(|(c, _)| !left_out(*c)).map(|(_, a)| a).sum();
        if !base.is_positive() {
            continue;
        }
        m.amount = base;
        let (period, gross) = (Period::of(m.occurred_at), grosses.get(&m.id).copied());
        incomes.extend(income_line(m, gross, a).map(|l| (period, l)));
    }

    let receipts = receipt_lines(db, a, from, to)?;
    let matcher = PaymentMatcher::new(a);
    let mut payments = vec![];
    for m in movements_of(MovementKind::Expense)? {
        let Some(matched_by) = matcher.find(&m) else { continue };
        // Una transferencia de 500 repartida 450/50 aporta 450 aquí, no 500.
        let mut linked = receipts.iter().filter(|(_, r)| r.linked_movement_id.as_ref() == Some(&m.id)).peekable();
        let counted = if linked.peek().is_some() { linked.map(|(_, r)| r.counted).sum() } else { matcher.amount(&m, &matched_by) };
        let line = PaymentLine {
            date: lima_date(m.occurred_at),
            movement_id: m.id,
            counterparty: m.counterparty,
            currency: m.currency,
            amount: m.amount,
            counted,
            matched_by,
        };
        payments.push((Period::of(m.occurred_at), line));
    }

    let sunat = if a.count_sunat_payments { sunat_lines(db, from, to)? } else { vec![] };
    Ok(Ledger { incomes, payments, receipts, marks: marks(db, &a.id, from, to)?, sunat })
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MonthDetail {
    pub period: Period,
    pub allocation_id: String,
    pub incomes: Vec<IncomeLine>,
    pub payments: Vec<PaymentLine>,
    pub receipts: Vec<ReceiptLine>,
    pub marks: Vec<Mark>,
    pub sunat: Vec<SunatLine>,
}

/// De dónde sale cada número de un mes.
pub fn month(db: &Db, id: &str, period: Period) -> Result<MonthDetail> {
    let l = ledger(db, &get(db, id)?, period, period)?;
    Ok(MonthDetail {
        period,
        allocation_id: id.to_owned(),
        incomes: l.incomes.into_iter().map(|(_, x)| x).collect(),
        payments: l.payments.into_iter().map(|(_, x)| x).collect(),
        receipts: l.receipts.into_iter().map(|(_, x)| x).collect(),
        marks: l.marks,
        sunat: l.sunat.into_iter().map(|(_, x)| x).collect(),
    })
}

/// Lo que cada apartado activo separaría de un ingreso que se está escribiendo.
/// Con `from_receipt`, `amount` es el bruto de un recibo por honorarios.
pub fn preview(db: &Db, amount: Cents, category_id: Option<&str>, from_receipt: bool) -> Result<Vec<(String, Cents)>> {
    let excluded = |a: &Allocation| category_id.is_some_and(|id| a.excluded_income_category_ids.iter().any(|x| x == id));
    Ok(list(db)?
        .into_iter()
        .filter(|a| a.enabled && !excluded(a))
        .filter_map(|a| Some((a.base(amount, from_receipt)?.percent(a.percent), a.name)))
        .filter(|(part, _)| part.is_positive())
        .map(|(part, name)| (name, part))
        .collect())
}

// Año ------------------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Totals {
    /// Corresponde.
    pub due: Cents,
    /// Apartado o pagado.
    pub paid: Cents,
    /// Negativo = adelantado.
    pub pending: Cents,
    /// Pendiente acumulado desde el inicio.
    pub balance: Cents,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Month {
    pub period: Period,
    pub by_currency: BTreeMap<Currency, Totals>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Year {
    #[serde(flatten)]
    pub allocation: Allocation,
    pub currencies: Vec<Currency>,
    /// Siempre los doce.
    pub months: Vec<Month>,
}

fn monthly_totals(january: Period, l: &Ledger) -> (Vec<Currency>, Vec<Month>) {
    #[derive(Default, Clone, Copy)]
    struct Sums {
        due: Cents,
        paid: Cents,
    }
    let mut sums: BTreeMap<Currency, BTreeMap<Period, Sums>> = BTreeMap::new();
    let mut at = |currency, period, due, paid| {
        let s = sums.entry(currency).or_default().entry(period).or_default();
        s.due += due;
        s.paid += paid;
    };
    for (p, x) in &l.incomes {
        at(x.currency, *p, x.amount, Cents::ZERO);
    }
    for (p, x) in &l.payments {
        // Los que tienen recibo ya cuentan por las líneas del recibo.
        if !l.receipts.iter().any(|(_, r)| r.linked_movement_id.as_ref() == Some(&x.movement_id)) {
            at(x.currency, *p, Cents::ZERO, x.amount);
        }
    }
    for (p, x) in l.receipts.iter().filter(|(_, r)| r.counted.is_positive()) {
        at(x.currency, *p, Cents::ZERO, x.counted);
    }
    for x in &l.marks {
        at(x.currency, x.period, Cents::ZERO, x.amount);
    }
    for (p, x) in &l.sunat {
        at(x.currency, *p, Cents::ZERO, x.amount);
    }
    if sums.is_empty() {
        sums.insert(Currency::Pen, BTreeMap::new());
    }

    let mut months: Vec<Month> =
        (0..12).map(|i| Month { period: january.shift(i), by_currency: BTreeMap::new() }).collect();
    for (currency, by_period) in &sums {
        let mut balance: Cents = by_period.range(..january).map(|(_, s)| s.due - s.paid).sum();
        for month in &mut months {
            let Sums { due, paid } = by_period.get(&month.period).copied().unwrap_or_default();
            balance += due - paid;
            month.by_currency.insert(*currency, Totals { due, paid, pending: due - paid, balance });
        }
    }
    (sums.into_keys().collect(), months)
}

fn year_of(db: &Db, allocation: Allocation, year: i32) -> Result<Year> {
    let january = Period::new(year, 1).ok_or_else(|| Error::invalid("Año inválido"))?;
    let l = ledger(db, &allocation, allocation.starts_on, january.shift(11))?;
    let (currencies, months) = monthly_totals(january, &l);
    Ok(Year { allocation, currencies, months })
}

pub fn year(db: &Db, id: &str, year: i32) -> Result<Year> {
    year_of(db, get(db, id)?, year)
}

/// El año de todos los apartados, en su orden.
pub fn summary(db: &Db, year: i32, include_disabled: bool) -> Result<Vec<Year>> {
    list(db)?.into_iter().filter(|a| include_disabled || a.enabled).map(|a| year_of(db, a, year)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dates::from_iso;
    use crate::services::movements::{create as add, NewMovement, Patch};
    use crate::services::receivables;

    fn p(s: &str) -> Period {
        Period::parse(s).unwrap()
    }
    fn db() -> Db {
        Db::in_memory().unwrap().with_clock(|| from_iso("2026-12-15T17:00:00Z").unwrap())
    }
    fn ten_percent() -> Allocation {
        Allocation { percent: Percent(1_000), ..Allocation::draft("Diezmo", p("2026-01")) }
    }
    fn category(db: &Db, name: &str, kind: MovementKind) -> String {
        categories::create(db, name, kind).unwrap().id
    }
    fn at(new: NewMovement, when: &str) -> NewMovement {
        NewMovement { occurred_at: from_iso(when), ..new }
    }
    fn income(db: &Db, cents: i64, when: &str) -> String {
        add(db, at(NewMovement::income(Cents(cents)), when)).unwrap().id
    }
    fn expense(db: &Db, cents: i64, when: &str, who: Option<&str>, cat: Option<&String>) -> String {
        let new = NewMovement {
            counterparty: who.map(str::to_owned),
            category_id: cat.cloned(),
            ..NewMovement::expense(Cents(cents))
        };
        add(db, at(new, when)).unwrap().id
    }
    fn exclude(db: &Db, id: &str) {
        movements::update(db, id, Patch { excluded: Some(true), ..Default::default() }).unwrap();
    }
    fn receipt(db: &Db, serie: &str, movement: Option<&str>, gross: i64, withheld: i64, cancelled: bool) -> String {
        let id = new_id();
        db.conn
            .execute(
                "insert into rhe_receipts (id, serie_numero, issued_on, status, cancelled, gross_amount,
                                           income_tax_withheld, net_amount, movement_id, first_seen_at, updated_at)
                 values (?1, ?2, '2026-11-05', '', ?3, ?4, ?5, ?6, ?7, '', '')",
                params![id, serie, cancelled, gross, withheld, gross - withheld, movement],
            )
            .unwrap();
        id
    }
    fn november(db: &Db, a: &Allocation) -> BTreeMap<Currency, Totals> {
        year(db, &a.id, 2026).unwrap().months[10].by_currency.clone()
    }
    fn totals(due: i64, paid: i64, balance: i64) -> Totals {
        Totals { due: Cents(due), paid: Cents(paid), pending: Cents(due - paid), balance: Cents(balance) }
    }
    fn mark(period: &str, cents: i64) -> Mark {
        Mark { period: p(period), currency: Currency::Pen, amount: Cents(cents), note: None }
    }

    #[test]
    fn anticipa_lo_que_se_apartaria_de_un_ingreso() {
        let db = db();
        let gift = category(&db, "Aguinaldo", MovementKind::Income);
        create(&db, &Allocation { excluded_income_category_ids: vec![gift.clone()], ..ten_percent() }).unwrap();
        let taxes = Allocation { name: "Renta".into(), income_scope: IncomeScope::RhOnly, rh_tax_first: true, ..ten_percent() };
        create(&db, &taxes).unwrap();
        create(&db, &Allocation { name: "Apagado".into(), enabled: false, ..ten_percent() }).unwrap();
        create(&db, &Allocation::draft("Sin porcentaje", p("2026-01"))).unwrap();

        let parts = |category, from_receipt| preview(&db, Cents(100_000), category, from_receipt).unwrap();
        assert_eq!(parts(None, false), [("Diezmo".to_owned(), Cents(10_000))]);
        assert_eq!(parts(None, true), [("Diezmo".to_owned(), Cents(10_000)), ("Renta".to_owned(), Cents(9_200))]);
        assert!(parts(Some(gift.as_str()), false).is_empty());
    }

    #[test]
    fn arrastra_el_saldo_e_ignora_los_meses_anteriores_al_inicio() {
        let db = db();
        for when in ["2026-01-10T15:00:00Z", "2026-02-10T15:00:00Z", "2026-03-10T15:00:00Z"] {
            income(&db, 100_000, when);
        }
        let a = create(&db, &Allocation { starts_on: p("2026-02"), ..ten_percent() }).unwrap();
        set_mark(&db, &a.id, &mark("2026-03", 15_000)).unwrap();
        let y = year(&db, &a.id, 2026).unwrap();
        let pen = |i: usize| y.months[i].by_currency[&Currency::Pen];
        assert_eq!(y.months.len(), 12);
        assert_eq!(pen(0), totals(0, 0, 0));
        assert_eq!(pen(1), totals(10_000, 0, 10_000));
        assert_eq!(pen(2), totals(10_000, 15_000, 5_000));
        assert_eq!(pen(11), totals(0, 0, 5_000));
    }

    #[test]
    fn arrastra_el_saldo_del_ano_anterior() {
        let db = db();
        income(&db, 100_000, "2025-12-10T15:00:00Z");
        let a = create(&db, &Allocation { starts_on: p("2025-12"), ..ten_percent() }).unwrap();
        assert_eq!(year(&db, &a.id, 2026).unwrap().months[0].by_currency[&Currency::Pen].balance, Cents(10_000));
        assert_eq!(year(&db, &a.id, 2024).unwrap().months[11].by_currency[&Currency::Pen], totals(0, 0, 0));
        assert!(year(&db, &a.id, 99).is_err());
    }

    #[test]
    fn con_recibo_la_base_es_el_bruto_menos_el_impuesto_llegue_bruto_o_neto() {
        let db = db();
        let a = create(&db, &Allocation { rh_tax_first: true, ..ten_percent() }).unwrap();
        for (serie, cents) in [("E001-1", 432_100), ("E001-2", 397_532)] {
            let m = income(&db, cents, "2026-11-05T15:00:00Z");
            receipt(&db, serie, Some(&m), 432_100, 0, false);
        }
        let detail = month(&db, &a.id, p("2026-11")).unwrap();
        let lines: Vec<_> = detail.incomes.iter().map(|i| (i.base, i.amount, i.from_receipt)).collect();
        assert_eq!(lines, [(Cents(397_532), Cents(39_753), true); 2]);
        assert_eq!(november(&db, &a)[&Currency::Pen].due, Cents(79_506));
    }

    #[test]
    fn solo_recibos_usa_el_bruto_y_un_recibo_anulado_no_cuenta() {
        let db = db();
        let rh = Allocation { percent: Percent(800), income_scope: IncomeScope::RhOnly, ..ten_percent() };
        let a = create(&db, &rh).unwrap();
        let m = income(&db, 92_000, "2026-11-05T15:00:00Z");
        receipt(&db, "E001-1", Some(&m), 100_000, 8_000, false);
        let m = income(&db, 50_000, "2026-11-06T15:00:00Z");
        receipt(&db, "E001-2", Some(&m), 200_000, 0, true);
        income(&db, 300_000, "2026-11-07T15:00:00Z");
        assert_eq!(november(&db, &a)[&Currency::Pen].due, Cents(8_000));
    }

    #[test]
    fn lo_excluido_y_las_categorias_que_no_cuentan_quedan_fuera() {
        let db = db();
        let cts = category(&db, "CTS", MovementKind::Income);
        income(&db, 300_000, "2026-11-01T15:00:00Z");
        let new = NewMovement { category_id: Some(cts.clone()), ..NewMovement::income(Cents(200_000)) };
        add(&db, at(new, "2026-11-02T15:00:00Z")).unwrap();
        exclude(&db, &income(&db, 90_000, "2026-11-04T15:00:00Z"));
        let a = create(&db, &Allocation { excluded_income_category_ids: vec![cts], ..ten_percent() }).unwrap();
        assert_eq!(november(&db, &a)[&Currency::Pen].due, Cents(30_000));
    }

    #[test]
    fn cada_pago_cuenta_una_sola_vez_por_categoria_o_por_texto() {
        let db = db();
        let (tithe, gift) =
            (category(&db, "Diezmos", MovementKind::Expense), category(&db, "Donación", MovementKind::Expense));
        income(&db, 300_000, "2026-11-01T15:00:00Z");
        expense(&db, 10_000, "2026-11-20T15:00:00Z", None, Some(&tithe));
        expense(&db, 4_000, "2026-11-21T15:00:00Z", None, Some(&gift));
        expense(&db, 6_000, "2026-11-22T15:00:00Z", Some("Iglésia  Central del Norte"), None);
        expense(&db, 3_000, "2026-11-23T15:00:00Z", Some("IGLESIA CENTRAL"), Some(&tithe));
        exclude(&db, &expense(&db, 99_900, "2026-11-24T15:00:00Z", None, Some(&tithe)));
        expense(&db, 7_000, "2026-11-25T15:00:00Z", Some("Bodega"), None);
        let a = create(&db, &Allocation {
            payment_category_ids: vec![tithe.clone(), gift],
            payment_counterparty_patterns: vec!["iglesia central".into()],
            ..ten_percent()
        })
        .unwrap();
        assert_eq!(november(&db, &a)[&Currency::Pen], totals(30_000, 23_000, 7_000));
        let detail = month(&db, &a.id, p("2026-11")).unwrap();
        let lines: Vec<_> = detail
            .payments
            .iter()
            .map(|x| (x.amount.0, matches!(x.matched_by, MatchedBy::Category { .. })))
            .collect();
        assert_eq!(lines, [(10_000, true), (4_000, true), (6_000, false), (3_000, true)]);
        assert_eq!(
            serde_json::to_value(&detail.payments[0].matched_by).unwrap(),
            serde_json::json!({ "type": "category", "categoryId": tithe })
        );
    }

    #[test]
    fn las_marcas_se_reemplazan_y_se_pueden_quitar() {
        let db = db();
        income(&db, 100_000, "2026-11-01T15:00:00Z");
        let a = create(&db, &ten_percent()).unwrap();
        set_mark(&db, &a.id, &mark("2026-11", 10_000)).unwrap();
        assert_eq!(november(&db, &a)[&Currency::Pen], totals(10_000, 10_000, 0));
        let m = set_mark(&db, &a.id, &Mark { note: Some(" efectivo ".into()), ..mark("2026-11", 6_000) }).unwrap();
        assert_eq!(m.note.as_deref(), Some("efectivo"));
        assert_eq!(month(&db, &a.id, p("2026-11")).unwrap().marks, [m]);
        assert!(set_mark(&db, &a.id, &mark("2025-12", 1_000)).is_err());
        assert!(set_mark(&db, &a.id, &mark("2026-11", 0)).is_err());
        delete_mark(&db, &a.id, p("2026-11"), Currency::Pen).unwrap();
        assert_eq!(november(&db, &a)[&Currency::Pen].paid, Cents::ZERO);
    }

    #[test]
    fn los_pagos_y_retenciones_de_sunat_cuentan_solo_si_se_pide() {
        let db = db();
        let m = income(&db, 92_000, "2026-11-05T15:00:00Z");
        receipt(&db, "E001-1", Some(&m), 100_000, 8_000, false);
        receipt(&db, "E001-2", None, 100_000, 8_000, true);
        db.conn
            .execute(
                "insert into tax_payments (period, amount, paid_on, created_at) values ('2026-11', 2000, '2026-12-10', '')",
                [],
            )
            .unwrap();
        let base = Allocation { percent: Percent(800), income_scope: IncomeScope::RhOnly, ..ten_percent() };
        let without = create(&db, &base).unwrap();
        let with =
            create(&db, &Allocation { name: "Impuestos".into(), count_sunat_payments: true, ..base }).unwrap();
        assert_eq!(november(&db, &without)[&Currency::Pen], totals(8_000, 0, 8_000));
        assert_eq!(november(&db, &with)[&Currency::Pen], totals(8_000, 10_000, -2_000));
        let kinds: Vec<_> = month(&db, &with.id, p("2026-11")).unwrap().sunat.iter().map(|s| s.kind).collect();
        assert_eq!(kinds, [SunatKind::Payment, SunatKind::Withholding]);
    }

    #[test]
    fn usa_el_mes_de_lima_y_no_mezcla_monedas() {
        let db = db();
        // En Lima todavía es 30 de noviembre.
        income(&db, 100_000, "2026-12-01T03:00:00Z");
        let usd = NewMovement { currency: Currency::Usd, ..NewMovement::income(Cents(20_000)) };
        add(&db, at(usd, "2026-11-02T15:00:00Z")).unwrap();
        let a = create(&db, &ten_percent()).unwrap();
        let y = year(&db, &a.id, 2026).unwrap();
        assert_eq!(y.currencies, Currency::ALL);
        assert_eq!(y.months[10].by_currency[&Currency::Pen].due, Cents(10_000));
        assert_eq!(y.months[10].by_currency[&Currency::Usd].due, Cents(2_000));
        assert_eq!(y.months[11].by_currency[&Currency::Pen].due, Cents::ZERO);
    }

    #[test]
    fn un_cobro_en_partes_usa_su_porcion_del_bruto() {
        let db = db();
        let r = receipt(&db, "E001-1", None, 100_000, 8_000, false);
        let input = receivables::Input::new("Talleres Norte", vec![(crate::dates::parse_date("2026-11-30").unwrap(), Cents(92_000))]);
        let v = receivables::insert(&db, &input, None, Some(&r)).unwrap();
        // La mitad del neto lleva la mitad del bruto.
        receivables::add_payment(&db, &v, Cents(46_000), crate::dates::parse_date("2026-11-20").unwrap(), None).unwrap();
        let a = create(&db, &ten_percent()).unwrap();
        let detail = month(&db, &a.id, p("2026-11")).unwrap();
        let lines: Vec<_> = detail.incomes.iter().map(|i| (i.base, i.amount, i.from_receipt)).collect();
        assert_eq!(lines, [(Cents(50_000), Cents(5_000), true)]);
    }

    #[test]
    fn el_resumen_lista_solo_los_activos_en_su_orden() {
        let db = db();
        let savings = create(&db, &Allocation { enabled: false, ..Allocation::draft("Ahorro", p("2026-01")) }).unwrap();
        let tithe = create(&db, &ten_percent()).unwrap();
        let names = |all| summary(&db, 2026, all).unwrap().into_iter().map(|y| y.allocation.name).collect::<Vec<_>>();
        assert_eq!(names(false), ["Diezmo"]);
        assert_eq!(names(true), ["Ahorro", "Diezmo"]);
        reorder(&db, &[tithe.id, savings.id]).unwrap();
        assert_eq!(names(true), ["Diezmo", "Ahorro"]);
    }

    #[test]
    fn valida_los_campos() {
        let db = db();
        let (exp, inc) = (category(&db, "Gasto", MovementKind::Expense), category(&db, "Ingreso", MovementKind::Income));
        let ok = ten_percent();
        for bad in [
            Allocation { name: "  ".into(), ..ok.clone() },
            Allocation { percent: Percent(-1), ..ok.clone() },
            Allocation { percent: Percent(10_100), ..ok.clone() },
            Allocation { rh_tax_percent: Percent(10_000), ..ok.clone() },
            Allocation { payment_category_ids: vec![inc], ..ok.clone() },
            Allocation { excluded_income_category_ids: vec![exp], ..ok.clone() },
            Allocation { payment_counterparty_patterns: vec!["ab".into()], ..ok.clone() },
            Allocation { receipt_concepts: vec!["ab".into()], ..ok.clone() },
        ] {
            assert!(create(&db, &bad).is_err(), "{bad:?}");
        }
        let a = create(&db, &Allocation { receipt_concepts: vec![" DIEZMO ".into(), "DIEZMO".into()], ..ok }).unwrap();
        assert_eq!(a.receipt_concepts, ["DIEZMO"]);
    }

    #[test]
    fn crea_edita_y_borra_sin_repetir_nombres() {
        let db = db();
        let a = create(&db, &ten_percent()).unwrap();
        assert!(create(&db, &Allocation { name: "DIEZMÓ".into(), ..ten_percent() }).is_err());
        let edited = update(&db, &Allocation { percent: Percent(1_250), enabled: false, ..a.clone() }).unwrap();
        assert_eq!(get(&db, &a.id).unwrap(), edited);
        assert_eq!((edited.name.as_str(), edited.percent, edited.enabled), ("Diezmo", Percent(1_250), false));
        delete(&db, &a.id).unwrap();
        assert!(matches!(delete(&db, &a.id), Err(Error::NotFound(_))));
        assert!(matches!(update(&db, &a), Err(Error::NotFound(_))));
    }

    #[test]
    fn una_categoria_borrada_no_impide_editar() {
        let db = db();
        let cat = category(&db, "Diezmos", MovementKind::Expense);
        let a = create(&db, &Allocation { payment_category_ids: vec![cat.clone()], ..ten_percent() }).unwrap();
        categories::delete(&db, &cat).unwrap();
        assert!(update(&db, &a).unwrap().payment_category_ids.is_empty());
    }
}
