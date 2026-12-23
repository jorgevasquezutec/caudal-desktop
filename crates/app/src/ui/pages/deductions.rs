//! Deducción adicional de 3 UIT: cuánto se lleva en el año y qué comercios y
//! categorías cuentan. Siempre es un estimado: solo suma lo que el usuario marcó.

use super::taxes::{round_pen, TaxTabs, YearChips};
use crate::ui::kit::{cx, parse_amount, Button, Card, TextField, Variant};
use crate::ui::state::{use_app, App, Route};
use caudal_core::models::{DeductionConcept, MovementKind};
use caudal_core::money::{format_money, Cents, Currency};
use caudal_core::services::deductions::{self, AnsweredMerchant, Candidate, ConceptProgress, Summary, CONCEPT_RULES};
use caudal_core::services::{categories, taxes};
use chrono::Datelike;
use dioxus::prelude::*;

fn pen(value: Cents) -> String {
    format_money(Currency::Pen, value)
}

fn expenses(n: usize) -> String {
    if n == 1 { "1 gasto".to_owned() } else { format!("{n} gastos") }
}

/// "alquiler de inmuebles", para meterlo en una frase.
fn short_label(concept: DeductionConcept) -> String {
    let rule = CONCEPT_RULES.iter().find(|r| r.concept == concept);
    let label = rule.map_or(concept.as_str(), |r| r.label);
    // "EsSalud" conserva sus mayúsculas.
    if label.starts_with("EsSalud") { label.to_owned() } else { label.to_lowercase() }
}

/// Guarda qué es un comercio y ofrece volver a como estaba. `before`: `None` si
/// nadie había respondido por él.
fn answer(app: App, merchant: String, concept: Option<DeductionConcept>, before: Option<Option<DeductionConcept>>) {
    if app.write(|db| deductions::set_merchant(db, &merchant, concept)).is_none() {
        return;
    }
    let text = match concept {
        Some(c) => format!("{merchant} cuenta como {}", short_label(c)),
        None => format!("{merchant} no cuenta"),
    };
    app.notify_action(text, "Deshacer", move || {
        app.write(|db| match before {
            None => deductions::clear_merchant(db, &merchant),
            Some(old) => deductions::set_merchant(db, &merchant, old),
        });
    });
}

/// Elige un concepto o "No cuenta". Con `ask`, empieza sin nada elegido.
#[component]
fn ConceptSelect(
    label: String,
    #[props(default)] value: Option<DeductionConcept>,
    #[props(default)] ask: Option<&'static str>,
    onpick: EventHandler<Option<DeductionConcept>>,
) -> Element {
    rsx! {
        select {
            class: "deductions__select",
            aria_label: label,
            onchange: move |e| onpick.call(DeductionConcept::parse(&e.value())),
            match ask {
                Some(text) => rsx! { option { value: "", disabled: true, selected: true, "{text}" } },
                None => rsx! { option { value: "", selected: value.is_none(), "No cuenta" } },
            }
            for r in CONCEPT_RULES.iter() {
                option { key: "{r.concept.as_str()}", value: r.concept.as_str(), selected: value == Some(r.concept),
                    "{r.label} ({r.rate.short()} %)"
                }
            }
        }
    }
}

