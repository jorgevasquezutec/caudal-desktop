use super::{plural, SEARCH_FROM};
use crate::ui::kit::{category_color, Button, Chip, Drawer, SearchField, TextField, Variant};
use crate::ui::pickers::{CategoryChips, TagPicker};
use crate::ui::state::use_app;
use caudal_core::models::MovementKind;
use caudal_core::services::categories;
use caudal_core::services::rules::{self, Rule};
use caudal_core::text::fold;
use dioxus::prelude::*;

/// Crea una regla, o corrige `rule`. Mientras se escribe la palabra clave dice
/// qué movimientos atraparía.
#[component]
pub fn RuleDrawer(rule: Option<Rule>, onclose: EventHandler<()>) -> Element {
    let app = use_app();
    let mut keyword = use_signal(|| rule.as_ref().map(|r| r.keyword.clone()).unwrap_or_default());
    let mut category = use_signal(|| rule.as_ref().and_then(|r| r.category_id.clone()));
    let mut tag_ids = use_signal(|| rule.as_ref().map(|r| r.tag_ids.clone()).unwrap_or_default());
    let mut query = use_signal(String::new);
    let mut error = use_signal(|| None::<String>);

    let letters = keyword.read().trim().chars().count();
    let too_short = letters == 1 || letters == 2;
    let preview = if letters < 3 { None } else { Some(app.read(|db| rules::preview(db, &keyword.read()))?) };
    let all = app.read(categories::list)?;
    let needle = fold(query.read().trim());

    let title = if rule.is_some() { "Editar regla" } else { "Nueva regla" };
    let id = rule.map(|r| r.id);
    let save = move |e: FormEvent| {
        e.prevent_default();
        let (keyword, category, tag_ids) = (keyword(), category(), tag_ids());
        let saved = app.try_write(|db| match &id {
            Some(id) => rules::update(db, id, &keyword, category.as_deref(), &tag_ids),
            None => rules::create(db, &keyword, category.as_deref(), &tag_ids),
        });
        match saved {
            Ok(_) => onclose.call(()),
            Err(e) => error.set(Some(e)),
        }
    };
    rsx! {
        Drawer { title, onclose,
            form { style: "display:contents", onsubmit: save,
                TextField {
                    label: "Palabra clave",
                    placeholder: "Ej. rappi",
                    autofocus: true,
                    value: keyword(),
                    oninput: move |v| keyword.set(v),
                    error: too_short.then(|| "Usa al menos 3 letras para no atrapar comercios de más".to_owned()),
                }
                if let Some(p) = preview {
                    {
                        let summary = match p.total {
                            0 => "No coincide con ningún movimiento todavía".to_owned(),
                            n => format!("Coincide con {} ({} sin categoría)", plural(n, "movimiento", "movimientos"), p.uncategorized),
                        };
                        rsx! {
                            div { class: "rule-drawer__preview", aria_live: "polite",
                                p { class: "rule-drawer__preview-title", "{summary}" }
                                if !p.examples.is_empty() {
                                    ul { class: "rule-drawer__preview-list",
                                        for text in p.examples { li { "{text}" } }
                                    }
                                }
                            }
                        }
                    }
                }
                p { class: "rule-drawer__hint",
                    "Busca la palabra en el comercio y en la descripción del movimiento, sin importar mayúsculas."
                }
                p { class: "rule-drawer__section-title", "Asigna una categoría, etiquetas, o ambas" }
                if all.len() > SEARCH_FROM {
                    // Enter en el buscador no debe guardar la regla.
                    div { onkeydown: move |e| if e.key() == Key::Enter { e.prevent_default() },
                        SearchField { label: "Buscar categoría", value: query(), oninput: move |v| query.set(v) }
                    }
                }
                for (title, kind) in [("Gastos", MovementKind::Expense), ("Ingresos", MovementKind::Income)] {
                    div { key: "{title}",
                        p { class: "rule-drawer__group-label", "{title}" }
                        if needle.is_empty() {
                            CategoryChips { kind, value: category(), onpick: move |id| category.set(id) }
                        } else {
                            div { class: "rule-drawer__chip-row", role: "group", aria_label: title,
                                for (i, c) in all.iter().enumerate().filter(|(_, c)| c.kind == kind && fold(&c.name).contains(&needle)) {
                                    {
                                        let (id, active) = (c.id.clone(), category.read().as_ref() == Some(&c.id));
                                        rsx! {
                                            Chip {
                                                key: "{c.id}",
                                                label: c.name.clone(),
                                                color: category_color(i),
                                                active,
                                                onclick: move |_| category.set((!active).then(|| id.clone())),
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
                div {
                    p { class: "rule-drawer__group-label", "Etiquetas (opcional)" }
                    TagPicker { selected: tag_ids(), onchange: move |ids| tag_ids.set(ids) }
                }
                if let Some(e) = error() {
                    p { class: "rule-drawer__error", role: "alert", "{e}" }
                }
                div { class: "form__actions",
                    Button { variant: Variant::Secondary, onclick: move |_| onclose.call(()), "Cancelar" }
                    Button { submit: true, disabled: too_short, "Guardar" }
                }
            }
        }
    }
}
