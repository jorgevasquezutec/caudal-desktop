//! Fechas tal como las escriben los bancos peruanos, en hora de Lima.
//!
//! Una fecha imposible (31 de febrero, 25:00) devuelve `None`: es mejor avisar
//! que un correo no se pudo leer que guardar el movimiento en otro día.

use super::re;
use crate::dates::{lima_instant, MONTHS};
use chrono::{DateTime, NaiveDate, Utc};
use regex::Captures;

/// "julio" -> 7. También "setiembre", como se escribe en Perú.
fn month_by_name(name: &str) -> Option<u32> {
    let name = name.to_lowercase();
    if name == "setiembre" {
        return Some(9);
    }
    (1..).zip(MONTHS).find(|(_, m)| *m == name).map(|(n, _)| n)
}

/// "Jul", "SET" o "sept" -> número de mes, por las tres primeras letras.
pub(super) fn month_by_abbrev(name: &str) -> Option<u32> {
    let abbrev: String = name.to_lowercase().chars().take(3).collect();
    if abbrev == "set" {
        return Some(9);
    }
    (1..).zip(MONTHS).find(|(_, m)| m[..3] == abbrev).map(|(n, _)| n)
}

pub(super) fn number(c: &Captures, group: usize) -> Option<u32> {
    c.get(group)?.as_str().parse().ok()
}

/// Arma el instante. BCP mezcla a veces la hora de 24 con AM/PM ("17:55 PM"),
/// por eso la hora se reduce a 12 antes de sumar la tarde.
fn instant(
    (day, month, year): (Option<u32>, Option<u32>, Option<u32>),
    (hour, minute): (Option<u32>, Option<u32>),
    meridiem: Option<&str>,
) -> Option<DateTime<Utc>> {
    let date = NaiveDate::from_ymd_opt(i32::try_from(year?).ok()?, month?, day?)?;
    let hour = match meridiem {
        None => hour?,
        Some(m) => hour? % 12 + if m.eq_ignore_ascii_case("PM") { 12 } else { 0 },
    };
    lima_instant(date, hour, minute?)
}

/// "13 de julio de 2026 - 11:41 PM", "17 de noviembre de 2023 11:48:13" o
/// "21/03/2024 - 11:01 AM" (BCP).
pub fn parse_long(text: &str) -> Option<DateTime<Utc>> {
    let long = re!(
        r"(?i)([0-9]{1,2})\s+de\s+(\p{L}+)\s+de\s+([0-9]{4})\s*-?\s*([0-9]{1,2}):([0-9]{2})(?::[0-9]{2})?\s*(AM|PM)?"
    );
    let numeric = re!(
        r"(?i)([0-9]{1,2})/([0-9]{1,2})/([0-9]{4})\s*-?\s*([0-9]{1,2}):([0-9]{2})(?::[0-9]{2})?\s*(AM|PM)?"
    );
    let (c, month) = match long.captures(text) {
        Some(c) => {
            let month = month_by_name(&c[2]);
            (c, month)
        }
        None => {
            let c = numeric.captures(text)?;
            let month = number(&c, 2);
            (c, month)
        }
    };
    let meridiem = c.get(6).map(|m| m.as_str());
    instant((number(&c, 1), month, number(&c, 3)), (number(&c, 4), number(&c, 5)), meridiem)
}

/// "18-julio-2026" y "19:39", en campos separados (CMR).
pub fn parse_dashed(date: &str, time: &str) -> Option<DateTime<Utc>> {
    let d = re!(r"([0-9]{1,2})-(\p{L}+)-([0-9]{4})").captures(date)?;
    let t = re!(r"([0-9]{1,2}):([0-9]{2})").captures(time)?;
    instant((number(&d, 1), month_by_name(&d[2]), number(&d, 3)), (number(&t, 1), number(&t, 2)), None)
}

/// "28 de noviembre, 2026 15:17" (BBVA).
pub fn parse_comma(text: &str) -> Option<DateTime<Utc>> {
    let c = re!(r"(?i)([0-9]{1,2})\s+de\s+(\p{L}+),?\s+(?:de\s+)?([0-9]{4})\s+([0-9]{1,2}):([0-9]{2})").captures(text)?;
    instant((number(&c, 1), month_by_name(&c[2]), number(&c, 3)), (number(&c, 4), number(&c, 5)), None)
}

/// "17 Jul 2026 07:58 PM" (Interbank).
pub fn parse_abbreviated(text: &str) -> Option<DateTime<Utc>> {
    let c = re!(r"(?i)([0-9]{1,2})\s+(\p{L}{3,4})\s+([0-9]{4})\s+([0-9]{1,2}):([0-9]{2})\s*(AM|PM)").captures(text)?;
    instant((number(&c, 1), month_by_abbrev(&c[2]), number(&c, 3)), (number(&c, 4), number(&c, 5)), Some(&c[6]))
}

/// "23/11/2026" y "06:00 PM" (consumo con tarjeta Interbank).
pub fn parse_slashed(date: &str, time: &str) -> Option<DateTime<Utc>> {
    let d = re!(r"([0-9]{1,2})/([0-9]{1,2})/([0-9]{4})").captures(date)?;
    let t = re!(r"(?i)([0-9]{1,2}):([0-9]{2})\s*(AM|PM)").captures(time)?;
    instant((number(&d, 1), number(&d, 2), number(&d, 3)), (number(&t, 1), number(&t, 2)), Some(&t[3]))
}

