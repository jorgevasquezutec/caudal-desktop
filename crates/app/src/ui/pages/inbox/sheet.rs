//! El CSV de un banco: de qué cuenta es, y qué hay en cada columna.

use crate::jobs::files::{Sheet, Target};
use crate::ui::kit::{Button, Segmented, SelectField, TextField, Variant};
use crate::ui::state::use_app;
use caudal_core::dates::short_date;
use caudal_core::money::{format_money, Currency};
use caudal_core::parsers::bank_table::Columns;
use caudal_core::services::accounts::{self, AccountKind};
use dioxus::prelude::*;

const NEW: &str = "nueva";

#[component]
pub fn SheetForm(sheet: Sheet, onchange: EventHandler<Sheet>, onagent: EventHandler<()>) -> Element {
    let app = use_app();
    let all: Vec<_> = app.read(accounts::list)?.into_iter().filter(|a| a.kind == AccountKind::Bank).collect();
    let mut options: Vec<(String, String)> = all
        .iter()
        .map(|a| (a.id.clone(), a.ending().map_or_else(|| a.name.clone(), |e| format!("{} {e}", a.name))))
        .collect();
    options.push((NEW.into(), "Una cuenta nueva".into()));
    if sheet.target == Target::Unknown {
        options.insert(0, (String::new(), "Elige la cuenta".into()));
    }
    let value = match &sheet.target {
        Target::Unknown => String::new(),
        Target::New(_) => NEW.into(),
        Target::Known(id) => id.clone(),
    };
    // Con una cuenta de una sola moneda no hay nada que elegir.
    let both = match &sheet.target {
        Target::Unknown => false,
        Target::New(_) => true,
        Target::Known(id) => all.iter().find(|a| a.id == *id).is_some_and(|a| a.currency.is_none()),
    };
    let change = use_callback(move |sheet: Sheet| onchange.call(sheet));
    // Cada control cambia una sola cosa del mismo archivo.
    let with = {
        let sheet = sheet.clone();
        move |edit: &dyn Fn(&mut Sheet)| {
            let mut next = sheet.clone();
            edit(&mut next);
            change.call(next);
        }
    };
    let bank = match &sheet.target {
        Target::New(bank) => Some(bank.clone()),
        _ => None,
    };
    let (pick, name, money) = (with.clone(), with.clone(), with.clone());
    rsx! {
        div { class: "sheet__form",
            div { class: "sheet__fields",
                SelectField {
                    label: "¿De qué cuenta es?",
                    value,
                    options,
                    onchange: move |v: String| {
                        let currency = all.iter().find(|a| a.id == v).and_then(|a| a.currency);
                        pick(&|s| {
                            s.target = match v.as_str() {
                                "" => Target::Unknown,
                                NEW => Target::New(String::new()),
                                id => Target::Known(id.to_owned()),
                            };
                            s.currency = currency.unwrap_or(s.currency);
                        });
                    },
                }
                if let Some(bank) = bank {
                    TextField { label: "Banco", placeholder: "BBVA, Scotiabank…", value: bank, oninput: move |v: String| name(&|s| s.target = Target::New(v.clone())) }
                }
                if both {
                    Segmented {
                        label: "Moneda",
                        options: vec![(Currency::Pen, "S/"), (Currency::Usd, "US$")],
                        value: sheet.currency,
                        onchange: move |c| money(&|s| s.currency = c),
                    }
                }
            }
            match &sheet.reading {
                Err(e) => rsx! { p { class: "gmail__summary-alert", role: "alert", "{e}." } },
                Ok(r) => rsx! {
                    p { class: "gmail__connection-meta", "Así se leen las primeras. Un gasto debe salir con signo menos." }
                    ul { class: "gmail__own-examples",
                        for (i, l) in r.lines.iter().take(3).enumerate() {
                            li { key: "{i}",
                                span { "{short_date(l.date)}" }
                                span { title: "{l.description}", "{l.description}" }
                                span { "{format_money(sheet.currency, l.amount)}" }
                            }
                        }
                    }
                    if !r.skipped.is_empty() {
                        details {
                            summary { class: "gmail__summary-alert",
                                if r.skipped.len() == 1 { "1 fila no se pudo leer" } else { "{r.skipped.len()} filas no se pudieron leer" }
                            }
                            p { class: "gmail__connection-meta", "Un total al pie es normal. Si es una operación, revisa las columnas." }
                            ul { class: "sheet__skipped",
                                for (i, s) in r.skipped.iter().take(20).enumerate() {
                                    li { key: "{i}", "{s}" }
                                }
                            }
                        }
                    }
                },
            }
            details { open: sheet.reading.is_err(),
                summary { "Columnas" }
                ColumnFields { header: sheet.table.header.clone(), columns: sheet.columns.clone(), onchange: move |c: Columns| with(&|s| s.columns = c.clone()) }
            }
            Button { variant: Variant::Link, onclick: move |_| onagent.call(()), "Mejor que lo lea mi agente" }
        }
    }
}

#[component]
fn ColumnFields(header: Vec<String>, columns: Columns, onchange: EventHandler<Columns>) -> Element {
    let titles: Vec<(String, String)> = header.iter().enumerate().map(|(i, t)| (i.to_string(), t.clone())).collect();
    let optional: Vec<_> = std::iter::once((String::new(), "No usar".to_owned())).chain(titles.iter().cloned()).collect();
    let text = |c: Option<usize>| c.map(|i| i.to_string()).unwrap_or_default();
    // Un solo monto, o uno para lo que sale y otro para lo que entra.
    type Set = fn(&mut Columns, Option<usize>);
    let fields: [(&str, Option<usize>, Set); 5] = [
        ("Monto", columns.amount, |c, v| (c.amount, c.out, c.into) = (v, None, None)),
        ("Entra o sale", columns.kind, |c, v| c.kind = v),
        ("Lo que sale (cargos)", columns.out, |c, v| (c.out, c.amount, c.kind) = (v, None, None)),
        ("Lo que entra (abonos)", columns.into, |c, v| (c.into, c.amount, c.kind) = (v, None, None)),
        ("Saldo", columns.balance, |c, v| c.balance = v),
    ];
    let (dated, described) = (columns.clone(), columns.clone());
    rsx! {
        div { class: "sheet__fields",
            SelectField { label: "Fecha", value: columns.date.to_string(), options: titles.clone(), onchange: move |v: String| onchange.call(Columns { date: v.parse().unwrap_or_default(), ..dated.clone() }) }
            SelectField { label: "Descripción", value: columns.description.to_string(), options: titles, onchange: move |v: String| onchange.call(Columns { description: v.parse().unwrap_or_default(), ..described.clone() }) }
            for (label, value, set) in fields {
                SelectField {
                    key: "{label}",
                    label,
                    value: text(value),
                    options: optional.clone(),
                    onchange: {
                        let columns = columns.clone();
                        move |v: String| {
                            let mut next = columns.clone();
                            set(&mut next, v.parse().ok());
                            onchange.call(next);
                        }
                    },
                }
            }
        }
    }
}
