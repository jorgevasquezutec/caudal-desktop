//! Resumen: lo pendiente de hoy, el mes en una mirada y la tendencia del año.

pub mod allocations;
mod changes;
mod flow;
mod pace;
mod pending;
mod trends;
mod welcome;

use crate::ui::kit::{cx, provider_color, Bar, BarChart, Button, Card, PeriodNav, Screen, StatCard, Tone, Variant, NEUTRAL};
use crate::ui::pickers::color_of;
use crate::ui::state::{use_app, App, MovementsQuery, Range, Route};
use caudal_core::dates::{Period, MONTHS};
use caudal_core::models::{Category, MovementKind};
use caudal_core::money::{format_money, Cents, Currency};
use caudal_core::services::insights::{cumulative_by_day, money_flow, top_merchants};
use caudal_core::services::movements::{self, Filter, Pick};
use caudal_core::services::reports::{self, CurrencySummary, GlobalPen, KindTotals, Slice, TrendPoint};
use caudal_core::services::{categories, repeated};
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
    // Mientras nadie decida, los dos suman.
    let twice = app.read(|db| {
        let seen = |p: &repeated::Pair| month.is_none_or(|m| Period::of(p.from_bank.occurred_at) == m);
        Ok(Some(repeated::pairs(db)?.iter().filter(|p| seen(p)).count()))
    })?;
    // Soles si hay; si no, la moneda que haya.
    let primary = summary.currencies.first_key_value();
    let many = summary.currencies.len() > 1;

    rsx! {
        Screen {
            title: "Resumen",
            tools: rsx! {
                PeriodNav { month, current, onchange: move |p| viewed.set(Some(p)),
                    span { class: "month-nav__label", {month.map_or("Todos los meses".to_owned(), Period::label)} }
                }
            },
            actions: rsx! {
                if month.is_some() {
                    Button { variant: Variant::Secondary, onclick: move |_| viewed.set(None), "Ver todos los meses" }
                }
            },
            div { class: "dashboard__page",
                if let Some((&currency, totals)) = primary {
                    MonthSummary {
                        title: month.map_or("Todos los meses".to_owned(), |p| format!("Tu {}", MONTHS[p.month as usize - 1])),
                        currency,
                        income: totals.income.total,
                        expense: totals.expense.total,
                        note: (many && summary.global.has_usd).then(|| global_note(&summary.global)),
                        covered: many && may_cover(&summary.global),
                        if let Some(n) = twice.filter(|n| *n > 0) {
                            p { class: "month-summary__note",
                                if n == 1 { "1 pago podría estar contado dos veces. " } else { "{n} pagos podrían estar contados dos veces. " }
                                Button { variant: Variant::Link, onclick: move |_| app.go(Route::Review), "Revisarlos" }
                            }
                        }
                        if let Some(period) = month {
                            allocations::AllocationsSummary { period, currency }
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
                                pending::Pending {}
                                super::accounts::AccountsCard {}
                                super::budgets::BudgetCard { period }
                                changes::CategoryChanges { currency, period, running }
                                changes::TopMerchants { currency, period, merchants: top_merchants(&items, currency, 5) }
                                if let Some(flow) = money_flow(totals) {
                                    div { class: "dashboard__wide",
                                        flow::MoneyFlowCard { currency, period, flow, categories: all_categories.clone() }
                                    }
                                }
                            }
                        }
                    } else {
                        pending::Pending {}
                        super::accounts::AccountsCard {}
                        super::budgets::BudgetCard { period: month.unwrap_or(current) }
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
                            section { key: "{currency.code()}", class: "dashboard__group",
                                if many {
                                    h2 { class: "dashboard__group-label", "{currency_name(currency)} · {currency.code()}" }
                                }
                                CurrencyDetail { currency, month, summary: totals.clone(), categories: all_categories.clone(), with_stats: false }
                            }
                        }
                    }
                } else {
                    welcome::Welcome {}
                    pending::Pending {}
                    super::accounts::AccountsCard {}
                    super::budgets::BudgetCard { period: month.unwrap_or(current) }
                    div { class: "dashboard__wide",
                        Card {
                            if month == Some(current) {
                                p { class: "dashboard__lead-line",
                                    "{month_name(current)} recién empieza."
                                    Button { variant: Variant::Link, onclick: move |_| viewed.set(Some(current.shift(-1))),
                                        "{closing(&trends, current.shift(-1))}"
                                    }
                                }
                            } else {
                                p { class: "dashboard__empty", if month.is_some() { "Sin movimientos este mes" } else { "Sin movimientos" } }
                            }
                        }
                    }
                }
                trends::MonthlyTrends { trends, end, active: month, onselect: move |p| viewed.set(Some(p)) }
            }
        }
    }
}

