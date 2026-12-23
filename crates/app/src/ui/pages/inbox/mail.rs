//! Buzones conectados: Gmail y Outlook, con la credencial de cada persona.

use crate::jobs::mail;
use crate::ui::kit::{cx, Button, Card, Variant};
use crate::ui::state::{use_app, Route};
use crate::ui::work::use_work;
use caudal_core::dates::{lima_date, lima_time, relative_date};
use caudal_core::services::mailboxes::{self, Mailbox};
use caudal_net::Provider;
use dioxus::prelude::*;

const PROVIDERS: [Provider; 2] = [Provider::Gmail, Provider::Outlook];

#[component]
pub fn Mail() -> Element {
    let app = use_app();
    let work = use_work();
    let list = app.read(mailboxes::list)?;
    let ready = app.read(|db| Ok(PROVIDERS.map(|p| !mail::client_id(db, p).is_empty())))?;
    let connecting = *work.connecting.read();
    let syncing = *work.syncing.read();
    let report = work.report.read().clone();
    rsx! {
        Card { title: "Correo",
            div { class: "gmail__card",
                p { class: "gmail__lead", "Caudal busca los avisos de tus bancos y billeteras. Solo pide permiso para leer, y nada pasa por un servidor nuestro." }
                div { class: "gmail__connection-list",
                    for m in list.iter().cloned() {
                        Connection { key: "{m.id}", mailbox: m }
                    }
                }
                if let Some(p) = connecting {
                    div { class: "gmail__actions",
                        div { class: "assistant__status", role: "status",
                            span { class: "assistant__dots", aria_hidden: "true", i {} i {} i {} }
                            span { "Termina de dar permiso a {p.company()} en tu navegador" }
                        }
                        Button { variant: Variant::Secondary, onclick: move |_| work.cancel_connect(), "Cancelar" }
                    }
                } else {
                    div { class: "gmail__actions",
                        if list.iter().any(|m| !m.needs_reconnect) {
                            Button { loading: syncing.is_some(), onclick: move |_| work.sync(), "Buscar correos nuevos" }
                        }
                        for (p, ready) in PROVIDERS.into_iter().zip(ready) {
                            Button {
                                key: "{p.as_str()}",
                                variant: Variant::Secondary,
                                onclick: move |_| {
                                    if ready {
                                        work.connect(p);
                                    } else {
                                        app.go(Route::Settings);
                                        app.notify(format!("Primero pega aquí tu credencial de {}", p.company()));
                                    }
                                },
                                "Conectar {p.name()}"
                            }
                        }
                    }
                }
                if let Some(p) = syncing {
                    p { class: "gmail__summary-notice", role: "status",
                        if p.total == 0 { "Buscando correos…" } else { "Leyendo correos: {p.done} de {p.total}" }
                    }
                } else if let Some(r) = report {
                    Report { report: r }
                }
            }
        }
    }
}

#[component]
fn Report(report: mail::Report) -> Element {
    let r = report;
    let nothing = r.created == 0 && r.waiting == 0 && r.failed == 0 && r.errors.is_empty();
    rsx! {
        div { class: "gmail__summary-block", role: "status",
            if nothing {
                p { class: "gmail__summary-notice", "Todo al día: no hay nada nuevo." }
            }
            if r.created > 0 {
                p { class: "gmail__summary-created", if r.created == 1 { "Se agregó 1 movimiento" } else { "Se agregaron {r.created} movimientos" } }
            }
            if r.waiting > 0 {
                p { class: "gmail__summary-notice", if r.waiting == 1 { "1 correo quedó para tu agente" } else { "{r.waiting} correos quedaron para tu agente" } }
            }
            if r.failed > 0 {
                p { class: "gmail__summary-alert", if r.failed == 1 { "1 correo no se pudo leer. Está arriba, con el motivo." } else { "{r.failed} correos no se pudieron leer. Están arriba, con el motivo." } }
            }
            if r.truncated {
                p { class: "gmail__summary-notice", "Tu buzón tiene muchísimos correos de bancos: puede faltar lo más antiguo." }
            }
        }
    }
}

#[component]
fn Connection(mailbox: Mailbox) -> Element {
    let app = use_app();
    let work = use_work();
    let m = mailbox;
    let provider = Provider::parse(&m.provider);
    let today = app.read(|db| Ok(db.today()))?;
    let last = m.last_sync_at.map(|t| {
        let time = lima_time(t).map(|h| format!(", {h}")).unwrap_or_default();
        format!("Revisado: {}{time}", relative_date(lima_date(t), today).to_lowercase())
    });
    let (email, copy) = (m.email.clone(), m.clone());
    rsx! {
        div { class: "gmail__connection-row",
            span { class: cx(&[("gmail__dot", true), ("gmail__dot-error", m.needs_reconnect), ("gmail__dot-stale", !m.needs_reconnect && m.last_error.is_some())]), aria_hidden: "true" }
            div { class: "gmail__connection-info",
                span { class: "gmail__connection-email", "{m.email}" }
                span { class: "gmail__connection-meta", "{last.as_deref().unwrap_or(\"Aún no se revisa\")}" }
                if let Some(e) = &m.last_error {
                    span { class: "gmail__connection-error", "{e}" }
                }
                if let Some(p) = provider.filter(|_| m.needs_reconnect) {
                    div { class: "gmail__reconnect-btn",
                        Button { onclick: move |_| work.connect(p), "Volver a conectar" }
                    }
                }
            }
            button {
                r#type: "button",
                class: "gmail__disconnect-btn",
                aria_label: "Desconectar {m.email}",
                onclick: move |_| {
                    let mailbox = copy.clone();
                    app.ask(
                        format!("¿Desconectar {email}?"),
                        "Caudal dejará de leer este correo y borrará el permiso guardado. Tus movimientos se quedan.",
                        "Desconectar",
                        move || {
                            if let Some(Err(e)) = app.peek(|db| Ok(mail::disconnect(db, &mailbox))) {
                                app.error(e);
                            }
                            app.refresh();
                        },
                    );
                },
                "Desconectar"
            }
        }
    }
}
