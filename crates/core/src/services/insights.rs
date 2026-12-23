//! Lo que el resumen cuenta además de los totales: el ritmo del mes, qué cambió,
//! dónde se gasta, adónde fue el dinero y lo que viene. Aquí nada se guarda.

use crate::dates::{lima_date, lima_noon, Period, MONTHS};
use crate::error::Result;
use crate::models::{Movement, MovementKind};
use crate::money::{format_money, Cents, Currency};
use crate::services::receivables;
use crate::services::recurring::{self, Recurring};
use crate::services::reports::{CategoryTrend, CurrencySummary, Slice, TrendPoint};
use crate::services::taxes;
use crate::text::fold;
use crate::Db;
use chrono::{Datelike, Duration, NaiveDate};
use serde::Serialize;
use std::collections::BTreeMap;

/// Hasta cuántos días adelante mira "Lo que viene".
pub const UPCOMING_DAYS: i64 = 14;

/// Un cambio menor que esto (S/ 20 o 10 %) no es noticia.
const MIN_CHANGE: Cents = Cents(2_000);
const MIN_CHANGE_PERCENT: i64 = 10;

fn rounded(n: i64, d: i64) -> i64 {
    (n.abs() + d / 2) / d * n.signum()
}

/// Qué porcentaje de `total` es `part`, sin decimales.
pub fn percent_of(part: Cents, total: Cents) -> i64 {
    if total.is_positive() { rounded(part.0 * 100, total.0) } else { 0 }
}

/// Gastos que cuentan en esa moneda.
fn spending(items: &[Movement], currency: Currency) -> impl Iterator<Item = &Movement> {
    items.iter().filter(move |m| m.kind == MovementKind::Expense && m.currency == currency && !m.excluded)
}

// Ritmo del mes ---------------------------------------------------------------------

/// Gasto acumulado al final de cada día del mes, del 1 a `last_day`.
pub fn cumulative_by_day(items: &[Movement], currency: Currency, month: Period, last_day: u32) -> Vec<Cents> {
    let mut days = vec![Cents::ZERO; last_day as usize];
    for m in spending(items, currency) {
        let date = lima_date(m.occurred_at);
        if Period::of_date(date) == month && date.day() <= last_day {
            days[date.day0() as usize] += m.net();
        }
    }
    let mut total = Cents::ZERO;
    for day in &mut days {
        total += *day;
        *day = total;
    }
    days
}

/// Compara dos series de `cumulative_by_day`: al mismo día si el mes sigue en
/// curso (`at_day`), o completas si ya cerró.
pub fn pace_sentence(
    current: &[Cents],
    previous: &[Cents],
    at_day: Option<u32>,
    currency: Currency,
    previous_month: Period,
) -> String {
    // El mes anterior puede ser más corto: vale su último día.
    let at = |series: &[Cents]| {
        let day = at_day.and_then(|d| series.get((d as usize).saturating_sub(1)));
        day.or(series.last()).copied().unwrap_or_default()
    };
    let diff = at(current) - at(previous);
    let month = MONTHS[previous_month.month as usize - 1];
    let amount = format_money(currency, diff.abs());
    // Menos de un sol de diferencia es lo mismo.
    let same = diff.abs() < Cents(100);
    match (at_day.is_some(), same, diff.is_positive()) {
        (true, true, _) => format!("Vas igual que {month} a esta altura"),
        (true, _, true) => format!("Vas {amount} por encima de {month} a esta altura"),
        (true, _, false) => format!("Vas {amount} por debajo de {month} a esta altura"),
        (false, true, _) => format!("Gastaste lo mismo que en {month}"),
        (false, _, true) => format!("Gastaste {amount} más que en {month}"),
        (false, _, false) => format!("Gastaste {amount} menos que en {month}"),
    }
}

// Qué cambió ------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CategoryChange {
    pub category_id: Option<String>,
    pub name: String,
    pub current: Cents,
    /// Promedio de los tres meses anteriores.
    pub average: Cents,
    /// Negativo = se gastó menos que el promedio.
    pub diff: Cents,
}

impl CategoryChange {
    /// Sin gasto en los tres meses anteriores.
    pub fn is_new(&self) -> bool {
        self.average == Cents::ZERO
    }
}

