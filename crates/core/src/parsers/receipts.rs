//! Recibo de donación de la Iglesia Adventista (ACMS). Nunca crea un movimiento:
//! el dinero ya llega por la notificación del banco.
//!
//! El correo no trae montos; todo está en la primera página del PDF. Las demás son
//! el extracto anual, y leerlas multiplicaría lo donado. Se usa el texto crudo
//! porque `-layout` mezcla el recibo con la tabla "Historial" de al lado.

use super::email_text::cents;
use super::{first_pdf, is_from, re, ParsedReceipt, ParserDeps, RawEmail, ReceiptLine};
use crate::money::{Cents, Currency};
use chrono::NaiveDate;

pub(super) const NAME: &str = "acms-recibo-iglesia";
pub(super) const DOMAIN: &str = "acmsnet.org";

pub(super) fn matches(email: &RawEmail) -> bool {
    is_from(email, DOMAIN) && re!("(?i)recibo").is_match(&email.subject)
}

pub(super) fn read(email: &RawEmail, deps: &dyn ParserDeps) -> Result<ParsedReceipt, String> {
    let pdf = first_pdf(email).ok_or("El recibo no trae el PDF adjunto")?;
    parse(&deps.pdf_raw_first_page(&pdf.data)?)
}

fn parse(text: &str) -> Result<ParsedReceipt, String> {
    // Por si llega el PDF entero: el extracto anual no es este recibo.
    let text = re!("(?i)Extracto de Diezmante").split(text).next().unwrap_or(text);

    let number = re!(r"Recibo:\s*([A-Z]{2,5}[0-9]*)\s*-\s*([0-9]+)")
        .captures(text)
        .ok_or("No se encontró el número de recibo")?;
    let received_on = re!(r"Fecha:\s*([0-9]{1,2})/([0-9]{1,2})/([0-9]{4})")
        .captures(text)
        .and_then(|c| NaiveDate::from_ymd_opt(c[3].parse().ok()?, c[2].parse().ok()?, c[1].parse().ok()?))
        .ok_or("No se encontró la fecha del recibo")?;
    let (total, currency) = total(text).ok_or("No se encontró el total del recibo")?;

    let lines: Vec<ReceiptLine> = text.lines().filter_map(|l| concept(l.trim())).collect();
    if lines.is_empty() {
        return Err("No se encontraron conceptos en el recibo".into());
    }
    // Dinero atribuido al apartado equivocado es peor que un recibo sin leer.
    if lines.iter().map(|l| l.amount).sum::<Cents>() != total {
        return Err("Los conceptos del recibo no suman el total".into());
    }
    Ok(ParsedReceipt {
        issuer: "Iglesia Adventista del Séptimo Día".into(),
        receipt_number: format!("{}-{}", &number[1], &number[2]),
        received_on,
        currency,
        total,
        lines,
    })
}

/// "20.00 Total S/" o "Total S/ 20.00". Se exige la moneda porque el pie del
/// historial también dice "Total". El monto que va delante se busca primero en la
/// misma línea: si no, se tomaría por total el último concepto.
fn total(text: &str) -> Option<(Cents, Currency)> {
    let before = re!(r"([0-9]{1,3}(?:,[0-9]{3})+\.[0-9]{2}|[0-9]+\.[0-9]{2})[ \t]+Total[ \t]+(S/|US\$)");
    let after = re!(r"Total\s+(S/|US\$)\s*([0-9]{1,3}(?:,[0-9]{3})+\.[0-9]{2}|[0-9]+\.[0-9]{2})");
    let split = re!(r"([0-9]{1,3}(?:,[0-9]{3})+\.[0-9]{2}|[0-9]+\.[0-9]{2})\s+Total\s+(S/|US\$)");
    let (amount, in_soles) = before
        .captures(text)
        .map(|c| (cents(&c[1]), c[2] == *"S/"))
        .or_else(|| after.captures(text).map(|c| (cents(&c[2]), c[1] == *"S/")))
        .or_else(|| split.captures(text).map(|c| (cents(&c[1]), c[2] == *"S/")))?;
    let currency = if in_soles { Currency::Pen } else { Currency::Usd };
    Some((amount.filter(|a| a.is_positive())?, currency))
}

