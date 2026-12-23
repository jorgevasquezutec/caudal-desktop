//! Personas: a quién le envía dinero y quién se lo envía. Los bancos escriben el
//! mismo nombre de muchas formas; aquí se ven juntas, y se corrige si se juntó mal.

use super::movements::filters::{presets, RangePicker};
use super::movements::MovementsTabs;
use crate::ui::kit::{cx, Card, Choice, ChoiceList, Popover, SearchField};
use crate::ui::state::{use_app, MovementsQuery, Range, Route};
use caudal_core::dates::{day_month, short_date};
use caudal_core::models::MovementKind;
use caudal_core::money::{format_money, Cents, Currency};
use caudal_core::services::people::{self, LinkKind, People as Report, Person};
use caudal_core::text::fold;
use chrono::{Datelike, NaiveDate};
use dioxus::prelude::*;

const TOP: usize = 10;

fn soles(rows: &[Person]) -> String {
    format_money(Currency::Pen, rows.iter().map(|p| p.total_pen).sum())
}

/// "Este año le enviaste S/ 1,200.00 a 3 personas; te enviaron S/ 5,000.00."
fn headline(range: Range, today: NaiveDate, r: &Report) -> String {
    let preset = presets(today).into_iter().find(|(_, r)| *r == range).map(|(label, _)| label);
    let when = match (preset, range) {
        (Some("Mes anterior"), _) => "El mes pasado".into(),
        (Some("Año anterior"), _) => "El año pasado".into(),
        (_, Range::All) => "En total".into(),
        (Some(label), _) => match label.strip_prefix("Últimos") {
            Some(rest) => format!("En los últimos{rest}"),
            None => label.into(),
        },
        (None, Range::Month(p)) => format!("En {}", p.label().to_lowercase()),
        (None, Range::Days(a, b)) => format!("Entre el {} y el {}", short_date(a), short_date(b)),
    };
    if r.sent.is_empty() && r.received.is_empty() {
        return format!("{when} no hay transferencias con personas.");
    }
    let sent = match r.sent.len() {
        0 => "no le enviaste dinero a nadie".into(),
        1 => format!("le enviaste {} a 1 persona", soles(&r.sent)),
        n => format!("le enviaste {} a {n} personas", soles(&r.sent)),
    };
    let received = match r.received.len() {
        0 => "nadie te envió dinero".into(),
        _ => format!("te enviaron {}", soles(&r.received)),
    };
    format!("{when} {sent}; {received}.")
}

#[component]
pub fn People() -> Element {
    let app = use_app();
    let today = app.read(|db| Ok(db.today()))?;
    let mut range = use_signal(|| {
        let (first, last) = (today.with_ordinal(1), NaiveDate::from_ymd_opt(today.year(), 12, 31));
        Range::Days(first.unwrap_or(today), last.unwrap_or(today))
    });
    let mut query = use_signal(String::new);
    let (from, to) = match range() {
        Range::Month(p) => (p.first_day(), p.last_day()),
        Range::Days(a, b) => (a, b),
        Range::All => (NaiveDate::default(), NaiveDate::from_ymd_opt(today.year() + 1, 12, 31).unwrap_or(today)),
    };
    let report = app.read(|db| people::report(db, from, to))?;
    let sentence = headline(range(), today, &report);
    rsx! {
        div { class: "movements__page",
            div { class: "movements__page-head", h1 { "Movimientos" } }
            MovementsTabs { active: Route::People }
            p { class: "personas__lead",
                "A quién le envías dinero y quién te lo envía. Si un banco escribe el mismo nombre distinto, lo juntamos en una sola persona."
            }
            div { class: "personas__controls",
                RangePicker { range: range(), onchange: move |r| range.set(r) }
                div { class: "personas__search",
                    SearchField { label: "Buscar por nombre", value: query(), oninput: move |v| query.set(v) }
                }
            }
            div {
                p { class: "personas__headline", "{sentence}" }
                div { class: "personas__columns",
                    Column { kind: MovementKind::Expense, rows: report.sent, range: range(), query: query(), today }
                    Column { kind: MovementKind::Income, rows: report.received, range: range(), query: query(), today }
                }
            }
        }
    }
}

/// La otra forma del nombre que coincide con lo buscado, si el nombre mostrado no.
/// `None` si esta persona no coincide.
fn search_hit(p: &Person, needle: &str) -> Option<Option<String>> {
    if fold(&p.name).contains(needle) {
        return Some(None);
    }
    p.aliases.iter().find(|a| fold(&a.name).contains(needle)).map(|a| Some(a.name.clone()))
}