#[component]
pub fn Deductions() -> Element {
    let app = use_app();
    let this_year = app.read(|db| Ok(db.today().year()))?;
    let year = use_signal(|| this_year);
    let closed = year() < this_year;
    let summary = app.read(|db| deductions::summary(db, year()))?;
    let found = app.read(|db| deductions::candidates(db, year()))?;
    let at_stake = if closed {
        format!("{year} ya cerró: aquí lo consultas, pero ya no se puede cambiar.")
    } else {
        "Aquí ves cuánto llevas acumulado mientras todavía puedes hacer algo al respecto.".to_owned()
    };
    rsx! {
        div { class: "deductions__page",
            div { class: "deductions__page-head", h1 { "Impuestos" } }
            TaxTabs { active: Route::Deductions }
            p { class: "deductions__lead",
                "Si tienes ingresos de 4ta o 5ta categoría, ciertos gastos personales descuentan hasta 3 UIT del monto sobre el que SUNAT calcula tu impuesto: menos base, menos impuesto por pagar en tu declaración anual. {at_stake}"
            }
            YearChips { year, this_year }
            Progress { key: "{year}", summary: summary.clone(), closed }
            // Sin DNI en la boleta, nada de lo de arriba cuenta.
            if !closed {
                Card { class: "deductions__dni-callout",
                    p { class: "deductions__dni-text",
                        strong { "Pide tu boleta con DNI." }
                        " SUNAT solo cuenta gastos con boleta electrónica emitida con tu número de DNI. Si no lo diste en caja, ese gasto no va a contar, aunque aquí lo veamos sumado."
                    }
                }
            }
            if !found.candidates.is_empty() {
                Pending { candidates: found.candidates, auto_excluded: found.auto_excluded }
            }
            if !found.answered_merchants.is_empty() {
                Answered { merchants: found.answered_merchants }
            }
            Concepts { concepts: summary.concepts }
            Mapping {}
        }
    }
}

// Avance ---------------------------------------------------------------------------------------

#[component]
fn Progress(summary: Summary, closed: bool) -> Element {
    let s = summary;
    let year = s.year;
    let ratio = s.cap_used_ratio.unwrap_or(0.0);
    let percent = (ratio * 100.0).round() as i64;
    let at_risk: usize = s.concepts.iter().map(|c| c.at_risk_count).sum();
    let limit = round_pen(deductions::BANCARIZATION_THRESHOLD);
    let cap = s.cap_pen.map(|c| format!("de {} (tope de 3 UIT)", round_pen(c)));
    let counted = s.counted_pen.map_or("—".to_owned(), pen);
    let left = s.remaining_pen.filter(|_| ratio > 0.0).map(|r| match (r.is_positive(), closed) {
        (false, _) => format!("Llegaste al tope de 3 UIT de {year}."),
        (true, true) => format!("Quedó sin usar {} del tope de {year}.", round_pen(r)),
        (true, false) => format!("Usaste {percent} % del tope. Te quedan {} por usar.", round_pen(r)),
    });
    let d = &s.diagnostics;
    rsx! {
        Card {
            div { class: "deductions__progress-card",
                div { class: "deductions__progress-head",
                    span { class: "deductions__progress-label", "Deducción estimada {year}" }
                    span { class: "deductions__progress-cap",
                        match cap { Some(text) => rsx! { "{text}" }, None => rsx! { "Todavía no tenemos la UIT de {year}" } }
                    }
                }
                span { class: "deductions__progress-amount", "{counted}" }
                if s.uit_value.is_none() {
                    p { class: "deductions__lead",
                        "Llevas {pen(s.deductible_pen)} antes del tope. El MEF publica la UIT de cada año en El Peruano, en la segunda quincena de diciembre: escríbela aquí cuando salga."
                    }
                    UitForm { year, value: None }
                }
                if d.counted_expenses == 0 {
                    div { class: "deductions__empty-explain",
                        if d.total_expenses == 0 {
                            span { class: "deductions__empty-title", "No hay gastos registrados en este año" }
                        } else {
                            span { class: "deductions__empty-title", "Todavía no contamos ninguno de tus gastos" }
                            p { class: "deductions__lead",
                                "Tienes {expenses(d.total_expenses)} este año, pero ninguno está marcado como deducible. "
                                if d.pending_merchants > 0 {
                                    if d.pending_merchants == 1 { "Hay 1 comercio por revisar" } else { "Hay {d.pending_merchants} comercios por revisar" }
                                    ": responde y el total se actualiza al instante, también hacia atrás. "
                                    button {
                                        r#type: "button",
                                        class: "deductions__link-btn",
                                        onclick: move |_| { document::eval("document.getElementById('comercios')?.scrollIntoView({ behavior: 'smooth' })"); },
                                        "Revisar comercios ↓"
                                    }
                                } else {
                                    "Marca abajo qué comercios o categorías cuentan."
                                }
                            }
                        }
                    }
                }
                if ratio > 0.0 {
                    div {
                        class: "deductions__bar",
                        role: "progressbar",
                        aria_valuemin: 0,
                        aria_valuemax: 100,
                        aria_valuenow: percent,
                        aria_label: "Avance hacia el tope de 3 UIT",
                        // Un mínimo visible: un 1 % real no debe verse como nada.
                        div {
                            class: cx(&[("deductions__bar-fill", true), ("deductions__bar-fill-full", ratio >= 1.0)]),
                            style: "width:{ratio * 100.0:.1}%;min-width:6px",
                        }
                    }
                }
                if let Some(text) = left {
                    p { class: "deductions__remaining", "{text}" }
                }
                details { class: "deductions__how-to",
                    summary { "¿Cómo se calcula?" }
                    p { class: "deductions__disclaimer",
                        "Es un estimado hecho con los comercios y categorías que tú marcaste como deducibles. No podemos ver si cada boleta se emitió con tu DNI ni la actividad registrada del negocio, que es lo que SUNAT revisa. La cifra oficial la calcula SUNAT en su plataforma de deducciones, en marzo del año siguiente."
                    }
                    if let Some(uit) = s.uit_value {
                        UitForm { year, value: Some(uit) }
                    }
                }
                if at_risk > 0 {
                    p { class: "deductions__warning",
                        if at_risk == 1 {
                            "1 gasto llega a {limit} o más: solo es deducible si lo pagaste por transferencia, depósito o tarjeta."
                        } else {
                            "{at_risk} gastos llegan a {limit} o más: solo son deducibles si los pagaste por transferencia, depósito o tarjeta."
                        }
                    }
                }
            }
        }
    }
}

