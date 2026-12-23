//! Totales y tendencias. Solo cuenta lo contabilizable; soles y dólares van por
//! separado, y el total global convierte con la tasa guardada en cada movimiento.

use crate::dates::Period;
use crate::error::Result;
use crate::models::{Movement, MovementKind};
use crate::money::{Cents, Currency};
use crate::services::movements::Pick;
use crate::services::{categories, movements};
use crate::Db;
use serde::Serialize;
use std::collections::{BTreeMap, HashMap};

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Slice {
    /// Id de categoría o nombre del banco; `None` = sin categoría, o manual.
    pub key: Option<String>,
    pub name: String,
    pub total: Cents,
    pub count: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct KindTotals {
    pub total: Cents,
    pub count: usize,
    pub by_category: Vec<Slice>,
    pub by_provider: Vec<Slice>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CurrencySummary {
    pub income: KindTotals,
    pub expense: KindTotals,
}

impl CurrencySummary {
    pub fn net(&self) -> Cents {
        self.income.total - self.expense.total
    }
    pub fn of(&self, kind: MovementKind) -> &KindTotals {
        match kind {
            MovementKind::Income => &self.income,
            MovementKind::Expense => &self.expense,
        }
    }
}

/// Todo convertido a soles.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GlobalPen {
    pub income: Cents,
    pub expense: Cents,
    /// Movimientos en dólares fuera del total por no tener tipo de cambio.
    pub unconverted_usd: usize,
    pub has_usd: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Summary {
    pub currencies: BTreeMap<Currency, CurrencySummary>,
    pub global: GlobalPen,
}

fn add(list: &mut Vec<Slice>, key: Option<&str>, name: impl FnOnce() -> String, amount: Cents) {
    match list.iter_mut().find(|s| s.key.as_deref() == key) {
        Some(s) => {
            s.total += amount;
            s.count += 1;
        }
        None => list.push(Slice { key: key.map(str::to_owned), name: name(), total: amount, count: 1 }),
    }
}

pub fn summarize(items: &[Movement], category_names: &HashMap<String, String>) -> Summary {
    summarize_in(items, category_names, None)
}

/// Con una categoría, de lo repartido solo suma la parte que es de ella.
pub fn summarize_in(items: &[Movement], category_names: &HashMap<String, String>, only: Option<&Pick>) -> Summary {
    let mut out = Summary::default();
    for m in items.iter().filter(|m| !m.excluded) {
        let currency = out.currencies.entry(m.currency).or_default();
        let totals = match m.kind {
            MovementKind::Income => &mut currency.income,
            MovementKind::Expense => &mut currency.expense,
        };
        let counted = movements::counted(m, only);
        totals.total += counted;
        totals.count += 1;
        for (category, amount) in m.shares() {
            let here = match only {
                None => true,
                Some(Pick::None) => category.is_none(),
                Some(Pick::Is(id)) => category == Some(id),
            };
            if here {
                let name = || category.and_then(|id| category_names.get(id).cloned()).unwrap_or_else(|| "Sin categoría".into());
                add(&mut totals.by_category, category, name, amount);
            }
        }
        let provider = m.provider.as_deref();
        add(&mut totals.by_provider, provider, || provider.unwrap_or("Manual").to_owned(), counted);

        out.global.has_usd |= m.currency == Currency::Usd;
        let in_pen = match m.currency {
            Currency::Pen => Some(counted),
            Currency::Usd => m.fx_rate.map(|r| counted.convert(r)),
        };
        match (in_pen, m.kind) {
            (Some(a), MovementKind::Income) => out.global.income += a,
            (Some(a), MovementKind::Expense) => out.global.expense += a,
            (None, _) => out.global.unconverted_usd += 1,
        }
    }
    for c in out.currencies.values_mut() {
        for t in [&mut c.income, &mut c.expense] {
            t.by_category.sort_by(|a, b| b.total.cmp(&a.total).then_with(|| a.name.cmp(&b.name)));
            t.by_provider.sort_by(|a, b| b.total.cmp(&a.total).then_with(|| a.name.cmp(&b.name)));
        }
    }
    out
}

pub fn category_names(db: &Db) -> Result<HashMap<String, String>> {
    Ok(categories::list(db)?.into_iter().map(|c| (c.id, c.name)).collect())
}

pub fn summary(db: &Db, filter: &movements::Filter) -> Result<Summary> {
    // Lo no contabilizado, por definición, no suma: sumar aquí «los que sí cuentan»
    // pondría al pie de una lista los totales de otra.
    if filter.excluded == Some(true) {
        return Ok(Summary::default());
    }
    let items = movements::list(db, &filter.clone().counted())?;
    Ok(summarize_in(&items, &category_names(db)?, filter.category.as_ref()))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct TrendPoint {
    pub period: Period,
    pub income: Cents,
    pub expense: Cents,
}

fn window(end: Period, months: u32) -> (Vec<Period>, movements::Filter) {
    let start = end.shift(1 - months.clamp(1, 36) as i32);
    let filter = movements::Filter { from: Some(start.range().0), to: Some(end.range().1), ..Default::default() };
    (start.through(end), filter.counted())
}

/// Ingresos y gastos por mes, con ceros en los meses sin movimientos.
pub fn monthly_trends(db: &Db, end: Period, months: u32) -> Result<BTreeMap<Currency, Vec<TrendPoint>>> {
    let (periods, filter) = window(end, months);
    let mut out: BTreeMap<Currency, Vec<TrendPoint>> = BTreeMap::new();
    for m in movements::list(db, &filter)? {
        let points = out.entry(m.currency).or_insert_with(|| {
            periods.iter().map(|p| TrendPoint { period: *p, income: Cents::ZERO, expense: Cents::ZERO }).collect()
        });
        let period = Period::of(m.occurred_at);
        if let Some(p) = points.iter_mut().find(|p| p.period == period) {
            match m.kind {
                MovementKind::Income => p.income += m.net(),
                MovementKind::Expense => p.expense += m.net(),
            }
        }
    }
    Ok(out)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CategoryTrend {
    pub category_id: Option<String>,
    pub name: String,
    /// Un total por mes, en el mismo orden que los meses pedidos.
    pub totals: Vec<Cents>,
}

/// Evolución de cada categoría, primero las más altas del último mes.
pub fn category_trends(
    db: &Db,
    kind: MovementKind,
    end: Period,
    months: u32,
) -> Result<BTreeMap<Currency, Vec<CategoryTrend>>> {
    let (periods, filter) = window(end, months);
    let names = category_names(db)?;
    let mut out: BTreeMap<Currency, Vec<CategoryTrend>> = BTreeMap::new();
    for m in movements::list(db, &movements::Filter { kind: Some(kind), ..filter })? {
        let period = Period::of(m.occurred_at);
        let Some(i) = periods.iter().position(|p| *p == period) else { continue };
        let trends = out.entry(m.currency).or_default();
        for (category, amount) in m.shares() {
            let at = trends.iter().position(|t| t.category_id.as_deref() == category).unwrap_or_else(|| {
                let name = category.and_then(|id| names.get(id).cloned());
                trends.push(CategoryTrend {
                    category_id: category.map(str::to_owned),
                    name: name.unwrap_or_else(|| "Sin categoría".into()),
                    totals: vec![Cents::ZERO; periods.len()],
                });
                trends.len() - 1
            });
            trends[at].totals[i] += amount;
        }
    }
    for t in out.values_mut() {
        t.sort_by(|a, b| b.totals.last().cmp(&a.totals.last()).then_with(|| a.name.cmp(&b.name)));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dates::{lima_noon, parse_date};
    use crate::money::FxRate;
    use crate::services::movements::{create, NewMovement};

    fn p(s: &str) -> Period {
        Period::parse(s).unwrap()
    }
    fn on(date: &str, new: NewMovement) -> NewMovement {
        NewMovement { occurred_at: Some(lima_noon(parse_date(date).unwrap())), ..new }
    }

    #[test]
    fn soles_y_dolares_no_se_mezclan_y_lo_excluido_no_cuenta() {
        let db = Db::in_memory().unwrap();
        create(&db, on("2026-07-01", NewMovement::income(Cents(500_000)))).unwrap();
        create(&db, on("2026-07-02", NewMovement { provider: Some("BCP".into()), ..NewMovement::expense(Cents(10_000)) })).unwrap();
        let usd = NewMovement { currency: Currency::Usd, ..NewMovement::expense(Cents(1_000)) };
        create(&db, on("2026-07-03", NewMovement { fx_rate: Some(FxRate(37_500)), ..usd.clone() })).unwrap();
        create(&db, on("2026-07-03", usd)).unwrap();
        let x = create(&db, on("2026-07-04", NewMovement::expense(Cents(99_999)))).unwrap();
        movements::update(&db, &x.id, movements::Patch { excluded: Some(true), ..Default::default() }).unwrap();

        let s = summary(&db, &movements::Filter::month(p("2026-07"))).unwrap();
        let pen = &s.currencies[&Currency::Pen];
        assert_eq!((pen.income.total, pen.expense.total, pen.net()), (Cents(500_000), Cents(10_000), Cents(490_000)));
        assert_eq!(pen.expense.by_provider[0].name, "BCP");
        assert_eq!(pen.expense.by_category[0].name, "Sin categoría");
        assert_eq!(s.currencies[&Currency::Usd].expense.total, Cents(2_000));
        assert_eq!(s.global, GlobalPen { income: Cents(500_000), expense: Cents(13_750), unconverted_usd: 1, has_usd: true });
    }

    #[test]
    fn las_tendencias_rellenan_con_cero() {
        let db = Db::in_memory().unwrap();
        create(&db, on("2026-05-10", NewMovement::expense(Cents(100)))).unwrap();
        create(&db, on("2026-07-10", NewMovement::income(Cents(300)))).unwrap();
        create(&db, on("2026-04-10", NewMovement::income(Cents(999)))).unwrap();
        let t = &monthly_trends(&db, p("2026-07"), 3).unwrap()[&Currency::Pen];
        assert_eq!(t.iter().map(|x| (x.income.0, x.expense.0)).collect::<Vec<_>>(), [(0, 100), (0, 0), (300, 0)]);
    }

    #[test]
    fn las_categorias_van_por_el_ultimo_mes() {
        let db = Db::in_memory().unwrap();
        let cats = categories::list(&db).unwrap();
        let id = |n: &str| Some(cats.iter().find(|c| c.name == n).unwrap().id.clone());
        for (date, cat, cents) in
            [("2026-06-10", "Comida", 900), ("2026-07-10", "Comida", 100), ("2026-07-10", "Salud", 200)]
        {
            create(&db, on(date, NewMovement { category_id: id(cat), ..NewMovement::expense(Cents(cents)) })).unwrap();
        }
        let t = &category_trends(&db, MovementKind::Expense, p("2026-07"), 2).unwrap()[&Currency::Pen];
        assert_eq!(t.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(), ["Salud", "Comida"]);
        assert_eq!(t[1].totals, [Cents(900), Cents(100)]);
    }
}
