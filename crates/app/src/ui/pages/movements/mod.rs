//! Movimientos: la lista con sus filtros. Los filtros viven en la ruta, así
//! otras pantallas pueden abrir la lista ya filtrada.

mod add;
mod attachments;
mod detail;
pub mod filters;
mod shortcuts;
mod table;

pub use add::AddMovement;
pub use detail::MovementDetail;

use super::dashboard::allocations::AllocationsSummary;
use crate::ui::files;
use crate::ui::kit::{Button, ColumnChart, MonthNav, Series, Tabs, Variant, CRITICAL, GOOD};
use crate::ui::pickers::{offer_rule, MonthSummary, RuleOffer, RuleOfferBar};
use crate::ui::state::{use_app, App, MovementsQuery, Range, Route};
use caudal_core::dates::{short_date, Period};
use caudal_core::models::{Movement, MovementKind};
use caudal_core::money::{format_money, Cents, Currency};
use caudal_core::services::movements::{self, Bulk, Filter};
use caudal_core::services::{categories, exclusion, export, receivables, repeated, reports, statement_pdf, tags};
use dioxus::prelude::*;
use std::collections::HashSet;

const PAGE: usize = 60;

/// Pestañas de la familia Movimientos.
#[component]
pub fn MovementsTabs(active: Route) -> Element {
    let app = use_app();
    let pending = app.read(repeated::waiting)?;
    let owed = app.read(receivables::list_open)?.len();
    let counted = |label: &str, n: usize| if n > 0 { format!("{label} ({n})") } else { label.to_owned() };
    let items = vec![
        (Route::Movements(MovementsQuery::default()), "Todos".to_owned()),
        (Route::Review, counted("Por revisar", pending)),
        (Route::Receivables, counted("Por cobrar", owed)),
        (Route::People, "Personas".into()),
    ];
    rsx! {
        Tabs { label: "Movimientos", items, active, onselect: move |r| app.go(r) }
    }
}

pub fn filter_of(q: &MovementsQuery, current: Period) -> Filter {
    let mut f = match q.range.unwrap_or(Range::Month(current)) {
        Range::Month(p) => Filter::month(p),
        Range::Days(from, to) => Filter::days(from, to),
        Range::All => Filter::default(),
    };
    f.kind = q.kind;
    f.currency = q.currency;
    f.category = q.category.clone();
    f.tag = q.tag.clone();
    f.provider = q.provider.clone();
    f.excluded = q.excluded;
    f.query = Some(q.search.trim().to_owned()).filter(|s| !s.is_empty());
    f
}

/// Aplica un cambio a varios y ofrece deshacerlo.
pub fn apply_bulk(app: App, ids: &[String], change: &Bulk, done: impl Into<String>) -> bool {
    let before: Vec<Movement> =
        app.peek(|db| Ok(ids.iter().filter_map(|id| movements::get(db, id).ok()).collect())).unwrap_or_default();
    let Some(skipped) = app.write(|db| movements::bulk(db, ids, change)) else { return false };
    let mut text = done.into();
    if !skipped.is_empty() {
        text += &format!(" ({} no cambiaron: la categoría es de otro tipo)", skipped.len());
    }
    app.notify_action(text, "Deshacer", move || {
        app.write(|db| movements::restore(db, &before));
    });
    true
}

/// Cambia la categoría de uno, con deshacer y la oferta de crear una regla.
pub fn recategorize(app: App, movement: &Movement, category_id: Option<String>, mut offer: Signal<Option<RuleOffer>>) {
    if movement.category_id == category_id {
        return;
    }
    let name = category_id.as_ref().and_then(|id| app.peek(|db| categories::get(db, id))).map(|c| c.name);
    let done = name.map_or("Categoría quitada".to_owned(), |n| format!("Categoría cambiada a {n}"));
    let change = Bulk { category_id: Some(category_id.clone()), ..Default::default() };
    if apply_bulk(app, std::slice::from_ref(&movement.id), &change, done) {
        offer.set(category_id.and_then(|id| offer_rule(app, movement, &id)));
    }
}

