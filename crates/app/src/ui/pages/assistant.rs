//! Conversación con el agente de la persona. Solo consulta: no cambia nada.

use crate::ui::kit::{cx, Card, PageHead};
use crate::ui::markdown::Markdown;
use crate::ui::work::{use_work, Found, Message, Work};
use caudal_agents::Agent;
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
    rsx! {
        div { class: "asistente__screen",
            PageHead {
                title: "Asistente IA",
                lead: "Pregúntale a tus cuentas con el agente que ya usas. Lo que consulte se envía a la empresa de ese agente, con tu propia sesión.",
            }
            if work.agents.read().is_none() {
                p { class: "asistente__muted", role: "status", "Buscando tus agentes…" }
            } else if work.agent().is_some() {
                section { class: "card__card asistente__chat", aria_label: "Conversación", Chat {} }
            } else {
                Missing {}
            }
        }
    }
}

/// Ningún agente funciona: cómo conseguir uno.
#[component]
pub fn Missing() -> Element {
    let work = use_work();
    let broken: Vec<Found> = work.agents.read().iter().flatten().filter(|f| f.version.is_none()).cloned().collect();
    rsx! {
        Card { title: "Falta un agente",
            p { class: "asistente__lead",
                "Caudal no trae una IA propia: usa la que ya tienes. Instala uno de estos programas, inicia sesión en él y vuelve a buscar."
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
                        button {
                            r#type: "button",
                            class: "asistente__link",
                            aria_label: "Cómo instalar {agent.name()}",
                            onclick: move |_| { let _ = crate::opener::open(agent.website()); },
                            "Cómo instalarlo"
                        }
                    }
                }
            }
            button { r#type: "button", class: "asistente__link", onclick: move |_| async move { work.look_for_agents().await }, "Buscar otra vez" }
        }
    }
}

/// Con qué agente se conversa, si hay más de uno.
#[component]
pub fn AgentPicker() -> Element {
    let work = use_work();
    let current = work.agent().map(|i| i.agent);
    let working: Vec<Agent> =
        work.agents.read().iter().flatten().filter(|f| f.version.is_some()).map(|f| f.installed.agent).collect();
    let busy = work.thinking.read().is_some() || work.errand.read().is_some();
    let fixed = working.len() < 2 || busy;
    rsx! {
        select {
            class: "assistant__option-select",
            aria_label: "Agente",
            disabled: fixed,
            onchange: move |e| {
                if let Some(agent) = Agent::ALL.into_iter().find(|a| a.binary() == e.value()) {
                    work.choose(agent);
                }
            },
            for agent in working {
                option { key: "{agent.binary()}", value: "{agent.binary()}", selected: Some(agent) == current, "{agent.name()}" }
            }
        }
    }
}

#[component]
fn Chat() -> Element {
    let work = use_work();
    let mut draft = use_signal(String::new);
    let messages = work.chat.read().clone();
    let thinking = work.thinking.read().clone();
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
        div { class: "assistant__option-bar", AgentPicker {} }
        div { class: "assistant__list", id: "conversacion", aria_live: "polite",
            if messages.is_empty() {
                div { class: "assistant__empty",
                    p { "Pregunta lo que quieras sobre tu plata. Solo puedo leer, no cambio nada." }
                    div { class: "assistant__chips",
                        for s in SUGGESTIONS {
                            button { key: "{s}", r#type: "button", class: "assistant__suggestion", onclick: move |_| work.ask(s.into()), "{s}" }
                        }
                    }
                }
            }
            for (i, message) in messages.iter().cloned().enumerate() {
                Bubble { key: "{i}", message, work, can_retry: i == last && thinking.is_none() }
            }
            if let Some(step) = thinking.clone() {
                div { class: "assistant__status", role: "status",
                    span { class: "assistant__dots", aria_hidden: "true", i {} i {} i {} }
                    span { "{step}" }
                }
            }
        }
        div { class: "assistant__composer",
            if !messages.is_empty() {
                button { r#type: "button", class: "assistant__new-chat", onclick: move |_| work.reset_chat(), "Nueva conversación" }
            }
            div { class: "assistant__input-row",
                textarea {
                    class: "assistant__input",
                    rows: 2,
                    maxlength: 2000,
                    autofocus: true,
                    placeholder: "Escribe tu pregunta",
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
                    button { r#type: "button", class: "assistant__stop", onclick: move |_| work.stop_answer(), "Detener" }
                } else {
                    button { r#type: "button", class: "assistant__send", disabled: draft.read().trim().is_empty(), onclick: move |_| send(), "Enviar" }
                }
            }
        }
    }
}

#[component]
fn Bubble(message: Message, work: Work, can_retry: bool) -> Element {
    if message.text.is_empty() {
        return rsx! {};
    }
    if message.mine {
        return rsx! { div { class: "assistant__user-row", div { class: "assistant__user-bubble", "{message.text}" } } };
    }
    rsx! {
        div { class: "assistant__bot-row",
            div { class: cx(&[("assistant__bot-bubble", true), ("assistant__error-bubble", message.error)]),
                if message.error {
                    p { "{message.text}" }
                    if can_retry {
                        button { r#type: "button", class: "assistant__retry", onclick: move |_| work.retry(), "Reintentar" }
                    }
                } else {
                    Markdown { source: message.text }
                }
            }
        }
    }
}
