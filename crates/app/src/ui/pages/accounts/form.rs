use crate::ui::kit::{parse_amount, Button, Drawer, Segmented, TextField, Variant};
use crate::ui::pickers::ProviderField;
use crate::ui::state::use_app;
use caudal_core::money::{Cents, Currency};
use caudal_core::services::accounts::{self, Account, AccountKind, Input};
use caudal_core::services::movements;
use caudal_core::text::clean;
use dioxus::prelude::*;

/// Un monto que puede quedar vacío o ser cero. `None` = no se entiende.
pub fn optional_amount(text: &str) -> Option<Cents> {
    let text = text.trim();
    if text.is_empty() || matches!(text, "0" | "0.0" | "0.00" | "0,00") {
        return Some(Cents::ZERO);
    }
    match text.strip_prefix('-') {
        Some(rest) => parse_amount(rest).map(|c| -c),
        None => parse_amount(text),
    }
}

/// Lo que se debe se escribe en positivo y se guarda en negativo.
pub fn signed(kind: AccountKind, amount: Cents) -> Cents {
    if kind == AccountKind::Card { -amount.abs() } else { amount }
}

fn day_of(text: &str) -> Result<Option<u32>, String> {
    match text.trim() {
        "" => Ok(None),
        t => t.parse().ok().filter(|d| (1..=31).contains(d)).map(Some).ok_or_else(|| "El día va del 1 al 31".into()),
    }
}

#[component]
pub fn AccountForm(#[props(default)] editing: Option<Account>, onclose: EventHandler<()>) -> Element {
    let app = use_app();
    let before = editing;
    let known = app.read(movements::providers)?;
    let start = before.clone();
    let mut kind = use_signal(|| start.as_ref().map_or(AccountKind::Bank, |a| a.kind));
    let mut currency = use_signal(|| start.as_ref().and_then(|a| a.currency).unwrap_or(Currency::Pen));
    let mut name = use_signal(|| start.as_ref().map(|a| a.name.clone()).unwrap_or_default());
    let mut provider = use_signal(|| start.as_ref().and_then(|a| a.provider.clone()).unwrap_or_default());
    let mut number = use_signal(|| start.as_ref().and_then(|a| a.number.clone()).unwrap_or_default());
    let mut closing = use_signal(|| start.as_ref().and_then(|a| a.closing_day).map(|d| d.to_string()).unwrap_or_default());
    let mut due = use_signal(|| start.as_ref().and_then(|a| a.due_day).map(|d| d.to_string()).unwrap_or_default());
    let mut soles = use_signal(String::new);
    let mut dollars = use_signal(String::new);
    let mut error = use_signal(|| None::<String>);
    let is_new = before.is_none();
    let is_card = kind() == AccountKind::Card;
    let one_currency = kind() == AccountKind::Bank;

    let save = move |e: FormEvent| {
        e.prevent_default();
        let (closing_day, due_day) = match (day_of(&closing.read()), day_of(&due.read())) {
            (Ok(c), Ok(d)) => (c, d),
            (Err(e), _) | (_, Err(e)) => return error.set(Some(e)),
        };
        let input = Input {
            // Sin nombre, vale el del banco.
            name: clean(Some(&name.read())).or_else(|| clean(Some(&provider.read()))).unwrap_or_default(),
            kind: kind(),
            currency: one_currency.then(&*currency),
            provider: clean(Some(&provider.read())),
            number: clean(Some(&number.read())),
            closing_day,
            due_day,
        };
        let (Some(s), Some(d)) = (optional_amount(&soles.read()), optional_amount(&dollars.read())) else {
            return error.set(Some("Escribe un monto como 1250.50".into()));
        };
        let balances = if one_currency { vec![(currency(), s)] } else { vec![(Currency::Pen, s), (Currency::Usd, d)] };
        let balances: Vec<_> = balances.into_iter().map(|(c, v)| (c, signed(kind(), v))).collect();
        let saved = app.try_write(|db| match &before {
            Some(a) => accounts::update(db, &a.id, &input),
            None => accounts::create(db, &input, &balances),
        });
        match saved {
            Ok(_) => {
                app.notify("Cuenta guardada");
                onclose.call(());
            }
            Err(e) => error.set(Some(e)),
        }
    };
    let ask = if is_card { "¿Cuánto debes hoy?" } else { "¿Cuánto hay hoy?" };
    rsx! {
        Drawer { title: if is_new { "Nueva cuenta" } else { "Editar cuenta" }, onclose,
            form { style: "display:contents", onsubmit: save,
                Segmented {
                    label: "Tipo de cuenta",
                    options: vec![(AccountKind::Bank, "Banco"), (AccountKind::Card, "Tarjeta de crédito"), (AccountKind::Cash, "Efectivo")],
                    value: kind(),
                    onchange: move |k| kind.set(k),
                }
                TextField {
                    label: "Nombre",
                    autofocus: true,
                    placeholder: if is_card { "Como «Visa Interbank»" } else if one_currency { "Como «Cuenta sueldo»" } else { "Como «Billetera»" },
                    value: name(),
                    oninput: move |v| name.set(v),
                }
                ProviderField { value: provider(), known, onchange: move |v| provider.set(v) }
                p { class: "add-movement-drawer__hint", "Lo que llegue de ese banco se suma solo a esta cuenta." }
                if one_currency {
                    Segmented {
                        label: "Moneda",
                        options: vec![(Currency::Pen, "S/"), (Currency::Usd, "US$")],
                        value: currency(),
                        onchange: move |c| currency.set(c),
                    }
                }
                if kind() != AccountKind::Cash {
                    TextField {
                        label: "Últimos números",
                        placeholder: "Opcional",
                        hint: "Con cuatro basta. Ayudan a reconocer su estado de cuenta y los pagos que le haces.",
                        value: number(),
                        oninput: move |v| number.set(v),
                    }
                }
                if is_card {
                    div { class: "recategorize-drawer__edit-row",
                        TextField { label: "Día de cierre", placeholder: "Del 1 al 31", value: closing(), oninput: move |v| closing.set(v) }
                        TextField { label: "Día de pago", placeholder: "Del 1 al 31", value: due(), oninput: move |v| due.set(v) }
                    }
                }
                if is_new {
                    div {
                        span { class: "add-movement-drawer__label", "{ask}" }
                        if one_currency {
                            TextField { label: if currency() == Currency::Pen { "En soles" } else { "En dólares" }, placeholder: "0.00", value: soles(), oninput: move |v| soles.set(v) }
                        } else {
                            div { class: "recategorize-drawer__edit-row",
                                TextField { label: "En soles", placeholder: "0.00", value: soles(), oninput: move |v| soles.set(v) }
                                TextField { label: "En dólares", placeholder: "0.00", value: dollars(), oninput: move |v| dollars.set(v) }
                            }
                        }
                    }
                }
                if let Some(e) = error() {
                    p { class: "add-movement-drawer__error", role: "alert", "{e}" }
                }
                div { class: "form__actions",
                    Button { variant: Variant::Secondary, onclick: move |_| onclose.call(()), "Cancelar" }
                    Button { submit: true, "Guardar" }
                }
            }
        }
    }
}
