//! "Notificación de Transacción" de Diners Club Perú.
//!
//! Se reconoce por el cuerpo porque todos llegan con el asunto "Estimado Socio:".
//! El remitente hermano dinersclub.com.pe avisa por segunda vez el mismo pago:
//! no se registra a propósito, porque duplicaría cada uno.

use super::email_text::{body_lines, cents, collapse_spaces};
use super::spanish_dates::number;
use super::{re, EmailParser, ParsedMovement, RawEmail};
use crate::dates::{lima_instant, lima_noon};
use crate::models::MovementKind;
use crate::money::Currency;
use chrono::{Duration, NaiveDate};
use regex::Captures;

pub(super) const TRANSACCION: EmailParser = EmailParser {
    name: "diners-club",
    domain: "dinersenlinea.pe",
    matches: |e| re!("(?i)notificaci[oó]n de transacci[oó]n").is_match(&e.body),
    parse,
};

fn date(c: &Captures) -> Option<NaiveDate> {
    NaiveDate::from_ymd_opt(c[3].parse().ok()?, number(c, 2)?, number(c, 1)?)
}

/// Diners escribe los dólares con "$" a secas.
fn currency(symbol: &str) -> Currency {
    if symbol.eq_ignore_ascii_case("S/") {
        Currency::Pen
    } else {
        Currency::Usd
    }
}

/// El comercio es un campo de ancho fijo de la red de tarjetas, con relleno, ciudad
/// y país al final ("...REST LI   PE"). Solo se recorta Lima; otra ciudad se deja.
fn clean_merchant(raw: &str) -> Option<String> {
    let name = collapse_spaces(raw);
    let name = re!(r"(?:(?: QPS)? LIM?)?(?: PE)?$").replace(&name, "");
    let name = name.trim();
    (!name.is_empty()).then(|| name.to_owned())
}

fn parse(email: &RawEmail) -> Option<ParsedMovement> {
    // Una sola frase partida en varias líneas: se vuelve a unir.
    let text = body_lines(&email.body).join(" ");

    let consumo = re!(
        r"(?is)realiz[oó]\s+un\s+consumo\s+el\s+([0-9]{2})/([0-9]{2})/([0-9]{4})\s+a\s+las\s+([0-9]{2}):([0-9]{2}):([0-9]{2})\s+horas\s+en\s+el\s+comercio\s+(.+?)\s+por\s+un\s+importe\s+de\s+(S/|US\$|\$)\s*([0-9,]+\.[0-9]{2})"
    );
    if let Some(c) = consumo.captures(&text) {
        let seconds = c[6].parse().ok().filter(|s| *s < 60)?;
        return Some(ParsedMovement {
            kind: MovementKind::Expense,
            amount: cents(&c[9])?,
            currency: currency(&c[8]),
            counterparty: clean_merchant(&c[7]),
            occurred_at: lima_instant(date(&c)?, number(&c, 4)?, number(&c, 5)?)? + Duration::seconds(seconds),
            provider: "Diners".into(),
        });
    }

    // Pagar la tarjeta no es un ingreso, pero tampoco debe desaparecer: con este
    // texto la detección automática lo deja fuera de los totales.
    let pago = re!(
        r"(?is)hemos\s+recibido\s+un\s+pago\s+de\s+su\s+tarjeta\s+diners\s+club\s+el\s+([0-9]{2})/([0-9]{2})/([0-9]{4})\s+por\s+el\s+importe\s+de\s+(S/|US\$|\$)\s*([0-9,]+\.[0-9]{2})"
    );
    let c = pago.captures(&text)?;
    Some(ParsedMovement {
        kind: MovementKind::Income,
        amount: cents(&c[5])?,
        currency: currency(&c[4]),
        counterparty: Some("Pago de tarjeta Diners".into()),
        occurred_at: lima_noon(date(&c)?),
        provider: "Diners".into(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn limpia_el_relleno_de_la_red_de_tarjetas() {
        for (raw, clean) in [
            ("LA TRATTORIA PRUEBA REST LI\n   PE", "LA TRATTORIA PRUEBA REST"),
            ("TIENDA QPS LIM PE", "TIENDA"),
            ("TIENDA CUSCO PE", "TIENDA CUSCO"),
            ("TIENDA LIMA", "TIENDA LIMA"),
            ("TIENDA", "TIENDA"),
        ] {
            assert_eq!(clean_merchant(raw).as_deref(), Some(clean), "{raw}");
        }
        assert_eq!(clean_merchant("  "), None);
    }
}
