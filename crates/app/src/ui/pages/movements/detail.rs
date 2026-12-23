use super::attachments::Attachments;
use super::recategorize;
use super::refund::Refund;
use super::split::Split;
use super::table::title_of;
use crate::ui::kit::{parse_amount, parse_rate, Button, DateField, Inspector, Segmented, TextField, Variant};
use crate::ui::pickers::{parse_installments, AccountField, CategoryChips, ProviderField, RuleOffer, TagPicker};
use crate::ui::state::{use_app, App, Route};
use caudal_core::dates::{lima_date, lima_time};
use caudal_core::models::{Movement, MovementKind};
use caudal_core::money::{format_money, Currency};
use caudal_core::services::movements::{self, Patch};
use caudal_core::services::{accounts, attachments, changes, receivables};
use chrono::NaiveDate;
use dioxus::prelude::*;

/// Borra uno, con pregunta y con vuelta atrás.
pub fn ask_delete(app: App, m: &Movement, onclose: Option<EventHandler<()>>) {
    let id = m.id.clone();
    let question = format!(
        "{} · {}. Podrás deshacerlo justo después. Si solo no quieres que sume, usa «No contabilizar».",
        title_of(m),
        format_money(m.currency, m.amount)
    );
    app.ask("¿Eliminar este movimiento?", question, "Eliminar", move || {
        let deleted = app.write(|db| {
            let (_, undo) = changes::undoable(db, || movements::delete(db, &id))?;
            attachments::sweep(db, &app.data_dir())?;
            Ok(undo)
        });
        if let Some(undo) = deleted {
            if let Some(close) = onclose {
                close.call(());
            }
            app.notify_action("Movimiento eliminado", "Deshacer", move || {
                app.write(|db| undo.apply(db));
            });
        }
    });
}

/// Lo que se edita con el botón, como texto.
#[derive(Clone, PartialEq)]
struct Form {
    kind: MovementKind,
    currency: Currency,
    amount: String,
    day: Option<NaiveDate>,
    who: String,
    note: String,
    provider: String,
    rate: String,
    account: String,
    to_account: String,
    installments: String,
}

impl Form {
    fn of(m: &Movement) -> Self {
        Self {
            kind: m.kind,
            currency: m.currency,
            amount: m.amount.to_string(),
            day: Some(lima_date(m.occurred_at)),
            who: m.counterparty.clone().unwrap_or_default(),
            note: m.note.clone().unwrap_or_default(),
            provider: m.provider.clone().unwrap_or_default(),
            rate: m.fx_rate.map(|r| r.short()).unwrap_or_default(),
            account: m.account_id.clone().unwrap_or_default(),
            to_account: m.to_account_id.clone().unwrap_or_default(),
            installments: m.installments.map(|n| n.to_string()).unwrap_or_default(),
        }
    }
}

