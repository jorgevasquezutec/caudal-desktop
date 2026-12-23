//! Por cobrar: dinero que le deben al usuario, a veces en cuotas.
//!
//! Un por cobrar no es un ingreso: solo lo son los cobros, que son movimientos
//! de verdad enlazados aquí. El estado de cada cuota nunca se guarda, se calcula
//! aplicando lo cobrado a las cuotas en orden.

use crate::dates::lima_noon;
use crate::db::new_id;
use crate::error::{Error, Result};
use crate::models::{date_column, instant_column, text_enum, Movement, MovementKind};
use crate::money::{format_money, Cents, Currency};
use crate::services::movements::{Filter, NewMovement};
use crate::services::{categories, movements};
use crate::text::{clean, fold};
use crate::Db;
use chrono::{DateTime, Duration, NaiveDate, Utc};
use rusqlite::{params, OptionalExtension, Row};
use serde::{Deserialize, Serialize};
use std::cmp::Reverse;
use std::collections::HashSet;

const MAX_INSTALLMENTS: usize = 60;
const MAX_AMOUNT: Cents = Cents(99_999_999_900);
const MAX_CANDIDATES: usize = 10;

text_enum!(InstallmentStatus {
    Paid = "cobrada",
    Partial = "parcial",
    Pending = "pendiente",
    Overdue = "vencida",
});
text_enum!(Status { Open = "abierta", Paid = "cobrada", Closed = "cerrada" });

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Installment {
    pub id: String,
    pub position: i64,
    pub due_on: NaiveDate,
    pub amount: Cents,
    /// Nueva fecha que prometió quien debe.
    pub promised_on: Option<NaiveDate>,
    /// Cuándo se espera de verdad: la prometida o, si no hay, la pactada.
    pub effective_on: NaiveDate,
    pub paid: Cents,
    pub remaining: Cents,
    pub status: InstallmentStatus,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Payment {
    pub id: String,
    pub movement_id: String,
    /// Parte del movimiento que se aplica a este por cobrar.
    pub amount: Cents,
    pub occurred_at: DateTime<Utc>,
    pub provider: Option<String>,
    pub movement_amount: Cents,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Receivable {
    pub id: String,
    pub counterparty: String,
    pub description: Option<String>,
    pub currency: Currency,
    pub category_id: Option<String>,
    pub rhe_draft_id: Option<String>,
    pub rhe_receipt_id: Option<String>,
    pub created_at: DateTime<Utc>,
    pub closed_at: Option<DateTime<Utc>>,
    pub status: Status,
    pub total: Cents,
    pub paid: Cents,
    pub remaining: Cents,
    /// Fecha y monto de la primera cuota a la que le falta algo.
    pub next_due_on: Option<NaiveDate>,
    pub next_amount: Option<Cents>,
    pub installments: Vec<Installment>,
    pub payments: Vec<Payment>,
}

// Leer -----------------------------------------------------------------------------

/// Reparte lo cobrado entre las cuotas, de la primera a la última.
fn apply_payments(installments: &mut [Installment], paid: Cents, today: NaiveDate) {
    let mut left = paid;
    for i in installments {
        i.paid = left.min(i.amount);
        left -= i.paid;
        i.remaining = i.amount - i.paid;
        i.status = if i.remaining == Cents::ZERO {
            InstallmentStatus::Paid
        } else if i.effective_on < today {
            InstallmentStatus::Overdue
        } else if i.paid.is_positive() {
            InstallmentStatus::Partial
        } else {
            InstallmentStatus::Pending
        };
    }
}

fn installment_from_row(r: &Row<'_>) -> rusqlite::Result<Installment> {
    let due_on = date_column(r, "due_on")?;
    let promised_on = match r.get::<_, Option<String>>("promised_on")? {
        Some(_) => Some(date_column(r, "promised_on")?),
        None => None,
    };
    let amount = r.get("amount")?;
    Ok(Installment {
        id: r.get("id")?,
        position: r.get("position")?,
        due_on,
        amount,
        promised_on,
        effective_on: promised_on.unwrap_or(due_on),
        paid: Cents::ZERO,
        remaining: amount,
        status: InstallmentStatus::Pending,
    })
}

fn installments_of(db: &Db, id: &str) -> Result<Vec<Installment>> {
    let mut st =
        db.conn.prepare_cached("select * from receivable_installments where receivable_id = ?1 order by position")?;
    let rows = st.query_map([id], installment_from_row)?.collect::<rusqlite::Result<_>>()?;
    Ok(rows)
}

fn payments_of(db: &Db, id: &str) -> Result<Vec<Payment>> {
    let mut st = db.conn.prepare_cached(
        "select p.id, p.movement_id, p.amount, m.occurred_at, m.provider, m.amount as movement_amount
           from receivable_payments p join movements m on m.id = p.movement_id
          where p.receivable_id = ?1 order by m.occurred_at, p.created_at, p.rowid",
    )?;
    let rows = st
        .query_map([id], |r| {
            Ok(Payment {
                id: r.get("id")?,
                movement_id: r.get("movement_id")?,
                amount: r.get("amount")?,
                occurred_at: instant_column(r, "occurred_at")?,
                provider: r.get("provider")?,
                movement_amount: r.get("movement_amount")?,
            })
        })?
        .collect::<rusqlite::Result<_>>()?;
    Ok(rows)
}

fn from_row(r: &Row<'_>) -> rusqlite::Result<Receivable> {
    Ok(Receivable {
        id: r.get("id")?,
        counterparty: r.get("counterparty")?,
        description: r.get("description")?,
        currency: r.get("currency")?,
        category_id: r.get("category_id")?,
        rhe_draft_id: r.get("rhe_draft_id")?,
        rhe_receipt_id: r.get("rhe_receipt_id")?,
        created_at: instant_column(r, "created_at")?,
        closed_at: match r.get::<_, Option<String>>("closed_at")? {
            Some(_) => Some(instant_column(r, "closed_at")?),
            None => None,
        },
        status: Status::Open,
        total: Cents::ZERO,
        paid: Cents::ZERO,
        remaining: Cents::ZERO,
        next_due_on: None,
        next_amount: None,
        installments: vec![],
        payments: vec![],
    })
}

fn complete(db: &Db, mut v: Receivable) -> Result<Receivable> {
    v.payments = payments_of(db, &v.id)?;
    v.installments = installments_of(db, &v.id)?;
    let collected: Cents = v.payments.iter().map(|p| p.amount).sum();
    apply_payments(&mut v.installments, collected, db.today());
    v.total = v.installments.iter().map(|i| i.amount).sum();
    v.paid = collected.min(v.total);
    v.remaining = v.total - v.paid;
    v.status = if v.remaining == Cents::ZERO {
        Status::Paid
    } else if v.closed_at.is_some() {
        Status::Closed
    } else {
        Status::Open
    };
    let next = v.installments.iter().find(|i| i.remaining.is_positive());
    v.next_due_on = next.map(|i| i.effective_on);
    v.next_amount = next.map(|i| i.remaining);
    Ok(v)
}

/// Todos: primero los abiertos, por lo que vence antes; después el resto, del
/// más nuevo al más antiguo.
pub fn list(db: &Db) -> Result<Vec<Receivable>> {
    let mut st = db.conn.prepare_cached("select * from receivables order by created_at desc, rowid desc")?;
    let rows = st.query_map([], from_row)?.collect::<rusqlite::Result<Vec<_>>>()?;
    let mut all = rows.into_iter().map(|v| complete(db, v)).collect::<Result<Vec<_>>>()?;
    all.sort_by_key(|v| match v.status {
        Status::Open => (0, v.next_due_on),
        _ => (1, None),
    });
    Ok(all)
}

/// Solo lo que todavía se espera cobrar.
pub fn list_open(db: &Db) -> Result<Vec<Receivable>> {
    Ok(list(db)?.into_iter().filter(|v| v.status == Status::Open).collect())
}

pub fn get(db: &Db, id: &str) -> Result<Receivable> {
    let found = db.conn.query_row("select * from receivables where id = ?1", [id], from_row).optional()?;
    complete(db, found.ok_or_else(|| Error::not_found("El por cobrar ya no existe"))?)
}

// Crear y editar ----------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Input {
    pub counterparty: String,
    pub description: Option<String>,
    pub currency: Currency,
    /// Categoría de ingreso con la que se registran los cobros.
    pub category_id: Option<String>,
    /// Fecha y monto de cada cuota, en orden.
    pub installments: Vec<(NaiveDate, Cents)>,
}

impl Input {
    pub fn new(counterparty: impl Into<String>, installments: Vec<(NaiveDate, Cents)>) -> Self {
        Self { counterparty: counterparty.into(), description: None, currency: Currency::Pen, category_id: None, installments }
    }

    fn validated(&self, db: &Db) -> Result<Input> {
        let counterparty = self.counterparty.trim().to_owned();
        if counterparty.is_empty() {
            return Err(Error::invalid("Falta quién te debe"));
        }
        if counterparty.chars().count() > 200 {
            return Err(Error::invalid("El nombre de quién te debe es muy largo"));
        }
        let description = clean(self.description.as_deref());
        if description.as_ref().is_some_and(|d| d.chars().count() > 500) {
            return Err(Error::invalid("La descripción es muy larga"));
        }
        if let Some(id) = &self.category_id {
            categories::require_kind(db, id, MovementKind::Income)?;
        }
        if self.installments.is_empty() {
            return Err(Error::invalid("Agrega al menos una cuota"));
        }
        if self.installments.len() > MAX_INSTALLMENTS {
            return Err(Error::invalid(format!("Máximo {MAX_INSTALLMENTS} cuotas")));
        }
        if self.installments.iter().any(|(_, a)| !a.is_positive() || *a > MAX_AMOUNT) {
            return Err(Error::invalid("Monto de cuota inválido"));
        }
        Ok(Input { counterparty, description, ..self.clone() })
    }
}

fn insert_installments(db: &Db, id: &str, list: &[(NaiveDate, Cents)]) -> Result<()> {
    let mut st = db.conn.prepare_cached(
        "insert into receivable_installments (id, receivable_id, position, due_on, amount) values (?1, ?2, ?3, ?4, ?5)",
    )?;
    for (i, (due_on, amount)) in list.iter().enumerate() {
        st.execute(params![new_id(), id, i as i64 + 1, due_on.to_string(), amount])?;
    }
    Ok(())
}

/// Lo crea ligado al recibo por honorarios (por emitir o ya emitido) del que
/// nació, y devuelve su id. Lo que escribe el usuario entra por `create`.
pub fn insert(db: &Db, input: &Input, rhe_draft_id: Option<&str>, rhe_receipt_id: Option<&str>) -> Result<String> {
    db.tx(|| {
        let id = new_id();
        db.conn.execute(
            "insert into receivables (id, counterparty, description, currency, category_id, rhe_draft_id,
                                      rhe_receipt_id, created_at, updated_at)
             values (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?8)",
            params![
                id,
                input.counterparty,
                input.description,
                input.currency,
                input.category_id,
                rhe_draft_id,
                rhe_receipt_id,
                db.now_iso()
            ],
        )?;
        insert_installments(db, &id, &input.installments)?;
        Ok(id)
    })
}

