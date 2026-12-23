//! El mismo pago anotado dos veces: a mano o por un recurrente, y otra vez cuando
//! llega el aviso del banco. Sin esto sumaría doble y sin avisar.
//!
//! Si lo creó un recurrente y el comercio coincide, se juntan solos. En los demás
//! casos se le pregunta a la persona, en "Por revisar".

use super::movements::{self, get};
use crate::dates::to_iso;
use crate::error::{Error, Result};
use crate::models::Movement;
use crate::text::same_merchant;
use crate::Db;
use chrono::Duration;
use rusqlite::params;
use std::collections::HashSet;

/// El banco cobra el fijo unos días antes o después; lo anotado a mano es casi del mismo día.
const RECURRING_DAYS: i64 = 5;
const NOTED_DAYS: i64 = 2;
/// Por cuánto tiempo se pregunta por algo que ya se revisó.
const ASK_DAYS: i64 = 60;

/// Lo trajo un banco: tiene detrás un correo, un archivo o un estado de cuenta.
const FROM_BANK: &str = "(document_id is not null or statement_ref is not null) and transfer_of is null and excluded_at is null";
/// Nadie lo confirmó todavía con un aviso del banco.
const NOTED: &str = "source = 'manual' and document_id is null and statement_ref is null and transfer_of is null and excluded_at is null";

/// Los que podrían ser el mismo que `m`, entre los que cumplen `which`: primero los
/// del mismo comercio y, entre ellos, el más cercano en fecha.
fn alike(db: &Db, m: &Movement, which: &str) -> Result<Vec<Movement>> {
    let days = Duration::days(RECURRING_DAYS);
    let mut st = db.conn.prepare_cached(&format!(
        "select id from movements
          where {which} and id <> ?1 and kind = ?2 and currency = ?3 and amount = ?4 and occurred_at between ?5 and ?6"
    ))?;
    let ids = st
        .query_map(params![m.id, m.kind, m.currency, m.amount, to_iso(m.occurred_at - days), to_iso(m.occurred_at + days)], |r| r.get(0))?
        .collect::<rusqlite::Result<Vec<String>>>()?;
    let mut found = ids.iter().map(|id| get(db, id)).collect::<Result<Vec<_>>>()?;
    found.retain(|o| close_enough(m, o));
    found.sort_by_key(|o| distance(m, o));
    Ok(found)
}

fn close_enough(a: &Movement, b: &Movement) -> bool {
    let limit = if a.recurring_id.is_some() || b.recurring_id.is_some() { RECURRING_DAYS } else { NOTED_DAYS };
    (a.occurred_at - b.occurred_at).abs() <= Duration::days(limit)
}

/// Cuanto menor, más se parecen.
fn distance(a: &Movement, b: &Movement) -> (bool, Duration) {
    (!same_merchant(a.counterparty.as_deref(), b.counterparty.as_deref()), (a.occurred_at - b.occurred_at).abs())
}

/// Lo que trajo un banco y lo anotado que parece ser lo mismo.
#[derive(Debug, Clone, PartialEq)]
pub struct Pair {
    pub from_bank: Movement,
    pub noted: Movement,
}

