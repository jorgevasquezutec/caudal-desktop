use crate::ui::kit::{month_options, Button, Chip, Drawer, SearchField, Segmented, SelectField, TextField, Variant};
use crate::ui::state::use_app;
use caudal_core::dates::Period;
use caudal_core::models::{Category, MovementKind};
use caudal_core::money::Percent;
use caudal_core::services::allocations::{self, Allocation, IncomeScope};
use caudal_core::services::donation_receipts;
use caudal_core::text::fold;
use dioxus::prelude::*;

/// Desde cuántas categorías hace falta un buscador.
const SEARCH_FROM: usize = 8;

fn toggle(list: &mut Vec<String>, id: &str) {
    match list.iter().position(|x| x == id) {
        Some(i) => {
            list.remove(i);
        }
        None => list.push(id.to_owned()),
    }
}

/// Agrega un texto si no estaba; tildes y mayúsculas no lo hacen distinto.
fn add_text(list: &mut Vec<String>, text: &str) {
    let text = text.trim();
    if !text.is_empty() && !list.iter().any(|x| fold(x) == fold(text)) {
        list.push(text.to_owned());
    }
}

/// Crear (con `id` vacío) o editar un apartado.
#[component]
pub fn AllocationDrawer(
    allocation: Allocation,
    categories: Vec<Category>,
    today: Period,
    onclose: EventHandler<()>,
    onsaved: EventHandler<String>,
) -> Element {
    let app = use_app();
    let is_new = allocation.id.is_empty();
    let mut percent = use_signal(|| if allocation.percent.0 > 0 { allocation.percent.short() } else { String::new() });
    let pattern = use_signal(String::new);
    let concept = use_signal(String::new);
    let mut query = use_signal(String::new);
    let mut error = use_signal(|| None::<String>);
    let mut draft = use_signal(|| allocation.clone());
    let a = draft();
    let has_receipts = !a.receipt_concepts.is_empty() || !app.read(donation_receipts::list)?.is_empty();
    let tax = a.rh_tax_percent.short();

    let oldest = allocation.starts_on.min(today.shift(-36));
    let newest = allocation.starts_on.max(today.shift(12));
    let months = month_options(newest, oldest.through(newest).len() as i32);

    let (incomes, expenses): (Vec<Category>, Vec<Category>) = categories.into_iter().partition(|c| c.kind == MovementKind::Income);
    let searchable = expenses.len() > SEARCH_FROM;
    let needle = fold(query.read().trim());
    // Las elegidas siguen a la vista mientras se busca, para poder quitarlas.
    let shown = expenses.into_iter().filter(|c| a.payment_category_ids.contains(&c.id) || fold(&c.name).contains(&needle));

    let mut submit = move || {
        let mut a = draft();
        if a.name.trim().is_empty() {
            return error.set(Some("Ponle un nombre al apartado.".into()));
        }
        let typed = percent.read().trim().trim_end_matches('%').trim().replace(',', ".");
        let parsed = if typed.is_empty() { Some(Percent(0)) } else { Percent::parse(&typed) };
        let Some(value) = parsed.filter(|p| (0..=10_000).contains(&p.0)) else {
            return error.set(Some("El porcentaje debe estar entre 0 y 100.".into()));
        };
        a.percent = value;
        // Lo escrito sin tocar "Agregar" también cuenta.
        add_text(&mut a.payment_counterparty_patterns, &pattern.read());
        add_text(&mut a.receipt_concepts, &concept.read());
        match app.try_write(|db| if is_new { allocations::create(db, &a) } else { allocations::update(db, &a) }) {
            Ok(saved) => {
                app.notify("Apartado guardado");
                onsaved.call(saved.id);
            }
            Err(e) => error.set(Some(e)),
        }
    };
    let (removed, name) = (allocation.id.clone(), allocation.name.clone());
    rsx! {
        Drawer { title: if is_new { "Nuevo apartado" } else { "Editar apartado" }, onclose,
            form {
                style: "display:contents",
                onsubmit: move |e| {
                    e.prevent_default();
                    submit();
                },
                TextField {
                    label: "Nombre",
                    placeholder: "Ej. Diezmo, Ahorro",
                    autofocus: true,
                    value: a.name.clone(),
                    oninput: move |v| draft.write().name = v,
                }
                div { class: "form__row",
                    TextField { label: "Porcentaje de cada ingreso", placeholder: "Ej. 10", value: percent(), oninput: move |v| percent.set(v) }
                    SelectField {
                        label: "Desde (mes)",
                        value: a.starts_on.to_string(),
                        options: months,
                        onchange: move |v: String| if let Some(p) = Period::parse(&v) { draft.write().starts_on = p },
                    }
                }
                p { class: "page__hint", "Los meses anteriores no cuentan: no debes nada de antes." }
                div { class: "allocation-drawer__field",
                    span { class: "allocation-drawer__label", "Aplicar a" }
                    Segmented {
                        label: "Aplicar a",
                        options: vec![(IncomeScope::All, "Todos los ingresos"), (IncomeScope::RhOnly, "Solo recibos por honorarios")],
                        value: a.income_scope,
                        onchange: move |v| draft.write().income_scope = v,
                    }
                }
                Toggle {
                    label: "Descontar el {tax}% de los recibos antes",
                    hint: "En un recibo por honorarios se calcula sobre el monto del recibo menos tu renta de {tax}%.",
                    checked: a.rh_tax_first,
                    onchange: move |v| draft.write().rh_tax_first = v,
                }
                div { class: "allocation-drawer__field",
                    span { class: "allocation-drawer__label", "Categorías de ingreso que no cuentan" }
                    div { class: "allocation-drawer__chips", role: "group", aria_label: "Categorías de ingreso que no cuentan",
                        for c in incomes {
                            Chip {
                                key: "{c.id}",
                                label: c.name,
                                active: a.excluded_income_category_ids.contains(&c.id),
                                onclick: move |_| toggle(&mut draft.write().excluded_income_category_ids, &c.id),
                            }
                        }
                    }
                }
                fieldset { class: "allocation-drawer__group",
                    legend { class: "allocation-drawer__legend", "Qué cuenta como apartado" }
                    div { class: "allocation-drawer__field",
                        span { class: "allocation-drawer__label", "Gastos en estas categorías" }
                        if searchable {
                            SearchField { label: "Buscar categoría de gasto", value: query(), oninput: move |v| query.set(v) }
                        }
                        div { class: "allocation-drawer__chips", role: "group", aria_label: "Categorías que cuentan como apartado",
                            for c in shown {
                                Chip {
                                    key: "{c.id}",
                                    label: c.name,
                                    active: a.payment_category_ids.contains(&c.id),
                                    onclick: move |_| toggle(&mut draft.write().payment_category_ids, &c.id),
                                }
                            }
                        }
                    }
                    Texts {
                        label: "Gastos cuyo comercio contiene…",
                        placeholder: "Ej. IGLESIA CENTRAL",
                        items: a.payment_counterparty_patterns.clone(),
                        typed: pattern,
                        onchange: move |v| draft.write().payment_counterparty_patterns = v,
                    }
                    if has_receipts {
                        Texts {
                            label: "Recibos de donación con el concepto…",
                            placeholder: "Ej. Diezmos",
                            items: a.receipt_concepts.clone(),
                            typed: concept,
                            onchange: move |v| draft.write().receipt_concepts = v,
                        }
                    }
                    p { class: "page__hint", "No importan mayúsculas ni tildes." }
                    Toggle {
                        label: "Cuentan los pagos a SUNAT y las retenciones",
                        hint: "Para el apartado de impuestos: lo que ya pagaste o te retuvieron.",
                        checked: a.count_sunat_payments,
                        onchange: move |v| draft.write().count_sunat_payments = v,
                    }
                }
                Toggle {
                    label: "Activo",
                    hint: "Los apartados activos aparecen en el Resumen.",
                    checked: a.enabled,
                    onchange: move |v| draft.write().enabled = v,
                }
                if let Some(e) = error() {
                    p { class: "allocation-drawer__error", role: "alert", "{e}" }
                }
                div { class: "form__actions",
                    if !is_new {
                        button {
                            r#type: "button",
                            class: "allocation-drawer__delete-link",
                            onclick: move |_| {
                                let id = removed.clone();
                                app.ask(
                                    format!("¿Eliminar «{name}»?"),
                                    "Se borra con todo lo que marcaste a mano y no se puede deshacer. Tus movimientos no cambian. Si solo no quieres verlo en el Resumen, apágalo.",
                                    "Eliminar",
                                    move || {
                                        if app.write(|db| allocations::delete(db, &id)).is_some() {
                                            onclose.call(());
                                            app.notify("Apartado eliminado");
                                        }
                                    },
                                );
                            },
                            "Eliminar"
                        }
                    }
                    Button { variant: Variant::Secondary, onclick: move |_| onclose.call(()), "Cancelar" }
                    Button { submit: true, "Guardar" }
                }
            }
        }
    }
}

