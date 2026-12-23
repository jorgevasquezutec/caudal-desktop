//! Apartados: un porcentaje de cada ingreso para algo (diezmo, ahorro,
//! impuestos), lo que ya se apartó y el saldo mes a mes.

mod detail;
mod drawer;
mod mark;

use crate::ui::kit::{cx, Button, Chip, Empty, PageHead, ProgressBar, Variant};
use crate::ui::state::{use_app, App, Route};
use caudal_core::dates::{Period, MONTHS};
use caudal_core::models::Category;
use caudal_core::money::{format_money, Cents, Currency};
use caudal_core::services::allocations::{self, Allocation, IncomeScope, Totals, Year};
use caudal_core::services::categories;
use dioxus::prelude::*;
use mark::Target;

fn month_name(p: Period) -> &'static str {
    MONTHS[p.month as usize - 1]
}
/// "julio 2026"
fn month_year(p: Period) -> String {
    format!("{} {}", month_name(p), p.year)
}

/// Positivo falta y negativo está adelantado: se dice cuál, nunca un "-" suelto.
fn gap(currency: Currency, value: Cents, owed: &str) -> String {
    match value.0 {
        0 => "Al día".into(),
        1.. => format!("{owed} {}", format_money(currency, value)),
        _ => format!("{} adelantado", format_money(currency, -value)),
    }
}

/// "10% de cada ingreso · desde enero 2026"
fn scope_text(a: &Allocation) -> String {
    let base = match a.income_scope {
        IncomeScope::RhOnly => "recibos por honorarios",
        IncomeScope::All => "cada ingreso",
    };
    let tax = if a.rh_tax_first { format!(" (menos {}% de renta en los recibos)", a.rh_tax_percent.short()) } else { String::new() };
    format!("{}% de {base}{tax} · desde {}", a.percent.short(), month_year(a.starts_on))
}

/// Qué hace que este apartado se dé por cubierto.
fn paid_summary(a: &Allocation, categories: &[Category]) -> String {
    let mut parts = vec![];
    let names: Vec<&str> =
        a.payment_category_ids.iter().filter_map(|id| categories.iter().find(|c| c.id == *id)).map(|c| c.name.as_str()).collect();
    if !names.is_empty() {
        parts.push(format!("gastos en {}", names.join(", ")));
    }
    if !a.payment_counterparty_patterns.is_empty() {
        let quoted: Vec<String> = a.payment_counterparty_patterns.iter().map(|p| format!("«{p}»")).collect();
        parts.push(format!("comercio con {}", quoted.join(", ")));
    }
    if a.count_sunat_payments {
        parts.push("pagos a SUNAT y retenciones".into());
    }
    if !a.receipt_concepts.is_empty() {
        parts.push("recibos de donación".into());
    }
    parts.push("lo que marques a mano".into());
    format!("Cuenta como apartado: {}.", parts.join(" · "))
}

fn set_enabled(app: App, id: &str, enabled: bool) -> Option<Allocation> {
    app.write(|db| allocations::update(db, &Allocation { enabled, ..allocations::get(db, id)? }))
}

/// El último mes con movimiento: a inicios de mes el actual está vacío, y un
/// detalle vacío parece roto.
fn default_period(y: &Year, today: Period) -> Period {
    let active = |t: &Totals| t.due.is_positive() || t.paid.is_positive();
    y.months.iter().rev().find(|m| m.period <= today && m.by_currency.values().any(active)).map_or(today, |m| m.period)
}

