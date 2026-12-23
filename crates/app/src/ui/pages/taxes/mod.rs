//! Impuestos: cuánto toca pagar a cuenta de 4ta cada mes, con los recibos que lo
//! sustentan y los que faltan emitir.

mod import;
mod pay;
mod receipts;

use crate::opener;
use crate::ui::kit::{Button, Card, Chip, Tabs, Variant};
use crate::ui::pages::deductions::UitForm;
use crate::ui::state::{use_app, App, Route};
use caudal_core::dates::{Period, MONTHS};
use caudal_core::money::{format_money, Cents, Currency};
use caudal_core::services::rhe::{self, Draft, DraftStatus};
use caudal_core::services::taxes::{self, MonthStatus, MonthTax, PaymentSource, TaxSummary};
use chrono::{Datelike, NaiveDate};
use dioxus::prelude::*;
use import::Import;
use pay::{PayDrawer, RucLine, SuspensionLine};
use receipts::{EmitDrawer, Receipts};

pub use receipts::NewReceipt;

const SOL: &str = "https://e-menu.sunat.gob.pe/cl-ti-itmenu/MenuInternet.htm";
const HOW_TO_PAY: &str = "https://personas.sunat.gob.pe/trabajador-independiente/declaracion-pago";
const SCHEDULE: &str = "https://www.sunat.gob.pe/orientacion/cronogramas/index.html";

fn pen(value: Cents) -> String {
    format_money(Currency::Pen, value)
}

/// "S/ 4,010": un tope no necesita céntimos.
pub fn round_pen(value: Cents) -> String {
    pen(Cents((value.0 + 50).div_euclid(100) * 100)).replace(".00", "")
}

fn month_name(p: Period) -> &'static str {
    MONTHS[p.month as usize - 1]
}

fn capitalize(text: &str) -> String {
    let mut chars = text.chars();
    chars.next().map(|c| c.to_uppercase().collect::<String>() + chars.as_str()).unwrap_or_default()
}

/// "21 dic"; con el año solo si no es el actual.
fn day_month(date: NaiveDate, today: NaiveDate) -> String {
    let base = format!("{} {}", date.day(), Period::of_date(date).abbrev());
    if date.year() == today.year() { base } else { format!("{base} {}", date.year()) }
}

/// Abre una página de SUNAT en el navegador.
fn visit(app: App, url: &str) {
    if opener::open(url).is_err() {
        app.error(format!("No se pudo abrir el navegador. Entra a {url}"));
    }
}

/// Las dos pantallas de Impuestos.
#[component]
pub fn TaxTabs(active: Route) -> Element {
    let app = use_app();
    let items = vec![(Route::Taxes, "Pagos a cuenta".to_owned()), (Route::Deductions, "Deducción 3 UIT".to_owned())];
    rsx! { Tabs { label: "Impuestos", items, active, onselect: move |r| app.go(r) } }
}

/// Este año y los dos anteriores.
#[component]
pub fn YearChips(year: Signal<i32>, this_year: i32) -> Element {
    rsx! {
        div { class: "taxes__years", role: "group", aria_label: "Año",
            for y in [this_year, this_year - 1, this_year - 2] {
                Chip { key: "{y}", label: "{y}", active: year() == y, onclick: move |_| year.set(y) }
            }
        }
    }
}

/// Lo que está abierto encima de la pantalla.
#[derive(Clone, PartialEq)]
enum Panel {
    Import,
    Pay(MonthTax),
    New,
    Emit(Draft),
}