#[component]
fn Column(kind: MovementKind, rows: Vec<Person>, range: Range, query: String, today: NaiveDate) -> Element {
    let mut all = use_signal(|| false);
    let (title, hint, empty) = match kind {
        MovementKind::Expense => {
            ("A quién le envías", "Transferencias, Yape y Plin a personas", "No enviaste dinero a nadie en este periodo.")
        }
        MovementKind::Income => {
            ("Quién te envía", "Personas y empresas que te pagaron", "Nadie te envió dinero en este periodo.")
        }
    };
    let query = query.trim().to_owned();
    let needle = fold(&query);
    let found: Vec<(Person, Option<String>)> =
        rows.iter().filter_map(|p| search_hit(p, &needle).map(|alias| (p.clone(), alias))).collect();
    // Buscando se ven todos los que coinciden.
    let limit = if needle.is_empty() && !all() { TOP } else { found.len() };
    let max = rows.iter().map(|p| p.total_pen).max().unwrap_or_default();
    // Las otras formas del nombre van en la opción: así también se encuentra por ellas.
    let peers: Vec<(String, Choice)> = rows
        .iter()
        .map(|p| {
            let aliases: Vec<&str> = p.aliases.iter().map(|a| a.name.as_str()).collect();
            let label = if aliases.is_empty() { p.name.clone() } else { format!("{} ({})", p.name, aliases.join(", ")) };
            (p.name.clone(), Choice::new(&p.key, label))
        })
        .collect();
    let count = rows.len();
    rsx! {
        Card { class: "personas__section",
            h2 { class: "personas__section-title", "{title}" }
            p { class: "personas__section-hint", "{hint}" }
            if rows.is_empty() {
                p { class: "personas__empty", "{empty}" }
            } else if found.is_empty() {
                p { class: "personas__empty", "Nadie con «{query}» aquí." }
            }
            ul { class: "personas__list",
                for (person, matched) in found.into_iter().take(limit) {
                    Item {
                        key: "{person.key}",
                        peers: peers.iter().filter(|(_, c)| c.value != person.key).cloned().collect::<Vec<_>>(),
                        person,
                        matched,
                        kind,
                        max,
                        range,
                        today,
                    }
                }
            }
            if needle.is_empty() && count > TOP {
                button { r#type: "button", class: "personas__more", onclick: move |_| all.toggle(),
                    if all() { "Ver solo los primeros {TOP}" } else { "Ver todos ({count})" }
                }
            }
        }
    }
}

/// Ancho de una barra. Nunca baja de 3 %: una barra invisible parece un error.
fn width(part: Cents, max: Cents) -> i64 {
    ((part.ratio(max) * 100.0).round() as i64).max(3)
}