/// La UIT del año: escribirla si falta o corregirla.
#[component]
pub fn UitForm(year: i32, value: Option<Cents>) -> Element {
    let app = use_app();
    let mut text = use_signal(|| value.map(|v| v.to_string()).unwrap_or_default());
    let mut error = use_signal(|| None::<String>);
    let save = move |e: FormEvent| {
        e.prevent_default();
        let cents = parse_amount(&text.read()).unwrap_or_default();
        match app.try_write(|db| taxes::set_uit(db, year, cents)) {
            Ok(()) => {
                error.set(None);
                app.notify(format!("UIT de {year} guardada."));
            }
            Err(e) => error.set(Some(e)),
        }
    };
    rsx! {
        form { class: "deductions__uit", onsubmit: save,
            TextField { label: "Valor de la UIT de {year} (S/)", placeholder: "Ej. 5500", value: text(), error: error(), oninput: move |v| text.set(v) }
            Button { submit: true, variant: Variant::Secondary, "Guardar UIT" }
        }
    }
}

// Comercios --------------------------------------------------------------------------------------

#[component]
fn Pending(candidates: Vec<Candidate>, auto_excluded: usize) -> Element {
    let app = use_app();
    let merchants: Vec<String> = candidates.iter().map(|c| c.merchant.clone()).collect();
    let n = merchants.len();
    let discarded = match auto_excluded {
        0 => String::new(),
        1 => "Ya descartamos 1 comercio que no puede ser deducible (grifos, peajes, transferencias, supermercados), así que solo preguntamos por los que podrían serlo. ".to_owned(),
        n => format!("Ya descartamos {n} comercios que no pueden ser deducibles (grifos, peajes, transferencias, supermercados), así que solo preguntamos por los que podrían serlo. "),
    };
    rsx! {
        section { class: "deductions__section", aria_labelledby: "comercios",
            div { class: "deductions__map-head",
                h2 { id: "comercios", "Comercios por revisar" }
                p { class: "deductions__lead",
                    "Ordenados por monto. {discarded}Cada respuesta se guarda y la puedes cambiar después en “Respondidos”."
                }
            }
            div { class: "table__frame",
                div { class: "table__scroll",
                    table { class: "table__table",
                        thead {
                            tr {
                                th { "Comercio" }
                                th { class: "table__right", "Gastado" }
                                th { "¿Qué es?" }
                            }
                        }
                        tbody {
                            for c in candidates {
                                CandidateRow { key: "{c.merchant}", candidate: c }
                            }
                        }
                    }
                }
            }
            div {
                button {
                    r#type: "button",
                    class: "deductions__link-btn",
                    onclick: move |_| {
                        let merchants = merchants.clone();
                        app.ask(
                            if n == 1 { "¿Marcar 1 comercio como «No cuenta»?".to_owned() } else { format!("¿Marcar {n} comercios como «No cuenta»?") },
                            "Dejarán de preguntarse y no sumarán a tu deducción. Después puedes cambiar cualquiera desde “Respondidos”.",
                            "Marcar como No cuenta",
                            move || {
                                let all = merchants.clone();
                                let saved = app.write(|db| db.tx(|| all.iter().try_for_each(|m| deductions::set_merchant(db, m, None))));
                                if saved.is_some() {
                                    let text = if n == 1 { "1 comercio marcado como No cuenta".to_owned() } else { format!("{n} comercios marcados como No cuenta") };
                                    app.notify_action(text, "Deshacer", move || {
                                        app.write(|db| db.tx(|| all.iter().try_for_each(|m| deductions::clear_merchant(db, m))));
                                    });
                                }
                            },
                        );
                    },
                    "Marcar el resto como No cuenta"
                }
            }
        }
    }
}

