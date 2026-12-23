//! Resumen: lo pendiente de hoy, el mes en una mirada y la tendencia del año.

pub mod allocations;
mod changes;
mod flow;
mod pace;
mod pending;
mod trends;

use crate::ui::kit::{provider_color, Bar, BarChart, Card, MonthNav, StatCard, Tone, NEUTRAL};
use crate::ui::pickers::{color_of, MonthSummary};
use crate::ui::state::{use_app, App, MovementsQuery, Range, Route};
use caudal_core::dates::{Period, MONTHS};
use caudal_core::models::{Category, MovementKind};
use caudal_core::money::{format_money, Cents, Currency};
use caudal_core::services::insights::{cumulative_by_day, money_flow, top_merchants};
use caudal_core::services::movements::{self, Filter, Pick};
use caudal_core::services::reports::{self, CurrencySummary, GlobalPen, KindTotals, Slice, TrendPoint};
use caudal_core::services::categories;
use chrono::Datelike;
use dioxus::prelude::*;
use std::collections::BTreeMap;

/// Meses que miran los gráficos de tendencia, hasta el que se está viendo.
const TREND_MONTHS: u32 = 12;

/// "+S/ 100.00" o "-S/ 100.00".
fn signed(currency: Currency, value: Cents) -> String {
    format!("{}{}", if value.0 < 0 { "-" } else { "+" }, format_money(currency, value.abs()))
}

fn currency_name(currency: Currency) -> &'static str {
    match currency {
        Currency::Pen => "Soles",
        Currency::Usd => "Dólares",
    }
}

/// "Noviembre"
fn month_name(period: Period) -> String {
    period.label().split(' ').next().unwrap_or_default().to_owned()
}

/// Abre Movimientos con lo que se tocó; `month` vacío es todo el historial.
fn open_movements(app: App, month: Option<Period>, query: MovementsQuery) {
    app.go(Route::Movements(MovementsQuery { range: Some(month.map_or(Range::All, Range::Month)), ..query }));
}