#[component]
fn Item(
    person: Person,
    matched: Option<String>,
    /// Nombre y opción de los demás de la columna, para "Juntar con…".
    peers: Vec<(String, Choice)>,
    kind: MovementKind,
    max: Cents,
    range: Range,
    today: NaiveDate,
) -> Element {
    let app = use_app();
    let mut open = use_signal(|| false);
    let mut merging = use_signal(|| false);
    let p = person;
    let income = kind == MovementKind::Income;
    let money = |totals: &std::collections::BTreeMap<Currency, Cents>| {
        totals.iter().map(|(c, v)| format_money(*c, *v)).collect::<Vec<_>>().join(" + ")
    };
    let mut total = format_money(Currency::Pen, p.total_pen);
    if let Some(usd) = p.totals.get(&Currency::Usd) {
        total += &format!(" ({})", format_money(Currency::Usd, *usd));
    }
    let count = match (p.count, income) {
        (1, true) => "1 ingreso".into(),
        (n, true) => format!("{n} ingresos"),
        (1, false) => "1 transferencia".into(),
        (n, false) => format!("{n} transferencias"),
    };
    let also = match (&matched, p.aliases.as_slice()) {
        (Some(alias), _) => Some(format!("También aparece como «{alias}»")),
        (None, []) => None,
        (None, [a]) => Some(format!("También como {}", a.name)),
        (None, [a, b]) => Some(format!("También como {} · {}", a.name, b.name)),
        (None, [a, b, rest @ ..]) => Some(format!("También como {} · {} y {} más", a.name, b.name, rest.len())),
    };
    let days = if p.first_date == p.last_date {
        day_month(p.first_date, today)
    } else {
        format!("Del {} al {}", day_month(p.first_date, today), day_month(p.last_date, today))
    };
    let monthly_max = p.monthly.iter().map(|m| m.total_pen).max().unwrap_or_default();
    let link = use_callback(move |(kind, alias, person, done): (LinkKind, String, String, String)| {
        let Some(change) = app.write(|db| people::add_link(db, kind, &alias, &person)) else { return };
        app.notify_action(done, "Deshacer", move || {
            app.write(|db| people::undo_link(db, &change));
        });
    });
    let search = p.query.clone();
    let (merged, options) = (p.clone(), peers.iter().map(|(_, c)| c.clone()).collect::<Vec<_>>());
    let name = &p.name;
    rsx! {
        li { class: "personas__item",
            button {
                r#type: "button",
                class: "personas__item-button",
                aria_expanded: open(),
                onclick: move |_| open.toggle(),
                span { class: "personas__item-top",
                    span { class: "personas__name", "{name}" }
                    span { class: "personas__total", "{total}" }
                    svg { class: cx(&[("personas__chevron", true), ("personas__chevron-open", open())]), view_box: "0 0 12 12", "aria-hidden": "true",
                        path { d: "M3 4.5l3 3 3-3", fill: "none", stroke: "currentColor", stroke_width: "1.6", stroke_linecap: "round", stroke_linejoin: "round" }
                    }
                }
                span { class: "personas__track", aria_hidden: true,
                    span { class: cx(&[("personas__bar", true), ("personas__bar-income", income)]), style: "width:{width(p.total_pen, max)}%" }
                }
                span { class: "personas__meta",
                    span { "{count} · última {day_month(p.last_date, today)}" }
                    span { class: "personas__tags",
                        if !p.owed.is_empty() {
                            span { class: "personas__owed", "Te debe {money(&p.owed)}" }
                        }
                        if let Some(c) = &p.category_name {
                            span { class: "personas__cat", "{c}" }
                        }
                    }
                }
                if let Some(text) = also {
                    span { class: "personas__also-as", "{text}" }
                }
            }
            div { class: "personas__foot",
                button {
                    r#type: "button",
                    class: "personas__link",
                    aria_label: "Ver movimientos de {name}",
                    onclick: move |_| {
                        app.go(Route::Movements(MovementsQuery {
                            range: Some(range),
                            kind: Some(kind),
                            search: search.clone(),
                            ..Default::default()
                        }));
                    },
                    "Ver movimientos →"
                }
            }
            if open() {
                div { class: "personas__detail",
                    if !p.aliases.is_empty() {
                        ul { class: "personas__alias-list", aria_label: "Otras formas de escribir {name}",
                            for a in p.aliases.iter().cloned() {
                                li { key: "{a.key}", class: "personas__alias-row",
                                    span { class: "personas__alias-name", "{a.name}" }
                                    if a.key != p.key {
                                        button {
                                            r#type: "button",
                                            class: "personas__action",
                                            aria_label: "No es la misma persona: {a.name}",
                                            onclick: {
                                                let (person, done) = (p.key.clone(), format!("Separaste «{}» de {name}.", a.name));
                                                move |_| link.call((LinkKind::Split, a.key.clone(), person.clone(), done.clone()))
                                            },
                                            "No es la misma persona"
                                        }
                                    }
                                }
                            }
                        }
                    }
                    p { class: "personas__range", "{days}" }
                    if p.monthly.len() > 1 {
                        ul { class: "personas__months", aria_label: "Por mes: {name}",
                            for m in &p.monthly {
                                li { key: "{m.period}", class: "personas__month-row",
                                    span { "{m.period.label()}" }
                                    span { class: "personas__month-track", aria_hidden: true,
                                        span { class: "personas__month-bar", style: "width:{width(m.total_pen, monthly_max)}%" }
                                    }
                                    span { class: "personas__month-value", {format_money(Currency::Pen, m.total_pen)} }
                                }
                            }
                        }
                    }
                    if !peers.is_empty() {
                        div { class: "popover__anchor personas__detail-actions",
                            button {
                                r#type: "button",
                                class: "personas__action",
                                aria_haspopup: "dialog",
                                aria_expanded: merging(),
                                onclick: move |_| merging.toggle(),
                                "Juntar con…"
                            }
                            if merging() {
                                Popover { onclose: move |_| merging.set(false), label: "Juntar {name} con",
                                    ChoiceList {
                                        label: "persona",
                                        searchable: true,
                                        options,
                                        onpick: move |key: Option<String>| {
                                            merging.set(false);
                                            let Some((other, choice)) = peers.iter().find(|(_, c)| Some(&c.value) == key.as_ref()) else { return };
                                            let done = format!("Juntaste {} con {other}.", merged.name);
                                            link.call((LinkKind::Merge, merged.key.clone(), choice.value.clone(), done));
                                        },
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
