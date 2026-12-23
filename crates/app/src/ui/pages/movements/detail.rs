use super::attachments::Attachments;
use super::recategorize;
use super::table::title_of;
use crate::ui::kit::{parse_amount, parse_rate, Button, DateField, Drawer, TextField, Variant};
use crate::ui::pickers::{CategoryChips, ProviderField, RuleOffer, TagPicker};
use crate::ui::state::{use_app, Route};
use caudal_core::dates::{lima_date, lima_time};
use caudal_core::models::{Movement, MovementKind};
use caudal_core::money::{format_money, Currency};
use caudal_core::services::movements::{self, Patch};
use caudal_core::services::{attachments, changes, receivables};
use chrono::NaiveDate;
use dioxus::prelude::*;

/// Ver y corregir un movimiento. Categoría, etiquetas y "no contabilizar" se
/// guardan al tocarlas; el resto, con el botón.
#[component]
pub fn MovementDetail(movement: Movement, offer: Signal<Option<RuleOffer>>, onclose: EventHandler<()>) -> Element {
    let app = use_app();
    let m = movement;
    let mut amount = use_signal(|| m.amount.to_string());
    let mut day = use_signal(|| Some(lima_date(m.occurred_at)));
    let mut who = use_signal(|| m.counterparty.clone().unwrap_or_default());
    let mut note = use_signal(|| m.note.clone().unwrap_or_default());
    let mut provider = use_signal(|| m.provider.clone().unwrap_or_default());
    let mut rate = use_signal(|| m.fx_rate.map(|r| r.short()).unwrap_or_default());
    let mut error = use_signal(|| None::<String>);
    let providers = app.read(movements::providers)?;

    let sign = if m.kind == MovementKind::Expense { "-" } else { "+" };
    let title = title_of(&m);
    let time = lima_time(m.occurred_at);
    let tag_ids: Vec<String> = m.tags.iter().map(|t| t.id.clone()).collect();

    let original = m.clone();
    let save = move |_| {
        let text = |s: Signal<String>| Some(s.read().trim().to_owned()).filter(|s| !s.is_empty());
        let Some(cents) = parse_amount(&amount.read()) else {
            return error.set(Some("Escribe un monto mayor que cero, como 25.50".into()));
        };
        let Some(on) = day() else {
            return error.set(Some("Elige una fecha".into()));
        };
        let new_rate = parse_rate(&rate.read());
        if text(rate).is_some() && new_rate.is_none() {
            return error.set(Some("Escribe un tipo de cambio válido, como 3.75".into()));
        }
        // Mover el día conserva la hora que vino del banco.
        let days = on.signed_duration_since(lima_date(original.occurred_at));
        let patch = Patch {
            amount: Some(cents),
            occurred_at: (!days.is_zero()).then(|| original.occurred_at + days),
            counterparty: Some(text(who)),
            note: Some(text(note)),
            provider: Some(text(provider)),
            fx_rate: new_rate.filter(|r| Some(*r) != original.fx_rate),
            ..Default::default()
        };
        match app.try_write(|db| movements::update(db, &original.id, patch)) {
            Ok(_) => {
                app.notify("Cambios guardados");
                onclose.call(());
            }
            Err(e) => error.set(Some(e)),
        }
    };

    let (pick, tagged, toggled, removed) = (m.clone(), m.id.clone(), m.id.clone(), m.id.clone());
    let question = format!(
        "{title} · {}. Se borra para siempre y no se puede deshacer. Si solo no quieres que sume, usa «No contabilizar».",
        format_money(m.currency, m.amount)
    );
    rsx! {
        Drawer { title: "Editar movimiento", onclose,
            div { class: "recategorize-drawer__summary",
                span { class: "recategorize-drawer__merchant", "{title}" }
                span { class: "recategorize-drawer__amount", "{sign}{format_money(m.currency, m.amount)}" }
            }
            div {
                span { class: "recategorize-drawer__label", "Categoría" }
                span { class: "recategorize-drawer__hint", "Se guarda al tocarla." }
                CategoryChips { kind: m.kind, value: m.category_id.clone(), onpick: move |id| recategorize(app, &pick, id, offer) }
            }
            div {
                span { class: "recategorize-drawer__label", "Etiquetas" }
                span { class: "recategorize-drawer__hint", "Se guardan al tocarlas. No cambian la categoría." }
                TagPicker {
                    selected: tag_ids,
                    onchange: move |ids| {
                        app.write(|db| movements::update(db, &tagged, Patch { tag_ids: Some(ids), ..Default::default() }));
                    },
                }
            }
            div { class: "recategorize-drawer__edit-row",
                TextField { label: "Monto", value: amount(), oninput: move |v| amount.set(v) }
                div {
                    DateField { label: "Fecha", value: day(), onchange: move |d| day.set(d) }
                    if let Some(t) = time {
                        span { class: "recategorize-drawer__time-hint", "Hora: {t}" }
                    }
                }
            }
            if m.currency == Currency::Usd {
                TextField { label: "Tipo de cambio (S/ por US$)", placeholder: "Usar SUNAT", value: rate(), oninput: move |v| rate.set(v) }
            }
            TextField {
                label: if m.kind == MovementKind::Income { "De quién" } else { "Comercio" },
                value: who(),
                oninput: move |v| who.set(v),
            }
            TextField { label: "Descripción", placeholder: "Opcional", value: note(), oninput: move |v| note.set(v) }
            ProviderField { value: provider(), known: providers, onchange: move |v| provider.set(v) }
            if let Some(e) = error() {
                p { class: "recategorize-drawer__edit-error", role: "alert", "{e}" }
            }
            Button { onclick: save, "Guardar cambios" }
            label { class: "recategorize-drawer__exclude-row",
                input {
                    r#type: "checkbox",
                    class: "recategorize-drawer__exclude-checkbox",
                    aria_label: "No contabilizar en reportes",
                    checked: m.excluded,
                    onchange: move |e| {
                        let patch = Patch { excluded: Some(e.checked()), ..Default::default() };
                        app.write(|db| movements::update(db, &toggled, patch));
                    },
                }
                span {
                    span { class: "recategorize-drawer__exclude-title", "No contabilizar en reportes" }
                    span { class: "recategorize-drawer__exclude-hint",
                        "Para plata que no entra ni sale de verdad: un Yape o Plin a ti mismo, o un pase entre tus propias cuentas. Sigue en la lista, pero no suma al resumen ni a las tendencias."
                    }
                }
            }
            if m.kind == MovementKind::Income {
                NotPaidYet { movement_id: m.id.clone(), onclose }
            }
            Attachments { movement_id: m.id.clone(), deductible: m.kind == MovementKind::Expense }
            button {
                r#type: "button",
                class: "recategorize-drawer__delete-link",
                onclick: move |_| {
                    let id = removed.clone();
                    app.ask("¿Eliminar este movimiento?", question.clone(), "Eliminar", move || {
                        let deleted = app.write(|db| {
                            let (_, undo) = changes::undoable(db, || movements::delete(db, &id))?;
                            attachments::sweep(db, &app.data_dir())?;
                            Ok(undo)
                        });
                        if let Some(undo) = deleted {
                            onclose.call(());
                            app.notify_action("Movimiento eliminado", "Deshacer", move || {
                                app.write(|db| undo.apply(db));
                            });
                        }
                    });
                },
                "Eliminar este movimiento"
            }
        }
    }
}