/// "29 may 2026" y "09:29", en 24 horas (pago a SUNAT por Interbank).
pub fn parse_abbreviated_24h(date: &str, time: &str) -> Option<DateTime<Utc>> {
    let d = re!(r"([0-9]{1,2})\s+(\p{L}{3,4})\.?\s+([0-9]{4})").captures(date)?;
    let t = re!(r"([0-9]{1,2}):([0-9]{2})").captures(time)?;
    instant((number(&d, 1), month_by_abbrev(&d[2]), number(&d, 3)), (number(&t, 1), number(&t, 2)), None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dates::to_iso;

    fn iso(dt: Option<DateTime<Utc>>) -> Option<String> {
        dt.map(to_iso)
    }
    fn some(s: &str) -> Option<String> {
        Some(s.to_owned())
    }

    #[test]
    fn lee_la_fecha_larga_del_bcp_en_hora_de_lima() {
        assert_eq!(iso(parse_long("13 de julio de 2026 - 11:41 PM")), some("2026-07-14T04:41:00.000Z"));
        assert_eq!(iso(parse_long("14 de Septiembre de 2026 - 01:00 PM")), some("2026-09-14T18:00:00.000Z"));
        assert_eq!(iso(parse_long("14 de setiembre de 2026 - 01:00 PM")), some("2026-09-14T18:00:00.000Z"));
    }

    #[test]
    fn las_doce_de_la_noche_y_del_dia() {
        assert_eq!(iso(parse_long("1 de enero de 2026 - 12:00 AM")), some("2026-01-01T05:00:00.000Z"));
        assert_eq!(iso(parse_long("1 de enero de 2026 - 12:00 PM")), some("2026-01-01T17:00:00.000Z"));
    }

    #[test]
    fn hora_de_24_sin_am_pm_y_con_segundos() {
        assert_eq!(iso(parse_long("17 de noviembre de 2023 11:48:13")), some("2023-11-17T16:48:00.000Z"));
    }

    #[test]
    fn hora_de_24_seguida_de_pm() {
        assert_eq!(iso(parse_long("17 de enero de 2025 - 17:55 PM")), some("2025-01-17T22:55:00.000Z"));
    }

    #[test]
    fn forma_numerica_del_bcp() {
        assert_eq!(iso(parse_long("21/03/2024 - 11:01 AM")), some("2024-03-21T16:01:00.000Z"));
        assert_eq!(iso(parse_long("21/03/2024 23:01")), some("2024-03-22T04:01:00.000Z"));
    }

    #[test]
    fn fecha_con_guiones_de_cmr() {
        assert_eq!(iso(parse_dashed("18-julio-2026", "19:39")), some("2026-07-19T00:39:00.000Z"));
        assert_eq!(parse_dashed("no es una fecha", "19:39"), None);
        assert_eq!(parse_dashed("18-julio-2026", "no es una hora"), None);
    }

    #[test]
    fn fecha_con_coma_de_bbva() {
        assert_eq!(iso(parse_comma("28 de noviembre, 2026 15:17")), some("2026-11-28T20:17:00.000Z"));
        assert_eq!(iso(parse_comma("31 de diciembre, 2026 21:05")), some("2027-01-01T02:05:00.000Z"));
        assert_eq!(parse_comma("no es una fecha"), None);
    }

    #[test]
    fn fecha_abreviada_de_interbank() {
        assert_eq!(iso(parse_abbreviated("17 Jul 2026 07:58 PM")), some("2026-07-18T00:58:00.000Z"));
        assert_eq!(iso(parse_abbreviated("17 Sept 2026 07:58 AM")), some("2026-09-17T12:58:00.000Z"));
        assert_eq!(iso(parse_abbreviated("17 Set 2026 07:58 AM")), some("2026-09-17T12:58:00.000Z"));
        assert_eq!(parse_abbreviated("no es una fecha"), None);
        assert_eq!(parse_abbreviated("17 Xyz 2026 07:58 PM"), None);
    }

    #[test]
    fn fecha_y_hora_en_campos_separados_de_interbank() {
        assert_eq!(iso(parse_slashed("23/11/2026", "06:00 PM")), some("2026-11-23T23:00:00.000Z"));
        assert_eq!(iso(parse_abbreviated_24h("29 may 2026", "09:29")), some("2026-05-29T14:29:00.000Z"));
        assert_eq!(iso(parse_abbreviated_24h("29 sept. 2026", "09:29")), some("2026-09-29T14:29:00.000Z"));
        assert_eq!(parse_slashed("23/11/2026", "18:00"), None);
    }

    #[test]
    fn una_fecha_imposible_no_se_corre_a_otro_dia() {
        assert_eq!(parse_long("31 de febrero de 2026 - 11:41 PM"), None);
        assert_eq!(parse_long("99/99/2026 - 11:41 PM"), None);
        assert_eq!(parse_comma("28 de noviembre, 2026 25:17"), None);
        assert_eq!(parse_dashed("18-julio-2026", "19:99"), None);
        assert_eq!(parse_long("no es una fecha"), None);
        assert_eq!(parse_long(""), None);
    }
}
