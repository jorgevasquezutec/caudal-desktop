//! Por cobrar: lo que le deben a la persona, a veces en cuotas. No es un ingreso
//! hasta que se cobra: solo cada cobro suma a los totales y a los apartados.

mod form;
mod payment;

use super::movements::MovementsTabs;
use crate::ui::kit::{cx, Button, DateField, ProgressBar, Variant};
use crate::ui::state::{use_app, Route};
use caudal_core::dates::{day_month, lima_date};
use caudal_core::money::{format_money, Currency};
use caudal_core::services::insights;
use caudal_core::services::receivables::{self, Installment, InstallmentStatus, Receivable, Status};
use chrono::{Datelike, Days, NaiveDate};
use dioxus::prelude::*;

const WEEKDAYS: [&str; 7] = ["lun", "mar", "mié", "jue", "vie", "sáb", "dom"];

/// "vie 4 dic"
fn weekday_date(d: NaiveDate, today: NaiveDate) -> String {
    format!("{} {}", WEEKDAYS[d.weekday().num_days_from_monday() as usize], day_month(d, today))
}

#[component]
pub fn Receivables() -> Element {
    let app = use_app();
    let all = app.read(receivables::list)?;
    let owed = app.read(insights::owed)?;
    let mut adding = use_signal(|| false);
    let mut editing = use_signal(|| None::<Receivable>);
    let mut paying = use_signal(|| None::<Receivable>);
    let (open, done): (Vec<Receivable>, Vec<Receivable>) = all.into_iter().partition(|r| r.status == Status::Open);
    let item = move |r: Receivable| {
        rsx! {
            Item {
                key: "{r.id}",
                receivable: r,
                onpay: move |r| paying.set(Some(r)),
                onedit: move |r| editing.set(Some(r)),
            }
        }
    };
    rsx! {
        div { class: "movements__page",
            div { class: "movements__page-head",
                h1 { "Movimientos" }
                Button { onclick: move |_| adding.set(true), "+ Nuevo por cobrar" }
            }
            MovementsTabs { active: Route::Receivables }
            p { class: "por-cobrar__lead",
                "Lo que te deben y todavía no entró. No cuenta como ingreso hasta que registres el cobro: recién ahí suma a tus totales y a tus apartados."
            }
            if !owed.is_empty() {
                div { class: "por-cobrar__owed",
                    for (currency, value) in owed {
                        p { key: "{currency.code()}", class: "por-cobrar__owed-total",
                            span { "Te deben" }
                            {format_money(currency, value)}
                        }
                    }
                }
            }
            if open.is_empty() {
                p { class: "por-cobrar__status", "Nadie te debe nada por ahora." }
            } else {
                ul { class: "por-cobrar__list", {open.into_iter().map(item)} }
            }
            if !done.is_empty() {
                details { class: "por-cobrar__done",
                    summary { "Cobrados ({done.len()})" }
                    ul { class: "por-cobrar__list", {done.into_iter().map(item)} }
                }
            }
        }
        if let Some(receivable) = paying() {
            payment::PaymentDrawer { key: "{receivable.id}", receivable, onclose: move |_| paying.set(None) }
        }
        if adding() {
            form::ReceivableForm { onclose: move |_| adding.set(false) }
        }
        if let Some(receivable) = editing() {
            form::ReceivableForm { key: "{receivable.id}", editing: receivable, onclose: move |_| editing.set(None) }
        }
    }
}

