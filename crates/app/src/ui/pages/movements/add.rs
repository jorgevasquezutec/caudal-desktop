use crate::ui::kit::{parse_amount, parse_rate, Button, DateField, Drawer, Segmented, TextField, Variant};
use crate::ui::pickers::{parse_installments, AccountField, CategoryChips, ProviderField, TagPicker};
use crate::ui::state::{use_app, Route};
use caudal_core::dates::lima_noon;
use caudal_core::models::MovementKind;
use caudal_core::money::{format_money, Currency};
use caudal_core::services::movements::{self, NewMovement, Patch};
use caudal_core::services::receivables::{self, Input};
use caudal_core::services::{accounts, allocations, fx, rules};
use chrono::NaiveDate;
use dioxus::prelude::*;

#[component]
pub fn AddMovement(date: NaiveDate, onclose: EventHandler<()>) -> Element {
    let app = use_app();
    let mut kind = use_signal(|| MovementKind::Expense);
    let mut currency = use_signal(|| Currency::Pen);
    let mut amount = use_signal(String::new);
    let mut who = use_signal(String::new);
    let mut note = use_signal(String::new);
    let mut provider = use_signal(String::new);
    let mut account = use_signal(String::new);
    let mut installments = use_signal(String::new);
    let mut day = use_signal(|| Some(date));
    let mut rate = use_signal(String::new);
    // `None` = nadie la tocó: vale la que sugieren las reglas.
    let mut chosen = use_signal(|| None::<Option<String>>);
    let mut tag_ids = use_signal(Vec::<String>::new);
    let mut paid = use_signal(|| true);
    let mut error = use_signal(|| None::<String>);

    let suggested = app.read(|db| rules::categorize(db, kind(), Some(&who.read())))?;
    let category = chosen().unwrap_or(suggested);
    // Lo que todavía no cobra no es un ingreso: va a Por cobrar.
    let unpaid = kind() == MovementKind::Income && !paid();
    let set_aside: Vec<String> = match parse_amount(&amount.read()) {
        Some(cents) if kind() == MovementKind::Income => app
            .read(|db| allocations::preview(db, cents, category.as_deref(), false))?
            .into_iter()
            .map(|(name, part)| format!("{name} {}", format_money(currency(), part)))
            .collect(),
        _ => vec![],
    };
    let official = match (currency(), day()) {
        (Currency::Usd, Some(d)) => app.read(|db| fx::on(db, d))?,
        _ => None,
    };
    let providers = app.read(movements::providers)?;
    let accounts: Vec<_> = app.read(accounts::list)?.into_iter().filter(|a| a.holds(currency())).collect();
    let on_card = kind() == MovementKind::Expense && accounts.iter().any(|a| a.id == *account.read() && a.is_card());

    let save = {
        let category = category.clone();
        move || {
            let text = |s: Signal<String>| Some(s.read().trim().to_owned()).filter(|s| !s.is_empty());
            let Some(cents) = parse_amount(&amount.read()) else {
                return error.set(Some("Escribe un monto mayor que cero, como 25.50".into()));
            };
            let Some(on) = day() else {
                return error.set(Some("Elige una fecha".into()));
            };
            if unpaid {
                let Some(debtor) = text(who) else {
                    return error.set(Some("Escribe quién te debe".into()));
                };
                let input = Input {
                    description: text(note),
                    currency: currency(),
                    category_id: category.clone(),
                    ..Input::new(debtor, vec![(on, cents)])
                };
                return match app.try_write(|db| receivables::create(db, &input)) {
                    Ok(_) => {
                        app.notify_action("Guardado en Por cobrar", "Ver", move || app.go(Route::Receivables));
                        onclose.call(());
                    }
                    Err(e) => error.set(Some(e)),
                };
            }
            let fx_rate = parse_rate(&rate.read());
            if currency() == Currency::Usd && text(rate).is_some() && fx_rate.is_none() {
                return error.set(Some("Escribe un tipo de cambio válido, como 3.75".into()));
            }
            let mut new = NewMovement::new(kind(), cents);
            new.currency = currency();
            new.counterparty = text(who);
            new.note = text(note);
            new.provider = text(provider);
            new.category_id = category.clone();
            new.tag_ids = tag_ids();
            new.occurred_at = Some(lima_noon(on));
            new.fx_rate = fx_rate.filter(|_| currency() == Currency::Usd);
            // Al cambiar de moneda, la cuenta elegida puede haber salido de la lista.
            new.account_id = text(account).filter(|id| app.peek(|db| accounts::get(db, id)).is_some_and(|a| a.holds(currency())));
            let typed = if on_card { installments() } else { String::new() };
            let Some(times) = parse_installments(&typed) else {
                return error.set(Some("Las cuotas van de 1 a 60".into()));
            };
            let saved = app.try_write(|db| {
                let m = movements::create(db, new)?;
                match times {
                    None => Ok(m),
                    n => movements::update(db, &m.id, Patch { installments: Some(n), ..Default::default() }),
                }
            });
            match saved {
                Ok(_) => {
                    app.notify("Movimiento guardado");
                    onclose.call(());
                }
                Err(e) => error.set(Some(e)),
            }
        }
    };
    let mut submit = save;

    rsx! {
        Drawer { title: "Nuevo movimiento", onclose,
            form {
                style: "display:contents",
                onsubmit: move |e| {
                    e.prevent_default();
                    submit();
                },
                Segmented {
                    label: "Tipo de movimiento",
                    options: vec![(MovementKind::Expense, "Gasto"), (MovementKind::Income, "Ingreso")],
                    value: kind(),
                    onchange: move |k| {
                        kind.set(k);
                        chosen.set(None);
                    },
                }
                Segmented {
                    label: "Moneda",
                    options: vec![(Currency::Pen, "S/"), (Currency::Usd, "US$")],
                    value: currency(),
                    onchange: move |c| currency.set(c),
                }
                if kind() == MovementKind::Income {
                    div {
                        span { class: "add-movement-drawer__label", "¿Ya te pagaron?" }
                        Segmented {
                            label: "¿Ya te pagaron?",
                            options: vec![(true, "Sí"), (false, "Todavía no")],
                            value: paid(),
                            onchange: move |v| paid.set(v),
                        }
                    }
                }
                div {
                    TextField { label: "Monto", placeholder: "0.00", autofocus: true, value: amount(), oninput: move |v| amount.set(v) }
                    if !set_aside.is_empty() {
                        p { class: "add-movement-drawer__hint",
                            if unpaid { "Cuando te paguen, aparta: " } else { "Apartar: " }
                            {set_aside.join(" · ")}
                        }
                    }
                }
                DateField { label: if unpaid { "¿Cuándo te pagan?" } else { "Fecha" }, value: day(), onchange: move |d| day.set(d) }
                if currency() == Currency::Usd && !unpaid {
                    TextField {
                        label: "Tipo de cambio (S/ por US$)",
                        placeholder: official.as_ref().map_or("Usar SUNAT".to_owned(), |r| format!("Usar SUNAT ({})", r.rate.short())),
                        value: rate(),
                        oninput: move |v| rate.set(v),
                        hint: "Déjalo vacío para usar el de SUNAT, o escribe el que usó tu banco.",
                    }
                }
                TextField {
                    label: match (kind(), unpaid) {
                        (_, true) => "¿Quién te debe?",
                        (MovementKind::Income, _) => "De quién",
                        (MovementKind::Expense, _) => "Comercio",
                    },
                    placeholder: if unpaid { "" } else { "Opcional" },
                    value: who(),
                    oninput: move |v| who.set(v),
                }
                TextField { label: "Descripción", placeholder: "Opcional", value: note(), oninput: move |v| note.set(v) }
                if !unpaid {
                    if !accounts.is_empty() {
                        AccountField { label: "Cuenta", none: "Ninguna", value: account(), accounts, onchange: move |v| account.set(v) }
                    }
                    if account.read().is_empty() {
                        ProviderField { value: provider(), known: providers, onchange: move |v| provider.set(v) }
                    }
                    if on_card {
                        TextField { label: "Cuotas", placeholder: "Sin cuotas", value: installments(), oninput: move |v| installments.set(v) }
                    }
                }
                div {
                    span { class: "add-movement-drawer__label", "Categoría" }
                    CategoryChips { kind: kind(), value: category, onpick: move |id| chosen.set(Some(id)) }
                }
                if !unpaid {
                    div {
                        span { class: "add-movement-drawer__label", "Etiquetas" }
                        TagPicker { selected: tag_ids(), onchange: move |ids| tag_ids.set(ids) }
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