/// "Aún no me pagan": el ingreso pasa a Por cobrar y deja de contar.
#[component]
fn NotPaidYet(movement_id: String, onclose: EventHandler<()>) -> Element {
    let app = use_app();
    let mut asking = use_signal(|| false);
    let mut due_on = use_signal(|| None::<NaiveDate>);
    let mut error = use_signal(|| None::<String>);
    let has_files = !app.read(|db| attachments::list(db, &movement_id))?.is_empty();
    if !asking() {
        return rsx! {
            div { class: "recategorize-drawer__receivable-block",
                button {
                    r#type: "button",
                    class: "recategorize-drawer__receivable-link",
                    onclick: move |_| {
                        due_on.set(app.peek(|db| Ok(db.today())));
                        asking.set(true);
                    },
                    "Aún no me pagan → pasar a Por cobrar"
                }
            }
        };
    }
    let convert = move |_| {
        let Some(on) = due_on() else { return };
        let moved = app.try_write(|db| {
            receivables::from_movement(db, &movement_id, on)?;
            attachments::sweep(db, &app.data_dir())
        });
        match moved {
            Ok(_) => {
                app.notify_action("El ingreso pasó a Por cobrar", "Ver", move || app.go(Route::Receivables));
                onclose.call(());
            }
            Err(e) => error.set(Some(e)),
        }
    };
    rsx! {
        div { class: "recategorize-drawer__receivable-block",
            span { class: "recategorize-drawer__hint",
                "Este ingreso deja de contar hasta que registres el cobro."
                if has_files { " Sus comprobantes se quitan y se borran a los 30 días." }
            }
            DateField { label: "¿Cuándo te pagan?", value: due_on(), onchange: move |d| due_on.set(d) }
            if let Some(e) = error() {
                p { class: "recategorize-drawer__edit-error", role: "alert", "{e}" }
            }
            div { class: "recategorize-drawer__receivable-actions",
                Button { variant: Variant::Secondary, onclick: move |_| asking.set(false), "Cancelar" }
                Button { disabled: due_on().is_none(), onclick: convert, "Pasar a Por cobrar" }
            }
        }
    }
}
