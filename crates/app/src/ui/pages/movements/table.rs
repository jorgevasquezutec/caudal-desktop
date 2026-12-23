use super::detail::ask_delete;
use super::{apply_bulk, recategorize};
use crate::ui::kit::{cx, provider_color, Badge, Button, Choice, ChoiceList, MenuRow, Popover, Variant, ACCENT};
use crate::ui::pickers::{category_choices, color_of, name_of, RuleOffer};
use crate::ui::state::{use_app, App};
use caudal_core::dates::{lima_date, relative_date};
use caudal_core::models::{Category, ExclusionReason, Movement, MovementKind};
use caudal_core::money::{format_money, Cents, Currency};
use caudal_core::services::movements::{self, Bulk, Pick};
use caudal_core::services::{accounts, attachments, changes};
use caudal_core::services::tags::TagUsage;
use chrono::NaiveDate;
use dioxus::prelude::*;
use std::collections::{BTreeMap, HashSet};

/// Lo que entra y lo que sale de un día, por moneda: "+S/ 100.00 · −S/ 20.00".
fn day_totals(items: &[Movement], only: Option<&Pick>) -> String {
    let mut totals: BTreeMap<Currency, (Cents, Cents)> = BTreeMap::new();
    for m in items.iter().filter(|m| !m.excluded) {
        let t = totals.entry(m.currency).or_default();
        match m.kind {
            MovementKind::Income => t.0 += movements::counted(m, only),
            MovementKind::Expense => t.1 += movements::counted(m, only),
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
        None if m.refund_of.is_some() => "Devolución: baja el costo de la compra",
        None => "No contabilizado",
    })
}

/// Dónde se abre un panel si no hubo un clic del ratón.
const NO_POINTER: (f64, f64) = (420.0, 220.0);

/// Marca como revisados.
fn review(app: App, ids: &[String]) {
    apply_bulk(app, ids, &Bulk { reviewed: Some(true), ..Default::default() }, "Marcado como revisado");
}

/// Saca de los reportes, o vuelve a contar.
fn exclude(app: App, ids: &[String], excluded: bool) {
    let text = if excluded { "Ya no cuenta en los reportes" } else { "Vuelve a contar en los reportes" };
    apply_bulk(app, ids, &Bulk { excluded: Some(excluded), ..Default::default() }, text);
}