/// "Diezmo 1 100.00" o, como en el extracto, "1 Diezmo 100.00".
fn concept(line: &str) -> Option<ReceiptLine> {
    if re!(r"(?i)^Total(?-u:\b)").is_match(line) {
        return None;
    }
    let concept_first = re!(
        r"^([A-Za-zÁÉÍÓÚÜÑáéíóúüñ][A-Za-zÁÉÍÓÚÜÑáéíóúüñ /.\-]*?)\s+[0-9]{1,3}\s+([0-9]{1,3}(?:,[0-9]{3})+\.[0-9]{2}|[0-9]+\.[0-9]{2})$"
    );
    let code_first = re!(
        r"^[0-9]{1,3}\s+([A-Za-zÁÉÍÓÚÜÑáéíóúüñ][A-Za-zÁÉÍÓÚÜÑáéíóúüñ /.\-]*?)\s+([0-9]{1,3}(?:,[0-9]{3})+\.[0-9]{2}|[0-9]+\.[0-9]{2})$"
    );
    let c = concept_first.captures(line).or_else(|| code_first.captures(line))?;
    Some(ReceiptLine { concept: c[1].trim().to_owned(), amount: cents(&c[2])? })
}

#[cfg(test)]
mod tests {
    use super::*;

    const PAGE1: &str = include_str!("../../tests/fixtures/acms-recibo-page1.txt");

    fn lines(r: &ParsedReceipt) -> Vec<(&str, i64)> {
        r.lines.iter().map(|l| (l.concept.as_str(), l.amount.0)).collect()
    }

    #[test]
    fn lee_numero_fecha_total_y_concepto_sin_mirar_el_historial() {
        let r = parse(PAGE1).unwrap();
        assert_eq!(r.issuer, "Iglesia Adventista del Séptimo Día");
        assert_eq!(r.receipt_number, "APC100-1234");
        assert_eq!(r.received_on.to_string(), "2026-10-10");
        assert_eq!((r.total, r.currency), (Cents(2_000), Currency::Pen));
        assert_eq!(lines(&r), [("Ofrendas Voluntárias/Pacto", 2_000)]);
    }

    #[test]
    fn varios_conceptos_con_separador_de_miles() {
        let r = parse(
            "Diezmo 1 1,450.50\nOfrendas Voluntárias/Pacto 19 50.00\n1,500.50 Total S/\nRecibo: APC100 - 77\nFecha: 3/11/2026",
        )
        .unwrap();
        assert_eq!(r.total, Cents(150_050));
        assert_eq!(r.received_on.to_string(), "2026-11-03");
        assert_eq!(lines(&r), [("Diezmo", 145_050), ("Ofrendas Voluntárias/Pacto", 5_000)]);
    }

    #[test]
    fn acepta_el_codigo_delante_y_el_total_despues() {
        let r = parse(
            "1 Diezmo 151.00\n19 Ofrenda 50.00\nTotal S/ 201.00\nRecibo: APC100 - 5\nFecha: 10/10/2026",
        )
        .unwrap();
        assert_eq!(r.total, Cents(20_100));
        assert_eq!(lines(&r), [("Diezmo", 15_100), ("Ofrenda", 5_000)]);
    }

    #[test]
    fn acepta_el_total_partido_en_dos_lineas() {
        assert_eq!(parse(&PAGE1.replace("20.00 Total S/", "20.00\nTotal S/")).unwrap().total, Cents(2_000));
    }

    #[test]
    fn no_cuenta_el_extracto_anual() {
        let text = format!("{PAGE1}\nExtracto de Diezmante y Ofrendante\n1 Diezmo 999.00\n");
        assert_eq!(parse(&text).unwrap().total, Cents(2_000));
    }

    #[test]
    fn rechaza_conceptos_que_no_suman_el_total() {
        let err = parse("Diezmo 1 100.00\n150.00 Total S/\nRecibo: APC100 - 5\nFecha: 10/10/2026").unwrap_err();
        assert!(err.contains("no suman"), "{err}");
    }

    #[test]
    fn dice_que_falta() {
        assert!(parse("nada").unwrap_err().contains("número"));
        assert!(parse("Recibo: APC1 - 2").unwrap_err().contains("fecha"));
        assert!(parse("Recibo: APC1 - 2\nFecha: 31/2/2026").unwrap_err().contains("fecha"));
        assert!(parse("Recibo: APC1 - 2\nFecha: 1/1/2026").unwrap_err().contains("total"));
        assert!(parse("Recibo: APC1 - 2\nFecha: 1/1/2026\n5.00 Total S/").unwrap_err().contains("conceptos"));
    }
}
