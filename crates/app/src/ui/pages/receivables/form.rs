use crate::ui::kit::{parse_amount, use_uid, Button, DateField, Drawer, Segmented, TextField, Variant};
use crate::ui::pickers::CategoryChips;
use crate::ui::state::use_app;
use caudal_core::models::MovementKind;
use caudal_core::money::{format_money, Cents, Currency};
use caudal_core::services::receivables::{self, Input, Receivable};
use caudal_core::text::clean;
use chrono::NaiveDate;
use dioxus::prelude::*;
use std::collections::BTreeSet;

#[derive(Clone, PartialEq)]
struct Row {
    key: usize,
    due_on: Option<NaiveDate>,
    amount: String,
}

fn push_row(rows: &mut Vec<Row>) {
    let key = rows.iter().map(|r| r.key + 1).max().unwrap_or(0);
    rows.push(Row { key, due_on: None, amount: String::new() });
}

/// Alta o edición: quién debe, por qué, y en una o varias cuotas.
#[component]
pub fn ReceivableForm(#[props(default)] editing: Option<Receivable>, onclose: EventHandler<()>) -> Element {
    let app = use_app();
    let before = editing;
    let today = app.read(|db| Ok(db.today()))?;
    let debtors: BTreeSet<String> = app.read(receivables::list)?.into_iter().map(|r| r.counterparty).collect();
    let list = use_uid("deudores");
    let who_id = use_uid("quien");
    let mut who = use_signal(|| before.as_ref().map(|r| r.counterparty.clone()).unwrap_or_default());
    let mut description = use_signal(|| before.as_ref().and_then(|r| r.description.clone()).unwrap_or_default());
    let mut currency = use_signal(|| before.as_ref().map_or(Currency::Pen, |r| r.currency));
    let mut category = use_signal(|| before.as_ref().and_then(|r| r.category_id.clone()));
    // Un solo pago es una fila; "Dividir en cuotas" deja agregar más.
    let mut rows = use_signal(|| match &before {
        Some(r) => r
            .installments
            .iter()
            .enumerate()
            .map(|(key, i)| Row { key, due_on: Some(i.due_on), amount: i.amount.to_string() })
            .collect(),
        None => vec![Row { key: 0, due_on: Some(today), amount: String::new() }],
    });
    let mut split = use_signal(|| rows.peek().len() > 1);
    let mut error = use_signal(|| None::<String>);

    let sum: Cents = rows.read().iter().filter_map(|r| parse_amount(&r.amount)).sum();
    let is_new = before.is_none();
    let id = before.map(|r| r.id);
    let mut submit = move || {
        if who.read().trim().is_empty() {
            return error.set(Some("Escribe quién te debe".into()));
        }
        let installments: Option<Vec<(NaiveDate, Cents)>> =
            rows.read().iter().map(|r| r.due_on.zip(parse_amount(&r.amount))).collect();
        let Some(installments) = installments else {
            let text = if split() { "Cada cuota necesita un monto y una fecha" } else { "Indica el monto total y la fecha en que te pagan" };
            return error.set(Some(text.into()));
        };
        let input = Input {
            description: clean(Some(&description.read())),
            currency: currency(),
            category_id: category(),
            ..Input::new(who(), installments)
        };
        let saved = app.try_write(|db| match &id {
            Some(id) => receivables::update(db, id, &input),
            None => receivables::create(db, &input),
        });
        match saved {
            Ok(_) => {
                app.notify("Por cobrar guardado");
                onclose.call(());
            }
            Err(e) => error.set(Some(e)),
        }
    };
    let mut set_amount = move |i: usize, v: String| if let Some(r) = rows.write().get_mut(i) { r.amount = v };
    let mut set_date = move |i: usize, d: Option<NaiveDate>| if let Some(r) = rows.write().get_mut(i) { r.due_on = d };
    rsx! {
        Drawer { title: if is_new { "Nuevo por cobrar" } else { "Editar por cobrar" }, onclose,
            form {
                style: "display:contents",
                onsubmit: move |e| {
                    e.prevent_default();
                    submit();
                },
                div { class: "text-field__group",
                    label { class: "text-field__label", r#for: "{who_id}", "¿Quién te debe?" }
                    input {
                        id: "{who_id}",
                        class: "text-field__field",
                        list: "{list}",
                        autocomplete: "off",
                        autofocus: true,
                        value: "{who}",
                        oninput: move |e| who.set(e.value()),
                    }
                    datalist { id: "{list}",
                        for name in debtors { option { key: "{name}", value: "{name}" } }
                    }
                }
                TextField { label: "Descripción", placeholder: "Opcional", value: description(), oninput: move |v| description.set(v) }
                Segmented {
                    label: "Moneda",
                    options: vec![(Currency::Pen, "S/"), (Currency::Usd, "US$")],
                    value: currency(),
                    onchange: move |c| currency.set(c),
                }
                div {
                    span { class: "por-cobrar__label", "Categoría con la que se registran los cobros" }
                    CategoryChips { kind: MovementKind::Income, value: category(), onpick: move |id| category.set(id) }
                }
                if split() {
                    div { class: "por-cobrar__installments",
                        span { class: "por-cobrar__label", "Cuotas" }
                        for (i, r) in rows().into_iter().enumerate() {
                            div { key: "{r.key}", class: "por-cobrar__inst-row",
                                TextField { label: "Monto cuota {i + 1}", placeholder: "0.00", value: r.amount, oninput: move |v| set_amount(i, v) }
                                DateField { label: "Fecha cuota {i + 1}", value: r.due_on, onchange: move |d| set_date(i, d) }
                                button {
                                    r#type: "button",
                                    class: "por-cobrar__danger-link",
                                    aria_label: "Quitar cuota {i + 1}",
                                    disabled: rows.read().len() == 1,
                                    onclick: move |_| { rows.write().remove(i); },
                                    "✕"
                                }
                            }
                        }
                        button { r#type: "button", class: "por-cobrar__link", onclick: move |_| push_row(&mut rows.write()), "+ Agregar cuota" }
                        p { class: "por-cobrar__sum", "Monto total: {format_money(currency(), sum)}" }
                        button {
                            r#type: "button",
                            class: "por-cobrar__link",
                            onclick: move |_| {
                                let mut rows = rows.write();
                                rows.truncate(1);
                                rows[0].amount = if sum.is_positive() { sum.to_string() } else { String::new() };
                                split.set(false);
                            },
                            "Un solo pago"
                        }
                    }
                } else {
                    TextField { label: "Monto total", placeholder: "0.00", value: rows.read()[0].amount.clone(), oninput: move |v| set_amount(0, v) }
                    DateField { label: "Fecha en que te pagan", value: rows.read()[0].due_on, onchange: move |d| set_date(0, d) }
                    button {
                        r#type: "button",
                        class: "por-cobrar__link por-cobrar__drawer-link",
                        onclick: move |_| {
                            push_row(&mut rows.write());
                            split.set(true);
                        },
                        "Dividir en cuotas"
                    }
                }
                if let Some(e) = error() {
                    p { class: "por-cobrar__error", role: "alert", "{e}" }
                }
                div { class: "form__actions",
                    Button { variant: Variant::Secondary, onclick: move |_| onclose.call(()), "Cancelar" }
                    Button { submit: true, "Guardar" }
                }
            }
        }
    }
}
