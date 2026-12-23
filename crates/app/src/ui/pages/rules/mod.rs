//! Categorías y reglas: qué categoría o etiqueta se pone sola, y cuáles hay.

mod category_drawer;
mod own_names;
mod rule_drawer;

use crate::ui::kit::{Badge, Button, Chip, SearchField, Variant};
use crate::ui::pickers::{color_of, name_of};
use crate::ui::state::{use_app, Route};
use caudal_core::models::{Category, MovementKind};
use caudal_core::services::categories::Deleted;
use caudal_core::services::rules::{Applied, Rule};
use caudal_core::services::{categories, rules, tags};
use caudal_core::text::fold;
use category_drawer::{concept_label, CategoryDrawer};
use dioxus::prelude::*;
use rule_drawer::RuleDrawer;

/// Con más filas que estas aparece el buscador.
pub const SEARCH_FROM: usize = 10;
const PAGE: usize = 25;
/// Esconder menos de estas detrás de un botón solo estorba.
const SMALL_REMAINDER: usize = 10;

/// Cuántas filas mostrar antes de "Mostrar más".
pub fn visible_rows(total: usize, expanded: bool) -> usize {
    if expanded || total <= PAGE + SMALL_REMAINDER { total } else { PAGE }
}

/// "1 movimiento", "3 movimientos".
pub fn plural(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

#[component]
pub fn Rules() -> Element {
    let app = use_app();
    rsx! {
        div { class: "rules__page",
            div { class: "rules__page-head",
                h1 { "Categorías y reglas" }
                p { class: "rules__lead",
                    "Cuando un movimiento nuevo mencione la palabra clave, se le asigna la categoría automáticamente."
                }
                p { class: "rules__lead",
                    "¿Apartas el diezmo, el ahorro u otro porcentaje? "
                    button { r#type: "button", class: "rules__lead-link", onclick: move |_| app.go(Route::Allocations), "Configura tus apartados" }
                    "."
                }
            }
            RuleSection {}
            CategorySection {}
            own_names::OwnNames {}
        }
    }
}

/// "3 movimientos categorizados y 2 movimientos etiquetados con tus reglas."
fn applied_text(r: Applied, with: &str) -> String {
    let mut parts = vec![];
    if r.categorized > 0 {
        parts.push(plural(r.categorized, "movimiento categorizado", "movimientos categorizados"));
    }
    if r.tagged > 0 {
        parts.push(plural(r.tagged, "movimiento etiquetado", "movimientos etiquetados"));
    }
    if parts.is_empty() {
        return format!("Ningún movimiento sin categoría coincidió con {with}.");
    }
    format!("{} con {with}.", parts.join(" y "))
}

#[component]
fn RuleSection() -> Element {
    let app = use_app();
    let mut query = use_signal(String::new);
    let mut expanded = use_signal(|| false);
    // `Some(None)` = nueva.
    let mut editing = use_signal(|| None::<Option<Rule>>);
    let all = app.read(rules::list)?;
    let all_categories = app.read(categories::list)?;
    let all_tags = app.read(tags::list)?;
    let tag_name = |id: &str| all_tags.iter().find(|t| t.tag.id == id).map_or("…".to_owned(), |t| t.tag.name.clone());

    let total = all.len();
    let needle = fold(query.read().trim());
    // Se filtra sin reordenar: el orden es la prioridad.
    let found: Vec<Rule> = all
        .into_iter()
        .filter(|r| {
            let category = all_categories.iter().find(|c| Some(&c.id) == r.category_id.as_ref());
            fold(&r.keyword).contains(&needle)
                || category.is_some_and(|c| fold(&c.name).contains(&needle))
                || r.tag_ids.iter().any(|id| fold(&tag_name(id)).contains(&needle))
        })
        .collect();
    let matches = found.len();
    let shown = visible_rows(matches, expanded());

    let apply = move |only: Option<Rule>| {
        let with = only.as_ref().map_or("tus reglas".to_owned(), |r| format!("«{}»", r.keyword));
        if let Some(r) = app.write(|db| rules::apply(db, only.as_ref().map(|r| r.id.as_str()))) {
            app.notify(applied_text(r, &with));
        }
    };
    rsx! {
        section { class: "rules__section", aria_label: "Reglas",
            div { class: "rules__section-head",
                h2 { "Reglas" }
                div { class: "rules__section-head-actions",
                    if total > 0 {
                        Button { variant: Variant::Secondary, onclick: move |_| apply(None), "Aplicar a movimientos sin categoría" }
                    }
                    Button { onclick: move |_| editing.set(Some(None)), "+ Nueva regla" }
                }
            }
            p { class: "rules__help-note", "Si dos reglas coinciden, gana la más antigua. Editar una regla no cambia su antigüedad." }
            if total > SEARCH_FROM {
                SearchField {
                    label: "Buscar por palabra clave o categoría",
                    value: query(),
                    oninput: move |v| {
                        query.set(v);
                        expanded.set(false);
                    },
                }
            }
            ResultCount { query: query(), count: matches }
            div { class: "table__frame",
                div { class: "table__scroll",
                    table { class: "table__table",
                        thead {
                            tr {
                                th { "Palabra clave" }
                                th { style: "width:260px", "Categoría" }
                                th { style: "width:290px", "Acciones" }
                            }
                        }
                        tbody {
                            if matches == 0 {
                                EmptyRow { columns: 3, query: query(), empty: total == 0, text: "Todavía no creaste ninguna regla." }
                            }
                            for r in found.into_iter().take(shown) {
                                Fragment {
                                    key: "{r.id}",
                                    {
                                        let target = match &r.category_id {
                                            Some(id) => format!("«{}»", name_of(&all_categories, Some(id))),
                                            None => "las etiquetas".to_owned(),
                                        };
                                        let question = format!(
                                            "Se dejará de asignar {target} automáticamente a los movimientos que mencionen «{}».",
                                            r.keyword
                                        );
                                        let (open, edit, run, id) = (r.clone(), r.clone(), r.clone(), r.id.clone());
                                        rsx! {
                                            tr {
                                                td {
                                                    button {
                                                        r#type: "button",
                                                        class: "rules__row-link",
                                                        aria_label: "Editar regla {r.keyword}",
                                                        onclick: move |_| editing.set(Some(Some(open.clone()))),
                                                        strong { "{r.keyword}" }
                                                    }
                                                }
                                                td {
                                                    div { class: "rules__rule-targets",
                                                        if let Some(c) = &r.category_id {
                                                            Badge { label: name_of(&all_categories, Some(c)), color: color_of(&all_categories, Some(c)) }
                                                        }
                                                        for t in r.tag_ids.iter() {
                                                            span { key: "{t}", class: "rules__rule-tag", "{tag_name(t)}" }
                                                        }
                                                    }
                                                }
                                                td {
                                                    div { class: "rules__row-actions",
                                                        button {
                                                            r#type: "button",
                                                            class: "rules__action-link",
                                                            aria_label: "Editar {r.keyword}",
                                                            onclick: move |_| editing.set(Some(Some(edit.clone()))),
                                                            "Editar"
                                                        }
                                                        button {
                                                            r#type: "button",
                                                            class: "rules__quiet-link",
                                                            aria_label: "Aplicar {r.keyword} a movimientos sin categoría",
                                                            onclick: move |_| apply(Some(run.clone())),
                                                            "Aplicar a sin categoría"
                                                        }
                                                        button {
                                                            r#type: "button",
                                                            class: "rules__quiet-delete",
                                                            aria_label: "Eliminar regla {r.keyword}",
                                                            onclick: move |_| {
                                                                let id = id.clone();
                                                                app.ask("Eliminar regla", question.clone(), "Eliminar", move || {
                                                                    app.write(|db| rules::delete(db, &id));
                                                                });
                                                            },
                                                            "Eliminar"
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
            ShowMore { remaining: matches - shown, onclick: move |_| expanded.set(true) }
        }
        if let Some(rule) = editing() {
            RuleDrawer { rule, onclose: move |_| editing.set(None) }
        }
    }
}

/// "Categoría eliminada: 3 movimientos quedaron sin categoría y se eliminó 1 regla."
fn deleted_text(d: Deleted) -> String {
    let mut parts = vec![match d.movements_unassigned {
        1 => "1 movimiento quedó sin categoría".to_owned(),
        n => format!("{n} movimientos quedaron sin categoría"),
    }];
    match d.recurring_unassigned {
        0 => {}
        1 => parts.push("1 recurrente también".to_owned()),
        n => parts.push(format!("{n} recurrentes también")),
    }
    match d.rules_deleted {
        0 => {}
        1 => parts.push("se eliminó 1 regla".to_owned()),
        n => parts.push(format!("se eliminaron {n} reglas")),
    }
    let last = parts.pop().unwrap_or_default();
    let list = if parts.is_empty() { last } else { format!("{} y {last}", parts.join(", ")) };
    format!("Categoría eliminada: {list}.")
}

#[component]
fn CategorySection() -> Element {
    let app = use_app();
    let mut query = use_signal(String::new);
    let mut kind = use_signal(|| None::<MovementKind>);
    let mut expanded = use_signal(|| false);
    let mut editing = use_signal(|| None::<Option<Category>>);
    let all = app.read(categories::list)?;

    let of_kind = |k: MovementKind| all.iter().filter(|c| c.kind == k).count();
    let filters = [
        (None, "Todas".to_owned()),
        (Some(MovementKind::Expense), format!("Gastos ({})", of_kind(MovementKind::Expense))),
        (Some(MovementKind::Income), format!("Ingresos ({})", of_kind(MovementKind::Income))),
    ];
    let needle = fold(query.read().trim());
    let found: Vec<Category> = all
        .iter()
        .filter(|c| kind().is_none_or(|k| c.kind == k) && fold(&c.name).contains(&needle))
        .cloned()
        .collect();
    let matches = found.len();
    let shown = visible_rows(matches, expanded());
    rsx! {
        section { class: "rules__section", aria_label: "Categorías",
            div { class: "rules__section-head",
                h2 { "Categorías" }
                Button { variant: Variant::Secondary, onclick: move |_| editing.set(Some(None)), "+ Nueva categoría" }
            }
            div { class: "rules__toolbar",
                div { class: "rules__chip-row", role: "group", aria_label: "Tipo",
                    for (k, label) in filters {
                        Chip {
                            key: "{label}",
                            label: label.clone(),
                            active: kind() == k,
                            onclick: move |_| {
                                kind.set(k);
                                expanded.set(false);
                            },
                        }
                    }
                }
                if all.len() > SEARCH_FROM {
                    SearchField {
                        label: "Buscar por nombre",
                        value: query(),
                        oninput: move |v| {
                            query.set(v);
                            expanded.set(false);
                        },
                    }
                }
            }
            ResultCount { query: query(), count: matches }
            div { class: "table__frame",
                div { class: "table__scroll",
                    table { class: "table__table",
                        thead {
                            tr {
                                th { "Nombre" }
                                th { style: "width:110px", "Tipo" }
                                th { style: "width:140px", "Origen" }
                                th { style: "width:280px", "Deducción de impuestos" }
                                th { style: "width:160px", "Acciones" }
                            }
                        }
                        tbody {
                            if matches == 0 {
                                EmptyRow { columns: 5, query: query(), empty: all.is_empty(), text: "Todavía no creaste ninguna categoría." }
                            }
                            for c in found.into_iter().take(shown) {
                                Fragment {
                                    key: "{c.id}",
                                    {
                                        let question = format!(
                                            "Los movimientos que usaban «{}» quedarán sin categoría, y se eliminarán las reglas que la asignan. No se borra ningún movimiento.",
                                            c.name
                                        );
                                        // La tasa va solo en el formulario: aquí basta el concepto.
                                        let concept = c.deduction_concept.map(|d| concept_label(d).split(" (").next().unwrap_or_default());
                                        let (open, edit, id) = (c.clone(), c.clone(), c.id.clone());
                                        rsx! {
                                            tr {
                                                td {
                                                    button {
                                                        r#type: "button",
                                                        class: "rules__row-link",
                                                        aria_label: "Editar categoría {c.name}",
                                                        onclick: move |_| editing.set(Some(Some(open.clone()))),
                                                        Badge { label: c.name.clone(), color: color_of(&all, Some(&c.id)) }
                                                    }
                                                }
                                                td { if c.kind == MovementKind::Expense { "Gasto" } else { "Ingreso" } }
                                                td { if c.is_default { "Predeterminada" } else { "Propia" } }
                                                td {
                                                    if let Some(text) = concept { "{text}" } else { span { class: "table__empty-cell", "—" } }
                                                }
                                                td {
                                                    div { class: "rules__row-actions",
                                                        button {
                                                            r#type: "button",
                                                            class: "rules__action-link",
                                                            aria_label: "Editar {c.name}",
                                                            onclick: move |_| editing.set(Some(Some(edit.clone()))),
                                                            "Editar"
                                                        }
                                                        button {
                                                            r#type: "button",
                                                            class: "rules__quiet-delete",
                                                            aria_label: "Eliminar categoría {c.name}",
                                                            onclick: move |_| {
                                                                let id = id.clone();
                                                                app.ask("Eliminar categoría", question.clone(), "Eliminar", move || {
                                                                    if let Some(d) = app.write(|db| categories::delete(db, &id)) {
                                                                        app.notify(deleted_text(d));
                                                                    }
                                                                });
                                                            },
                                                            "Eliminar"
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
            ShowMore { remaining: matches - shown, onclick: move |_| expanded.set(true) }
        }
        if let Some(category) = editing() {
            CategoryDrawer { category, onclose: move |_| editing.set(None) }
        }
    }
}

/// "3 resultados", solo mientras se busca.
#[component]
pub fn ResultCount(query: String, count: usize) -> Element {
    if query.trim().is_empty() {
        return rsx! {};
    }
    let text = plural(count, "resultado", "resultados");
    rsx! { p { class: "rules__results-count", role: "status", "{text}" } }
}

/// Fila de una tabla sin nada que mostrar: porque no hay (`empty`) o porque la búsqueda no halló.
#[component]
pub fn EmptyRow(columns: i64, query: String, empty: bool, text: String) -> Element {
    let q = query.trim();
    let message = match (empty, q) {
        (true, _) => text,
        (false, "") => "Sin resultados".to_owned(),
        (false, q) => format!("Sin resultados para «{q}»"),
    };
    rsx! {
        tr { class: "table__empty-row", td { colspan: columns, "{message}" } }
    }
}

#[component]
pub fn ShowMore(remaining: usize, onclick: EventHandler<()>) -> Element {
    if remaining == 0 {
        return rsx! {};
    }
    rsx! {
        div { class: "rules__show-more-row",
            Button { variant: Variant::Secondary, onclick: move |_| onclick.call(()), "Mostrar más ({remaining} restantes)" }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dice_solo_lo_que_paso_al_aplicar() {
        let text = |categorized, tagged| applied_text(Applied { categorized, tagged }, "tus reglas");
        assert_eq!(text(1, 0), "1 movimiento categorizado con tus reglas.");
        assert_eq!(text(3, 2), "3 movimientos categorizados y 2 movimientos etiquetados con tus reglas.");
        assert_eq!(text(0, 0), "Ningún movimiento sin categoría coincidió con tus reglas.");
    }

    #[test]
    fn dice_que_quedo_sin_categoria_al_borrarla() {
        let text = |movements_unassigned, recurring_unassigned, rules_deleted| {
            deleted_text(Deleted { movements_unassigned, recurring_unassigned, rules_deleted })
        };
        assert_eq!(text(1, 0, 0), "Categoría eliminada: 1 movimiento quedó sin categoría.");
        assert_eq!(
            text(3, 1, 2),
            "Categoría eliminada: 3 movimientos quedaron sin categoría, 1 recurrente también y se eliminaron 2 reglas."
        );
    }

    #[test]
    fn no_esconde_unas_pocas_filas() {
        assert_eq!((visible_rows(35, false), visible_rows(36, false), visible_rows(36, true)), (35, 25, 36));
    }
}
