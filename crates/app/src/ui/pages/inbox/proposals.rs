//! Lo que propuso el agente. Nada entra a las cuentas sin aprobarse aquí.

use super::documents::DocumentText;
use crate::ui::kit::{parse_amount, parse_rate, Button, Card, DateField, Drawer, Segmented, TextField, Variant};
use crate::ui::pickers::{name_of, CategoryChips, ProviderField};
use crate::ui::state::use_app;
use caudal_core::dates::relative_date;
use caudal_core::models::{Category, MovementKind};
use caudal_core::money::{format_money, Currency};
use caudal_core::services::proposals::{self, MovementDraft, Payload, Proposal};
use caudal_core::services::{categories, documents, movements};
use caudal_core::Db;
use dioxus::prelude::*;

/// (título, detalle, monto)
fn describe(db: &Db, all: &[Category], payload: &Payload) -> caudal_core::Result<(String, String, String)> {
    Ok(match payload {
        Payload::Movement(m) => {
            let title = m.counterparty.clone().or_else(|| m.note.clone()).unwrap_or_else(|| "Sin nombre".into());
            let date = relative_date(m.date, db.today());
            let category = name_of(all, m.category_id.as_deref());
            let detail = [Some(date), m.provider.clone(), Some(category)].into_iter().flatten().collect::<Vec<_>>();
            let sign = if m.kind == MovementKind::Expense { "-" } else { "+" };
            (title, detail.join(" · "), format!("{sign}{}", format_money(m.currency, m.amount)))
        }
        Payload::Categorize { movement_id, category_id } => {
            let m = movements::get(db, movement_id)?;
            let title = m.counterparty.clone().or(m.note).unwrap_or_else(|| "Sin nombre".into());
            let category = name_of(all, Some(category_id));
            (format!("{title} → {category}"), "Cambiar categoría".into(), format_money(m.currency, m.amount))
        }
        Payload::Rule { keyword, category_id } => {
            let category = name_of(all, Some(category_id));
            (format!("«{keyword}» → {category}"), "Regla nueva para lo que venga".into(), String::new())
        }
    })
}

