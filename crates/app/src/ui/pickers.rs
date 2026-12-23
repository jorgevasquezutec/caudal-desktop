//! Piezas que conocen los datos: elegir categoría y etiquetas, el resumen del
//! mes y la oferta de crear una regla. Las comparten varias pantallas.

use crate::ui::kit::{category_color, cx, use_uid, Chip, Choice};
use crate::ui::state::{use_app, App};
use caudal_core::models::{Category, Movement, MovementKind, Tag};
use caudal_core::money::{format_money, Cents, Currency};
use caudal_core::services::{categories, rules, tags};
use dioxus::prelude::*;
use std::time::Duration;

/// Categorías como opciones, con su color. Si el mismo nombre existe en gastos y
/// en ingresos, se aclara cuál es cuál.
pub fn category_choices(all: &[Category], kind: Option<MovementKind>) -> Vec<Choice> {
    all.iter()
        .enumerate()
        .filter(|(_, c)| kind.is_none_or(|k| c.kind == k))
        .map(|(i, c)| {
            let repeated = kind.is_none() && all.iter().any(|o| o.id != c.id && o.name == c.name);
            let label = match (repeated, c.kind) {
                (false, _) => c.name.clone(),
                (true, MovementKind::Income) => format!("{} (ingreso)", c.name),
                (true, MovementKind::Expense) => format!("{} (gasto)", c.name),
            };
            Choice::new(&c.id, label).color(category_color(i))
        })
        .collect()
}

pub fn color_of(all: &[Category], id: Option<&str>) -> &'static str {
    all.iter().position(|c| Some(c.id.as_str()) == id).map_or(crate::ui::kit::NEUTRAL, category_color)
}

pub fn name_of(all: &[Category], id: Option<&str>) -> String {
    all.iter().find(|c| Some(c.id.as_str()) == id).map_or("Sin categoría".to_owned(), |c| c.name.clone())
}

const TOP: usize = 6;

/// Categorías como pastillas, las más usadas primero, y "+ Nueva categoría".
/// Tocar la elegida la quita.
#[component]
pub fn CategoryChips(kind: MovementKind, value: Option<String>, onpick: EventHandler<Option<String>>) -> Element {
    let app = use_app();
    let mut expanded = use_signal(|| false);
    let all = app.read(categories::list)?;
    let usage = app.read(categories::recent_usage)?;
    let mut of_kind: Vec<(usize, &Category)> = all.iter().enumerate().filter(|(_, c)| c.kind == kind).collect();
    let mut ranked: Vec<&str> = of_kind.iter().map(|(_, c)| c.id.as_str()).collect();
    ranked.sort_by_key(|id| -usage.get(*id).copied().unwrap_or(0));
    ranked.truncate(TOP);
    let total = of_kind.len();
    if !expanded() && total > TOP + 1 {
        of_kind.retain(|(_, c)| ranked.contains(&c.id.as_str()) || Some(&c.id) == value.as_ref());
    }
    let hidden = total - of_kind.len();
    rsx! {
        div { class: "recategorize-drawer__chip-row", role: "group", aria_label: "Categoría",
            for (i, c) in of_kind {
                {
                    let (id, active) = (c.id.clone(), Some(&c.id) == value.as_ref());
                    rsx! {
                        Chip {
                            key: "{c.id}",
                            label: c.name.clone(),
                            color: category_color(i),
                            active,
                            onclick: move |_| onpick.call((!active).then(|| id.clone())),
                        }
                    }
                }
            }
            if hidden > 0 {
                button {
                    r#type: "button",
                    class: "recategorize-drawer__more-chip",
                    aria_label: "Ver {hidden} categorías más",
                    onclick: move |_| expanded.set(true),
                    "Más ({hidden})"
                }
            }
            NewName {
                open_label: "+ Nueva categoría",
                field_label: "Nombre de la nueva categoría",
                oncreate: move |name: String| {
                    let created = app.try_write(|db| categories::create(db, &name, kind))?;
                    onpick.call(Some(created.id));
                    Ok(())
                },
            }
        }
    }
}

/// Etiquetas como pastillas que se prenden y apagan, y "+ Etiqueta".
#[component]
pub fn TagPicker(selected: Vec<String>, onchange: EventHandler<Vec<String>>) -> Element {
    let app = use_app();
    let all = app.read(tags::list)?;
    let current = selected.clone();
    rsx! {
        div { class: "tag-picker__group", role: "group", aria_label: "Etiquetas",
            for t in all {
                {
                    let (id, active, current) = (t.tag.id.clone(), selected.contains(&t.tag.id), selected.clone());
                    rsx! {
                        button {
                            key: "{t.tag.id}",
                            r#type: "button",
                            class: cx(&[("tag-picker__tag", true), ("tag-picker__active", active)]),
                            aria_pressed: active,
                            onclick: move |_| {
                                let mut next = current.clone();
                                if active { next.retain(|x| *x != id) } else { next.push(id.clone()) }
                                onchange.call(next);
                            },
                            "{t.tag.name}"
                        }
                    }
                }
            }
            NewName {
                open_label: "+ Etiqueta",
                field_label: "Nombre de la nueva etiqueta",
                oncreate: move |name: String| {
                    let created: Tag = app.try_write(|db| tags::create(db, &name))?;
                    let mut next = current.clone();
                    if !next.contains(&created.id) {
                        next.push(created.id);
                    }
                    onchange.call(next);
                    Ok(())
                },
            }
        }
    }
}