#[component]
fn Item(receivable: Receivable, onpay: EventHandler<Receivable>, onedit: EventHandler<Receivable>) -> Element {
    let app = use_app();
    let today = app.read(|db| Ok(db.today()))?;
    let mut expanded = use_signal(|| false);
    let r = receivable;
    let money = |v| format_money(r.currency, v);
    let is_open = r.status == Status::Open;
    let headline = if is_open { format!("Faltan {}", money(r.remaining)) } else { money(r.total) };
    let closed = if r.status == Status::Closed { " · cerrado" } else { "" };
    let next = r.next_due_on.zip(r.next_amount).filter(|_| is_open);
    let overdue = next.is_some_and(|(d, _)| d < today);
    // Solo lo que toca cobrar pronto lleva el botón lleno: si todos lo llevan,
    // ninguno destaca.
    let urgent = next.is_some_and(|(d, _)| d <= today + Days::new(7));
    let toggle = if expanded() { "Ocultar detalle" } else { "Detalle" };
    let name = r.counterparty.clone();
    let paid = r.clone();
    rsx! {
        li { class: cx(&[("por-cobrar__card", true), ("por-cobrar__muted", !is_open)]),
            div { class: "por-cobrar__card-top",
                div {
                    p { class: "por-cobrar__who", "{name}" }
                    if let Some(d) = &r.description {
                        p { class: "por-cobrar__desc", "{d}" }
                    }
                }
                span { class: "por-cobrar__remaining", "{headline}" }
            }
            div { class: "por-cobrar__progress",
                p { class: "por-cobrar__progress-text", "{money(r.paid)} de {money(r.total)}{closed}" }
                ProgressBar { value: r.paid.ratio(r.total), label: "Cobrado de {name}" }
            }
            if let Some((due, amount)) = next {
                p { class: cx(&[("por-cobrar__next", true), ("por-cobrar__overdue", overdue)]),
                    "Próximo: {money(amount)} el {weekday_date(due, today)}"
                    if overdue { " · vencido" }
                }
            }
            div { class: "por-cobrar__actions",
                if is_open {
                    Button {
                        variant: if urgent { Variant::Primary } else { Variant::Secondary },
                        onclick: move |_| onpay.call(paid.clone()),
                        "Registrar cobro"
                        span { class: "por-cobrar__sr-only", " de {name}" }
                    }
                }
                button {
                    r#type: "button",
                    class: "por-cobrar__link",
                    aria_expanded: expanded(),
                    aria_label: "{toggle} de {name}",
                    onclick: move |_| expanded.toggle(),
                    "{toggle}"
                }
            }
            if expanded() {
                Detail { receivable: r, today, onedit }
            }
        }
    }
}

