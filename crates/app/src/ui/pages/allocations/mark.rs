use super::month_name;
use crate::ui::kit::{parse_amount, use_uid, Button, Drawer, TextField, Variant};
use crate::ui::state::use_app;
use caudal_core::dates::Period;
use caudal_core::money::{format_money, Cents, Currency};
use caudal_core::services::allocations::{self, Mark};
use caudal_core::text::clean;
use dioxus::prelude::*;

/// Lo que se va a marcar como apartado.
#[derive(Clone, PartialEq)]
pub struct Target {
    pub id: String,
    pub name: String,
    pub period: Period,
    pub currency: Currency,
    /// Monto sugerido: lo que le falta al mes, o todo el saldo.
    pub amount: Cents,
    /// Reemplaza la primera frase cuando se salda más que el mes.
    pub lead: Option<String>,
}

/// "Ya lo aparté". Hay una marca por mes y moneda: lo que se escribe aquí se SUMA
/// a la que hubiera, no la reemplaza.
#[component]
pub fn MarkDrawer(target: Target, onclose: EventHandler<()>, onsaved: EventHandler<Period>) -> Element {
    let app = use_app();
    let id = use_uid("apartaste");
    let mut amount = use_signal(|| target.amount.to_string());
    let mut note = use_signal(String::new);
    let mut error = use_signal(|| None::<String>);
    let t = target;
    let previous = app
        .read(|db| allocations::month(db, &t.id, t.period))?
        .marks
        .into_iter()
        .find(|m| m.currency == t.currency);
    let lead = t.lead.clone().unwrap_or_else(|| {
        format!("{} de {}: faltan {}.", t.name, month_name(t.period), format_money(t.currency, t.amount))
    });
    let typed = parse_amount(&amount.read());
    let action = typed.map_or("Marcar".to_owned(), |v| format!("Marcar {}", format_money(t.currency, v)));
    let already = previous.as_ref().map(|m| format_money(t.currency, m.amount));
    let mut submit = {
        let t = t.clone();
        move || {
            let Some(added) = typed else {
                return error.set(Some("Escribe cuánto apartaste".into()));
            };
            let before = previous.clone();
            let mark = Mark {
                period: t.period,
                currency: t.currency,
                amount: before.as_ref().map_or(Cents::ZERO, |m| m.amount) + added,
                note: clean(Some(&note.read())).or_else(|| before.as_ref().and_then(|m| m.note.clone())),
            };
            if let Err(e) = app.try_write(|db| allocations::set_mark(db, &t.id, &mark)) {
                return error.set(Some(e));
            }
            let (id, period, currency) = (t.id.clone(), t.period, t.currency);
            app.notify_action(
                format!("Marcaste {} como apartado en {}", format_money(currency, added), month_name(period)),
                "Deshacer",
                move || {
                    app.write(|db| match &before {
                        Some(m) => allocations::set_mark(db, &id, m).map(|_| ()),
                        None => allocations::delete_mark(db, &id, period, currency),
                    });
                },
            );
            onsaved.call(period);
        }
    };
    rsx! {
        Drawer { title: "Registrar lo apartado", onclose,
            form {
                style: "display:contents",
                onsubmit: move |e| {
                    e.prevent_default();
                    submit();
                },
                p { class: "screen__lead", "{lead} Si apartaste solo una parte, cambia el monto." }
                div { class: "text-field__group",
                    label { class: "text-field__label", r#for: "{id}", "Cuánto apartaste" }
                    div { class: "apartados__money-wrap",
                        span { class: "apartados__money-prefix", aria_hidden: true, "{t.currency.symbol()}" }
                        input {
                            id: "{id}",
                            class: "text-field__field apartados__money-input",
                            autocomplete: "off",
                            value: "{amount}",
                            oninput: move |e| amount.set(e.value()),
                        }
                    }
                }
                TextField {
                    label: "Nota (opcional)",
                    placeholder: "Por ejemplo: en efectivo, en la iglesia",
                    value: note(),
                    oninput: move |v| note.set(v),
                }
                if let Some(amount) = already {
                    p { class: "apartados__note", "Ya habías marcado {amount} este mes; se suma." }
                }
                if let Some(e) = error() {
                    p { class: "allocation-drawer__error", role: "alert", "{e}" }
                }
                div { class: "form__actions",
                    Button { variant: Variant::Secondary, onclick: move |_| onclose.call(()), "Cancelar" }
                    Button { submit: true, "{action}" }
                }
            }
        }
    }
}
