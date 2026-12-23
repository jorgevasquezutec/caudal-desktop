//! "Notificación de Operaciones CMR": consumo con la tarjeta de Banco Falabella.
//! Los datos son líneas "Etiqueta: valor" dentro de un solo párrafo.

use super::email_text::{body_lines, inline_value, parse_amount};
use super::spanish_dates::parse_dashed;
use super::{re, EmailParser, ParsedMovement, RawEmail};
use crate::models::MovementKind;

pub(super) const CONSUMO: EmailParser = EmailParser {
    name: "cmr-consumo",
    domain: "bancofalabella.com",
    matches: |e| re!("(?i)operaciones cmr").is_match(&e.subject),
    parse,
};

fn parse(email: &RawEmail) -> Option<ParsedMovement> {
    let lines = body_lines(&email.body);
    let (amount, currency) = parse_amount(&inline_value(&lines, "Monto")?)?;
    Some(ParsedMovement {
        kind: MovementKind::Expense,
        amount,
        currency,
        counterparty: inline_value(&lines, "Comercio").filter(|c| !c.is_empty()),
        occurred_at: parse_dashed(&inline_value(&lines, "Fecha")?, &inline_value(&lines, "Hora")?)?,
        provider: "CMR".into(),
    })
}
