//! Movimientos: la lista con sus filtros. Los filtros viven en la ruta, así
//! otras pantallas pueden abrir la lista ya filtrada.

mod add;
mod attachments;
mod detail;
pub mod filters;
mod refund;
mod shortcuts;
mod split;
mod table;

pub use add::AddMovement;
pub use detail::MovementDetail;

use super::dashboard::allocations::AllocationsNote;
use crate::ui::files;
use crate::ui::kit::{Button, Chevron, ColumnChart, MenuRow, PeriodNav, Popover, Screen, SearchField, Series, Variant, CRITICAL, GOOD};
use crate::ui::pickers::{offer_rule, RuleOffer, RuleOfferBar};
use crate::ui::state::{use_app, use_command, App, Command, MovementsQuery, Range, Route};
use caudal_core::dates::Period;
use caudal_core::models::{Movement, MovementKind};
use caudal_core::money::{format_money, Cents, Currency};
use caudal_core::services::movements::{self, Bulk, Filter};
use caudal_core::services::{categories, changes, exclusion, export, reports, statement_pdf, tags};
use dioxus::prelude::*;
use std::collections::HashSet;

const PAGE: usize = 60;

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
    f.account = q.account.clone();
    f.excluded = q.excluded;
    f.query = Some(q.search.trim().to_owned()).filter(|s| !s.is_empty());
    f
}

