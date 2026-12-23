//! Una compra que es de varias categorías.

use crate::ui::kit::{parse_amount, Button, SelectField, TextField, Variant};
use crate::ui::pickers::name_of;
use crate::ui::state::use_app;
use caudal_core::models::{Movement, Part};
use caudal_core::money::{format_money, Cents};
use caudal_core::services::categories;
use caudal_core::services::movements::{self, Patch};
use dioxus::prelude::*;

/// Una fila a medio escribir: categoría y monto.
type Draft = (String, String);

fn drafts(m: &Movement) -> Vec<Draft> {
    m.parts.iter().map(|p| (p.category_id.clone().unwrap_or_default(), p.amount.to_string())).collect()
}

#[component]
pub fn Split(movement: Movement) -> Element {
    let app = use_app();
    let m = movement;
    let saved = drafts(&m);
    let mut rows = use_signal(|| saved.clone());
    let mut base = use_signal(|| saved.clone());
    let mut open = use_signal(|| false);
    let mut error = use_signal(|| None::<String>);
    if *base.peek() != saved {
        rows.set(saved.clone());
        base.set(saved.clone());
    }
    let all = app.read(categories::list)?;
    let main = name_of(&all, m.category_id.as_deref());
    let money = |c: Cents| format_money(m.currency, c);
    if !open() {
        let shares = m.shares();
        return rsx! {
            div { class: "split__closed",
                if !m.parts.is_empty() {
                    ul { class: "split__shares",
                        for (category, amount) in shares {
                            li { key: "{category:?}", span { "{name_of(&all, category)}" } span { "{money(amount)}" } }
                        }
                    }
                }
                Button {
                    variant: Variant::Link,
                    onclick: move |_| {
                        if rows.peek().is_empty() {
                            rows.write().push(Draft::default());
                        }
                        open.set(true);
                    },
                    if m.parts.is_empty() { "Repartir entre varias categorías" } else { "Cambiar el reparto" }
                }
            }
        };
    }
    let sum: Option<Cents> = rows.read().iter().map(|(_, a)| if a.trim().is_empty() { Some(Cents::ZERO) } else { parse_amount(a) }).sum();
    let left = sum.map(|s| m.amount - s);
    let options: Vec<(String, String)> = std::iter::once((String::new(), "Elige una categoría".to_owned()))
        .chain(all.iter().filter(|c| c.kind == m.kind && Some(&c.id) != m.category_id.as_ref()).map(|c| (c.id.clone(), c.name.clone())))
        .collect();
    let id = m.id.clone();
    let mut store = move |list: Vec<Draft>| {
        let mut parts = vec![];
        for (category, amount) in list.iter().filter(|(c, a)| !(c.is_empty() && a.trim().is_empty())) {
            let Some(amount) = parse_amount(amount) else {
                return error.set(Some("Escribe cuánto va a cada categoría".into()));
            };
            parts.push(Part { category_id: Some(category.clone()).filter(|c| !c.is_empty()), amount });
        }
        let patch = Patch { parts: Some(parts.clone()), ..Default::default() };
        match app.try_write(|db| movements::update(db, &id, patch)) {
            Ok(m) => {
                rows.set(drafts(&m));
                error.set(None);
                open.set(false);
                app.notify(if parts.is_empty() { "Todo es de una sola categoría" } else { "Reparto guardado" });
            }
            Err(e) => error.set(Some(e)),
        }
    };
    let mut clear = store.clone();
    rsx! {
        div { class: "split__open", role: "group", aria_label: "Reparto entre categorías",
            p { class: "split__main",
                span { "{main}" }
                match left {
                    Some(l) if l.is_positive() => rsx! { span { "{money(l)}" } },
                    Some(l) => rsx! { span { class: "split__over", "Sobran {money(l.abs())}" } },
                    None => rsx! { span { "—" } },
                }
            }
            for i in 0..rows.len() {
                div { key: "{i}", class: "split__row",
                    SelectField { label: "Categoría {i + 2}", value: rows.read()[i].0.clone(), options: options.clone(), onchange: move |v| rows.write()[i].0 = v }
                    TextField { label: "Monto {i + 2}", placeholder: "0.00", value: rows.read()[i].1.clone(), oninput: move |v| rows.write()[i].1 = v }
                    Button { variant: Variant::DangerLink, label: "Quitar categoría {i + 2}", onclick: move |_| { rows.write().remove(i); }, "Quitar" }
                }
            }
            Button { variant: Variant::Link, onclick: move |_| rows.write().push(Draft::default()), "+ Otra categoría" }
            if let Some(e) = error() {
                p { class: "recategorize-drawer__edit-error", role: "alert", "{e}" }
            }
            div { class: "recategorize-drawer__receivable-actions",
                if !m.parts.is_empty() {
                    Button { variant: Variant::DangerLink, onclick: move |_| clear(vec![]), "No repartir" }
                }
                Button {
                    variant: Variant::Secondary,
                    onclick: move |_| {
                        rows.set(base.peek().clone());
                        error.set(None);
                        open.set(false);
                    },
                    "Cancelar"
                }
                Button {
                    onclick: move |_| {
                        // Suelto antes de guardar, que lo vuelve a escribir.
                        let typed = rows.peek().clone();
                        store(typed);
                    },
                    "Guardar reparto"
                }
            }
        }
    }
}
