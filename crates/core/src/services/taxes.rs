//! Pagos a cuenta del impuesto a la renta de 4ta categoría (independientes),
//! estimados con los recibos por honorarios emitidos.
//!
//! La regla de cada mes: 8 % de lo cobrado menos lo que los clientes ya
//! retuvieron. No se paga si el mes no pasa el mínimo del año, ni con una
//! suspensión (Formulario 1609) mientras lo acumulado no pase el tope anual. Se
//! declara el mes siguiente, en la fecha que marca el último dígito del RUC.
//!
//! Es un estimado y así se muestra:
//!  - SUNAT cuenta el ingreso al cobrarlo. Si el recibo tiene su ingreso, vale esa
//!    fecha; si no, la de emisión, y se dice cuánto está así.
//!  - Un recibo en dólares se convierte con el tipo de cambio compra del día de
//!    cobro. Sin cobro no hay día: se cuenta aparte y no se suma.
//!  - Se usa el mínimo general, no el de directores ni el de quien además recibe
//!    renta de 5ta.
//!
//! Los vencimientos salen de la norma, que los fija por días hábiles. Los mínimos
//! de un año que esta versión no trae se calculan con la UIT que registre la
//! persona, y se dice; sin ella son `None`. La UIT nunca se estima: al escribir
//! esto (diciembre de 2026) la de 2027 no existía.

use crate::dates::{Period, MONTHS};
use crate::error::{Error, Result};
use crate::models::{date_column, json_column, text_enum};
use crate::money::{format_money, Cents, Currency, FxRate, Percent};
use crate::services::rhe::{self, Receipt};
use crate::services::fx;
use crate::services::taxes_table::{parse_payments, SunatPayment};
use crate::Db;
use chrono::{Datelike, NaiveDate};
use rusqlite::{params, OptionalExtension};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};

pub const FOURTH_CATEGORY_RATE: Percent = Percent(800);

const RUC: &str = "tax_ruc";
const REMINDED: &str = "tax_reminders_sent";
/// Pasado esto se deja de insistir: Caudal no ve SOL, y quien no marca sus pagos
/// no debe recibir avisos para siempre.
const OVERDUE_DAYS: i64 = 45;
/// Hasta marzo: lo de diciembre vence en enero y se reclama 45 días más.
const LAST_YEAR_MATTERS_UNTIL: u32 = 3;

pub fn check_year(year: i32) -> Result<()> {
    if (2000..=2100).contains(&year) {
        Ok(())
    } else {
        Err(Error::invalid("Año inválido"))
    }
}

/// Mínimo mensual y tope anual bajo los que no hay pago a cuenta.
type Thresholds = (Cents, Cents);

fn published_thresholds(year: i32) -> Option<Thresholds> {
    match year {
        2025 => Some((Cents(390_100), Cents(4_681_300))), // RS 000297-2024/SUNAT
        2026 => Some((Cents(401_000), Cents(4_812_500))), // RS 000390-2025/SUNAT
        _ => None,
    }
}

/// Lo que SUNAT publica cada año sale de la ley: no paga quien gana hasta 7 UIT
/// después de descontar el 20 % de sus honorarios, y el mínimo mensual es la
/// doceava parte. Todo en soles enteros.
fn thresholds_from_uit(uit: Cents) -> Thresholds {
    let whole = |cents: i64| Cents((cents + 50) / 100 * 100);
    let annual = uit.0 * 7 * 5 / 4;
    (whole(annual / 12), whole(annual))
}

// Cronograma ----------------------------------------------------------------------

/// Feriados nacionales de fecha fija (D. Leg. 713 y las leyes que lo cambiaron).
/// Además, jueves y viernes santo. Los días no laborables que decreta el gobierno
/// para el sector público sí cuentan como hábiles para esto.
const HOLIDAYS: [(u32, u32); 14] = [
    (1, 1), (5, 1), (6, 7), (6, 29), (7, 23), (7, 28), (7, 29), (8, 6), (8, 30), (10, 8), (11, 1), (12, 8), (12, 9), (12, 25),
];

/// Domingo de Pascua (algoritmo gregoriano de Meeus).
fn easter(year: i32) -> Option<NaiveDate> {
    let (a, b, c) = (year % 19, year / 100, year % 100);
    let h = (19 * a + b - b / 4 - (b - (b + 8) / 25 + 1) / 3 + 15) % 30;
    let l = (32 + 2 * (b % 4) + 2 * (c / 4) - h - c % 4) % 7;
    let n = h + l - 7 * ((a + 11 * h + 22 * l) / 451) + 114;
    NaiveDate::from_ymd_opt(year, (n / 31) as u32, (n % 31 + 1) as u32)
}

fn is_business_day(day: NaiveDate) -> bool {
    let holy = easter(day.year()).is_some_and(|e| matches!((e - day).num_days(), 2 | 3));
    day.weekday().num_days_from_monday() < 5 && !holy && !HOLIDAYS.contains(&(day.month(), day.day()))
}

/// La norma rige desde 2023, pero los feriados de antes de 2026 no se comprobaron.
pub fn has_schedule(year: i32) -> bool {
    year >= 2026
}

/// Anexo I de la RS 000281-2022/SUNAT, «para 2023 y siguientes»: del 11.º al 16.º
/// día hábil del mes siguiente para los RUC terminados en 0, 1, 2-3, 4-5, 6-7 y
/// 8-9. No incluye la fecha especial de los Buenos Contribuyentes.
/// `None` si Caudal no tiene el cronograma de ese año.
pub fn due_date(period: Period, ruc: &str) -> Option<NaiveDate> {
    if !has_schedule(period.year) {
        return None;
    }
    let group = match ruc.chars().last()?.to_digit(10)? {
        // Solo el 0 y el 1 tienen su propia fecha; los demás van de dos en dos.
        digit @ 0..=1 => digit as usize,
        digit => digit as usize / 2 + 1,
    };
    period.shift(1).first_day().iter_days().filter(|d| is_business_day(*d)).nth(10 + group)
}

// Datos del contribuyente -----------------------------------------------------------

pub fn ruc(db: &Db) -> Result<Option<String>> {
    db.setting(RUC)
}

pub fn set_ruc(db: &Db, ruc: &str) -> Result<()> {
    let ruc = ruc.trim();
    if ruc.len() != 11 || !ruc.bytes().all(|b| b.is_ascii_digit()) {
        return Err(Error::invalid("El RUC tiene 11 dígitos"));
    }
    db.tx(|| {
        // Otro RUC, otras fechas: lo avisado con el anterior no vale.
        db.delete_setting(REMINDED)?;
        db.set_setting(RUC, &ruc)
    })
}

pub fn suspension(db: &Db, year: i32) -> Result<Option<NaiveDate>> {
    Ok(db
        .conn
        .query_row("select granted_on from tax_suspensions where year = ?1", [year], |r| date_column(r, "granted_on"))
        .optional()?)
}