/// Aplica un cambio a varios y ofrece deshacerlo.
pub fn apply_bulk(app: App, ids: &[String], change: &Bulk, done: impl Into<String>) -> bool {
    let Some((skipped, undo)) = app.write(|db| changes::undoable(db, || movements::bulk(db, ids, change))) else {
        return false;
    };
    let mut text = done.into();
    if !skipped.is_empty() {
        text += &format!(" ({} no cambiaron: son de otro tipo o de otra moneda)", skipped.len());
    }
    app.notify_action(text, "Deshacer", move || {
        app.write(|db| undo.apply(db));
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
    let mut adding = app.adding;
    let mut exporting = use_signal(|| false);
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
        || query.account.is_some()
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
    let pick_range = set.clone();
    let pick_month = set;
    let search = {
        let query = query.clone();
        move |text: String| app.go(Route::Movements(MovementsQuery { search: text, ..query.clone() }))
    };
    let nothing = items.is_empty();

    // Las dos exportaciones llevan lo filtrado, se vea o no en la lista.
    let save_csv = {
        let (filter, name) = (filter.clone(), format!("movimientos{file_period}.csv"));
        move || {
            let (filter, name) = (filter.clone(), name.clone());
            spawn(async move {
                if let Some(csv) = app.peek(|db| export::movements_csv(db, &filter)) {
                    files::save(app, &name, csv.into_bytes()).await;
                }
            });
        }
    };
    let save_pdf = {
        let (filter, name) = (filter.clone(), format!("estado-de-cuenta{file_period}.pdf"));
        move || {
            let (filter, name) = (filter.clone(), name.clone());
            spawn(async move {
                let pdf = app.peek(|db| {
                    let owner = exclusion::own_names(db)?.into_iter().next();
                    statement_pdf::export(db, &filter, owner.as_deref())
                });
                if let Some(pdf) = pdf {
                    files::save(app, &name, pdf).await;
                }
            });
        }
    };
    // El contador recibe el mes entero, sin los filtros de la lista.
    let save_accountant = move |period: Period| {
        spawn(async move {
            if let Some(csv) = app.peek(|db| export::accountant_csv(db, period)) {
                files::save(app, &format!("contador-{period}.csv"), csv.into_bytes()).await;
            }
        });
    };
    let (menu_csv, menu_pdf) = (save_csv.clone(), save_pdf.clone());
    use_command(move |c| match c {
        Command::NewMovement => adding.set(Some(default_date)),
        Command::ExportCsv if !nothing => menu_csv(),
        Command::ExportPdf if !nothing => menu_pdf(),
        _ => {}
    });
    let opened = detail.as_ref().map(|m| m.id.clone());
    let picking = !picked.is_empty();

    rsx! {
        Screen {
            title: "Movimientos",
            flush: true,
            tools: rsx! {
                PeriodNav { month, current, onchange: move |p| show_month(Range::Month(p)),
                    filters::RangePicker { range, onchange: pick_range }
                }
            },
            actions: rsx! {
                div { id: "buscar-movimientos", class: "screen__search",
                    SearchField { label: "Buscar por comercio o descripción", value: query.search.clone(), oninput: search }
                }
                span { class: "popover__anchor",
                    Button { variant: Variant::Secondary, disabled: nothing, onclick: move |_| exporting.toggle(), "Exportar" Chevron {} }
                    if exporting() {
                        Popover { label: "Exportar", align_end: true, onclose: move |()| exporting.set(false),
                            div { class: "menu__list", role: "menu",
                                MenuRow { label: "Exportar CSV", onclick: move |()| { exporting.set(false); save_csv(); } }
                                MenuRow { label: "Exportar PDF", onclick: move |()| { exporting.set(false); save_pdf(); } }
                                if let Some(period) = month {
                                    MenuRow { label: "CSV del mes para tu contador", onclick: move |()| { exporting.set(false); save_accountant(period); } }
                                }
                            }
                        }
                    }
                }
                Button { onclick: move |_| adding.set(Some(default_date)), "+ Nuevo movimiento" }
            },
            strip: rsx! {
                filters::Filters { query: query.clone(), categories: all_categories.clone(), tags: all_tags.clone() }
            },
            inspector: rsx! {
                if let Some(movement) = detail {
                    MovementDetail { key: "{movement.id}", movement, offer, onclose: move |()| open.set(None) }
                }
            },
            footer: rsx! {
                if offer.read().is_some() {
                    div { class: "movements__offer-dock", RuleOfferBar { offer } }
                }
                if picking {
                    table::BulkBar { picked, categories: all_categories.clone(), tags: all_tags, oncancel: move |()| selected.set(HashSet::new()) }
                } else {
                    Totals { filter, month: month.filter(|_| !narrowed) }
                }
            },
            if narrowed {
                Trend { query: query.clone(), active: month, end: month.unwrap_or(current), onpick: move |p| pick_month(Range::Month(p)) }
            }
            table::Table {
                items,
                categories: all_categories,
                only: query.category.clone(),
                selected,
                opened,
                offer,
                empty,
                onopen: move |id: String| {
                    if open.peek().as_deref() != Some(id.as_str()) {
                        app.leave_unsaved(move || open.set(Some(id.clone())));
                    }
                },
            }
            if more {
                div {
                    class: "movements__load-more-row",
                    onvisible: move |e| if e.data().is_intersecting().unwrap_or(false) { shown += PAGE; },
                    Button { variant: Variant::Secondary, onclick: move |_| shown += PAGE, "Cargar más" }
                }
            }
        }
    }
}

/// Lo que suma todo lo filtrado, se vea o no. Va aparte para no volver a sumar
/// cada vez que se abre o se marca una fila.
#[component]
fn Totals(
    filter: Filter,
    /// El mes, si la lista lo muestra entero.
    month: Option<Period>,
) -> Element {
    let app = use_app();
    let count = app.read(|db| movements::count(db, &filter))?;
    let summary = app.read(|db| reports::summary(db, &filter))?;
    let many = summary.currencies.len() > 1;
    rsx! {
        footer { class: "screen__foot", aria_label: "Totales de la lista",
            span { if count == 1 { "1 movimiento" } else { "{count} movimientos" } }
            if filter.excluded == Some(true) && count > 0 {
                span { class: "movements__uncounted", if count == 1 { "No suma en tus totales" } else { "No suman en tus totales" } }
            }
            for (currency, s) in summary.currencies {
                {
                    let balance = s.net();
                    let good = balance.0 >= 0;
                    let sign = if good { "+" } else { "−" };
                    // Con dos monedas, lo que falta en una puede salir de la otra.
                    let label = if many { "Saldo" } else if good { "Te quedó" } else { "Gastaste de más" };
                    rsx! {
                        div { key: "{currency.code()}", class: "movements__totals",
                            if many {
                                span { class: "movements__currency", "{currency.code()}" }
                            }
                            dl {
                                div { class: "movements__total",
                                    dt { "Entró" }
                                    dd { "{format_money(currency, s.income.total)}" }
                                }
                                div { class: "movements__total",
                                    dt { "Salió" }
                                    dd { "{format_money(currency, s.expense.total)}" }
                                }
                                div { class: "movements__total",
                                    dt { "{label}" }
                                    dd { class: if good { "movements__good" } else { "movements__bad" }, "{sign}{format_money(currency, balance.abs())}" }
                                }
                            }
                            if let Some(period) = month {
                                AllocationsNote { period, currency }
                            }
                        }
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
    // Lo que no se contabiliza no tiene evolución que mostrar.
    if query.excluded == Some(true) {
        return rsx! {};
    }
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
                out[i] += movements::counted(m, query.category.as_ref());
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
            ColumnChart { periods, series, currency, height: 64, active, onselect: onpick }
        }
    }
}
