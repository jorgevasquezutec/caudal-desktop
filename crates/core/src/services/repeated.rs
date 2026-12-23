//! El mismo pago anotado dos veces: a mano o por un recurrente, y otra vez cuando
//! llega el aviso del banco. Sin esto sumaría doble y sin avisar.
//!
//! Si lo creó un recurrente y el comercio coincide, se juntan solos. En los demás
//! casos la persona decide en "Por revisar".

use super::movements::{self, get};
use crate::dates::{from_iso, to_iso};
use crate::error::{Error, Result};
use crate::models::Movement;
use crate::text::same_merchant;
use crate::Db;
use chrono::Duration;
use rusqlite::params;
use std::collections::HashMap;

/// El banco cobra el fijo unos días antes o después; lo anotado a mano es casi del mismo día.
const RECURRING_DAYS: i64 = 5;
const NOTED_DAYS: i64 = 2;

/// Lo trajo un banco: tiene detrás un correo, un archivo o un estado de cuenta.
const FROM_BANK: &str = "(document_id is not null or statement_ref is not null) and transfer_of is null and excluded_at is null";
/// Nadie lo confirmó todavía con un aviso del banco.
const NOTED: &str = "source = 'manual' and document_id is null and statement_ref is null and transfer_of is null and excluded_at is null";

/// El más cercano en fecha que podría ser el mismo que `m`, entre los que cumplen `which`.
fn closest(db: &Db, m: &Movement, which: &str) -> Result<Option<Movement>> {
    let days = Duration::days(RECURRING_DAYS);
    let mut st = db.conn.prepare_cached(&format!(
        "select id, occurred_at, recurring_id is not null from movements
          where {which} and id <> ?1 and kind = ?2 and currency = ?3 and amount = ?4 and occurred_at between ?5 and ?6"
    ))?;
    let rows = st.query_map(
        params![m.id, m.kind, m.currency, m.amount, to_iso(m.occurred_at - days), to_iso(m.occurred_at + days)],
        |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, bool>(2)?)),
    )?;
    let mut best: Option<(Duration, String)> = None;
    for row in rows {
        let (id, at, recurring) = row?;
        let Some(at) = from_iso(&at) else { continue };
        let apart = (at - m.occurred_at).abs();
        let limit = if recurring || m.recurring_id.is_some() { RECURRING_DAYS } else { NOTED_DAYS };
        if apart <= Duration::days(limit) && best.as_ref().is_none_or(|(d, _)| apart < *d) {
            best = Some((apart, id));
        }
    }
    best.map(|(_, id)| get(db, &id)).transpose()
}

/// De los que trajo un banco, cuáles parecen algo que ya estaba anotado.
pub fn noted(db: &Db, items: &[Movement]) -> Result<HashMap<String, Movement>> {
    let mut from_bank = db.conn.prepare_cached(&format!("select 1 from movements where id = ?1 and {FROM_BANK}"))?;
    let mut found = HashMap::new();
    for m in items {
        if from_bank.exists([&m.id])? {
            if let Some(other) = closest(db, m, NOTED)? {
                found.insert(m.id.clone(), other);
            }
        }
    }
    Ok(found)
}

/// Recién creado `id`: si es un recurrente y su aviso del banco, los junta. Devuelve el que queda.
pub(super) fn settle(db: &Db, id: &str) -> Result<String> {
    let m = get(db, id)?;
    let which = if m.recurring_id.is_some() { FROM_BANK } else { NOTED };
    let Some(other) = closest(db, &m, which)? else { return Ok(m.id) };
    let one_is_recurring = m.recurring_id.is_some() != other.recurring_id.is_some();
    if !one_is_recurring || !same_merchant(m.counterparty.as_deref(), other.counterparty.as_deref()) {
        return Ok(m.id);
    }
    let (from_bank, noted) = if m.recurring_id.is_some() { (other, m) } else { (m, other) };
    Ok(merge(db, &from_bank.id, &noted.id)?.id)
}

