//! Los próximos días de las cuentas: lo que hay hoy, más lo que ya se sabe que va a
//! entrar y a salir. No adivina gastos: solo cuenta lo que tiene fecha y monto.

use crate::dates::Period;
use crate::error::Result;
use crate::models::MovementKind;
use crate::money::{Cents, Currency};
use crate::services::{accounts, insights};
use crate::Db;
use chrono::{Duration, NaiveDate};
use serde::Serialize;
use std::collections::BTreeMap;

pub const DAYS: i64 = 30;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Event {
    /// Lo vencido se cuenta hoy.
    pub date: NaiveDate,
    pub label: String,
    /// Negativo = sale.
    pub amount: Cents,
    /// Lo que quedaría en las cuentas después.
    pub after: Cents,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Forecast {
    pub currency: Currency,
    /// Lo que hay hoy en bancos y efectivo.
    pub today: Cents,
    pub events: Vec<Event>,
    pub last: Cents,
    /// El primer día en que no alcanzaría, y cuánto faltaría en el peor momento.
    pub short_on: Option<NaiveDate>,
    pub short_by: Cents,
}

/// Una por moneda con saldo anotado. Vacío si no hay ninguna cuenta con saldo.
pub fn forecast(db: &Db, days: i64) -> Result<Vec<Forecast>> {
    let today = db.today();
    let limit = today + Duration::days(days);
    let mut have: BTreeMap<Currency, Cents> = BTreeMap::new();
    let mut found: Vec<(Currency, NaiveDate, String, Cents)> = vec![];
    for account in accounts::list(db)? {
        for s in accounts::standings(db, &account)? {
            if !account.is_card() {
                *have.entry(s.currency).or_default() += s.balance;
                continue;
            }
            let Some(b) = s.bill else { continue };
            if b.amount.is_positive() && b.due_on <= limit {
                found.push((s.currency, b.due_on, format!("Pagar {}", account.name), -b.amount));
            }
            // Lo que va del ciclo abierto se paga en la fecha siguiente.
            let next = Period::of_date(b.due_on).shift(1).day_clamped(account.due_day.unwrap_or(1));
            if b.running.is_positive() && next <= limit {
                found.push((s.currency, next, format!("Pagar {} (lo que va del ciclo)", account.name), -b.running));
            }
        }
    }
    if have.is_empty() {
        return Ok(vec![]);
    }
    for r in insights::upcoming_recurring(db, days)? {
        let label = r.recurring.counterparty.or(r.recurring.note).unwrap_or_else(|| "Recurrente".into());
        let amount = if r.recurring.kind == MovementKind::Income { r.recurring.amount } else { -r.recurring.amount };
        found.push((r.recurring.currency, r.date, label, amount));
    }
    if let Some(t) = insights::tax_due(db, days)? {
        found.push((Currency::Pen, t.date, format!("Pago a cuenta de {}", t.period.label()), -t.amount));
    }
    for c in insights::upcoming_collections(db, days)? {
        found.push((c.currency, c.date, format!("Te paga {}", c.counterparty), c.remaining));
    }
    // El mismo día, primero lo que sale: el peor caso.
    found.sort_by_key(|(_, date, _, amount)| ((*date).max(today), *amount));

    let mut out = vec![];
    for (currency, start) in have {
        let (mut now, mut short_on, mut lowest) = (start, None, Cents::ZERO);
        let mut events = vec![];
        for (_, date, label, amount) in found.iter().filter(|(c, ..)| *c == currency) {
            let date = (*date).max(today);
            now += *amount;
            if now.0 < 0 {
                short_on.get_or_insert(date);
                lowest = lowest.min(now);
            }
            events.push(Event { date, label: label.clone(), amount: *amount, after: now });
        }
        out.push(Forecast { currency, today: start, events, last: now, short_on, short_by: lowest.abs() });
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dates::from_iso;
    use crate::services::accounts::{AccountKind, Input};
    use crate::services::{receivables, recurring};

    #[test]
    fn suma_lo_que_ya_tiene_fecha_y_avisa_si_no_alcanza() {
        let db = Db::in_memory().unwrap().with_clock(|| from_iso("2026-07-15T17:00:00Z").unwrap());
        assert_eq!(forecast(&db, DAYS).unwrap(), []);
        accounts::create(&db, &Input::new("Sueldo", AccountKind::Bank), &[(Currency::Pen, Cents(100_000))]).unwrap();
        let card = Input { closing_day: Some(10), due_day: Some(25), ..Input::new("Visa", AccountKind::Card) };
        accounts::create(&db, &card, &[(Currency::Pen, Cents(-30_000))]).unwrap();
        recurring::create(&db, &recurring::Input {
            kind: MovementKind::Expense,
            amount: Cents(80_000),
            currency: Currency::Pen,
            counterparty: Some("Alquiler".into()),
            note: None,
            category_id: None,
            day_of_month: 5,
            start_period: Period::parse("2026-08").unwrap(),
        })
        .unwrap();
        let day = crate::dates::parse_date("2026-08-10").unwrap();
        receivables::create(&db, &receivables::Input::new("Rosa Díaz", vec![(day, Cents(50_000))])).unwrap();

        let f = forecast(&db, DAYS).unwrap().remove(0);
        let seen: Vec<_> = f.events.iter().map(|e| (e.date.to_string(), e.label.as_str(), e.after.0)).collect();
        assert_eq!(
            seen,
            [
                ("2026-07-25".into(), "Pagar Visa", 70_000),
                ("2026-08-05".into(), "Alquiler", -10_000),
                ("2026-08-10".into(), "Te paga Rosa Díaz", 40_000)
            ]
        );
        assert_eq!((f.last, f.short_on.unwrap().to_string(), f.short_by), (Cents(40_000), "2026-08-05".into(), Cents(10_000)));
    }
}