/// Casilla con una explicación debajo.
#[component]
fn Toggle(label: String, hint: String, checked: bool, onchange: EventHandler<bool>) -> Element {
    rsx! {
        label { class: "allocation-drawer__toggle",
            input { r#type: "checkbox", aria_label: "{label}", checked, onchange: move |e| onchange.call(e.checked()) }
            span {
                "{label}"
                span { class: "allocation-drawer__toggle-hint", "{hint}" }
            }
        }
    }
}

/// Lista de textos: se escriben de a uno y se quitan tocándolos.
#[component]
fn Texts(
    label: String,
    placeholder: String,
    items: Vec<String>,
    typed: Signal<String>,
    onchange: EventHandler<Vec<String>>,
) -> Element {
    let mut error = use_signal(|| false);
    let current = items.clone();
    let add = use_callback(move |()| {
        let short = typed.read().trim().chars().count() < 3;
        error.set(short);
        if !short {
            let mut next = current.clone();
            add_text(&mut next, &typed.read());
            typed.set(String::new());
            onchange.call(next);
        }
    });
    rsx! {
        div { class: "allocation-drawer__field",
            div {
                class: "allocation-drawer__pattern-row",
                // Enter agrega el texto en vez de guardar todo el formulario.
                onkeydown: move |e| if e.key() == Key::Enter {
                    e.prevent_default();
                    add.call(());
                },
                TextField { label: label.clone(), placeholder, value: typed(), oninput: move |v| typed.set(v) }
                Button { variant: Variant::Secondary, onclick: move |_| add.call(()), "Agregar" }
            }
            if error() {
                p { class: "allocation-drawer__error", role: "alert", "Escribe al menos 3 letras." }
            }
            if !items.is_empty() {
                div { class: "allocation-drawer__chips", role: "group", aria_label: "{label}",
                    for text in items.clone() {
                        {
                            let rest: Vec<String> = items.iter().filter(|x| **x != text).cloned().collect();
                            rsx! { Chip { key: "{text}", label: text, active: true, onclick: move |_| onchange.call(rest.clone()) } }
                        }
                    }
                }
            }
        }
    }
}