/// Lo que entró, lo que salió y lo que quedó, en una sola línea.
#[component]
fn MonthSummary(
    title: String,
    currency: Currency,
    income: Cents,
    expense: Cents,
    note: Option<String>,
    /// Lo que falta en esta moneda puede haber salido de la otra.
    covered: bool,
    children: Element,
) -> Element {
    let balance = income - expense;
    let good = balance.0 >= 0;
    let (label, sign) = match (good, covered) {
        (true, _) => ("Te quedó", "+"),
        (false, true) => ("Saldo en esta moneda", "−"),
        (false, false) => ("Gastaste de más", "−"),
    };
    rsx! {
        section { class: "month-summary__panel dashboard__wide",
            div { class: "month-summary__top",
                h2 { class: "month-summary__title", "{title}" }
                dl { class: "month-summary__figures",
                    div { class: "month-summary__figure",
                        dt { class: "month-summary__label", "Entró" }
                        dd { class: "month-summary__amount month-summary__income", "{format_money(currency, income)}" }
                    }
                    div { class: "month-summary__figure",
                        dt { class: "month-summary__label", "Salió" }
                        dd { class: "month-summary__amount", "{format_money(currency, expense)}" }
                    }
                    div { class: "month-summary__figure month-summary__result",
                        dt { class: "month-summary__label", "{label}" }
                        dd {
                            class: cx(&[
                                ("month-summary__amount month-summary__balance", true),
                                ("month-summary__income", good),
                                ("month-summary__negative", !good && !covered),
                            ]),
                            "{sign}{format_money(currency, balance.abs())}"
                        }
                    }
                }
                if let Some(n) = note {
                    p { class: "month-summary__note", "{n}" }
                }
            }
            {children}
        }
    }
}

/// ¿Los dólares alcanzan a cubrir lo que falta en soles, o no se sabe?
fn may_cover(global: &GlobalPen) -> bool {
    global.unconverted_usd > 0 || global.income >= global.expense
}

/// El saldo si los dólares se cuentan en soles. Siempre aproximado: usa la tasa
/// guardada en cada movimiento, y los que no tienen quedan fuera.
fn global_note(global: &GlobalPen) -> String {
    let mut note = format!("Con dólares, al tipo de cambio de cada movimiento: saldo ≈ {}", signed(Currency::Pen, global.income - global.expense));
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
        section { class: "dashboard__group",
            div { class: "dashboard__group-head",
                h2 { class: "dashboard__group-label", "{name} · {currency.code()}" }
                if let Some((income, expense)) = totals.filter(|_| !expanded()) {
                    span { class: "dashboard__compact-income", "Ingresos {format_money(currency, income)}" }
                    span { "Gastos {format_money(currency, expense)}" }
                }
                Button { variant: Variant::Link, onclick: move |_| expanded.toggle(),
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
            div { class: "dashboard__stats",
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
        div { class: "dashboard__pair",
            Card { title: "{word} por categoría",
                TopBars {
                    currency,
                    bars: bars(&totals.by_category, category_color),
                    onselect: move |category| open_movements(app, month, MovementsQuery { kind: Some(kind), category: Some(category), ..Default::default() }),
                }
            }
            Card { title: "{word} por origen",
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
            p { class: "dashboard__more",
                Button { variant: Variant::Link, onclick: move |_| show_all.toggle(),
                    if show_all() { "Ver menos" } else { "Ver las {total}" }
                }
            }
        }
    }
}
