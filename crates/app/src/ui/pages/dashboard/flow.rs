//! "Adónde fue tu dinero": de los ingresos a cada gasto y al ahorro, en bandas
//! con el alto proporcional al monto.

use super::open_movements;
use crate::ui::kit::{cx, Card, NEUTRAL};
use crate::ui::pickers::color_of;
use crate::ui::state::{use_app, MovementsQuery};
use caudal_core::dates::Period;
use caudal_core::models::{Category, MovementKind};
use caudal_core::money::{format_money, Cents, Currency};
use caudal_core::services::insights::{percent_of, FlowKind, FlowNode, MoneyFlow};
use caudal_core::services::movements::Pick;
use dioxus::prelude::*;

/// Más angosto que esto no entra la columna de ingresos: queda solo su total.
const COMPACT_BELOW: f64 = 560.0;
const NODE_W: f64 = 10.0;
const HEADER_H: f64 = 22.0;
/// Alto mínimo por nodo, para que entren sus dos líneas de texto.
const MIN_SLOT: f64 = 34.0;
const SLOT_GAP: f64 = 6.0;
const BASE_H: f64 = 240.0;
const LEFT_LABEL_W: f64 = 150.0;
const RIGHT_LABEL_W: f64 = 170.0;

struct Placed {
    node: FlowNode,
    color: &'static str,
    h: f64,
    /// Borde de arriba del nodo.
    y: f64,
    /// Dónde toca su banda al nodo del centro.
    mid_y: f64,
}

/// Reparte los nodos de un lado de arriba abajo y dice cuánto alto ocuparon.
fn place(nodes: &[FlowNode], total: Cents, categories: &[Category]) -> (Vec<Placed>, f64) {
    let (mut y, mut mid) = (HEADER_H, 0.0);
    let placed = nodes
        .iter()
        .map(|node| {
            let share = node.amount.ratio(total) * BASE_H;
            let h = share.max(2.0);
            let slot = h.max(MIN_SLOT);
            let color = match &node.kind {
                FlowKind::Category(id) => color_of(categories, id.as_deref()),
                FlowKind::Rest => NEUTRAL,
                FlowKind::Savings => "var(--color-success-text)",
            };
            let p = Placed { node: node.clone(), color, h, y: y + (slot - h) / 2.0, mid_y: mid };
            y += slot + SLOT_GAP;
            mid += share;
            p
        })
        .collect();
    (placed, y - SLOT_GAP)
}

fn band(x0: f64, y0: f64, x1: f64, y1: f64, h: f64) -> String {
    let xm = (x0 + x1) / 2.0;
    let (b0, b1) = (y0 + h, y1 + h);
    format!(
        "M{x0:.1},{y0:.1} C{xm:.1},{y0:.1} {xm:.1},{y1:.1} {x1:.1},{y1:.1} L{x1:.1},{b1:.1} C{xm:.1},{b1:.1} {xm:.1},{b0:.1} {x0:.1},{b0:.1} Z"
    )
}

/// Recorta a lo que entra en `width` píxeles.
fn truncate(text: &str, width: f64) -> String {
    let max = ((width / 6.6) as usize).max(6);
    if text.chars().count() <= max {
        return text.to_owned();
    }
    text.chars().take(max - 1).chain(['…']).collect()
}

