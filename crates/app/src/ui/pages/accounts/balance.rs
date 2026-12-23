use super::form::{optional_amount, signed};
use crate::ui::kit::{Button, DateField, Drawer, Segmented, TextField, Variant};
use crate::ui::state::use_app;
use caudal_core::money::{format_money, Cents, Currency};
use caudal_core::services::accounts::{self, Account, BalanceSource};
use dioxus::prelude::*;

/// "Hoy tengo tanto": el saldo se corrige y se ve cuánto faltaba anotar.
#[component]
pub fn BalanceDrawer(account: Account, onclose: EventHandler<()>) -> Element {
    let app = use_app();
    let today = app.read(|db| Ok(db.today()))?;
    let kind = account.kind;
    let both = account.currency.is_none();
    let mut currency = use_signal(|| account.currency.unwrap_or(Currency::Pen));
    let mut amount = use_signal(String::new);
    let mut day = use_signal(|| Some(today));
    let mut error = use_signal(|| None::<String>);
    let id = account.id.clone();
    let save = move |e: FormEvent| {
        e.prevent_default();
        if amount.read().trim().is_empty() {
            return error.set(Some("Escribe cuánto hay. Si no queda nada, pon 0".into()));
        }
        let (Some(value), Some(on)) = (optional_amount(&amount.read()), day()) else {
            return error.set(Some("Escribe un monto como 1250.50 y elige una fecha".into()));
        };
        let saved = app.try_write(|db| {
            let at = accounts::moment(db, Some(on));
            accounts::check(db, &id, currency(), at, signed(kind, value), BalanceSource::Manual)?;
            let history = accounts::history(db, &id)?;
            Ok(history.iter().find(|c| c.at == at && c.currency == currency()).and_then(|c| c.gap))
        });
        match saved {
            Ok(gap) => {
                app.notify(match gap.filter(|g| *g != Cents::ZERO) {
                    None => "Saldo anotado".to_owned(),
                    Some(g) => format!("Saldo anotado. No calza por {} con tus movimientos", format_money(currency(), g.abs())),
                });
                onclose.call(());
            }
            Err(e) => error.set(Some(e)),
        }
    };
    rsx! {
        Drawer { title: "Saldo de {account.name}", onclose,
            form { style: "display:contents", onsubmit: save,
                if both {
                    Segmented {
                        label: "Moneda",
                        options: vec![(Currency::Pen, "S/"), (Currency::Usd, "US$")],
                        value: currency(),
                        onchange: move |c| currency.set(c),
                    }
                }
                TextField {
                    label: if account.is_card() { "Cuánto debes" } else { "Cuánto hay" },
                    placeholder: "0.00",
                    autofocus: true,
                    value: amount(),
                    oninput: move |v| amount.set(v),
                }
                DateField { label: "Fecha", value: day(), onchange: move |d| day.set(d) }
                p { class: "add-movement-drawer__hint", "Si no es de hoy, vale lo que había al terminar ese día." }
                if let Some(e) = error() {
                    p { class: "add-movement-drawer__error", role: "alert", "{e}" }
                }
                div { class: "form__actions",
                    Button { variant: Variant::Secondary, onclick: move |_| onclose.call(()), "Cancelar" }
                    Button { submit: true, "Guardar saldo" }
                }
            }
        }
    }
}
