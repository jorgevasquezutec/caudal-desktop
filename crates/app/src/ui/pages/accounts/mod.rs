//! Cuentas: cuánto hay en cada una, cuánto se debe en las tarjetas y si cuadra
//! con el banco.

mod balance;
mod form;
mod transfer;

use crate::ui::kit::{cx, Button, Card, Empty, Screen, Variant};
use crate::ui::state::{use_app, MovementsQuery, Range, Route};
use caudal_core::dates::{day_month, lima_date, short_date};
use caudal_core::money::{format_money, Cents, Currency};
use caudal_core::services::accounts::{self, Account, AccountKind, BalanceSource, Checked, Standing, Totals};
use caudal_core::services::forecast;
use caudal_core::services::movements::Pick;
use chrono::{Days, NaiveDate};
use dioxus::prelude::*;

/// "S/ 120.00 · US$ 20.00"
fn amounts<'a>(list: impl IntoIterator<Item = (&'a Currency, &'a Cents)>) -> String {
    let all: Vec<_> = list.into_iter().map(|(c, v)| format_money(*c, *v)).collect();
    if all.is_empty() { format_money(Currency::Pen, Cents::ZERO) } else { all.join(" · ") }
}

fn balance_text(s: &Standing) -> String {
    if s.balance.0 < 0 {
        format!("Debes {}", format_money(s.currency, s.balance.abs()))
    } else {
        format_money(s.currency, s.balance)
    }
}

/// "BCP ··0011 · Cuenta de banco"
fn about(a: &Account) -> String {
    let kind = match a.kind {
        AccountKind::Bank => "Cuenta de banco",
        AccountKind::Cash => "Efectivo o billetera",
        AccountKind::Card => "Tarjeta de crédito",
    };
    // «BCP · Cuenta de banco» bajo «BCP» no dice nada nuevo.
    let provider = a.provider.clone().filter(|p| a.number.is_some() || *p != a.name);
    let bank = [provider, a.ending()].into_iter().flatten().collect::<Vec<_>>().join(" ");
    if bank.is_empty() { kind.to_owned() } else { format!("{bank} · {kind}") }
}

#[derive(Clone, PartialEq)]
enum Panel {
    New,
    Edit(Account),
    Balance(Account),
    Transfer(Option<Account>),
}

#[component]
pub fn Accounts() -> Element {
    let app = use_app();
    let list = app.read(|db| {
        accounts::list(db)?.into_iter().map(|a| accounts::standings(db, &a).map(|s| (a, s))).collect::<Result<Vec<_>, _>>()
    })?;
    let every: Vec<Standing> = list.iter().flat_map(|(_, s)| s.clone()).collect();
    let totals = app.read(|db| accounts::totals(db, &every))?;
    let unplaced = app.read(accounts::unplaced)?;
    let mut panel = use_signal(|| None::<Panel>);
    let close = move |()| panel.set(None);
    let none = list.is_empty();
    let can_move = list.len() > 1;
    rsx! {
        Screen {
            title: "Cuentas",
            lead: "Cuánto tienes y cuánto debes. Cada saldo parte del último que anotaste o que trajo tu estado de cuenta, y sigue con tus movimientos.",
            actions: rsx! {
                if can_move {
                    Button { variant: Variant::Secondary, onclick: move |_| panel.set(Some(Panel::Transfer(None))), "Pasar plata o pagar tarjeta" }
                }
                Button { onclick: move |_| panel.set(Some(Panel::New)), "+ Nueva cuenta" }
            },
            if none {
                Empty {
                    title: "Agrega tus cuentas para ver cuánto tienes",
                    text: "También se crean solas al subir un estado de cuenta en Conexiones, con el saldo que imprime el banco.",
                }
            } else {
                Sums { totals }
                if unplaced > 0 {
                    p { class: "accounts__notice", role: "status",
                        if unplaced == 1 { "Hay 1 movimiento que podría ser de más de una cuenta. " } else { "Hay {unplaced} movimientos que podrían ser de más de una cuenta. " }
                        Button {
                            variant: Variant::Link,
                            onclick: move |_| app.go(Route::Movements(MovementsQuery { range: Some(Range::All), account: Some(Pick::None), ..Default::default() })),
                            if unplaced == 1 { "Elegir de cuál es" } else { "Elegir de cuál son" }
                        }
                    }
                }
                ul { class: "page__list",
                    for (account, standings) in list {
                        Item { key: "{account.id}", account, standings, onpanel: move |p| panel.set(Some(p)) }
                    }
                }
                Ahead {}
            }
        }
        match panel() {
            Some(Panel::New) => rsx! { form::AccountForm { onclose: close } },
            Some(Panel::Edit(editing)) => rsx! { form::AccountForm { key: "{editing.id}", editing, onclose: close } },
            Some(Panel::Balance(account)) => rsx! { balance::BalanceDrawer { key: "{account.id}", account, onclose: close } },
            Some(Panel::Transfer(to)) => rsx! { transfer::TransferDrawer { to, onclose: close } },
            None => rsx! {},
        }
    }
}