/// La constancia vale solo para el año en que se otorgó.
pub fn set_suspension(db: &Db, granted_on: NaiveDate) -> Result<()> {
    check_year(granted_on.year())?;
    if granted_on > db.today() {
        return Err(Error::invalid("La fecha de la constancia no puede ser futura"));
    }
    db.conn.execute(
        "insert into tax_suspensions (year, granted_on, updated_at) values (?1, ?2, ?3)
         on conflict (year) do update set granted_on = excluded.granted_on, updated_at = excluded.updated_at",
        params![granted_on.year(), granted_on.to_string(), db.now_iso()],
    )?;
    Ok(())
}

pub fn clear_suspension(db: &Db, year: i32) -> Result<()> {
    db.conn.execute("delete from tax_suspensions where year = ?1", [year])?;
    Ok(())
}

// UIT ---------------------------------------------------------------------------------

/// `None` = nadie la ha registrado; el MEF la publica en la segunda quincena de
/// diciembre del año anterior.
pub fn uit(db: &Db, year: i32) -> Result<Option<Cents>> {
    let value = db.conn.query_row("select uit_value from tax_parameters where year = ?1", [year], |r| r.get(0));
    Ok(value.optional()?)
}

/// Cuánto puede cambiar por año, en %. Es bastante más de lo que suele subir.
const UIT_CHANGE: i64 = 20;

pub fn set_uit(db: &Db, year: i32, value: Cents) -> Result<()> {
    check_year(year)?;
    if !(100_000..=10_000_000).contains(&value.0) {
        return Err(Error::invalid("Revisa el valor de la UIT (ej. 5500)"));
    }
    // De aquí salen los mínimos: con un cero de más, la app diría que no toca pagar.
    let nearest = db.conn.query_row(
        "select year, uit_value from tax_parameters where year <> ?1 order by abs(year - ?1) limit 1",
        [year],
        |r| Ok((r.get::<_, i32>(0)?, r.get::<_, Cents>(1)?)),
    );
    if let Some((other, known)) = nearest.optional()? {
        let room = UIT_CHANGE * i64::from((year - other).abs());
        if (value.0 - known.0).abs() * 100 > known.0 * room {
            let known = format_money(Currency::Pen, known);
            return Err(Error::invalid(format!("Revisa el valor: la UIT de {other} fue {known} y no cambia tanto de un año a otro")));
        }
    }
    db.conn.execute(
        "insert into tax_parameters (year, uit_value) values (?1, ?2)
         on conflict (year) do update set uit_value = excluded.uit_value",
        params![year, value],
    )?;
    Ok(())
}

// Cálculo -----------------------------------------------------------------------------

