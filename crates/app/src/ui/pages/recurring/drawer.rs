use super::{created_text, updated_text};
use crate::ui::kit::{month_options, parse_amount, Button, Drawer, Segmented, SelectField, TextField, Variant};
use crate::ui::pickers::CategoryChips;
use crate::ui::state::use_app;
use caudal_core::dates::Period;
use caudal_core::models::MovementKind;
use caudal_core::money::Currency;
use caudal_core::services::recurring::{self, Input, Preview, Recurring as Template};
use dioxus::prelude::*;

/// Meses de inicio que se pueden elegir: un año hacia adelante y cinco atrás.
const AHEAD: i32 = 12;
const MONTHS: i32 = 73;

/// "Se crearán 3 movimientos (oct–dic 2026)."
fn preview_text(p: &Preview) -> String {
    let (Some(first), Some(last)) = (p.periods.first(), p.periods.last()) else {
        return "No se crea ninguno todavía: el primero sale en su día de pago.".to_owned();
    };
    if first == last {
        return format!("Se creará 1 movimiento ({} {}).", first.abbrev(), first.year);
    }
    let start = if first.year == last.year { first.abbrev().to_owned() } else { format!("{} {}", first.abbrev(), first.year) };
    format!("Se crearán {} movimientos ({start}–{} {}).", p.periods.len(), last.abbrev(), last.year)
}