#[component]
pub fn Taxes() -> Element {
    let app = use_app();
    let today = app.read(|db| Ok(db.today()))?;
    let year = use_signal(|| today.year());
    let mut panel = use_signal(|| None::<Panel>);
    let summary = app.read(|db| taxes::summary(db, year()))?;
    let receipts = app.read(|db| rhe::list(db, Some(year())))?;
    // Lo que falta emitir no depende del año que se mira.
    let drafts = app.read(|db| rhe::drafts(db, Some(DraftStatus::Pending)))?;
    let minimum = summary.monthly_threshold_pen.map_or("del mínimo del año".to_owned(), |m| format!("de {}", round_pen(m)));
    let has_receipts = !receipts.is_empty();
    let onpay = move |m| panel.set(Some(Panel::Pay(m)));
    rsx! {
        div { class: "taxes__page",
            div { class: "taxes__page-head",
                h1 { "Impuestos" }
                div { class: "taxes__actions",
                    Button { variant: Variant::Secondary, onclick: move |_| panel.set(Some(Panel::Import)), "Traer de SUNAT" }
                    Button { onclick: move |_| panel.set(Some(Panel::New)), "+ Nuevo recibo" }
                }
            }
            TaxTabs { active: Route::Taxes }
            p { class: "taxes__lead",
                "Tus pagos a cuenta de renta de 4ta categoría, calculados con los recibos por honorarios que emitiste. "
                "Cada mes en que cobras más {minimum} pagas el 8 % de lo cobrado, menos lo que tus clientes ya te retuvieron."
            }
            YearChips { year, this_year: today.year() }
            Card {
                Overview { key: "{year}", summary: summary.clone(), today, has_receipts, onpay, onimport: move |_| panel.set(Some(Panel::Import)) }
            }
            if !drafts.is_empty() {
                receipts::Drafts { drafts, onemit: move |d| panel.set(Some(Panel::Emit(d))) }
            }
            if has_receipts || summary.months.iter().any(|m| m.paid.is_some()) {
                Months { summary, today, onpay }
            }
            if has_receipts {
                Receipts { receipts }
            }
        }
        match panel() {
            None => rsx! {},
            Some(Panel::Import) => rsx! { Import { onclose: move |_| panel.set(None) } },
            Some(Panel::Pay(month)) => rsx! { PayDrawer { month, onclose: move |_| panel.set(None) } },
            Some(Panel::New) => rsx! { NewReceipt { date: today, onclose: move |_| panel.set(None) } },
            Some(Panel::Emit(draft)) => rsx! { EmitDrawer { draft, onclose: move |_| panel.set(None) } },
        }
    }
}

// Resumen -------------------------------------------------------------------------------

/// El mes del que habla el titular y los vencidos que no debe esconder.
fn headline(summary: &TaxSummary, current: &[MonthTax], today: NaiveDate) -> (Option<MonthTax>, Vec<MonthTax>) {
    let with_data = || summary.months.iter().rfind(|m| m.status != MonthStatus::None).cloned();
    let main = taxes::pending_payment(current, today).cloned().or_else(with_data);
    let overdue = current.iter().filter(|m| m.is_unpaid() && m.days_left(today).is_some_and(|d| d < 0));
    let others = overdue.filter(|m| main.as_ref().map(|h| h.period) != Some(m.period)).cloned().collect();
    (main, others)
}

/// Qué le falta a Caudal para calcular ese año; nunca se rellena con un estimado.
fn missing_text(summary: &TaxSummary, this_year: i32) -> Option<String> {
    if summary.monthly_threshold_pen.is_some() {
        return None;
    }
    let year = summary.year;
    let next = if year >= this_year {
        "El gobierno la publica en El Peruano a fines de diciembre. Escríbela aquí; mientras tanto tus recibos se guardan igual."
    } else {
        "Escríbela aquí para calcular ese año."
    };
    Some(format!("Falta la UIT de {year}: de ella sale el mínimo desde el que se paga a cuenta. {next}"))
}

