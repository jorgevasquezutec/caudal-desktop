//! Comprobantes de un movimiento: la boleta o factura que lo sustenta.

use crate::opener;
use crate::ui::files;
use crate::ui::kit::{Button, Cross, Variant};
use crate::ui::state::use_app;
use caudal_core::services::attachments::{self, Attachment};
use dioxus::prelude::*;

fn size(bytes: i64) -> String {
    match bytes {
        ..1024 => format!("{bytes} B"),
        1024..1_048_576 => format!("{} KB", bytes / 1024),
        _ => format!("{:.1} MB", bytes as f64 / 1_048_576.0),
    }
}

/// `deductible`: es un gasto, y sin comprobante no sustenta una deducción.
#[component]
pub fn Attachments(movement_id: String, deductible: bool) -> Element {
    let app = use_app();
    let items = app.read(|db| attachments::list(db, &movement_id))?;
    let mut error = use_signal(|| None::<String>);
    let open = move |id: &str| {
        let Some(path) = app.peek(|db| attachments::path(db, &app.data_dir(), id)) else { return };
        if let Err(e) = opener::open(path) {
            app.error(format!("No se pudo abrir: {e}"));
        }
    };
    let remove = move |a: &Attachment| {
        let id = a.id.clone();
        app.ask("¿Eliminar este comprobante?", format!("{} se borra para siempre.", a.filename), "Eliminar", move || {
            app.write(|db| attachments::delete(db, &app.data_dir(), &id));
        });
    };
    rsx! {
        div { class: "attachments-section__section",
            span { class: "attachments-section__title", "Comprobantes" }
            if items.is_empty() && deductible {
                p { class: "attachments-section__hint", "Sin comprobante, este gasto no sustenta una deducción ante SUNAT." }
            }
            if !items.is_empty() {
                ul { class: "attachments-section__list",
                    for a in items {
                        li { key: "{a.id}", class: "attachments-section__item",
                            button {
                                r#type: "button",
                                class: "attachments-section__link",
                                aria_label: "Abrir {a.filename}",
                                onclick: {
                                    let id = a.id.clone();
                                    move |_| open(&id)
                                },
                                "{a.filename}"
                            }
                            span { class: "attachments-section__size", "{size(a.size_bytes)}" }
                            button {
                                r#type: "button",
                                class: "attachments-section__remove",
                                aria_label: "Eliminar {a.filename}",
                                onclick: move |_| remove(&a),
                                Cross {}
                            }
                        }
                    }
                }
            }
            Button {
                variant: Variant::Link,
                onclick: move |_| {
                    let id = movement_id.clone();
                    async move {
                        error.set(None);
                        for path in files::pick("Imagen o PDF", &["jpg", "jpeg", "png", "webp", "heic", "pdf"]).await {
                            if let Err(e) = app.try_write(|db| attachments::add_file(db, &app.data_dir(), &id, &path)) {
                                let name = path.file_name().unwrap_or_default().to_string_lossy();
                                error.set(Some(format!("{name}: {e}")));
                            }
                        }
                    }
                },
                "+ Adjuntar comprobante"
            }
            if let Some(e) = error() {
                p { class: "attachments-section__error", role: "alert", "{e}" }
            }
        }
    }
}
