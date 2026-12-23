//! Lo que el usuario le cuenta a Caudal: qué pagó, su RUC y su suspensión.

use super::{day_month, month_name};
use crate::ui::kit::{parse_amount, Button, DateField, Drawer, TextField, Variant};
use crate::ui::state::use_app;
use caudal_core::services::taxes::{self, MonthTax};
use chrono::{Datelike, NaiveDate};
use dioxus::prelude::*;

/// Marca un mes como pagado, o corrige la marca que ya tenía.
#[component]
pub fn PayDrawer(month: MonthTax, onclose: EventHandler<()>) -> Element {
    let app = use_app();
    let period = month.period;
    let name = month_name(period);
    let marked = month.paid.is_some();
    let mut amount = use_signal(|| month.paid.as_ref().map_or(month.due_pen, |p| p.amount).to_string());
    let mut paid_on = use_signal(|| month.paid.as_ref().map(|p| p.paid_on).or_else(|| app.peek(|db| Ok(db.today()))));
    let mut error = use_signal(|| None::<String>);
    let save = move |e: FormEvent| {
        e.prevent_default();
        let (Some(cents), Some(day)) = (parse_amount(&amount.read()), paid_on()) else {
            return error.set(Some("Revisa el monto (ej. 1013.50) y la fecha de pago".into()));
        };
        match app.try_write(|db| taxes::mark_paid(db, period, Some(cents), Some(day))) {
            Ok(()) => {
                if !marked {
                    app.notify_action(format!("Pago de {name} marcado"), "Deshacer", move || {
                        app.write(|db| taxes::unmark_paid(db, period));
                    });
                }
                onclose.call(());
            }
            Err(e) => error.set(Some(e)),
        }
    };
    let title = if marked { format!("Corregir pago de {name}") } else { format!("Marcar pago de {name}") };
    rsx! {
        Drawer { title, onclose,
            form { class: "taxes__drawer-form", onsubmit: save,
                p { class: "taxes__lead", "Caudal no ve SOL: solo sabe que pagaste lo que tú le marcas. Pon lo que realmente pagaste." }
                TextField { label: "Monto pagado (S/)", autofocus: true, value: amount(), oninput: move |v| amount.set(v) }
                DateField { label: "Fecha de pago", value: paid_on(), onchange: move |d| paid_on.set(d) }
                if let Some(e) = error() {
                    p { class: "taxes__error", role: "alert", "{e}" }
                }
                div { class: "taxes__drawer-actions",
                    Button { submit: true, "Guardar pago" }
                    if marked {
                        Button {
                            variant: Variant::Secondary,
                            onclick: move |_| {
                                app.write(|db| taxes::unmark_paid(db, period));
                                onclose.call(());
                            },
                            "Quitar: no lo pagué"
                        }
                    }
                    Button { variant: Variant::Secondary, onclick: move |_| onclose.call(()), "Cancelar" }
                }
            }
        }
    }
}

/// El RUC da las fechas. Con `ask` se pide de una vez, porque hay algo por pagar.
#[component]
pub fn RucLine(ruc: Option<String>, ask: bool) -> Element {
    let app = use_app();
    let mut editing = use_signal(|| false);
    let mut value = use_signal(String::new);
    let mut error = use_signal(|| None::<String>);
    let has_ruc = ruc.is_some();
    let current = ruc.clone().unwrap_or_default();
    let save = move |e: FormEvent| {
        e.prevent_default();
        match app.try_write(|db| taxes::set_ruc(db, &value.read())) {
            Ok(()) => {
                editing.set(false);
                error.set(None);
            }
            Err(e) => error.set(Some(e)),
        }
    };
    if editing() || ask {
        return rsx! {
            form { class: "taxes__inline-form", onsubmit: save,
                TextField { label: "Tu RUC, para calcular tu fecha de vencimiento", value: value(), error: error(), oninput: move |v| value.set(v) }
                Button { submit: true, "Guardar RUC" }
                if editing() {
                    Button { variant: Variant::Secondary, onclick: move |_| editing.set(false), "Cancelar" }
                }
            }
        };
    }
    rsx! {
        p { class: "taxes__profile-line",
            if let Some(ruc) = ruc { "RUC {ruc}" } else { "Sin RUC: no podemos calcular tus fechas de vencimiento" }
            button {
                r#type: "button",
                class: "taxes__link-button",
                aria_label: if has_ruc { "Cambiar RUC" } else { "Agregar mi RUC" },
                onclick: move |_| {
                    value.set(current.clone());
                    error.set(None);
                    editing.set(true);
                },
                if has_ruc { "Cambiar" } else { "Agregar mi RUC" }
            }
        }
    }
}

/// Suspensión de retenciones y pagos a cuenta (Formulario 1609) de ese año.
#[component]
pub fn SuspensionLine(year: i32, granted_on: Option<NaiveDate>, today: NaiveDate) -> Element {
    let app = use_app();
    let mut editing = use_signal(|| false);
    let mut value = use_signal(|| None::<NaiveDate>);
    let mut error = use_signal(|| None::<String>);
    let save = move |e: FormEvent| {
        e.prevent_default();
        let Some(day) = value().filter(|d| d.year() == year) else {
            return error.set(Some(format!("Elige la fecha de tu constancia, en {year}")));
        };
        match app.try_write(|db| taxes::set_suspension(db, day)) {
            Ok(()) => editing.set(false),
            Err(e) => error.set(Some(e)),
        }
    };
    if editing() {
        return rsx! {
            form { class: "taxes__inline-form", onsubmit: save,
                DateField { label: "Fecha de tu constancia de suspensión de 4ta ({year})", value: value(), onchange: move |d| value.set(d) }
                Button { submit: true, "Guardar" }
                Button { variant: Variant::Secondary, onclick: move |_| editing.set(false), "Cancelar" }
                if let Some(e) = error() {
                    p { class: "taxes__error", role: "alert", "{e}" }
                }
            }
        };
    }
    let text = match granted_on {
        Some(d) => format!("Suspensión de 4ta (Form. 1609) desde el {}", day_month(d, today)),
        None => format!("¿Pediste la suspensión de 4ta (Form. 1609) para {year}?"),
    };
    let edit = if granted_on.is_some() { "Cambiar" } else { "Agregar la fecha" };
    rsx! {
        p { class: "taxes__profile-line",
            "{text}"
            button {
                r#type: "button",
                class: "taxes__link-button",
                aria_label: "{edit} de suspensión",
                onclick: move |_| {
                    value.set(granted_on);
                    error.set(None);
                    editing.set(true);
                },
                "{edit}"
            }
            if granted_on.is_some() {
                button {
                    r#type: "button",
                    class: "taxes__link-button",
                    aria_label: "Quitar suspensión",
                    onclick: move |_| {
                        app.ask(
                            "¿Quitar la suspensión?",
                            format!("Caudal volverá a calcular pagos a cuenta para todos los meses de {year}."),
                            "Quitar",
                            move || { app.write(|db| taxes::clear_suspension(db, year)); },
                        );
                    },
                    "Quitar"
                }
            }
        }
    }
}