#[component]
fn CandidateRow(candidate: Candidate) -> Element {
    let app = use_app();
    let c = candidate;
    let (yes, no, other) = (c.merchant.clone(), c.merchant.clone(), c.merchant.clone());
    let ask = if c.suggested.is_some() { "Otro concepto…" } else { "Es de…" };
    rsx! {
        tr {
            td {
                span { class: "deductions__concept-name",
                    span { "{c.merchant}" }
                    span { class: "deductions__concept-note", "{expenses(c.movement_count)}" }
                }
            }
            td { class: "table__right deductions__amount", "{pen(c.spent_pen)}" }
            td {
                span { class: "deductions__answer-cell",
                    if let Some(s) = c.suggested {
                        button {
                            r#type: "button",
                            class: "button__btn button__primary deductions__answer",
                            aria_label: "{c.merchant}: sí, es {short_label(s)}",
                            onclick: move |_| answer(app, yes.clone(), Some(s), None),
                            "Sí, es {short_label(s)}"
                        }
                    }
                    button {
                        r#type: "button",
                        class: "button__btn button__secondary deductions__answer",
                        aria_label: "{c.merchant} no cuenta",
                        onclick: move |_| answer(app, no.clone(), None, None),
                        "No cuenta"
                    }
                    ConceptSelect {
                        label: "Qué es {c.merchant}",
                        ask,
                        onpick: move |concept: Option<DeductionConcept>| if concept.is_some() { answer(app, other.clone(), concept, None) },
                    }
                }
            }
        }
    }
}

#[component]
fn Answered(merchants: Vec<AnsweredMerchant>) -> Element {
    let app = use_app();
    rsx! {
        details { class: "deductions__answered",
            summary { "Respondidos ({merchants.len()})" }
            ul { class: "deductions__answered-list",
                for a in merchants {
                    li { key: "{a.merchant}", class: "deductions__answered-row",
                        span { class: "deductions__answered-name",
                            "{a.merchant}"
                            span { class: "deductions__concept-note", "{expenses(a.movement_count)} · {pen(a.spent_pen)}" }
                        }
                        ConceptSelect {
                            label: "Cambiar respuesta de {a.merchant}",
                            value: a.concept,
                            onpick: move |concept| answer(app, a.merchant.clone(), concept, Some(a.concept)),
                        }
                    }
                }
            }
        }
    }
}