pub fn create(db: &Db, input: &Input) -> Result<Receivable> {
    get(db, &insert(db, &input.validated(db)?, None, None)?)
}

/// Reemplaza los datos y las cuotas; los cobros se conservan.
pub fn update(db: &Db, id: &str, input: &Input) -> Result<Receivable> {
    let input = input.validated(db)?;
    db.tx(|| {
        let current = get(db, id)?;
        if input.currency != current.currency && !current.payments.is_empty() {
            return Err(Error::invalid("No se puede cambiar la moneda: ya tiene cobros registrados"));
        }
        db.conn.execute(
            "update receivables set counterparty = ?1, description = ?2, currency = ?3, category_id = ?4,
                                    updated_at = ?5 where id = ?6",
            params![input.counterparty, input.description, input.currency, input.category_id, db.now_iso(), id],
        )?;
        db.conn.execute("delete from receivable_installments where receivable_id = ?1", [id])?;
        insert_installments(db, id, &input.installments)?;
        // Una promesa sigue valiendo si su cuota conserva el lugar y la fecha.
        for old in &current.installments {
            db.conn.execute(
                "update receivable_installments set promised_on = ?1
                  where receivable_id = ?2 and position = ?3 and due_on = ?4",
                params![old.promised_on.map(|d| d.to_string()), id, old.position, old.due_on.to_string()],
            )?;
        }
        get(db, id)
    })
}