/// Ver y corregir un movimiento. Categoría, etiquetas y "no contabilizar" se
/// guardan al tocarlas; el resto, con el botón. Va al costado de la lista.
#[component]
pub fn MovementDetail(movement: Movement, offer: Signal<Option<RuleOffer>>, onclose: EventHandler<()>) -> Element {
    let mut app = use_app();
    let m = movement;
    let saved = Form::of(&m);
    let mut form = use_signal(|| saved.clone());
    let mut base = use_signal(|| saved.clone());
    // Si cambió por otro lado (un deshacer, el agente), se muestra lo nuevo;
    // salvo que haya algo a medio escribir, que no se pisa.
    if *base.peek() != saved {
        if *form.peek() == *base.peek() {
            form.set(saved.clone());
        }
        base.set(saved.clone());
    }
    let changed = *form.read() != saved;
    use_effect(use_reactive!(|changed| app.unsaved.set(changed)));
    use_drop(move || app.unsaved.set(false));
    let mut error = use_signal(|| None::<String>);
    let providers = app.read(movements::providers)?;
    let accounts: Vec<_> = app.read(accounts::list)?.into_iter().filter(|a| a.holds(form.read().currency)).collect();
    let (by_id, is_expense) = (accounts.clone(), form.read().kind == MovementKind::Expense);
    let on_card = is_expense && accounts.iter().any(|a| a.id == form.read().account && a.is_card());
    let others: Vec<_> = accounts.iter().filter(|a| a.id != form.read().account).cloned().collect();
    let before = saved.clone();

    let sign = if m.kind == MovementKind::Expense { "-" } else { "+" };
    let title = title_of(&m);
    let time = lima_time(m.occurred_at);
    let tag_ids: Vec<String> = m.tags.iter().map(|t| t.id.clone()).collect();

    let original = m.clone();
    let save = move |_| {
        let typed = form.peek().clone();
        let text = |s: &str| Some(s.trim().to_owned()).filter(|s| !s.is_empty());
        let Some(cents) = parse_amount(&typed.amount) else {
            return error.set(Some("Escribe un monto mayor que cero, como 25.50".into()));
        };
        let Some(on) = typed.day else {
            return error.set(Some("Elige una fecha".into()));
        };
        let dollars = typed.currency == Currency::Usd;
        let new_rate = parse_rate(&typed.rate).filter(|_| dollars);
        if dollars && text(&typed.rate).is_some() && new_rate.is_none() {
            return error.set(Some("Escribe un tipo de cambio válido, como 3.75".into()));
        }
        let Some(installments) = parse_installments(&typed.installments) else {
            return error.set(Some("Las cuotas van de 1 a 60".into()));
        };
        let id = |s: &str| Some(s.to_owned()).filter(|s| !s.is_empty());
        // Mover el día conserva la hora que vino del banco.
        let days = on.signed_duration_since(lima_date(original.occurred_at));
        let patch = Patch {
            amount: Some(cents),
            occurred_at: (!days.is_zero()).then(|| original.occurred_at + days),
            counterparty: Some(text(&typed.who)),
            note: Some(text(&typed.note)),
            provider: Some(text(&typed.provider)),
            // Vacío = volver a la de SUNAT.
            fx_rate: (dollars && new_rate != original.fx_rate).then_some(new_rate),
            kind: Some(typed.kind),
            currency: Some(typed.currency),
            account_id: (typed.account != before.account).then(|| id(&typed.account)),
            to_account_id: (typed.to_account != before.to_account).then(|| id(&typed.to_account)),
            installments: (installments != original.installments).then_some(installments),
            ..Default::default()
        };
        match app.try_write(|db| movements::update(db, &original.id, patch)) {
            Ok(m) => {
                // Lo guardado puede verse distinto de lo escrito: "45,9" es 45.90.
                form.set(Form::of(&m));
                error.set(None);
                app.notify("Cambios guardados");
            }
            Err(e) => error.set(Some(e)),
        }
    };

    let (pick, tagged, toggled, removed) = (m.clone(), m.id.clone(), m.id.clone(), m.clone());
    rsx! {
        Inspector {
            title: "Editar movimiento",
            onclose: move |()| app.leave_unsaved(move || onclose.call(())),
            footer: rsx! { Button { disabled: !changed, onclick: save, "Guardar cambios" } },
            div { class: "recategorize-drawer__summary",
                span { class: "recategorize-drawer__merchant", "{title}" }
                span { class: "recategorize-drawer__amount", "{sign}{format_money(m.currency, m.amount)}" }
            }
            div {
                span { class: "recategorize-drawer__label", "Categoría" }
                span { class: "recategorize-drawer__hint", "Se guarda al tocarla." }
                CategoryChips { kind: m.kind, value: m.category_id.clone(), onpick: move |id| recategorize(app, &pick, id, offer) }
                if m.refund_of.is_none() {
                    Split { movement: m.clone() }
                }
            }
            Refund { movement: m.clone() }
            div {
                span { class: "recategorize-drawer__label", "Etiquetas" }
                span { class: "recategorize-drawer__hint", "Se guardan al tocarlas. No cambian la categoría." }
                TagPicker {
                    selected: tag_ids,
                    onchange: move |ids| {
                        app.write(|db| movements::update(db, &tagged, Patch { tag_ids: Some(ids), ..Default::default() }));
                    },
                }
            }
            div { class: "recategorize-drawer__edit-row",
                Segmented {
                    label: "Tipo de movimiento",
                    options: vec![(MovementKind::Expense, "Gasto"), (MovementKind::Income, "Ingreso")],
                    value: form.read().kind,
                    onchange: move |k| form.write().kind = k,
                }
                Segmented {
                    label: "Moneda",
                    options: vec![(Currency::Pen, "S/"), (Currency::Usd, "US$")],
                    value: form.read().currency,
                    onchange: move |c| form.write().currency = c,
                }
            }
            div { class: "recategorize-drawer__edit-row",
                TextField { label: "Monto", value: form.read().amount.clone(), oninput: move |v| form.write().amount = v }
                div {
                    DateField { label: "Fecha", value: form.read().day, onchange: move |d| form.write().day = d }
                    if let Some(t) = time {
                        span { class: "recategorize-drawer__time-hint", "Hora: {t}" }
                    }
                }
            }
            if form.read().currency == Currency::Usd {
                TextField { label: "Tipo de cambio (S/ por US$)", placeholder: "Usar SUNAT", value: form.read().rate.clone(), oninput: move |v| form.write().rate = v }
            }
            TextField {
                label: if m.kind == MovementKind::Income { "De quién" } else { "Comercio" },
                value: form.read().who.clone(),
                oninput: move |v| form.write().who = v,
            }
            TextField { label: "Descripción", placeholder: "Opcional", value: form.read().note.clone(), oninput: move |v| form.write().note = v }
            ProviderField { value: form.read().provider.clone(), known: providers, onchange: move |v| form.write().provider = v }
            if !accounts.is_empty() {
                AccountField {
                    label: "Cuenta",
                    none: "Ninguna",
                    value: form.read().account.clone(),
                    accounts,
                    onchange: move |v: String| {
                        // El banco sigue a la cuenta.
                        if let Some(bank) = by_id.iter().find(|a| a.id == v).and_then(|a| a.provider.clone()) {
                            form.write().provider = bank;
                        }
                        form.write().account = v;
                    },
                }
            }
            if on_card {
                TextField { label: "Cuotas", placeholder: "Sin cuotas", value: form.read().installments.clone(), oninput: move |v| form.write().installments = v }
            }
            if is_expense && !others.is_empty() {
                AccountField {
                    label: "¿Llegó a otra cuenta tuya?",
                    none: "No, es un gasto",
                    value: form.read().to_account.clone(),
                    accounts: others,
                    onchange: move |v| form.write().to_account = v,
                }
            }
            if let Some(e) = error() {
                p { class: "recategorize-drawer__edit-error", role: "alert", "{e}" }
            }
            label { class: "recategorize-drawer__exclude-row",
                input {
                    r#type: "checkbox",
                    class: "recategorize-drawer__exclude-checkbox",
                    aria_label: "No contabilizar en reportes",
                    checked: m.excluded,
                    onchange: move |e| {
                        let patch = Patch { excluded: Some(e.checked()), ..Default::default() };
                        let paid_a_debt = e.checked() && app.peek(|db| receivables::is_payment(db, &toggled)) == Some(true);
                        if app.write(|db| movements::update(db, &toggled, patch)).is_some() && paid_a_debt {
                            app.notify("Ya no cuenta como cobro: lo que cubría vuelve a Por cobrar");
                        }
                    },
                }
                span {
                    span { class: "recategorize-drawer__exclude-title", "No contabilizar en reportes" }
                    span { class: "recategorize-drawer__exclude-hint",
                        "Para plata que no entra ni sale de verdad: un Yape o Plin a ti mismo, o un pase entre tus propias cuentas. Sigue en la lista, pero no suma al resumen ni a las tendencias."
                    }
                }
            }
            if m.kind == MovementKind::Income && m.refund_of.is_none() {
                NotPaidYet { movement_id: m.id.clone(), onclose }
            }
            Attachments { movement_id: m.id.clone(), deductible: m.kind == MovementKind::Expense }
            Button {
                variant: Variant::DangerLink,
                onclick: move |_| ask_delete(app, &removed, Some(onclose)),
                "Eliminar este movimiento"
            }
        }
    }
}