#[component]
pub fn Dashboard() -> Element {
    let app = use_app();
    let today = app.read(|db| Ok(db.today()))?;
    let current = Period::of_date(today);
    // `None` = todos los meses.
    let mut viewed = use_signal(|| Some(current));
    let month = viewed();
    let end = month.unwrap_or(current);

    let items = app.read(|db| movements::list(db, &month.map_or_else(Filter::default, Filter::month)))?;
    let all_categories = app.read(categories::list)?;
    let summary = app.read(|db| Ok(reports::summarize(&items, &reports::category_names(db)?)))?;
    let trends = app.read(|db| reports::monthly_trends(db, end, TREND_MONTHS))?;
    // Soles si hay; si no, la moneda que haya.
    let primary = summary.currencies.first_key_value();
    let many = summary.currencies.len() > 1;

    rsx! {
        div { class: "dashboard__page",
            div { class: "dashboard__page-head",
                h1 { "Resumen" }
                match month {
                    Some(period) => rsx! { MonthNav { period, current, onchange: move |p| viewed.set(Some(p)) } },
                    None => rsx! {
                        div { class: "movements__custom-range",
                            span { class: "movements__custom-range-label", "Todos los meses" }
                            button { r#type: "button", class: "movements__custom-range-back", onclick: move |_| viewed.set(Some(current)), "Este mes" }
                        }
                    },
                }
            }
            if month.is_some() {
                button { r#type: "button", class: "dashboard__clear-month", onclick: move |_| viewed.set(None), "Ver todos los meses" }
            }
            pending::Pending {}
            if let Some((&currency, totals)) = primary {
                section { class: "dashboard__month-summary", aria_labelledby: "resumen-mes",
                    h2 { id: "resumen-mes", class: "dashboard__section-title",
                        match month {
                            Some(p) => format!("Tu {}", MONTHS[p.month as usize - 1]),
                            None => "Todos los meses".to_owned(),
                        }
                    }
                    MonthSummary {
                        currency,
                        income: totals.income.total,
                        expense: totals.expense.total,
                        note: (many && summary.global.has_usd).then(|| global_note(&summary.global)),
                        if let Some(period) = month {
                            allocations::AllocationsSummary { period, currency }
                        }
                    }
                }
                if let Some(period) = month {
                    {
                        let running = period == current;
                        let last_day = if running { today.day() } else { period.days() };
                        let before = period.shift(-1);
                        let previous = app.read(|db| movements::list(db, &Filter::month(before)))?;
                        rsx! {
                            pace::SpendingPace {
                                currency,
                                period,
                                running,
                                spent: cumulative_by_day(&items, currency, period, last_day),
                                previous: cumulative_by_day(&previous, currency, before, before.days()),
                            }
                            div { class: "insights__pair-row",
                                changes::CategoryChanges { currency, period, running }
                                changes::TopMerchants { currency, period, merchants: top_merchants(&items, currency, 5) }
                            }
                            if let Some(flow) = money_flow(totals) {
                                flow::MoneyFlowCard { currency, period, flow, categories: all_categories.clone() }
                            }
                        }
                    }
                }
                for (i, (&currency, totals)) in summary.currencies.iter().enumerate() {
                    // La segunda moneda es ocasional: empieza plegada.
                    if i > 0 {
                        CollapsibleCurrency {
                            key: "{currency.code()}",
                            currency,
                            totals: (totals.income.total, totals.expense.total),
                            CurrencyDetail { currency, month, summary: totals.clone(), categories: all_categories.clone(), with_stats: true }
                        }
                    } else {
                        div { key: "{currency.code()}", class: "dashboard__currency-group",
                            if many {
                                span { class: "dashboard__currency-group-label", "{currency_name(currency)} · {currency.code()}" }
                            }
                            CurrencyDetail { currency, month, summary: totals.clone(), categories: all_categories.clone(), with_stats: false }
                        }
                    }
                }
            } else if month == Some(current) {
                Card {
                    p { class: "dashboard__lead-line",
                        "{month_name(current)} recién empieza."
                        button {
                            r#type: "button",
                            class: "dashboard__lead-link",
                            onclick: move |_| viewed.set(Some(current.shift(-1))),
                            "{closing(&trends, current.shift(-1))} →"
                        }
                    }
                }
            } else {
                Card {
                    p { class: "dashboard__empty", if month.is_some() { "Sin movimientos este mes" } else { "Sin movimientos" } }
                }
            }
            trends::MonthlyTrends { trends, end, active: month, onselect: move |p| viewed.set(Some(p)) }
        }
    }
}

/// El saldo si los dólares se cuentan en soles. Siempre aproximado: usa la tasa
/// guardada en cada movimiento, y los que no tienen quedan fuera.
fn global_note(global: &GlobalPen) -> String {
    let mut note = format!("Con dólares al TC SUNAT: saldo ≈ {}", signed(Currency::Pen, global.income - global.expense));
    if global.unconverted_usd > 0 {
        note += &format!(" · {} mov. USD sin TC", global.unconverted_usd);
    }
    note
}

/// "Noviembre cerró con +S/ 300.00", o solo "Ver Noviembre" si no hubo nada.
fn closing(trends: &BTreeMap<Currency, Vec<TrendPoint>>, month: Period) -> String {
    let name = month_name(month);
    let point = trends.first_key_value().and_then(|(c, points)| Some((*c, points.iter().find(|p| p.period == month)?)));
    match point {
        Some((currency, p)) if p.income.is_positive() || p.expense.is_positive() => {
            format!("{name} cerró con {}", signed(currency, p.income - p.expense))
        }
        _ => format!("Ver {name}"),
    }
}

/// Una moneda que acompaña a la principal: plegada, con sus totales a la vista.
#[component]
fn CollapsibleCurrency(
    currency: Currency,
    /// Ingresos y gastos, para verlos sin desplegar.
    #[props(default)]
    totals: Option<(Cents, Cents)>,
    children: Element,
) -> Element {
    let mut expanded = use_signal(|| false);
    let name = currency_name(currency);
    rsx! {
        div { class: "collapsible-currency-block__group",
            div { class: "collapsible-currency-block__head",
                div { class: "collapsible-currency-block__head-info",
                    span { class: "collapsible-currency-block__label", "{name} · {currency.code()}" }
                    if let Some((income, expense)) = totals.filter(|_| !expanded()) {
                        div { class: "collapsible-currency-block__summary",
                            span { class: "dashboard__compact-income", "Ingresos {format_money(currency, income)}" }
                            span { class: "dashboard__compact-expense", "Gastos {format_money(currency, expense)}" }
                        }
                    }
                }
                button {
                    r#type: "button",
                    class: "collapsible-currency-block__toggle",
                    aria_expanded: expanded(),
                    onclick: move |_| expanded.toggle(),
                    if expanded() { "Ocultar detalle" } else { "Ver detalle de {name}" }
                }
            }
            if expanded() {
                {children}
            }
        }
    }
}

/// Gastos e ingresos de una moneda, por categoría y por origen.
#[component]
fn CurrencyDetail(
    currency: Currency,
    month: Option<Period>,
    summary: CurrencySummary,
    categories: Vec<Category>,
    with_stats: bool,
) -> Element {
    let net = summary.net();
    rsx! {
        if with_stats {
            div { class: "dashboard__stat-row",
                StatCard { label: "Ingresos", amount: format_money(currency, summary.income.total), tone: Tone::Income }
                StatCard { label: "Gastos", amount: format_money(currency, summary.expense.total), tone: Tone::Expense }
                StatCard { label: "Saldo", amount: signed(currency, net), tone: if net.0 < 0 { Tone::Negative } else { Tone::Positive } }
            }
        }
        Breakdown { currency, month, kind: MovementKind::Expense, totals: summary.expense, categories: categories.clone() }
        Breakdown { currency, month, kind: MovementKind::Income, totals: summary.income, categories }
    }
}

#[component]
fn Breakdown(
    currency: Currency,
    month: Option<Period>,
    kind: MovementKind,
    totals: KindTotals,
    categories: Vec<Category>,
) -> Element {
    let app = use_app();
    if totals.count == 0 {
        return rsx! {};
    }
    let word = if kind == MovementKind::Expense { "Gasto" } else { "Ingreso" };
    let category_color = |s: &Slice| color_of(&categories, s.key.as_deref());
    let bank_color = |s: &Slice| s.key.as_deref().map_or(NEUTRAL, provider_color);
    rsx! {
        div { class: "dashboard__chart-row",
            Card {
                h2 { class: "dashboard__card-title", "{word} por categoría" }
                TopBars {
                    currency,
                    bars: bars(&totals.by_category, category_color),
                    onselect: move |category| open_movements(app, month, MovementsQuery { kind: Some(kind), category: Some(category), ..Default::default() }),
                }
            }
            Card {
                h2 { class: "dashboard__card-title", "{word} por origen" }
                TopBars {
                    currency,
                    bars: bars(&totals.by_provider, bank_color),
                    onselect: move |provider| open_movements(app, month, MovementsQuery { kind: Some(kind), provider: Some(provider), ..Default::default() }),
                }
            }
        }
    }
}

fn bars(slices: &[Slice], color: impl Fn(&Slice) -> &'static str) -> Vec<Bar> {
    slices
        .iter()
        .map(|s| Bar { key: s.key.clone().unwrap_or_default(), label: s.name.clone(), value: s.total, color: color(s).into() })
        .collect()
}

/// Con veinte categorías no se ve la respuesta: van las más grandes y el resto
/// junto en "Otras (N)".
const TOP_BARS: usize = 6;
/// Clave de la barra "Otras": ningún id ni banco se llama así.
const REST: &str = "\0otras";

#[component]
fn TopBars(currency: Currency, bars: Vec<Bar>, onselect: EventHandler<Pick>) -> Element {
    let mut show_all = use_signal(|| false);
    let total = bars.len();
    // Juntar una sola en "Otras (1)" no ahorra nada.
    let foldable = total > TOP_BARS + 1;
    let mut data = bars;
    if foldable && !show_all() {
        let value = data.drain(TOP_BARS..).map(|b| b.value).sum();
        data.push(Bar { key: REST.into(), label: format!("Otras ({})", total - TOP_BARS), value, color: NEUTRAL.into() });
    }
    rsx! {
        BarChart {
            data,
            currency,
            onselect: move |key: String| match key.as_str() {
                REST => show_all.set(true),
                "" => onselect.call(Pick::None),
                _ => onselect.call(Pick::Is(key)),
            },
        }
        if foldable {
            button { r#type: "button", class: "dashboard__more-toggle", onclick: move |_| show_all.toggle(),
                if show_all() { "Ver menos" } else { "Ver las {total}" }
            }
        }
    }
}