/// Borra el por cobrar; los ingresos ya cobrados se quedan.
pub fn delete(db: &Db, id: &str) -> Result<()> {
    db.tx(|| {
        // Si nació de un recibo, `movement_created` evita que la próxima
        // conciliación con SUNAT vuelva a crear lo que el usuario borró.
        db.conn.execute(
            "update rhe_receipts set movement_created = 1, updated_at = ?1
              where movement_id is null and id = (select rhe_receipt_id from receivables where id = ?2)",
            [&db.now_iso(), id],
        )?;
        if db.conn.execute("delete from receivables where id = ?1", [id])? == 0 {
            return Err(Error::not_found("El por cobrar ya no existe"));
        }
        Ok(())
    })
}

/// Cerrar es "ya no me van a pagar"; se puede reabrir.
pub fn set_closed(db: &Db, id: &str, closed: bool) -> Result<Receivable> {
    let now = db.now_iso();
    db.conn.execute(
        "update receivables set closed_at = case when ?1 then coalesce(closed_at, ?2) end, updated_at = ?2 where id = ?3",
        params![closed, now, id],
    )?;
    get(db, id)
}

/// Anota la nueva fecha que prometieron para una cuota, o la quita.
pub fn set_promised_on(db: &Db, id: &str, installment_id: &str, date: Option<NaiveDate>) -> Result<Receivable> {
    let changed = db.conn.execute(
        "update receivable_installments set promised_on = ?1 where id = ?2 and receivable_id = ?3",
        params![date.map(|d| d.to_string()), installment_id, id],
    )?;
    if changed == 0 {
        return Err(Error::not_found("La cuota ya no existe"));
    }
    get(db, id)
}

// Cobros ---------------------------------------------------------------------------------

fn check_payment(v: &Receivable, amount: Cents) -> Result<()> {
    if v.closed_at.is_some() {
        return Err(Error::invalid("Este por cobrar está cerrado: reábrelo para registrar cobros"));
    }
    if !amount.is_positive() {
        return Err(Error::invalid("El monto debe ser mayor que cero"));
    }
    if amount > v.remaining {
        let left = format_money(v.currency, v.remaining);
        return Err(Error::invalid(format!("El monto supera lo que falta cobrar ({left})")));
    }
    Ok(())
}

fn attach_payment(db: &Db, id: &str, movement_id: &str, amount: Cents) -> Result<Receivable> {
    db.conn.execute(
        "insert into receivable_payments (id, receivable_id, movement_id, amount, created_at) values (?1, ?2, ?3, ?4, ?5)",
        params![new_id(), id, movement_id, amount, db.now_iso()],
    )?;
    let v = get(db, id)?;
    // Cobrado entero y de una vez: ese ingreso es también el de su recibo.
    if let (Some(receipt), Status::Paid, [only]) = (&v.rhe_receipt_id, v.status, v.payments.as_slice()) {
        db.conn.execute(
            "update rhe_receipts set movement_id = ?1, updated_at = ?2
              where id = ?3 and movement_id is null
                and not exists (select 1 from rhe_receipts where movement_id = ?1)",
            [&only.movement_id, &db.now_iso(), receipt],
        )?;
    }
    Ok(v)
}

/// Registra un cobro: crea el ingreso y lo enlaza.
pub fn add_payment(db: &Db, id: &str, amount: Cents, paid_on: NaiveDate, provider: Option<&str>) -> Result<Receivable> {
    let provider = clean(provider);
    if provider.as_ref().is_some_and(|p| p.chars().count() > 40) {
        return Err(Error::invalid("El nombre del banco es muy largo"));
    }
    db.tx(|| {
        let v = get(db, id)?;
        check_payment(&v, amount)?;
        let note = v.description.as_ref().map_or_else(|| "Cobro".to_owned(), |d| format!("Cobro · {d}"));
        let m = movements::create(db, NewMovement {
            currency: v.currency,
            provider,
            counterparty: Some(v.counterparty),
            note: Some(note),
            category_id: v.category_id,
            occurred_at: Some(lima_noon(paid_on)),
            ..NewMovement::income(amount)
        })?;
        attach_payment(db, id, &m.id, amount)
    })
}

/// La primera palabra de verdad de un nombre: "Talleres Norte SAC" -> "talleres".
fn key_word(name: &str) -> Option<String> {
    name.split_whitespace()
        .map(|w| fold(w.trim_matches(|c: char| !c.is_alphanumeric())))
        .find(|w| w.chars().count() >= 3)
}