#[component]
fn Sums(totals: Totals) -> Element {
    // Con una sola moneda y sin deudas, el total ya es lo que se tiene.
    let both = !totals.owe.is_empty() || totals.have.len() > 1;
    rsx! {
        dl { class: "accounts__sums",
            div { dt { "Tienes" } dd { {amounts(&totals.have)} } }
            if !totals.owe.is_empty() {
                div { dt { "Debes" } dd { {amounts(&totals.owe)} } }
            }
            if let Some(net) = totals.net_pen.filter(|_| both) {
                div {
                    dt { if net.0 < 0 { "En total, te falta" } else { "En total, te queda" } }
                    dd {
                        if totals.have.contains_key(&Currency::Usd) || totals.owe.contains_key(&Currency::Usd) { "≈ " }
                        {format_money(Currency::Pen, net.abs())}
                    }
                }
            }
        }
    }
}

#[component]
fn Item(account: Account, standings: Vec<Standing>, onpanel: EventHandler<Panel>) -> Element {
    let app = use_app();
    let today = app.read(|db| Ok(db.today()))?;
    let mut expanded = use_signal(|| false);
    let a = account;
    let (name, id) = (a.name.clone(), a.id.clone());
    let to_pay = standings.iter().any(|s| s.bill.as_ref().is_some_and(|b| b.amount.is_positive()));
    let (checked, paid) = (a.clone(), a.clone());
    let toggle = if expanded() { "Ocultar detalle" } else { "Detalle" };
    rsx! {
        li { class: "accounts__item",
            div { class: "accounts__top",
                div {
                    p { class: "accounts__name", "{name}" }
                    p { class: "accounts__meta", {about(&a)} }
                }
                div { class: "accounts__balances",
                    for s in &standings {
                        p { key: "{s.currency.code()}", class: cx(&[("accounts__balance", true), ("accounts__balance-debt", s.balance.0 < 0)]), {balance_text(s)} }
                    }
                    if standings.is_empty() {
                        p { class: "accounts__meta", "Sin saldo anotado" }
                    }
                }
            }
            for (i, s) in standings.iter().enumerate() {
                Notes {
                    key: "{s.currency.code()}",
                    account: a.clone(),
                    standing: s.clone(),
                    today,
                    // Con dos monedas anotadas a la vez, el origen se dice una vez.
                    origin: standings[i + 1..].iter().all(|n| (lima_date(n.checked_at), n.source) != (lima_date(s.checked_at), s.source)),
                }
            }
            div { class: "accounts__actions",
                if to_pay {
                    Button { onclick: move |_| onpanel.call(Panel::Transfer(Some(paid.clone()))), "Registrar pago" span { class: "por-cobrar__sr-only", " de {name}" } }
                }
                Button { variant: Variant::Secondary, label: "Anotar saldo de {name}", onclick: move |_| onpanel.call(Panel::Balance(checked.clone())), "Anotar saldo" }
                Button {
                    variant: Variant::Link,
                    label: "Ver movimientos de {name}",
                    onclick: move |_| app.go(Route::Movements(MovementsQuery { range: Some(Range::All), account: Some(Pick::Is(id.clone())), ..Default::default() })),
                    "Ver movimientos"
                }
                Button { variant: Variant::Link, expanded: expanded(), label: "{toggle} de {name}", onclick: move |_| expanded.toggle(), "{toggle}" }
            }
            if expanded() {
                Detail { account: a, today, onpanel }
            }
        }
    }
}