/// Las categorías que más se movieron contra su promedio: primero las `ups` que
/// más subieron, luego las `downs` que más bajaron. `trends` trae cuatro meses.
pub fn category_changes(trends: &[CategoryTrend], ups: usize, downs: usize) -> Vec<CategoryChange> {
    let mut all: Vec<CategoryChange> = trends
        .iter()
        .filter_map(|t| {
            let (current, before) = t.totals.split_last()?;
            let average = Cents(rounded(before.iter().rev().take(3).map(|c| c.0).sum(), 3));
            let diff = *current - average;
            let relevant = diff.abs() >= MIN_CHANGE && diff.abs().0 * 100 >= average.0 * MIN_CHANGE_PERCENT;
            relevant.then(|| CategoryChange {
                category_id: t.category_id.clone(),
                name: t.name.clone(),
                current: *current,
                average,
                diff,
            })
        })
        .collect();
    all.sort_by_key(|c| -c.diff.abs().0);
    let (up, down): (Vec<_>, Vec<_>) = all.into_iter().partition(|c| c.diff.is_positive());
    up.into_iter().take(ups).chain(down.into_iter().take(downs)).collect()
}

// Dónde se gasta --------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Merchant {
    /// Como aparece escrito más veces.
    pub name: String,
    pub total: Cents,
    pub count: usize,
}

/// Un comercio con las formas en que aparece escrito y cuántas veces cada una.
#[derive(Default)]
struct Group<'a> {
    total: Cents,
    spellings: Vec<(&'a str, usize)>,
}

/// Comercios y personas donde más se gastó, sin distinguir mayúsculas ni tildes.
pub fn top_merchants(items: &[Movement], currency: Currency, limit: usize) -> Vec<Merchant> {
    let mut groups: BTreeMap<String, Group> = BTreeMap::new();
    for m in spending(items, currency) {
        let Some(name) = m.counterparty.as_deref().map(str::trim).filter(|n| !n.is_empty()) else { continue };
        let group = groups.entry(fold(name)).or_default();
        group.total += m.net();
        match group.spellings.iter_mut().find(|(s, _)| *s == name) {
            Some((_, n)) => *n += 1,
            None => group.spellings.push((name, 1)),
        }
    }
    let mut all: Vec<Merchant> = groups
        .into_values()
        .filter_map(|Group { total, spellings }| {
            let count = spellings.iter().map(|(_, n)| n).sum();
            // Con empate, la más reciente (`max_by_key` se queda con la última).
            let (name, _) = spellings.into_iter().rev().max_by_key(|(_, n)| *n)?;
            Some(Merchant { name: name.to_owned(), total, count })
        })
        .collect();
    all.sort_by_key(|m| -m.total.0);
    all.truncate(limit);
    all
}

// Adónde fue el dinero --------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FlowKind {
    /// `None` = sin categoría.
    Category(Option<String>),
    /// Las categorías chicas, juntas.
    Rest,
    /// Lo que se ahorró, o lo que salió de los ahorros.
    Savings,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FlowNode {
    pub kind: FlowKind,
    pub label: String,
    pub amount: Cents,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MoneyFlow {
    pub income: Cents,
    pub expense: Cents,
    /// De dónde vino y adónde fue. Ambos lados suman `total()`.
    pub sources: Vec<FlowNode>,
    pub uses: Vec<FlowNode>,
}

impl MoneyFlow {
    pub fn total(&self) -> Cents {
        self.income.max(self.expense)
    }
}

fn biggest(slices: &[Slice], limit: usize, rest_label: &str) -> Vec<FlowNode> {
    let mut nodes: Vec<FlowNode> = slices
        .iter()
        .filter(|s| s.total.is_positive())
        .map(|s| FlowNode { kind: FlowKind::Category(s.key.clone()), label: s.name.clone(), amount: s.total })
        .collect();
    // Juntar una sola en "Otros" no ahorra nada.
    if nodes.len() > limit + 1 {
        let amount = nodes.drain(limit..).map(|n| n.amount).sum();
        nodes.push(FlowNode { kind: FlowKind::Rest, label: rest_label.into(), amount });
    }
    nodes
}

/// `None` si faltan ingresos o gastos: no hay flujo que dibujar.
pub fn money_flow(summary: &CurrencySummary) -> Option<MoneyFlow> {
    let (income, expense) = (summary.income.total, summary.expense.total);
    if !income.is_positive() || !expense.is_positive() {
        return None;
    }
    let mut sources = biggest(&summary.income.by_category, 4, "Otros ingresos");
    let mut uses = biggest(&summary.expense.by_category, 6, "Otros gastos");
    let savings = |label: &str, amount| FlowNode { kind: FlowKind::Savings, label: label.into(), amount };
    if expense > income {
        sources.push(savings("De tus ahorros", expense - income));
    } else if income > expense {
        uses.push(savings("Ahorro", income - expense));
    }
    Some(MoneyFlow { income, expense, sources, uses })
}

// Tendencia -------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TrendStats {
    pub income: Cents,
    pub expense: Cents,
    pub savings: Cents,
    /// Por mes con movimientos: contar los vacíos castigaría a quien recién empieza.
    pub average_savings: Cents,
    /// Porcentaje de los ingresos que se ahorró; `None` si no hubo ingresos.
    pub savings_rate: Option<i64>,
}

