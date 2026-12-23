use super::{apply_bulk, recategorize};
use crate::ui::kit::{cx, provider_color, Badge, Button, Choice, ChoiceList, Popover, Variant, ACCENT};
use crate::ui::pickers::{category_choices, color_of, name_of, RuleOffer};
use crate::ui::state::use_app;
use caudal_core::dates::{lima_date, relative_date, short_date};
use caudal_core::models::{Category, ExclusionReason, Movement, MovementKind};
use caudal_core::money::{format_money, Cents, Currency};
use caudal_core::services::movements::Bulk;
use caudal_core::services::tags::TagUsage;
use chrono::NaiveDate;
use dioxus::prelude::*;
use std::collections::{BTreeMap, HashSet};

/// Lo que entra y lo que sale de un día, por moneda: "+S/ 100.00 · −S/ 20.00".
fn day_totals(items: &[Movement]) -> String {
    let mut totals: BTreeMap<Currency, (Cents, Cents)> = BTreeMap::new();
    for m in items.iter().filter(|m| !m.excluded) {
        let t = totals.entry(m.currency).or_default();
        match m.kind {
            MovementKind::Income => t.0 += m.amount,
            MovementKind::Expense => t.1 += m.amount,
        }
    }
    let mut parts = vec![];
    for (currency, (income, expense)) in totals {
        if income.is_positive() {
            parts.push(format!("+{}", format_money(currency, income)));
        }
        if expense.is_positive() {
            parts.push(format!("−{}", format_money(currency, expense)));
        }
    }
    parts.join(" · ")
}

pub fn title_of(m: &Movement) -> String {
    m.counterparty.clone().or_else(|| m.note.clone()).unwrap_or_else(|| "Sin detalle".into())
}

fn excluded_label(m: &Movement) -> Option<&'static str> {
    m.excluded.then_some(match m.excluded_reason {
        Some(ExclusionReason::CardPayment) => "No contabilizado: pago de tarjeta",
        Some(ExclusionReason::OwnTransfer) => "No contabilizado: transferencia propia",
        None => "No contabilizado",
    })
}

/// Lista agrupada por día. Con el foco en una fila: flechas o j/k para moverse,
/// Enter abre, x selecciona, c cambia la categoría, e no contabiliza, r revisa.
/// Dónde se abre el panel de categorías si no hubo un clic del ratón.
const NO_POINTER: (f64, f64) = (420.0, 220.0);

