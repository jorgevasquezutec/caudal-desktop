//! Recurrentes: el sueldo, el alquiler y lo demás que se repite cada mes.

mod drawer;

use super::rules::{plural, visible_rows, EmptyRow, ResultCount, ShowMore, SEARCH_FROM};
use crate::ui::kit::{cx, Badge, Button, SearchField};
use crate::ui::pickers::{color_of, name_of};
use crate::ui::state::use_app;
use caudal_core::dates::Period;
use caudal_core::models::MovementKind;
use caudal_core::money::{format_money, Cents, Currency};
use caudal_core::services::recurring::{self, Recurring as Template};
use caudal_core::services::categories;
use caudal_core::text::fold;
use chrono::{Datelike, NaiveDate};
use dioxus::prelude::*;
use drawer::RecurringDrawer;

fn description(r: &Template) -> String {
    let fallback = if r.kind == MovementKind::Income { "Ingreso" } else { "Gasto" };
    r.counterparty.clone().unwrap_or_else(|| fallback.to_owned())
}

/// "5 ene", con el año solo si no es este.
fn next_text(date: NaiveDate, today: NaiveDate) -> String {
    let month = Period::of_date(date).abbrev();
    if date.year() == today.year() {
        format!("{} {month}", date.day())
    } else {
        format!("{} {month} {}", date.day(), date.year())
    }
}

/// "S/ 5,000.00 + US$ 100.00" de los activos: soles y dólares nunca se suman.
fn monthly_total(all: &[Template], kind: MovementKind) -> Option<String> {
    let parts: Vec<String> = Currency::ALL
        .into_iter()
        .filter_map(|c| {
            let sum: Cents = all.iter().filter(|r| !r.ended && r.kind == kind && r.currency == c).map(|r| r.amount).sum();
            sum.is_positive().then(|| format_money(c, sum))
        })
        .collect();
    (!parts.is_empty()).then(|| parts.join(" + "))
}

#[component]
pub fn Recurring() -> Element {
    let app = use_app();
    let mut query = use_signal(String::new);
    let mut expanded = use_signal(|| false);
    // `Some(None)` = nuevo.
    let mut editing = use_signal(|| None::<Option<Template>>);
    let all = app.read(recurring::list)?;
    let all_categories = app.read(categories::list)?;
    let today = app.read(|db| Ok(db.today()))?;

    let totals: Vec<String> = [
        monthly_total(&all, MovementKind::Income).map(|t| format!("{t} al mes en ingresos fijos")),
        monthly_total(&all, MovementKind::Expense).map(|t| format!("{t} al mes en gastos fijos")),
    ]
    .into_iter()
    .flatten()
    .collect();
    let totals = totals.join(" · ");

    let total = all.len();
    let needle = fold(query.read().trim());
    let found: Vec<Template> = all
        .into_iter()
        .filter(|r| {
            let category = all_categories.iter().find(|c| Some(&c.id) == r.category_id.as_ref());
            fold(&description(r)).contains(&needle) || category.is_some_and(|c| fold(&c.name).contains(&needle))
        })
        .collect();
    let matches = found.len();
    let shown = visible_rows(matches, expanded());
    let mut rows = vec![];
    for r in found.into_iter().take(shown) {
        let next = app.read(|db| Ok(recurring::next_date(db, &r)))?.map(|d| next_text(d, today));
        let id = r.category_id.as_deref();
        let category = id.map(|_| (name_of(&all_categories, id), color_of(&all_categories, id)));
        rows.push((r, next, category));
    }
    rsx! {
        div { class: "recurring__page",
            div { class: "recurring__page-head",
                h1 { "Recurrentes" }
                Button { onclick: move |_| editing.set(Some(None)), "+ Nuevo recurrente" }
            }
            p { class: "recurring__lead",
                "Configura un ingreso o gasto que se repite cada mes (sueldo, alquiler…). Se genera solo en su día de pago, hasta que lo finalices."
            }
            if !totals.is_empty() {
                p { class: "recurring__totals", "{totals}" }
            }
            if total > SEARCH_FROM {
                SearchField {
                    label: "Buscar por descripción o categoría",
                    value: query(),
                    oninput: move |v| {
                        query.set(v);
                        expanded.set(false);
                    },
                }
            }
            ResultCount { query: query(), count: matches }
            div { class: "table__frame",
                div { class: "table__scroll",
                    table { class: "table__table",
                        thead {
                            tr {
                                th { "Descripción" }
                                th { "Categoría" }
                                th { class: "table__right", "Monto" }
                                th { "Día" }
                                th { "Próximo" }
                                th { "Desde" }
                                th { "Estado" }
                                th { "Acciones" }
                            }
                        }
                        tbody {
                            if matches == 0 {
                                EmptyRow { columns: 8, query: query(), empty: total == 0, text: "Todavía no configuraste ningún recurrente." }
                            }
                            for (template, next, category) in rows {
                                Row {
                                    key: "{template.id}",
                                    template,
                                    next,
                                    category,
                                    onedit: move |r| editing.set(Some(Some(r))),
                                }
                            }
                        }
                    }
                }
            }
            ShowMore { remaining: matches - shown, onclick: move |_| expanded.set(true) }
        }
        if let Some(template) = editing() {
            RecurringDrawer { template, onclose: move |_| editing.set(None) }
        }
    }
}