/// Los que siguen sumando dos veces y nadie decidió, estén revisados o no: un
/// recurrente nace revisado y lo aprobado a un agente también. Lo antiguo que ya se
/// revisó no se vuelve a preguntar. Cada movimiento sale en un solo par.
pub fn pairs(db: &Db) -> Result<Vec<Pair>> {
    let mut st = db.conn.prepare_cached(&format!(
        "select b.id, n.id
           from (select * from movements where {NOTED}) n
           join (select * from movements where {FROM_BANK}) b
             on b.amount = n.amount and b.currency = n.currency and b.kind = n.kind
            and b.occurred_at between strftime('%Y-%m-%dT%H:%M:%fZ', n.occurred_at, '-{RECURRING_DAYS} days')
                                  and strftime('%Y-%m-%dT%H:%M:%fZ', n.occurred_at, '+{RECURRING_DAYS} days')
          where (b.recurring_id is null or n.recurring_id is null)
            and (b.reviewed_at is null or max(b.created_at, n.created_at) >= ?1)
            and not exists (select 1 from distinct_movements d where d.from_bank = b.id and d.noted = n.id)"
    ))?;
    let since = to_iso(db.now() - Duration::days(ASK_DAYS));
    let ids = st.query_map([since], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<Vec<(String, String)>>>()?;
    let mut all = vec![];
    for (from_bank, noted) in ids {
        let pair = Pair { from_bank: get(db, &from_bank)?, noted: get(db, &noted)? };
        if close_enough(&pair.from_bank, &pair.noted) {
            all.push(pair);
        }
    }
    all.sort_by_key(|p| distance(&p.from_bank, &p.noted));
    let mut taken = HashSet::new();
    all.retain(|p| {
        let free = !taken.contains(&p.from_bank.id) && !taken.contains(&p.noted.id);
        if free {
            taken.extend([p.from_bank.id.clone(), p.noted.id.clone()]);
        }
        free
    });
    all.sort_by_key(|p| std::cmp::Reverse(p.from_bank.occurred_at));
    Ok(all)
}

/// Cuánto espera una decisión en "Por revisar": lo que nadie revisó y los pares ya revisados.
pub fn waiting(db: &Db) -> Result<usize> {
    let unseen = movements::count(db, &movements::Filter { reviewed: Some(false), ..Default::default() })?;
    Ok(unseen + pairs(db)?.iter().filter(|p| p.from_bank.reviewed).count())
}

/// La persona dice que son dos pagos distintos: no se le vuelve a preguntar.
pub fn keep_both(db: &Db, from_bank: &str, noted: &str) -> Result<()> {
    db.conn.execute("insert or ignore into distinct_movements (from_bank, noted) values (?1, ?2)", [from_bank, noted])?;
    Ok(())
}

/// Vuelve a preguntar por ese par.
pub fn ask_again(db: &Db, from_bank: &str, noted: &str) -> Result<()> {
    db.conn.execute("delete from distinct_movements where from_bank = ?1 and noted = ?2", [from_bank, noted])?;
    Ok(())
}

/// Recién creado `id`: si es un recurrente y su aviso del banco, los junta. Devuelve el que queda.
pub(super) fn settle(db: &Db, id: &str) -> Result<String> {
    let m = get(db, id)?;
    let which = if m.recurring_id.is_some() { FROM_BANK } else { NOTED };
    let same = alike(db, &m, which)?.into_iter().find(|o| {
        o.recurring_id.is_some() != m.recurring_id.is_some() && same_merchant(m.counterparty.as_deref(), o.counterparty.as_deref())
    });
    let Some(other) = same else { return Ok(m.id) };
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
            "update movements set refund_of = ?1 where refund_of = ?2",
            "update donation_receipts set linked_movement_id = ?1 where linked_movement_id = ?2",
            "update or ignore rhe_receipts set movement_id = ?1 where movement_id = ?2",
            "update rhe_drafts set movement_id = ?1 where movement_id = ?2",
            "insert or ignore into movement_tags (movement_id, tag_id) select ?1, tag_id from movement_tags where movement_id = ?2",
        ] {
            db.conn.execute(sql, [noted, from_bank])?;
        }
        if kept.parts.is_empty() {
            db.conn.execute("update movement_parts set movement_id = ?1 where movement_id = ?2", [noted, from_bank])?;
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
    use crate::dates::{from_iso, lima_date, Period};
    use crate::models::MovementSource;
    use crate::money::Cents;
    use crate::services::movements::{Filter, NewMovement};
    use crate::services::{categories, recurring};

    fn db() -> Db {
        Db::in_memory().unwrap().with_clock(|| from_iso("2026-07-20T17:00:00Z").unwrap())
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
        let late = db();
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
        let early = db();
        bank(&early, 4_490, "NETFLIX.COM", 3);
        monthly(&early, 4_490, "Netflix", 5);
        let list = all(&early);
        assert_eq!((list.len(), list[0].recurring_id.is_some(), lima_date(list[0].occurred_at)), (1, true, lima_date(at(3))));
    }

    #[test]
    fn lo_dudoso_no_se_junta_solo() {
        let db = db();
        monthly(&db, 150_000, "Alquiler", 1);
        let transfer = bank(&db, 150_000, "JUAN PEREZ", 2);
        // Otro monto, otra fecha u otro mes no son el mismo.
        bank(&db, 150_100, "JUAN PEREZ", 2);
        bank(&db, 150_000, "JUAN PEREZ", 12);
        assert_eq!(all(&db).len(), 4);
        let found = pairs(&db).unwrap();
        assert_eq!((found.len(), &found[0].from_bank.id, found[0].noted.counterparty.as_deref()), (1, &transfer.id, Some("Alquiler")));
        let kept = merge(&db, &transfer.id, &found[0].noted.id).unwrap();
        assert_eq!((kept.counterparty.as_deref(), all(&db).len()), (Some("Alquiler"), 3));
        assert!(pairs(&db).unwrap().is_empty(), "ya confirmado, no se ofrece otra vez");
    }

    #[test]
    fn se_pregunta_aunque_el_aviso_del_banco_ya_se_reviso() {
        let db = db();
        let transfer = bank(&db, 150_000, "JUAN PEREZ", 3);
        movements::set_reviewed(&db, std::slice::from_ref(&transfer.id), true).unwrap();
        monthly(&db, 150_000, "Alquiler", 5);
        let found = pairs(&db).unwrap();
        assert_eq!((found.len(), &found[0].from_bank.id), (1, &transfer.id));

        keep_both(&db, &found[0].from_bank.id, &found[0].noted.id).unwrap();
        assert!(pairs(&db).unwrap().is_empty(), "son dos pagos: no se insiste");
        ask_again(&db, &found[0].from_bank.id, &found[0].noted.id).unwrap();
        assert_eq!(pairs(&db).unwrap(), found);

        // Meses después, lo que ya se revisó se queda como está.
        let later = db.with_clock(|| from_iso("2026-11-20T17:00:00Z").unwrap());
        assert!(pairs(&later).unwrap().is_empty());
        movements::set_reviewed(&later, std::slice::from_ref(&transfer.id), false).unwrap();
        assert_eq!(pairs(&later).unwrap().len(), 1);
    }

    #[test]
    fn entre_dos_del_mismo_monto_y_dia_gana_el_del_mismo_comercio() {
        for names in [["HBO Max", "Disney"], ["Disney", "HBO Max"]] {
            let db = db();
            for who in names {
                monthly(&db, 2_990, who, 5);
            }
            let kept = bank(&db, 2_990, "DISNEY PLUS", 5);
            assert_eq!((kept.counterparty.as_deref(), all(&db).len()), (Some("Disney"), 2));
            assert!(pairs(&db).unwrap().is_empty(), "HBO Max no se cruza con lo que ya es de Disney");
        }
        // Lo mismo si el banco llegó antes y los recurrentes se crean después.
        let db = db();
        bank(&db, 2_990, "DISNEY PLUS", 5);
        monthly(&db, 2_990, "HBO Max", 5);
        monthly(&db, 2_990, "Disney", 5);
        assert_eq!(all(&db).len(), 2);
    }

    #[test]
    fn cada_movimiento_se_ofrece_una_sola_vez() {
        let db = db();
        let mine = |day| {
            let new = NewMovement { counterparty: Some("Pasaje".into()), occurred_at: Some(at(day)), ..NewMovement::expense(Cents(250)) };
            movements::create(&db, new).unwrap().id
        };
        let (first, second) = (mine(10), mine(11));
        let (a, b) = (bank(&db, 250, "ATU", 10).id, bank(&db, 250, "ATU", 11).id);
        let found: Vec<_> = pairs(&db).unwrap().into_iter().map(|p| (p.from_bank.id, p.noted.id)).collect();
        assert_eq!(found, [(b, second), (a, first)]);
    }

    #[test]
    fn lo_anotado_a_mano_se_ofrece_pero_decide_la_persona() {
        let db = db();
        let mine = |day| {
            let new = NewMovement { counterparty: Some("Taxi".into()), occurred_at: Some(at(day)), ..NewMovement::expense(Cents(2_500)) };
            movements::create(&db, new).unwrap()
        };
        let (near, _far) = (mine(10), mine(14));
        let paid = bank(&db, 2_500, "TAXI APP", 11);
        assert_eq!(all(&db).len(), 3, "pudieron ser dos viajes");
        let found = pairs(&db).unwrap();
        assert_eq!((found.len(), &found[0].from_bank.id, &found[0].noted.id), (1, &paid.id, &near.id));
        let other = bank(&db, 2_600, "TAXI APP", 10);
        assert!(merge(&db, &other.id, &near.id).is_err());
    }
}