#[component]
fn Detail(receivable: Receivable, today: NaiveDate, onedit: EventHandler<Receivable>) -> Element {
    let app = use_app();
    let r = receivable;
    let (edited, id, name) = (r.clone(), r.id.clone(), r.counterparty.clone());
    let (closed, reopened, removed) = (id.clone(), id.clone(), id.clone());
    rsx! {
        div { class: "por-cobrar__detail",
            div {
                p { class: "por-cobrar__detail-title", "Cuotas" }
                ul { class: "por-cobrar__rows",
                    for i in r.installments {
                        InstallmentRow {
                            key: "{i.id}",
                            receivable_id: id.clone(),
                            currency: r.currency,
                            can_change: r.status == Status::Open && i.status != InstallmentStatus::Paid,
                            installment: i,
                            today,
                        }
                    }
                }
            }
            div {
                p { class: "por-cobrar__detail-title", "Cobros" }
                if r.payments.is_empty() {
                    p { class: "por-cobrar__sum", "Todavía no registraste cobros." }
                }
                ul { class: "por-cobrar__rows",
                    for p in r.payments {
                        {
                            let amount = format_money(r.currency, p.amount);
                            let (id, done) = (id.clone(), format!("Desvinculaste el cobro de {amount}. El ingreso sigue en Movimientos"));
                            rsx! {
                                li { key: "{p.id}", class: "por-cobrar__row-pay",
                                    span { "{weekday_date(lima_date(p.occurred_at), today)}" }
                                    span { "{amount}" }
                                    if let Some(bank) = &p.provider {
                                        span { "{bank}" }
                                    }
                                    button {
                                        r#type: "button",
                                        class: "por-cobrar__link",
                                        aria_label: "Desvincular cobro de {amount}",
                                        onclick: move |_| {
                                            if app.write(|db| receivables::unlink_payment(db, &id, &p.id)).is_none() {
                                                return;
                                            }
                                            let (id, movement, amount) = (id.clone(), p.movement_id.clone(), p.amount);
                                            app.notify_action(done.clone(), "Deshacer", move || {
                                                app.write(|db| receivables::link_payment(db, &id, &movement, Some(amount)));
                                            });
                                        },
                                        "Desvincular"
                                    }
                                }
                            }
                        }
                    }
                }
            }
            div { class: "por-cobrar__actions",
                button { r#type: "button", class: "por-cobrar__link", onclick: move |_| onedit.call(edited.clone()), "Editar" }
                if r.status == Status::Open {
                    button {
                        r#type: "button",
                        class: "por-cobrar__link",
                        onclick: move |_| {
                            let id = closed.clone();
                            app.ask(
                                "Ya no me van a pagar",
                                format!("Dejas de contar lo que falta de {name}. Lo que ya cobraste se conserva como ingreso. Si al final te paga, puedes reabrirlo."),
                                "Cerrar",
                                move || { app.write(|db| receivables::set_closed(db, &id, true)); },
                            );
                        },
                        "Ya no me van a pagar"
                    }
                }
                if r.status == Status::Closed {
                    button {
                        r#type: "button",
                        class: "por-cobrar__link",
                        onclick: move |_| { app.write(|db| receivables::set_closed(db, &reopened, false)); },
                        "Reabrir"
                    }
                }
                button {
                    r#type: "button",
                    class: "por-cobrar__danger-link",
                    onclick: move |_| {
                        let id = removed.clone();
                        app.ask(
                            "Eliminar por cobrar",
                            "Se elimina el por cobrar y sus cuotas. Los ingresos que ya cobraste se conservan.",
                            "Eliminar",
                            move || if app.write(|db| receivables::delete(db, &id)).is_some() { app.notify("Por cobrar eliminado") },
                        );
                    },
                    "Eliminar"
                }
            }
        }
    }
}

/// Una cuota, y el campo para anotar la nueva fecha que prometieron.
#[component]
fn InstallmentRow(
    receivable_id: String,
    currency: Currency,
    can_change: bool,
    installment: Installment,
    today: NaiveDate,
) -> Element {
    let app = use_app();
    let i = installment;
    let mut asking = use_signal(|| false);
    let mut date = use_signal(|| None::<NaiveDate>);
    let left = format_money(currency, i.remaining);
    let (label, chip) = match i.status {
        InstallmentStatus::Paid => ("Cobrada".to_owned(), "por-cobrar__chip por-cobrar__chip-cobrada"),
        InstallmentStatus::Partial => (format!("Parcial · faltan {left}"), "por-cobrar__chip por-cobrar__chip-parcial"),
        InstallmentStatus::Overdue => (format!("Vencida · faltan {left}"), "por-cobrar__chip por-cobrar__chip-vencida"),
        InstallmentStatus::Pending => ("Pendiente".to_owned(), "por-cobrar__chip"),
    };
    let save = use_callback(move |date: Option<NaiveDate>| {
        app.write(|db| receivables::set_promised_on(db, &receivable_id, &i.id, date));
        asking.set(false);
    });
    rsx! {
        li {
            div { class: "por-cobrar__row",
                span { "{weekday_date(i.effective_on, today)}" }
                span { class: chip, "{label}" }
                span {
                    {format_money(currency, i.amount)}
                    if i.promised_on.is_some() {
                        " · prometido (era {weekday_date(i.due_on, today)})"
                    }
                    if can_change {
                        " · "
                        button {
                            r#type: "button",
                            class: "por-cobrar__link",
                            aria_label: "Cambiar fecha prometida de la cuota {i.position}",
                            aria_expanded: asking(),
                            onclick: move |_| {
                                date.set(Some(i.effective_on));
                                asking.toggle();
                            },
                            "Cambiar fecha prometida"
                        }
                    }
                }
            }
            if asking() {
                div { class: "por-cobrar__promise-row",
                    DateField { label: "Nueva fecha prometida", value: date(), onchange: move |d| date.set(d) }
                    Button { disabled: date().is_none(), onclick: move |_| save.call(date()), "Guardar fecha" }
                    if i.promised_on.is_some() {
                        Button { variant: Variant::Secondary, onclick: move |_| save.call(None), "Quitar promesa" }
                    }
                    Button { variant: Variant::Secondary, onclick: move |_| asking.set(false), "Cancelar" }
                }
            }
        }
    }
}