#[component]
fn Row(
    template: Template,
    next: Option<String>,
    category: Option<(String, &'static str)>,
    onedit: EventHandler<Template>,
) -> Element {
    let app = use_app();
    let r = template;
    let title = description(&r);
    let (sign, tone) = match r.kind {
        MovementKind::Income => ("+", "recurring__income"),
        MovementKind::Expense => ("-", "recurring__expense"),
    };
    let since = format!("{} {}", r.start_period.abbrev(), r.start_period.year);
    let generated = plural(usize::try_from(r.generated_count).unwrap_or(0), "generado", "generados");
    let (status, badge) = if r.ended {
        ("Finalizado", "recurring__badge recurring__badge-ended")
    } else {
        ("Activo", "recurring__badge recurring__badge-active")
    };
    let (edit, end_id, delete_id) = (r.clone(), r.id.clone(), r.id.clone());
    rsx! {
        tr { class: cx(&[("table__muted", r.ended)]),
            td { strong { "{title}" } }
            td {
                match category {
                    Some((label, color)) => rsx! { Badge { label, color } },
                    None => rsx! { span { class: "table__empty-cell", "—" } },
                }
            }
            td { class: "table__right recurring__nowrap",
                span { class: tone, "{sign}{format_money(r.currency, r.amount)}" }
            }
            td { "{r.day_of_month}" }
            td { class: "recurring__nowrap",
                match next {
                    Some(text) => rsx! { "{text}" },
                    None => rsx! { span { class: "table__empty-cell", "—" } },
                }
            }
            td { class: "recurring__nowrap",
                "{since}"
                span { class: "recurring__generated", "{generated}" }
            }
            td { span { class: badge, "{status}" } }
            td {
                div { class: "recurring__row-actions",
                    if !r.ended {
                        button {
                            r#type: "button",
                            class: "recurring__link",
                            aria_label: "Editar {title}",
                            onclick: move |_| onedit.call(edit.clone()),
                            "Editar"
                        }
                        button {
                            r#type: "button",
                            class: "recurring__link",
                            aria_label: "Finalizar {title}",
                            onclick: move |_| {
                                let id = end_id.clone();
                                app.ask(
                                    "Finalizar recurrente",
                                    "Dejará de generar movimientos a partir del próximo mes. Los ya generados se conservan.",
                                    "Finalizar",
                                    move || {
                                        if app.write(|db| recurring::end(db, &id)).is_some() {
                                            app.notify("Recurrente finalizado.");
                                        }
                                    },
                                );
                            },
                            "Finalizar"
                        }
                    }
                    button {
                        r#type: "button",
                        class: "recurring__delete-link",
                        aria_label: "Eliminar {title}",
                        onclick: move |_| {
                            let id = delete_id.clone();
                            app.ask(
                                "Eliminar recurrente",
                                "Se elimina la configuración pero los movimientos ya generados se conservan como movimientos normales.",
                                "Eliminar",
                                move || {
                                    if app.write(|db| recurring::delete(db, &id)).is_some() {
                                        app.notify("Recurrente eliminado.");
                                    }
                                },
                            );
                        },
                        "Eliminar"
                    }
                }
            }
        }
    }
}

/// "Recurrente creado. Se generaron 3 movimientos."
fn created_text(generated: usize) -> String {
    match generated {
        0 => "Recurrente creado. Aún no hay periodos por generar.".to_owned(),
        1 => "Recurrente creado. Se generó 1 movimiento.".to_owned(),
        n => format!("Recurrente creado. Se generaron {n} movimientos."),
    }
}

fn updated_text(renamed: usize) -> String {
    if renamed == 0 {
        return "Recurrente actualizado. Aplica desde los próximos meses.".to_owned();
    }
    let what = plural(renamed, "movimiento ya generado", "movimientos ya generados");
    let verb = if renamed == 1 { "Se renombró" } else { "Se renombraron" };
    format!("Recurrente actualizado. {verb} {what}; el resto aplica desde los próximos meses.")
}

#[cfg(test)]
mod tests {
    use super::*;
    use caudal_core::services::recurring::Input;
    use caudal_core::Db;

    #[test]
    fn suma_por_moneda_solo_los_activos() {
        let db = Db::in_memory().unwrap();
        let add = |cents, currency| {
            let input = Input {
                kind: MovementKind::Income,
                amount: Cents(cents),
                currency,
                counterparty: None,
                note: None,
                category_id: None,
                day_of_month: 31,
                start_period: Period::of_date(db.today()).shift(1),
            };
            recurring::create(&db, &input).unwrap().0
        };
        add(500_000, Currency::Pen);
        add(10_000, Currency::Usd);
        recurring::end(&db, &add(99_900, Currency::Pen).id).unwrap();
        let all = recurring::list(&db).unwrap();
        assert_eq!(monthly_total(&all, MovementKind::Income).as_deref(), Some("S/ 5,000.00 + US$ 100.00"));
        assert_eq!(monthly_total(&all, MovementKind::Expense), None);
    }

    #[test]
    fn el_anio_se_dice_solo_si_no_es_este() {
        let day = |s| caudal_core::dates::parse_date(s).unwrap();
        assert_eq!(next_text(day("2026-07-05"), day("2026-01-10")), "5 jul");
        assert_eq!(next_text(day("2027-01-31"), day("2026-12-31")), "31 ene 2027");
    }
}
