//! Conversación con el agente de la persona: consulta sus cuentas y pide cambios,
//! que aparecen en una tarjeta para confirmarlos.

use crate::ui::kit::{cx, Button, Card, IconButton, ProgressBar, Screen, Variant};
use crate::ui::markdown::Markdown;
use crate::ui::state::use_app;
use crate::ui::work::{privacy, use_work, Found, Message, Voice, Work};
use caudal_agents::Agent;
use caudal_core::services::changes::{self, ChangeStatus, Entry};
use dioxus::prelude::*;

const SUGGESTIONS: [&str; 4] = [
    "¿Cuánto gasté este mes y en qué?",
    "¿Cuánto me falta apartar?",
    "¿Quién me debe y cuánto?",
    "¿En qué gasté más que el mes pasado?",
];

#[component]
pub fn Assistant() -> Element {
    let work = use_work();
    let ready = work.agent().is_some();
    rsx! {
        Screen {
            title: "Asistente IA",
            flush: ready,
            narrow: !ready,
            tools: rsx! {
                if ready {
                    AgentPicker {}
                }
            },
            actions: rsx! {
                if ready && !work.chat.read().is_empty() {
                    Button { variant: Variant::Secondary, onclick: move |_| work.reset_chat(), "Nueva conversación" }
                }
            },
            if work.agents.read().is_none() {
                p { class: "asistente__muted", role: "status", "Buscando tus agentes…" }
            } else if ready {
                section { class: "asistente__chat", aria_label: "Conversación", Chat {} }
            } else {
                Missing {}
            }
        }
    }
}

const MICROPHONE: &str = "M10 2.5a2.5 2.5 0 0 1 2.5 2.5v4.5a2.5 2.5 0 0 1-5 0V5A2.5 2.5 0 0 1 10 2.5zM4.5 9.5a5.5 5.5 0 0 0 11 0M10 15v2.5";

/// Ningún agente funciona: cómo conseguir uno.
#[component]
pub fn Missing() -> Element {
    let work = use_work();
    let broken: Vec<Found> = work.agents.read().iter().flatten().filter(|f| f.version.is_none()).cloned().collect();
    let others = work.working();
    if let Some(name) = work.missing_agent().filter(|_| !others.is_empty()) {
        return rsx! {
            Card { title: "Tu agente no está disponible",
                p { class: "asistente__lead",
                    "Elegiste {name} y ahora no responde. Caudal no lo cambia por otro sin preguntarte, porque lo que lee un agente puede irse a la empresa que lo opera. Ábrelo y búscalo otra vez, o elige otro:"
                }
                ul { class: "asistente__list",
                    for agent in others {
                        Other { key: "{agent.key()}", agent_key: agent.key(), name: agent.label(), where_to: privacy(&agent) }
                    }
                }
                Button { variant: Variant::Link, onclick: move |_| async move { work.look_for_agents().await }, "Buscar otra vez" }
            }
        };
    }
    rsx! {
        Card { title: "Falta un agente",
            p { class: "asistente__lead",
                "Caudal no trae una IA propia: usa la que ya tienes. Instala uno de estos programas, inicia sesión en él y vuelve a buscar. Con Ollama no hace falta sesión: descarga un modelo que use herramientas y todo ocurre en tu computadora."
            }
            ul { class: "asistente__list",
                for agent in Agent::ALL {
                    li { class: "asistente__row", key: "{agent.name()}",
                        div { class: "asistente__row-main",
                            strong { "{agent.name()}" }
                            if broken.iter().any(|f| f.installed.agent == agent) {
                                p { class: "asistente__key-error", "Está instalado, pero no arranca. Ábrelo en una terminal para ver por qué." }
                            }
                        }
                        Button {
                            variant: Variant::Link,
                            label: "Cómo instalar {agent.name()}",
                            onclick: move |_| { let _ = crate::opener::open(agent.website()); },
                            "Cómo instalarlo"
                        }
                    }
                }
            }
            Button { variant: Variant::Link, onclick: move |_| async move { work.look_for_agents().await }, "Buscar otra vez" }
        }
    }
}

#[component]
fn Other(agent_key: String, name: String, where_to: String) -> Element {
    let work = use_work();
    rsx! {
        li { class: "asistente__row",
            div { class: "asistente__row-main",
                strong { "{name}" }
                p { class: "asistente__muted", "Lo que lea {where_to}." }
            }
            Button { variant: Variant::Secondary, onclick: move |_| work.choose(&agent_key), "Usar {name}" }
        }
    }
}

/// Con qué agente se conversa, si hay más de uno.
#[component]
pub fn AgentPicker() -> Element {
    let work = use_work();
    let current = work.agent();
    let working = work.working();
    let busy = work.thinking.read().is_some() || work.errand.read().is_some();
    let fixed = working.len() < 2 || busy;
    rsx! {
        select {
            class: "assistant__option-select",
            aria_label: "Agente",
            disabled: fixed,
            onchange: move |e| work.choose(&e.value()),
            for agent in working {
                option { key: "{agent.key()}", value: "{agent.key()}", selected: Some(&agent) == current.as_ref(), "{agent.label()}" }
            }
        }
    }
}

