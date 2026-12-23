//! Presupuesto: cuánto se quiere gastar al mes y cuánto queda.

use crate::ui::kit::{cx, parse_amount, Button, Card, Checkbox, Drawer, Empty, PeriodNav, Screen, Segmented, SelectField, TextField, Variant};
use crate::ui::state::{use_app, App, MovementsQuery, Range, Route};
use caudal_core::dates::{Period, MONTHS};
use caudal_core::models::MovementKind;
use caudal_core::money::{format_money, Cents, Currency};
use caudal_core::services::budgets::{self, Budget, Progress, Suggestion};
use caudal_core::services::movements::Pick;
use caudal_core::services::{categories, changes};
use chrono::Datelike;
use dioxus::prelude::*;

fn month_name(p: Period) -> &'static str {
    MONTHS[p.month as usize - 1]
}

/// "Te quedan S/ 320.00 (S/ 35.00 por día)". `days_left` cuenta hoy; `None` = mes cerrado.
fn left_text(p: &Progress, days_left: Option<i64>) -> String {
    let money = |c: Cents| format_money(p.budget.currency, c);
    match (p.left.0, days_left) {
        (i64::MIN..=-1, _) => format!("Te pasaste por {}", money(p.left.abs())),
        (0, _) => "Justo en el límite".into(),
        (_, None) => format!("Sobraron {}", money(p.left)),
        (_, Some(1)) => format!("Te quedan {} para hoy", money(p.left)),
        (left, Some(days)) => format!("Te quedan {} ({} por día)", money(p.left), money(Cents(left / days.max(1)))),
    }
}

/// Los días que faltan del mes, con hoy; `None` si ya cerró.
fn days_left(period: Period, today: chrono::NaiveDate) -> Option<i64> {
    let current = Period::of_date(today);
    match period.cmp(&current) {
        std::cmp::Ordering::Less => None,
        std::cmp::Ordering::Equal => Some(i64::from(period.days()) - i64::from(today.day()) + 1),
        std::cmp::Ordering::Greater => Some(i64::from(period.days())),
    }
}

/// Lo que se está creando o cambiando.
#[derive(Clone, PartialEq)]
struct Editing {
    budget: Option<Budget>,
    /// Al agregar desde una sugerencia.
    suggested: Option<Suggestion>,
}

#[component]
pub fn Budgets() -> Element {
    let app = use_app();
    let today = app.read(|db| Ok(db.today()))?;
    let current = Period::of_date(today);
    let mut period = use_signal(|| current);
    let mut editing = use_signal(|| None::<Editing>);
    let list = app.read(|db| budgets::progress(db, period()))?;
    // Un mes que ya pasó se mira; se cambia desde el actual.
    let closed = period() < current;
    let main = list.first().map_or(Currency::Pen, |p| p.budget.currency);
    let missing = if closed { vec![] } else { app.read(|db| budgets::suggestions(db, main, period()))? };
    let none = list.is_empty();
    let add = move |_| editing.set(Some(Editing { budget: None, suggested: None }));
    let all = missing.clone();
    rsx! {
        Screen {
            title: "Presupuesto",
            lead: "Cuánto quieres gastar cada mes, por categoría o en total. Es solo una guía: nada se bloquea si te pasas.",
            tools: rsx! {
                PeriodNav { month: Some(period()), current, onchange: move |p| period.set(p),
                    span { class: "budgets__month", "{period().label()}" }
                }
            },
            actions: rsx! {
                if !closed && !none {
                    Button { onclick: add, "+ Nuevo presupuesto" }
                }
            },
            if none {
                if closed {
                    Empty { title: "En {month_name(period())} no tenías presupuesto." }
                } else {
                    Empty {
                        title: "Ponle un límite a tus gastos del mes",
                        text: "Empieza con lo que sueles gastar y ajústalo, o ponle uno solo a todo el mes.",
                        div { class: "budgets__actions",
                            if !all.is_empty() {
                                Button {
                                    onclick: move |_| { use_usual(app, &all, main, period()); },
                                    "Usar lo que suelo gastar"
                                }
                            }
                            Button { variant: Variant::Secondary, onclick: add, "Crear uno" }
                        }
                    }
                }
            } else {
                ul { class: "page__list",
                    for p in list.iter().cloned() {
                        Item {
                            key: "{p.budget.category_id:?}{p.budget.currency.code()}",
                            progress: p,
                            period: period(),
                            today,
                            onedit: move |b| editing.set(Some(Editing { budget: Some(b), suggested: None })),
                        }
                    }
                }
            }
            if !missing.is_empty() {
                Card { title: "Sin presupuesto",
                    p { class: "budgets__note", "Lo que sueles gastar al mes en estas categorías." }
                    ul { class: "budgets__missing",
                        for s in missing {
                            li { key: "{s.category_id}",
                                span { "{s.name}" }
                                span { class: "budgets__missing-amount", {format_money(main, s.amount)} }
                                Button {
                                    variant: Variant::Link,
                                    label: "Poner presupuesto a {s.name}",
                                    onclick: move |_| editing.set(Some(Editing { budget: None, suggested: Some(s.clone()) })),
                                    "Agregar"
                                }
                            }
                        }
                    }
                }
            }
        }
        if let Some(e) = editing() {
            BudgetDrawer { editing: e, period: period(), currency: main, onclose: move |()| editing.set(None) }
        }
    }
}