#[component]
pub fn Proposals() -> Element {
    let app = use_app();
    let mut editing = use_signal(|| None::<Proposal>);
    let mut reading = use_signal(|| None::<String>);
    let pending = app.read(proposals::pending)?;
    let all = app.read(categories::list)?;
    if pending.is_empty() {
        return rsx! {};
    }
    let total = pending.len();
    let warning = |p: &Proposal| {
        p.document_id.as_ref().map_or(Ok(None), |id| app.read(|db| documents::get(db, id)).map(|d| d.warning()))
    };
    let pending = pending.into_iter().map(|p| Ok((warning(&p)?, p))).collect::<caudal_core::Result<Vec<_>>>()?;
    // Lo dudoso se aprueba mirándolo, de a uno.
    let ids: Vec<String> = pending.iter().filter(|(w, _)| w.is_none()).map(|(_, p)| p.id.clone()).collect();
    let safe = ids.len();
    let approve = move |ids: Vec<String>| {
        if let Some(n) = app.write(|db| proposals::approve(db, &ids)) {
            app.notify(if n == 1 { "Aprobado".to_owned() } else { format!("{n} propuestas aprobadas") });
        }
    };
    rsx! {
        Card { title: "Por aprobar ({total})",
            p { class: "gmail__lead", "Tu agente propone; tú decides. Hasta que apruebes, nada cambia en tus cuentas." }
            ul { class: "inbox__list", aria_label: "Propuestas por aprobar",
                for (warning, p) in pending {
                    {
                        let (title, detail, amount) = app.read(|db| describe(db, &all, &p.payload))?;
                        let (yes, no, editable) = (p.id.clone(), p.id.clone(), matches!(p.payload, Payload::Movement(_)));
                        let (copy, source) = (p.clone(), p.document_id.clone());
                        rsx! {
                            li { key: "{p.id}", class: "inbox__row",
                                div { class: "inbox__main",
                                    span { class: "inbox__title", "{title}" }
                                    span { class: "gmail__connection-meta", "{detail}" }
                                    if let Some(reason) = &p.reason {
                                        span { class: "gmail__connection-meta", "{p.agent.as_deref().unwrap_or(\"Agente\")}: {reason}" }
                                    }
                                    if let Some(warning) = warning {
                                        span { class: "gmail__connection-error", "{warning}" }
                                    }
                                    div { class: "asistente__actions",
                                        button { r#type: "button", class: "asistente__link", aria_label: "Aprobar {title}", onclick: move |_| approve(vec![yes.clone()]), "Aprobar" }
                                        if editable {
                                            button { r#type: "button", class: "asistente__link", aria_label: "Corregir {title}", onclick: move |_| editing.set(Some(copy.clone())), "Corregir" }
                                        }
                                        if let Some(id) = source {
                                            button { r#type: "button", class: "asistente__link", aria_label: "Ver de dónde salió {title}", onclick: move |_| reading.set(Some(id.clone())), "Ver origen" }
                                        }
                                        button {
                                            r#type: "button",
                                            class: "asistente__delete-link",
                                            aria_label: "Rechazar {title}",
                                            onclick: move |_| { app.write(|db| proposals::reject(db, std::slice::from_ref(&no))); },
                                            "Rechazar"
                                        }
                                    }
                                }
                                span { class: "inbox__amount", "{amount}" }
                            }
                        }
                    }
                }
            }
            if safe > 1 {
                Button { onclick: move |_| approve(ids.clone()), "Aprobar las {safe}" }
            }
        }
        if let Some(p) = editing() {
            if let Payload::Movement(draft) = p.payload {
                Edit { key: "{p.id}", id: p.id, draft, onclose: move |()| editing.set(None) }
            }
        }
        if let Some(id) = reading() {
            DocumentText { key: "{id}", id, onclose: move |()| reading.set(None) }
        }
    }
}

#[component]
fn Edit(id: String, draft: MovementDraft, onclose: EventHandler<()>) -> Element {
    let app = use_app();
    let text = |s: &Option<String>| s.clone().unwrap_or_default();
    let mut kind = use_signal(|| draft.kind);
    let mut currency = use_signal(|| draft.currency);
    let mut amount = use_signal(|| draft.amount.to_string());
    let mut day = use_signal(|| Some(draft.date));
    let mut who = use_signal(|| text(&draft.counterparty));
    let mut note = use_signal(|| text(&draft.note));
    let mut provider = use_signal(|| text(&draft.provider));
    let mut rate = use_signal(|| draft.fx_rate.map(|r| r.short()).unwrap_or_default());
    let mut category = use_signal(|| draft.category_id.clone());
    let mut error = use_signal(|| None::<String>);
    let providers = app.read(movements::providers)?;

    let mut save = move || {
        let text = |s: Signal<String>| Some(s.read().trim().to_owned()).filter(|s| !s.is_empty());
        let Some(cents) = parse_amount(&amount.read()) else {
            return error.set(Some("Escribe un monto mayor que cero, como 25.50".into()));
        };
        let Some(date) = day() else {
            return error.set(Some("Elige una fecha".into()));
        };
        let fx_rate = parse_rate(&rate.read()).filter(|_| currency() == Currency::Usd);
        if currency() == Currency::Usd && text(rate).is_some() && fx_rate.is_none() {
            return error.set(Some("Escribe un tipo de cambio válido, como 3.75".into()));
        }
        let fixed = MovementDraft {
            kind: kind(),
            amount: cents,
            currency: currency(),
            date,
            counterparty: text(who),
            note: text(note),
            provider: text(provider),
            category_id: category(),
            fx_rate,
        };
        match app.try_write(|db| {
            proposals::edit(db, &id, fixed)?;
            proposals::approve(db, std::slice::from_ref(&id))
        }) {
            Ok(_) => {
                app.notify("Movimiento agregado");
                onclose.call(());
            }
            Err(e) => error.set(Some(e)),
        }
    };
    rsx! {
        Drawer { title: "Corregir propuesta", onclose,
            form {
                style: "display:contents",
                onsubmit: move |e| {
                    e.prevent_default();
                    save();
                },
                Segmented {
                    label: "Tipo de movimiento",
                    options: vec![(MovementKind::Expense, "Gasto"), (MovementKind::Income, "Ingreso")],
                    value: kind(),
                    onchange: move |k| {
                        kind.set(k);
                        category.set(None);
                    },
                }
                Segmented {
                    label: "Moneda",
                    options: vec![(Currency::Pen, "S/"), (Currency::Usd, "US$")],
                    value: currency(),
                    onchange: move |c| currency.set(c),
                }
                TextField { label: "Monto", value: amount(), oninput: move |v| amount.set(v) }
                DateField { label: "Fecha", value: day(), onchange: move |d| day.set(d) }
                if currency() == Currency::Usd {
                    TextField { label: "Tipo de cambio (S/ por US$)", placeholder: "Usar SUNAT", value: rate(), oninput: move |v| rate.set(v) }
                }
                TextField {
                    label: if kind() == MovementKind::Income { "De quién" } else { "Comercio" },
                    value: who(),
                    oninput: move |v| who.set(v),
                }
                TextField { label: "Descripción", placeholder: "Opcional", value: note(), oninput: move |v| note.set(v) }
                ProviderField { value: provider(), known: providers, onchange: move |v| provider.set(v) }
                div {
                    span { class: "add-movement-drawer__label", "Categoría" }
                    CategoryChips { kind: kind(), value: category(), onpick: move |id| category.set(id) }
                }
                if let Some(e) = error() {
                    p { class: "add-movement-drawer__error", role: "alert", "{e}" }
                }
                div { class: "form__actions",
                    Button { variant: Variant::Secondary, onclick: move |_| onclose.call(()), "Cancelar" }
                    Button { submit: true, "Guardar y aprobar" }
                }
            }
        }
    }
}
