//! Devoluciones: un ingreso que no es ganancia, sino una compra que costó menos.
//!
//! Unida a su compra, la devolución deja de sumar como ingreso y la compra cuenta por
//! lo que quedó, en el mes y la categoría de la compra. En los saldos no cambia nada:
//! la plata salió y volvió.

use crate::dates::to_iso;
use crate::error::{Error, Result};
use crate::models::{Movement, MovementKind};
use crate::money::Cents;
use crate::services::{movements, receivables};
use crate::text::{fold, join_present, same_merchant};
use crate::Db;
use chrono::Duration;
use regex::Regex;
use rusqlite::params;
use std::sync::LazyLock;

/// Hasta cuántos días antes se busca la compra.
const WINDOW: i64 = 180;
const LIMIT: usize = 30;

static REFUND: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\b(devoluci|devuelto|reembols|extorn|anulaci|refund)").expect("regex"));

/// Las compras que podría devolver, primero la más probable: del mismo comercio, por el
/// mismo monto y la más reciente.
pub fn candidates(db: &Db, refund: &Movement) -> Result<Vec<Movement>> {
    if refund.kind != MovementKind::Income {
        return Ok(vec![]);
    }
    let filter = movements::Filter {
        from: Some(refund.occurred_at - Duration::days(WINDOW)),
        // El banco puede avisar la devolución con la fecha de la compra.
        to: Some(refund.occurred_at + Duration::days(1)),
        kind: Some(MovementKind::Expense),
        currency: Some(refund.currency),
        ..Default::default()
    };
    let mut found = movements::list(db, &filter.counted())?;
    found.retain(|m| room(m, refund) >= refund.amount);
    let same = |m: &Movement| same_merchant(m.counterparty.as_deref(), refund.counterparty.as_deref());
    found.sort_by_key(|m| (!same(m), m.net() != refund.amount, (refund.occurred_at - m.occurred_at).abs()));
    found.truncate(LIMIT);
    Ok(found)
}

/// Lo que todavía se puede devolver de una compra, sin contar esta devolución.
fn room(purchase: &Movement, refund: &Movement) -> Cents {
    let own = if refund.refund_of.as_ref() == Some(&purchase.id) { refund.amount } else { Cents::ZERO };
    purchase.amount - purchase.refunded + own
}

/// Las devoluciones de una compra, de la más antigua a la más reciente.
pub fn of(db: &Db, purchase: &str) -> Result<Vec<Movement>> {
    let mut st = db.conn.prepare_cached("select id from movements where refund_of = ?1 order by occurred_at, id")?;
    let ids = st.query_map([purchase], |r| r.get(0))?.collect::<rusqlite::Result<Vec<String>>>()?;
    ids.iter().map(|id| movements::get(db, id)).collect()
}

/// Une la devolución a su compra; `None` la suelta y vuelve a ser un ingreso.
pub(crate) fn set(db: &Db, refund: &Movement, purchase: Option<&str>) -> Result<()> {
    if refund.refund_of.as_deref() == purchase {
        return Ok(());
    }
    let now = db.now_iso();
    let Some(purchase) = purchase else {
        db.conn.execute(
            "update movements set refund_of = null, excluded_at = null, excluded_reason = null, reviewed_at = coalesce(reviewed_at, ?1)
              where id = ?2",
            [&now, &refund.id],
        )?;
        return Ok(());
    };
    let bought = movements::get(db, purchase)?;
    let wrong = if refund.kind != MovementKind::Income {
        Some("Solo un ingreso puede ser la devolución de una compra")
    } else if bought.kind != MovementKind::Expense {
        Some("La devolución se une a un gasto")
    } else if bought.currency != refund.currency {
        Some("La compra y la devolución son de distinta moneda")
    } else if refund.transfer_of.is_some() {
        Some("Es un pase entre tus cuentas, no una devolución")
    } else if room(&bought, refund) < refund.amount {
        Some("Lo devuelto no puede ser más que la compra")
    } else {
        None
    };
    if let Some(wrong) = wrong {
        return Err(Error::invalid(wrong));
    }
    for (sql, what) in [
        ("select 1 from receivable_payments where movement_id = ?1", "es el cobro de algo que te deben"),
        ("select 1 from rhe_receipts where movement_id = ?1", "es el ingreso de un recibo por honorarios"),
        ("select 1 from movement_parts where movement_id = ?1", "está repartido entre categorías"),
    ] {
        if db.conn.prepare_cached(sql)?.exists([&refund.id])? {
            return Err(Error::invalid(format!("No puede ser una devolución: {what}")));
        }
    }
    db.conn.execute(
        "update movements set refund_of = ?1, excluded_at = coalesce(excluded_at, ?2), excluded_reason = null,
                reviewed_at = coalesce(reviewed_at, ?2) where id = ?3",
        params![purchase, now, refund.id],
    )?;
    receivables::movement_excluded(db, &refund.id)
}

