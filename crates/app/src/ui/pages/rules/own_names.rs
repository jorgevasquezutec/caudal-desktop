use super::plural;
use crate::ui::kit::{Button, Card, Choice, FilterSelect, TextField, Variant};
use crate::ui::state::use_app;
use caudal_core::dates::{lima_date, short_date};
use caudal_core::models::ExclusionReason;
use caudal_core::money::format_money;
use caudal_core::services::exclusion::{self, Destinations};
use caudal_core::services::movements;
use caudal_core::text::fold;
use dioxus::prelude::*;

const EXAMPLES: usize = 20;

fn movements_text(n: usize) -> String {
    plural(n, "movimiento", "movimientos")
}

/// Cómo aparece la persona en sus bancos, para que lo que se manda a sí misma
/// no cuente, y a qué banco le llega.
#[component]
pub fn OwnNames() -> Element {
    let app = use_app();
    let mut input = use_signal(String::new);
    let mut error = use_signal(|| None::<String>);
    let names = app.read(exclusion::own_names)?;
    let candidates = app.read(exclusion::own_transfer_candidates)?;
    let origins = app.read(exclusion::origin_providers)?;

    let mut save = move |names: Vec<String>| {
        let result = app.try_write(|db| exclusion::set_own_names(db, &names));
        let ok = result.is_ok();
        error.set(result.err());
        ok
    };
    let current = names.clone();
    let add = move |e: FormEvent| {
        e.prevent_default();
        if input.read().trim().is_empty() {
            return;
        }
        let mut next = current.clone();
        next.push(input());
        if save(next) {
            input.set(String::new());
        }
    };
    let count = candidates.len();
    let total = movements_text(count);
    let ids: Vec<String> = candidates.iter().map(|m| m.id.clone()).collect();
    let apply = move |_| {
        if let Some(n) = app.write(|db| exclusion::exclude(db, &ids, ExclusionReason::OwnTransfer)) {
            let verb = if n == 1 { "figura" } else { "figuran" };
            app.notify(format!("Listo: {} ahora {verb} como «no contar».", movements_text(n)));
        }
    };
    rsx! {
        Card { class: "own-names__card",
            h2 { class: "own-names__card-label", "Tus nombres" }
            p { class: "own-names__dni-hint",
                "Cómo apareces en tus bancos, para no contar las transferencias a tus propias cuentas. Escribe tu nombre como lo ves en un Plin o transferencia (por ejemplo «Ana María Pérez»): usa al menos dos palabras para no confundirte con otra persona."
            }
            if !names.is_empty() {
                div { class: "own-names__name-chips",
                    for name in names.iter().cloned() {
                        {
                            let rest: Vec<String> = names.iter().filter(|n| **n != name).cloned().collect();
                            rsx! {
                                button {
                                    key: "{name}",
                                    r#type: "button",
                                    class: "chip__chip chip__active",
                                    aria_label: "Quitar {name}",
                                    onclick: move |_| { save(rest.clone()); },
                                    "{name}"
                                    span { class: "chip__clear", aria_hidden: true, "✕" }
                                }
                            }
                        }
                    }
                }
            }
            form { class: "own-names__dni-form", onsubmit: add,
                TextField { label: "Agregar un nombre", value: input(), oninput: move |v| input.set(v) }
                Button { submit: true, variant: Variant::Secondary, "Agregar" }
            }
            if let Some(e) = error() {
                p { class: "own-names__error", role: "alert", "{e}" }
            }
            if count > 0 {
                div { class: "own-names__summary-block",
                    p { class: "own-names__summary-notice", "Esto marcará {total} como «no contar»." }
                    ul { class: "own-names__own-examples",
                        for m in candidates.into_iter().take(EXAMPLES) {
                            li { key: "{m.id}",
                                span { "{short_date(lima_date(m.occurred_at))}" }
                                span { "{m.counterparty.clone().unwrap_or_default()}" }
                                span { "{format_money(m.currency, m.amount)}" }
                            }
                        }
                    }
                    if count > EXAMPLES {
                        p { class: "own-names__dni-hint", "y {count - EXAMPLES} más." }
                    }
                    div { Button { onclick: apply, "Aplicar a {total}" } }
                }
            }
            if !origins.is_empty() {
                Banks { origins }
            }
        }
    }
}

/// A qué banco llega lo que sale de cada uno: así se registra también la entrada.
#[component]
fn Banks(origins: Vec<String>) -> Element {
    let app = use_app();
    let saved = app.read(exclusion::destinations)?;
    let mut banks = app.read(movements::providers)?;
    // `None` = sin cambios por guardar.
    let mut draft = use_signal(|| None::<Destinations>);
    let mut error = use_signal(|| None::<String>);
    let current = draft().unwrap_or_else(|| saved.clone());
    let dirty = current != saved;
    for b in current.values() {
        if !banks.contains(b) {
            banks.push(b.clone());
        }
    }
    let input = current.clone();
    let save = move |_| {
        let created = app.try_write(|db| {
            db.tx(|| {
                exclusion::set_destinations(db, &input)?;
                exclusion::create_mirrors(db, None)
            })
        });
        match created {
            Ok(n) => {
                draft.set(None);
                error.set(None);
                app.notify(match n {
                    0 => "Listo: guardé tus bancos.".to_owned(),
                    n => format!("Listo: registré {} en tus otras cuentas.", plural(n, "entrada", "entradas")),
                });
            }
            Err(e) => error.set(Some(e)),
        }
    };
    rsx! {
        div { class: "own-names__summary-block",
            h3 { class: "own-names__card-label", "¿A qué banco te llega lo que te mandas?" }
            p { class: "own-names__dni-hint",
                "Lo que te mandas sale de un banco y entra a otro. Registramos la entrada como «no contabilizado», para que los totales no cambien."
            }
            for origin in origins {
                {
                    let options: Vec<Choice> =
                        banks.iter().filter(|b| fold(b) != fold(&origin)).map(|b| Choice::new(b, b)).collect();
                    let value = current.get(&origin).cloned();
                    let (key, base) = (origin.clone(), current.clone());
                    rsx! {
                        div { key: "{origin}", class: "own-names__dest-row",
                            span { "Desde {origin}, llega a" }
                            FilterSelect {
                                label: origin.clone(),
                                all_label: "Sin definir",
                                value,
                                options,
                                onchange: move |v: Option<String>| {
                                    let mut next = base.clone();
                                    match v {
                                        Some(bank) => next.insert(key.clone(), bank),
                                        None => next.remove(&key),
                                    };
                                    draft.set(Some(next));
                                },
                            }
                        }
                    }
                }
            }
            if let Some(e) = error() {
                p { class: "own-names__error", role: "alert", "{e}" }
            }
            div { Button { disabled: !dirty, onclick: save, "Guardar bancos" } }
        }
    }
}
