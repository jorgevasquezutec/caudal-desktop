//! "Ritmo del mes": gasto acumulado día a día contra el mes anterior.

use super::month_name;
use crate::ui::kit::Card;
use caudal_core::dates::{Period, MONTHS};
use caudal_core::money::{format_money, Cents, Currency};
use caudal_core::services::insights::pace_sentence;
use dioxus::prelude::*;

const W: f64 = 600.0;
const H: f64 = 168.0;
const PAD: f64 = 4.0;

/// El SVG se estira al ancho de la tarjeta, así que no lleva texto: los días y la
/// lectura van en HTML para que no se deformen.
#[component]
pub fn SpendingPace(
    currency: Currency,
    period: Period,
    /// El mes sigue en curso: se compara al día de hoy.
    running: bool,
    /// Acumulado por día, hasta hoy si el mes sigue en curso.
    spent: Vec<Cents>,
    previous: Vec<Cents>,
) -> Element {
    let mut hover = use_signal(|| None::<u32>);
    let before = period.shift(-1);
    let previous_total = previous.last().copied().unwrap_or_default();
    if !previous_total.is_positive() {
        return rsx! {};
    }
    let last_day = spent.len() as u32;
    let sentence = pace_sentence(&spent, &previous, running.then_some(last_day), currency, before);
    let before_name = month_name(before);

    let columns = period.days().max(before.days());
    let top = previous_total.max(spent.last().copied().unwrap_or_default());
    let step = (W - 2.0 * PAD) / f64::from(columns - 1);
    let x = move |day: u32| PAD + f64::from(day - 1) * step;
    let line = |series: &[Cents]| {
        let points = series.iter().enumerate().map(|(i, v)| {
            let y = H - PAD - v.ratio(top) * (H - 2.0 * PAD);
            format!("{}{:.1},{y:.1}", if i == 0 { "M" } else { "L" }, x(i as u32 + 1))
        });
        points.collect::<Vec<_>>().join(" ")
    };
    let reading = |day: u32| {
        let mut text = format!("Día {day}");
        for (name, series) in [("Este mes", &spent), (before_name.as_str(), &previous)] {
            if let Some(v) = series.get(day as usize - 1) {
                text += &format!(" · {name} {}", format_money(currency, *v));
            }
        }
        text
    };
    let previous_month = MONTHS[before.month as usize - 1];

    rsx! {
        Card {
            h2 { class: "insights__card-title", "Ritmo del mes" }
            p { class: "insights__headline", "{sentence}" }
            div {
                svg {
                    class: "insights__pace-svg",
                    view_box: "0 0 {W} {H}",
                    preserve_aspect_ratio: "none",
                    role: "img",
                    "aria-label": "Ritmo del mes. {sentence}",
                    onmouseleave: move |_| hover.set(None),
                    line { class: "insights__pace-base", x1: PAD, x2: W - PAD, y1: H - PAD, y2: H - PAD, "vector-effect": "non-scaling-stroke" }
                    path { class: "insights__pace-previous", d: line(&previous), "vector-effect": "non-scaling-stroke" }
                    path { class: "insights__pace-current", d: line(&spent), "vector-effect": "non-scaling-stroke" }
                    if let Some(day) = hover() {
                        line { class: "insights__pace-cursor", x1: x(day), x2: x(day), y1: PAD, y2: H - PAD, "vector-effect": "non-scaling-stroke" }
                    }
                    for day in 1..=columns {
                        rect {
                            key: "{day}",
                            class: "insights__pace-hit",
                            x: x(day) - step / 2.0,
                            y: 0,
                            width: step,
                            height: H,
                            tabindex: "0",
                            "aria-label": reading(day),
                            onmouseenter: move |_| hover.set(Some(day)),
                            onfocus: move |_| hover.set(Some(day)),
                            onblur: move |_| hover.set(None),
                        }
                    }
                }
                div { class: "insights__pace-axis", aria_hidden: true,
                    span { "1" }
                    span { "{columns.div_ceil(2)}" }
                    span { "{columns}" }
                }
            }
            div { class: "insights__pace-legend", aria_live: "polite",
                if let Some(day) = hover() {
                    span { "{reading(day)}" }
                } else {
                    span { class: "insights__legend-item",
                        span { class: "insights__swatch", aria_hidden: true }
                        "Este mes"
                    }
                    span { class: "insights__legend-item",
                        span { class: "insights__swatch insights__swatch-prev", aria_hidden: true }
                        "{before_name}"
                    }
                }
            }
            p { class: "insights__hint",
                if running {
                    "Gasto acumulado hasta el día {last_day}, comparado con el mismo día de {previous_month}."
                } else {
                    "Gasto acumulado del mes completo, comparado con {previous_month}."
                }
            }
        }
    }
}