#[component]
pub fn Table(
    items: Vec<Movement>,
    categories: Vec<Category>,
    selected: Signal<HashSet<String>>,
    offer: Signal<Option<RuleOffer>>,
    empty: String,
    onopen: EventHandler<String>,
) -> Element {
    let app = use_app();
    let today = app.read(|db| Ok(db.today()))?;
    let mut picking = use_signal(|| None::<(Movement, (f64, f64))>);
    let mut days: Vec<(NaiveDate, Vec<Movement>)> = vec![];
    for m in &items {
        let day = lima_date(m.occurred_at);
        match days.last_mut() {
            Some((d, list)) if *d == day => list.push(m.clone()),
            _ => days.push((day, vec![m.clone()])),
        }
    }
    let ids: Vec<String> = items.iter().map(|m| m.id.clone()).collect();
    let all_on = !ids.is_empty() && ids.iter().all(|id| selected.read().contains(id));
    let mut set_many = move |ids: Vec<String>, on: bool| {
        let mut s = selected.write();
        for id in ids {
            if on { s.insert(id); } else { s.remove(&id); }
        }
    };
    rsx! {
        div { class: "data-table__frame",
            div { class: "data-table__scroll",
                table { class: "data-table__table data-table__selectable data-table__grouped",
                    thead {
                        tr {
                            th { class: "data-table__check-cell", style: "width:40px",
                                input {
                                    r#type: "checkbox",
                                    class: "data-table__checkbox",
                                    aria_label: "Seleccionar todos los de la lista",
                                    checked: all_on,
                                    onchange: move |e| set_many(ids.clone(), e.checked()),
                                }
                            }
                            th { class: "data-table__date-header", style: "width:110px", "Fecha" }
                            th { "Comercio" }
                            th { style: "width:180px", "Categoría" }
                            th { style: "width:130px", "Origen" }
                            th { class: "data-table__amount-header", style: "width:150px", "Monto" }
                        }
                    }
                    if items.is_empty() {
                        tbody { tr { class: "data-table__empty-row", td { colspan: 6, "{empty}" } } }
                    }
                    for (day, list) in days {
                        {
                            let day_ids: Vec<String> = list.iter().map(|m| m.id.clone()).collect();
                            let on = day_ids.iter().all(|id| selected.read().contains(id));
                            let label = relative_date(day, today);
                            let totals = day_totals(&list);
                            rsx! {
                                tbody { key: "{day}",
                                    tr { class: "data-table__group-row",
                                        th { scope: "colgroup", colspan: 6,
                                            div { class: "data-table__group-inner",
                                                input {
                                                    r#type: "checkbox",
                                                    class: "data-table__checkbox",
                                                    aria_label: "Seleccionar los movimientos de {label}",
                                                    checked: on,
                                                    onchange: move |e| set_many(day_ids.clone(), e.checked()),
                                                }
                                                span { class: "data-table__group-label", "{label}" }
                                                span { class: "data-table__group-summary", "{totals}" }
                                            }
                                        }
                                    }
                                    for m in list {
                                        Row {
                                            key: "{m.id}",
                                            selected,
                                            category: name_of(&categories, m.category_id.as_deref()),
                                            color: color_of(&categories, m.category_id.as_deref()),
                                            movement: m,
                                            onopen,
                                            onpick: move |v| picking.set(Some(v)),
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
        if let Some((movement, at)) = picking() {
            Popover { at, label: "Cambiar categoría", onclose: move |_| picking.set(None),
                ChoiceList {
                    label: "Categoría",
                    searchable: true,
                    clear_label: "Sin categoría",
                    value: movement.category_id.clone(),
                    options: category_choices(&categories, Some(movement.kind)),
                    onpick: move |id| {
                        picking.set(None);
                        recategorize(app, &movement, id, offer);
                    },
                }
            }
        }
    }
}

#[component]
fn Row(
    movement: Movement,
    category: String,
    color: &'static str,
    selected: Signal<HashSet<String>>,
    onopen: EventHandler<String>,
    onpick: EventHandler<(Movement, (f64, f64))>,
) -> Element {
    let app = use_app();
    let m = movement;
    let on = selected.read().contains(&m.id);
    let title = title_of(&m);
    let sign = if m.kind == MovementKind::Expense { "-" } else { "+" };
    let in_pen = m.fx_rate.filter(|_| m.currency == Currency::Usd).zip(m.amount_pen());
    let origin = match (&m.provider, &m.recurring_id) {
        (Some(p), _) => Some((p.clone(), provider_color(p))),
        (None, Some(_)) => Some(("Recurrente".to_owned(), ACCENT)),
        _ => None,
    };
    let toggle = {
        let id = m.id.clone();
        move || {
            let mut s = selected.write();
            if !s.remove(&id) { s.insert(id.clone()); }
        }
    };
    let mut check = toggle.clone();
    let mut toggle = toggle;
    // Las teclas actúan sobre la selección si hay; si no, sobre esta fila.
    let targets = {
        let id = m.id.clone();
        move || {
            let s = selected.peek();
            if s.is_empty() { vec![id.clone()] } else { s.iter().cloned().collect() }
        }
    };
    let (open_id, pick_row, key_row) = (m.id.clone(), m.clone(), m.clone());
    rsx! {
        tr {
            id: "fila-{m.id}",
            class: cx(&[("data-table__clickable", true), ("data-table__muted", m.excluded), ("data-table__selected", on)]),
            aria_selected: on,
            tabindex: "0",
            onclick: move |_| onopen.call(open_id.clone()),
            onkeydown: move |e| {
                let key = e.key().to_string();
                if e.modifiers().meta() || e.modifiers().ctrl() || e.modifiers().alt() {
                    return;
                }
                match key.as_str() {
                    "Enter" => onopen.call(key_row.id.clone()),
                    "ArrowDown" | "j" => focus_row(&key_row.id, 1),
                    "ArrowUp" | "k" => focus_row(&key_row.id, -1),
                    "x" | " " => toggle(),
                    "c" => onpick.call((key_row.clone(), NO_POINTER)),
                    "r" => {
                        apply_bulk(app, &targets(), &Bulk { reviewed: Some(true), ..Default::default() }, "Marcado como revisado");
                    }
                    "e" => {
                        let excluded = !key_row.excluded;
                        let text = if excluded { "Ya no cuenta en los reportes" } else { "Vuelve a contar en los reportes" };
                        apply_bulk(app, &targets(), &Bulk { excluded: Some(excluded), ..Default::default() }, text);
                    }
                    _ => return,
                }
                e.prevent_default();
            },
            td { class: "data-table__check-cell", onclick: move |e| e.stop_propagation(), onkeydown: move |e| e.stop_propagation(),
                input {
                    r#type: "checkbox",
                    class: "data-table__checkbox",
                    checked: on,
                    aria_label: "Seleccionar {title}",
                    onchange: move |_| check(),
                }
            }
            td { class: "data-table__date", "{short_date(lima_date(m.occurred_at))}" }
            td { class: "data-table__merchant",
                "{title}"
                if let Some(label) = excluded_label(&m) {
                    span { class: "data-table__muted-tag", "{label}" }
                }
                if !m.tags.is_empty() {
                    span { class: "data-table__tag-list",
                        for t in m.tags.iter() {
                            span { key: "{t.id}", class: "data-table__tag-chip", "{t.name}" }
                        }
                    }
                }
            }
            td { onkeydown: move |e| e.stop_propagation(),
                button {
                    r#type: "button",
                    class: "data-table__cat-button",
                    aria_haspopup: "dialog",
                    aria_label: "Cambiar categoría de {title}: {category}",
                    onclick: move |e| {
                        e.stop_propagation();
                        let at = e.client_coordinates();
                        // Activado con el teclado, el clic llega sin lugar.
                        let at = if (at.x, at.y) == (0.0, 0.0) { NO_POINTER } else { (at.x, at.y + 12.0) };
                        onpick.call((pick_row.clone(), at));
                    },
                    Badge { label: category.clone(), color }
                }
            }
            td {
                match origin {
                    Some((label, color)) => rsx! {
                        span { class: "data-table__provider",
                            span { class: "data-table__provider-dot", style: "background:{color}" }
                            "{label}"
                        }
                    },
                    None => rsx! { span { class: "data-table__empty-cell", "—" } },
                }
            }
            td { class: if m.kind == MovementKind::Income { "data-table__amount data-table__income" } else { "data-table__amount data-table__expense" },
                "{sign}{format_money(m.currency, m.amount)}"
                if let Some((rate, pen)) = in_pen {
                    span { class: "data-table__amount-sub", "≈ {format_money(Currency::Pen, pen)} · TC {rate.short()}" }
                }
            }
        }
    }
}

fn focus_row(id: &str, step: i32) {
    document::eval(&format!(
        "const rows = [...document.querySelectorAll('tr[id^=\"fila-\"]')];
         rows[rows.findIndex((r) => r.id === 'fila-{id}') + {step}]?.focus();"
    ));
}

#[component]
pub fn BulkBar(picked: Vec<Movement>, categories: Vec<Category>, tags: Vec<TagUsage>, oncancel: EventHandler<()>) -> Element {
    let app = use_app();
    let mut open = use_signal(|| None::<&'static str>);
    let n = picked.len();
    let ids: Vec<String> = picked.iter().map(|m| m.id.clone()).collect();
    let first = picked.first().map(|m| m.kind);
    let kind = first.filter(|k| picked.iter().all(|m| m.kind == *k));
    let run = Callback::new(move |(change, text): (Bulk, String)| {
        open.set(None);
        if apply_bulk(app, &ids, &change, text) {
            oncancel.call(());
        }
    });
    let count = if n == 1 { "1 seleccionado".to_owned() } else { format!("{n} seleccionados") };
    let done = if n == 1 { "1 movimiento actualizado".to_owned() } else { format!("{n} movimientos actualizados") };
    let send = move |change: Bulk| run.call((change, done.clone()));
    let (by_category, by_tag, exclude, include, review) = (send.clone(), send.clone(), send.clone(), send.clone(), send);
    rsx! {
        div { class: "bulk-bar__bar", role: "region", aria_label: "Acciones sobre la selección",
            span { class: "bulk-bar__count", "{count}" }
            div { class: "bulk-bar__actions",
                span { class: "popover__anchor",
                    Button { variant: Variant::Secondary, onclick: move |_| open.set(Some("categoria")), "Categoría" }
                    if open() == Some("categoria") {
                        Popover { above: true, align_end: true, label: "Categoría de los seleccionados", onclose: move |_| open.set(None),
                            ChoiceList {
                                label: "Categoría",
                                searchable: true,
                                clear_label: "Sin categoría",
                                options: category_choices(&categories, kind),
                                onpick: move |id| by_category(Bulk { category_id: Some(id), ..Default::default() }),
                            }
                        }
                    }
                }
                if !tags.is_empty() {
                    span { class: "popover__anchor",
                        Button { variant: Variant::Secondary, onclick: move |_| open.set(Some("etiqueta")), "Etiqueta" }
                        if open() == Some("etiqueta") {
                            Popover { above: true, align_end: true, label: "Etiqueta para los seleccionados", onclose: move |_| open.set(None),
                                ChoiceList {
                                    label: "Etiqueta",
                                    searchable: true,
                                    options: tags.iter().map(|t| Choice::new(&t.tag.id, format!("#{}", t.tag.name))).collect::<Vec<_>>(),
                                    onpick: move |id: Option<String>| by_tag(Bulk { add_tag_ids: id.into_iter().collect(), ..Default::default() }),
                                }
                            }
                        }
                    }
                }
                Button { variant: Variant::Secondary, onclick: move |_| exclude(Bulk { excluded: Some(true), ..Default::default() }), "No contabilizar" }
                Button { variant: Variant::Secondary, onclick: move |_| include(Bulk { excluded: Some(false), ..Default::default() }), "Contabilizar" }
                Button { variant: Variant::Secondary, onclick: move |_| review(Bulk { reviewed: Some(true), ..Default::default() }), "Marcar revisado" }
                button { r#type: "button", class: "bulk-bar__cancel", onclick: move |_| oncancel.call(()), "Cancelar" }
            }
        }
    }
}