/// De dónde sale el saldo, qué toca pagar y qué no cuadra.
#[component]
fn Notes(account: Account, standing: Standing, today: NaiveDate, origin: bool) -> Element {
    let app = use_app();
    let s = standing;
    let on = lima_date(s.checked_at);
    let day = if on == today { "de hoy".to_owned() } else { format!("del {}", day_month(on, today)) };
    let from = match s.source {
        BalanceSource::Statement => format!("Parte del saldo {day}, de tu estado de cuenta."),
        BalanceSource::Manual => format!("Parte del saldo {day}, que anotaste tú."),
    };
    rsx! {
        if let Some(b) = &s.bill {
            p { class: cx(&[("accounts__note", true), ("accounts__note-late", b.amount.is_positive() && b.due_on < today)]),
                if b.amount.is_positive() {
                    strong { "Por pagar: {format_money(s.currency, b.amount)}" }
                    if b.due_on < today { ", venció el {day_month(b.due_on, today)}. " } else { " hasta el {day_month(b.due_on, today)}. " }
                } else {
                    "Nada por pagar del último cierre. "
                }
                "En este ciclo llevas {format_money(s.currency, b.running)}; cierra el {day_month(b.closes_on, today)}."
            }
        }
        if origin {
            p { class: "accounts__meta", "{from}" }
        }
        if let (Some(gap), Some(since)) = (s.gap, s.gap_since) {
            div { class: "accounts__gap", role: "status",
                p {
                    if lima_date(since) == on {
                        "El {day_month(on, today)} "
                    } else {
                        "Entre el {day_month(lima_date(since), today)} y el {day_month(on, today)} "
                    }
                    if gap.is_positive() {
                        "sobran {format_money(s.currency, gap)} por explicar: puede faltar un ingreso, o haber un gasto repetido."
                    } else {
                        "faltan {format_money(s.currency, gap.abs())} por explicar: puede ser un gasto que no anotaste, o un ingreso repetido."
                    }
                }
                div { class: "accounts__actions",
                    Button {
                        variant: Variant::Link,
                        onclick: {
                            let id = account.id.clone();
                            move |_| app.go(Route::Movements(MovementsQuery {
                                range: Some(Range::Days((lima_date(since) + Days::new(1)).min(on), on)),
                                account: Some(Pick::Is(id.clone())),
                                ..Default::default()
                            }))
                        },
                        "Revisar movimientos"
                    }
                    Button {
                        variant: Variant::Link,
                        onclick: {
                            let id = account.id.clone();
                            move |_| {
                                let done = app.write(|db| {
                                    let same = |c: &&Checked| c.at == s.checked_at && c.currency == s.currency;
                                    let history = accounts::history(db, &id)?;
                                    let Some(c) = history.iter().find(same) else { return Ok(false) };
                                    accounts::settle_gap(db, &id, c).map(|_| true)
                                });
                                if done == Some(true) {
                                    app.notify(if gap.is_positive() { "Se anotó como un ingreso" } else { "Se anotó como un gasto" });
                                }
                            }
                        },
                        "Anotarlo como un solo movimiento"
                    }
                }
            }
        }
    }
}