fn use_usual(app: App, all: &[Suggestion], currency: Currency, period: Period) {
    let made = app.write(|db| {
        let (_, undo) = changes::undoable(db, || {
            all.iter().try_for_each(|s| budgets::set(db, Some(&s.category_id), currency, s.amount, false, period))
        })?;
        Ok(undo)
    });
    if let Some(undo) = made {
        app.notify_action("Presupuesto creado: ajústalo a tu gusto", "Deshacer", move || { app.write(|db| undo.apply(db)); });
    }
}

/// La barra: lo gastado, y una marca donde va el mes.
#[component]
fn Bar(progress: Progress, pace: Option<f64>) -> Element {
    let limit = progress.limit();
    let used = if limit.is_positive() { progress.spent.ratio(limit) } else { 1.0 };
    let percent = (used * 100.0).round() as i64;
    let width = percent.clamp(0, 100);
    let class = cx(&[("budgets__fill", true), ("budgets__fill-over", progress.left.0 < 0), ("budgets__fill-close", progress.left.0 >= 0 && percent >= 90)]);
    rsx! {
        div { class: "budgets__track", role: "progressbar", aria_label: "Gastado de {progress.budget.name}", aria_valuemin: 0, aria_valuemax: 100, aria_valuenow: width,
            div { class, style: "width:{width}%" }
            if let Some(at) = pace {
                span { class: "budgets__pace", style: "left:{at * 100.0:.1}%", title: "Lo que va del mes" }
            }
        }
    }
}

#[component]
fn Item(progress: Progress, period: Period, today: chrono::NaiveDate, onedit: EventHandler<Budget>) -> Element {
    let app = use_app();
    let p = progress;
    let b = p.budget.clone();
    let days = days_left(period, today);
    let pace = (Period::of_date(today) == period).then(|| f64::from(today.day()) / f64::from(period.days()));
    let money = |c: Cents| format_money(b.currency, c);
    let query = MovementsQuery {
        range: Some(Range::Month(period)),
        kind: Some(MovementKind::Expense),
        currency: Some(b.currency),
        category: b.category_id.clone().map(Pick::Is),
        ..Default::default()
    };
    let edited = b.clone();
    let closed = days.is_none();
    rsx! {
        li { class: "budgets__item",
            div { class: "budgets__top",
                span { class: "budgets__name", "{b.name}" }
                span { class: "budgets__amounts",
                    strong { "{money(p.spent)}" }
                    " de {money(p.limit().max(Cents::ZERO))}"
                }
            }
            Bar { progress: p.clone(), pace }
            div { class: "budgets__bottom",
                span { class: cx(&[("budgets__left", true), ("budgets__left-over", p.left.0 < 0)]), "{left_text(&p, days)}" }
                if p.carried != Cents::ZERO {
                    span { class: "budgets__note",
                        if p.carried.is_positive() { "Incluye {money(p.carried)} que sobraron de antes" } else { "Descuenta {money(p.carried.abs())} que gastaste de más antes" }
                    }
                }
                span { class: "budgets__links",
                    Button { variant: Variant::Link, label: "Ver gastos de {b.name}", onclick: move |_| app.go(Route::Movements(query.clone())), "Ver gastos" }
                    if !closed {
                        Button { variant: Variant::Link, label: "Editar presupuesto de {b.name}", onclick: move |_| onedit.call(edited.clone()), "Editar" }
                    }
                }
            }
        }
    }
}