/// Recién llegado del banco: si dice que es una devolución y hay una sola compra igual,
/// del mismo comercio y por el mismo monto, se unen. Queda por revisar.
pub(crate) fn recognize(db: &Db, id: &str) -> Result<()> {
    let m = movements::get(db, id)?;
    let text = fold(&join_present(&[m.counterparty.as_deref(), m.note.as_deref()]).unwrap_or_default());
    let by_parser = "select 1 from movements m join documents d on d.id = m.document_id
                      where m.id = ?1 and (d.matched_by like '%devolucion%' or fold(d.subject) like '%devoluci%')";
    if !REFUND.is_match(&text) && !db.conn.prepare_cached(by_parser)?.exists([id])? {
        return Ok(());
    }
    let mut same = candidates(db, &m)?;
    same.retain(|p| p.net() == m.amount && same_merchant(p.counterparty.as_deref(), m.counterparty.as_deref()));
    if let [only] = same.as_slice() {
        db.conn.execute(
            "update movements set refund_of = ?1, excluded_at = ?2 where id = ?3",
            [&only.id, &to_iso(db.now()), &m.id],
        )?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dates::{from_iso, Period};
    use crate::models::{MovementSource, Part};
    use crate::money::Currency;
    use crate::services::movements::{counted, Filter, NewMovement, Patch, Pick};
    use crate::services::{names, reports};

    fn db() -> Db {
        Db::in_memory().unwrap().with_clock(|| from_iso("2026-07-15T17:00:00Z").unwrap())
    }
    fn spent(db: &Db, cents: i64, who: &str) -> Movement {
        let occurred_at = from_iso("2026-06-20T17:00:00Z");
        movements::create(db, NewMovement { counterparty: Some(who.into()), occurred_at, ..NewMovement::expense(Cents(cents)) }).unwrap()
    }
    fn back(db: &Db, cents: i64, who: &str) -> Movement {
        movements::create(db, NewMovement { counterparty: Some(who.into()), ..NewMovement::income(Cents(cents)) }).unwrap()
    }
    fn link(db: &Db, refund: &Movement, purchase: Option<&Movement>) -> Result<Movement> {
        movements::update(db, &refund.id, Patch { refund_of: Some(purchase.map(|p| p.id.clone())), ..Default::default() })
    }
    fn totals(db: &Db) -> (i64, i64) {
        let s = reports::summary(db, &Filter::default()).unwrap();
        let pen = s.currencies.get(&Currency::Pen).cloned().unwrap_or_default();
        (pen.income.total.0, pen.expense.total.0)
    }

    #[test]
    fn la_devolucion_baja_la_compra_y_no_suma_como_ingreso() {
        let db = db();
        let (buy, refund) = (spent(&db, 30_000, "Tienda Sur"), back(&db, 10_000, "Tienda Sur"));
        assert_eq!(totals(&db), (10_000, 30_000));
        assert_eq!(candidates(&db, &refund).unwrap()[0].id, buy.id);
        let linked = link(&db, &refund, Some(&buy)).unwrap();
        assert!(linked.excluded && linked.refund_of == Some(buy.id.clone()));
        assert_eq!(totals(&db), (0, 20_000));
        // Cuenta en el mes de la compra.
        let june = reports::summary(&db, &Filter::month(Period::parse("2026-06").unwrap())).unwrap();
        assert_eq!(june.currencies[&Currency::Pen].expense.total, Cents(20_000));
        assert_eq!(of(&db, &buy.id).unwrap().len(), 1);

        let more = back(&db, 25_000, "Tienda Sur");
        assert!(link(&db, &more, Some(&buy)).is_err(), "no pueden devolver más de lo pagado");
        assert!(movements::update(&db, &buy.id, Patch { amount: Some(Cents(5_000)), ..Default::default() }).is_err());
        assert!(movements::update(&db, &refund.id, Patch { amount: Some(Cents(31_000)), ..Default::default() }).is_err());

        link(&db, &refund, None).unwrap();
        assert_eq!(totals(&db), (35_000, 30_000));
        link(&db, &refund, Some(&buy)).unwrap();
        movements::delete(&db, &buy.id).unwrap();
        assert_eq!(totals(&db), (35_000, 0), "sin la compra vuelve a ser un ingreso");
    }

    #[test]
    fn lo_repartido_suma_en_cada_categoria() {
        let db = db();
        let category = |n: &str| names::category_id(&db, n, Some(MovementKind::Expense)).unwrap();
        let (food, health, other) = (category("Comida"), category("Salud"), category("Otros"));
        let buy = spent(&db, 30_000, "Hipermercado");
        let part = |c: &str, a: i64| Part { category_id: Some(c.into()), amount: Cents(a) };
        let split = |category_id: &str, parts: Vec<Part>| {
            let patch = Patch { category_id: Some(Some(category_id.into())), parts: Some(parts), ..Default::default() };
            movements::update(&db, &buy.id, patch)
        };
        for wrong in [vec![part(&health, 30_000)], vec![part(&food, 100)], vec![part(&health, 0)], vec![part(&health, 1), part(&health, 1)]] {
            assert!(split(&food, wrong).is_err());
        }
        let m = split(&food, vec![part(&health, 5_000), part(&other, 10_000)]).unwrap();
        assert_eq!(m.shares(), [(Some(food.as_str()), Cents(15_000)), (Some(health.as_str()), Cents(5_000)), (Some(other.as_str()), Cents(10_000))]);

        let by = |id: &str| Filter { category: Some(Pick::Is(id.into())), ..Default::default() };
        let of = |id: &str| reports::summary(&db, &by(id)).unwrap().currencies[&Currency::Pen].expense.clone();
        assert_eq!((of(&health).total, of(&health).by_category.len(), of(&health).count), (Cents(5_000), 1, 1));
        assert_eq!(movements::list(&db, &by(&other)).unwrap().len(), 1);
        assert_eq!(counted(&m, Some(&Pick::Is(food.clone()))), Cents(15_000));
        assert_eq!(totals(&db).1, 30_000);

        // Lo devuelto sale primero de la principal.
        let refund = back(&db, 18_000, "Hipermercado");
        link(&db, &refund, Some(&buy)).unwrap();
        let m = movements::get(&db, &buy.id).unwrap();
        assert_eq!(m.shares(), [(Some(health.as_str()), Cents(5_000)), (Some(other.as_str()), Cents(7_000))]);
        assert_eq!(m.shares().iter().map(|(_, a)| *a).sum::<Cents>(), m.net());
        let all = back(&db, 12_000, "Hipermercado");
        link(&db, &all, Some(&buy)).unwrap();
        assert_eq!(movements::get(&db, &buy.id).unwrap().shares(), [(Some(food.as_str()), Cents::ZERO)]);
        assert_eq!(totals(&db), (0, 0));
    }

    #[test]
    fn lo_que_el_banco_llama_devolucion_se_une_solo_si_no_hay_duda() {
        let db = db();
        let from_bank = |cents: i64, who: &str, note: &str| {
            let new = NewMovement {
                counterparty: Some(who.into()),
                note: Some(note.into()),
                source: MovementSource::Email,
                ..NewMovement::income(Cents(cents))
            };
            movements::create(&db, new).unwrap()
        };
        let buy = spent(&db, 30_000, "Tienda Sur");
        assert_eq!(from_bank(30_000, "Tienda Sur", "Abono").refund_of, None, "nada dice que sea una devolución");
        assert_eq!(from_bank(29_000, "Tienda Sur", "Devolución").refund_of, None, "no es el mismo monto");
        let m = from_bank(30_000, "Tienda Sur", "Devolución");
        assert_eq!((m.refund_of, m.reviewed), (Some(buy.id), false), "queda por revisar");
        spent(&db, 5_000, "Cafe Luna");
        spent(&db, 5_000, "Cafe Luna");
        assert_eq!(from_bank(5_000, "Cafe Luna", "Extorno").refund_of, None, "hay dos iguales");
    }
}
