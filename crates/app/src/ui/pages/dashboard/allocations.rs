//! Los apartados del mes, dentro del panel de totales: cuánto va de cada uno y
//! qué falta. Es una nota al mes: si no hay ninguno, no se dibuja nada.

use crate::ui::kit::{Button, ProgressBar, Variant};
use crate::ui::state::{use_app, App, Route};
use caudal_core::dates::{Period, MONTHS};
use caudal_core::money::{format_money, Cents, Currency};
use caudal_core::services::allocations::{self, Totals};
use dioxus::prelude::*;

/// Texto y clase de cómo va el mes.
fn status(t: &Totals, currency: Currency) -> (String, &'static str) {
    match t.pending.0 {
        // "Completo" sobre S/ 0.00 diría algo que no pasó.
        _ if t.due == Cents::ZERO && t.paid == Cents::ZERO => ("Sin ingresos aún".into(), "allocations-summary__idle"),
        0 => ("Completo".into(), "allocations-summary__done"),
        1.. => (format!("Faltan {}", format_money(currency, t.pending)), "allocations-summary__owed"),
        _ => (format!("Adelantaste {}", format_money(currency, -t.pending)), "allocations-summary__done"),
    }
}

/// El saldo del año, solo si los meses anteriores dejaron algo distinto.
fn year_note(t: &Totals, currency: Currency) -> Option<String> {
    (t.balance != t.pending).then(|| match t.balance.0 {
        0 => "En el año estás al día".into(),
        1.. => format!("En el año faltan {}", format_money(currency, t.balance)),
        _ => format!("En el año vas adelantado {}", format_money(currency, -t.balance)),
    })
}

/// Id, nombre y cómo va cada apartado que tenga algo que decir del mes.
fn of_month(app: App, period: Period, currency: Currency) -> caudal_core::Result<Vec<(String, String, Totals)>> {
    let year = app.read(|db| allocations::summary(db, period.year, false))?;
    let rows = year
        .into_iter()
        .filter(|y| y.allocation.percent.0 > 0)
        .filter_map(|y| {
            let month = y.months.into_iter().find(|m| m.period == period)?;
            let totals = month.by_currency.get(&currency).copied()?;
            let quiet = totals.due == Cents::ZERO && totals.paid == Cents::ZERO && totals.balance == Cents::ZERO;
            (!quiet).then_some((y.allocation.id, y.allocation.name, totals))
        });
    Ok(rows.collect())
}

/// Lo mismo en una línea, para el pie de Movimientos.
#[component]
pub fn AllocationsNote(period: Period, currency: Currency) -> Element {
    let app = use_app();
    let rows = of_month(app, period, currency)?;
    if rows.is_empty() {
        return rsx! {};
    }
    let missing: Cents = rows.iter().map(|(_, _, t)| t.pending).filter(|p| p.is_positive()).sum();
    rsx! {
        Button { variant: Variant::Link, onclick: move |_| app.go(Route::Allocations),
            if missing.is_positive() { "Falta apartar {format_money(currency, missing)}" } else { "Apartados al día" }
        }
    }
}

#[component]
pub fn AllocationsSummary(period: Period, currency: Currency) -> Element {
    let app = use_app();
    let rows = of_month(app, period, currency)?;
    if rows.is_empty() {
        return rsx! {};
    }
    rsx! {
        section { class: "allocations-summary__block", aria_labelledby: "apartados-mes",
            div { class: "allocations-summary__head",
                h3 { id: "apartados-mes", class: "allocations-summary__title", "Apartados de {MONTHS[period.month as usize - 1]}" }
                Button { variant: Variant::Link, onclick: move |_| app.go(Route::Allocations), "Ver apartados" }
            }
            ul { class: "allocations-summary__rows",
                for (id, name, t) in rows {
                    {
                        let (text, class) = status(&t, currency);
                        let progress = if t.due.is_positive() { t.paid.ratio(t.due).min(1.0) } else { f64::from(t.paid.is_positive()) };
                        rsx! {
                            li { key: "{id}", class: "allocations-summary__row",
                                div { class: "allocations-summary__name",
                                    span { class: "allocations-summary__name-text", "{name}" }
                                    if let Some(note) = year_note(&t, currency) {
                                        span { class: "allocations-summary__year-note", "{note}" }
                                    }
                                }
                                div { class: "allocations-summary__bar",
                                    ProgressBar { value: progress, label: "{name}: {(progress * 100.0).round()}% apartado" }
                                }
                                span { class: "allocations-summary__amounts",
                                    "{format_money(currency, t.paid)} "
                                    span { class: "allocations-summary__of", "de" }
                                    " {format_money(currency, t.due)}"
                                }
                                span { class: "allocations-summary__status {class}", "{text}" }
                            }
                        }
                    }
                }
            }
        }
    }
}