/// Lista agrupada por día. Con el foco en una fila: flechas o j/k para moverse,
/// Enter abre, x selecciona, c cambia la categoría, e no contabiliza, r revisa.
/// El botón derecho ofrece lo mismo.
#[component]
pub fn Table(
    items: Vec<Movement>,
    categories: Vec<Category>,
    /// La categoría que se mira: de lo repartido, solo cuenta su parte.
    only: Option<Pick>,
    selected: Signal<HashSet<String>>,
    /// El que está en el panel de detalle.
    opened: Option<String>,
    offer: Signal<Option<RuleOffer>>,
    empty: String,
    onopen: EventHandler<String>,
) -> Element {
    let app = use_app();
    let today = app.read(|db| Ok(db.today()))?;
    let mut picking = use_signal(|| None::<(Movement, (f64, f64))>);
    let mut menu = use_signal(|| None::<(Movement, (f64, f64))>);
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
        table { class: cx(&[("data-table__table", true), ("data-table__picking", !selected.read().is_empty())]),
            colgroup {
                col { class: "data-table__col-check" }
                col {}
                col { class: "data-table__col-category" }
                col { class: "data-table__col-origin" }
                col { class: "data-table__col-amount" }
            }
            thead {
                tr {
                    th { class: "data-table__check-cell",
                        input {
                            r#type: "checkbox",
                            class: "data-table__checkbox",
                            aria_label: "Seleccionar todos los de la lista",
                            checked: all_on,
                            onchange: move |e| set_many(ids.clone(), e.checked()),
                        }
                    }
                    th { "Comercio" }
                    th { "Categoría" }
                    th { class: "data-table__origin", "Origen" }
                    th { class: "data-table__amount-header", "Monto" }
                }
            }
            if items.is_empty() {
                tbody { tr { class: "data-table__empty-row", td { colspan: 5, "{empty}" } } }
            }
            for (day, list) in days {
                {
                    let day_ids: Vec<String> = list.iter().map(|m| m.id.clone()).collect();
                    let on = day_ids.iter().all(|id| selected.read().contains(id));
                    let label = relative_date(day, today);
                    let totals = day_totals(&list, only.as_ref());
                    rsx! {
                        tbody { key: "{day}",
                            tr { class: "data-table__group-row",
                                th {
                                    input {
                                        r#type: "checkbox",
                                        class: "data-table__checkbox",
                                        aria_label: "Seleccionar los movimientos de {label}",
                                        checked: on,
                                        onchange: move |e| set_many(day_ids.clone(), e.checked()),
                                    }
                                }
                                th { scope: "colgroup", colspan: 2, "{label}" }
                                th { colspan: 2, "{totals}" }
                            }
                            for m in list {
                                Row {
                                    key: "{m.id}",
                                    selected,
                                    open: opened.as_deref() == Some(m.id.as_str()),
                                    // Con el detalle abierto, moverse por la lista lo cambia.
                                    follow: opened.is_some(),
                                    category: match m.parts.len() {
                                        0 => name_of(&categories, m.category_id.as_deref()),
                                        n => format!("{} + {n}", name_of(&categories, m.category_id.as_deref())),
                                    },
                                    // Lo que suma, si no es lo que se pagó.
                                    counted: Some(movements::counted(&m, only.as_ref())).filter(|c| *c != m.amount && !m.excluded),
                                    color: color_of(&categories, m.category_id.as_deref()),
                                    movement: m,
                                    onopen,
                                    onpick: move |v| picking.set(Some(v)),
                                    onmenu: move |v| menu.set(Some(v)),
                                }
                            }
                        }
                    }
                }
            }
        }
        if let Some((movement, at)) = menu() {
            Popover { at, room: (236, 210), label: "Acciones", onclose: move |()| menu.set(None),
                RowMenu {
                    movement,
                    selected,
                    onopen,
                    onpick: move |m| picking.set(Some((m, at))),
                    ondone: move |()| menu.set(None),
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

/// Lo que ofrece el botón derecho sobre una fila. Si la fila es parte de lo
/// elegido, vale para todo lo elegido.
#[component]
fn RowMenu(
    movement: Movement,
    selected: Signal<HashSet<String>>,
    onopen: EventHandler<String>,
    onpick: EventHandler<Movement>,
    ondone: EventHandler<()>,
) -> Element {
    let app = use_app();
    let id = movement.id.clone();
    let excluded = movement.excluded;
    let ids: Vec<String> = match selected.peek() {
        s if s.contains(&id) => s.iter().cloned().collect(),
        _ => vec![id.clone()],
    };
    let several = ids.len() > 1;
    let suffix = if several { format!(" ({})", ids.len()) } else { String::new() };
    let (reviewed, toggled, picked, removed, marked) = (ids.clone(), ids, movement.clone(), movement, id.clone());
    let mut selected = selected;
    rsx! {
        div { class: "menu__list", role: "menu",
            MenuRow { label: "Abrir", keys: "Intro", onclick: move |()| { ondone.call(()); onopen.call(id.clone()); } }
            MenuRow { label: "Cambiar categoría…", keys: "C", disabled: several, onclick: move |()| { ondone.call(()); onpick.call(picked.clone()); } }
            div { class: "menu__sep", role: "separator" }
            MenuRow { label: "Marcar como revisado{suffix}", keys: "R", onclick: move |()| { ondone.call(()); review(app, &reviewed); } }
            MenuRow {
                label: if excluded { "Volver a contar{suffix}" } else { "No contabilizar{suffix}" },
                keys: "E",
                onclick: move |()| { ondone.call(()); exclude(app, &toggled, !excluded); },
            }
            MenuRow {
                label: "Seleccionar",
                keys: "X",
                onclick: move |()| { ondone.call(()); selected.write().insert(marked.clone()); },
            }
            div { class: "menu__sep", role: "separator" }
            MenuRow { label: "Eliminar…", disabled: several, onclick: move |()| { ondone.call(()); ask_delete(app, &removed, None); } }
        }
    }
}

#[component]
fn Row(
    movement: Movement,
    category: String,
    color: &'static str,
    counted: Option<Cents>,
    selected: Signal<HashSet<String>>,
    open: bool,
    follow: bool,
    onopen: EventHandler<String>,
    onpick: EventHandler<(Movement, (f64, f64))>,
    onmenu: EventHandler<(Movement, (f64, f64))>,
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
    let (open_id, focus_id, pick_row, key_row, menu_row) = (m.id.clone(), m.id.clone(), m.clone(), m.clone(), m.clone());
    rsx! {
        tr {
            id: "fila-{m.id}",
            class: cx(&[("data-table__clickable", true), ("data-table__muted", m.excluded), ("data-table__selected", on), ("data-table__open", open)]),
            aria_selected: on,
            aria_current: open,
            tabindex: "0",
            onclick: move |_| onopen.call(open_id.clone()),
            // Con algo a medio escribir, moverse por la lista no lo toca.
            onfocus: move |_| if follow && !*app.unsaved.peek() { onopen.call(focus_id.clone()) },
            oncontextmenu: move |e| {
                e.prevent_default();
                let at = e.client_coordinates();
                onmenu.call((menu_row.clone(), (at.x, at.y)));
            },
            onkeydown: move |e| {
                let key = e.key().to_string();
                if e.modifiers().meta() || e.modifiers().ctrl() || e.modifiers().alt() {
                    return;
                }
                match key.as_str() {
                    // Una vez lo abre; otra, pasa a editarlo.
                    "Enter" if open => { document::eval("document.querySelector('.inspector__body input')?.select()"); }
                    "Enter" => onopen.call(key_row.id.clone()),
                    "ArrowDown" | "j" => focus_row(&key_row.id, 1),
                    "ArrowUp" | "k" => focus_row(&key_row.id, -1),
                    "x" | " " => toggle(),
                    "c" => onpick.call((key_row.clone(), NO_POINTER)),
                    "r" => review(app, &targets()),
                    "e" => exclude(app, &targets(), !key_row.excluded),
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
            td { title: "{title}",
                span { class: "data-table__merchant-text", "{title}" }
                for t in m.tags.iter() {
                    span { key: "{t.id}", class: "data-table__tag-chip", "{t.name}" }
                }
                if let Some(label) = excluded_label(&m) {
                    span { class: "data-table__muted-tag", "{label}" }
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
            td { class: "data-table__origin",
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
            td { class: cx(&[("data-table__amount", true), ("data-table__income", m.kind == MovementKind::Income)]),
                if let Some((rate, pen)) = in_pen {
                    span { class: "data-table__amount-sub", "≈ {format_money(Currency::Pen, pen)} · TC {rate.short()} " }
                }
                if let Some(c) = counted {
                    span { class: "data-table__amount-sub", "suma {format_money(m.currency, c)} " }
                }
                span { class: "data-table__amount-value", "{sign}{format_money(m.currency, m.amount)}" }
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
    // Solo se puede quitar una etiqueta que alguno tenga.
    let mut worn: Vec<(String, String)> = vec![];
    for t in picked.iter().flat_map(|m| &m.tags) {
        if !worn.iter().any(|(id, _)| *id == t.id) {
            worn.push((t.id.clone(), t.name.clone()));
        }
    }
    let doomed: Vec<String> = picked.iter().map(|m| m.id.clone()).collect();
    let delete = move |_| {
        let ids = doomed.clone();
        let title = if n == 1 { "¿Eliminar 1 movimiento?".to_owned() } else { format!("¿Eliminar {n} movimientos?") };
        app.ask(&title, "Podrás deshacerlo justo después. Si solo no quieres que sumen, usa «No contabilizar».".to_owned(), "Eliminar", move || {
            let deleted = app.write(|db| {
                let (_, undo) = changes::undoable(db, || ids.iter().try_for_each(|id| movements::delete(db, id)))?;
                attachments::sweep(db, &app.data_dir())?;
                Ok(undo)
            });
            let Some(undo) = deleted else { return };
            oncancel.call(());
            let text = if n == 1 { "Movimiento eliminado".to_owned() } else { format!("{n} movimientos eliminados") };
            app.notify_action(text, "Deshacer", move || {
                app.write(|db| undo.apply(db));
            });
        });
    };
    let count = if n == 1 { "1 seleccionado".to_owned() } else { format!("{n} seleccionados") };
    let done = if n == 1 { "1 movimiento actualizado".to_owned() } else { format!("{n} movimientos actualizados") };
    let send = move |change: Bulk| run.call((change, done.clone()));
    let accounts = app.read(accounts::list)?;
    let (by_account, by_category, by_tag, untag, exclude, include, review) =
        (send.clone(), send.clone(), send.clone(), send.clone(), send.clone(), send.clone(), send);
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
                if !accounts.is_empty() {
                    span { class: "popover__anchor",
                        Button { variant: Variant::Secondary, onclick: move |_| open.set(Some("cuenta")), "Cuenta" }
                        if open() == Some("cuenta") {
                            Popover { above: true, align_end: true, label: "Cuenta de los seleccionados", onclose: move |_| open.set(None),
                                ChoiceList {
                                    label: "Cuenta",
                                    options: accounts.iter().map(|a| Choice::new(&a.id, &a.name)).collect::<Vec<_>>(),
                                    onpick: move |id: Option<String>| by_account(Bulk { account_id: id, ..Default::default() }),
                                }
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
                if !worn.is_empty() {
                    span { class: "popover__anchor",
                        Button { variant: Variant::Secondary, onclick: move |_| open.set(Some("quitar")), "Quitar etiqueta" }
                        if open() == Some("quitar") {
                            Popover { above: true, align_end: true, label: "Etiqueta que se quita de los seleccionados", onclose: move |_| open.set(None),
                                ChoiceList {
                                    label: "Quitar etiqueta",
                                    options: worn.iter().map(|(id, name)| Choice::new(id, format!("#{name}"))).collect::<Vec<_>>(),
                                    onpick: move |id: Option<String>| untag(Bulk { remove_tag_ids: id.into_iter().collect(), ..Default::default() }),
                                }
                            }
                        }
                    }
                }
                Button { variant: Variant::Secondary, onclick: move |_| exclude(Bulk { excluded: Some(true), ..Default::default() }), "No contabilizar" }
                Button { variant: Variant::Secondary, onclick: move |_| include(Bulk { excluded: Some(false), ..Default::default() }), "Contabilizar" }
                Button { variant: Variant::Secondary, onclick: move |_| review(Bulk { reviewed: Some(true), ..Default::default() }), "Marcar revisado" }
                Button { variant: Variant::DangerLink, onclick: delete, "Eliminar" }
                button { r#type: "button", class: "bulk-bar__cancel", onclick: move |_| oncancel.call(()), "Cancelar" }
            }
        }
    }
}