#[component]
fn Detail(account: Account, today: NaiveDate, onpanel: EventHandler<Panel>) -> Element {
    let app = use_app();
    let history = app.read(|db| accounts::history(db, &account.id))?;
    let (id, name, edited) = (account.id.clone(), account.name.clone(), account.clone());
    let many = history.len() > 1;
    rsx! {
        div { class: "accounts__detail",
            if let (Some(closing), Some(due)) = (account.closing_day, account.due_day) {
                p { class: "accounts__meta", "Cierra el {closing} de cada mes y se paga el {due}." }
            }
            if !history.is_empty() {
                Card { title: "Saldos comprobados",
                    ul { class: "accounts__history",
                        for c in history {
                            {
                                let (id, on) = (id.clone(), lima_date(c.at));
                                let amount = format_money(c.currency, c.balance);
                                let fits = match c.gap {
                                    None => String::new(),
                                    Some(Cents::ZERO) => "Cuadra".to_owned(),
                                    Some(g) => format!("No calza por {}", format_money(c.currency, g.abs())),
                                };
                                rsx! {
                                    li { key: "{c.currency.code()}{c.at}",
                                        span { "{short_date(on)}" }
                                        span { class: "accounts__history-amount", "{amount}" }
                                        span { class: "accounts__meta", if c.source == BalanceSource::Statement { "Estado de cuenta" } else { "Anotado por ti" } }
                                        span { class: if matches!(c.gap, Some(g) if g != Cents::ZERO) { "accounts__history-off" } else { "accounts__meta" }, "{fits}" }
                                        if many {
                                            Button {
                                                variant: Variant::DangerLink,
                                                label: "Quitar el saldo del {short_date(on)}",
                                                onclick: move |_| { app.write(|db| accounts::forget(db, &id, c.currency, c.at)); },
                                                "Quitar"
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
            div { class: "accounts__actions",
                Button { variant: Variant::Link, label: "Editar {name}", onclick: move |_| onpanel.call(Panel::Edit(edited.clone())), "Editar" }
                Button {
                    variant: Variant::DangerLink,
                    label: "Eliminar {name}",
                    onclick: move |_| {
                        let id = id.clone();
                        app.ask(
                            format!("¿Eliminar «{name}»?"),
                            "Se borran sus saldos. Sus movimientos se quedan, sin cuenta.",
                            "Eliminar",
                            move || if app.write(|db| accounts::delete(db, &id)).is_some() { app.notify("Cuenta eliminada") },
                        );
                    },
                    "Eliminar"
                }
            }
        }
    }
}

/// Lo que ya se sabe que va a entrar y a salir, y si alcanza.
#[component]
fn Ahead() -> Element {
    let app = use_app();
    let today = app.read(|db| Ok(db.today()))?;
    let all = app.read(|db| forecast::forecast(db, forecast::DAYS))?;
    rsx! {
        for f in all.into_iter().filter(|f| !f.events.is_empty()) {
            {
                let money = |c: Cents| format_money(f.currency, c);
                rsx! {
                    Card { key: "{f.currency.code()}", title: format!("Próximos {} días", forecast::DAYS),
                        p { class: "accounts__note",
                            "Hoy tienes {money(f.today)}. Con lo que ya tiene fecha, te quedarían "
                            strong { "{money(f.last)}" }
                            ". No cuenta otros gastos que hagas."
                        }
                        if let Some(day) = f.short_on {
                            p { class: "accounts__short", role: "status",
                                "El {day_month(day, today)} no te alcanzaría: te faltarían hasta {money(f.short_by)}."
                            }
                        }
                        ul { class: "accounts__ahead",
                            for (i, e) in f.events.iter().enumerate() {
                                li { key: "{i}",
                                    span { class: "accounts__meta", "{day_month(e.date, today)}" }
                                    span { "{e.label}" }
                                    span { class: "accounts__history-amount",
                                        if e.amount.is_positive() { "+" } else { "−" }
                                        "{money(e.amount.abs())}"
                                    }
                                    span { class: cx(&[("accounts__history-amount", true), ("accounts__history-off", e.after.0 < 0)]), "{money(e.after)}" }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

/// Lo que hay en cada cuenta, para el Resumen.
#[component]
pub fn AccountsCard() -> Element {
    let app = use_app();
    let list = app.read(|db| {
        accounts::list(db)?.into_iter().map(|a| accounts::standings(db, &a).map(|s| (a, s))).collect::<Result<Vec<_>, _>>()
    })?;
    if list.iter().all(|(_, s)| s.is_empty()) {
        return rsx! {};
    }
    let every: Vec<Standing> = list.iter().flat_map(|(_, s)| s.clone()).collect();
    let totals = app.read(|db| accounts::totals(db, &every))?;
    rsx! {
        Card { title: "Tus cuentas",
            Sums { totals }
            ul { class: "accounts__brief",
                for (a, standings) in list.into_iter().filter(|(_, s)| !s.is_empty()) {
                    li { key: "{a.id}",
                        button { r#type: "button", class: "accounts__brief-row", onclick: move |_| app.go(Route::Accounts),
                            span { "{a.name}" }
                            span { class: "accounts__brief-amount", {standings.iter().map(balance_text).collect::<Vec<_>>().join(" · ")} }
                        }
                    }
                }
            }
        }
    }
}