/// Botón que se convierte en un campo para crear algo sin salir del formulario.
/// No usa `<form>`: suele estar dentro de otro.
#[component]
fn NewName(open_label: String, field_label: String, oncreate: Callback<String, Result<(), String>>) -> Element {
    let mut name = use_signal(|| None::<String>);
    let mut error = use_signal(|| None::<String>);
    let mut close = move || {
        name.set(None);
        error.set(None);
    };
    let mut submit = move || {
        let text = name.peek().clone().unwrap_or_default();
        if text.trim().is_empty() {
            return;
        }
        match oncreate.call(text) {
            Ok(()) => close(),
            Err(e) => error.set(Some(e)),
        }
    };
    let Some(text) = name() else {
        return rsx! {
            button { r#type: "button", class: "tag-picker__tag tag-picker__add", onclick: move |_| name.set(Some(String::new())), "{open_label}" }
        };
    };
    rsx! {
        span { class: "tag-picker__form",
            input {
                class: "tag-picker__input",
                value: "{text}",
                maxlength: 40,
                aria_label: "{field_label}",
                placeholder: "Nombre",
                onmounted: move |e| async move { let _ = e.set_focus(true).await; },
                oninput: move |e| name.set(Some(e.value())),
                onkeydown: move |e| match e.key() {
                    Key::Enter => { e.prevent_default(); submit(); }
                    Key::Escape => { e.stop_propagation(); close(); }
                    _ => {}
                },
            }
            button { r#type: "button", class: "tag-picker__save", disabled: text.trim().is_empty(), onclick: move |_| submit(), "Crear" }
            button { r#type: "button", class: "tag-picker__cancel", onclick: move |_| close(), "Cancelar" }
        }
        if let Some(e) = error() {
            p { class: "tag-picker__error", role: "alert", "{e}" }
        }
    }
}

/// Entró, salió y lo que quedó. `children` va debajo (los apartados del mes).
#[component]
pub fn MonthSummary(
    currency: Currency,
    income: Cents,
    expense: Cents,
    /// Moneda que acompaña a la principal: se muestra más chica.
    #[props(default)]
    secondary: bool,
    #[props(default)] show_currency: bool,
    #[props(default)] note: Option<String>,
    children: Element,
) -> Element {
    let balance = income - expense;
    let good = balance.0 >= 0;
    let label = match (secondary, good) {
        (true, _) => "Saldo",
        (false, true) => "Te quedó",
        (false, false) => "Gastaste de más",
    };
    let sign = if good { "+" } else { "−" };
    rsx! {
        div { class: cx(&[("month-summary__panel", true), ("month-summary__secondary", secondary)]),
            if show_currency {
                span { class: "month-summary__currency-tag", "{currency.code()}" }
            }
            dl { class: "month-summary__figures",
                div { class: "month-summary__figure",
                    dt { class: "month-summary__label", "Entró" }
                    dd { class: "month-summary__amount month-summary__income", "{format_money(currency, income)}" }
                }
                div { class: "month-summary__figure",
                    dt { class: "month-summary__label", "Salió" }
                    dd { class: "month-summary__amount", "{format_money(currency, expense)}" }
                }
                div { class: "month-summary__figure month-summary__result",
                    dt { class: "month-summary__label", "{label}" }
                    dd {
                        class: cx(&[
                            ("month-summary__amount month-summary__balance", true),
                            ("month-summary__income", !secondary && good),
                            ("month-summary__negative", !secondary && !good),
                        ]),
                        "{sign}{format_money(currency, balance.abs())}"
                    }
                    if let Some(n) = note {
                        dd { class: "month-summary__note", "{n}" }
                    }
                }
            }
            {children}
        }
    }
}

// Oferta de regla ------------------------------------------------------------------

/// Después de categorizar a mano: "¿Siempre categorizar «X» como Y?".
#[derive(Clone, PartialEq)]
pub enum RuleOffer {
    Ask { movement_id: String, category_id: String, category: String, keyword: String, would_change: usize, tags: Vec<Tag> },
    Done { rule_id: String, updated: Vec<String> },
}

/// Prepara la oferta para ese movimiento, si hay de qué hacer una regla.
pub fn offer_rule(app: App, movement: &Movement, category_id: &str) -> Option<RuleOffer> {
    app.peek(|db| {
        let Some(s) = rules::suggest(db, &movement.id, category_id)? else { return Ok(None) };
        Ok(Some(RuleOffer::Ask {
            movement_id: movement.id.clone(),
            category_id: category_id.to_owned(),
            category: categories::get(db, category_id)?.name,
            keyword: s.keyword,
            would_change: s.would_change.len(),
            tags: movement.tags.clone(),
        }))
    })
    .flatten()
}

#[component]
pub fn RuleOfferBar(offer: Signal<Option<RuleOffer>>) -> Element {
    let app = use_app();
    let mut tag_ids = use_signal(Vec::<String>::new);
    let Some(current) = offer() else { return rsx! {} };
    rsx! {
        div { class: "rule-offer__bar", role: "status", aria_live: "polite",
            match current {
                RuleOffer::Ask { movement_id, category_id, category, keyword, would_change, tags } => rsx! {
                    div { class: "rule-offer__text",
                        p { class: "rule-offer__question", "¿Siempre categorizar «{keyword}» como {category}?" }
                        p { class: "rule-offer__detail",
                            match would_change {
                                0 => "No hay otros movimientos sin categoría que cambiar; aplicará a los próximos.".to_owned(),
                                1 => "Cambiaría 1 movimiento más sin categoría.".to_owned(),
                                n => format!("Cambiaría {n} movimientos más sin categoría."),
                            }
                        }
                        if !tags.is_empty() {
                            div { class: "rule-offer__tags",
                                span { class: "rule-offer__detail", "También etiquetar con:" }
                                for t in tags {
                                    {
                                        let active = tag_ids.read().contains(&t.id);
                                        rsx! {
                                            button {
                                                key: "{t.id}",
                                                r#type: "button",
                                                class: cx(&[("tag-picker__tag", true), ("tag-picker__active", active)]),
                                                aria_pressed: active,
                                                onclick: move |_| {
                                                    let mut ids = tag_ids.write();
                                                    if active { ids.retain(|x| *x != t.id) } else { ids.push(t.id.clone()) }
                                                },
                                                "{t.name}"
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                    div { class: "rule-offer__actions",
                        button {
                            r#type: "button",
                            class: "rule-offer__primary",
                            onclick: move |_| {
                                let ids = tag_ids.take();
                                let made = app.write(|db| rules::from_movement(db, &movement_id, &category_id, &ids));
                                let Some((rule, updated)) = made else { return };
                                let done = RuleOffer::Done { rule_id: rule.id, updated };
                                offer.set(Some(done.clone()));
                                spawn(async move {
                                    tokio::time::sleep(Duration::from_secs(12)).await;
                                    if *offer.peek() == Some(done) {
                                        offer.set(None);
                                    }
                                });
                            },
                            "Sí, crear regla"
                        }
                        button { r#type: "button", class: "rule-offer__secondary", onclick: move |_| offer.set(None), "No" }
                    }
                },
                RuleOffer::Done { rule_id, updated } => rsx! {
                    p { class: "rule-offer__question",
                        if updated.len() == 1 { "Regla creada: 1 movimiento actualizado" } else { "Regla creada: {updated.len()} movimientos actualizados" }
                    }
                    div { class: "rule-offer__actions",
                        button {
                            r#type: "button",
                            class: "rule-offer__link",
                            onclick: move |_| {
                                app.write(|db| rules::undo(db, &rule_id, &updated));
                                offer.set(None);
                            },
                            "Deshacer"
                        }
                        button { r#type: "button", class: "rule-offer__link", aria_label: "Cerrar aviso", onclick: move |_| offer.set(None), "Cerrar" }
                    }
                },
            }
        }
    }
}

/// Bancos y billeteras comunes en Perú, más los que ya usó la persona.
const PROVIDERS: [&str; 9] = ["BCP", "Interbank", "BBVA", "Scotiabank", "CMR", "Diners", "iO", "Yape", "Plin"];

/// Banco o cuenta: sugiere los conocidos y acepta cualquier otro.
#[component]
pub fn ProviderField(value: String, known: Vec<String>, onchange: EventHandler<String>) -> Element {
    let list = use_uid("bancos");
    let id = use_uid("banco");
    let mut options: Vec<String> = PROVIDERS.iter().map(|p| (*p).to_owned()).collect();
    options.extend(known.into_iter().filter(|p| !PROVIDERS.iter().any(|q| q.eq_ignore_ascii_case(p))));
    rsx! {
        div { class: "text-field__group",
            label { class: "text-field__label", r#for: "{id}", "Banco o cuenta" }
            input {
                id: "{id}",
                class: "text-field__field",
                list: "{list}",
                value: "{value}",
                placeholder: "Opcional",
                autocomplete: "off",
                oninput: move |e| onchange.call(e.value()),
            }
            datalist { id: "{list}",
                for o in options { option { key: "{o}", value: "{o}" } }
            }
        }
    }
}
