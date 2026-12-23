//! Calendario de Lima. Perú no usa horario de verano: siempre es UTC-5.
//!
//! Los instantes se guardan en UTC como texto ISO de ancho fijo, así el orden
//! alfabético en SQLite coincide con el cronológico.

use chrono::{DateTime, Datelike, Duration, NaiveDate, TimeZone, Utc};
use serde::{de, Deserialize, Deserializer, Serialize, Serializer};
use std::fmt;

pub const LIMA_OFFSET_HOURS: i64 = 5;

pub const MONTHS: [&str; 12] = [
    "enero", "febrero", "marzo", "abril", "mayo", "junio", "julio", "agosto", "septiembre", "octubre",
    "noviembre", "diciembre",
];

/// "2026-07-14T04:41:00.000Z"
pub fn to_iso(dt: DateTime<Utc>) -> String {
    dt.format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string()
}

pub fn from_iso(s: &str) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(s).ok().map(|d| d.with_timezone(&Utc))
}

/// Instante UTC de una hora de pared en Lima.
pub fn lima_instant(date: NaiveDate, hour: u32, minute: u32) -> Option<DateTime<Utc>> {
    let wall = date.and_hms_opt(hour, minute, 0)?;
    Some(Utc.from_utc_datetime(&wall) + Duration::hours(LIMA_OFFSET_HOURS))
}

/// Mediodía de Lima: así un movimiento sin hora nunca cambia de día.
pub fn lima_noon(date: NaiveDate) -> DateTime<Utc> {
    lima_instant(date, 12, 0).expect("el mediodía siempre existe")
}

/// El último instante de un día en Lima.
pub fn date_end(date: NaiveDate) -> DateTime<Utc> {
    lima_noon(date) + Duration::hours(12) - Duration::milliseconds(1)
}

/// Hora de Lima "HH:MM"; `None` si solo se conoce la fecha (anclada a mediodía).
pub fn lima_time(dt: DateTime<Utc>) -> Option<String> {
    (dt != lima_noon(lima_date(dt))).then(|| (dt - Duration::hours(LIMA_OFFSET_HOURS)).format("%H:%M").to_string())
}
pub fn lima_date(dt: DateTime<Utc>) -> NaiveDate {
    (dt - Duration::hours(LIMA_OFFSET_HOURS)).date_naive()
}

/// "YYYY-MM-DD" estricto.
pub fn parse_date(s: &str) -> Option<NaiveDate> {
    let s = s.trim();
    if s.len() != 10 {
        return None;
    }
    NaiveDate::parse_from_str(s, "%Y-%m-%d").ok()
}

/// "14 jul 2026"
pub fn short_date(d: NaiveDate) -> String {
    format!("{} {} {}", d.day(), &MONTHS[d.month0() as usize][..3], d.year())
}

/// "14 jul"; con el año solo si no es el actual.
pub fn day_month(d: NaiveDate, today: NaiveDate) -> String {
    if d.year() == today.year() {
        format!("{} {}", d.day(), Period::of_date(d).abbrev())
    } else {
        short_date(d)
    }
}

/// "Hoy", "Ayer" o "14 jul 2026".
pub fn relative_date(d: NaiveDate, today: NaiveDate) -> String {
    match (today - d).num_days() {
        0 => "Hoy".into(),
        1 => "Ayer".into(),
        -1 => "Mañana".into(),
        _ => short_date(d),
    }
}

/// Mes calendario de Lima, "YYYY-MM".
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Period {
    pub year: i32,
    /// 1 = enero.
    pub month: u32,
}

