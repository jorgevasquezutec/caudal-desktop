//! Lee los pagos de 4ta categoría que el usuario copia de la consulta de
//! declaraciones y pagos de SUNAT, como texto o como HTML. Sin efectos.
//!
//! Las columnas se buscan por su encabezado porque SUNAT tiene varias consultas
//! con distinto orden. No se ha probado con una copia real: ante la duda sale un
//! aviso, nunca un pago inventado.

use crate::dates::{parse_date, Period};
use crate::money::Cents;
use crate::services::rhe_table::{collapse, html_rows, parse_amount, parse_day};
use crate::text::fold;
use chrono::NaiveDate;
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::sync::LazyLock;

/// Renta de 4ta por cuenta propia. El 3042 son retenciones a otros.
const TRIBUTO: &str = "3041";
/// Declaración de trabajadores independientes.
const FORMULARIO: &str = "616";

static YEAR_FIRST: LazyLock<Regex> = LazyLock::new(|| Regex::new("^([0-9]{4})[-/]?([0-9]{2})$").expect("regex"));
static MONTH_FIRST: LazyLock<Regex> = LazyLock::new(|| Regex::new("^([0-9]{2})[-/]([0-9]{4})$").expect("regex"));

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SunatPayment {
    /// El mes de los ingresos, no el del pago.
    pub period: Period,
    pub amount: Cents,
    pub paid_on: NaiveDate,
    /// Número de orden o de constancia.
    pub reference: Option<String>,
    pub formulario: Option<String>,
    pub tributo: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize)]
pub struct PaymentTable {
    pub payments: Vec<SunatPayment>,
    /// Lo que no se pudo leer o no corresponde; nunca se guarda.
    pub warnings: Vec<String>,
}

struct Columns {
    period: usize,
    paid_on: usize,
    amount: usize,
    reference: Option<usize>,
    formulario: Option<usize>,
    tributo: Option<usize>,
}

/// `None` = la fila no es el encabezado.
fn columns(row: &[String]) -> Option<Columns> {
    let names: Vec<String> = row.iter().map(|c| fold(c)).collect();
    let find = |matches: &dyn Fn(&str) -> bool| names.iter().position(|n| matches(n));
    let money = |n: &str| !n.contains("fecha") && ["importe", "monto", "pagado"].iter().any(|w| n.contains(w));
    Some(Columns {
        period: find(&|n| n.contains("period"))?,
        paid_on: find(&|n| n.contains("fecha") && !n.contains("venc"))?,
        amount: find(&|n| money(n) && n.contains("pagad")).or_else(|| find(&money))?,
        reference: find(&|n| n.contains("orden") || n.contains("constancia")),
        formulario: find(&|n| n.contains("formulario")),
        tributo: find(&|n| n.contains("tributo")),
    })
}

fn parse_period(text: &str) -> Option<Period> {
    let (year, month) = if let Some(c) = YEAR_FIRST.captures(text) {
        (c[1].parse().ok()?, c[2].parse().ok()?)
    } else {
        let c = MONTH_FIRST.captures(text)?;
        (c[2].parse().ok()?, c[1].parse().ok()?)
    };
    // "202613" es la declaración anual, no un mes.
    Period::new(year, month)
}

/// La fecha, con o sin hora detrás.
fn parse_paid_on(text: &str) -> Option<NaiveDate> {
    let day = text.split_whitespace().next()?;
    parse_day(day).or_else(|| parse_date(day))
}

fn is_fourth_category(tributo: Option<&str>, formulario: Option<&str>) -> bool {
    match tributo {
        Some(t) => t.contains(TRIBUTO) || fold(t).contains("cuenta propia"),
        None => formulario.is_some_and(|f| f.contains(FORMULARIO)),
    }
}

