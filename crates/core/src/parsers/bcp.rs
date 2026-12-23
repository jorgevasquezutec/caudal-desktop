//! Notificaciones del BCP. Todas comparten remitente y diseño: una etiqueta con
//! el monto, "Fecha y hora" y, según el caso, con quién fue.

use super::email_text::{body_lines, label_value, parse_amount};
use super::spanish_dates::parse_long;
use super::{re, EmailParser, ParsedMovement, RawEmail};
use crate::models::MovementKind::{self, Expense, Income};

pub(super) const DOMAIN: &str = "notificacionesbcp.com.pe";

fn read(
    email: &RawEmail,
    kind: MovementKind,
    amount_labels: &[&str],
    counterparty: impl FnOnce(&[String]) -> Option<String>,
) -> Option<ParsedMovement> {
    let lines = body_lines(&email.body);
    let (amount, currency) = parse_amount(amount_labels.iter().find_map(|l| label_value(&lines, l))?)?;
    Some(ParsedMovement {
        kind,
        amount,
        currency,
        occurred_at: parse_long(label_value(&lines, "Fecha y hora")?)?,
        counterparty: counterparty(&lines),
        provider: "BCP".into(),
    })
}

fn value(lines: &[String], label: &str) -> Option<String> {
    label_value(lines, label).map(str::to_owned)
}

/// "Realizaste un consumo con tu Tarjeta de Débito/Crédito BCP". Los de 2023
/// rotulan el monto solo como "Monto".
pub(super) const DEBITO: EmailParser = EmailParser {
    name: "bcp-debito",
    domain: DOMAIN,
    matches: |e| re!("(?i)consumo").is_match(&e.subject),
    parse: |e| read(e, Expense, &["Total del consumo", "Monto"], |l| value(l, "Empresa")),
};

/// Retiro en cajero o en agente. Se exige "realizaste un retiro" para no tomar el
/// correo que solo anuncia un código de retiro sin tarjeta.
pub(super) const RETIRO: EmailParser = EmailParser {
    name: "bcp-retiro",
    domain: DOMAIN,
    matches: |e| re!("(?i)realizaste un retiro").is_match(&e.subject),
    parse: |e| {
        let place = if re!("(?i)agente bcp").is_match(&e.subject) { "agente" } else { "cajero" };
        read(e, Expense, &["Total retirado", "Monto retirado"], |_| Some(format!("Retiro en {place} BCP")))
    },
};

/// Dinero que vuelve a la cuenta (una retención anulada, un reembolso).
pub(super) const DEVOLUCION: EmailParser = EmailParser {
    name: "bcp-devolucion",
    domain: DOMAIN,
    matches: |e| re!("(?i)devoluci").is_match(&e.subject),
    parse: |e| read(e, Income, &["Total devuelto"], |l| value(l, "Nombre del Comercio")),
};

pub(super) const DEPOSITO: EmailParser = EmailParser {
    name: "bcp-deposito",
    domain: DOMAIN,
    matches: |e| re!("(?i)recibiste un dep[oó]sito en tu cuenta").is_match(&e.subject),
    parse: |e| read(e, Income, &["Total abonado"], |_| Some("Depósito en cajero BCP".into())),
};

/// El texto "entre mis cuentas" hace que la detección de transferencias propias
/// la deje fuera de los totales.
pub(super) const TRANSFERENCIA: EmailParser = EmailParser {
    name: "bcp-transferencia",
    domain: DOMAIN,
    matches: |e| re!("(?i)constancia de transferencia (?:a terceros|entre mis cuentas)").is_match(&e.subject),
    parse: |e| {
        let own = re!("(?i)entre mis cuentas").is_match(&e.subject);
        read(e, Expense, &["Monto transferido"], |l| {
            if own {
                Some("Transferencia entre mis cuentas BCP".into())
            } else {
                value(l, "Enviado a").or_else(|| Some("Transferencia BCP".into()))
            }
        })
    },
};

/// Un Yape recibido. Se reconoce por el cuerpo: el asunto llega a veces con las
/// tildes codificadas (RFC 2047) y no distingue recibir de enviar.
pub(super) const YAPEO_RECEPCION: EmailParser = EmailParser {
    name: "bcp-yapeo-recepcion",
    domain: DOMAIN,
    matches: |e| re!("(?i)recibiste un yapeo").is_match(&body_lines(&e.body).join(" ")),
    parse: |e| read(e, Income, &["Monto recibido"], |l| value(l, "Enviado por")),
};
