use super::weekday_date;
use crate::ui::kit::{parse_amount, Button, DateField, Drawer, TextField, Variant};
use crate::ui::pickers::ProviderField;
use crate::ui::state::{use_app, App};
use caudal_core::dates::lima_date;
use caudal_core::models::Movement;
use caudal_core::money::{format_money, Cents};
use caudal_core::services::receivables::{self, Receivable, Status};
use caudal_core::services::{attachments, movements};
use chrono::NaiveDate;
use dioxus::prelude::*;

/// Avisa el cobro recién registrado y ofrece deshacerlo. Si se escribió a mano,
/// creó su propio ingreso: deshacer también lo borra.
fn announce(app: App, before: &Receivable, after: &Receivable, by_hand: bool) {
    let known = |id: &str| before.payments.iter().any(|p| p.id == id);
    let Some(payment) = after.payments.iter().find(|p| !known(&p.id)).cloned() else { return };
    let money = |v| format_money(after.currency, v);
    let how = if by_hand { "como ingreso nuevo" } else { "y vinculado al ingreso que ya tenías" };
    let left = match after.status {
        Status::Open => format!("{} aún te debe {}", after.counterparty, money(after.remaining)),
        _ => format!("{} ya te pagó todo", after.counterparty),
    };
    let (id, dir) = (after.id.clone(), app.data_dir());
    app.notify_action(format!("Cobro de {} registrado {how}. {left}.", money(payment.amount)), "Deshacer", move || {
        app.write(|db| {
            receivables::unlink_payment(db, &id, &payment.id)?;
            if by_hand {
                movements::delete(db, &payment.movement_id)?;
                attachments::sweep(db, &dir)?;
            }
            Ok(())
        });
    });
}

/// "Registrar cobro". Los ingresos suelen llegar solos del correo del banco: primero
/// se ofrece vincular el que ya está, y escribir uno nuevo queda para el efectivo.
/// Al revés, la misma plata se contaba dos veces.
#[component]
pub fn PaymentDrawer(receivable: Receivable, onclose: EventHandler<()>) -> Element {
    let app = use_app();
    let r = receivable;
    let today = app.read(|db| Ok(db.today()))?;
    let providers = app.read(movements::providers)?;
    let found = app.read(|db| receivables::candidates(db, &r.id))?;
    let (likely, others): (Vec<Movement>, Vec<Movement>) = found.into_iter().partition(|m| receivables::is_likely(&r, m));
    let mut amount = use_signal(|| r.next_amount.unwrap_or(r.remaining).to_string());
    let mut day = use_signal(|| Some(today));
    let mut provider = use_signal(String::new);
    let mut error = use_signal(|| None::<String>);
    // A mano se esconde tras un enlace solo si hay un ingreso que ofrecer.
    let mut by_hand = use_signal(|| likely.is_empty());
    let mut show_others = use_signal(|| false);

    let before = r.clone();
    let mut submit = move || {
        let Some(cents) = parse_amount(&amount.read()) else {
            return error.set(Some("Escribe un monto mayor que cero, como 25.50".into()));
        };
        let Some(on) = day() else {
            return error.set(Some("Elige la fecha del cobro".into()));
        };
        match app.try_write(|db| receivables::add_payment(db, &before.id, cents, on, Some(&provider.read()))) {
            Ok(after) => {
                announce(app, &before, &after, true);
                onclose.call(());
            }
            Err(e) => error.set(Some(e)),
        }
    };
    let before = r.clone();
    let link = use_callback(move |m: Movement| {
        let applied = m.amount.min(before.remaining);
        match app.try_write(|db| receivables::link_payment(db, &before.id, &m.id, Some(applied))) {
            Ok(after) => {
                announce(app, &before, &after, false);
                onclose.call(());
            }
            Err(e) => error.set(Some(e)),
        }
    });
    let several = match others.len() {
        1 => "1 ingreso".to_owned(),
        n => format!("{n} ingresos"),
    };
    let offered = !likely.is_empty();
    let (money, remaining) = (|v| format_money(r.currency, v), r.remaining);
    rsx! {
        Drawer { title: "Registrar cobro", onclose,
            form {
                style: "display:contents",
                onsubmit: move |e| {
                    e.prevent_default();
                    submit();
                },
                p { class: "por-cobrar__sum", "{r.counterparty} · faltan {money(remaining)}" }
                if offered {
                    Candidates { title: "¿Es este? Ya está en Caudal, sin vincular", items: likely, remaining, today, onpick: link }
                }
                if by_hand() {
                    div { class: if offered { "por-cobrar__manual" } else { "por-cobrar__manual-plain" },
                        if offered {
                            h3 { class: "por-cobrar__pick-title", "Registrarlo a mano" }
                        }
                        TextField { label: "Monto", value: amount(), oninput: move |v| amount.set(v) }
                        DateField { label: "Fecha", value: day(), onchange: move |d| day.set(d) }
                        ProviderField { value: provider(), known: providers, onchange: move |v| provider.set(v) }
                    }
                } else {
                    button {
                        r#type: "button",
                        class: "por-cobrar__link por-cobrar__drawer-link",
                        onclick: move |_| by_hand.set(true),
                        "No está: registrarlo a mano (efectivo, o un banco que no avisa)"
                    }
                }
                if show_others() {
                    Candidates { title: "Otros ingresos de esas fechas, sin vincular", items: others, remaining, today, onpick: link }
                } else if !others.is_empty() {
                    button {
                        r#type: "button",
                        class: "por-cobrar__link por-cobrar__drawer-link",
                        onclick: move |_| show_others.set(true),
                        "¿Llegó con otro nombre? Ver {several} de esas fechas"
                    }
                }
                if let Some(e) = error() {
                    p { class: "por-cobrar__error", role: "alert", "{e}" }
                }
                div { class: "form__actions",
                    Button { variant: Variant::Secondary, onclick: move |_| onclose.call(()), "Cancelar" }
                    if by_hand() {
                        Button { submit: true, "Registrar cobro" }
                    }
                }
            }
        }
    }
}

/// Ingresos ya registrados que pueden ser el cobro.
#[component]
fn Candidates(title: String, items: Vec<Movement>, remaining: Cents, today: NaiveDate, onpick: Callback<Movement>) -> Element {
    rsx! {
        section { class: "por-cobrar__pick-section", aria_label: "{title}",
            h3 { class: "por-cobrar__pick-title", "{title}" }
            ul { class: "por-cobrar__candidates",
                for m in items {
                    {
                        let (day, amount) = (weekday_date(lima_date(m.occurred_at), today), format_money(m.currency, m.amount));
                        let who = m.counterparty.as_deref().or(m.note.as_deref()).unwrap_or("Ingreso");
                        let bank = m.provider.as_ref().map(|p| format!(" · {p}")).unwrap_or_default();
                        let over = if m.amount > remaining { format!(" · se toman {}", format_money(m.currency, remaining)) } else { String::new() };
                        let meta = format!("{day} · {who}{bank}{over}");
                        rsx! {
                            li { key: "{m.id}", class: "por-cobrar__candidate",
                                span { class: "por-cobrar__candidate-info",
                                    span { class: "por-cobrar__candidate-amount", "{amount}" }
                                    span { class: "por-cobrar__candidate-meta", "{meta}" }
                                }
                                Button { variant: Variant::Secondary, onclick: move |_| onpick.call(m.clone()),
                                    "Es este"
                                    span { class: "por-cobrar__sr-only", ": vincular {amount} del {day}" }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}