#[component]
fn Overview(
    summary: TaxSummary,
    today: NaiveDate,
    has_receipts: bool,
    onpay: EventHandler<MonthTax>,
    onimport: EventHandler<()>,
) -> Element {
    let app = use_app();
    let year = summary.year;
    let closed = year < today.year();
    let current = if closed { vec![] } else { app.read(taxes::current_months)? };
    let (main, overdue) = if closed { (None, vec![]) } else { headline(&summary, &current, today) };
    let foreign: usize = summary.months.iter().map(|m| m.foreign_count).sum();
    let shown = main.is_some() || has_receipts;
    // Sin RUC no hay fecha: se pide justo cuando hace falta.
    let ask_ruc = summary.ruc.is_none() && main.as_ref().is_some_and(MonthTax::is_unpaid);
    rsx! {
        div { class: "taxes__summary",
            if let Some(m) = main.clone() {
                Headline { month: m, summary: summary.clone(), today, onpay }
            } else if has_receipts {
                h2 { class: "taxes__statement",
                    // Sin el mínimo, un S/ 0.00 sería afirmar que no había nada que pagar.
                    if summary.monthly_threshold_pen.is_some() {
                        "En {year} los pagos a cuenta sumaron "
                        span { class: "taxes__figure", "{pen(summary.due_pen)}" }
                    } else {
                        "No tenemos el mínimo de {year} para calcular los pagos a cuenta"
                    }
                }
                p { class: "taxes__derivation",
                    "Cobraste {pen(summary.gross_pen)} y te retuvieron {pen(summary.withheld_pen)}. Lo que pagaste a cuenta se descuenta en tu declaración anual."
                }
            } else {
                div { class: "taxes__stack",
                    h2 { class: "taxes__statement", "No hay recibos de {year} en Caudal" }
                    p { class: "taxes__lead",
                        "Tus recibos por honorarios aparecen aquí cuando los copias desde SOL, tu cuenta de SUNAT. Caudal nunca te pide tu Clave SOL."
                    }
                    div { class: "taxes__actions",
                        Button { onclick: move |_| onimport.call(()), "Traer mis recibos" }
                    }
                }
            }
            for m in overdue {
                Overdue { key: "{m.period}", month: m, today, onpay }
            }
            if let Some(text) = missing_text(&summary, today.year()) {
                div { class: "taxes__missing", role: "note",
                    p { "{text}" }
                    UitForm { key: "{year}", year, value: None }
                }
            }
            if shown {
                p { class: "taxes__disclaimer",
                    "Es un estimado. SUNAT cuenta el ingreso cuando lo cobras y aquí usamos la fecha del recibo, que casi siempre coincide. Caudal no ve SOL: solo sabe que pagaste lo que tú le marcas o le traes. Revisa tu situación en SOL antes de pagar."
                    if foreign == 1 {
                        " 1 recibo en dólares no está sumado: se convierte al tipo de cambio de SUNAT del día de cobro."
                    } else if foreign > 1 {
                        " {foreign} recibos en dólares no están sumados: se convierten al tipo de cambio de SUNAT del día de cobro."
                    }
                    if summary.thresholds_from_uit {
                        " El mínimo de {year} lo calculamos con la UIT de ese año, que se corrige en Deducción 3 UIT."
                    }
                    if summary.has_schedule {
                        " Las fechas cuentan los días hábiles que fija SUNAT: un feriado nuevo puede correrlas. "
                        button { r#type: "button", class: "taxes__link-button taxes__external", onclick: move |_| visit(app, SCHEDULE), "Cronogramas de SUNAT" }
                    }
                }
            }
            if shown && !closed {
                RucLine { ruc: summary.ruc.clone(), ask: ask_ruc }
            }
            if has_receipts {
                SuspensionLine { year, granted_on: summary.suspended_from, today }
            }
        }
    }
}

#[component]
fn Overdue(month: MonthTax, today: NaiveDate, onpay: EventHandler<MonthTax>) -> Element {
    let m = &month;
    let name = capitalize(month_name(m.period));
    let year = if m.period.year == today.year() { String::new() } else { format!(" {}", m.period.year) };
    let due = m.due_date.map(|d| day_month(d, today)).unwrap_or_default();
    let label = format!("Ya pagué {}", month_name(m.period));
    rsx! {
        div { class: "taxes__overdue", role: "alert",
            p { class: "taxes__overdue-text",
                "{name}{year} figura sin pagar: {pen(m.due_pen)}, venció el {due}. Si ya lo pagaste, márcalo; si no, SUNAT suma intereses por cada día de atraso."
            }
            button { r#type: "button", class: "taxes__link-button", aria_label: label, onclick: move |_| onpay.call(month.clone()), "Ya lo pagué" }
        }
    }
}

#[component]
fn Headline(month: MonthTax, summary: TaxSummary, today: NaiveDate, onpay: EventHandler<MonthTax>) -> Element {
    let app = use_app();
    let m = month;
    let name = month_name(m.period);
    let has_ruc = summary.ruc.is_some();
    let due = m.due_date.map(|d| (if d < today { "venció" } else { "vence" }, day_month(d, today)));
    let owed = m.is_unpaid();
    let withheld = if m.withheld_pen.is_positive() { format!(", menos {} de retenciones", pen(m.withheld_pen)) } else { String::new() };
    let next_month = month_name(m.period.shift(1));
    let when = if due.is_some() { "." } else { ", en la fecha que corresponde al último dígito de tu RUC." };
    let period = m.period;
    let pay = m.clone();
    rsx! {
        h2 { class: "taxes__statement",
            match (&m.paid, m.status) {
                (Some(p), _) => rsx! {
                    "{capitalize(name)} pagado el {day_month(p.paid_on, today)} · "
                    span { class: "taxes__figure", "{pen(p.amount)}" }
                },
                (None, MonthStatus::Due) => rsx! {
                    "Por {name} te toca pagar "
                    span { class: "taxes__figure", "{pen(m.due_pen)}" }
                    if let Some((verb, date)) = &due {
                        span { class: "taxes__due-date", " · {verb} el {date}" }
                    } else if has_ruc {
                        span { class: "taxes__due-date", " · "
                            button { r#type: "button", class: "taxes__link-button taxes__external", onclick: move |_| visit(app, SCHEDULE),
                                "consulta tu fecha en el cronograma de SUNAT"
                            }
                        }
                    }
                },
                (None, MonthStatus::Covered) => rsx! { "En {name} las retenciones ya cubren el pago a cuenta" },
                (None, MonthStatus::Suspended) => rsx! { "En {name} no te toca pago a cuenta: tienes suspensión de 4ta" },
                (None, MonthStatus::UnknownThreshold) => rsx! { "Todavía no tenemos el mínimo de {m.period.year} para calcular {name}" },
                (None, MonthStatus::BelowThreshold | MonthStatus::None) => rsx! { "En {name} no te toca pago a cuenta" },
            }
        }
        if m.status == MonthStatus::Suspended {
            p { class: "taxes__derivation",
                "Llevas {pen(m.accumulated_pen)} cobrados en {m.period.year}. Con la suspensión no pagas a cuenta mientras no pases "
                "{pen(summary.annual_threshold_pen.unwrap_or_default())} en el año; desde el mes en que lo pases, vuelve el 8 %."
            }
        } else {
            p { class: "taxes__derivation",
                "8 % de {pen(m.gross_pen)} cobrados = {pen(m.advance_pen)}{withheld}."
                if owed {
                    " Se declara y paga en {next_month} con el Formulario 616{when}"
                }
            }
        }
        if owed {
            div { class: "taxes__actions",
                Button { onclick: move |_| visit(app, SOL), "Declarar y pagar en SOL ↗" }
                Button { variant: Variant::Secondary, onclick: move |_| onpay.call(pay.clone()), "Ya lo pagué" }
                button { r#type: "button", class: "taxes__link-button taxes__external", onclick: move |_| visit(app, HOW_TO_PAY), "Cómo se paga" }
            }
        } else if m.paid.as_ref().is_some_and(|p| p.source == PaymentSource::Manual) {
            div { class: "taxes__actions",
                button {
                    r#type: "button",
                    class: "taxes__link-button",
                    onclick: move |_| { app.write(|db| taxes::unmark_paid(db, period)); },
                    "Deshacer: aún no lo pagué"
                }
            }
        }
    }
}

// Mes por mes -----------------------------------------------------------------------------

/// `[1, 3, 4, 5]` -> "Enero, marzo–mayo".
fn empty_months_label(months: &[Period]) -> String {
    let mut runs: Vec<(Period, Period)> = vec![];
    for p in months {
        match runs.last_mut() {
            Some((_, end)) if end.shift(1) == *p => *end = *p,
            _ => runs.push((*p, *p)),
        }
    }
    let text = |(a, b): &(Period, Period)| {
        if a == b { month_name(*a).to_owned() } else { format!("{}–{}", month_name(*a), month_name(*b)) }
    };
    capitalize(&runs.iter().map(text).collect::<Vec<_>>().join(", "))
}

#[component]
fn Months(summary: TaxSummary, today: NaiveDate, onpay: EventHandler<MonthTax>) -> Element {
    let has_data = |m: &&MonthTax| {
        m.status != MonthStatus::None || m.cancelled_count + m.foreign_count > 0 || m.paid.is_some()
    };
    // Los vacíos entre meses con datos se dicen; los que aún no llegan, no.
    let last = summary.months.iter().rposition(|m| has_data(&m)).map_or(0, |i| i + 1);
    let (rows, empty): (Vec<&MonthTax>, Vec<&MonthTax>) = summary.months[..last].iter().partition(has_data);
    let empty: Vec<Period> = empty.iter().map(|m| m.period).collect();
    let (gross, withheld) = (pen(summary.gross_pen), pen(summary.withheld_pen));
    let sums = match summary.monthly_threshold_pen {
        Some(_) => format!("{gross} cobrados, {withheld} retenidos y {} en pagos a cuenta", pen(summary.due_pen)),
        None => format!("{gross} cobrados y {withheld} retenidos"),
    };
    let intro = if summary.year < today.year() { format!("En {} sumaste", summary.year) } else { "En el año llevas".to_owned() };
    rsx! {
        section { class: "taxes__section", aria_labelledby: "mes-por-mes",
            div { class: "taxes__section-head",
                h2 { id: "mes-por-mes", "Mes por mes" }
                p { class: "taxes__lead",
                    "{intro} {sums}."
                }
            }
            div { class: "table__frame",
                div { class: "table__scroll",
                    table { class: "table__table",
                        thead {
                            tr {
                                th { "Mes" }
                                th { class: "table__right", "Cobrado" }
                                th { class: "table__right", "8 %" }
                                th { class: "table__right", "Te retuvieron" }
                                th { class: "table__right", "Pago a cuenta" }
                                th { "Vence" }
                            }
                        }
                        tbody {
                            for m in rows.into_iter().rev() {
                                MonthRow { key: "{m.period}", month: m.clone(), has_ruc: summary.ruc.is_some(), today, onpay }
                            }
                            if !empty.is_empty() {
                                tr { class: "table__muted",
                                    td { colspan: 6, span { class: "taxes__note", "{empty_months_label(&empty)}: sin recibos" } }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

#[component]
fn MonthRow(month: MonthTax, has_ruc: bool, today: NaiveDate, onpay: EventHandler<MonthTax>) -> Element {
    let app = use_app();
    let m = month;
    let name = month_name(m.period);
    let receipts = if m.receipt_count == 1 { "1 recibo".to_owned() } else { format!("{} recibos", m.receipt_count) };
    let cancelled = match m.cancelled_count {
        0 => String::new(),
        1 => " · 1 anulado".to_owned(),
        n => format!(" · {n} anulados"),
    };
    let foreign = if m.foreign_count > 0 { format!(" · {} en dólares", m.foreign_count) } else { String::new() };
    let late = m.is_unpaid() && m.days_left(today).is_some_and(|d| d < 0);
    let (ask, edit) = (m.clone(), m.clone());
    rsx! {
        tr {
            td {
                span { class: "taxes__stack",
                    span { "{capitalize(name)}" }
                    span { class: "taxes__note", "{receipts}{cancelled}{foreign}" }
                }
            }
            td { class: "table__right taxes__amount", "{pen(m.gross_pen)}" }
            td { class: "table__right taxes__amount", "{pen(m.advance_pen)}" }
            td { class: "table__right taxes__amount",
                if m.withheld_pen.is_positive() { "{pen(m.withheld_pen)}" } else { "—" }
            }
            td { class: "table__right",
                span { class: "taxes__stack",
                    // Un S/ 0.00 a secas parecería un error: se dice por qué.
                    match m.status {
                        MonthStatus::Due => rsx! { span { class: "taxes__due", "{pen(m.due_pen)}" } },
                        MonthStatus::Covered => rsx! { span { class: "taxes__quiet", "Cubierto por retenciones" } },
                        MonthStatus::BelowThreshold => rsx! { span { class: "taxes__quiet", "No pasa el mínimo" } },
                        MonthStatus::Suspended => rsx! { span { class: "taxes__quiet", "Suspendido (Form. 1609)" } },
                        MonthStatus::UnknownThreshold => rsx! { span { class: "taxes__quiet", "Sin mínimo del año" } },
                        MonthStatus::None => rsx! { span { class: "taxes__quiet", "—" } },
                    }
                    if let Some(p) = m.paid.clone() {
                        PaidNote { payment: p, due: m.due_pen, today }
                    }
                    if m.paid.as_ref().is_some_and(|p| p.source == PaymentSource::Manual) {
                        button { r#type: "button", class: "taxes__link-button taxes__cell-action", aria_label: "Corregir el pago de {name}", onclick: move |_| onpay.call(edit.clone()), "Corregir" }
                    } else if late {
                        // Caudal no ve SOL: pregunta en vez de afirmar una deuda.
                        button { r#type: "button", class: "taxes__link-button taxes__cell-action", aria_label: "¿Ya pagaste {name}?", onclick: move |_| onpay.call(ask.clone()), "¿Ya lo pagaste?" }
                    }
                }
            }
            td {
                match (m.status, m.due_date) {
                    (MonthStatus::Due, Some(d)) => rsx! { span { class: "taxes__amount", "{day_month(d, today)}" } },
                    (MonthStatus::Due, None) if !has_ruc => rsx! { span { class: "taxes__quiet", "Falta tu RUC" } },
                    (MonthStatus::Due, None) => rsx! {
                        button { r#type: "button", class: "taxes__link-button taxes__external", onclick: move |_| visit(app, SCHEDULE), "Consulta SUNAT" }
                    },
                    _ => rsx! { span { class: "taxes__quiet", "—" } },
                }
            }
        }
    }
}

/// Lo que viene de SUNAT se dice verificado; lo demás es la palabra del usuario.
#[component]
fn PaidNote(payment: taxes::TaxPayment, due: Cents, today: NaiveDate) -> Element {
    let verified = payment.source == PaymentSource::Sunat;
    let how = if verified { "verificado en SUNAT" } else { "marcado por ti" };
    let reference = payment.reference.map(|r| format!("Constancia SUNAT: {r}"));
    // El estimado puede estar mal: pagar menos es un dato, no una alarma.
    let less = due - payment.amount;
    rsx! {
        span { class: "taxes__note", title: reference, "{pen(payment.amount)} el {day_month(payment.paid_on, today)} · {how}" }
        if verified && less >= Cents(100) {
            span { class: "taxes__note", "Pagaste {pen(less)} menos que el estimado" }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use caudal_core::dates::{from_iso, parse_date};
    use caudal_core::Db;

    #[test]
    fn junta_los_meses_vacios_seguidos() {
        let months = |ns: &[u32]| ns.iter().map(|m| Period { year: 2026, month: *m }).collect::<Vec<_>>();
        assert_eq!(empty_months_label(&months(&[1, 3, 4, 5])), "Enero, marzo–mayo");
        assert_eq!(empty_months_label(&months(&[2])), "Febrero");
    }

    #[test]
    fn el_anio_se_dice_solo_si_no_es_este() {
        let d = |s| parse_date(s).unwrap();
        assert_eq!(day_month(d("2026-12-21"), d("2026-12-01")), "21 dic");
        assert_eq!(day_month(d("2027-01-20"), d("2026-12-31")), "20 ene 2027");
        assert_eq!(round_pen(Cents(1_538_271)), "S/ 15,383");
    }

    #[test]
    fn dice_que_falta_en_vez_de_estimarlo() {
        let db = Db::in_memory().unwrap().with_clock(|| from_iso("2027-01-05T15:00:00Z").unwrap());
        let text = |year| missing_text(&taxes::summary(&db, year).unwrap(), 2027);
        assert_eq!(text(2026), None);
        assert!(text(2027).unwrap().contains("Falta la UIT de 2027") && text(2027).unwrap().contains("El Peruano"));
        assert_eq!(text(2024), None, "su UIT ya viene en la app");
        assert!(!text(2020).unwrap().contains("El Peruano"));
        taxes::set_uit(&db, 2027, Cents(560_000)).unwrap();
        assert_eq!(text(2027), None);
    }

    #[test]
    fn en_enero_el_titular_es_el_pago_de_diciembre() {
        let db = Db::in_memory().unwrap().with_clock(|| from_iso("2027-01-05T15:00:00Z").unwrap());
        taxes::set_ruc(&db, "10123456783").unwrap();
        let line = |day: &str, n: &str| {
            format!("{day}\tRH\t{n}\tNO ANULADO\tRUC\t20111111111\tACME S.A.C.\tA\tNO\tSOLES\t9,000.00\t0.00\t0.00\t0.00\t0.00\t0.00\t9,000.00\t0.00")
        };
        rhe::import(&db, &[line("10/12/2026", "E001-2"), line("10/11/2026", "E001-1")].join("\n")).unwrap();
        let summary = taxes::summary(&db, 2027).unwrap();
        let (main, overdue) = headline(&summary, &taxes::current_months(&db).unwrap(), db.today());
        assert_eq!(main.unwrap().period.to_string(), "2026-12");
        assert_eq!(overdue.iter().map(|m| m.period.to_string()).collect::<Vec<_>>(), ["2026-11"]);
    }
}