/// Crea un recurrente, o corrige `template` de aquí en adelante.
#[component]
pub fn RecurringDrawer(template: Option<Template>, onclose: EventHandler<()>) -> Element {
    let app = use_app();
    let current = app.read(|db| Ok(Period::of_date(db.today())))?;
    let t = template.as_ref();
    let mut kind = use_signal(|| t.map_or(MovementKind::Income, |t| t.kind));
    let mut currency = use_signal(|| t.map_or(Currency::Pen, |t| t.currency));
    let mut amount = use_signal(|| t.map(|t| t.amount.to_string()).unwrap_or_default());
    let mut day = use_signal(|| t.map(|t| t.day_of_month.to_string()).unwrap_or_default());
    let mut start = use_signal(|| t.map_or(current, |t| t.start_period));
    let mut who = use_signal(|| t.and_then(|t| t.counterparty.clone()).unwrap_or_default());
    let mut category = use_signal(|| t.and_then(|t| t.category_id.clone()));
    let mut rename = use_signal(|| true);
    let mut error = use_signal(|| None::<String>);

    let is_new = template.is_none();
    let generated = t.map_or(0, |t| t.generated_count);
    let old_name = t.and_then(|t| t.counterparty.clone()).unwrap_or_default();
    let renamed = generated > 0 && who.read().trim() != old_name;
    let note = t.and_then(|t| t.note.clone());

    let input = move || -> Result<Input, &'static str> {
        let amount = parse_amount(&amount.read()).ok_or("Ingresa un monto válido")?;
        let day_of_month = day.read().trim().parse().ok().filter(|d| (1..=31).contains(d));
        Ok(Input {
            kind: kind(),
            amount,
            currency: currency(),
            counterparty: Some(who()),
            note: note.clone(),
            category_id: category(),
            day_of_month: day_of_month.ok_or("El día de pago debe ser un número entre 1 y 31")?,
            start_period: start(),
        })
    };
    let preview = match input() {
        Ok(i) if is_new => Some(app.read(|db| recurring::preview(db, &i))?),
        _ => None,
    };
    let title = if is_new { "Nuevo recurrente" } else { "Editar recurrente" };
    let id = template.map(|t| t.id);
    let save = move |e: FormEvent| {
        e.prevent_default();
        let input = match input() {
            Ok(i) => i,
            Err(e) => return error.set(Some(e.into())),
        };
        let saved = app.try_write(|db| {
            Ok(match &id {
                Some(id) => updated_text(recurring::update(db, id, &input, renamed && rename())?.1),
                None => created_text(recurring::create(db, &input)?.1),
            })
        });
        match saved {
            Ok(text) => {
                app.notify(text);
                onclose.call(());
            }
            Err(e) => error.set(Some(e)),
        }
    };
    let rename_text = if generated == 1 {
        "¿Renombrar también el que ya se generó? (si lo editaste a mano se queda como está)".to_owned()
    } else {
        format!("¿Renombrar también los {generated} ya generados? (los que editaste a mano se quedan como están)")
    };
    rsx! {
        Drawer { title, onclose,
            form { style: "display:contents", onsubmit: save,
                if is_new {
                    Segmented {
                        label: "Tipo",
                        options: vec![(MovementKind::Expense, "Gasto"), (MovementKind::Income, "Ingreso")],
                        value: kind(),
                        onchange: move |k| {
                            kind.set(k);
                            category.set(None);
                        },
                    }
                }
                Segmented {
                    label: "Moneda",
                    options: vec![(Currency::Pen, "S/"), (Currency::Usd, "US$")],
                    value: currency(),
                    onchange: move |c| currency.set(c),
                }
                TextField { label: "Monto", placeholder: "0.00", autofocus: true, value: amount(), oninput: move |v| amount.set(v) }
                div {
                    div { class: "recurring-drawer__field-row",
                        TextField { label: "Día de pago", placeholder: "Ej. 30", value: day(), oninput: move |v| day.set(v) }
                        if is_new {
                            SelectField {
                                label: "Mes de inicio",
                                value: start().to_string(),
                                options: month_options(current.shift(AHEAD), MONTHS),
                                onchange: move |v: String| if let Some(p) = Period::parse(&v) { start.set(p) },
                            }
                        }
                    }
                    p { class: "recurring-drawer__hint", "El día 31 usa el último día de cada mes (feb → 28/29)." }
                }
                if !is_new {
                    p { class: "recurring-drawer__backfill",
                        "Los cambios aplican a los próximos meses. Los movimientos ya generados no se modifican."
                    }
                }
                TextField { label: "Descripción", placeholder: "Ej. Sueldo, Alquiler", value: who(), oninput: move |v| who.set(v) }
                if renamed {
                    label { class: "recurring-drawer__check-row",
                        input { r#type: "checkbox", checked: rename(), onchange: move |e| rename.set(e.checked()) }
                        span { "{rename_text}" }
                    }
                }
                div {
                    span { class: "recurring-drawer__label", "Categoría" }
                    CategoryChips { kind: kind(), value: category(), onpick: move |id| category.set(id) }
                }
                if let Some(p) = preview {
                    div { class: "recurring-drawer__preview", aria_live: "polite",
                        p { class: "recurring-drawer__backfill", "{preview_text(&p)}" }
                        if p.similar > 0 {
                            p { class: "recurring-drawer__warning", {similar_text(p.similar, kind())} }
                        }
                    }
                }
                if let Some(e) = error() {
                    p { class: "recurring-drawer__error", role: "alert", "{e}" }
                }
                div { class: "form__actions",
                    Button { variant: Variant::Secondary, onclick: move |_| onclose.call(()), "Cancelar" }
                    Button { submit: true, "Guardar" }
                }
            }
        }
    }
}

fn similar_text(n: usize, kind: MovementKind) -> String {
    let what = match (kind, n) {
        (MovementKind::Income, 1) => "ingreso parecido",
        (MovementKind::Income, _) => "ingresos parecidos",
        (MovementKind::Expense, 1) => "gasto parecido",
        (MovementKind::Expense, _) => "gastos parecidos",
    };
    format!("Ya hay {n} {what} en esos meses. Si es el mismo, puede quedar repetido.")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dice_cuantos_se_crearan_y_de_que_meses() {
        let text = |a: &str, b: &str| {
            let periods = Period::parse(a).unwrap().through(Period::parse(b).unwrap());
            preview_text(&Preview { periods, similar: 0 })
        };
        assert_eq!(text("2026-10", "2026-12"), "Se crearán 3 movimientos (oct–dic 2026).");
        assert_eq!(text("2025-12", "2026-01"), "Se crearán 2 movimientos (dic 2025–ene 2026).");
        assert_eq!(text("2026-10", "2026-10"), "Se creará 1 movimiento (oct 2026).");
        assert_eq!(text("2026-10", "2026-09"), "No se crea ninguno todavía: el primero sale en su día de pago.");
    }
}
