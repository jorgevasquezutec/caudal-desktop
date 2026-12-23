use super::shortcuts::ShortcutsHelp;
use crate::ui::kit::{provider_color, Button, Chevron, Choice, DateField, FilterSelect, Popover, SearchField, CRITICAL, GOOD, NEUTRAL};
use crate::ui::pickers::category_choices;
use crate::ui::state::{use_app, MovementsQuery, Range, Route};
use caudal_core::dates::{short_date, Period};
use caudal_core::models::{Category, MovementKind};
use caudal_core::money::Currency;
use caudal_core::services::movements::{self, Pick};
use caudal_core::services::tags::TagUsage;
use chrono::{Datelike, Days, NaiveDate};
use dioxus::prelude::*;

const NONE: &str = "none";

fn pick(v: Option<String>) -> Option<Pick> {
    v.map(|v| if v == NONE { Pick::None } else { Pick::Is(v) })
}
fn picked(p: &Option<Pick>) -> Option<String> {
    p.as_ref().map(|p| match p {
        Pick::None => NONE.to_owned(),
        Pick::Is(v) => v.clone(),
    })
}

#[component]
pub fn Filters(query: MovementsQuery, range: Range, categories: Vec<Category>, tags: Vec<TagUsage>) -> Element {
    let app = use_app();
    let q = use_memo(use_reactive!(|query| query));
    let set = move |change: Box<dyn FnOnce(&mut MovementsQuery)>| {
        let mut next = q.peek().clone();
        change(&mut next);
        app.go(Route::Movements(next));
    };
    let providers = app.read(movements::providers)?;
    let kinds = categories.clone();
    let none = |label: &str| Choice::new(NONE, label).color(NEUTRAL);
    let mut category_options = vec![none("Sin categoría")];
    category_options.extend(category_choices(&categories, query.kind));
    let mut provider_options = vec![none("Manual")];
    provider_options.extend(providers.iter().map(|p| Choice::new(p, p).color(provider_color(p))));
    let mut tag_options = vec![none("Sin etiqueta")];
    tag_options.extend(tags.iter().map(|t| Choice::new(&t.tag.id, format!("#{}", t.tag.name))));
    let any = query.kind.is_some()
        || query.currency.is_some()
        || query.provider.is_some()
        || query.category.is_some()
        || query.tag.is_some()
        || query.excluded.is_some();

    rsx! {
        div { class: "movements__filters",
            div { class: "movements__search-row", id: "buscar-movimientos",
                SearchField {
                    label: "Buscar por comercio o descripción",
                    value: query.search.clone(),
                    oninput: move |v| set(Box::new(move |q| q.search = v)),
                }
                ShortcutsHelp {}
            }
            div { class: "movements__filter-bar", role: "group", aria_label: "Filtros",
                RangePicker { range, onchange: move |r| set(Box::new(move |q| q.range = Some(r))) }
                FilterSelect {
                    label: "Tipo",
                    all_label: "Todos",
                    value: query.kind.map(|k| k.as_str().to_owned()),
                    options: vec![Choice::new("income", "Ingresos").color(GOOD), Choice::new("expense", "Gastos").color(CRITICAL)],
                    onchange: move |v: Option<String>| {
                        let kind = v.as_deref().and_then(MovementKind::parse);
                        // Una categoría de gasto no puede filtrar ingresos.
                        let keep = match &q.peek().category {
                            Some(Pick::Is(id)) => kind.is_none() || kinds.iter().any(|c| c.id == *id && Some(c.kind) == kind),
                            _ => true,
                        };
                        set(Box::new(move |q| {
                            q.kind = kind;
                            if !keep { q.category = None; }
                        }))
                    },
                }
                FilterSelect {
                    label: "Moneda",
                    all_label: "Todas",
                    value: query.currency.map(|c| c.code().to_owned()),
                    options: vec![Choice::new("PEN", "Soles"), Choice::new("USD", "Dólares")],
                    onchange: move |v: Option<String>| set(Box::new(move |q| q.currency = v.as_deref().and_then(Currency::parse))),
                }
                FilterSelect {
                    label: "Origen",
                    all_label: "Todos",
                    value: picked(&query.provider),
                    options: provider_options,
                    onchange: move |v| set(Box::new(move |q| q.provider = pick(v))),
                }
                FilterSelect {
                    label: "Categoría",
                    all_label: "Todas",
                    searchable: true,
                    value: picked(&query.category),
                    options: category_options,
                    onchange: move |v| set(Box::new(move |q| q.category = pick(v))),
                }
                if !tags.is_empty() {
                    FilterSelect {
                        label: "Etiqueta",
                        all_label: "Todas",
                        searchable: tags.len() > 8,
                        value: picked(&query.tag),
                        options: tag_options,
                        onchange: move |v| set(Box::new(move |q| q.tag = pick(v))),
                    }
                }
                FilterSelect {
                    label: "Reportes",
                    all_label: "Todos",
                    value: query.excluded.map(|e| if e { "no" } else { "si" }.to_owned()),
                    options: vec![Choice::new("si", "Contabilizados"), Choice::new("no", "No contabilizados")],
                    onchange: move |v: Option<String>| set(Box::new(move |q| q.excluded = v.map(|v| v == "no"))),
                }
                if any {
                    button {
                        r#type: "button",
                        class: "movements__clear-filters",
                        onclick: move |_| set(Box::new(|q| *q = MovementsQuery { range: q.range, search: q.search.clone(), ..Default::default() })),
                        "Quitar filtros"
                    }
                }
            }
        }
    }
}

