//! "Pendientes": lo que pide atención hoy, sin importar qué mes se mira.

use super::month_name;
use crate::jobs::backup as copies;
use crate::ui::kit::Card;
use crate::ui::state::{use_app, Route};
use caudal_core::dates::{short_date, Period};
use caudal_core::models::MovementKind;
use caudal_core::money::{format_money, Currency};
use caudal_core::services::accounts::{self, Account, Bill};
use caudal_core::services::insights::{self, short_name, TaxDue, UpcomingCollection, UpcomingRecurring, UPCOMING_DAYS};
use caudal_core::services::repeated;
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
    let to_review = app.read(repeated::waiting)?;
    let owed = app.read(insights::owed)?;
    let tax = app.read(|db| insights::tax_due(db, UPCOMING_DAYS))?;
    let collections = app.read(|db| insights::upcoming_collections(db, UPCOMING_DAYS))?;
    let recurring = app.read(|db| insights::upcoming_recurring(db, UPCOMING_DAYS))?;
    let copy = app.read(copies::late)?;
    let cards = app.read(|db| accounts::dues(db, UPCOMING_DAYS))?;
    let upcoming = tax.is_some() || !collections.is_empty() || !recurring.is_empty() || !cards.is_empty();
    if to_review == 0 && owed.is_empty() && copy.is_none() && !upcoming {
        return rsx! {};
    }
    let owed = owed.iter().map(|(c, v)| format_money(*c, *v)).collect::<Vec<_>>().join(" · ");
    rsx! {
        Card {
            h2 { class: "card__title",
                "Pendientes "
                span { class: "upcoming__hint", "al día de hoy" }
            }
            if to_review > 0 || !owed.is_empty() || copy.is_some() {
                ul { class: "upcoming__list",
                    if to_review > 0 {
                        li {
                            button { r#type: "button", class: "upcoming__todo", onclick: move |_| app.go(Route::Review),
                                if to_review == 1 { "Tienes 1 movimiento por revisar" } else { "Tienes {to_review} movimientos por revisar" }
                                span { class: "upcoming__cta", "Revisar" }
                            }
                        }
                    }
                    if !owed.is_empty() {
                        li {
                            button { r#type: "button", class: "upcoming__todo", onclick: move |_| app.go(Route::Receivables),
                                "Te deben {owed}"
                                span { class: "upcoming__cta", "Ver por cobrar" }
                            }
                        }
                    }
                    if let Some(last) = copy {
                        li {
                            button { r#type: "button", class: "upcoming__todo", onclick: move |_| app.go(Route::Settings),
                                match last {
                                    Some(on) => rsx! { "Tu copia fuera de esta computadora no se hace desde el {short_date(on)}" },
                                    None => rsx! { "No se pudo hacer tu copia fuera de esta computadora" },
                                }
                                span { class: "upcoming__cta", "Ver por qué" }
                            }
                        }
                    }
                }
            }
            if upcoming {
                Upcoming { tax, collections, recurring, cards }
            }
        }
    }
}

type CardDue = (Account, Currency, Bill);

enum Next {
    Tax(TaxDue),
    Collection(UpcomingCollection),
    Recurring(UpcomingRecurring),
    Card(CardDue),
}

impl Next {
    fn date(&self) -> NaiveDate {
        match self {
            Self::Tax(t) => t.date,
            Self::Collection(c) => c.date,
            Self::Recurring(r) => r.date,
            Self::Card((_, _, bill)) => bill.due_on,
        }
    }
}

#[component]
fn Upcoming(
    tax: Option<TaxDue>,
    collections: Vec<UpcomingCollection>,
    recurring: Vec<UpcomingRecurring>,
    cards: Vec<CardDue>,
) -> Element {
    let app = use_app();
    let today = app.read(|db| Ok(db.today()))?;
    let mut list: Vec<Next> = tax.into_iter().map(Next::Tax).collect();
    list.extend(collections.into_iter().map(Next::Collection));
    list.extend(recurring.into_iter().map(Next::Recurring));
    list.extend(cards.into_iter().map(Next::Card));
    list.sort_by_key(Next::date);
    rsx! {
        section { aria_labelledby: "lo-que-viene",
            h3 { id: "lo-que-viene", class: "upcoming__title", "Lo que viene ({UPCOMING_DAYS} días)" }
            ul { class: "upcoming__list",
                for next in list {
                    match next {
                        Next::Tax(tax) => rsx! { TaxRow { key: "{tax.period}", tax, today } },
                        Next::Collection(c) => rsx! { CollectionRow { key: "{c.installment_id}", collection: c, today } },
                        Next::Card(due) => rsx! { CardRow { key: "{due.0.id}{due.1.code()}", due, today } },
                        Next::Recurring(r) => rsx! { RecurringRow { key: "{r.recurring.id}-{r.date}", next: r, today } },
                    }
                }
            }
        }
    }
}

#[component]
fn CollectionRow(collection: UpcomingCollection, today: NaiveDate) -> Element {
    let app = use_app();
    let c = collection;
    rsx! {
        li {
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
}

#[component]
fn CardRow(due: CardDue, today: NaiveDate) -> Element {
    let app = use_app();
    let (card, currency, bill) = due;
    let on = day_month(bill.due_on, today);
    rsx! {
        li {
            button { r#type: "button", class: "upcoming__link-row", onclick: move |_| app.go(Route::Accounts),
                if bill.due_on < today {
                    span { class: "upcoming__overdue", "venció {on}" }
                } else {
                    span { class: "upcoming__date", "{on}" }
                }
                span { class: "upcoming__text", "Pagar tarjeta {card.name}" }
                span { class: "upcoming__amount", "{format_money(currency, bill.amount)}" }
            }
        }
    }
}

#[component]
fn RecurringRow(next: UpcomingRecurring, today: NaiveDate) -> Element {
    let r = next.recurring;
    let (class, sign, unnamed) = match r.kind {
        MovementKind::Income => ("upcoming__income", "+", "Ingreso"),
        MovementKind::Expense => ("upcoming__amount", "-", "Gasto"),
    };
    let name = r.counterparty.as_deref().unwrap_or(unnamed);
    rsx! {
        li { class: "upcoming__row",
            span { class: "upcoming__date", "{day_month(next.date, today)}" }
            span { class: "upcoming__text", "{name}" }
            span { class, "{sign}{format_money(r.currency, r.amount)}" }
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
                    "Pago a cuenta de {month_name(tax.period).to_lowercase()} "
                    span { class: "upcoming__cta", if tax.date < today { "¿Ya lo pagaste?" } else { "Ver detalle" } }
                }
                span { class: "upcoming__amount", "{format_money(Currency::Pen, tax.amount)}" }
            }
        }
    }
}