/// Son el mismo: queda lo que anotó la persona, con la fecha, el banco y el
/// documento de verdad. Los comprobantes y etiquetas de los dos se conservan.
pub fn merge(db: &Db, from_bank: &str, noted: &str) -> Result<Movement> {
    let bank = get(db, from_bank)?;
    let kept = get(db, noted)?;
    if (bank.kind, bank.currency, bank.amount) != (kept.kind, kept.currency, kept.amount) {
        return Err(Error::invalid("No son el mismo: cambió el monto, la moneda o el tipo"));
    }
    db.tx(|| {
        let linked = "select count(*) from receivable_payments where movement_id in (?1, ?2)";
        if db.conn.query_row(linked, [from_bank, noted], |r| r.get::<_, i64>(0))? > 1 {
            return Err(Error::invalid("Los dos están vinculados a un cobro: desvincula uno primero"));
        }
        for sql in [
            "update attachments set movement_id = ?1 where movement_id = ?2",
            "update receivable_payments set movement_id = ?1 where movement_id = ?2",
            "update donation_receipts set linked_movement_id = ?1 where linked_movement_id = ?2",
            "update or ignore rhe_receipts set movement_id = ?1 where movement_id = ?2",
            "update rhe_drafts set movement_id = ?1 where movement_id = ?2",
            "insert or ignore into movement_tags (movement_id, tag_id) select ?1, tag_id from movement_tags where movement_id = ?2",
        ] {
            db.conn.execute(sql, [noted, from_bank])?;
        }
        // El documento identifica a uno solo: primero se suelta del que se va.
        let (doc, row, stmt, stmt_row, source): (Option<String>, i64, Option<String>, Option<i64>, String) =
            db.conn.query_row(
                "select document_id, document_row, statement_ref, statement_row, source from movements where id = ?1",
                [from_bank],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
            )?;
        db.conn.execute("delete from movements where id = ?1", [from_bank])?;
        db.conn.execute(
            "update movements set document_id = ?1, document_row = ?2, statement_ref = ?3, statement_row = ?4, source = ?5,
                    occurred_at = ?6, provider = coalesce(?7, provider), counterparty = coalesce(counterparty, ?8),
                    category_id = coalesce(category_id, ?9), note = coalesce(note, ?10) where id = ?11",
            params![
                doc,
                row,
                stmt,
                stmt_row,
                source,
                to_iso(bank.occurred_at),
                bank.provider,
                bank.counterparty,
                bank.category_id,
                bank.note,
                noted
            ],
        )?;
        movements::set_reviewed(db, &[noted.to_owned()], true)?;
        get(db, noted)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dates::{lima_date, Period};
    use crate::models::MovementSource;
    use crate::money::Cents;
    use crate::services::movements::{Filter, NewMovement};
    use crate::services::{categories, recurring};

    fn db(now: &'static str) -> Db {
        // Cada prueba fija su fecha: el reloj es una función, no un valor.
        match now {
            "03" => Db::in_memory().unwrap().with_clock(|| from_iso("2026-07-03T17:00:00Z").unwrap()),
            _ => Db::in_memory().unwrap().with_clock(|| from_iso("2026-07-20T17:00:00Z").unwrap()),
        }
    }
    fn at(day: u32) -> chrono::DateTime<chrono::Utc> {
        from_iso(&format!("2026-07-{day:02}T15:30:00Z")).unwrap()
    }
    fn bank(db: &Db, cents: i64, who: &str, day: u32) -> Movement {
        let n: i64 = db.conn.query_row("select count(*) from documents", [], |r| r.get(0)).unwrap();
        db.conn
            .execute(
                "insert into documents (id, source, external_id, content_type, received_at, status, created_at)
                 values (?1, 'email', ?1, 'text/html', '2026-07-01T00:00:00.000Z', 'done', '2026-07-01T00:00:00.000Z')",
                [format!("d{n}")],
            )
            .unwrap();
        movements::create(db, NewMovement {
            source: MovementSource::Email,
            provider: Some("BCP".into()),
            counterparty: Some(who.into()),
            occurred_at: Some(at(day)),
            document: Some((format!("d{n}"), 0)),
            ..NewMovement::expense(Cents(cents))
        })
        .unwrap()
    }
    fn monthly(db: &Db, cents: i64, who: &str, day: u32) -> recurring::Recurring {
        let services = categories::list(db).unwrap().into_iter().find(|c| c.name == "Servicios").map(|c| c.id);
        let input = recurring::Input {
            kind: crate::models::MovementKind::Expense,
            amount: Cents(cents),
            currency: crate::money::Currency::Pen,
            counterparty: Some(who.into()),
            note: None,
            category_id: services,
            day_of_month: day,
            start_period: Period { year: 2026, month: 7 },
        };
        recurring::create(db, &input).unwrap().0
    }
    fn all(db: &Db) -> Vec<Movement> {
        movements::list(db, &Filter::default()).unwrap()
    }

    #[test]
    fn el_recurrente_y_su_aviso_del_banco_son_uno_en_cualquier_orden() {
        // Primero el recurrente, después el correo.
        let late = db("20");
        let r = monthly(&late, 4_490, "Netflix", 5);
        let kept = bank(&late, 4_490, "NETFLIX.COM", 7);
        let list = all(&late);
        assert_eq!((list.len(), &list[0].id), (1, &kept.id));
        assert_eq!(kept.recurring_id.as_deref(), Some(r.id.as_str()));
        assert_eq!((kept.counterparty.as_deref(), kept.provider.as_deref()), (Some("Netflix"), Some("BCP")));
        assert!(lima_date(kept.occurred_at) == lima_date(at(7)) && kept.reviewed && kept.category_id.is_some());
        recurring::materialize_all(&late).unwrap();
        assert_eq!(all(&late).len(), 1, "no lo vuelve a crear");

        // El banco cobró antes del día previsto.
        let early = db("20");
        bank(&early, 4_490, "NETFLIX.COM", 3);
        monthly(&early, 4_490, "Netflix", 5);
        let list = all(&early);
        assert_eq!((list.len(), list[0].recurring_id.is_some(), lima_date(list[0].occurred_at)), (1, true, lima_date(at(3))));
    }

    #[test]
    fn lo_dudoso_no_se_junta_solo() {
        let db = db("20");
        monthly(&db, 150_000, "Alquiler", 1);
        let transfer = bank(&db, 150_000, "JUAN PEREZ", 2);
        // Otro monto, otra fecha u otro mes no son el mismo.
        bank(&db, 150_100, "JUAN PEREZ", 2);
        bank(&db, 150_000, "JUAN PEREZ", 12);
        assert_eq!(all(&db).len(), 4);
        let found = noted(&db, &all(&db)).unwrap();
        assert_eq!((found.len(), found[&transfer.id].counterparty.as_deref()), (1, Some("Alquiler")));
        let kept = merge(&db, &transfer.id, &found[&transfer.id].id).unwrap();
        assert_eq!((kept.counterparty.as_deref(), all(&db).len()), (Some("Alquiler"), 3));
        assert!(noted(&db, &all(&db)).unwrap().is_empty(), "ya confirmado, no se ofrece otra vez");
    }

    #[test]
    fn lo_anotado_a_mano_se_ofrece_pero_decide_la_persona() {
        let db = db("20");
        let mine = |day| {
            let new = NewMovement { counterparty: Some("Taxi".into()), occurred_at: Some(at(day)), ..NewMovement::expense(Cents(2_500)) };
            movements::create(&db, new).unwrap()
        };
        let (near, _far) = (mine(10), mine(14));
        let paid = bank(&db, 2_500, "TAXI APP", 11);
        assert_eq!(all(&db).len(), 3, "pudieron ser dos viajes");
        assert_eq!(noted(&db, &[paid.clone()]).unwrap()[&paid.id].id, near.id);
        let other = bank(&db, 2_600, "TAXI APP", 10);
        assert!(merge(&db, &other.id, &near.id).is_err());
    }
}