impl Period {
    pub fn new(year: i32, month: u32) -> Option<Self> {
        ((1..=12).contains(&month) && (1900..=2200).contains(&year)).then_some(Self { year, month })
    }
    pub fn parse(s: &str) -> Option<Self> {
        let (y, m) = s.trim().split_once('-')?;
        if y.len() != 4 || m.len() != 2 {
            return None;
        }
        Self::new(y.parse().ok()?, m.parse().ok()?)
    }
    pub fn of(dt: DateTime<Utc>) -> Self {
        Self::of_date(lima_date(dt))
    }
    pub fn of_date(d: NaiveDate) -> Self {
        Self { year: d.year(), month: d.month() }
    }
    pub fn shift(self, months: i32) -> Self {
        let n = self.year * 12 + self.month as i32 - 1 + months;
        Self { year: n.div_euclid(12), month: n.rem_euclid(12) as u32 + 1 }
    }
    pub fn first_day(self) -> NaiveDate {
        NaiveDate::from_ymd_opt(self.year, self.month, 1).expect("período válido")
    }
    pub fn last_day(self) -> NaiveDate {
        self.shift(1).first_day().pred_opt().expect("período válido")
    }
    pub fn days(self) -> u32 {
        self.last_day().day()
    }
    /// El día pedido, recortado al largo del mes (31 en febrero -> 28 o 29).
    pub fn day_clamped(self, day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(self.year, self.month, day.clamp(1, self.days())).expect("día válido")
    }
    /// Primer y último instante del mes en Lima, ambos inclusive.
    pub fn range(self) -> (DateTime<Utc>, DateTime<Utc>) {
        let start = lima_instant(self.first_day(), 0, 0).expect("período válido");
        let end = lima_instant(self.shift(1).first_day(), 0, 0).expect("período válido");
        (start, end - Duration::milliseconds(1))
    }
    /// Todos los meses entre ambos, inclusive; vacío si están invertidos.
    pub fn through(self, end: Period) -> Vec<Period> {
        std::iter::successors(Some(self), |p| Some(p.shift(1))).take_while(|p| *p <= end).collect()
    }
    /// "Julio 2026"
    pub fn label(self) -> String {
        let name = MONTHS[self.month as usize - 1];
        format!("{}{} {}", name[..1].to_uppercase(), &name[1..], self.year)
    }
    /// "jul"
    pub fn abbrev(self) -> &'static str {
        &MONTHS[self.month as usize - 1][..3]
    }
}

impl fmt::Display for Period {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:04}-{:02}", self.year, self.month)
    }
}
impl schemars::JsonSchema for Period {
    fn inline_schema() -> bool {
        true
    }
    fn schema_name() -> std::borrow::Cow<'static, str> {
        "Period".into()
    }
    fn json_schema(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
        schemars::json_schema!({"type": "string", "pattern": "^\\d{4}-\\d{2}$"})
    }
}
impl Serialize for Period {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.collect_str(self)
    }
}
impl<'de> Deserialize<'de> for Period {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        Self::parse(&s).ok_or_else(|| de::Error::custom("período inválido, se espera AAAA-MM"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(s: &str) -> NaiveDate {
        parse_date(s).unwrap()
    }

    #[test]
    fn la_noche_de_lima_sigue_siendo_el_mismo_dia() {
        let noche = from_iso("2026-08-01T03:30:00.000Z").unwrap();
        assert_eq!(lima_date(noche), d("2026-07-31"));
        assert_eq!(Period::of(noche).to_string(), "2026-07");
    }

    #[test]
    fn el_rango_del_mes_va_de_medianoche_a_medianoche_en_lima() {
        let (a, b) = Period::parse("2026-02").unwrap().range();
        assert_eq!(to_iso(a), "2026-02-01T05:00:00.000Z");
        assert_eq!(to_iso(b), "2026-03-01T04:59:59.999Z");
    }

    #[test]
    fn el_dia_corto_lleva_el_anio_solo_si_es_otro() {
        assert_eq!(day_month(d("2026-07-04"), d("2026-12-01")), "4 jul");
        assert_eq!(day_month(d("2025-07-04"), d("2026-12-01")), "4 jul 2025");
    }

    #[test]
    fn mueve_y_enumera_meses() {
        let p = Period::parse("2026-01").unwrap();
        assert_eq!(p.shift(-1).to_string(), "2025-12");
        assert_eq!(p.shift(-13).to_string(), "2024-12");
        let v: Vec<_> = Period::parse("2025-11").unwrap().through(p).iter().map(|p| p.to_string()).collect();
        assert_eq!(v, ["2025-11", "2025-12", "2026-01"]);
        assert!(p.through(p.shift(-1)).is_empty());
    }

    #[test]
    fn recorta_el_dia_de_pago() {
        assert_eq!(Period::parse("2026-02").unwrap().day_clamped(31), d("2026-02-28"));
        assert_eq!(Period::parse("2028-02").unwrap().day_clamped(31), d("2028-02-29"));
    }

    #[test]
    fn rechaza_fechas_imposibles() {
        assert!(parse_date("2026-02-31").is_none());
        assert!(parse_date("2026-2-3").is_none());
        assert!(Period::parse("2026-13").is_none());
        assert!(Period::parse("2026-1").is_none());
    }

    #[test]
    fn etiquetas() {
        assert_eq!(Period::parse("2026-07").unwrap().label(), "Julio 2026");
        assert_eq!(short_date(d("2026-07-04")), "4 jul 2026");
        assert_eq!(relative_date(d("2026-07-03"), d("2026-07-04")), "Ayer");
    }
}
