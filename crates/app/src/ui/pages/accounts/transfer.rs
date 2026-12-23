use crate::ui::kit::{parse_amount, Button, DateField, Drawer, Segmented, SelectField, TextField, Variant};
use crate::ui::state::use_app;
use caudal_core::dates::lima_noon;
use caudal_core::money::Currency;
use caudal_core::services::accounts::{self, Account, Transfer};
use caudal_core::services::changes;
use dioxus::prelude::*;

/// Mover plata entre cuentas propias o pagar una tarjeta: no es un gasto.
#[component]
pub fn TransferDrawer(to: Option<Account>, onclose: EventHandler<()>) -> Element {
    let app = use_app();
    let all = app.read(accounts::list)?;
    let today = app.read(|db| Ok(db.today()))?;
    // Lo que toca pagar ya viene escrito.
    let owed = app.read(|db| {
        let Some(card) = &to else { return Ok(None) };
        let list = accounts::standings(db, card)?;
        Ok(list.into_iter().find_map(|s| s.bill.filter(|b| b.amount.is_positive()).map(|b| (s.currency, b.amount))))
    })?;
    let mut currency = use_signal(|| owed.map_or(Currency::Pen, |(c, _)| c));
    let first = all.iter().find(|a| !a.is_card() && a.holds(currency()) && Some(&a.id) != to.as_ref().map(|t| &t.id)).map(|a| a.id.clone());
    let mut from = use_signal(|| first.unwrap_or_default());
    let mut dest = use_signal(|| to.as_ref().map(|t| t.id.clone()).unwrap_or_default());
    let mut amount = use_signal(|| owed.map(|(_, a)| a.to_string()).unwrap_or_default());
    let mut day = use_signal(|| Some(today));
    let mut error = use_signal(|| None::<String>);
    let options = |ask: &str| -> Vec<(String, String)> {
        let known = all.iter().filter(|a| a.holds(currency())).map(|a| (a.id.clone(), a.name.clone()));
        std::iter::once((String::new(), ask.to_owned())).chain(known).collect()
    };
    let save = move |e: FormEvent| {
        e.prevent_default();
        if from.read().is_empty() || dest.read().is_empty() {
            return error.set(Some("Elige de qué cuenta sale y a cuál llega".into()));
        }
        let (Some(value), Some(on)) = (parse_amount(&amount.read()), day()) else {
            return error.set(Some("Escribe un monto mayor que cero y elige una fecha".into()));
        };
        let t = Transfer { from: from(), to: dest(), currency: currency(), amount: value, at: lima_noon(on) };
        match app.try_write(|db| changes::undoable(db, || accounts::transfer(db, &t))) {
            Ok((_, undo)) => {
                app.notify_action("Guardado. No cuenta como gasto", "Deshacer", move || { app.write(|db| undo.apply(db)); });
                onclose.call(());
            }
            Err(e) => error.set(Some(e)),
        }
    };
    rsx! {
        Drawer { title: if to.is_some() { "Pagar tarjeta" } else { "Pasar plata entre tus cuentas" }, onclose,
            form { style: "display:contents", onsubmit: save,
                Segmented {
                    label: "Moneda",
                    options: vec![(Currency::Pen, "S/"), (Currency::Usd, "US$")],
                    value: currency(),
                    onchange: move |c| currency.set(c),
                }
                SelectField { label: "Sale de", value: from(), options: options("Elige una cuenta"), onchange: move |v| from.set(v) }
                SelectField { label: "Llega a", value: dest(), options: options("Elige una cuenta o tarjeta"), onchange: move |v| dest.set(v) }
                TextField { label: "Monto", placeholder: "0.00", autofocus: true, value: amount(), oninput: move |v| amount.set(v) }
                DateField { label: "Fecha", value: day(), onchange: move |d| day.set(d) }
                p { class: "add-movement-drawer__hint", "Si tu banco te avisa por correo, no hace falta: Caudal lo registra solo." }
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