pub fn parse_payments(content: &str) -> PaymentTable {
    let rows = html_rows(content).unwrap_or_else(|| {
        content.lines().map(|l| l.split('\t').map(collapse).collect::<Vec<_>>()).collect()
    });
    let mut out = PaymentTable::default();
    let mut header: Option<Columns> = None;
    let (mut others, mut orphans) = (0, 0);
    for row in &rows {
        if let Some(found) = columns(row) {
            header = Some(found);
            continue;
        }
        let Some(at) = &header else {
            // Un período y una fecha juntos son un pago sin su encabezado.
            let looks_like_one = row.iter().any(|c| parse_period(c).is_some()) && row.iter().any(|c| parse_paid_on(c).is_some());
            orphans += usize::from(looks_like_one);
            continue;
        };
        let text = |i: usize| row.get(i).map(String::as_str).filter(|c| !c.is_empty() && *c != "-");
        let optional = |i: Option<usize>| i.and_then(text);
        let period = text(at.period).and_then(parse_period);
        let paid_on = text(at.paid_on).and_then(parse_paid_on);
        if period.is_none() && paid_on.is_none() {
            continue; // Totales, paginador y demás.
        }
        let (formulario, tributo) = (optional(at.formulario), optional(at.tributo));
        if !is_fourth_category(tributo, formulario) {
            others += 1;
            continue;
        }
        let amount = text(at.amount).map(|t| t.trim_start_matches("S/").trim_start_matches('.')).and_then(parse_amount);
        let (Some(period), Some(paid_on), Some(amount)) = (period, paid_on, amount) else {
            out.warnings.push(format!("No pude leer este pago: {}", row.join(" · ")));
            continue;
        };
        if !amount.is_positive() {
            out.warnings.push(format!("{}: figura con importe {amount} y no se guardó", period.label()));
            continue;
        }
        out.payments.push(SunatPayment {
            period,
            amount,
            paid_on,
            reference: optional(at.reference).map(str::to_owned),
            formulario: formulario.map(str::to_owned),
            tributo: tributo.map(str::to_owned),
        });
    }
    if orphans > 0 {
        out.warnings.push("Faltan los encabezados de la tabla: cópiala completa, desde la fila de títulos".into());
    }
    if others > 0 {
        let what = if others == 1 { "1 pago de otro tributo no se guardó" } else { &format!("{others} pagos de otros tributos no se guardaron") };
        out.warnings.push(format!("{what}: aquí solo va la renta de 4ta por cuenta propia"));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const HEADER: &str = "Período\tFormulario\tNro. Orden\tFecha de vencimiento\tFecha de pago\tTributo\tImporte pagado";

    fn table(rows: &[&str]) -> PaymentTable {
        parse_payments(&format!("Consulta de pagos\n{HEADER}\n{}", rows.join("\n")))
    }
    fn payment(period: &str, amount: i64, paid_on: &str, reference: &str) -> SunatPayment {
        SunatPayment {
            period: Period::parse(period).unwrap(),
            amount: Cents(amount),
            paid_on: parse_date(paid_on).unwrap(),
            reference: Some(reference.into()),
            formulario: Some("0616".into()),
            tributo: Some("3041".into()),
        }
    }

    #[test]
    fn lee_los_pagos_por_sus_encabezados() {
        let expected = [payment("2026-10", 101_350, "2026-11-18", "1000001"), payment("2026-11", 80_000, "2026-12-21", "1000002")];
        let t = table(&[
            "2026-10\t0616\t1000001\t18/11/2026\t18/11/2026\t3041\t1,013.50",
            "202611\t0616\t1000002\t21/12/2026\t2026-12-21 10:30\t3041\tS/ 800.00",
            "Total\t\t\t\t\t\t1,813.50",
        ]);
        assert_eq!((t.payments.as_slice(), t.warnings.as_slice()), (&expected[..], &[][..]));

        // Otro orden de columnas, en HTML.
        let html = "<table><tr><th>N&uacute;mero de constancia</th><th>Fecha de presentaci&oacute;n</th><th>Periodo tributario</th>
            <th>Formulario</th><th>Tributo</th><th>Monto</th></tr>
            <tr><td>1000001</td><td>18/11/2026</td><td>10/2026</td><td>0616</td><td>3041</td><td>1,013.50</td></tr></table>";
        assert_eq!(parse_payments(html).payments, expected[..1]);
    }

    #[test]
    fn solo_toma_la_renta_de_cuarta_por_cuenta_propia() {
        let t = table(&[
            "2026-10\t0621\t1\t18/11/2026\t18/11/2026\t1011 IGV\t500.00",
            "2026-10\t0617\t2\t18/11/2026\t18/11/2026\t3042\t90.00",
            "2026-10\t1663\t3\t18/11/2026\t18/11/2026\tRenta 4ta - Cuenta propia\t70.00",
            "2026-10\t0616\t4\t18/11/2026\t18/11/2026\t\t60.00",
        ]);
        assert_eq!(t.payments.iter().map(|p| p.amount.0).collect::<Vec<_>>(), [7_000, 6_000]);
        assert_eq!(t.warnings, ["2 pagos de otros tributos no se guardaron: aquí solo va la renta de 4ta por cuenta propia"]);
    }

    #[test]
    fn avisa_en_vez_de_adivinar() {
        let t = table(&[
            "2026-10\t0616\t1\t18/11/2026\t18/11/2026\t3041\tmil soles",
            "202613\t0616\t2\t18/11/2026\t18/11/2026\t3041\t100.00",
            "2026-09\t0616\t3\t18/11/2026\t18/11/2026\t3041\t0.00",
        ]);
        assert!(t.payments.is_empty());
        assert_eq!(t.warnings.len(), 3);
        assert!(t.warnings[0].starts_with("No pude leer este pago: 2026-10") && t.warnings[1].contains("202613"), "{t:?}");
        assert_eq!(t.warnings[2], "Septiembre 2026: figura con importe 0.00 y no se guardó");

        let t = parse_payments("2026-10\t0616\t1\t18/11/2026\t3041\t100.00");
        assert!(t.payments.is_empty() && t.warnings[0].starts_with("Faltan los encabezados"), "{t:?}");
    }

    #[test]
    fn otra_cosa_no_da_pagos() {
        for text in ["", "hola", HEADER, "<table><tr><td>x</td></tr></table>"] {
            assert_eq!(parse_payments(text), PaymentTable::default(), "{text}");
        }
    }
}