// Conceptos y categorías ----------------------------------------------------------------------------

#[component]
fn Concepts(concepts: Vec<ConceptProgress>) -> Element {
    let nothing = concepts.iter().all(|c| c.movement_count == 0);
    rsx! {
        section { class: "deductions__section", aria_labelledby: "conceptos",
            div { class: "deductions__map-head",
                h2 { id: "conceptos", "Cuánto aporta cada concepto" }
                p { class: "deductions__lead", "De cada gasto solo aporta un porcentaje al tope. En restaurantes, por ejemplo, el 15 %." }
            }
            if nothing {
                p { class: "deductions__disclaimer",
                    "Ningún concepto suma todavía. Cuando marques comercios o categorías, verás aquí cuánto aporta cada uno."
                }
            } else {
                div { class: "table__frame",
                    div { class: "table__scroll",
                        table { class: "table__table",
                            thead {
                                tr {
                                    th { "Concepto" }
                                    th { class: "table__right", "Gastado" }
                                    th { class: "table__right", "Se deduce" }
                                    th { class: "table__right", "Aporta" }
                                    th { class: "table__right", "Movs." }
                                    th { class: "table__right", "Por revisar" }
                                }
                            }
                            tbody {
                                for c in concepts {
                                    tr { key: "{c.concept.as_str()}", class: cx(&[("table__muted", c.movement_count == 0)]),
                                        td {
                                            span { class: "deductions__concept-name",
                                                span { "{c.label}" }
                                                span { class: "deductions__concept-note", "{c.note}" }
                                            }
                                        }
                                        td { class: "table__right deductions__amount", "{pen(c.spent_pen)}" }
                                        td { class: "table__right deductions__rate", "{c.rate.short()} %" }
                                        td { class: "table__right deductions__amount", "{pen(c.deductible_pen)}" }
                                        td { class: "table__right deductions__amount", "{c.movement_count}" }
                                        td { class: "table__right",
                                            if c.at_risk_count == 0 { "—" } else { span { class: "deductions__at-risk", "{c.at_risk_count}" } }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
            p { class: "deductions__disclaimer",
                "Gastos médicos, honorarios profesionales y alquiler dependen del comprobante, no del comercio, así que no los detectamos solos. Si los marcas aquí, cuentan. Si tienes de esos y no los marcaste, tu deducción real es mayor que este estimado."
            }
        }
    }
}

#[component]
fn Mapping() -> Element {
    let app = use_app();
    // Una categoría de ingresos no sustenta ninguna deducción.
    let all = app.read(categories::list)?.into_iter().filter(|c| c.kind == MovementKind::Expense);
    rsx! {
        section { class: "deductions__section", aria_labelledby: "categorias",
            div { class: "deductions__map-head",
                h2 { id: "categorias", "Qué categorías cuentan" }
                p { class: "deductions__lead",
                    "Nada se asume por el nombre: “Salud” puede ser una consulta médica (deducible) o una compra en farmacia (no lo es). Marca tú cuáles corresponden a cada concepto."
                }
            }
            div { class: "table__frame",
                div { class: "table__scroll",
                    table { class: "table__table",
                        thead {
                            tr {
                                th { "Categoría" }
                                th { "Cuenta para" }
                            }
                        }
                        tbody {
                            for c in all {
                                tr { key: "{c.id}",
                                    td { "{c.name}" }
                                    td {
                                        ConceptSelect {
                                            label: "Concepto de deducción para {c.name}",
                                            value: c.deduction_concept,
                                            onpick: move |concept| { app.write(|db| categories::set_deduction(db, &c.id, concept)); },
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn el_concepto_cabe_en_una_frase() {
        assert_eq!(short_label(DeductionConcept::Alquiler), "alquiler de inmuebles");
        assert_eq!(short_label(DeductionConcept::EssaludHogar), "EsSalud de trabajadores del hogar");
    }
}
