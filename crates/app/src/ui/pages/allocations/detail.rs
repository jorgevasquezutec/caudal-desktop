use super::{month_name, month_year};
use crate::ui::kit::{Button, Variant};
use crate::ui::state::use_app;
use caudal_core::dates::Period;
use caudal_core::models::Category;
use caudal_core::money::format_money;
use caudal_core::services::allocations::{self, Allocation, Mark, MatchedBy, SunatKind};
use chrono::{Datelike, NaiveDate};
use dioxus::prelude::*;

/// "14 jul"
fn day(d: NaiveDate) -> String {
    format!("{} {}", d.day(), Period::of_date(d).abbrev())
}

/// De dónde sale cada número del mes elegido.
#[component]
pub fn Detail(allocation: Allocation, period: Period, categories: Vec<Category>) -> Element {
    let app = use_app();
    let month = app.read(|db| allocations::month(db, &allocation.id, period))?;
    let why = |m: &MatchedBy| match m {
        MatchedBy::Category { category_id } => {
            format!("Categoría {}", categories.iter().find(|c| c.id == *category_id).map_or("borrada", |c| &c.name))
        }
        MatchedBy::Pattern { pattern } => format!("El comercio contiene «{pattern}»"),
    };
    rsx! {
        section { class: "apartados__section",
            h2 { "{allocation.name} en {month_year(period)}" }
            Lines { head: ["Fecha", "Ingreso"], numbers: vec!["Base", "Te corresponde"],
                if month.incomes.is_empty() {
                    tr { class: "table__empty-row", td { colspan: 4, "Sin ingresos que cuenten para este apartado este mes." } }
                }
                for i in month.incomes {
                    tr { key: "{i.movement_id}",
                        td { "{day(i.date)}" }
                        td {
                            {i.counterparty.unwrap_or_else(|| "Ingreso".into())}
                            if i.from_receipt {
                                span { class: "apartados__note", "Recibo por honorarios" }
                            }
                        }
                        td { class: "table__right", {format_money(i.currency, i.base)} }
                        td { class: "table__right", {format_money(i.currency, i.amount)} }
                    }
                }
            }
            if !month.payments.is_empty() {
                Lines { head: ["Fecha", "Gasto"], text: "Cuenta porque", numbers: vec!["Monto"],
                    for p in month.payments {
                        tr { key: "{p.movement_id}",
                            td { "{day(p.date)}" }
                            td { {p.counterparty.unwrap_or_else(|| "Gasto".into())} }
                            td { {why(&p.matched_by)} }
                            td { class: "table__right",
                                {format_money(p.currency, p.counted)}
                                // La transferencia es mayor que lo que aporta aquí: se dice por qué.
                                if p.counted != p.amount {
                                    span { class: "apartados__note", "de {format_money(p.currency, p.amount)} según su recibo" }
                                }
                            }
                        }
                    }
                }
            }
            if !month.receipts.is_empty() {
                Lines { head: ["Fecha", "Recibo"], text: "Conceptos", numbers: vec!["Cuenta"],
                    for r in month.receipts {
                        {
                            let concepts: Vec<String> = r
                                .lines
                                .iter()
                                .map(|l| format!("{} {}{}", l.concept, format_money(r.currency, l.amount), if l.counted { "" } else { " (no cuenta aquí)" }))
                                .collect();
                            let origin = if r.linked_movement_id.is_some() { "Ligado a un pago de tu banco" } else { "Sin pago en el banco (efectivo)" };
                            rsx! {
                                tr { key: "{r.id}",
                                    td { "{day(r.date)}" }
                                    td {
                                        "{r.number}"
                                        span { class: "apartados__note", "{origin}" }
                                    }
                                    td { {concepts.join(" · ")} }
                                    td { class: "table__right", {format_money(r.currency, r.counted)} }
                                }
                            }
                        }
                    }
                }
            }
            for (i, s) in month.sunat.into_iter().enumerate() {
                p { key: "{i}", class: "apartados__note",
                    match s.kind {
                        SunatKind::Payment => "Pago a SUNAT: ",
                        SunatKind::Withholding => "Retenido por tu cliente: ",
                    }
                    {format_money(s.currency, s.amount)}
                }
            }
            for mark in month.marks {
                MarkLine { key: "{mark.currency.code()}", id: allocation.id.clone(), mark }
            }
        }
    }
}

/// "Quitar" borra toda la marca del mes; el "Deshacer" de al marcar solo revierte
/// lo último que se sumó.
#[component]
fn MarkLine(id: String, mark: Mark) -> Element {
    let app = use_app();
    let amount = format_money(mark.currency, mark.amount);
    let note = mark.note.as_ref().map(|n| format!(" ({n})")).unwrap_or_default();
    rsx! {
        div { class: "apartados__mark-line",
            p { "Marcaste {amount} como apartado{note}." }
            Button {
                variant: Variant::Secondary,
                onclick: move |_| {
                    let (id, mark) = (id.clone(), mark.clone());
                    if app.write(|db| allocations::delete_mark(db, &id, mark.period, mark.currency)).is_some() {
                        app.notify_action(format!("Quitaste la marca de {}", month_name(mark.period)), "Deshacer", move || {
                            app.write(|db| allocations::set_mark(db, &id, &mark));
                        });
                    }
                },
                "Quitar"
                span { class: "apartados__sr-only", " la marca de {amount}" }
            }
        }
    }
}

#[component]
fn Lines(head: [&'static str; 2], #[props(default)] text: Option<&'static str>, numbers: Vec<&'static str>, children: Element) -> Element {
    rsx! {
        div { class: "table__frame",
            div { class: "table__scroll",
                table { class: "table__table",
                    thead {
                        tr {
                            for h in head.into_iter().chain(text) { th { key: "{h}", "{h}" } }
                            for h in numbers { th { key: "{h}", class: "table__right", "{h}" } }
                        }
                    }
                    tbody { {children} }
                }
            }
        }
    }
}