pub fn trend_stats(points: &[TrendPoint]) -> TrendStats {
    let income: Cents = points.iter().map(|p| p.income).sum();
    let expense: Cents = points.iter().map(|p| p.expense).sum();
    let savings = income - expense;
    let active = points.iter().filter(|p| p.income.is_positive() || p.expense.is_positive()).count();
    TrendStats {
        income,
        expense,
        savings,
        average_savings: Cents(rounded(savings.0, active.max(1) as i64)),
        savings_rate: income.is_positive().then(|| percent_of(savings, income)),
    }
}

// Lo que viene ----------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UpcomingRecurring {
    pub date: NaiveDate,
    pub recurring: Recurring,
}

/// Recurrentes que caen de aquí a `days` días. Los que ya pasaron son
/// movimientos, no algo por venir.
pub fn upcoming_recurring(db: &Db, days: i64) -> Result<Vec<UpcomingRecurring>> {
    let now = db.now();
    let limit = now + Duration::days(days);
    let last = Period::of(limit);
    let month = Period::of(now);
    let mut found = vec![];
    for recurring in recurring::list(db)?.into_iter().filter(|r| !r.ended) {
        for period in month.through(last) {
            let date = period.day_clamped(recurring.day_of_month);
            let valid = period >= recurring.start_period && recurring.end_period.is_none_or(|end| period <= end);
            if valid && lima_noon(date) > now && lima_noon(date) <= limit {
                found.push(UpcomingRecurring { date, recurring: recurring.clone() });
            }
        }
    }
    found.sort_by_key(|u| u.date);
    Ok(found)
}

/// El pago a cuenta de SUNAT que toca pagar.
#[derive(Debug, Clone, PartialEq)]
pub struct TaxDue {
    /// El mes de los ingresos, no el del vencimiento.
    pub period: Period,
    pub date: NaiveDate,
    /// Siempre en soles.
    pub amount: Cents,
}