#[component]
pub fn MoneyFlowCard(currency: Currency, period: Period, flow: MoneyFlow, categories: Vec<Category>) -> Element {
    let app = use_app();
    let mut width = use_signal(|| 720.0_f64);
    let w = width();
    let compact = w < COMPACT_BELOW;
    let right_label = if compact { (w * 0.45).min(150.0) } else { RIGHT_LABEL_W };
    let x_left = if compact { 0.0 } else { LEFT_LABEL_W };
    let x_right = w - right_label - NODE_W;
    let x_mid = if compact { 0.0 } else { ((x_left + x_right) / 2.0).round() };

    let total = flow.total();
    let (uses, uses_h) = place(&flow.uses, total, &categories);
    let (sources, sources_h) = if compact { (vec![], 0.0) } else { place(&flow.sources, total, &categories) };
    let content = uses_h.max(sources_h).max(HEADER_H + BASE_H);
    let mid_top = HEADER_H + (content - HEADER_H - BASE_H) / 2.0;
    let height = content + 4.0;

    let money = |c: Cents| format_money(currency, c);
    let amount = |c: Cents| format!("{} · {}%", money(c), percent_of(c, flow.income));
    let left = flow.income - flow.expense;
    let sentence = if left.0 < 0 {
        format!("Gastaste {}: {} de lo que ganaste y {} de tus ahorros.", money(flow.expense), money(flow.income), money(-left))
    } else {
        format!("De {} que entraron, gastaste {} y te quedaron {}.", money(flow.income), money(flow.expense), money(left))
    };

    rsx! {
        Card {
            h2 { class: "insights__card-title", "Adónde fue tu dinero" }
            p { class: "insights__headline", "{sentence}" }
            div {
                class: "insights__flow",
                onresize: move |e| {
                    let measured = e.get_content_box_size().map_or(0.0, |s| s.width.round());
                    if measured > 0.0 && measured != *width.peek() {
                        width.set(measured);
                    }
                },
                svg {
                    class: "insights__flow-svg",
                    width: "{w}",
                    height: "{height}",
                    view_box: "0 0 {w} {height}",
                    role: "group",
                    "aria-label": "Adónde fue tu dinero. {sentence}",
                    for (i, p) in sources.iter().enumerate() {
                        g { key: "in-{i}",
                            path { class: "insights__flow-band", d: band(x_left + NODE_W, p.y, x_mid, mid_top + p.mid_y, p.h), fill: p.color }
                            rect { x: x_left, y: p.y, width: NODE_W, height: p.h, fill: p.color }
                            text { class: "insights__flow-text", x: x_left - 6.0, y: p.y + p.h / 2.0 - 2.0, text_anchor: "end",
                                tspan { class: "insights__flow-text-strong", "{truncate(&p.node.label, LEFT_LABEL_W)}" }
                                tspan { x: x_left - 6.0, dy: 14, "{amount(p.node.amount)}" }
                            }
                        }
                    }
                    rect { x: x_mid, y: mid_top, width: NODE_W, height: BASE_H, fill: "var(--color-secondary-ink)" }
                    text {
                        class: "insights__flow-text insights__flow-text-strong",
                        x: if compact { 0.0 } else { x_mid + NODE_W / 2.0 },
                        y: 14,
                        text_anchor: if compact { "start" } else { "middle" },
                        "Ingresos {money(flow.income)}"
                    }
                    for (i, p) in uses.iter().enumerate() {
                        {
                            let category = match &p.node.kind {
                                FlowKind::Category(id) => Some(id.clone().map_or(Pick::None, Pick::Is)),
                                _ => None,
                            };
                            let clickable = category.is_some();
                            let name = format!("{}: {}, {}% de tus ingresos", p.node.label, money(p.node.amount), percent_of(p.node.amount, flow.income));
                            let label = if clickable { format!("{name}. Ver movimientos") } else { name };
                            let open = move || {
                                if let Some(category) = category.clone() {
                                    open_movements(app, Some(period), MovementsQuery {
                                        kind: Some(MovementKind::Expense),
                                        category: Some(category),
                                        ..Default::default()
                                    });
                                }
                            };
                            let on_key = open.clone();
                            let text_x = x_right + NODE_W + 6.0;
                            rsx! {
                                g {
                                    key: "out-{i}",
                                    class: cx(&[("insights__flow-clickable", clickable)]),
                                    role: if clickable { "button" } else { "img" },
                                    tabindex: if clickable { "0" },
                                    "aria-label": label,
                                    onclick: move |_| open(),
                                    onkeydown: move |e| {
                                        if e.key() == Key::Enter || e.key() == Key::Character(" ".into()) {
                                            e.prevent_default();
                                            on_key();
                                        }
                                    },
                                    path { class: "insights__flow-band", d: band(x_mid + NODE_W, mid_top + p.mid_y, x_right, p.y, p.h), fill: p.color }
                                    rect { class: "insights__flow-node", x: x_right, y: p.y, width: NODE_W, height: p.h, fill: p.color }
                                    text { class: "insights__flow-text", x: text_x, y: p.y + p.h / 2.0 - 2.0,
                                        tspan { class: "insights__flow-text-strong", "{truncate(&p.node.label, right_label)}" }
                                        tspan { x: text_x, dy: 14, "{amount(p.node.amount)}" }
                                    }
                                }
                            }
                        }
                    }
                }
            }
            p { class: "insights__hint", "El porcentaje es sobre tus ingresos del mes. Toca un gasto para ver sus movimientos." }
        }
    }
}
