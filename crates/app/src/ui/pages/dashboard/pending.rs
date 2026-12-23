//! "Pendientes": lo que pide atención hoy, sin importar qué mes se mira.

use super::month_name;
use crate::ui::state::{use_app, Route};
use caudal_core::dates::{short_date, Period};
use caudal_core::models::MovementKind;
use caudal_core::money::{format_money, Currency};
use caudal_core::services::insights::{self, short_name, TaxDue, UpcomingCollection, UpcomingRecurring, UPCOMING_DAYS};
use caudal_core::services::movements::{self, Filter};
use chrono::{Datelike, NaiveDate};
use dioxus::prelude::*;

/// "21 dic"; con el año solo si no es el actual.
fn day_month(date: NaiveDate, today: NaiveDate) -> String {
    if date.year() == today.year() {
        format!("{} {}", date.day(), Period::of_date(date).abbrev())
    } else {
        short_date(date)
    }
}

/// No se dibuja si no hay nada pendiente.
#[component]
pub fn Pending() -> Element {
    let app = use_app();
    let to_review = app.read(|db| movements::count(db, &Filter { reviewed: Some(false), ..Default::default() }))?;
    let owed = app.read(insights::owed)?;
    let tax = app.read(insights::tax_due)?;
    let collections = app.read(insights::upcoming_collections)?;
    let recurring = app.read(insights::upcoming_recurring)?;
    let upcoming = tax.is_some() || !collections.is_empty() || !recurring.is_empty();
    if to_review == 0 && owed.is_empty() && !upcoming {
        return rsx! {};
    }
    let owed = owed.iter().map(|(c, v)| format_money(*c, *v)).collect::<Vec<_>>().join(" · ");
    rsx! {
        section { class: "dashboard__pending", aria_labelledby: "pendientes",
            h2 { id: "pendientes", class: "dashboard__pending-title",
                "Pendientes "
                span { class: "dashboard__pending-hint", "al día de hoy" }
            }
            if to_review > 0 {
                button { r#type: "button", class: "dashboard__review-line", onclick: move |_| app.go(Route::Review),
                    if to_review == 1 { "Tienes 1 movimiento por revisar" } else { "Tienes {to_review} movimientos por revisar" }
                    span { class: "dashboard__review-cta", "Revisar" }
                }
            }
            if !owed.is_empty() {
                button { r#type: "button", class: "owed-line__line", onclick: move |_| app.go(Route::Receivables),
                    "Te deben {owed}"
                    span { class: "owed-line__cta", "Ver por cobrar" }
                }
            }
            if upcoming {
                Upcoming { tax, collections, recurring }
            }
        }
    }
}

#[component]
fn Upcoming(tax: Option<TaxDue>, collections: Vec<UpcomingCollection>, recurring: Vec<UpcomingRecurring>) -> Element {
    let app = use_app();
    let today = app.read(|db| Ok(db.today()))?;
    rsx! {
        section { class: "upcoming__section", aria_labelledby: "lo-que-viene",
            h3 { id: "lo-que-viene", class: "upcoming__title", "Lo que viene ({UPCOMING_DAYS} días)" }
            ul { class: "upcoming__list",
                if let Some(tax) = tax {
                    TaxRow { tax, today }
                }
                for c in collections {
                    li { key: "{c.installment_id}",
                        button { r#type: "button", class: "upcoming__link-row", onclick: move |_| app.go(Route::Receivables),
                            if c.overdue {
                                span { class: "upcoming__overdue", "venció {day_month(c.date, today)}" }
                            } else {
                                span { class: "upcoming__date", "{day_month(c.date, today)}" }
                            }
                            span { class: "upcoming__text", "Cobro: {short_name(&c.counterparty)}" }
                            span { class: "upcoming__income", "{format_money(c.currency, c.remaining)}" }
                        }
                    }
                }
                for UpcomingRecurring { date, recurring: r } in recurring {
                    {
                        let (class, sign, unnamed) = match r.kind {
                            MovementKind::Income => ("upcoming__income", "+", "Ingreso"),
                            MovementKind::Expense => ("upcoming__amount", "-", "Gasto"),
                        };
                        let name = r.counterparty.as_deref().unwrap_or(unnamed);
                        rsx! {
                            li { key: "{r.id}-{date}", class: "upcoming__row",
                                span { class: "upcoming__date", "{day_month(date, today)}" }
                                span { class: "upcoming__text", "{name}" }
                                span { class, "{sign}{format_money(r.currency, r.amount)}" }
                            }
                        }
                    }
                }
            }
        }
    }
}

#[component]
fn TaxRow(tax: TaxDue, today: NaiveDate) -> Element {
    let app = use_app();
    let when = match tax.date {
        d if d < today => format!("venció {}", day_month(d, today)),
        d if d == today => "vence hoy".into(),
        d => day_month(d, today),
    };
    rsx! {
        li {
            button { r#type: "button", class: "upcoming__link-row", onclick: move |_| app.go(Route::Taxes),
                span { class: "upcoming__date", "{when}" }
                span { class: "upcoming__text",
                    "Pago a cuenta de {month_name(tax.period).to_lowercase()}"
                    span { class: "upcoming__cta", if tax.date < today { "¿Ya lo pagaste?" } else { "Ver detalle" } }
                }
                span { class: "upcoming__amount", "{format_money(Currency::Pen, tax.amount)}" }
            }
        }
    }
}