#[component]
fn BudgetDrawer(editing: Editing, period: Period, currency: Currency, onclose: EventHandler<()>) -> Element {
    let app = use_app();
    let Editing { budget, suggested } = editing;
    let all = app.read(categories::list)?;
    let taken = app.read(|db| budgets::progress(db, period))?;
    let mut money = use_signal(|| budget.as_ref().map_or(currency, |b| b.currency));
    let mut category = use_signal(|| suggested.as_ref().map(|s| s.category_id.clone()).unwrap_or_default());
    let mut amount = use_signal(|| {
        let known = budget.as_ref().map(|b| b.amount).or(suggested.as_ref().map(|s| s.amount));
        known.map(|a| a.to_string()).unwrap_or_default()
    });
    let mut carry = use_signal(|| budget.as_ref().is_some_and(|b| b.carry));
    let mut error = use_signal(|| None::<String>);
    let free = |id: Option<&str>| !taken.iter().any(|p| p.budget.category_id.as_deref() == id && p.budget.currency == money());
    let mut options = vec![(String::new(), "Todo el mes".to_owned())];
    options.retain(|_| free(None));
    options.extend(all.iter().filter(|c| c.kind == MovementKind::Expense && free(Some(&c.id))).map(|c| (c.id.clone(), c.name.clone())));
    let first = options.first().map(|(id, _)| id.clone()).unwrap_or_default();
    // Si la elegida ya tiene presupuesto en esa moneda, vale la primera libre.
    let chosen = if options.iter().any(|(id, _)| *id == category()) { category() } else { first };
    let (old, target) = (budget.clone(), chosen.clone());
    let save = move |e: FormEvent| {
        e.prevent_default();
        let Some(value) = parse_amount(&amount.read()) else {
            return error.set(Some("Escribe un monto mayor que cero, como 800".into()));
        };
        let id = match &old {
            Some(b) => b.category_id.clone(),
            None => Some(target.clone()).filter(|c| !c.is_empty()),
        };
        match app.try_write(|db| budgets::set(db, id.as_deref(), money(), value, carry(), period)) {
            Ok(()) => {
                app.notify("Presupuesto guardado");
                onclose.call(());
            }
            Err(e) => error.set(Some(e)),
        }
    };
    let title = budget.as_ref().map_or_else(|| "Nuevo presupuesto".to_owned(), |b| format!("Presupuesto: {}", b.name));
    let removed = budget.clone();
    rsx! {
        Drawer { title, onclose,
            form { style: "display:contents", onsubmit: save,
                if budget.is_none() {
                    SelectField { label: "Para", value: chosen, options, onchange: move |v| category.set(v) }
                    Segmented {
                        label: "Moneda",
                        options: vec![(Currency::Pen, "S/"), (Currency::Usd, "US$")],
                        value: money(),
                        onchange: move |c| money.set(c),
                    }
                }
                TextField { label: "Cuánto al mes", placeholder: "0.00", autofocus: true, value: amount(), oninput: move |v| amount.set(v) }
                Checkbox { label: "Lo que sobra o gasto de más pasa al mes siguiente", checked: carry(), onchange: move |v| carry.set(v) }
                p { class: "add-movement-drawer__hint", "Vale desde {month_name(period)} en adelante. Los meses anteriores no cambian." }
                if let Some(e) = error() {
                    p { class: "add-movement-drawer__error", role: "alert", "{e}" }
                }
                div { class: "form__actions",
                    if let Some(b) = removed {
                        Button {
                            variant: Variant::DangerLink,
                            onclick: move |_| {
                                let quit = app.write(|db| {
                                    let (_, undo) = changes::undoable(db, || budgets::remove(db, b.category_id.as_deref(), b.currency, period))?;
                                    Ok(undo)
                                });
                                if let Some(undo) = quit {
                                    app.notify_action("Presupuesto quitado", "Deshacer", move || { app.write(|db| undo.apply(db)); });
                                    onclose.call(());
                                }
                            },
                            "Quitar"
                        }
                    }
                    Button { variant: Variant::Secondary, onclick: move |_| onclose.call(()), "Cancelar" }
                    Button { submit: true, "Guardar" }
                }
            }
        }
    }
}

/// Cómo va el presupuesto del mes, para el Resumen: primero lo que más se gastó.
#[component]
pub fn BudgetCard(period: Period) -> Element {
    let app = use_app();
    let today = app.read(|db| Ok(db.today()))?;
    let list = app.read(|db| budgets::progress(db, period))?;
    if list.is_empty() {
        return rsx! {};
    }
    let days = days_left(period, today);
    let pace = (Period::of_date(today) == period).then(|| f64::from(today.day()) / f64::from(period.days()));
    let more = list.len().saturating_sub(5);
    rsx! {
        Card { title: "Presupuesto",
            ul { class: "budgets__brief",
                for p in list.into_iter().take(5) {
                    li { key: "{p.budget.category_id:?}{p.budget.currency.code()}",
                        div { class: "budgets__top",
                            span { "{p.budget.name}" }
                            span { class: cx(&[("budgets__left", true), ("budgets__left-over", p.left.0 < 0)]), "{left_text(&p, days)}" }
                        }
                        Bar { progress: p.clone(), pace }
                    }
                }
            }
            Button { variant: Variant::Link, onclick: move |_| app.go(Route::Budgets),
                if more > 0 { "Ver los otros {more}" } else { "Ver presupuesto" }
            }
        }
    }
}