/// El pago a cuenta ya vencido, o que vence de aquí a `days` días.
pub fn tax_due(db: &Db, days: i64) -> Result<Option<TaxDue>> {
    let months = taxes::current_months(db)?;
    let limit = db.today() + Duration::days(days);
    Ok(taxes::pending_payment(&months, db.today()).and_then(|m| {
        let date = m.due_date.filter(|d| *d <= limit)?;
        Some(TaxDue { period: m.period, date, amount: m.due_pen })
    }))
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UpcomingCollection {
    pub installment_id: String,
    pub counterparty: String,
    pub currency: Currency,
    pub date: NaiveDate,
    /// Lo que falta de esa cuota.
    pub remaining: Cents,
    pub overdue: bool,
}

/// Cuotas por cobrar que vencen de aquí a `days` días o ya vencieron.
pub fn upcoming_collections(db: &Db, days: i64) -> Result<Vec<UpcomingCollection>> {
    let today = db.today();
    let limit = today + Duration::days(days);
    let mut found = vec![];
    for r in receivables::list_open(db)? {
        for i in r.installments.iter().filter(|i| i.remaining.is_positive() && i.effective_on <= limit) {
            found.push(UpcomingCollection {
                installment_id: i.id.clone(),
                counterparty: r.counterparty.clone(),
                currency: r.currency,
                date: i.effective_on,
                remaining: i.remaining,
                overdue: i.effective_on < today,
            });
        }
    }
    found.sort_by_key(|c| c.date);
    Ok(found)
}

/// Lo que todavía le deben al usuario, por moneda.
pub fn owed(db: &Db) -> Result<BTreeMap<Currency, Cents>> {
    let mut totals = BTreeMap::new();
    for r in receivables::list_open(db)? {
        *totals.entry(r.currency).or_insert(Cents::ZERO) += r.remaining;
    }
    Ok(totals)
}

/// SUNAT escribe "ACME SOCIEDAD ANONIMA CERRADA - ACME S.A.C.": se reconoce mejor
/// por la parte más corta.
pub fn short_name(name: &str) -> &str {
    name.split(" - ").map(str::trim).filter(|p| !p.is_empty()).min_by_key(|p| p.chars().count()).unwrap_or(name)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dates::{from_iso, parse_date};
    use crate::services::movements::{self, create, NewMovement};
    use crate::services::reports::KindTotals;

    const PEN: Currency = Currency::Pen;

    fn p(s: &str) -> Period {
        Period::parse(s).unwrap()
    }
    fn d(s: &str) -> NaiveDate {
        parse_date(s).unwrap()
    }
    fn at(now: &'static str) -> Db {
        Db::in_memory().unwrap().with_clock(move || from_iso(now).unwrap())
    }
    fn on(date: &str, new: NewMovement) -> NewMovement {
        NewMovement { occurred_at: Some(lima_noon(d(date))), ..new }
    }
    fn at_store(who: &str, cents: i64) -> NewMovement {
        NewMovement { counterparty: Some(who.into()), ..on("2026-10-05", NewMovement::expense(Cents(cents))) }
    }
    /// Los movimientos tal como los lee la pantalla; `excluded` son índices.
    fn stored(new: Vec<NewMovement>, excluded: &[usize]) -> Vec<Movement> {
        let db = at("2026-12-01T17:00:00Z");
        for (i, m) in new.into_iter().enumerate() {
            let m = create(&db, m).unwrap();
            if excluded.contains(&i) {
                movements::update(&db, &m.id, movements::Patch { excluded: Some(true), ..Default::default() }).unwrap();
            }
        }
        movements::list(&db, &movements::Filter::default()).unwrap()
    }
    fn cents(values: &[i64]) -> Vec<Cents> {
        values.iter().map(|v| Cents(v * 100)).collect()
    }

    #[test]
    fn acumula_por_dia_sin_excluidos_ingresos_ni_otras_monedas() {
        let items = stored(
            vec![
                on("2026-10-02", NewMovement::expense(Cents(1_000))),
                on("2026-10-02", NewMovement::expense(Cents(500))),
                on("2026-10-03", NewMovement::expense(Cents(10_000))),
                on("2026-10-03", NewMovement::income(Cents(10_000))),
                on("2026-10-03", NewMovement { currency: Currency::Usd, ..NewMovement::expense(Cents(10_000)) }),
                on("2026-10-04", NewMovement::expense(Cents(2_000))),
                on("2026-09-30", NewMovement::expense(Cents(7_700))),
            ],
            &[2],
        );
        assert_eq!(cumulative_by_day(&items, PEN, p("2026-10"), 5), cents(&[0, 15, 15, 35, 35]));
        // Un mes en curso se corta hoy.
        assert_eq!(cumulative_by_day(&items, PEN, p("2026-10"), 3), cents(&[0, 15, 15]));
    }

    #[test]
    fn la_noche_del_ultimo_dia_sigue_siendo_ese_mes() {
        // 31 de octubre, 21:00 en Lima.
        let late = NewMovement { occurred_at: from_iso("2026-11-01T02:00:00Z"), ..NewMovement::expense(Cents(5_000)) };
        let items = stored(vec![late], &[]);
        let october = cumulative_by_day(&items, PEN, p("2026-10"), 31);
        assert_eq!((october[29], october[30]), (Cents(0), Cents(5_000)));
        assert!(cumulative_by_day(&items, PEN, p("2026-11"), 30).iter().all(|c| *c == Cents(0)));
    }

    #[test]
    fn compara_el_ritmo_al_mismo_dia() {
        let say = |now: &[i64], before: &[i64], day| {
            pace_sentence(&cents(now), &cents(before), Some(day), PEN, p("2026-10"))
        };
        assert_eq!(say(&[100, 200], &[200, 520], 2), "Vas S/ 320.00 por debajo de octubre a esta altura");
        assert_eq!(say(&[100, 700], &[200, 520], 2), "Vas S/ 180.00 por encima de octubre a esta altura");
        // El mes anterior tenía menos días.
        assert_eq!(say(&[0, 0, 0, 90], &[10, 20, 30], 4), "Vas S/ 60.00 por encima de octubre a esta altura");
        let same = pace_sentence(&[Cents(52_000)], &[Cents(52_040)], Some(1), PEN, p("2026-10"));
        assert_eq!(same, "Vas igual que octubre a esta altura");
    }

    #[test]
    fn compara_el_mes_completo_si_ya_cerro() {
        let say = |now: &[i64], before: &[i64], month| pace_sentence(&cents(now), &cents(before), None, PEN, p(month));
        assert_eq!(say(&[10, 900], &[5, 600], "2026-09"), "Gastaste S/ 300.00 más que en septiembre");
        assert_eq!(say(&[10, 100], &[5, 600], "2026-10"), "Gastaste S/ 500.00 menos que en octubre");
        assert_eq!(say(&[600], &[5, 600], "2026-10"), "Gastaste lo mismo que en octubre");
    }

    fn trend(name: &str, soles: [i64; 4]) -> CategoryTrend {
        CategoryTrend { category_id: Some(name.into()), name: name.into(), totals: cents(&soles) }
    }
    fn names(changes: &[CategoryChange]) -> Vec<&str> {
        changes.iter().map(|c| c.name.as_str()).collect()
    }

    #[test]
    fn elige_las_que_mas_subieron_y_bajaron() {
        let trends = [
            trend("A", [100, 100, 100, 400]),
            trend("B", [100, 100, 100, 250]),
            trend("C", [100, 100, 100, 200]),
            trend("D", [100, 100, 100, 160]),
            trend("E", [500, 500, 500, 100]),
            trend("F", [300, 300, 300, 200]),
            trend("G", [300, 300, 300, 250]),
        ];
        assert_eq!(names(&category_changes(&trends, 3, 2)), ["A", "B", "C", "E", "F"]);
        assert_eq!(names(&category_changes(&trends, 3, 0)), ["A", "B", "C"]);
    }

    #[test]
    fn ignora_cambios_chicos_y_marca_las_nuevas() {
        let trends = [
            trend("Poco", [10, 10, 10, 25]),
            trend("Igual", [100, 100, 100, 100]),
            trend("Proporción", [1000, 1000, 1000, 1080]),
            trend("Sí", [100, 100, 100, 130]),
            trend("Gimnasio", [0, 0, 0, 90]),
        ];
        let out = category_changes(&trends, 3, 2);
        assert_eq!(names(&out), ["Gimnasio", "Sí"]);
        assert!(out[0].is_new() && !out[1].is_new());
        assert_eq!((out[1].current, out[1].average, out[1].diff), (Cents(13_000), Cents(10_000), Cents(3_000)));
    }

    #[test]
    fn agrupa_comercios_y_usa_la_forma_mas_comun() {
        let items = stored(
            vec![
                at_store("Metro", 5_000),
                at_store("metro", 3_000),
                at_store("Metro", 2_000),
                at_store("METRO", 1_000),
                at_store("Rappi", 20_000),
                on("2026-10-05", NewMovement::expense(Cents(99_900))),
                at_store("Excluido", 99_900),
                NewMovement { kind: MovementKind::Income, ..at_store("Sueldo", 99_900) },
            ],
            &[6],
        );
        let merchant = |name: &str, total, count| Merchant { name: name.into(), total: Cents(total), count };
        assert_eq!(top_merchants(&items, PEN, 5), [merchant("Rappi", 20_000, 1), merchant("Metro", 11_000, 4)]);
        assert_eq!(top_merchants(&items, PEN, 1).len(), 1);
    }

    fn slices(prefix: &str, totals: &[i64]) -> KindTotals {
        let by_category = totals.iter().enumerate().map(|(i, t)| Slice {
            key: Some(format!("{prefix}{i}")),
            name: format!("{prefix}{i}"),
            total: Cents(*t),
            count: 1,
        });
        KindTotals { total: totals.iter().map(|t| Cents(*t)).sum(), by_category: by_category.collect(), ..Default::default() }
    }
    fn flow(income: &[i64], expense: &[i64]) -> Option<MoneyFlow> {
        money_flow(&CurrencySummary { income: slices("I", income), expense: slices("G", expense) })
    }
    fn side(nodes: &[FlowNode]) -> Vec<(&str, i64)> {
        nodes.iter().map(|n| (n.label.as_str(), n.amount.0)).collect()
    }

    #[test]
    fn el_flujo_cuadra_con_ahorro_o_de_tus_ahorros() {
        let f = flow(&[1_000], &[400, 200]).unwrap();
        assert_eq!(f.total(), Cents(1_000));
        assert_eq!(side(&f.sources), [("I0", 1_000)]);
        assert_eq!(side(&f.uses), [("G0", 400), ("G1", 200), ("Ahorro", 400)]);

        let f = flow(&[1_000], &[1_500]).unwrap();
        assert_eq!(f.total(), Cents(1_500));
        assert_eq!(side(&f.sources), [("I0", 1_000), ("De tus ahorros", 500)]);
        assert_eq!(side(&f.uses), [("G0", 1_500)]);
        assert_eq!(flow(&[500], &[500]).unwrap().uses.len(), 1);
    }

    #[test]
    fn el_flujo_junta_las_categorias_chicas() {
        let f = flow(&[100, 99, 98, 97, 96, 95, 94], &[50, 49, 48, 47, 46, 45, 44, 43, 42]).unwrap();
        assert_eq!(f.sources.len(), 5);
        assert_eq!(side(&f.sources[4..]), [("Otros ingresos", 96 + 95 + 94)]);
        assert_eq!(side(&f.uses[6..7]), [("Otros gastos", 44 + 43 + 42)]);
        // Una sola que sobra se muestra tal cual.
        assert_eq!(flow(&[990, 4, 3, 2, 1], &[1_000]).unwrap().sources.len(), 5);
    }

    #[test]
    fn sin_ingresos_o_sin_gastos_no_hay_flujo() {
        assert_eq!(flow(&[], &[100]), None);
        assert_eq!(flow(&[100], &[]), None);
    }

    #[test]
    fn el_ahorro_promedio_cuenta_solo_meses_con_movimientos() {
        let point = |m, income, expense| TrendPoint { period: p(m), income: Cents(income), expense: Cents(expense) };
        let s = trend_stats(&[
            point("2026-05", 0, 0),
            point("2026-06", 300_000, 120_000),
            point("2026-07", 100_000, 150_000),
        ]);
        assert_eq!((s.income, s.expense, s.savings), (Cents(400_000), Cents(270_000), Cents(130_000)));
        assert_eq!((s.average_savings, s.savings_rate), (Cents(65_000), Some(33)));
        let s = trend_stats(&[point("2026-07", 0, 500)]);
        assert_eq!((s.average_savings, s.savings_rate), (Cents(-500), None));
        assert_eq!(trend_stats(&[]).average_savings, Cents(0));
    }

    fn repeats(db: &Db, day: u32, start: &str) -> Recurring {
        let input = recurring::Input {
            kind: MovementKind::Expense,
            amount: Cents(1_000),
            currency: PEN,
            counterparty: None,
            note: None,
            category_id: None,
            day_of_month: day,
            start_period: p(start),
        };
        recurring::create(db, &input).unwrap().0
    }
    fn coming(db: &Db) -> Vec<String> {
        upcoming_recurring(db, UPCOMING_DAYS).unwrap().iter().map(|u| u.date.to_string()).collect()
    }

    #[test]
    fn vienen_los_recurrentes_de_los_proximos_14_dias() {
        // 30 de noviembre, 10:00 en Lima.
        let db = at("2026-11-30T15:00:00Z");
        repeats(&db, 5, "2026-01");
        repeats(&db, 20, "2026-01");
        repeats(&db, 5, "2027-01");
        let ended = repeats(&db, 6, "2026-01");
        recurring::end(&db, &ended.id).unwrap();
        assert_eq!(coming(&db), ["2026-12-05"]);
        // El 31 se recorta al 30, que es hoy y aún no llega al mediodía.
        repeats(&db, 31, "2026-01");
        assert_eq!(coming(&db), ["2026-11-30", "2026-12-05"]);
    }

    #[test]
    fn lo_que_ya_paso_hoy_no_esta_por_venir() {
        let db = at("2026-11-30T18:00:00Z");
        repeats(&db, 31, "2026-01");
        assert!(coming(&db).is_empty());
    }

    #[test]
    fn viene_el_pago_a_cuenta_cercano_o_vencido() {
        let seen = |now: &'static str, ruc: Option<&str>| {
            let db = at(now);
            let receipt = "10/11/2026\tRH\tE001-1\tNO ANULADO\tRUC\t20111111111\tACME S.A.C.\tA\tNO\tSOLES\t\
                           10,000.00\t0.00\t0.00\t0.00\t0.00\t0.00\t10,000.00\t0.00";
            crate::services::rhe::import(&db, receipt).unwrap();
            if let Some(ruc) = ruc {
                taxes::set_ruc(&db, ruc).unwrap();
            }
            tax_due(&db, UPCOMING_DAYS).unwrap()
        };
        let due = Some(TaxDue { period: p("2026-11"), date: d("2026-12-21"), amount: Cents(80_000) });
        let ruc = Some("10123456783");
        assert_eq!(seen("2026-12-06T15:00:00Z", ruc), None);
        assert_eq!(seen("2026-12-07T15:00:00Z", ruc), due);
        assert_eq!(seen("2027-01-10T15:00:00Z", ruc), due);
        // Sin RUC no hay fecha que mostrar.
        assert_eq!(seen("2026-12-07T15:00:00Z", None), None);
    }

    fn owes(db: &Db, currency: Currency, installments: &[(&str, i64)]) -> receivables::Receivable {
        let list = installments.iter().map(|(date, c)| (d(date), Cents(*c))).collect();
        receivables::create(db, &receivables::Input { currency, ..receivables::Input::new("Acme", list) }).unwrap()
    }

    #[test]
    fn vienen_las_cuotas_vencidas_o_cercanas_que_aun_se_deben() {
        let db = at("2026-12-20T17:00:00Z");
        let r = owes(&db, PEN, &[("2026-11-30", 200_000), ("2026-12-04", 100_000), ("2026-12-30", 200_000), ("2027-02-01", 100)]);
        receivables::add_payment(&db, &r.id, Cents(200_000), d("2026-12-01"), None).unwrap();
        let closed = owes(&db, PEN, &[("2026-12-22", 5_000)]);
        receivables::set_closed(&db, &closed.id, true).unwrap();

        let rows = upcoming_collections(&db, UPCOMING_DAYS).unwrap();
        let rows: Vec<_> = rows.iter().map(|c| (c.date.to_string(), c.remaining.0, c.overdue)).collect();
        assert_eq!(rows, [("2026-12-04".into(), 100_000, true), ("2026-12-30".into(), 200_000, false)]);
    }

    #[test]
    fn lo_que_deben_va_por_moneda() {
        let db = at("2026-12-20T17:00:00Z");
        assert!(owed(&db).unwrap().is_empty());
        owes(&db, Currency::Usd, &[("2026-12-30", 5_000)]);
        owes(&db, PEN, &[("2026-12-30", 100), ("2027-01-30", 200)]);
        owes(&db, PEN, &[("2027-06-30", 50)]);
        assert_eq!(owed(&db).unwrap().into_iter().collect::<Vec<_>>(), [(PEN, Cents(350)), (Currency::Usd, Cents(5_000))]);
    }

    #[test]
    fn acorta_los_nombres_legales() {
        assert_eq!(short_name("ACME SOCIEDAD ANONIMA CERRADA - ACME S.A.C."), "ACME S.A.C.");
        assert_eq!(short_name("Ana Torres"), "Ana Torres");
        assert_eq!(short_name(" - "), " - ");
    }
}