/// ¿Ese ingreso es el cobro de un por cobrar?
pub fn is_payment(db: &Db, movement_id: &str) -> Result<bool> {
    Ok(db.conn.query_row(
        "select exists (select 1 from receivable_payments where movement_id = ?1)",
        [movement_id],
        |r| r.get(0),
    )?)
}

/// Enlaza un ingreso que ya estaba registrado. Sin monto, se aplica completo.
pub fn link_payment(db: &Db, id: &str, movement_id: &str, amount: Option<Cents>) -> Result<Receivable> {
    db.tx(|| {
        let v = get(db, id)?;
        let m = movements::get(db, movement_id)?;
        if m.kind != MovementKind::Income || m.excluded || m.transfer_of.is_some() {
            return Err(Error::invalid("Solo se puede vincular un ingreso que cuente en tus totales"));
        }
        if m.currency != v.currency {
            return Err(Error::invalid("El ingreso está en otra moneda"));
        }
        if is_payment(db, movement_id)? {
            return Err(Error::invalid("Ese ingreso ya está vinculado a un por cobrar"));
        }
        let amount = amount.unwrap_or(m.amount);
        if amount > m.amount {
            return Err(Error::invalid("El monto supera el del ingreso"));
        }
        check_payment(&v, amount)?;
        attach_payment(db, id, movement_id, amount)
    })
}

/// Un ingreso que deja de contar tampoco paga una deuda: se desvincula y lo que
/// cubría vuelve a quedar por cobrar.
pub(super) fn movement_excluded(db: &Db, movement_id: &str) -> Result<()> {
    let owed: Option<Option<String>> = db
        .conn
        .query_row(
            "select v.rhe_receipt_id from receivable_payments p join receivables v on v.id = p.receivable_id where p.movement_id = ?1",
            [movement_id],
            |r| r.get(0),
        )
        .optional()?;
    let Some(receipt) = owed else { return Ok(()) };
    db.conn.execute("delete from receivable_payments where movement_id = ?1", [movement_id])?;
    db.conn.execute(
        "update rhe_receipts set movement_id = null, updated_at = ?1 where id = ?2 and movement_id = ?3",
        params![db.now_iso(), receipt, movement_id],
    )?;
    Ok(())
}