pub fn presets(today: NaiveDate) -> Vec<(&'static str, Range)> {
    let month = Period::of_date(today);
    let year = |y: i32| Range::Days(NaiveDate::from_ymd_opt(y, 1, 1).unwrap_or(today), NaiveDate::from_ymd_opt(y, 12, 31).unwrap_or(today));
    vec![
        ("Este mes", Range::Month(month)),
        ("Mes anterior", Range::Month(month.shift(-1))),
        ("Últimos 7 días", Range::Days(today - Days::new(6), today)),
        ("Últimos 30 días", Range::Days(today - Days::new(29), today)),
        ("Últimos 3 meses", Range::Days(month.shift(-2).first_day(), month.last_day())),
        ("Este año", year(today.year())),
        ("Año anterior", year(today.year() - 1)),
        ("Todas las fechas", Range::All),
    ]
}

#[component]
pub fn RangePicker(range: Range, onchange: EventHandler<Range>) -> Element {
    let app = use_app();
    let today = app.read(|db| Ok(db.today()))?;
    let mut open = use_signal(|| false);
    let mut from = use_signal(|| None::<NaiveDate>);
    let mut to = use_signal(|| None::<NaiveDate>);
    let presets = presets(today);
    let label = match range {
        _ if presets.iter().any(|(_, r)| *r == range) => {
            presets.iter().find(|(_, r)| *r == range).map(|(l, _)| (*l).to_owned()).unwrap_or_default()
        }
        Range::Month(p) => p.label(),
        Range::Days(a, b) => format!("{} – {}", short_date(a), short_date(b)),
        Range::All => "Todas las fechas".into(),
    };
    let valid = matches!((from(), to()), (Some(a), Some(b)) if a <= b);
    rsx! {
        div { class: "popover__anchor",
            button {
                r#type: "button",
                class: "filter-select__trigger",
                aria_haspopup: "dialog",
                aria_expanded: open(),
                aria_label: "Fechas: {label}",
                onclick: move |_| {
                    let (a, b) = match range {
                        Range::Month(p) => (Some(p.first_day()), Some(p.last_day())),
                        Range::Days(a, b) => (Some(a), Some(b)),
                        Range::All => (None, None),
                    };
                    from.set(a);
                    to.set(b);
                    open.toggle();
                },
                span { class: "filter-select__trigger-label", "Fechas" }
                span { class: "filter-select__trigger-value", "{label}" }
                Chevron {}
            }
            if open() {
                Popover { onclose: move |_| open.set(false), label: "Rango de fechas",
                    div { class: "filter-select__panel",
                        ul { class: "filter-select__list",
                            for (text, r) in presets {
                                li { key: "{text}",
                                    button {
                                        r#type: "button",
                                        class: if r == range { "filter-select__option filter-select__option-active" } else { "filter-select__option" },
                                        aria_pressed: r == range,
                                        onclick: move |_| {
                                            open.set(false);
                                            onchange.call(r);
                                        },
                                        "{text}"
                                    }
                                }
                            }
                        }
                        div { style: "padding:var(--spacing-md);border-top:1px solid var(--color-border);display:grid;gap:var(--spacing-md)",
                            DateField { label: "Desde", value: from(), onchange: move |v| from.set(v) }
                            DateField { label: "Hasta", value: to(), onchange: move |v| to.set(v) }
                            Button {
                                disabled: !valid,
                                onclick: move |_| if let (Some(a), Some(b)) = (from(), to()) {
                                    open.set(false);
                                    onchange.call(Range::Days(a, b));
                                },
                                "Aplicar"
                            }
                        }
                    }
                }
            }
        }
    }
}
