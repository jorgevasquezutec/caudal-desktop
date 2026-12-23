//! Movimientos que se repiten cada mes: el sueldo, el alquiler.
//!
//! La plantilla genera un movimiento por mes cuando llega su día. Siempre se
//! pone al día sola: si la app estuvo cerrada tres meses, crea los tres.

use crate::dates::{lima_noon, to_iso, Period};
use crate::db::new_id;
use crate::error::{Error, Result};
use crate::models::MovementKind;
use crate::money::{Cents, Currency};
use crate::services::{categories, movements};
use crate::text::clean;
use crate::Db;
use rusqlite::{params, OptionalExtension, Row};
use serde::Serialize;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Recurring {
    pub id: String,
    pub kind: MovementKind,
    pub amount: Cents,
    pub currency: Currency,
    pub counterparty: Option<String>,
    pub note: Option<String>,
    pub category_id: Option<String>,
    pub day_of_month: u32,
    pub start_period: Period,
    pub end_period: Option<Period>,
    pub ended: bool,
    pub generated_count: i64,
}

const SELECT: &str =
    "select r.*, (select count(*) from movements m where m.recurring_id = r.id) as generated_count from recurring r";

fn from_row(r: &Row<'_>) -> rusqlite::Result<Recurring> {
    Ok(Recurring {
        id: r.get("id")?,
        kind: r.get("kind")?,
        amount: r.get("amount")?,
        currency: r.get("currency")?,
        counterparty: r.get("counterparty")?,
        note: r.get("note")?,
        category_id: r.get("category_id")?,
        day_of_month: r.get("day_of_month")?,
        start_period: r.get("start_period")?,
        end_period: r.get("end_period")?,
        ended: r.get::<_, Option<String>>("ended_at")?.is_some(),
        generated_count: r.get("generated_count")?,
    })
}

pub fn list(db: &Db) -> Result<Vec<Recurring>> {
    let mut st = db.conn.prepare_cached(&format!("{SELECT} order by r.created_at desc, r.id"))?;
    let rows = st.query_map([], from_row)?.collect::<rusqlite::Result<_>>()?;
    Ok(rows)
}

pub fn get(db: &Db, id: &str) -> Result<Recurring> {
    db.conn
        .query_row(&format!("{SELECT} where r.id = ?1"), [id], from_row)
        .optional()?
        .ok_or_else(|| Error::not_found("El movimiento recurrente ya no existe"))
}

/// Datos de una plantilla, tal como los llena el formulario.
#[derive(Debug, Clone)]
pub struct Input {
    pub kind: MovementKind,
    pub amount: Cents,
    pub currency: Currency,
    pub counterparty: Option<String>,
    pub note: Option<String>,
    pub category_id: Option<String>,
    pub day_of_month: u32,
    pub start_period: Period,
}

impl Input {
    fn validate(&self, db: &Db) -> Result<()> {
        if !self.amount.is_positive() {
            return Err(Error::invalid("El monto debe ser mayor que cero"));
        }
        if !(1..=31).contains(&self.day_of_month) {
            return Err(Error::invalid("El día debe estar entre 1 y 31"));
        }
        match &self.category_id {
            Some(id) => categories::require_kind(db, id, self.kind),
            None => Ok(()),
        }
    }
}

/// Meses que ya deberían tener su movimiento.
fn due(db: &Db, start: Period, end: Option<Period>, day: u32) -> Vec<Period> {
    let current = Period::of(db.now());
    let last = end.map_or(current, |e| e.min(current));
    start.through(last).into_iter().filter(|p| lima_noon(p.day_clamped(day)) <= db.now()).collect()
}

/// Crea los movimientos que falten de una plantilla. Repetirlo no duplica.
fn materialize(db: &Db, r: &Recurring) -> Result<usize> {
    let mut created = 0;
    let mut skipped = db
        .conn
        .prepare_cached("select exists (select 1 from recurring_skips where recurring_id = ?1 and period = ?2)")?;
    for period in due(db, r.start_period, r.end_period, r.day_of_month) {
        // La persona borró el de ese mes: no pasó.
        if skipped.query_row(params![r.id, period], |row| row.get(0))? {
            continue;
        }
        let new = movements::NewMovement {
            currency: r.currency,
            counterparty: r.counterparty.clone(),
            note: r.note.clone(),
            category_id: r.category_id.clone(),
            occurred_at: Some(lima_noon(period.day_clamped(r.day_of_month))),
            recurring: Some((r.id.clone(), period)),
            ..movements::NewMovement::new(r.kind, r.amount)
        };
        created += usize::from(movements::insert(db, new)?.is_some());
    }
    Ok(created)
}

/// Pone al día todas las plantillas. Se llama al abrir la app y cada hora.
pub fn materialize_all(db: &Db) -> Result<usize> {
    list(db)?.iter().try_fold(0, |n, r| Ok(n + materialize(db, r)?))
}

