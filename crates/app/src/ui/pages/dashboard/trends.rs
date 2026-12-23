//! "Tendencia mensual": ingresos, gastos y ahorro de los últimos doce meses.

use super::{currency_name, signed, CollapsibleCurrency, TREND_MONTHS};
use crate::ui::kit::{Card, ColumnChart, Series, StatCard, Tone};
use caudal_core::dates::Period;
use caudal_core::money::{format_money, Cents, Currency};
use caudal_core::services::insights::trend_stats;
use caudal_core::services::reports::TrendPoint;
use dioxus::prelude::*;
use std::collections::BTreeMap;

const INCOME: &str = "var(--color-success-text)";
const EXPENSE: &str = "var(--color-critical-text)";

/// Tocar una columna lleva todo el resumen a ese mes.
#[component]
pub fn MonthlyTrends(
    trends: BTreeMap<Currency, Vec<TrendPoint>>,
    /// Último mes de la ventana.
    end: Period,
    active: Option<Period>,
    onselect: EventHandler<Period>,
) -> Element {
    if trends.is_empty() {
        return rsx! {};
    }
    let many = trends.len() > 1;
    rsx! {
        section { class: "monthly-trends__section", aria_labelledby: "tendencia",
            div { class: "monthly-trends__section-head",
                h2 { id: "tendencia", class: "monthly-trends__section-title", "Tendencia mensual" }
                span { class: "monthly-trends__section-hint", "{TREND_MONTHS} meses hasta {end.label()}" }
            }
            for (i, (currency, points)) in trends.into_iter().enumerate() {
                if i > 0 {
                    CollapsibleCurrency { key: "{currency.code()}", currency,
                        Detail { currency, points, active, onselect }
                    }
                } else {
                    div { key: "{currency.code()}", class: "monthly-trends__currency-group",
                        if many {
                            span { class: "monthly-trends__currency-group-label", "{currency_name(currency)} · {currency.code()}" }
                        }
                        Detail { currency, points, active, onselect }
                    }
                }
            }
        }
    }
}

#[component]
fn Detail(currency: Currency, points: Vec<TrendPoint>, active: Option<Period>, onselect: EventHandler<Period>) -> Element {
    let stats = trend_stats(&points);
    let tone = |v: Cents| if v.0 < 0 { Tone::Negative } else { Tone::Positive };
    let periods: Vec<Period> = points.iter().map(|p| p.period).collect();
    let series = |name: &str, color: &str, value: fn(&TrendPoint) -> Cents| Series {
        name: name.into(),
        color: color.into(),
        negative: Some(EXPENSE.into()),
        values: points.iter().map(value).collect(),
    };
    rsx! {
        div { class: "monthly-trends__stat-row",
            StatCard { label: "Ingresos ({TREND_MONTHS} meses)", amount: format_money(currency, stats.income), tone: Tone::Income }
            StatCard { label: "Gastos ({TREND_MONTHS} meses)", amount: format_money(currency, stats.expense), tone: Tone::Expense }
            StatCard { label: "Ahorro acumulado", amount: signed(currency, stats.savings), tone: tone(stats.savings) }
            StatCard { label: "Ahorro promedio por mes", amount: signed(currency, stats.average_savings), tone: tone(stats.average_savings) }
        }
        div { class: "monthly-trends__chart-row",
            Card {
                h3 { class: "monthly-trends__card-title", "Ingresos y gastos por mes" }
                ColumnChart {
                    periods: periods.clone(),
                    series: vec![series("Ingresos", INCOME, |p| p.income), series("Gastos", EXPENSE, |p| p.expense)],
                    currency,
                    active,
                    onselect,
                }
            }
            Card {
                div { class: "monthly-trends__card-head",
                    h3 { class: "monthly-trends__card-title", "Ahorro por mes" }
                    if let Some(rate) = stats.savings_rate {
                        span { class: "monthly-trends__card-hint", "Tasa de ahorro {rate}%" }
                    }
                }
                ColumnChart {
                    periods,
                    series: vec![series("Ahorro", INCOME, |p| p.income - p.expense)],
                    currency,
                    active,
                    onselect,
                }
            }
        }
    }
}