/// Corregir el monto de un ingreso corrige también el cobro que representa. Si
/// solo una parte se aplicaba a este por cobrar, esa parte se conserva.
pub(super) fn movement_amount_changed(db: &Db, movement_id: &str, old: Cents, new: Cents) -> Result<()> {
    let found: Option<(String, Cents)> = db
        .conn
        .query_row("select receivable_id, amount from receivable_payments where movement_id = ?1", [movement_id], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .optional()?;
    let Some((id, applied)) = found else { return Ok(()) };
    // No se puede cobrar más de lo que falta: el resto queda solo como ingreso.
    let limit = applied + get(db, &id)?.remaining;
    let amount = if applied == old { new.min(limit) } else { applied.min(new) };
    db.conn.execute("update receivable_payments set amount = ?1 where movement_id = ?2", params![amount, movement_id])?;
    Ok(())
}

/// Solo quita el enlace: el ingreso se queda.
pub fn unlink_payment(db: &Db, id: &str, payment_id: &str) -> Result<Receivable> {
    db.tx(|| {
        let v = get(db, id)?;
        let payment =
            v.payments.iter().find(|p| p.id == payment_id).ok_or_else(|| Error::not_found("El cobro ya no existe"))?;
        db.conn.execute("delete from receivable_payments where id = ?1", [payment_id])?;
        // El recibo tenía ese ingreso solo a través de este por cobrar.
        db.conn.execute(
            "update rhe_receipts set movement_id = null, updated_at = ?1 where id = ?2 and movement_id = ?3",
            params![db.now_iso(), v.rhe_receipt_id, payment.movement_id],
        )?;
        get(db, id)
    })
}

/// Ingresos sin vincular que podrían ser un cobro, los más probables primero.
pub fn candidates(db: &Db, id: &str) -> Result<Vec<Movement>> {
    let v = get(db, id)?;
    let first = v.installments.iter().map(|i| i.due_on).min();
    let last = v.installments.iter().map(|i| i.effective_on).max();
    let (Some(first), Some(last)) = (first, last) else { return Ok(vec![]) };

    let word = key_word(&v.counterparty);
    let same_name = |m: &Movement| match (&word, &m.counterparty) {
        (Some(w), Some(c)) => fold(c).contains(w),
        _ => false,
    };
    // El sueldo nunca es el pago de alguien que debe.
    let salary: HashSet<String> = categories::list(db)?
        .into_iter()
        .filter(|c| fold(&c.name).starts_with("sueldo"))
        .map(|c| c.id)
        .collect();

    let filter = Filter {
        kind: Some(MovementKind::Income),
        currency: Some(v.currency),
        ..Filter::days(first - Duration::days(15), last + Duration::days(30))
    };
    let mut found = vec![];
    for m in movements::list(db, &filter.counted())? {
        let is_salary = m.category_id.as_ref().is_some_and(|c| salary.contains(c));
        if m.transfer_of.is_none() && m.recurring_id.is_none() && !is_salary && !is_payment(db, &m.id)? {
            found.push(m);
        }
    }
    // Ya vienen del más nuevo al más antiguo, y este orden es estable.
    found.sort_by_key(|m| Reverse((same_name(m), m.amount <= v.remaining)));
    found.truncate(MAX_CANDIDATES);
    Ok(found)
}

/// ¿Este ingreso parece el cobro? Lleva el nombre de quien debe o el monto exacto
/// que falta. Del resto de `candidates` solo coincide la fecha.
pub fn is_likely(v: &Receivable, m: &Movement) -> bool {
    let named = key_word(&v.counterparty)
        .is_some_and(|w| [&m.counterparty, &m.note].into_iter().flatten().any(|text| fold(text).contains(&w)));
    named || m.amount == v.remaining || Some(m.amount) == v.next_amount
}

/// "Aún no me pagan": un ingreso registrado pasa a ser un por cobrar de una cuota.
pub fn from_movement(db: &Db, movement_id: &str, due_on: NaiveDate) -> Result<Receivable> {
    db.tx(|| {
        let m = movements::get(db, movement_id)?;
        if m.kind != MovementKind::Income || m.transfer_of.is_some() {
            return Err(Error::invalid("Solo un ingreso puede pasar a por cobrar"));
        }
        if is_payment(db, movement_id)? {
            return Err(Error::invalid("Este ingreso es el cobro de un por cobrar"));
        }
        let owner = |table: &str| -> Result<Option<String>> {
            let sql = format!("select id from {table} where movement_id = ?1 limit 1");
            Ok(db.conn.query_row(&sql, [movement_id], |r| r.get(0)).optional()?)
        };
        let (draft, receipt) = (owner("rhe_drafts")?, owner("rhe_receipts")?);
        let input = Input {
            description: m.note,
            currency: m.currency,
            category_id: m.category_id,
            ..Input::new(m.counterparty.unwrap_or_else(|| "Sin nombre".into()), vec![(due_on, m.amount)])
        };
        let id = insert(db, &input, draft.as_deref(), receipt.as_deref())?;
        // Se sueltan antes de borrar: el borrador sigue por emitir, y el recibo
        // queda marcado para que la conciliación no vuelva a crear el ingreso.
        let now = db.now_iso();
        db.conn.execute(
            "update rhe_drafts set movement_id = null, updated_at = ?1 where movement_id = ?2",
            [&now, movement_id],
        )?;
        db.conn.execute(
            "update rhe_receipts set movement_id = null, movement_created = 1, updated_at = ?1 where movement_id = ?2",
            [&now, movement_id],
        )?;
        movements::delete(db, movement_id)?;
        get(db, &id)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dates::{from_iso, lima_date, parse_date, Period};
    use crate::services::movements::Patch;
    use crate::services::recurring;

    fn d(s: &str) -> NaiveDate {
        parse_date(s).unwrap()
    }
    fn db() -> Db {
        Db::in_memory().unwrap().with_clock(|| from_iso("2026-12-01T17:00:00Z").unwrap())
    }
    fn plan() -> Vec<(NaiveDate, Cents)> {
        vec![
            (d("2026-10-30"), Cents(150_000)),
            (d("2026-11-30"), Cents(150_000)),
            (d("2026-12-30"), Cents(150_000)),
            (d("2027-01-03"), Cents(150_000)),
            (d("2027-01-27"), Cents(75_050)),
        ]
    }
    fn input() -> Input {
        Input { description: Some("Liquidación".into()), ..Input::new("Talleres Norte", plan()) }
    }
    fn income(db: &Db, cents: i64, date: &str, who: &str) -> String {
        let new = NewMovement {
            counterparty: Some(who.into()),
            occurred_at: Some(lima_noon(d(date))),
            ..NewMovement::income(Cents(cents))
        };
        movements::create(db, new).unwrap().id
    }
    fn receipt(db: &Db, id: &str, cents: i64, movement: Option<&str>, created: bool) {
        db.conn
            .execute(
                "insert into rhe_receipts (id, serie_numero, issued_on, status, gross_amount, net_amount, movement_id,
                                           movement_created, first_seen_at, updated_at)
                 values (?1, ?1, '2026-11-30', '', ?2, ?2, ?3, ?4, '', '')",
                params![id, cents, movement, created],
            )
            .unwrap();
    }
    fn receipt_state(db: &Db, id: &str) -> (Option<String>, bool) {
        db.conn
            .query_row("select movement_id, movement_created from rhe_receipts where id = ?1", [id], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .unwrap()
    }
    fn exists(db: &Db, movement: &str) -> bool {
        movements::get(db, movement).is_ok()
    }
    fn message<T: std::fmt::Debug>(r: Result<T>) -> String {
        r.unwrap_err().to_string()
    }

    #[test]
    fn parece_el_cobro_por_el_nombre_o_por_el_monto_exacto() {
        let db = db();
        let v = create(&db, &input()).unwrap();
        let likely = |cents, who: &str| is_likely(&v, &movements::get(&db, &income(&db, cents, "2026-11-30", who)).unwrap());
        assert!(likely(1_000, "YAPE TALLERES NTE"));
        // La primera cuota completa, o todo lo que falta.
        assert!(likely(150_000, "Otro nombre"));
        assert!(likely(675_050, "Otro nombre"));
        assert!(!likely(1_000, "Otro nombre"));
    }

    #[test]
    fn aplica_lo_cobrado_a_las_cuotas_en_orden() {
        use InstallmentStatus::{Overdue, Paid, Partial, Pending};
        let db = db();
        let v = create(&db, &input()).unwrap();
        let mut list = set_promised_on(&db, &v.id, &v.installments[1].id, Some(d("2026-12-04"))).unwrap().installments;
        let mut on = |paid, today| {
            apply_payments(&mut list, Cents(paid), d(today));
            list.clone()
        };
        let statuses = |l: Vec<Installment>| l.iter().map(|i| i.status).collect::<Vec<_>>();

        let l = on(225_000, "2026-12-01");
        assert_eq!((l[1].paid, l[1].remaining, l[1].effective_on), (Cents(75_000), Cents(75_000), d("2026-12-04")));
        assert_eq!(statuses(l), [Paid, Partial, Pending, Pending, Pending]);
        // El mismo día prometido todavía no está vencida.
        assert_eq!(statuses(on(225_000, "2026-12-04"))[1], Partial);
        assert_eq!(statuses(on(225_000, "2026-12-05"))[1], Overdue);
        assert_eq!(statuses(on(0, "2026-12-05")), [Overdue, Overdue, Pending, Pending, Pending]);
    }

    #[test]
    fn valida_los_datos() {
        let db = db();
        let expense = categories::create(&db, "Gasto", MovementKind::Expense).unwrap().id;
        for bad in [
            Input::new("  ", plan()),
            Input::new("x".repeat(201), plan()),
            Input::new("X", vec![]),
            Input::new("X", vec![(d("2026-12-01"), Cents(0))]),
            Input::new("X", vec![(d("2026-12-01"), Cents(100)); 61]),
            Input { description: Some("x".repeat(501)), ..input() },
            Input { category_id: Some(expense), ..input() },
        ] {
            assert!(create(&db, &bad).is_err(), "{bad:?}");
        }
        assert!(list(&db).unwrap().is_empty());
    }

    #[test]
    fn suma_los_cobros_y_respeta_la_fecha_prometida() {
        let db = db();
        let v = create(&db, &input()).unwrap();
        assert_eq!((v.status, v.total, v.paid, v.remaining), (Status::Open, Cents(675_050), Cents(0), Cents(675_050)));
        add_payment(&db, &v.id, Cents(150_000), d("2026-10-30"), Some("Interbank")).unwrap();
        let v = add_payment(&db, &v.id, Cents(75_000), d("2026-11-30"), Some("Interbank")).unwrap();
        let second = &v.installments[1].id;
        let v = set_promised_on(&db, &v.id, second, Some(d("2026-12-04"))).unwrap();
        assert_eq!((v.paid, v.remaining, v.payments.len()), (Cents(225_000), Cents(450_050), 2));
        assert_eq!((v.next_due_on, v.next_amount), (Some(d("2026-12-04")), Some(Cents(75_000))));
        assert_eq!(list_open(&db).unwrap().len(), 1);
        assert_eq!(set_promised_on(&db, &v.id, second, None).unwrap().installments[1].promised_on, None);
        assert!(matches!(set_promised_on(&db, &v.id, "no", None), Err(Error::NotFound(_))));
    }

    #[test]
    fn un_cobro_crea_un_ingreso_de_verdad() {
        let db = db();
        let cat = categories::create(&db, "Honorarios", MovementKind::Income).unwrap().id;
        let v = create(&db, &Input { category_id: Some(cat.clone()), ..input() }).unwrap();
        let v = add_payment(&db, &v.id, Cents(150_000), d("2026-10-30"), Some(" Interbank ")).unwrap();
        let m = movements::get(&db, &v.payments[0].movement_id).unwrap();
        assert_eq!((m.kind, m.amount, m.currency), (MovementKind::Income, Cents(150_000), Currency::Pen));
        assert_eq!(m.provider.as_deref(), Some("Interbank"));
        assert_eq!(m.counterparty.as_deref(), Some("Talleres Norte"));
        assert_eq!(m.note.as_deref(), Some("Cobro · Liquidación"));
        assert_eq!((m.category_id, m.reviewed, lima_date(m.occurred_at)), (Some(cat), true, d("2026-10-30")));
    }

    #[test]
    fn no_se_puede_cobrar_mas_de_lo_que_falta() {
        let db = db();
        let v = create(&db, &input()).unwrap();
        let too_much = add_payment(&db, &v.id, Cents(675_051), d("2026-10-30"), None);
        assert_eq!(message(too_much), "El monto supera lo que falta cobrar (S/ 6,750.50)");
        assert!(add_payment(&db, &v.id, Cents(0), d("2026-10-30"), None).is_err());
        assert_eq!(movements::count(&db, &Filter::default()).unwrap(), 0, "un cobro rechazado no deja ingreso");
        let v = add_payment(&db, &v.id, Cents(675_050), d("2026-10-30"), None).unwrap();
        assert_eq!((v.status, v.next_due_on), (Status::Paid, None));
        assert!(list_open(&db).unwrap().is_empty());
        assert_eq!(list(&db).unwrap().len(), 1);
    }

    #[test]
    fn vincula_un_ingreso_existente_una_sola_vez() {
        let db = db();
        let v = create(&db, &input()).unwrap();
        let m = income(&db, 150_000, "2026-11-30", "Talleres Norte");
        let linked = link_payment(&db, &v.id, &m, None).unwrap();
        assert_eq!(linked.paid, Cents(150_000));
        assert_eq!(message(link_payment(&db, &v.id, &m, None)), "Ese ingreso ya está vinculado a un por cobrar");
        assert!(matches!(link_payment(&db, &v.id, "no-existe", None), Err(Error::NotFound(_))));

        let v = unlink_payment(&db, &v.id, &linked.payments[0].id).unwrap();
        assert_eq!(v.paid, Cents::ZERO);
        assert!(exists(&db, &m), "el ingreso se queda");
        assert!(matches!(unlink_payment(&db, &v.id, &linked.payments[0].id), Err(Error::NotFound(_))));
        assert_eq!(link_payment(&db, &v.id, &m, Some(Cents(50_000))).unwrap().paid, Cents(50_000));
    }

    #[test]
    fn no_vincula_lo_que_no_corresponde() {
        let db = db();
        let v = create(&db, &input()).unwrap();
        let expense = movements::create(&db, NewMovement::expense(Cents(100))).unwrap().id;
        let usd = NewMovement { currency: Currency::Usd, ..NewMovement::income(Cents(100)) };
        let usd = movements::create(&db, usd).unwrap().id;
        let excluded = income(&db, 100, "2026-11-30", "X");
        movements::update(&db, &excluded, Patch { excluded: Some(true), ..Default::default() }).unwrap();
        for id in [&expense, &usd, &excluded] {
            assert!(link_payment(&db, &v.id, id, None).is_err());
        }
        let m = income(&db, 100, "2026-11-30", "X");
        assert_eq!(message(link_payment(&db, &v.id, &m, Some(Cents(101)))), "El monto supera el del ingreso");
    }

    #[test]
    fn sugiere_ingresos_cercanos_primero_los_del_mismo_nombre() {
        let db = db();
        let v = create(&db, &input()).unwrap();
        let linked = income(&db, 150_000, "2026-10-30", "Talleres Norte");
        link_payment(&db, &v.id, &linked, None).unwrap();
        let other = income(&db, 10_000, "2026-11-20", "Otro cliente");
        let same = income(&db, 100_000, "2026-11-10", "TALLERES NORTE SAC");
        let too_big = income(&db, 900_000, "2026-11-25", "Otro cliente");
        income(&db, 100_000, "2024-01-01", "Talleres Norte");
        let nameless = movements::create(&db, NewMovement {
            occurred_at: Some(lima_noon(d("2026-11-15"))),
            ..NewMovement::income(Cents(5_000))
        });
        let ids: Vec<_> = candidates(&db, &v.id).unwrap().into_iter().map(|m| m.id).collect();
        assert_eq!(ids, [same, other, nameless.unwrap().id, too_big]);
    }

    #[test]
    fn no_sugiere_el_sueldo_ni_lo_recurrente() {
        let db = db();
        let v = create(&db, &input()).unwrap();
        let ok = income(&db, 100_000, "2026-11-30", "Talleres Norte");
        let salary = categories::list(&db).unwrap().into_iter().find(|c| c.name == "Sueldo").unwrap().id;
        let paid = income(&db, 200_000, "2026-11-30", "Empresa SAC");
        movements::update(&db, &paid, Patch { category_id: Some(Some(salary)), ..Default::default() }).unwrap();
        let rent = recurring::Input {
            kind: MovementKind::Income,
            amount: Cents(200_000),
            currency: Currency::Pen,
            counterparty: Some("Alquiler".into()),
            note: None,
            category_id: None,
            day_of_month: 30,
            start_period: Period::parse("2026-11").unwrap(),
        };
        assert_eq!(recurring::create(&db, &rent).unwrap().1, 1);
        let ids: Vec<_> = candidates(&db, &v.id).unwrap().into_iter().map(|m| m.id).collect();
        assert_eq!(ids, [ok]);
    }

    #[test]
    fn cerrar_lo_oculta_y_borrar_conserva_lo_cobrado() {
        let db = db();
        let v = create(&db, &input()).unwrap();
        let paid = add_payment(&db, &v.id, Cents(50_000), d("2026-10-30"), None).unwrap();
        assert_eq!(set_closed(&db, &v.id, true).unwrap().status, Status::Closed);
        assert!(list_open(&db).unwrap().is_empty());
        assert!(message(add_payment(&db, &v.id, Cents(100), d("2026-10-30"), None)).contains("reábrelo"));
        assert_eq!(set_closed(&db, &v.id, false).unwrap().status, Status::Open);
        delete(&db, &v.id).unwrap();
        assert!(exists(&db, &paid.payments[0].movement_id));
        assert!(matches!(delete(&db, &v.id), Err(Error::NotFound(_))));
        assert!(matches!(set_closed(&db, &v.id, true), Err(Error::NotFound(_))));
    }

    #[test]
    fn editar_cambia_las_cuotas_y_conserva_cobros_y_promesas() {
        let db = db();
        let v = create(&db, &input()).unwrap();
        for i in [0, 1] {
            set_promised_on(&db, &v.id, &v.installments[i].id, Some(d("2026-12-20"))).unwrap();
        }
        add_payment(&db, &v.id, Cents(50_000), d("2026-10-30"), None).unwrap();
        let new = Input::new("Talleres Norte SAC", vec![(d("2026-10-30"), Cents(100_000)), (d("2026-12-15"), Cents(50_000))]);
        let e = update(&db, &v.id, &new).unwrap();
        assert_eq!((e.counterparty.as_str(), e.total, e.paid), ("Talleres Norte SAC", Cents(150_000), Cents(50_000)));
        // La primera cuota sigue igual; la segunda cambió de fecha.
        assert_eq!(e.installments.iter().map(|i| i.promised_on).collect::<Vec<_>>(), [Some(d("2026-12-20")), None]);
        assert!(message(update(&db, &v.id, &Input { currency: Currency::Usd, ..new })).contains("moneda"));
        assert!(matches!(update(&db, "no", &input()), Err(Error::NotFound(_))));
    }

    #[test]
    fn los_abiertos_van_por_vencimiento_aunque_haya_cerrados_en_medio() {
        let db = db();
        let add = |who: &str, date: &str| create(&db, &Input::new(who, vec![(d(date), Cents(100))])).unwrap().id;
        add("primero", "2026-12-01");
        let closed = add("cerrado", "2026-11-01");
        add("segundo", "2026-12-05");
        set_closed(&db, &closed, true).unwrap();
        let names: Vec<_> = list(&db).unwrap().into_iter().map(|v| v.counterparty).collect();
        assert_eq!(names, ["primero", "segundo", "cerrado"]);
    }

    // Recibos por honorarios --------------------------------------------------------

    #[test]
    fn aun_no_me_pagan_mueve_el_recibo_por_emitir() {
        let db = db();
        let m = income(&db, 234_560, "2026-11-30", "Talleres Norte");
        db.conn
            .execute(
                "insert into rhe_drafts (id, movement_id, client_doc_type, client_name, description, gross_amount,
                                         withholding, created_at, updated_at)
                 values ('b', ?1, 'RUC', 'Talleres Norte', 'Servicio', 234560, 0, '', '')",
                [&m],
            )
            .unwrap();
        let v = from_movement(&db, &m, d("2026-12-10")).unwrap();
        assert_eq!((v.counterparty.as_str(), v.total, v.status), ("Talleres Norte", Cents(234_560), Status::Open));
        assert_eq!((v.rhe_draft_id.as_deref(), v.installments[0].due_on), (Some("b"), d("2026-12-10")));
        assert!(!exists(&db, &m));
        let draft: (Option<String>, String) = db
            .conn
            .query_row("select movement_id, status from rhe_drafts", [], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap();
        assert_eq!(draft, (None, "pending".into()), "sigue por emitir");
        assert!(matches!(from_movement(&db, &m, d("2026-12-10")), Err(Error::NotFound(_))));
    }

    #[test]
    fn aun_no_me_pagan_evita_que_el_recibo_vuelva_a_crear_el_ingreso() {
        let db = db();
        let m = income(&db, 10_000, "2026-11-30", "Talleres Norte");
        receipt(&db, "E001-5", 10_000, Some(&m), false);
        let v = from_movement(&db, &m, d("2026-12-10")).unwrap();
        assert_eq!(v.rhe_receipt_id.as_deref(), Some("E001-5"));
        assert_eq!(receipt_state(&db, "E001-5"), (None, true));
        // Al cobrarse y luego desvincularse, el recibo no se queda con el ingreso.
        let v = add_payment(&db, &v.id, Cents(10_000), d("2026-12-01"), None).unwrap();
        assert_eq!(receipt_state(&db, "E001-5").0.as_ref(), Some(&v.payments[0].movement_id));
        unlink_payment(&db, &v.id, &v.payments[0].id).unwrap();
        assert_eq!(receipt_state(&db, "E001-5").0, None);
    }

    #[test]
    fn un_gasto_o_un_cobro_no_pasan_a_por_cobrar() {
        let db = db();
        let expense = movements::create(&db, NewMovement::expense(Cents(100))).unwrap().id;
        assert!(from_movement(&db, &expense, d("2026-12-10")).is_err());
        let v = create(&db, &input()).unwrap();
        let v = add_payment(&db, &v.id, Cents(100), d("2026-11-30"), None).unwrap();
        let payment = &v.payments[0].movement_id;
        assert_eq!(message(from_movement(&db, payment, d("2026-12-10"))), "Este ingreso es el cobro de un por cobrar");
        assert!(exists(&db, payment));
    }

    #[test]
    fn el_recibo_toma_el_ingreso_solo_si_se_cobra_de_una_vez() {
        let db = db();
        for (id, parts) in [("E001-1", vec![10_000]), ("E001-2", vec![4_000, 6_000])] {
            receipt(&db, id, 10_000, None, false);
            let one = Input::new("Talleres Norte", vec![(d("2026-11-30"), Cents(10_000))]);
            let v = insert(&db, &one, None, Some(id)).unwrap();
            for cents in &parts {
                add_payment(&db, &v, Cents(*cents), d("2026-12-01"), None).unwrap();
            }
            assert_eq!(receipt_state(&db, id).0.is_some(), parts.len() == 1);
        }
    }

    #[test]
    fn borrar_uno_que_nacio_de_un_recibo_no_deja_que_reaparezca() {
        let db = db();
        receipt(&db, "E001-1", 10_000, None, false);
        let one = Input::new("Talleres Norte", vec![(d("2026-11-30"), Cents(10_000))]);
        let v = insert(&db, &one, None, Some("E001-1")).unwrap();
        delete(&db, &v).unwrap();
        assert_eq!(receipt_state(&db, "E001-1"), (None, true));
    }

    #[test]
    fn corregir_el_ingreso_corrige_lo_cobrado() {
        let db = db();
        let v = create(&db, &Input::new("Talleres Norte", vec![(d("2026-11-30"), Cents(200_000))])).unwrap();
        let v = add_payment(&db, &v.id, Cents(150_000), d("2026-11-30"), None).unwrap();
        let paid = v.payments[0].movement_id.clone();
        let change = |cents: i64| {
            movements::update(&db, &paid, Patch { amount: Some(Cents(cents)), ..Default::default() }).unwrap();
            get(&db, &v.id).unwrap().paid
        };
        assert_eq!(change(50_000), Cents(50_000));
        assert_eq!(change(300_000), Cents(200_000), "no se cobra más de lo que se debía");
        // Si solo se aplicaba una parte, esa parte se queda mientras alcance.
        assert_eq!((change(250_000), change(120_000)), (Cents(200_000), Cents(120_000)));
    }

    #[test]
    fn un_cobro_que_deja_de_contar_devuelve_la_deuda() {
        let db = db();
        let v = create(&db, &input()).unwrap();
        let v = add_payment(&db, &v.id, Cents(150_000), d("2026-10-30"), None).unwrap();
        assert_eq!(v.paid, Cents(150_000));
        let id = movements::list(&db, &Default::default()).unwrap()[0].id.clone();
        // Cobrado, no puede volverse un gasto: antes hay que soltarlo.
        let spent = Patch { kind: Some(crate::models::MovementKind::Expense), ..Default::default() };
        assert!(movements::update(&db, &id, spent.clone()).is_err());
        movements::update(&db, &id, Patch { excluded: Some(true), ..Default::default() }).unwrap();
        let v = get(&db, &v.id).unwrap();
        assert_eq!(v.paid, Cents::ZERO);
        assert!(!is_payment(&db, &id).unwrap());
        movements::update(&db, &id, spent).unwrap();
    }
}
