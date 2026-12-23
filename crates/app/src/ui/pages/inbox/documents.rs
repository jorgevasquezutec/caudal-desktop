//! Correos y archivos que ningún lector entiende: los interpreta el agente, si
//! la persona quiere.

use crate::ui::kit::{Button, Card, Drawer, Modal, TextField, Variant};
use crate::ui::pages::assistant::AgentPicker;
use crate::ui::state::{use_app, Route};
use crate::ui::work::{privacy, uncategorized, use_work, Errand};
use caudal_core::dates::{lima_date, relative_date};
use caudal_core::services::documents::{self, Document, DocumentSource, DocumentStatus};
use dioxus::prelude::*;

/// Más no caben cómodamente en pantalla; el agente sí los lee todos.
const SHOWN: usize = 30;

#[component]
pub fn Waiting() -> Element {
    let app = use_app();
    let work = use_work();
    let waiting = app.read(|db| documents::count(db, DocumentStatus::NeedsAgent))?;
    let failed = app.read(|db| documents::list(db, Some(DocumentStatus::Failed), SHOWN))?;
    let pending = app.read(|db| documents::list(db, Some(DocumentStatus::NeedsAgent), SHOWN))?;
    let loose = app.read(uncategorized)?;
    let incomplete = app.read(documents::incomplete)?;
    let running = work.errand.read().clone();
    rsx! {
        if !incomplete.is_empty() {
            Incomplete { documents: incomplete }
        }
        ForAgent { waiting, failed, pending, loose, running }
    }
}

/// Lo que se leyó a medias: se registró lo que se pudo y falta algo.
#[component]
fn Incomplete(documents: Vec<Document>) -> Element {
    let app = use_app();
    rsx! {
        Card { title: "Se leyó a medias",
            ul { class: "inbox__list", aria_label: "Documentos incompletos",
                for d in documents {
                    li { key: "{d.id}", class: "inbox__row",
                        div { class: "inbox__main",
                            span { class: "inbox__title", {d.title()} }
                            span { class: "gmail__connection-error", {d.error.clone().unwrap_or_default()} }
                            Button {
                                variant: Variant::Link,
                                label: "Ya lo completé: {d.title()}",
                                onclick: move |_| { app.write(|db| documents::completed(db, &d.id)); },
                                "Ya lo completé"
                            }
                        }
                    }
                }
            }
        }
    }
}

#[component]
fn ForAgent(waiting: i64, failed: Vec<Document>, pending: Vec<Document>, loose: usize, running: Option<(Errand, String)>) -> Element {
    let app = use_app();
    let work = use_work();
    let mut reading = use_signal(|| None::<String>);
    let mut hiding = use_signal(|| None::<Document>);
    if waiting == 0 && failed.is_empty() && loose == 0 && running.is_none() {
        return rsx! {};
    }
    let agent = work.agent();
    let where_to = agent.as_ref().map(privacy);
    let hidden = (waiting as usize).saturating_sub(pending.len());
    rsx! {
        Card { title: "Para tu agente",
            div { class: "gmail__card",
                if let Some((_, step)) = running {
                    div { class: "gmail__actions",
                        div { class: "assistant__status", role: "status",
                            span { class: "assistant__dots", aria_hidden: "true", i {} i {} i {} }
                            span { "{step}" }
                        }
                        Button { variant: Variant::Secondary, onclick: move |_| work.stop_errand(), "Detener" }
                    }
                } else if agent.is_some() {
                    div { class: "gmail__actions",
                        if waiting > 0 {
                            Button { onclick: move |_| work.run_errand(Errand::Documents), if waiting == 1 { "Interpretar 1 documento" } else { "Interpretar {waiting} documentos" } }
                        }
                        if loose > 0 {
                            Button { variant: Variant::Secondary, onclick: move |_| work.run_errand(Errand::Categories), if loose == 1 { "Proponer 1 categoría" } else { "Proponer {loose} categorías" } }
                        }
                        AgentPicker {}
                    }
                    if let Some(where_to) = where_to {
                        p { class: "gmail__lead", "Lo que tu agente lea {where_to}. Solo deja propuestas para que las apruebes." }
                    }
                } else if let Some(name) = work.missing_agent() {
                    p { class: "gmail__lead", "Elegiste {name} y ahora no responde. Esto espera hasta que vuelva o elijas otro." }
                    Button { variant: Variant::Link, onclick: move |_| app.go(Route::Agents), "Elegir otro agente" }
                } else if work.agents.read().is_some() {
                    p { class: "gmail__lead", "Para interpretar esto hace falta un agente: Claude Code, Codex, Antigravity, Gemini CLI u Ollama." }
                    Button { variant: Variant::Link, onclick: move |_| app.go(Route::Agents), "Ver cómo instalar uno" }
                }
                ul { class: "inbox__list", aria_label: "Documentos por interpretar",
                    for d in failed.into_iter().chain(pending) {
                        Row { key: "{d.id}", document: d, reading, hiding }
                    }
                }
                if hidden > 0 {
                    p { class: "gmail__lead", "Y {hidden} más." }
                }
            }
        }
        if let Some(id) = reading() {
            DocumentText { key: "{id}", id, onclose: move |()| reading.set(None) }
        }
        if let Some(d) = hiding() {
            Hide { key: "{d.id}", document: d, onclose: move |()| hiding.set(None) }
        }
    }
}