#[component]
pub fn Allocations() -> Element {
    let app = use_app();
    let today = app.read(|db| Ok(Period::of_date(db.today())))?;
    let mut year = use_signal(|| today.year);
    let mut chosen = use_signal(|| None::<String>);
    // `None` hasta que se elige un mes: vale `default_period`.
    let mut picked = use_signal(|| None::<Period>);
    // Con `id` vacío es uno nuevo.
    let mut editing = use_signal(|| None::<Allocation>);
    let mut marking = use_signal(|| None::<Target>);

    let years = app.read(|db| allocations::summary(db, year(), true))?;
    let all_categories = app.read(categories::list)?;
    let selected = years
        .iter()
        .find(|y| Some(&y.allocation.id) == chosen.read().as_ref())
        .or_else(|| years.iter().find(|y| y.allocation.enabled))
        .or(years.first())
        .cloned();
    let add = move |_| editing.set(Some(Allocation::draft("", Period { month: 1, ..today })));

    let ids: Vec<String> = years.iter().map(|y| y.allocation.id.clone()).collect();
    let shift = move |from: usize, to: usize| {
        let mut ids = ids.clone();
        ids.swap(from, to);
        app.write(|db| allocations::reorder(db, &ids));
    };

    rsx! {
        PageHead {
            title: "Apartados",
            lead: "Un porcentaje de cada ingreso que apartas para algo: el diezmo, el ahorro, los impuestos. El Resumen te dice cada mes cuánto te corresponde y cuánto ya apartaste.",
            if !years.is_empty() {
                Button { onclick: add, "Nuevo apartado" }
            }
        }
        if years.is_empty() {
            Empty {
                title: "Aún no tienes apartados.",
                text: "Crea uno, por ejemplo «Diezmo» con 10%, y di qué gastos cuentan como ya apartados.",
                Button { onclick: add, "Crear el primero" }
            }
        } else {
            div { class: "page__stack",
                ul { class: "apartados__list", aria_label: "Tus apartados",
                    for (i, y) in years.iter().enumerate() {
                        Item {
                            key: "{y.allocation.id}",
                            allocation: y.allocation.clone(),
                            summary: paid_summary(&y.allocation, &all_categories),
                            selected: selected.as_ref().is_some_and(|s| s.allocation.id == y.allocation.id),
                            position: i,
                            count: years.len(),
                            onselect: move |id| {
                                chosen.set(Some(id));
                                picked.set(None);
                            },
                            onedit: move |a| editing.set(Some(a)),
                            onmove: { let shift = shift.clone(); move |to| shift(i, to) },
                        }
                    }
                }
                if let Some(y) = selected.filter(|y| y.allocation.percent.0 > 0) {
                    if year() == today.year {
                        Now { year: y.clone(), today, onmark: move |t| marking.set(Some(t)) }
                    }
                    div { class: "apartados__years",
                        for n in [today.year, today.year - 1] {
                            Chip {
                                key: "{n}",
                                label: n.to_string(),
                                active: year() == n,
                                onclick: move |_| {
                                    year.set(n);
                                    picked.set(None);
                                },
                            }
                        }
                    }
                    {
                        // De un año pasado, el último mes: el saldo con el que cerró.
                        let period = picked().unwrap_or_else(|| if year() == today.year { default_period(&y, today) } else { Period { year: year(), month: 12 } });
                        rsx! {
                            for currency in y.currencies.iter().copied() {
                                Months {
                                    key: "{currency.code()}",
                                    year: y.clone(),
                                    currency,
                                    today,
                                    period,
                                    onpick: move |p| picked.set(Some(p)),
                                    onmark: move |t| marking.set(Some(t)),
                                }
                            }
                            detail::Detail { allocation: y.allocation.clone(), period, categories: all_categories.clone() }
                        }
                    }
                }
                p { class: "apartados__footnote",
                    "Los ingresos «no contabilizados» no cuentan. "
                    button { r#type: "button", class: "apartados__link", onclick: move |_| app.go(Route::Rules), "Categorías y reglas" }
                }
            }
        }
        if let Some(target) = marking() {
            mark::MarkDrawer {
                key: "{target.period}",
                target,
                onclose: move |_| marking.set(None),
                onsaved: move |p| {
                    marking.set(None);
                    picked.set(Some(p));
                },
            }
        }
        if let Some(allocation) = editing() {
            drawer::AllocationDrawer {
                key: "{allocation.id}",
                allocation,
                categories: all_categories,
                today,
                onclose: move |_| editing.set(None),
                onsaved: move |id| {
                    editing.set(None);
                    chosen.set(Some(id));
                },
            }
        }
    }
}

#[component]
fn Item(
    allocation: Allocation,
    summary: String,
    selected: bool,
    position: usize,
    count: usize,
    onselect: EventHandler<String>,
    onedit: EventHandler<Allocation>,
    onmove: EventHandler<usize>,
) -> Element {
    let app = use_app();
    let a = allocation;
    let defined = a.percent.0 > 0;
    let class =
        cx(&[("apartados__item", true), ("apartados__item-selected", selected), ("apartados__item-off", !a.enabled)]);
    let (id, switched, edited) = (a.id.clone(), a.clone(), a.clone());
    rsx! {
        li { class,
            div { class: "apartados__item-main",
                button {
                    r#type: "button",
                    class: "apartados__item-name",
                    aria_pressed: selected,
                    onclick: move |_| onselect.call(id.clone()),
                    "{a.name}"
                }
                if defined {
                    p { class: "apartados__item-line", "{scope_text(&a)}" }
                    p { class: "apartados__item-sub", "{summary}" }
                } else {
                    p { class: "apartados__item-line",
                        strong { "Define el porcentaje" }
                        " para que empiece a contar."
                    }
                }
            }
            div { class: "apartados__item-actions",
                if count > 1 {
                    div { class: "apartados__order",
                        button {
                            r#type: "button",
                            class: "apartados__arrow",
                            aria_label: "Subir {a.name}",
                            disabled: position == 0,
                            onclick: move |_| onmove.call(position - 1),
                            "↑"
                        }
                        button {
                            r#type: "button",
                            class: "apartados__arrow",
                            aria_label: "Bajar {a.name}",
                            disabled: position + 1 == count,
                            onclick: move |_| onmove.call(position + 1),
                            "↓"
                        }
                    }
                }
                label { class: "apartados__switch",
                    input {
                        r#type: "checkbox",
                        role: "switch",
                        checked: a.enabled,
                        onchange: move |e| {
                            let (on, id) = (e.checked(), switched.id.clone());
                            if set_enabled(app, &id, on).is_some() {
                                let done = if on { "activado" } else { "apagado" };
                                app.notify_action(format!("{} {done}", switched.name), "Deshacer", move || { set_enabled(app, &id, !on); });
                            }
                        },
                    }
                    span { "Activo" }
                    span { class: "apartados__sr-only", " {a.name}" }
                }
                Button { variant: Variant::Secondary, onclick: move |_| onedit.call(edited.clone()),
                    if defined { "Editar" } else { "Definir" }
                    span { class: "apartados__sr-only", " {a.name}" }
                }
            }
        }
    }
}

/// El mes actual en una frase, el saldo total y el botón para registrarlo.
#[component]
fn Now(year: Year, today: Period, onmark: EventHandler<Target>) -> Element {
    let a = year.allocation;
    let rows: Vec<(Currency, Totals)> = year
        .months
        .iter()
        .filter(|m| m.period == today && today >= a.starts_on)
        .flat_map(|m| m.by_currency.iter().map(|(c, t)| (*c, *t)))
        .filter(|(_, t)| *t != Totals::default())
        .collect();
    // El mes actual todavía no quedó corto: lo que le falta ya se dice aparte.
    let past: Vec<_> = year.months.into_iter().filter(|m| (a.starts_on..today).contains(&m.period)).collect();
    if rows.is_empty() {
        return rsx! {};
    }
    let label = today.label();
    let month = label.split(' ').next().unwrap_or_default();
    let name = &a.name;
    rsx! {
        section { class: "apartados__now", aria_labelledby: "apartado-ahora",
            h2 { id: "apartado-ahora", class: "apartados__sr-only", "{name} este mes" }
            for (currency, t) in rows {
                {
                    let money = |v: Cents| format_money(currency, v);
                    let pending = |m: &allocations::Month| m.by_currency.get(&currency).map_or(0, |t| t.pending.0);
                    let active = t.due.is_positive() || t.paid.is_positive();
                    let statement = match t.balance.0 {
                        _ if active => format!("{month}: te toca {} de {name} y ya apartaste {}.", money(t.due), money(t.paid)),
                        0 => format!("{name}: estás al día."),
                        1.. => format!("{name}: debes {} en total.", money(t.balance)),
                        _ => format!("{name}: vas {} adelantado.", money(-t.balance)),
                    };
                    let this_month = match t.pending.0 {
                        0 => "Este mes está al día".to_owned(),
                        1.. => format!("Falta {} este mes", money(t.pending)),
                        _ => format!("Este mes vas {} adelantado", money(-t.pending)),
                    };
                    let overall = match t.balance.0 {
                        0 => "en total estás al día.".to_owned(),
                        1.. => format!("en total debes {} desde {}.", money(t.balance), month_year(a.starts_on)),
                        _ => format!("en total vas {} adelantado.", money(-t.balance)),
                    };
                    let mut detail = if active { format!("{this_month} · {overall}") } else { format!("{month} todavía no tiene ingresos.") };
                    // Solo los nombres: los meses adelantados compensan a estos, así que
                    // sus montos no suman el saldo y confundirían.
                    let short: Vec<&str> = past.iter().filter(|m| pending(m) > 0).map(|m| month_name(m.period)).collect();
                    if let (true, Some((last, rest))) = (t.balance.is_positive(), short.split_last()) {
                        detail += &if rest.is_empty() { format!(" Quedó corto {last}") } else { format!(" Quedaron cortos {} y {last}", rest.join(", ")) };
                        detail += if past.iter().any(|m| pending(m) < 0) { "; los meses adelantados lo compensan en parte." } else { "." };
                    }
                    // Lo que falta del mes, o todo el saldo si otros quedaron cortos.
                    let to_mark = t.pending.max(t.balance);
                    let target = Target {
                        id: a.id.clone(),
                        name: name.clone(),
                        period: today,
                        currency,
                        amount: to_mark,
                        lead: (t.balance > t.pending)
                            .then(|| format!("{name}: debes {} en total. Lo que marques cuenta en {}.", money(t.balance), month_name(today))),
                    };
                    let progress = if t.due.is_positive() { t.paid.ratio(t.due) } else { 1.0 };
                    rsx! {
                        div { key: "{currency.code()}", class: "apartados__now-row",
                            div { class: "apartados__now-text",
                                p { class: "apartados__now-statement", "{statement}" }
                                if active {
                                    ProgressBar { value: progress, label: "{name}: apartaste {money(t.paid)} de {money(t.due)}" }
                                }
                                p { class: "apartados__now-detail", "{detail}" }
                            }
                            if to_mark.is_positive() {
                                Button { onclick: move |_| onmark.call(target.clone()), "Ya lo aparté" }
                            }
                        }
                    }
                }
            }
        }
    }
}

/// Los doce meses en una moneda.
#[component]
fn Months(
    year: Year,
    currency: Currency,
    today: Period,
    period: Period,
    onpick: EventHandler<Period>,
    onmark: EventHandler<Target>,
) -> Element {
    let a = year.allocation;
    let suffix = match currency {
        _ if year.currencies.len() < 2 => "",
        Currency::Pen => " · Soles",
        Currency::Usd => " · Dólares",
    };
    rsx! {
        section { class: "apartados__section",
            h2 { "{a.name} · mes a mes{suffix}" }
            div { class: "table__frame",
                div { class: "table__scroll",
                    table { class: "table__table",
                        thead {
                            tr {
                                th { "Mes" }
                                th { class: "table__right", "Te corresponde" }
                                th { class: "table__right", "Apartaste" }
                                th { class: "table__right", "Del mes" }
                                th { class: "table__right", "Saldo" }
                                th { span { class: "apartados__sr-only", "Acciones" } }
                            }
                        }
                        tbody {
                            for m in year.months {
                                {
                                    let t = m.by_currency.get(&currency).copied().unwrap_or_default();
                                    let blank = m.period < a.starts_on || t == Totals::default();
                                    let cell = |text: String| if blank { "—".to_owned() } else { text };
                                    let cells = [
                                        cell(format_money(currency, t.due)),
                                        cell(format_money(currency, t.paid)),
                                        cell(gap(currency, t.pending, "Falta")),
                                        cell(gap(currency, t.balance, "Debes")),
                                    ];
                                    // Los meses de este año se saldan arriba, contra el saldo: un mes
                                    // corto puede estar ya cubierto por otro adelantado, y marcarlo
                                    // de nuevo lo contaría dos veces.
                                    let can_mark = m.period.year < today.year && !blank && t.pending.is_positive();
                                    let target = Target { id: a.id.clone(), name: a.name.clone(), period: m.period, currency, amount: t.pending, lead: None };
                                    let active = m.period == period;
                                    rsx! {
                                        tr { key: "{m.period}", class: cx(&[("table__muted", blank || m.period > today)]),
                                            td {
                                                button {
                                                    r#type: "button",
                                                    class: cx(&[("apartados__month-button", true), ("apartados__month-active", active)]),
                                                    aria_pressed: active,
                                                    onclick: move |_| onpick.call(m.period),
                                                    "{month_name(m.period)}"
                                                    span { class: "apartados__month-chevron", aria_hidden: true, "›" }
                                                }
                                            }
                                            for (i, text) in cells.into_iter().enumerate() {
                                                td { key: "{i}", class: "table__right", "{text}" }
                                            }
                                            td { class: "table__right",
                                                if can_mark {
                                                    Button { variant: Variant::Secondary, onclick: move |_| onmark.call(target.clone()),
                                                        "Ya lo aparté"
                                                        span { class: "apartados__sr-only", " en {month_name(m.period)}" }
                                                    }
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}