/// Devuelve la plantilla y cuántos movimientos creó de los meses pasados.
pub fn create(db: &Db, input: &Input) -> Result<(Recurring, usize)> {
    input.validate(db)?;
    db.tx(|| {
        let id = new_id();
        db.conn.execute(
            "insert into recurring (id, kind, amount, currency, counterparty, note, category_id, day_of_month,
                                    start_period, created_at, updated_at)
             values (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?10)",
            params![
                id,
                input.kind,
                input.amount,
                input.currency,
                clean(input.counterparty.as_deref()),
                clean(input.note.as_deref()),
                input.category_id,
                input.day_of_month,
                input.start_period,
                db.now_iso()
            ],
        )?;
        let generated = materialize(db, &get(db, &id)?)?;
        Ok((get(db, &id)?, generated))
    })
}

/// Cambia la plantilla de aquí en adelante. Con `rename_generated`, también el
/// texto de los ya creados que sigan con el nombre anterior. El tipo y el mes
/// de inicio no cambian. Devuelve la plantilla y cuántos renombró.
pub fn update(db: &Db, id: &str, input: &Input, rename_generated: bool) -> Result<(Recurring, usize)> {
    let current = get(db, id)?;
    if current.ended {
        return Err(Error::invalid("Este movimiento recurrente ya terminó"));
    }
    Input { kind: current.kind, ..input.clone() }.validate(db)?;
    let (counterparty, note) = (clean(input.counterparty.as_deref()), clean(input.note.as_deref()));
    db.tx(|| {
        let mut renamed = 0;
        if rename_generated {
            renamed = db.conn.execute(
                "update movements set counterparty = case when counterparty is ?2 then ?3 else counterparty end,
                                      note = case when note is ?4 then ?5 else note end
                  where recurring_id = ?1
                    and ((counterparty is ?2 and ?2 is not ?3) or (note is ?4 and ?4 is not ?5))",
                params![id, current.counterparty, counterparty, current.note, note],
            )?;
        }
        db.conn.execute(
            "update recurring set amount = ?1, currency = ?2, day_of_month = ?3, counterparty = ?4, note = ?5,
                                  category_id = ?6, updated_at = ?7 where id = ?8",
            params![input.amount, input.currency, input.day_of_month, counterparty, note, input.category_id, db.now_iso(), id],
        )?;
        Ok((get(db, id)?, renamed))
    })
}

/// Deja de generar después de este mes. Lo ya creado se conserva.
pub fn end(db: &Db, id: &str) -> Result<Recurring> {
    db.tx(|| {
        if !get(db, id)?.ended {
            db.conn.execute(
                "update recurring set ended_at = ?1, updated_at = ?1, end_period = ?2 where id = ?3",
                params![db.now_iso(), Period::of(db.now()), id],
            )?;
            materialize(db, &get(db, id)?)?;
        }
        get(db, id)
    })
}

