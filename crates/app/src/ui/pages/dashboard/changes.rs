//! "Qué cambió vs tu promedio" y "Dónde gastas": las dos listas cortas del mes.

use super::open_movements;
use crate::ui::kit::Card;
use crate::ui::state::{use_app, MovementsQuery};
use caudal_core::dates::Period;
use caudal_core::models::MovementKind;
use caudal_core::money::{format_money, Currency};
use caudal_core::services::insights::{category_changes, Merchant};
use caudal_core::services::movements::Pick;
use caudal_core::services::reports::category_trends;
use dioxus::prelude::*;

#[component]
pub fn CategoryChanges(currency: Currency, period: Period, running: bool) -> Element {
    let app = use_app();
    let trends = app.read(|db| category_trends(db, MovementKind::Expense, period, 4))?;
    // Un mes a medias contra meses completos diría que todo bajó: solo se
    // muestran las que ya pasaron su promedio.
    let downs = if running { 0 } else { 2 };
    let changes = category_changes(trends.get(&currency).map_or(&[], Vec::as_slice), 3, downs);
    if changes.is_empty() {
        return rsx! {};
    }
    rsx! {
        Card {
            h2 { class: "insights__card-title", "Qué cambió vs tu promedio" }
            ul { class: "insights__rows",
                for c in changes {
                    {
                        let more = c.diff.is_positive();
                        let (now, average) = (format_money(currency, c.current), format_money(currency, c.average));
                        let (compared, detail) = if c.is_new() {
                            ("categoría nueva".to_owned(), " · nueva este mes".to_owned())
                        } else {
                            let word = if more { "más" } else { "menos" };
                            (format!("{word} que tu promedio de {average}"), format!(" vs tu promedio ({average})"))
                        };
                        let (class, arrow) = if more { ("insights__up", "▲ +") } else { ("insights__down", "▼ -") };
                        let category = c.category_id.clone().map_or(Pick::None, Pick::Is);
                        rsx! {
                            li { key: "{c.category_id:?}",
                                button {
                                    r#type: "button",
                                    class: "insights__row-button",
                                    aria_label: "{c.name}: {now}, {compared}. Ver movimientos",
                                    onclick: move |_| open_movements(app, Some(period), MovementsQuery {
                                        kind: Some(MovementKind::Expense),
                                        category: Some(category.clone()),
                                        ..Default::default()
                                    }),
                                    span { class: "insights__row-top",
                                        span { class: "insights__row-name", "{c.name}" }
                                        span { class: "insights__row-amount", "{now}" }
                                    }
                                    span { class: "insights__row-sub",
                                        span { class, "{arrow}{format_money(currency, c.diff.abs())}" }
                                        "{detail}"
                                    }
                                }
                            }
                        }
                    }
                }
            }
            p { class: "insights__hint",
                if running {
                    "En lo que va del mes, comparado con el promedio de los 3 meses anteriores."
                } else {
                    "Comparado con el promedio de los 3 meses anteriores."
                }
            }
        }
    }
}

#[component]
pub fn TopMerchants(currency: Currency, period: Period, merchants: Vec<Merchant>) -> Element {
    let app = use_app();
    let Some(max) = merchants.first().map(|m| m.total) else { return rsx! {} };
    rsx! {
        Card {
            h2 { class: "insights__card-title", "Dónde gastas" }
            ul { class: "insights__rows",
                for m in merchants {
                    {
                        let total = format_money(currency, m.total);
                        let count = format!("{} {}", m.count, if m.count == 1 { "compra" } else { "compras" });
                        let width = (m.total.ratio(max) * 100.0).max(2.0);
                        let search = m.name.clone();
                        rsx! {
                            li { key: "{m.name}",
                                button {
                                    r#type: "button",
                                    class: "insights__row-button",
                                    aria_label: "{m.name}: {total} en {count}. Ver movimientos",
                                    onclick: move |_| open_movements(app, Some(period), MovementsQuery {
                                        kind: Some(MovementKind::Expense),
                                        search: search.clone(),
                                        ..Default::default()
                                    }),
                                    span { class: "insights__row-top",
                                        span { class: "insights__row-name", "{m.name}" }
                                        span { class: "insights__row-amount", "{total}" }
                                    }
                                    span { class: "insights__track", aria_hidden: true,
                                        span { class: "insights__fill", style: "width:{width:.1}%" }
                                    }
                                    span { class: "insights__row-sub", "{count}" }
                                }
                            }
                        }
                    }
                }
            }
            p { class: "insights__hint", "Los 5 comercios o personas donde más gastaste este mes." }
        }
    }
}