#[component]
pub fn Movements(query: MovementsQuery) -> Element {
    let app = use_app();
    let current = app.read(|db| Ok(Period::of_date(db.today())))?;
    let range = query.range.unwrap_or(Range::Month(current));
    let filter = filter_of(&query, current);
    let all_categories = app.read(categories::list)?;
    let all_tags = app.read(tags::list)?;

    let mut shown = use_signal(|| PAGE);
    let mut selected = use_signal(HashSet::<String>::new);
    let mut open = use_signal(|| None::<String>);
    let mut adding = use_signal(|| false);
    let offer = use_signal(|| None::<RuleOffer>);

    // Con otros filtros es otra lista: ni la selección ni la página siguen valiendo.
    let mut seen = use_signal(|| query.clone());
    if *seen.peek() != query {
        seen.set(query.clone());
        shown.set(PAGE);
        selected.set(HashSet::new());
    }

    // Uno más de los que se muestran, para saber si hay más.
    let mut items = app.read(|db| movements::list(db, &Filter { limit: Some(shown() + 1), ..filter.clone() }))?;
    let more = items.len() > shown();
    items.truncate(shown());

    let set = {
        let query = query.clone();
        move |range: Range| app.go(Route::Movements(MovementsQuery { range: Some(range), ..query.clone() }))
    };
    let narrowed = query.kind.is_some()
        || query.currency.is_some()
        || query.category.is_some()
        || query.tag.is_some()
        || query.provider.is_some()
        || query.excluded.is_some()
        || !query.search.trim().is_empty();
    let month = match range {
        Range::Month(p) => Some(p),
        _ => None,
    };
    let default_date = app.read(|db| {
        let viewed = match range {
            Range::Month(p) => Some(p),
            Range::Days(from, _) => Some(Period::of_date(from)),
            Range::All => None,
        };
        Ok(movements::default_date(viewed, db.today()))
    })?;
    // Por su id y no entre las filas que se ven: si llega un correo, todas se corren.
    let detail = app.read(|db| Ok(open().and_then(|id| movements::get(db, &id).ok())))?;
    let mut picked: Vec<Movement> =
        app.read(|db| Ok(selected.read().iter().filter_map(|id| movements::get(db, id).ok()).collect()))?;
    picked.sort_by(|a, b| (b.occurred_at, &b.id).cmp(&(a.occurred_at, &a.id)));
    let empty = if narrowed {
        "Ningún movimiento con estos filtros."
    } else if range == Range::All {
        "Todavía no registraste movimientos."
    } else {
        "Sin movimientos en este período."
    };
    let file_period = match range {
        Range::Month(p) => format!("-{p}"),
        Range::Days(a, b) => format!("-{a}_{b}"),
        Range::All => String::new(),
    };
    let show_month = set.clone();
    let back_to_month = set.clone();
    let clear_month = set.clone();
    let pick_month = set.clone();
    let (pdf_filter, pdf_period) = (filter.clone(), file_period.clone());
    let export_filter = filter.clone();

    rsx! {
        div { class: "movements__page",
            div { class: "movements__page-head",
                h1 { "Movimientos" }
                div { class: "movements__page-head-actions",
                    match range {
                        Range::Days(from, to) => rsx! {
                            div { class: "movements__custom-range",
                                span { class: "movements__custom-range-label", "{short_date(from)} – {short_date(to)}" }
                                button { r#type: "button", class: "movements__custom-range-back", onclick: move |_| back_to_month(Range::Month(current)), "Este mes" }
                            }
                        },
                        Range::All => rsx! {
                            div { class: "movements__custom-range",
                                span { class: "movements__custom-range-label", "Todos los meses" }
                                button { r#type: "button", class: "movements__custom-range-back", onclick: move |_| back_to_month(Range::Month(current)), "Este mes" }
                            }
                        },
                        Range::Month(period) => rsx! {
                            MonthNav { period, current, onchange: move |p| show_month(Range::Month(p)) }
                        },
                    }
                    Button {
                        variant: Variant::Secondary,
                        disabled: items.is_empty(),
                        onclick: move |_| {
                            let (filter, name) = (pdf_filter.clone(), format!("estado-de-cuenta{pdf_period}.pdf"));
                            async move {
                                let pdf = app.peek(|db| {
                                    let owner = exclusion::own_names(db)?.into_iter().next();
                                    statement_pdf::export(db, &filter, owner.as_deref())
                                });
                                if let Some(pdf) = pdf {
                                    files::save(app, &name, pdf).await;
                                }
                            }
                        },
                        "Exportar PDF"
                    }
                    Button {
                        variant: Variant::Secondary,
                        disabled: items.is_empty(),
                        onclick: move |_| {
                            let (filter, name) = (export_filter.clone(), format!("movimientos{file_period}.csv"));
                            async move {
                                if let Some(csv) = app.peek(|db| export::movements_csv(db, &filter)) {
                                    files::save(app, &name, csv.into_bytes()).await;
                                }
                            }
                        },
                        "Exportar CSV"
                    }
                    Button { onclick: move |_| adding.set(true), "+ Nuevo movimiento" }
                }
            }
            MovementsTabs { active: Route::Movements(MovementsQuery::default()) }
            if range != Range::All {
                button { r#type: "button", class: "movements__clear-month", onclick: move |_| clear_month(Range::All), "Ver todos los meses" }
            }
            filters::Filters { query: query.clone(), range, categories: all_categories.clone(), tags: all_tags.clone() }
            // Los apartados son del mes entero: con filtros no hablarían de lo que se ve.
            Totals { filter: filter.clone(), month: month.filter(|_| !narrowed) }
            if narrowed {
                Trend { query: query.clone(), active: month, end: month.unwrap_or(current), onpick: move |p| pick_month(Range::Month(p)) }
            }
            table::Table {
                items,
                categories: all_categories.clone(),
                selected,
                offer,
                empty,
                onopen: move |id| open.set(Some(id)),
            }
            if more {
                div {
                    class: "movements__load-more-row",
                    onvisible: move |e| if e.data().is_intersecting().unwrap_or(false) { shown += PAGE; },
                    Button { variant: Variant::Secondary, onclick: move |_| shown += PAGE, "Cargar más" }
                }
            }
            if !picked.is_empty() {
                table::BulkBar { picked, categories: all_categories, tags: all_tags, oncancel: move |_| selected.set(HashSet::new()) }
            }
            if offer.read().is_some() {
                div { class: "movements__offer-dock", RuleOfferBar { offer } }
            }
        }
        if let Some(movement) = detail {
            MovementDetail { key: "{movement.id}", movement, offer, onclose: move |_| open.set(None) }
        }
        if adding() {
            AddMovement { date: default_date, onclose: move |_| adding.set(false) }
        }
    }
}

/// Lo que suma todo lo filtrado, se vea o no. Va aparte para no volver a sumar
/// cada vez que se abre o se marca una fila.
#[component]
fn Totals(filter: Filter, month: Option<Period>) -> Element {
    let app = use_app();
    let summary = app.read(|db| reports::summary(db, &filter))?;
    if summary.currencies.is_empty() {
        return rsx! {};
    }
    let many = summary.currencies.len() > 1;
    rsx! {
        div { class: "movements__summary-list",
            for (i, (currency, s)) in summary.currencies.into_iter().enumerate() {
                MonthSummary {
                    key: "{currency.code()}",
                    currency,
                    income: s.income.total,
                    expense: s.expense.total,
                    secondary: i > 0,
                    show_currency: many,
                    if let (0, Some(period)) = (i, month) {
                        AllocationsSummary { period, currency }
                    }
                }
            }
        }
    }
}

/// Doce meses de lo que se está filtrando: "Alimentos: gastos promedio S/ 800".
#[component]
fn Trend(query: MovementsQuery, active: Option<Period>, end: Period, onpick: EventHandler<Period>) -> Element {
    let app = use_app();
    let periods = end.shift(-11).through(end);
    let first = periods[0].range().0;
    let filter = Filter { from: Some(first), to: Some(end.range().1), ..filter_of(&query, end) }.counted();
    let items = app.read(|db| movements::list(db, &filter))?;
    // En soles si hay alguno; si no, en la moneda que haya.
    let Some(currency) = Currency::ALL.into_iter().find(|c| items.iter().any(|m| m.currency == *c)) else {
        return rsx! {};
    };
    let sum = |kind: MovementKind| -> Vec<Cents> {
        let mut out = vec![Cents::ZERO; periods.len()];
        for m in items.iter().filter(|m| m.currency == currency && m.kind == kind) {
            if let Some(i) = periods.iter().position(|p| *p == Period::of(m.occurred_at)) {
                out[i] += m.amount;
            }
        }
        out
    };
    let (spent, earned) = (sum(MovementKind::Expense), sum(MovementKind::Income));
    let has = |v: &[Cents]| v.iter().any(|c| c.0 > 0);
    let (metric, flow) = if has(&spent) { (&spent, "gastos") } else { (&earned, "ingresos") };
    let with_data: Vec<i64> = metric.iter().map(|c| c.0).filter(|v| *v > 0).collect();
    let average = Cents(with_data.iter().sum::<i64>() / with_data.len().max(1) as i64);
    let last = metric.last().copied().unwrap_or_default();
    let mut series = vec![];
    if has(&spent) {
        series.push(Series { name: "Gastos".into(), color: CRITICAL.into(), negative: None, values: spent.clone() });
    }
    if has(&earned) {
        series.push(Series { name: "Ingresos".into(), color: GOOD.into(), negative: None, values: earned.clone() });
    }
    rsx! {
        section { class: "filter-trend__card", aria_label: "Evolución de lo filtrado",
            p { class: "filter-trend__sentence",
                strong { "Últimos 12 meses" }
                ": {flow} promedio {format_money(currency, average)} al mes · {end.label()} {format_money(currency, last)}"
            }
            ColumnChart { periods, series, currency, height: 96, active, onselect: onpick }
        }
    }
}
