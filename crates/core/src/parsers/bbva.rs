//! "Constancia de operación transferencia PLIN" de BBVA. El monto y el
//! destinatario vienen juntos en una frase: "Plineaste S/ 7.50 a Ana Torres".
//! BBVA no avisa cuando entra dinero, así que solo produce gastos.

use super::email_text::{body_lines, label_value, parse_amount};
use super::spanish_dates::parse_comma;
use super::{re, EmailParser, ParsedMovement, RawEmail};
use crate::models::MovementKind;

pub(super) const PLIN: EmailParser = EmailParser {
    name: "bbva-plin",
    domain: "bbva.com.pe",
    matches: |e| re!("(?i)constancia de operaci[oó]n transferencia plin").is_match(&e.subject),
    parse,
};

fn parse(email: &RawEmail) -> Option<ParsedMovement> {
    let lines = body_lines(&email.body);
    let headline = lines.iter().find_map(|l| re!(r"(?i)^plineaste\s+(.+?)\s+a\s+(.+)$").captures(l))?;
    let (amount, currency) = parse_amount(&headline[1])?;
    Some(ParsedMovement {
        kind: MovementKind::Expense,
        amount,
        currency,
        counterparty: Some(headline[2].to_owned()),
        occurred_at: parse_comma(label_value(&lines, "Fecha y hora")?)?,
        provider: "BBVA".into(),
    })
}