#[component]
fn Chat() -> Element {
    let work = use_work();
    let mut draft = work.draft;
    use_drop(move || work.leave_talk());
    let messages = work.chat.read().clone();
    let thinking = work.thinking.read().clone();
    let voice = *work.voice.read();
    let last = messages.len().saturating_sub(1);
    let mut send = move || {
        if work.thinking.peek().is_none() && !draft.peek().trim().is_empty() {
            work.ask(draft.take());
        }
    };
    // La conversación sigue a lo último que se escribe.
    use_effect(move || {
        let _ = (work.chat.read(), work.thinking.read());
        document::eval("const l = document.getElementById('conversacion'); if (l) l.scrollTop = l.scrollHeight;");
    });
    rsx! {
        div { class: "assistant__list", id: "conversacion", aria_live: "polite",
            if messages.is_empty() {
                div { class: "assistant__empty",
                    h2 { class: "assistant__empty-title", "Pregúntale a tus cuentas o pídele cambios" }
                    p { "Pregunta lo que quieras sobre tu plata, o pide un cambio: «gasté 25 soles en taxi», «elimina el pago de ayer en la farmacia». Antes de hacerlo te lo muestro para que lo confirmes." }
                    div { class: "assistant__chips",
                        for s in SUGGESTIONS {
                            button { key: "{s}", r#type: "button", class: "assistant__suggestion", onclick: move |_| work.ask(s.into()), "{s}" }
                        }
                    }
                }
            }
            for (i, message) in messages.iter().cloned().enumerate() {
                Bubble { key: "{i}", message, work, last: i == last, busy: thinking.is_some() }
            }
            if let Some(step) = thinking.clone() {
                div { class: "assistant__status", role: "status",
                    span { class: "assistant__dots", aria_hidden: "true", i {} i {} i {} }
                    span { "{step}" }
                }
            }
        }
        div { class: "assistant__composer",
            if voice == Voice::Off {
                div { class: "assistant__input-row",
                    textarea {
                        class: "assistant__input",
                        rows: 2,
                        maxlength: 2000,
                        autofocus: true,
                        placeholder: "Pregunta algo o pide un cambio",
                        aria_label: "Tu pregunta",
                        value: "{draft}",
                        oninput: move |e| draft.set(e.value()),
                        onkeydown: move |e| {
                            // Enter que confirma un acento o sugerencia no envía.
                            if e.key() == Key::Enter && !e.modifiers().shift() && !e.is_composing() {
                                e.prevent_default();
                                send();
                            }
                        },
                    }
                    if thinking.is_some() {
                        Button { variant: Variant::Secondary, onclick: move |_| work.stop_answer(), "Detener" }
                    } else {
                        IconButton { label: "Hablar", d: MICROPHONE, onclick: move |()| work.talk() }
                        Button { disabled: draft.read().trim().is_empty(), onclick: move |_| send(), "Enviar" }
                    }
                }
            } else {
                Talking { voice, work }
            }
            if let Some(done) = *work.voice_download.read() {
                VoiceDownload { done, work }
            }
            if let Some(agent) = work.agent() {
                p { class: "assistant__fine-print",
                    "Lo que consulte {privacy(&agent)}."
                    if let Some(warning) = agent.warning() {
                        " {warning}"
                    }
                }
            }
        }
    }
}

/// En lugar de la caja de texto mientras se habla.
#[component]
fn Talking(voice: Voice, work: Work) -> Element {
    let cancel = move |_| work.stop_talking();
    if voice == Voice::Missing {
        let size = caudal_voice::MODEL_BYTES / 1_000_000;
        return rsx! {
            div { class: "assistant__voice-offer",
                p { "Para escribir lo que dices, Caudal necesita bajar un modelo una sola vez ({size} MB). Funciona en tu computadora: tu voz no se envía a nadie ni se guarda." }
                div { class: "changes__actions",
                    Button { variant: Variant::Secondary, onclick: cancel, "Ahora no" }
                    Button { onclick: move |_| work.download_voice(), "Bajar" }
                }
            }
        };
    }
    let (label, clock, level) = match voice {
        Voice::Listening { seconds, level } => ("Te escucho…", format!("{}:{:02}", seconds / 60, seconds % 60), level),
        Voice::Writing => ("Escribiendo lo que dijiste…", String::new(), 0.0),
        _ => ("Encendiendo el micrófono…", String::new(), 0.0),
    };
    rsx! {
        div {
            class: "assistant__input-row assistant__voice",
            onkeydown: move |e| {
                if e.key() == Key::Escape {
                    work.stop_talking();
                }
            },
            span { class: "assistant__meter", aria_hidden: "true", style: "transform:scaleX({level:.2})" }
            span { role: "status", "{label}" }
            span { class: "assistant__clock", role: "timer", "{clock}" }
            Button { variant: Variant::Secondary, onclick: cancel, "Cancelar" }
            if matches!(voice, Voice::Listening { .. }) {
                button {
                    r#type: "button",
                    class: "button__btn button__primary",
                    onmounted: move |e| async move { let _ = e.set_focus(true).await; },
                    onclick: move |_| work.finish_talking(),
                    "Listo"
                }
            }
        }
    }
}

/// El modelo que escribe lo dicho, mientras baja.
#[component]
pub fn VoiceDownload(done: f32, work: Work) -> Element {
    rsx! {
        div { class: "assistant__voice-offer",
            ProgressBar { value: f64::from(done), label: format!("Bajando el modelo de voz… {:.0}%", done * 100.0) }
            Button { variant: Variant::Link, onclick: move |_| work.stop_download(), "Cancelar la descarga" }
        }
    }
}

#[component]
fn Bubble(message: Message, work: Work, last: bool, busy: bool) -> Element {
    // Mientras responde todavía puede retirar o agregar cambios.
    let turn = message.turn.clone().filter(|_| !(last && busy));
    let changes = rsx! {
        if let Some(turn) = turn {
            Changes { turn, work }
        }
    };
    if message.text.is_empty() {
        return changes;
    }
    if message.mine {
        return rsx! { div { class: "assistant__user-row", div { class: "assistant__user-bubble", "{message.text}" } } };
    }
    rsx! {
        div { class: "assistant__bot-row",
            div { class: cx(&[("assistant__bot-bubble", true), ("assistant__error-bubble", message.error)]),
                if message.error {
                    p { "{message.text}" }
                    if last && !busy {
                        Button { variant: Variant::Link, onclick: move |_| work.retry(), "Reintentar" }
                    }
                } else {
                    Markdown { source: message.text }
                }
            }
        }
        {changes}
    }
}

/// Lo que se pidió en una respuesta, y en qué quedó.
#[component]
fn Changes(turn: String, work: Work) -> Element {
    let app = use_app();
    let mut list = app.read(|db| changes::of_turn(db, &turn))?;
    if list.is_empty() {
        return rsx! {};
    }
    // Lo que se quitó no estorba; si se quitó todo, se dice.
    list.retain(|e| e.status != ChangeStatus::Canceled);
    let has = |status| list.iter().any(|e| e.status == status);
    let (pending, done) = (has(ChangeStatus::Pending), has(ChangeStatus::Done));
    let state = if pending {
        "Por confirmar"
    } else if done {
        "Hecho"
    } else if list.is_empty() {
        "Cancelado: no se hizo ningún cambio"
    } else {
        "Deshecho: quedó como estaba"
    };
    let waiting = list.iter().filter(|e| e.status == ChangeStatus::Pending).count();
    let careful = list.iter().any(|e| e.effect.careful);
    let (confirm, cancel, undo) = (turn.clone(), turn.clone(), turn.clone());
    for i in 0..list.len() {
        if let Some(title) = changes::twin(&list, &list[i]).map(|t| t.effect.title.clone()) {
            let text = format!("Se parece a otro de esta lista: {title}. Si es una corrección, quita el que sobra.");
            list[i].effect.warning.get_or_insert(text);
        }
    }
    rsx! {
        section { class: cx(&[("changes__card", true), ("changes__card-pending", pending)]), aria_label: "{state}",
            p { class: "changes__state", role: "status", "{state}" }
            ul { class: "changes__list",
                for e in list {
                    Change { key: "{e.id}", entry: e, turn: turn.clone(), work, can_remove: waiting > 1 }
                }
            }
            if pending {
                div { class: "changes__actions",
                    Button { variant: Variant::Secondary, onclick: move |_| work.cancel_changes(&cancel, None), "Cancelar" }
                    Button {
                        variant: if careful { Variant::Danger } else { Variant::Primary },
                        onclick: move |_| { work.confirm_changes(&confirm); },
                        if waiting > 1 { "Confirmar los {waiting}" } else { "Confirmar" }
                    }
                }
            } else if done {
                Button { variant: Variant::Link, onclick: move |_| { work.undo_changes(&undo); }, "Deshacer" }
            }
        }
    }
}

#[component]
fn Change(entry: Entry, turn: String, work: Work, can_remove: bool) -> Element {
    let effect = entry.effect;
    let id = entry.id;
    let title = effect.title.clone();
    rsx! {
        li { class: "changes__item",
            div { class: "changes__head",
                strong { "{effect.title}" }
                if can_remove && entry.status == ChangeStatus::Pending {
                    Button {
                        variant: Variant::Link,
                        label: "Quitar: {title}",
                        onclick: move |_| work.cancel_changes(&turn, Some(&id)),
                        "Quitar"
                    }
                }
            }
            for line in effect.lines {
                p { class: "changes__line", "{line}" }
            }
            if let Some(warning) = effect.warning.filter(|_| entry.status == ChangeStatus::Pending) {
                p { class: "changes__warning", "{warning}" }
            }
        }
    }
}
