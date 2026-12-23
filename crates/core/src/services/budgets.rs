//! Presupuesto: cuánto se quiere gastar al mes en una categoría, o en total.
//!
//! Vale desde un mes en adelante, así que cambiarlo hoy no reescribe lo que pasó. Con
//! arrastre, lo que sobra o lo que se gastó de más pasa al mes siguiente. Cada moneda
//! va por su lado.

use crate::dates::Period;
use crate::db::new_id;
use crate::error::{Error, Result};
use crate::models::MovementKind;
use crate::money::{Cents, Currency};
use crate::services::{categories, movements, reports};
use crate::Db;
use rusqlite::params;
use serde::Serialize;
use std::collections::{BTreeMap, HashMap};

/// Hasta cuántos meses atrás se sigue el arrastre.
const CARRY_MONTHS: i32 = 24;
/// Con cuántos meses cerrados se sugiere un monto.
const SUGGEST_MONTHS: u32 = 3;
/// Una categoría en la que casi no se gasta no necesita presupuesto.
const SUGGEST_FROM: Cents = Cents(2_000);

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Budget {
    /// `None` = todo el gasto del mes.
    pub category_id: Option<String>,
    pub name: String,
    pub currency: Currency,
    pub amount: Cents,
    pub carry: bool,
    /// Desde cuándo vale este monto.
    pub since: Period,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Progress {
    pub budget: Budget,
    /// Lo que sobró de los meses anteriores; negativo si se gastó de más.
    pub carried: Cents,
    pub spent: Cents,
    /// Negativo = se pasó.
    pub left: Cents,
}

impl Progress {
    /// Lo que se puede gastar este mes, con lo que viene de antes.
    pub fn limit(&self) -> Cents {
        self.budget.amount + self.carried
    }
}

type Key = (Option<String>, Currency);

struct Row {
    start: Period,
    amount: Cents,
    carry: bool,
}

/// Todos los montos, por categoría y moneda, del más antiguo al más nuevo.
fn rows(db: &Db) -> Result<BTreeMap<Key, Vec<Row>>> {
    let mut st =
        db.conn.prepare_cached("select category_id, currency, start_period, amount, carry from budgets order by start_period")?;
    let mut out: BTreeMap<Key, Vec<Row>> = BTreeMap::new();
    for row in st.query_map([], |r| {
        let row = Row { start: r.get(2)?, amount: r.get(3)?, carry: r.get(4)? };
        Ok(((r.get(0)?, r.get(1)?), row))
    })? {
        let (key, row) = row?;
        out.entry(key).or_default().push(row);
    }
    Ok(out)
}

/// El que vale en un mes. Cero = no hay.
fn in_force(rows: &[Row], period: Period) -> Option<&Row> {
    rows.iter().rev().find(|r| r.start <= period).filter(|r| r.amount.is_positive())
}

/// Cómo va cada presupuesto en un mes: primero el total, después los más gastados.
pub fn progress(db: &Db, period: Period) -> Result<Vec<Progress>> {
    let all = rows(db)?;
    let floor = period.shift(-CARRY_MONTHS);
    let live: Vec<(&Key, &Vec<Row>, &Row)> = all.iter().filter_map(|(k, r)| in_force(r, period).map(|now| (k, r, now))).collect();
    // El arrastre empieza cuando empezó el presupuesto.
    let first = |rows: &[Row], now: &Row| if now.carry { rows[0].start.max(floor) } else { period };
    let Some(from) = live.iter().map(|(_, rows, now)| first(rows, now)).min() else { return Ok(vec![]) };

    let mut spent: HashMap<(Option<String>, Currency, Period), Cents> = HashMap::new();
    let mut total: HashMap<(Currency, Period), Cents> = HashMap::new();
    let filter = movements::Filter {
        from: Some(from.range().0),
        to: Some(period.range().1),
        kind: Some(MovementKind::Expense),
        ..Default::default()
    };
    for m in movements::list(db, &filter.counted())? {
        let month = Period::of(m.occurred_at);
        *total.entry((m.currency, month)).or_default() += m.net();
        for (category, amount) in m.shares() {
            *spent.entry((category.map(str::to_owned), m.currency, month)).or_default() += amount;
        }
    }
    let spent_in = |key: &Key, month: Period| {
        let found = match &key.0 {
            Some(_) => spent.get(&(key.0.clone(), key.1, month)),
            None => total.get(&(key.1, month)),
        };
        found.copied().unwrap_or_default()
    };

    let names = reports::category_names(db)?;
    let mut out = vec![];
    for (key, rows, now) in live {
        let mut carried = Cents::ZERO;
        for month in first(rows, now).through(period).into_iter().filter(|m| *m < period) {
            carried = match in_force(rows, month).filter(|r| r.carry) {
                Some(r) => r.amount + carried - spent_in(key, month),
                None => Cents::ZERO,
            };
        }
        let spent = spent_in(key, period);
        out.push(Progress {
            budget: Budget {
                category_id: key.0.clone(),
                name: key.0.as_ref().map_or("Todo el mes".into(), |id| names.get(id).cloned().unwrap_or_default()),
                currency: key.1,
                amount: now.amount,
                carry: now.carry,
                since: now.start,
            },
            carried,
            spent,
            left: now.amount + carried - spent,
        });
    }
    out.sort_by_key(|p| {
        // En milésimas, para ordenar por cuánto se usó.
        let used = p.spent.0 * 1000 / p.limit().0.max(1);
        (p.budget.currency, p.budget.category_id.is_some(), -used, p.budget.name.clone())
    });
    Ok(out)
}

/// Pone o cambia un presupuesto desde ese mes en adelante.
pub fn set(db: &Db, category_id: Option<&str>, currency: Currency, amount: Cents, carry: bool, from: Period) -> Result<()> {
    if !amount.is_positive() {
        return Err(Error::invalid("El presupuesto debe ser mayor que cero"));
    }
    if let Some(id) = category_id {
        if categories::get(db, id)?.kind != MovementKind::Expense {
            return Err(Error::invalid("El presupuesto es para categorías de gasto"));
        }
    }
    db.tx(|| {
        // Lo que se decide hoy vale de aquí en adelante, también sobre lo que se dejó
        // programado para después.
        forget_from(db, category_id, currency, from)?;
        insert(db, category_id, currency, amount, carry, from)
    })
}

/// Deja de haber presupuesto desde ese mes. Los meses anteriores conservan el suyo.
pub fn remove(db: &Db, category_id: Option<&str>, currency: Currency, from: Period) -> Result<()> {
    db.tx(|| {
        let key = (category_id.map(str::to_owned), currency);
        let had = rows(db)?.get(&key).is_some_and(|r| in_force(r, from).is_some());
        if !had {
            return Err(Error::not_found("Ese presupuesto ya no existe"));
        }
        forget_from(db, category_id, currency, from)?;
        if rows(db)?.get(&key).is_some_and(|r| in_force(r, from).is_some()) {
            insert(db, category_id, currency, Cents::ZERO, false, from)?;
        }
        Ok(())
    })
}

fn forget_from(db: &Db, category_id: Option<&str>, currency: Currency, from: Period) -> Result<()> {
    db.conn.execute(
        "delete from budgets where category_id is ?1 and currency = ?2 and start_period >= ?3",
        params![category_id, currency, from],
    )?;
    Ok(())
}

fn insert(db: &Db, category_id: Option<&str>, currency: Currency, amount: Cents, carry: bool, from: Period) -> Result<()> {
    db.conn.execute(
        "insert into budgets (id, category_id, currency, start_period, amount, carry, created_at) values (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        params![new_id(), category_id, currency, from, amount, carry, db.now_iso()],
    )?;
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Suggestion {
    pub category_id: String,
    pub name: String,
    /// Lo que se gastó al mes, en promedio, redondeado a 10 hacia arriba.
    pub amount: Cents,
}

/// Categorías con gasto y sin presupuesto, con lo que se suele gastar en ellas.
pub fn suggestions(db: &Db, currency: Currency, period: Period) -> Result<Vec<Suggestion>> {
    let taken: Vec<Option<String>> = rows(db)?
        .into_iter()
        .filter(|((_, c), r)| *c == currency && in_force(r, period).is_some())
        .map(|((id, _), _)| id)
        .collect();
    let trends = reports::category_trends(db, MovementKind::Expense, period.shift(-1), SUGGEST_MONTHS)?;
    let mut out: Vec<Suggestion> = trends
        .get(&currency)
        .into_iter()
        .flatten()
        .filter(|t| t.category_id.is_some() && !taken.contains(&t.category_id))
        .filter_map(|t| {
            // Por mes con gasto: quien recién empieza no tiene tres.
            let months = t.totals.iter().filter(|c| c.is_positive()).count().max(1) as i64;
            let average = t.totals.iter().copied().sum::<Cents>().0 / months;
            let amount = Cents((average + 999) / 1_000 * 1_000);
            (amount >= SUGGEST_FROM).then(|| Suggestion { category_id: t.category_id.clone().unwrap_or_default(), name: t.name.clone(), amount })
        })
        .collect();
    out.sort_by_key(|s| -s.amount.0);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dates::{from_iso, lima_noon, parse_date};
    use crate::services::movements::NewMovement;
    use crate::services::names;

    fn db() -> Db {
        Db::in_memory().unwrap().with_clock(|| from_iso("2026-07-15T17:00:00Z").unwrap())
    }
    fn p(s: &str) -> Period {
        Period::parse(s).unwrap()
    }
    fn spend(db: &Db, category: &str, cents: i64, day: &str) {
        let new = NewMovement {
            category_id: Some(category.into()),
            occurred_at: Some(lima_noon(parse_date(day).unwrap())),
            ..NewMovement::expense(Cents(cents))
        };
        movements::create(db, new).unwrap();
    }
    fn at(db: &Db, period: &str) -> Vec<(String, i64, i64, i64)> {
        progress(db, p(period)).unwrap().into_iter().map(|p| (p.budget.name, p.carried.0, p.spent.0, p.left.0)).collect()
    }

    #[test]
    fn cambiarlo_no_reescribe_los_meses_anteriores() {
        let db = db();
        let food = names::category_id(&db, "Comida", Some(MovementKind::Expense)).unwrap();
        set(&db, Some(&food), Currency::Pen, Cents(50_000), false, p("2026-05")).unwrap();
        spend(&db, &food, 60_000, "2026-05-10");
        spend(&db, &food, 20_000, "2026-07-01");
        set(&db, Some(&food), Currency::Pen, Cents(80_000), false, p("2026-07")).unwrap();
        assert_eq!(at(&db, "2026-04"), []);
        assert_eq!(at(&db, "2026-05"), [("Comida".into(), 0, 60_000, -10_000)]);
        assert_eq!(at(&db, "2026-07"), [("Comida".into(), 0, 20_000, 60_000)], "sin arrastre empieza de cero");
        remove(&db, Some(&food), Currency::Pen, p("2026-07")).unwrap();
        assert_eq!((at(&db, "2026-07").len(), at(&db, "2026-06").len()), (0, 1));
        assert!(remove(&db, Some(&food), Currency::Pen, p("2026-08")).is_err());
        let income = names::category_id(&db, "Sueldo", Some(MovementKind::Income));
        if let Ok(id) = income {
            assert!(set(&db, Some(&id), Currency::Pen, Cents(1), false, p("2026-07")).is_err());
        }
    }

    #[test]
    fn lo_que_sobra_o_falta_pasa_al_mes_siguiente() {
        let db = db();
        let food = names::category_id(&db, "Comida", Some(MovementKind::Expense)).unwrap();
        let other = names::category_id(&db, "Otros", Some(MovementKind::Expense)).unwrap();
        set(&db, Some(&food), Currency::Pen, Cents(50_000), true, p("2026-05")).unwrap();
        set(&db, None, Currency::Pen, Cents(100_000), false, p("2026-05")).unwrap();
        spend(&db, &food, 30_000, "2026-05-10");
        spend(&db, &food, 90_000, "2026-06-10");
        spend(&db, &other, 25_000, "2026-07-02");
        assert_eq!(at(&db, "2026-06"), [("Todo el mes".into(), 0, 90_000, 10_000), ("Comida".into(), 20_000, 90_000, -20_000)]);
        assert_eq!(at(&db, "2026-07"), [("Todo el mes".into(), 0, 25_000, 75_000), ("Comida".into(), -20_000, 0, 30_000)]);
    }

    #[test]
    fn sugiere_lo_que_se_suele_gastar() {
        let db = db();
        let food = names::category_id(&db, "Comida", Some(MovementKind::Expense)).unwrap();
        let other = names::category_id(&db, "Otros", Some(MovementKind::Expense)).unwrap();
        spend(&db, &food, 40_100, "2026-05-10");
        spend(&db, &food, 50_000, "2026-06-10");
        spend(&db, &other, 1_000, "2026-06-10");
        let found = suggestions(&db, Currency::Pen, p("2026-07")).unwrap();
        assert_eq!(found.iter().map(|s| (s.name.as_str(), s.amount.0)).collect::<Vec<_>>(), [("Comida", 46_000)]);
        set(&db, Some(&food), Currency::Pen, Cents(46_000), false, p("2026-07")).unwrap();
        assert_eq!(suggestions(&db, Currency::Pen, p("2026-07")).unwrap(), []);
    }
}