/// "Aún no me pagan": el ingreso pasa a Por cobrar y deja de contar.
#[component]
fn NotPaidYet(movement_id: String, onclose: EventHandler<()>) -> Element {
    let app = use_app();
    let mut asking = use_signal(|| false);
    let mut due_on = use_signal(|| None::<NaiveDate>);
    let mut error = use_signal(|| None::<String>);
    let has_files = !app.read(|db| attachments::list(db, &movement_id))?.is_empty();
    if !asking() {
        return rsx! {
            div { class: "recategorize-drawer__receivable-block",
                Button {
                    variant: Variant::Link,
                    onclick: move |_| {
                        due_on.set(app.peek(|db| Ok(db.today())));
                        asking.set(true);
                    },
                    "Aún no me pagan → pasar a Por cobrar"
                }
            }
        };
    }
    let convert = move |_| {
        let Some(on) = due_on() else { return };
        let moved = app.try_write(|db| {
            receivables::from_movement(db, &movement_id, on)?;
            attachments::sweep(db, &app.data_dir())
        });
        match moved {
            Ok(_) => {
                app.notify_action("El ingreso pasó a Por cobrar", "Ver", move || app.go(Route::Receivables));
                onclose.call(());
            }
            Err(e) => error.set(Some(e)),
        }
    };
    rsx! {
        div { class: "recategorize-drawer__receivable-block",
            span { class: "recategorize-drawer__hint",
                "Este ingreso deja de contar hasta que registres el cobro."
                if has_files { " Sus comprobantes se quitan y se borran a los 30 días." }
            }
            DateField { label: "¿Cuándo te pagan?", value: due_on(), onchange: move |d| due_on.set(d) }
            if let Some(e) = error() {
                p { class: "recategorize-drawer__edit-error", role: "alert", "{e}" }
            }
            div { class: "recategorize-drawer__receivable-actions",
                Button { variant: Variant::Secondary, onclick: move |_| asking.set(false), "Cancelar" }
                Button { disabled: due_on().is_none(), onclick: convert, "Pasar a Por cobrar" }
            }
        }
    }
}