text_enum!(
    MonthStatus {
        /// Sin recibos en soles.
        None = "none",
        BelowThreshold = "below_threshold",
        Suspended = "suspended",
        /// Las retenciones ya cubren el 8 %.
        Covered = "covered",
        Due = "due",
        /// No se conoce el mínimo de ese año.
        UnknownThreshold = "unknown_threshold",
    }
);
text_enum!(PaymentSource { Manual = "manual", Sunat = "sunat" });

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TaxPayment {
    pub amount: Cents,
    pub paid_on: NaiveDate,
    /// Solo lo que viene de SUNAT es evidencia; lo manual es la palabra del usuario.
    pub source: PaymentSource,
    /// Números de orden de SUNAT.
    pub reference: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MonthTax {
    pub period: Period,
    pub receipt_count: usize,
    pub cancelled_count: usize,
    /// Recibos en dólares que no se pueden convertir todavía: fuera de las sumas.
    pub foreign_count: usize,
    /// Recibos en dólares que sí suman, convertidos.
    pub converted_count: usize,
    pub gross_pen: Cents,
    /// Parte de `gross_pen` sin un pago registrado: si aún no lo cobraste, todavía
    /// no toca pagar por ella.
    pub uncollected_pen: Cents,
    /// Lo cobrado desde enero, incluido este mes: es lo que mira la suspensión.
    pub accumulated_pen: Cents,
    pub withheld_pen: Cents,
    /// 8 % del bruto, antes de restar retenciones.
    pub advance_pen: Cents,
    pub due_pen: Cents,
    pub status: MonthStatus,
    /// `None` sin RUC o sin el cronograma de ese año.
    pub due_date: Option<NaiveDate>,
    pub paid: Option<TaxPayment>,
}

impl MonthTax {
    pub fn is_unpaid(&self) -> bool {
        self.status == MonthStatus::Due && self.paid.is_none()
    }
    /// Cuánto menos que el estimado se pagó; `None` si alcanza. Menos de un sol es el
    /// redondeo de SUNAT.
    pub fn short_by(&self) -> Option<Cents> {
        let left = self.due_pen - self.paid.as_ref()?.amount;
        (self.status == MonthStatus::Due && left >= Cents(100)).then_some(left)
    }
    /// Negativo si ya venció.
    pub fn days_left(&self, today: NaiveDate) -> Option<i64> {
        self.due_date.map(|d| (d - today).num_days())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TaxSummary {
    pub year: i32,
    pub rate: Percent,
    /// `None` = esta versión no lo trae y falta la UIT del año.
    pub monthly_threshold_pen: Option<Cents>,
    pub annual_threshold_pen: Option<Cents>,
    /// Se calcularon con la UIT que registró la persona, no con lo que publicó SUNAT.
    pub thresholds_from_uit: bool,
    pub has_schedule: bool,
    pub ruc: Option<String>,
    pub suspended_from: Option<NaiveDate>,
    pub gross_pen: Cents,
    pub withheld_pen: Cents,
    /// Lo que tocaba pagar según los recibos: un estimado, no lo pagado.
    pub due_pen: Cents,
    /// Lo que figura pagado, marcado a mano o traído de SUNAT.
    pub paid_pen: Cents,
    /// Siempre los doce, de enero a diciembre.
    pub months: Vec<MonthTax>,
}

/// Un recibo en el día que cuenta para SUNAT.
#[derive(Debug, Clone)]
struct Income {
    on: NaiveDate,
    collected: bool,
    cancelled: bool,
    dollars: bool,
    /// Honorarios y retención en soles; `None` si no hay con qué convertirlos.
    pen: Option<(Cents, Cents)>,
}

impl Income {
    fn of(r: &Receipt, collected_on: Option<NaiveDate>, rate: Option<FxRate>) -> Self {
        let dollars = r.currency == Currency::Usd;
        let amounts = (r.gross_amount, r.income_tax_withheld);
        Self {
            on: collected_on.unwrap_or(r.issued_on),
            collected: collected_on.is_some(),
            cancelled: r.cancelled,
            dollars,
            pen: if dollars { rate.map(|x| (amounts.0.convert(x), amounts.1.convert(x))) } else { Some(amounts) },
        }
    }
}

/// Los recibos que cuentan en `year`: uno de diciembre cobrado en enero es del año siguiente.
fn incomes(db: &Db, year: i32) -> Result<Vec<Income>> {
    let collected = rhe::collected_on(db)?;
    let mut out = vec![];
    for r in rhe::list(db, None)? {
        let on = collected.get(&r.id).copied();
        if on.unwrap_or(r.issued_on).year() != year {
            continue;
        }
        let rate = match on {
            Some(day) if r.currency == Currency::Usd => fx::buying(db, day)?,
            _ => None,
        };
        out.push(Income::of(&r, on, rate));
    }
    Ok(out)
}

/// La cuenta, sin mirar la base: ni vencimientos ni pagos.
fn months(
    year: i32,
    thresholds: Option<Thresholds>,
    incomes: &[Income],
    suspended_from: Option<NaiveDate>,
) -> Vec<MonthTax> {
    let mut accumulated = Cents::ZERO;
    (1..=12)
        .map(|month| {
            let period = Period { year, month };
            let all: Vec<&Income> = incomes.iter().filter(|i| Period::of_date(i.on) == period).collect();
            let valid: Vec<&Income> = all.iter().copied().filter(|i| !i.cancelled).collect();
            let counted: Vec<(&Income, (Cents, Cents))> = valid.iter().filter_map(|i| Some((*i, i.pen?))).collect();
            let gross: Cents = counted.iter().map(|(_, pen)| pen.0).sum();
            let withheld: Cents = counted.iter().map(|(_, pen)| pen.1).sum();
            let uncollected: Cents = counted.iter().filter(|(i, _)| !i.collected).map(|(_, pen)| pen.0).sum();
            let advance = gross.percent(FOURTH_CATEGORY_RATE);
            accumulated += gross;
            // Por mes y no por día: un recibo anterior a la constancia, pero del
            // mismo mes, también se da por suspendido.
            let suspended = suspended_from.is_some_and(|d| Period::of_date(d) <= period);
            let status = match thresholds {
                _ if counted.is_empty() => MonthStatus::None,
                None => MonthStatus::UnknownThreshold,
                Some((_, annual)) if suspended && accumulated <= annual => MonthStatus::Suspended,
                Some((monthly, _)) if gross <= monthly => MonthStatus::BelowThreshold,
                _ if advance <= withheld => MonthStatus::Covered,
                _ => MonthStatus::Due,
            };
            MonthTax {
                period,
                receipt_count: counted.len(),
                cancelled_count: all.len() - valid.len(),
                foreign_count: valid.len() - counted.len(),
                converted_count: counted.iter().filter(|(i, _)| i.dollars).count(),
                gross_pen: gross,
                uncollected_pen: uncollected,
                accumulated_pen: accumulated,
                withheld_pen: withheld,
                advance_pen: advance,
                due_pen: if status == MonthStatus::Due { advance - withheld } else { Cents::ZERO },
                status,
                due_date: None,
                paid: None,
            }
        })
        .collect()
}

pub fn summary(db: &Db, year: i32) -> Result<TaxSummary> {
    check_year(year)?;
    let (ruc, suspended_from) = (ruc(db)?, suspension(db, year)?);
    let mut paid = payments(db, year)?;
    let published = published_thresholds(year);
    let thresholds = match published {
        None => uit(db, year)?.map(thresholds_from_uit),
        known => known,
    };
    let mut months = months(year, thresholds, &incomes(db, year)?, suspended_from);
    for m in &mut months {
        m.due_date = ruc.as_deref().and_then(|r| due_date(m.period, r));
        m.paid = paid.remove(&m.period);
    }
    let sum = |pick: fn(&MonthTax) -> Cents| months.iter().map(pick).sum();
    Ok(TaxSummary {
        year,
        rate: FOURTH_CATEGORY_RATE,
        monthly_threshold_pen: thresholds.map(|t| t.0),
        annual_threshold_pen: thresholds.map(|t| t.1),
        thresholds_from_uit: published.is_none() && thresholds.is_some(),
        has_schedule: has_schedule(year),
        ruc,
        suspended_from,
        gross_pen: sum(|m| m.gross_pen),
        withheld_pen: sum(|m| m.withheld_pen),
        due_pen: sum(|m| m.due_pen),
        paid_pen: sum(|m| m.paid.as_ref().map_or(Cents::ZERO, |p| p.amount)),
        months,
    })
}

/// Los meses que todavía pueden importar hoy: los de este año y, al empezarlo,
/// también los del pasado.
pub fn current_months(db: &Db) -> Result<Vec<MonthTax>> {
    let today = db.today();
    let mut all = vec![];
    if today.month() <= LAST_YEAR_MATTERS_UNTIL {
        all = summary(db, today.year() - 1)?.months;
    }
    all.extend(summary(db, today.year())?.months);
    Ok(all)
}

/// El mes que pide atención: el primero sin pagar que aún no vence; si no hay, el
/// último vencido hace poco. Haber pagado un mes posterior no salda uno anterior.
/// Sin RUC no hay fechas: vale el último mes, si es posterior al último pagado.
/// `months` va del más antiguo al más nuevo y puede abarcar dos años.
pub fn pending_payment(months: &[MonthTax], today: NaiveDate) -> Option<&MonthTax> {
    let after_last_paid = months.iter().rposition(|m| m.paid.is_some()).map_or(0, |i| i + 1);
    let owed = || months.iter().filter(|m| m.is_unpaid());
    let left = |m: &MonthTax| m.days_left(today);
    owed()
        .find(|m| left(m).is_some_and(|d| d >= 0))
        .or_else(|| owed().rfind(|m| left(m).is_some_and(|d| d >= -OVERDUE_DAYS)))
        .or_else(|| months[after_last_paid..].iter().filter(|m| m.is_unpaid()).rfind(|m| m.due_date.is_none()))
}

// Pagos ---------------------------------------------------------------------------------

fn payments(db: &Db, year: i32) -> Result<BTreeMap<Period, TaxPayment>> {
    let mut st = db.conn.prepare_cached(
        "select period, amount, paid_on, source, sunat_reference from tax_payments where substr(period, 1, 4) = ?1",
    )?;
    let rows = st.query_map([format!("{year:04}")], |r| {
        let payment = TaxPayment {
            amount: r.get("amount")?,
            paid_on: date_column(r, "paid_on")?,
            source: r.get("source")?,
            reference: r.get("sunat_reference")?,
        };
        Ok((r.get("period")?, payment))
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// Lo que confirmó SUNAT no se cambia a mano: es la prueba del pago.
fn require_unverified(db: &Db, period: Period) -> Result<()> {
    let verified = db.conn.prepare_cached("select 1 from tax_payments where period = ?1 and source = 'sunat'")?.exists([period])?;
    if verified {
        return Err(Error::invalid(format!("El pago de {} está verificado en SUNAT: no se cambia a mano", period.label().to_lowercase())));
    }
    Ok(())
}

/// Marca un mes como pagado, por defecto hoy y por el monto estimado. Volver a
/// marcarlo lo corrige.
pub fn mark_paid(db: &Db, period: Period, amount: Option<Cents>, paid_on: Option<NaiveDate>) -> Result<()> {
    check_year(period.year)?;
    require_unverified(db, period)?;
    let amount = match amount {
        Some(a) if a < Cents::ZERO => return Err(Error::invalid("El monto no puede ser negativo")),
        Some(a) => a,
        None => {
            let estimate = summary(db, period.year)?.months.into_iter().find(|m| m.period == period);
            estimate.filter(|m| m.status == MonthStatus::Due).map(|m| m.due_pen).ok_or_else(|| {
                Error::invalid("Ese mes no tiene un pago a cuenta estimado: indica el monto")
            })?
        }
    };
    let paid_on = paid_on.unwrap_or_else(|| db.today());
    if paid_on > db.today() {
        return Err(Error::invalid("La fecha de pago no puede ser futura"));
    }
    db.conn.execute(
        "insert or replace into tax_payments (period, amount, paid_on, source, created_at)
         values (?1, ?2, ?3, 'manual', ?4)",
        params![period, amount, paid_on.to_string(), db.now_iso()],
    )?;
    Ok(())
}

pub fn unmark_paid(db: &Db, period: Period) -> Result<()> {
    require_unverified(db, period)?;
    db.tx(|| {
        db.conn.execute("delete from tax_payments where period = ?1", [period])?;
        // Vuelve a estar pendiente: que vuelva a avisar.
        forget_reminders(db, period)
    })
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize)]
pub struct PaymentsImported {
    pub imported: usize,
    pub periods: Vec<Period>,
    /// Lo que no se guardó, con el motivo.
    pub warnings: Vec<String>,
}

/// Guarda los pagos de 4ta de la consulta de SUNAT que el usuario pegó (texto o
/// HTML). Repetirlo no duplica nada.
pub fn import_payments(db: &Db, content: &str) -> Result<PaymentsImported> {
    let table = parse_payments(content);
    if table.payments.is_empty() && table.warnings.is_empty() {
        return Err(Error::invalid(
            "No encontré pagos en lo que pegaste. Copia la tabla completa, con sus encabezados, de la consulta de declaraciones y pagos",
        ));
    }
    let periods: BTreeSet<Period> = table.payments.iter().map(|p| p.period).collect();
    save_payments(db, &table.payments)?;
    Ok(PaymentsImported {
        imported: table.payments.len(),
        periods: periods.into_iter().collect(),
        warnings: table.warnings,
    })
}

/// Un pago es el mismo si SUNAT le puso el mismo número de orden; sin número, si
/// coincide en todo.
fn same_payment(a: &SunatPayment, b: &SunatPayment) -> bool {
    if a.reference.is_some() { a.reference == b.reference } else { a == b }
}

/// Guarda pagos verificados: una fila por mes, con sus partes. Reemplaza lo que
/// el usuario marcó a mano (es mejor evidencia) y se junta con lo ya verificado.
pub fn save_payments(db: &Db, payments: &[SunatPayment]) -> Result<()> {
    let mut by_period: BTreeMap<Period, Vec<&SunatPayment>> = BTreeMap::new();
    for p in payments {
        by_period.entry(p.period).or_default().push(p);
    }
    db.tx(|| {
        for (period, incoming) in &by_period {
            let mut parts: Vec<SunatPayment> = db
                .conn
                .query_row(
                    "select sunat_parts from tax_payments where period = ?1 and source = 'sunat' and sunat_parts is not null",
                    [period],
                    |r| json_column(r, "sunat_parts"),
                )
                .optional()?
                .unwrap_or_default();
            for p in incoming {
                parts.retain(|old| !same_payment(p, old));
                parts.push((*p).clone());
            }
            let Some(latest) = parts.iter().max_by_key(|p| p.paid_on) else { continue };
            let mut references: Vec<&str> = parts.iter().filter_map(|p| p.reference.as_deref()).collect();
            references.sort_unstable();
            db.conn.execute(
                "insert or replace into tax_payments
                   (period, amount, paid_on, source, sunat_reference, formulario, tributo, verified_at, sunat_parts, created_at)
                 values (?1, ?2, ?3, 'sunat', ?4, ?5, ?6, ?7, ?8, ?7)",
                params![
                    period,
                    parts.iter().map(|p| p.amount).sum::<Cents>(),
                    latest.paid_on.to_string(),
                    (!references.is_empty()).then(|| references.join(", ")),
                    latest.formulario,
                    latest.tributo,
                    db.now_iso(),
                    serde_json::to_string(&parts)?
                ],
            )?;
        }
        Ok(())
    })
}

// Avisos --------------------------------------------------------------------------------

text_enum!(
    /// Ventanas y no días exactos: si la app estuvo cerrada un día, avisa al abrir.
    ReminderKind {
        /// Faltan de 2 a 5 días.
        D5 = "d5",
        /// Vence hoy o mañana.
        D1 = "d1",
    }
);

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Reminder {
    pub period: Period,
    pub kind: ReminderKind,
    pub amount_pen: Cents,
    pub due_date: NaiveDate,
    pub days_left: i64,
}

impl Reminder {
    fn month_name(&self) -> &'static str {
        MONTHS[self.period.month as usize - 1]
    }
    pub fn title(&self) -> String {
        let when = match self.days_left {
            0 => "vence hoy".to_owned(),
            1 => "vence mañana".to_owned(),
            n => format!("vence en {n} días"),
        };
        format!("Tu pago a cuenta de {} {when}", self.month_name())
    }
    pub fn body(&self) -> String {
        format!(
            "Según tus recibos por honorarios, te tocaría pagar {} (estimado) por {}, con vencimiento el {} de {}. \
             Confírmalo en SOL antes de pagar. Si ya pagaste, márcalo en Caudal y no te avisamos más.",
            format_money(Currency::Pen, self.amount_pen),
            self.month_name(),
            self.due_date.day(),
            MONTHS[self.due_date.month0() as usize],
        )
    }
}

/// Los avisos que tocan hoy, sin los ya enviados. Un mes vencido no avisa más:
/// lo recuerda la pantalla.
fn reminders(months: &[MonthTax], today: NaiveDate, sent: &[(Period, ReminderKind)]) -> Vec<Reminder> {
    let due = months.iter().filter(|m| m.is_unpaid()).filter_map(|m| {
        let (due_date, days_left) = (m.due_date?, m.days_left(today)?);
        let kind = match days_left {
            0..=1 => ReminderKind::D1,
            2..=5 => ReminderKind::D5,
            _ => return None,
        };
        Some(Reminder { period: m.period, kind, amount_pen: m.due_pen, due_date, days_left })
    });
    due.filter(|r| !sent.contains(&(r.period, r.kind))).collect()
}

fn reminded(db: &Db) -> Result<Vec<(Period, ReminderKind)>> {
    Ok(db.setting(REMINDED)?.unwrap_or_default())
}

/// Lo que hay que avisar ahora. Tras mostrar cada aviso, `mark_reminded`.
pub fn pending_reminders(db: &Db) -> Result<Vec<Reminder>> {
    Ok(reminders(&current_months(db)?, db.today(), &reminded(db)?))
}

pub fn mark_reminded(db: &Db, reminder: &Reminder) -> Result<()> {
    let mut sent = reminded(db)?;
    sent.push((reminder.period, reminder.kind));
    db.set_setting(REMINDED, &sent)
}

fn forget_reminders(db: &Db, period: Period) -> Result<()> {
    let mut sent = reminded(db)?;
    sent.retain(|(p, _)| *p != period);
    db.set_setting(REMINDED, &sent)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dates::{from_iso, parse_date};
    use crate::services::receivables;
    use crate::services::rhe_table::tests::{pasted, row};

    /// RUC inventado terminado en 3.
    const MY_RUC: &str = "10123456783";

    fn at(now: &'static str) -> Db {
        Db::in_memory().unwrap().with_clock(move || from_iso(now).unwrap())
    }
    fn december() -> Db {
        at("2026-12-13T15:00:00Z")
    }
    fn d(s: &str) -> NaiveDate {
        parse_date(s).unwrap()
    }
    fn p(s: &str) -> Period {
        Period::parse(s).unwrap()
    }
    fn receipt(issued_on: &str, gross: i64, withheld: i64) -> Receipt {
        Receipt {
            id: String::new(),
            serie_numero: String::new(),
            issued_on: d(issued_on),
            status: "NO ANULADO".into(),
            cancelled: false,
            client_doc_type: None,
            client_doc_number: None,
            client_name: None,
            currency: Currency::Pen,
            gross_amount: Cents(gross),
            income_tax_withheld: Cents(withheld),
            net_amount: Cents(gross - withheld),
            movement_id: None,
            movement_created: false,
        }
    }
    fn months(year: i32, receipts: &[Receipt], suspended_from: Option<NaiveDate>) -> Vec<MonthTax> {
        let incomes: Vec<_> = receipts.iter().map(|r| Income::of(r, None, None)).collect();
        super::months(year, published_thresholds(year), &incomes, suspended_from)
    }
    fn month(year: i32, receipts: &[Receipt], n: usize) -> MonthTax {
        months(year, receipts, None).remove(n - 1)
    }
    /// Un recibo sin retención emitido ese día, por la vía que usa la app.
    fn issue(db: &Db, day: &str, number: &str, gross: &str) {
        let r = row(&[(0, day), (2, number), (10, gross), (11, "0.00"), (16, gross)]);
        assert_eq!(rhe::import(db, &pasted(&[r])).unwrap().created, 1);
    }
    fn sunat(period: &str, amount: i64, paid_on: &str, reference: Option<&str>) -> SunatPayment {
        SunatPayment {
            period: p(period),
            amount: Cents(amount),
            paid_on: d(paid_on),
            reference: reference.map(str::to_owned),
            formulario: Some("0616".into()),
            tributo: Some("3041".into()),
        }
    }
    fn paid(db: &Db, period: &str) -> Option<TaxPayment> {
        payments(db, p(period).year).unwrap().remove(&p(period))
    }

    // Cálculo

    #[test]
    fn el_mes_paga_el_8_por_ciento_menos_lo_retenido() {
        let receipts = [
            receipt("2026-11-01", 280_150, 22_412),
            receipt("2026-11-05", 841_276, 0),
            receipt("2026-11-30", 425_600, 0),
        ];
        let m = month(2026, &receipts, 11);
        assert_eq!((m.receipt_count, m.status), (3, MonthStatus::Due));
        assert_eq!((m.gross_pen, m.withheld_pen), (Cents(1_547_026), Cents(22_412)));
        assert_eq!((m.advance_pen, m.due_pen), (Cents(123_762), Cents(101_350)));
    }

    #[test]
    fn el_minimo_exacto_no_paga_y_un_centimo_mas_si() {
        let m = month(2026, &[receipt("2026-03-10", 401_000, 0)], 3);
        assert_eq!((m.status, m.advance_pen, m.due_pen), (MonthStatus::BelowThreshold, Cents(32_080), Cents::ZERO));
        assert_eq!(month(2026, &[receipt("2026-03-10", 401_001, 0)], 3).status, MonthStatus::Due);
        // En 2025 el mínimo era menor.
        assert_eq!(month(2025, &[receipt("2025-03-10", 401_000, 0)], 3).status, MonthStatus::Due);
    }

    #[test]
    fn las_retenciones_pueden_cubrir_todo() {
        let receipts = [receipt("2026-05-02", 250_000, 20_000), receipt("2026-05-20", 200_000, 16_000)];
        let m = month(2026, &receipts, 5);
        assert_eq!((m.status, m.due_pen), (MonthStatus::Covered, Cents::ZERO));
        // Retener de más no deja un pago negativo.
        assert_eq!(month(2026, &[receipt("2026-05-02", 500_000, 90_000)], 5).due_pen, Cents::ZERO);
    }

    #[test]
    fn anulados_y_dolares_se_cuentan_pero_no_suman() {
        let receipts = [
            Receipt { cancelled: true, ..receipt("2026-06-01", 900_000, 0) },
            Receipt { currency: Currency::Usd, ..receipt("2026-06-02", 900_000, 0) },
        ];
        let m = month(2026, &receipts, 6);
        assert_eq!((m.receipt_count, m.cancelled_count, m.foreign_count), (0, 1, 1));
        assert_eq!((m.status, m.gross_pen), (MonthStatus::None, Cents::ZERO));
    }

    #[test]
    fn cada_recibo_cuenta_en_el_mes_en_que_se_cobro() {
        let db = at("2027-02-13T15:00:00Z");
        issue(&db, "10/12/2026", "E001-1", "10,000.00");
        issue(&db, "28/12/2026", "E001-2", "6,000.00");
        let ids: Vec<_> = rhe::list(&db, None).unwrap().into_iter().map(|r| (r.serie_numero, r.id)).collect();
        let id = |n: &str| ids.iter().find(|(s, _)| s == n).unwrap().1.clone();
        let december = |db: &Db| summary(db, 2026).unwrap().months.remove(11);
        // Sin pago registrado vale la emisión, y se dice.
        assert_eq!((december(&db).gross_pen, december(&db).uncollected_pen), (Cents(1_600_000), Cents(1_600_000)));

        rhe::settle_old(&db, &[id("E001-1")], rhe::Settle::Paid).unwrap();
        let owed = receivables::list(&db).unwrap().into_iter().find(|v| v.rhe_receipt_id == Some(id("E001-2")));
        let owed = owed.map(|v| v.id).unwrap_or_else(|| {
            rhe::settle_old(&db, &[id("E001-2")], rhe::Settle::Owed).unwrap();
            receivables::list(&db).unwrap()[0].id.clone()
        });
        receivables::add_payment(&db, &owed, Cents(200_000), d("2027-01-08"), None).unwrap();
        assert_eq!(december(&db).gross_pen, Cents(1_600_000), "le falta una parte");
        receivables::add_payment(&db, &owed, Cents(400_000), d("2027-01-20"), None).unwrap();
        assert_eq!((december(&db).gross_pen, december(&db).uncollected_pen), (Cents(1_000_000), Cents::ZERO));
        let january = summary(&db, 2027).unwrap().months.remove(0);
        assert_eq!((january.gross_pen, january.receipt_count), (Cents(600_000), 1));
    }

    #[test]
    fn un_recibo_en_dolares_suma_al_cobrarlo_con_la_compra_de_ese_dia() {
        let db = at("2027-02-13T15:00:00Z");
        let r = row(&[(0, "10/11/2026"), (2, "E001-1"), (9, "DOLARES"), (10, "2,000.00"), (11, "0.00"), (16, "2,000.00")]);
        rhe::import(&db, &pasted(&[r])).unwrap();
        fx::save(&db, d("2026-11-10"), FxRate(34_000), FxRate(35_000)).unwrap();
        let november = |db: &Db| summary(db, 2026).unwrap().months.remove(10);
        assert_eq!((november(&db).foreign_count, november(&db).status), (1, MonthStatus::None));
        let id = rhe::list(&db, None).unwrap()[0].id.clone();
        rhe::settle_old(&db, &[id], rhe::Settle::Paid).unwrap();
        let m = november(&db);
        assert_eq!((m.foreign_count, m.converted_count, m.gross_pen), (0, 1, Cents(680_000)));
        assert_eq!((m.status, m.due_pen), (MonthStatus::Due, Cents(54_400)));
    }

    #[test]
    fn pagar_menos_que_el_estimado_se_nota() {
        let db = december();
        issue(&db, "10/11/2026", "E001-1", "10,000.00");
        mark_paid(&db, p("2026-11"), Some(Cents(30_000)), None).unwrap();
        let s = summary(&db, 2026).unwrap();
        assert_eq!((s.due_pen, s.paid_pen, s.months[10].short_by()), (Cents(80_000), Cents(30_000), Some(Cents(50_000))));
        mark_paid(&db, p("2026-11"), Some(Cents(79_950)), None).unwrap();
        assert_eq!(summary(&db, 2026).unwrap().months[10].short_by(), None, "SUNAT redondea a soles");
    }

    #[test]
    fn sin_el_minimo_del_anio_no_adivina() {
        let m = month(2027, &[receipt("2027-01-10", 2_000_000, 0)], 1);
        assert_eq!((m.status, m.due_pen, m.advance_pen), (MonthStatus::UnknownThreshold, Cents::ZERO, Cents(160_000)));
    }

    #[test]
    fn con_la_uit_del_anio_calcula_los_minimos_que_publica_sunat() {
        for (uit, year) in [(535_000, 2025), (550_000, 2026)] {
            assert_eq!(Some(thresholds_from_uit(Cents(uit))), published_thresholds(year), "{year}");
        }
        let db = at("2027-03-05T15:00:00Z");
        issue(&db, "10/02/2027", "E001-1", "9,000.00");
        assert_eq!(summary(&db, 2027).unwrap().months[1].status, MonthStatus::UnknownThreshold);
        set_uit(&db, 2027, Cents(560_000)).unwrap();
        let s = summary(&db, 2027).unwrap();
        assert_eq!((s.monthly_threshold_pen, s.annual_threshold_pen), (Some(Cents(408_300)), Some(Cents(4_900_000))));
        assert!(s.thresholds_from_uit && !summary(&db, 2026).unwrap().thresholds_from_uit);
        assert_eq!((s.months[1].status, s.months[1].due_pen), (MonthStatus::Due, Cents(72_000)));
    }

    #[test]
    fn la_suspension_rige_hasta_pasar_el_tope_anual() {
        let receipts = [
            receipt("2026-02-09", 500_000, 0),
            receipt("2026-07-03", 1_625_000, 0),
            receipt("2026-08-04", 2_000_000, 0),
            receipt("2026-08-20", 1_800_000, 0),
            receipt("2026-09-10", 2_430_158, 20_000),
        ];
        let all = months(2026, &receipts, Some(d("2026-02-06")));
        let status = |n: usize| (all[n - 1].status, all[n - 1].due_pen);
        assert_eq!(status(2), (MonthStatus::Suspended, Cents::ZERO));
        assert_eq!(status(7), (MonthStatus::Suspended, Cents::ZERO));
        assert_eq!(status(8), (MonthStatus::Due, Cents(304_000)));
        assert_eq!(status(9), (MonthStatus::Due, Cents(174_413)));
        assert_eq!(all.iter().map(|m| m.due_pen).sum::<Cents>(), Cents(478_413));
        assert_eq!((all[7].accumulated_pen, all[11].accumulated_pen), (Cents(5_925_000), Cents(8_355_158)));
    }

    #[test]
    fn la_suspension_no_alcanza_a_los_meses_anteriores() {
        let receipts = [receipt("2026-01-10", 500_000, 0), receipt("2026-02-01", 500_000, 0)];
        let all = months(2026, &receipts, Some(d("2026-02-20")));
        // El 1 de febrero es anterior a la constancia, pero del mismo mes.
        assert_eq!((all[0].status, all[1].status), (MonthStatus::Due, MonthStatus::Suspended));
    }

    // Vencimientos

    #[test]
    fn el_vencimiento_sale_del_ultimo_digito_del_ruc() {
        let due = |period, digit: char| due_date(p(period), &format!("1012345678{digit}")).unwrap().to_string();
        let november: Vec<String> = ('0'..='9').map(|c| due("2026-11", c)[8..].to_owned()).collect();
        assert_eq!(november, ["17", "18", "21", "21", "22", "22", "23", "23", "24", "24"]);
        assert_eq!((due("2026-03", '0').as_str(), due("2026-06", '8').as_str()), ("2026-04-17", "2026-07-22"));
        // Lo de diciembre vence el año siguiente.
        assert_eq!(due("2026-12", '9'), "2027-01-25");
        assert_eq!(due_date(p("2025-12"), MY_RUC), None);
    }

    /// La tabla que publicó SUNAT para 2026, (mes, día) por grupo de RUC:
    /// <https://www.sunat.gob.pe/orientacion/cronogramas/2026/cObligacionMensual2026.html>.
    #[test]
    fn la_norma_da_las_mismas_fechas_que_publico_sunat() {
        let published: [(u32, [u32; 6]); 12] = [
            (2, [16, 17, 18, 19, 20, 23]),
            (3, [16, 17, 18, 19, 20, 23]),
            (4, [17, 20, 21, 22, 23, 24]),
            (5, [18, 19, 20, 21, 22, 25]),
            (6, [15, 16, 17, 18, 19, 22]),
            (7, [15, 16, 17, 20, 21, 22]),
            (8, [18, 19, 20, 21, 24, 25]),
            (9, [15, 16, 17, 18, 21, 22]),
            (10, [16, 19, 20, 21, 22, 23]),
            (11, [16, 17, 18, 19, 20, 23]),
            (12, [17, 18, 21, 22, 23, 24]),
            (1, [18, 19, 20, 21, 22, 25]),
        ];
        for (i, (month, days)) in published.into_iter().enumerate() {
            let period = Period { year: 2026, month: i as u32 + 1 };
            for (digit, day) in ['0', '1', '3', '4', '7', '8'].into_iter().zip(days) {
                let expected = NaiveDate::from_ymd_opt(period.shift(1).year, month, day);
                assert_eq!(due_date(period, &format!("1012345678{digit}")), expected, "{period}, {digit}");
            }
        }
        // 2027 también: el lunes 7 de junio y el viernes 23 de julio son feriados.
        assert_eq!(due_date(p("2027-05"), "10123456780"), Some(d("2027-06-16")));
        assert_eq!(due_date(p("2027-03"), "10123456780"), Some(d("2027-04-15")));
    }

    #[test]
    fn semana_santa_no_es_habil() {
        for (year, sunday) in [(2024, "2024-03-31"), (2025, "2025-04-20"), (2026, "2026-04-05"), (2027, "2027-03-28")] {
            assert_eq!(easter(year), Some(d(sunday)));
        }
        assert!(!is_business_day(d("2026-04-02")) && !is_business_day(d("2026-04-03")) && is_business_day(d("2026-04-06")));
    }

    #[test]
    fn el_ruc_tiene_once_digitos() {
        let db = december();
        for bad in ["", "123", "1012345678X", "101234567890", "１０１２３４５６７８３"] {
            assert_eq!(set_ruc(&db, bad).unwrap_err().to_string(), "El RUC tiene 11 dígitos", "{bad}");
        }
        assert_eq!(ruc(&db).unwrap(), None);
        set_ruc(&db, &format!(" {MY_RUC} ")).unwrap();
        assert_eq!(ruc(&db).unwrap().as_deref(), Some(MY_RUC));
    }

    // Resumen del año

    #[test]
    fn el_resumen_junta_recibos_fecha_y_pago() {
        let db = december();
        issue(&db, "10/11/2026", "E001-1", "10,000.00");
        let s = summary(&db, 2026).unwrap();
        assert_eq!((s.months.len(), s.due_pen, s.gross_pen), (12, Cents(80_000), Cents(1_000_000)));
        assert_eq!((s.monthly_threshold_pen, s.annual_threshold_pen), (Some(Cents(401_000)), Some(Cents(4_812_500))));
        assert_eq!(s.months[10].due_date, None);

        set_ruc(&db, MY_RUC).unwrap();
        mark_paid(&db, p("2026-11"), None, None).unwrap();
        let m = summary(&db, 2026).unwrap().months.remove(10);
        assert_eq!(m.due_date, Some(d("2026-12-21")));
        let payment = m.paid.unwrap();
        assert_eq!((payment.amount, payment.paid_on, payment.source), (Cents(80_000), d("2026-12-13"), PaymentSource::Manual));

        let next = summary(&db, 2027).unwrap();
        assert_eq!((next.monthly_threshold_pen, next.has_schedule, next.gross_pen), (None, true, Cents::ZERO));
        assert!(summary(&db, 1999).is_err());
    }

    #[test]
    fn la_suspension_se_guarda_por_anio() {
        let db = december();
        issue(&db, "10/11/2026", "E001-1", "10,000.00");
        set_suspension(&db, d("2026-01-05")).unwrap();
        set_suspension(&db, d("2026-01-06")).unwrap();
        let s = summary(&db, 2026).unwrap();
        assert_eq!((s.suspended_from, s.months[10].status), (Some(d("2026-01-06")), MonthStatus::Suspended));
        assert_eq!(summary(&db, 2025).unwrap().suspended_from, None);
        assert!(set_suspension(&db, d("2026-12-14")).is_err());
        clear_suspension(&db, 2026).unwrap();
        assert_eq!(summary(&db, 2026).unwrap().months[10].status, MonthStatus::Due);
    }

    #[test]
    fn la_uit_se_puede_registrar_y_corregir() {
        let db = december();
        assert_eq!((uit(&db, 2026).unwrap(), uit(&db, 2027).unwrap()), (Some(Cents(550_000)), None));
        set_uit(&db, 2027, Cents(560_000)).unwrap();
        set_uit(&db, 2027, Cents(565_000)).unwrap();
        assert_eq!(uit(&db, 2027).unwrap(), Some(Cents(565_000)));
        // Sin los céntimos, o con un cero de más.
        assert!(set_uit(&db, 2027, Cents(5_650)).is_err() && set_uit(&db, 2027, Cents(56_500_000)).is_err());
        assert!(set_uit(&db, 1999, Cents(565_000)).is_err());
        // Un cero de más subiría los mínimos diez veces y no avisaría de ningún pago.
        assert!(set_uit(&db, 2027, Cents(5_600_000)).unwrap_err().to_string().contains("la UIT de 2026 fue S/ 5,500.00"));
        assert!(set_uit(&db, 2020, Cents(430_000)).is_ok(), "de años lejanos se acepta más diferencia");
    }

    // Pagos

    #[test]
    fn marcar_pagado_exige_un_monto_si_no_hay_estimado() {
        let db = december();
        let e = mark_paid(&db, p("2026-10"), None, None).unwrap_err().to_string();
        assert_eq!(e, "Ese mes no tiene un pago a cuenta estimado: indica el monto");
        assert!(mark_paid(&db, p("2026-10"), Some(Cents(-1)), None).is_err());
        assert!(mark_paid(&db, p("2026-10"), Some(Cents(100)), Some(d("2026-12-14"))).is_err());
        mark_paid(&db, p("2026-10"), Some(Cents(5_000)), Some(d("2026-11-18"))).unwrap();
        assert_eq!(paid(&db, "2026-10").unwrap().amount, Cents(5_000));
        unmark_paid(&db, p("2026-10")).unwrap();
        assert_eq!(paid(&db, "2026-10"), None);
    }

    #[test]
    fn el_pago_de_sunat_reemplaza_la_marca_manual_y_al_reves() {
        let db = december();
        mark_paid(&db, p("2026-10"), Some(Cents(1)), None).unwrap();
        save_payments(&db, &[sunat("2026-10", 80_000, "2026-11-18", Some("1000001"))]).unwrap();
        let payment = paid(&db, "2026-10").unwrap();
        assert_eq!((payment.amount, payment.source), (Cents(80_000), PaymentSource::Sunat));
        assert_eq!(payment.reference.as_deref(), Some("1000001"));

        // Ni la persona ni el asistente cambian a mano lo que confirmó SUNAT.
        for e in [mark_paid(&db, p("2026-10"), Some(Cents(90_000)), None), unmark_paid(&db, p("2026-10"))] {
            assert!(e.unwrap_err().to_string().contains("verificado en SUNAT"));
        }
        save_payments(&db, &[sunat("2026-10", 80_000, "2026-11-18", Some("1000001"))]).unwrap();
        assert_eq!(paid(&db, "2026-10").unwrap().amount, Cents(80_000));
    }

    #[test]
    fn los_pagos_en_partes_se_suman_sin_duplicarse() {
        let db = december();
        let first = sunat("2026-10", 50_000, "2026-11-18", Some("1000002"));
        let second = sunat("2026-10", 30_000, "2026-11-25", Some("1000001"));
        save_payments(&db, &[first.clone(), first.clone()]).unwrap();
        save_payments(&db, std::slice::from_ref(&second)).unwrap();
        save_payments(&db, &[first, second, sunat("2026-09", 10_000, "2026-10-20", None)]).unwrap();
        let payment = paid(&db, "2026-10").unwrap();
        assert_eq!((payment.amount, payment.paid_on), (Cents(80_000), d("2026-11-25")));
        assert_eq!(payment.reference.as_deref(), Some("1000001, 1000002"));
        // SUNAT corrigió el monto de una orden.
        save_payments(&db, &[sunat("2026-10", 45_000, "2026-11-18", Some("1000002"))]).unwrap();
        assert_eq!(paid(&db, "2026-10").unwrap().amount, Cents(75_000));

        // Sin número de orden, dos pagos distintos suman y uno repetido no.
        save_payments(&db, &[sunat("2026-09", 10_000, "2026-10-20", None), sunat("2026-09", 5_000, "2026-10-20", None)]).unwrap();
        let payment = paid(&db, "2026-09").unwrap();
        assert_eq!((payment.amount, payment.reference), (Cents(15_000), None));
    }

    #[test]
    fn importa_los_pagos_pegados() {
        let db = december();
        let text = "Período\tFormulario\tNro. Orden\tFecha de pago\tTributo\tImporte pagado\n\
                    2026-10\t0616\t1000001\t18/11/2026\t3041\t800.00\n2026-10\t0621\t5\t18/11/2026\t1011\t90.00";
        let r = import_payments(&db, text).unwrap();
        assert_eq!((r.imported, r.periods, r.warnings.len()), (1, vec![p("2026-10")], 1));
        assert_eq!(import_payments(&db, text).unwrap().imported, 1);
        assert_eq!(paid(&db, "2026-10").unwrap().amount, Cents(80_000));
        assert!(import_payments(&db, "otra cosa").is_err());
    }

    // Qué toca pagar

    fn owed(period: &str, due_date: Option<&str>) -> MonthTax {
        let period = p(period);
        let gross = receipt(&format!("{period}-05"), 1_000_000, 0);
        MonthTax { due_date: due_date.map(d), ..month(period.year, &[gross], period.month as usize) }
    }
    fn settled(period: &str, due_date: &str) -> MonthTax {
        let payment = TaxPayment { amount: Cents(80_000), paid_on: d(due_date), source: PaymentSource::Manual, reference: None };
        MonthTax { paid: Some(payment), ..owed(period, Some(due_date)) }
    }
    fn pending(months: &[MonthTax], today: &str) -> Option<String> {
        pending_payment(months, d(today)).map(|m| m.period.to_string())
    }

    #[test]
    fn toca_el_primero_que_aun_no_vence_y_si_no_el_ultimo_vencido() {
        let all = [
            owed("2026-09", Some("2026-10-20")),
            owed("2026-10", Some("2026-11-18")),
            owed("2026-11", Some("2026-12-21")),
        ];
        assert_eq!(pending(&all, "2026-11-10").as_deref(), Some("2026-10"));
        assert_eq!(pending(&all, "2026-12-21").as_deref(), Some("2026-11"));
        assert_eq!(pending(&all, "2026-12-22").as_deref(), Some("2026-11"));
        assert_eq!(pending(&all, "2027-02-04").as_deref(), Some("2026-11"));
        // A los 46 días ya no insiste.
        assert_eq!(pending(&all, "2027-02-05"), None);
    }

    #[test]
    fn pagar_un_mes_no_salda_los_anteriores() {
        let all = [owed("2026-09", Some("2026-10-20")), settled("2026-10", "2026-11-18")];
        assert_eq!(pending(&all, "2026-11-20").as_deref(), Some("2026-09"));
        assert_eq!(pending(&all, "2026-12-20"), None, "a los 46 días ya no insiste");
        // Sin fechas no se sabe si lo anterior está atrasado o ya se resolvió.
        let all = [owed("2026-09", None), MonthTax { due_date: None, ..settled("2026-10", "2026-11-18") }];
        assert_eq!(pending(&all, "2026-11-20"), None);
        let all = [settled("2026-10", "2026-11-18"), owed("2026-11", Some("2026-12-21"))];
        assert_eq!(pending(&all, "2026-11-20").as_deref(), Some("2026-11"));
    }

    #[test]
    fn sin_ruc_toca_el_ultimo_mes() {
        assert_eq!(pending(&[owed("2026-10", None), owed("2026-11", None)], "2026-12-01").as_deref(), Some("2026-11"));
        assert_eq!(pending(&[month(2026, &[], 1)], "2026-12-01"), None);
    }

    #[test]
    fn al_empezar_el_anio_aun_importa_diciembre() {
        for (now, expected) in [("2027-02-20T15:00:00Z", Some("2026-12")), ("2027-04-01T15:00:00Z", None)] {
            let db = at(now);
            set_ruc(&db, MY_RUC).unwrap();
            issue(&db, "10/12/2026", "E001-1", "10,000.00");
            let months = current_months(&db).unwrap();
            assert_eq!(pending(&months, &now[..10]).as_deref(), expected, "{now}");
        }
    }

    // Avisos

    #[test]
    fn avisa_dos_veces_por_mes_y_no_repite() {
        fn day(db: Db, now: &'static str) -> Db {
            db.with_clock(move || from_iso(now).unwrap())
        }
        let db = december();
        set_ruc(&db, MY_RUC).unwrap();
        issue(&db, "10/11/2026", "E001-1", "10,000.00");
        assert_eq!(pending_reminders(&db).unwrap(), []); // Faltan 8 días.

        let db = day(db, "2026-12-16T15:00:00Z");
        let r = pending_reminders(&db).unwrap().remove(0);
        assert_eq!((r.kind, r.days_left, r.amount_pen), (ReminderKind::D5, 5, Cents(80_000)));
        assert_eq!(r.title(), "Tu pago a cuenta de noviembre vence en 5 días");
        assert!(r.body().contains("S/ 800.00 (estimado) por noviembre, con vencimiento el 21 de diciembre"), "{}", r.body());
        mark_reminded(&db, &r).unwrap();
        assert_eq!(pending_reminders(&db).unwrap(), []);

        // 20 de diciembre, 23:00 en Lima: en UTC ya es el 21.
        let db = day(db, "2026-12-21T04:00:00Z");
        let r = pending_reminders(&db).unwrap().remove(0);
        assert_eq!((r.kind, r.title().as_str()), (ReminderKind::D1, "Tu pago a cuenta de noviembre vence mañana"));

        mark_paid(&db, p("2026-11"), None, None).unwrap();
        assert_eq!(pending_reminders(&db).unwrap(), []);
        unmark_paid(&db, p("2026-11")).unwrap();
        assert_eq!(pending_reminders(&db).unwrap().len(), 1);
        // Vencido, ya no avisa.
        assert_eq!(pending_reminders(&day(db, "2026-12-22T15:00:00Z")).unwrap(), []);
    }

    #[test]
    fn sin_ruc_no_hay_avisos_y_cambiarlo_los_reinicia() {
        let db = at("2026-12-20T15:00:00Z");
        issue(&db, "10/11/2026", "E001-1", "10,000.00");
        assert_eq!(pending_reminders(&db).unwrap(), []);
        set_ruc(&db, MY_RUC).unwrap();
        mark_reminded(&db, &pending_reminders(&db).unwrap()[0]).unwrap();
        assert_eq!(pending_reminders(&db).unwrap(), []);
        set_ruc(&db, "10123456782").unwrap();
        assert_eq!(pending_reminders(&db).unwrap().len(), 1);
    }
}