#[component]
fn Row(document: Document, reading: Signal<Option<String>>, hiding: Signal<Option<Document>>) -> Element {
    let app = use_app();
    let title = document.title();
    let date = relative_date(lima_date(document.received_at), app.read(|db| Ok(db.today()))?);
    let from = document.sender.clone().unwrap_or_else(|| "Archivo tuyo".into());
    let (read, retry, drop, copy) = (document.id.clone(), document.id.clone(), document.id.clone(), document.clone());
    let (status, before) = (document.status, document.error.clone());
    let failed = status == DocumentStatus::Failed;
    rsx! {
        li { class: "inbox__row",
            div { class: "inbox__main",
                span { class: "inbox__title", "{title}" }
                span { class: "gmail__connection-meta", "{from} · {date}" }
                if let Some(e) = document.error.as_ref().filter(|_| failed) {
                    span { class: "gmail__connection-error", "{e}" }
                }
                if let Some(warning) = document.warning() {
                    span { class: "gmail__connection-error", "{warning}" }
                }
                div { class: "asistente__actions",
                    Button { variant: Variant::Link, label: "Leer {title}", onclick: move |_| reading.set(Some(read.clone())), "Leer" }
                    if failed {
                        Button {
                            variant: Variant::Link,
                            label: "Que mi agente lea {title}",
                            onclick: move |_| { app.write(|db| documents::hand_to_agent(db, &retry)); },
                            "Que lo lea mi agente"
                        }
                    }
                    if document.source == DocumentSource::Email {
                        Button { variant: Variant::Link, label: "No volver a mostrar correos como {title}", onclick: move |_| hiding.set(Some(copy.clone())), "No mostrar más así" }
                    }
                    Button {
                        variant: Variant::DangerLink,
                        label: "Descartar {title}",
                        onclick: move |_| {
                            let (id, error) = (drop.clone(), before.clone());
                            if app.write(|db| documents::set_status(db, &id, DocumentStatus::Ignored, None)).is_some() {
                                app.notify_action("Descartado", "Deshacer", move || {
                                    app.write(|db| documents::set_status(db, &id, status, error.as_deref()));
                                });
                            }
                        },
                        "Descartar"
                    }
                }
            }
        }
    }
}

/// El texto tal como llegó, sin formato ni imágenes remotas.
#[component]
pub fn DocumentText(id: String, onclose: EventHandler<()>) -> Element {
    let app = use_app();
    let d = app.read(|db| documents::get(db, &id))?;
    let original = d.path.as_ref().map(|p| app.data_dir().join(p));
    rsx! {
        Drawer { title: d.title(), wide: true, onclose,
            if let Some(from) = &d.sender {
                p { class: "gmail__lead", "De {from}" }
            }
            if let Some(warning) = d.warning() {
                p { class: "gmail__connection-error", "{warning}" }
            }
            if d.body.trim().is_empty() {
                p { class: "gmail__empty", if d.is_image() { "Es una imagen." } else { "Ya no se guarda su contenido." } }
            } else {
                pre { class: "inbox__text", "{d.body}" }
            }
            if let Some(path) = original {
                Button {
                    variant: Variant::Secondary,
                    onclick: move |_| {
                        if let Err(e) = crate::opener::open(&path) {
                            app.error(format!("No se pudo abrir: {e}"));
                        }
                    },
                    "Abrir el original"
                }
            }
        }
    }
}

#[component]
fn Hide(document: Document, onclose: EventHandler<()>) -> Element {
    let app = use_app();
    let mut subject = use_signal(|| document.subject.clone().unwrap_or_default());
    let mut error = use_signal(|| None::<String>);
    let domain = document.sender.as_deref().and_then(documents::sender_domain).unwrap_or_default();
    let mut save = move || match app.try_write(|db| documents::ignore_like(db, &document.id, &subject.read())) {
        Ok(n) => {
            app.notify(if n == 1 { "Listo: se quitó 1 correo".to_owned() } else { format!("Listo: se quitaron {n} correos") });
            onclose.call(());
        }
        Err(e) => error.set(Some(e)),
    };
    rsx! {
        Modal { title: "No mostrar más correos así", onclose,
            form {
                style: "display:contents",
                onsubmit: move |e| {
                    e.prevent_default();
                    save();
                },
                p { class: "gmail__lead", "Se dejarán de leer los correos de {domain} cuyo asunto contenga este texto." }
                TextField { label: "El asunto contiene", value: subject(), error: error(), oninput: move |v| subject.set(v) }
                div { class: "form__actions",
                    Button { variant: Variant::Secondary, onclick: move |_| onclose.call(()), "Cancelar" }
                    Button { submit: true, "No mostrar más" }
                }
            }
        }
    }
}

/// Lo que se decidió no volver a mostrar.
#[component]
pub fn Ignored() -> Element {
    let app = use_app();
    let rules = app.read(documents::list_ignore_rules)?;
    if rules.is_empty() {
        return rsx! {};
    }
    rsx! {
        Card { title: "Correos que no se muestran",
            ul { class: "gmail__issuer-list",
                for r in rules {
                    li { key: "{r.id}", class: "gmail__issuer-row",
                        span { class: "gmail__connection-meta", "De {r.from_domain}, con «{r.subject_contains}»" }
                        Button {
                            variant: Variant::DangerLink,
                            label: "Volver a mostrar «{r.subject_contains}»",
                            onclick: move |_| { app.write(|db| documents::delete_ignore_rule(db, &r.id)); },
                            "Volver a mostrar"
                        }
                    }
                }
            }
        }
    }
}