/// Borra la plantilla; sus movimientos quedan como movimientos normales.
pub fn delete(db: &Db, id: &str) -> Result<()> {
    db.tx(|| {
        db.conn.execute("update movements set recurring_id = null, recurring_period = null where recurring_id = ?1", [id])?;
        if db.conn.execute("delete from recurring where id = ?1", [id])? == 0 {
            return Err(Error::not_found("El movimiento recurrente ya no existe"));
        }
        Ok(())
    })
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Preview {
    /// Meses pasados que se crearían ahora mismo.
    pub periods: Vec<Period>,
    /// Movimientos parecidos (mismo tipo y moneda, monto ±1 %) que ya hay en esos meses.
    pub similar: usize,
}

/// Lo que haría crear esta plantilla, sin escribir nada.
pub fn preview(db: &Db, input: &Input) -> Result<Preview> {
    let periods = due(db, input.start_period, None, input.day_of_month);
    let margin = Cents((input.amount.0 + 50) / 100);
    let (Some(first), Some(last)) = (periods.first(), periods.last()) else {
        return Ok(Preview { periods, similar: 0 });
    };
    let similar: i64 = db.conn.query_row(
        "select count(*) from movements
          where kind = ?1 and currency = ?2 and excluded_at is null and recurring_id is null
            and amount between ?3 and ?4 and occurred_at between ?5 and ?6",
        params![
            input.kind,
            input.currency,
            input.amount - margin,
            input.amount + margin,
            to_iso(first.range().0),
            to_iso(last.range().1)
        ],
        |r| r.get(0),
    )?;
    Ok(Preview { similar: usize::try_from(similar).unwrap_or(0), periods })
}

/// Próxima fecha en que se generará; `None` si ya terminó.
pub fn next_date(db: &Db, r: &Recurring) -> Option<chrono::NaiveDate> {
    if r.ended {
        return None;
    }
    // Se crea a mediodía: pasada esa hora, el de hoy ya está y toca el del mes siguiente.
    let mut p = Period::of(db.now()).max(r.start_period);
    while lima_noon(p.day_clamped(r.day_of_month)) <= db.now() {
        p = p.shift(1);
    }
    Some(p.day_clamped(r.day_of_month))
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Duration;
    use crate::dates::from_iso;
    use crate::services::movements::{Filter, Patch};
    use std::sync::atomic::{AtomicI64, Ordering};
    use std::sync::Arc;

    fn at(now: &'static str) -> Db {
        Db::in_memory().unwrap().with_clock(move || from_iso(now).unwrap())
    }
    fn rent(start: &str, day: u32) -> Input {
        Input {
            kind: MovementKind::Expense,
            amount: Cents(100_000),
            currency: Currency::Pen,
            counterparty: Some("Alquiler".into()),
            note: None,
            category_id: None,
            day_of_month: day,
            start_period: Period::parse(start).unwrap(),
        }
    }

    #[test]
    fn crea_los_meses_pasados_pero_no_el_que_aun_no_llega() {
        let db = at("2026-04-15T17:00:00Z");
        let (r, n) = create(&db, &rent("2026-01", 31)).unwrap();
        assert_eq!((n, r.generated_count), (3, 3));
        let dates: Vec<_> = movements::list(&db, &Filter::default())
            .unwrap()
            .iter()
            .map(|m| crate::dates::lima_date(m.occurred_at).to_string())
            .collect();
        assert_eq!(dates, ["2026-03-31", "2026-02-28", "2026-01-31"]);
        assert_eq!(materialize_all(&db).unwrap(), 0);
        assert_eq!(next_date(&db, &r).unwrap().to_string(), "2026-04-30");
    }

    #[test]
    fn el_proximo_salta_el_de_hoy_si_ya_se_creo() {
        // 9 a. m. y 3 p. m. en Lima, el mismo día de pago.
        for (now, next) in [("2026-04-15T14:00:00Z", "2026-04-15"), ("2026-04-15T20:00:00Z", "2026-05-15")] {
            let db = at(now);
            let (r, _) = create(&db, &rent("2026-04", 15)).unwrap();
            assert_eq!(next_date(&db, &r).unwrap().to_string(), next);
        }
    }

    #[test]
    fn se_pone_al_dia_despues_de_meses_cerrada() {
        let shift = Arc::new(AtomicI64::new(0));
        let s = shift.clone();
        let db = Db::in_memory().unwrap().with_clock(move || {
            from_iso("2026-01-15T17:00:00Z").unwrap() + Duration::days(s.load(Ordering::Relaxed))
        });
        create(&db, &rent("2026-01", 10)).unwrap();
        shift.store(92, Ordering::Relaxed);
        assert_eq!(materialize_all(&db).unwrap(), 3);
    }

    #[test]
    fn terminar_conserva_lo_creado_y_detiene_lo_demas() {
        let db = at("2026-03-15T17:00:00Z");
        let (r, _) = create(&db, &rent("2026-02", 1)).unwrap();
        let ended = end(&db, &r.id).unwrap();
        assert_eq!((ended.ended, ended.end_period, ended.generated_count), (true, Period::parse("2026-03"), 2));
        assert_eq!(next_date(&db, &ended), None);
        assert!(update(&db, &r.id, &rent("2026-02", 1), false).is_err());
        delete(&db, &r.id).unwrap();
        assert_eq!(movements::count(&db, &Filter::default()).unwrap(), 2);
    }

    #[test]
    fn renombrar_respeta_lo_que_el_usuario_edito() {
        let db = at("2026-03-15T17:00:00Z");
        let (r, _) = create(&db, &rent("2026-02", 1)).unwrap();
        let first = movements::list(&db, &Filter::default()).unwrap().remove(0);
        let patch = Patch { counterparty: Some(Some("Mío".into())), ..Default::default() };
        movements::update(&db, &first.id, patch).unwrap();
        let (r, renamed) =
            update(&db, &r.id, &Input { counterparty: Some("Depa".into()), ..rent("2026-02", 5) }, true).unwrap();
        assert_eq!((renamed, r.day_of_month), (1, 5));
        assert_eq!(movements::get(&db, &first.id).unwrap().counterparty.as_deref(), Some("Mío"));
    }

    #[test]
    fn avisa_de_movimientos_parecidos() {
        let db = at("2026-03-15T17:00:00Z");
        for cents in [100_900, 102_000] {
            movements::create(&db, movements::NewMovement::expense(Cents(cents))).unwrap();
        }
        let p = preview(&db, &rent("2026-02", 1)).unwrap();
        assert_eq!((p.periods.len(), p.similar), (2, 1));
        assert_eq!(preview(&db, &rent("2026-04", 1)).unwrap().periods.len(), 0);
    }

    #[test]
    fn valida() {
        let db = at("2026-03-15T17:00:00Z");
        assert!(create(&db, &rent("2026-02", 0)).is_err());
        assert!(create(&db, &Input { amount: Cents(0), ..rent("2026-02", 1) }).is_err());
    }

    #[test]
    fn el_mes_que_se_borro_no_vuelve_a_aparecer() {
        let db = at("2026-07-15T17:00:00Z");
        create(&db, &rent("2026-05", 5)).unwrap();
        let june = movements::list(&db, &movements::Filter::month(Period::parse("2026-06").unwrap())).unwrap().remove(0);
        movements::delete(&db, &june.id).unwrap();
        assert_eq!(materialize_all(&db).unwrap(), 0);
        assert_eq!(movements::count(&db, &movements::Filter::default()).unwrap(), 2);
    }
}
