//! Devoluciones: unir lo que volvió con la compra que lo originó.

use super::table::title_of;
use crate::ui::kit::{Button, SelectField, Variant};
use crate::ui::state::use_app;
use caudal_core::dates::{lima_date, short_date};
use caudal_core::models::{Movement, MovementKind};
use caudal_core::money::format_money;
use caudal_core::services::movements::{self, Patch};
use caudal_core::services::{changes, refunds};
use dioxus::prelude::*;

/// "Tienda Sur · 12 jun 2026 · S/ 300.00"
fn named(m: &Movement) -> String {
    format!("{} · {} · {}", title_of(m), short_date(lima_date(m.occurred_at)), format_money(m.currency, m.amount))
}

/// En un ingreso, de qué compra es la devolución. En un gasto, lo que devolvieron.
#[component]
pub fn Refund(movement: Movement) -> Element {
    let app = use_app();
    let m = movement;
    let mut asking = use_signal(|| false);
    if m.kind == MovementKind::Expense {
        let back = if m.refunded.is_positive() { app.read(|db| refunds::of(db, &m.id))? } else { vec![] };
        return rsx! {
            if !back.is_empty() {
                div { class: "split__closed",
                    ul { class: "split__shares",
                        for r in back {
                            li { key: "{r.id}",
                                span { "Devolución del {short_date(lima_date(r.occurred_at))}" }
                                span { "+{format_money(r.currency, r.amount)}" }
                            }
                        }
                        li { strong { "Te costó" } strong { "{format_money(m.currency, m.net())}" } }
                    }
                }
            }
        };
    }
    let id = m.id.clone();
    let link = move |purchase: Option<String>| {
        let done = app.write(|db| {
            let patch = Patch { refund_of: Some(purchase.clone()), ..Default::default() };
            let (_, undo) = changes::undoable(db, || movements::update(db, &id, patch))?;
            Ok(undo)
        });
        if let Some(undo) = done {
            asking.set(false);
            let text = if purchase.is_some() { "Ya no suma como ingreso: la compra cuesta menos" } else { "Vuelve a contar como ingreso" };
            app.notify_action(text, "Deshacer", move || { app.write(|db| undo.apply(db)); });
        }
    };
    if let Some(purchase) = &m.refund_of {
        let bought = app.read(|db| movements::get(db, purchase))?;
        let mut unlink = link.clone();
        return rsx! {
            div { class: "split__closed",
                p { "Es la devolución de {named(&bought)}." }
                Button { variant: Variant::Link, onclick: move |_| unlink(None), "No es una devolución" }
            }
        };
    }
    if !asking() {
        return rsx! {
            div { class: "split__closed",
                Button { variant: Variant::Link, onclick: move |_| asking.set(true), "Es la devolución de una compra" }
            }
        };
    }
    let found = app.read(|db| refunds::candidates(db, &m))?;
    let mut choose = link.clone();
    rsx! {
        div { class: "split__open",
            if found.is_empty() {
                p { class: "recategorize-drawer__hint", "No hay compras de los últimos 6 meses por ese monto o más, en la misma moneda." }
            } else {
                SelectField {
                    label: "¿De qué compra?",
                    value: String::new(),
                    options: std::iter::once((String::new(), "Elige la compra".to_owned())).chain(found.iter().map(|p| (p.id.clone(), named(p)))).collect::<Vec<_>>(),
                    onchange: move |v: String| if !v.is_empty() { choose(Some(v)) },
                }
            }
            div { class: "recategorize-drawer__receivable-actions",
                Button { variant: Variant::Secondary, onclick: move |_| asking.set(false), "Cancelar" }
            }
        }
    }
}
