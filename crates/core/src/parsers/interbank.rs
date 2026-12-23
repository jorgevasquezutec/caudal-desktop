//! Constancias y avisos de Interbank.
//!
//! El banco cambió de diseño varias veces para los mismos datos, por eso la
//! lectura es tolerante: la etiqueta puede llevar dos puntos o no, y el valor
//! puede venir partido en dos líneas ("S/" y "10.00"; "30 Abr 2026" y "08:27 AM").

use super::email_text::{body_lines, collapse_spaces, inline_value, is_label, label_index, label_value, parse_loose_amount};
use super::spanish_dates::{parse_abbreviated, parse_abbreviated_24h, parse_slashed};
use super::{re, EmailParser, ParsedMovement, RawEmail};
use crate::models::MovementKind;
use crate::money::{Cents, Currency};
use chrono::{DateTime, Utc};
use regex::Captures;

const DOMAIN: &str = "netinterbank.com.pe";

fn expense(
    (amount, currency): (Cents, Currency),
    counterparty: Option<String>,
    occurred_at: DateTime<Utc>,
) -> ParsedMovement {
    ParsedMovement {
        kind: MovementKind::Expense,
        amount,
        currency,
        counterparty: counterparty.filter(|c| !c.is_empty()),
        occurred_at,
        provider: "Interbank".into(),
    }
}

/// El monto que sigue a la etiqueta, en una línea o partido en dos.
fn amount_after(lines: &[String], label: &str) -> Option<(Cents, Currency)> {
    let i = label_index(lines, label)?;
    let first = lines.get(i + 1)?;
    parse_loose_amount(first).or_else(|| parse_loose_amount(&format!("{first} {}", lines.get(i + 2)?)))
}

/// La primera fecha "17 Jul 2026 07:58 PM" del cuerpo, en una línea o en dos.
fn find_date(lines: &[String]) -> Option<DateTime<Utc>> {
    lines.iter().enumerate().filter(|(_, l)| l.chars().count() <= 60).find_map(|(i, line)| {
        parse_abbreviated(line).or_else(|| {
            let time = lines.get(i + 1)?;
            let only_date = re!(r"^[0-9]{1,2}\s+\p{L}{3,4}\s+[0-9]{4}$").is_match(line);
            only_date.then(|| parse_abbreviated(&format!("{line} {time}"))).flatten()
        })
    })
}

/// Quita el número de cuenta pegado al nombre ("Ana Torres0020000..." -> "Ana Torres").
fn strip_account(name: &str) -> &str {
    let bare = name.trim_end_matches(|c: char| c.is_ascii_digit());
    if name.len() - bare.len() >= 8 {
        bare.trim()
    } else {
        name.trim()
    }
}

// Plin ------------------------------------------------------------------------

fn parse_plin(email: &RawEmail) -> Option<ParsedMovement> {
    let lines = body_lines(&email.body);
    let amount = amount_after(&lines, "Moneda y monto").or_else(|| amount_after(&lines, "Monto y moneda"))?;
    let recipient = label_value(&lines, "Destinatario").map(|r| strip_account(r).to_owned());
    Some(expense(amount, recipient, find_date(&lines)?))
}

/// Qué constancia de Plin anuncia el asunto: `Some(true)` si se pagó con tarjeta de crédito.
fn plin_with_card(subject: &str) -> Option<bool> {
    let c = re!(r"(?i)constancia de pago (?:en )?plin(\s*tc)?").captures(subject)?;
    Some(c.get(1).is_some())
}

pub(super) const PLIN: EmailParser = EmailParser {
    name: "interbank-plin",
    domain: DOMAIN,
    matches: |e| plin_with_card(&e.subject) == Some(false),
    parse: parse_plin,
};

/// El mismo Plin pagado con tarjeta de crédito. No se cuenta doble: el pago
/// mensual de la tarjeta queda fuera de los totales.
pub(super) const PLIN_TC: EmailParser = EmailParser {
    name: "interbank-plin-tc",
    domain: DOMAIN,
    matches: |e| plin_with_card(&e.subject) == Some(true),
    parse: parse_plin,
};

// Transferencias --------------------------------------------------------------

/// Dinero que sale de una cuenta Interbank; las recibidas no generan este correo.
/// Los diseños más viejos no imprimen fecha: se usa la de llegada al buzón.
pub(super) const TRANSFERENCIA: EmailParser = EmailParser {
    name: "interbank-transferencia",
    domain: DOMAIN,
    matches: |e| re!(r"(?i)^\s*constancia de transferencia\s*$").is_match(&e.subject),
    parse: |e| {
        let lines = body_lines(&e.body);
        // "Monto Total" incluye la comisión: es lo que de verdad salió de la cuenta. Si
        // está y no se entiende, no se reemplaza por el monto sin comisión.
        let has_total = label_index(&lines, "Monto Total").is_some();
        let amount = amount_after(&lines, if has_total { "Monto Total" } else { "Moneda y monto" })?;
        let occurred_at = find_date(&lines).or(e.received_at)?;
        Some(expense(amount, Some(transfer_counterparty(&lines)?), occurred_at))
    },
};

/// En una cuenta propia el destino es un producto con su moneda ("Ahorro Sueldo /
/// Soles / 100..."); en la de un tercero, su nombre y su cuenta.
fn transfer_counterparty(lines: &[String]) -> Option<String> {
    // La moneda viene a veces pegada al número ("Soles100..."), pero no dentro de otra palabra.
    let currency = re!(r"(?i)(?-u:\b)(?:soles|d[oó]lares)([a-zñ])?");

    let own = destination(lines, "Cuenta destino");
    if let Some(block) = &own {
        let holder = block.join(" ");
        if currency.captures_iter(&holder).any(|c| c.get(1).is_none()) {
            let product = currency.replace_all(&holder, |c: &Captures| {
                if c.get(1).is_some() { c[0].to_owned() } else { String::new() }
            });
            let product = collapse_spaces(&re!("[0-9]+").replace_all(&product, ""));
            return Some(if product.is_empty() {
                "Transferencia entre mis cuentas Interbank".into()
            } else {
                format!("Transferencia entre mis cuentas Interbank ({product})")
            });
        }
    }
    let block = own.or_else(|| destination(lines, "Destinatario"))?;
    let name = strip_account(block[0]);
    Some(if name.is_empty() { "Transferencia Interbank".into() } else { name.to_owned() })
}

/// Las líneas (al menos una, a lo más cuatro) bajo la etiqueta, hasta la siguiente.
fn destination<'a>(lines: &'a [String], label: &str) -> Option<Vec<&'a str>> {
    const NEXT: [&str; 4] = ["moneda y monto", "tipo de operación", "fecha y hora", "comisión"];
    let start = label_index(lines, label)? + 1;
    let block: Vec<&str> = lines[start..]
        .iter()
        .take(4)
        .take_while(|line| !NEXT.iter().any(|l| is_label(line, l)))
        .map(String::as_str)
        .collect();
    (!block.is_empty()).then_some(block)
}

// Tarjetas --------------------------------------------------------------------

/// "<Nombre>, realizaste un consumo con tu Tarjeta Interbank ...": crédito y
/// débito comparten el mismo cuerpo.
pub(super) const CONSUMO: EmailParser = EmailParser {
    name: "interbank-consumo-tarjeta",
    domain: DOMAIN,
    matches: |e| re!("(?i)realizaste un consumo con tu tarjeta interbank").is_match(&e.subject),
    parse: |e| {
        let lines = body_lines(&e.body);
        let amount = parse_loose_amount(label_value(&lines, "Monto")?)?;
        let occurred_at = parse_slashed(label_value(&lines, "Fecha")?, label_value(&lines, "Hora")?)?;
        let merchant = label_value(&lines, "Comercio").map(|m| card_payment(m).unwrap_or_else(|| m.to_owned()));
        Some(expense(amount, merchant, occurred_at))
    },
};

/// Un "consumo" cuyo comercio es el emisor de otra tarjeta es el pago de esa
/// tarjeta. Sus compras ya se contaron allá.
fn card_payment(merchant: &str) -> Option<String> {
    let merchant = merchant.trim();
    let issuer = if re!(r"(?i)^io\*").is_match(merchant) {
        "iO"
    } else if re!(r"(?i)^banco falabella(?-u:\b)").is_match(merchant) {
        "CMR (Banco Falabella)"
    } else if re!(r"(?i)^diners club(?-u:\b)").is_match(merchant) {
        "Diners"
    } else {
        return None;
    };
    Some(format!("Pago Tarjeta {issuer} ({merchant})"))
}

// Constancias de pago ---------------------------------------------------------

/// "Constancia de pago" a secas: compra con débito, pago de un servicio o pago de
/// una tarjeta de crédito. Solo se distinguen por el cuerpo.
pub(super) const CONSTANCIA_PAGO: EmailParser = EmailParser {
    name: "interbank-constancia-pago",
    domain: DOMAIN,
    matches: |e| re!(r"(?i)^\s*constancia de pago\s*$").is_match(&e.subject),
    parse: |e| {
        let lines = body_lines(&e.body);
        let amount = amount_after(&lines, "Moneda y monto")?;
        Some(expense(amount, Some(payment_counterparty(&lines)?), find_date(&lines)?))
    },
};

fn payment_counterparty(lines: &[String]) -> Option<String> {
    if let Some(merchant) = label_value(lines, "Comercio").or_else(|| label_value(lines, "Empresa")) {
        return Some(merchant.to_owned());
    }
    // El bloque de la tarjeta tiene dos o tres líneas y a veces el número viene
    // pegado al producto ("Visa Soles400000******0004"): se busca, no se asume.
    let start = label_index(lines, "Tarjeta de crédito")? + 1;
    let card = lines[start..].iter().take(4).find_map(|l| re!(r"[0-9]{4,6}\*{4,}([0-9]{4})").captures(l))?;
    Some(format!("Pago Tarjeta de crédito ****{}", &card[1]))
}

/// Pago de impuestos por "Pagos NPS". El correo no dice de qué mes ni de qué
/// tributo es: queda como un gasto normal, nunca como el pago de un período.
pub(super) const PAGO_SUNAT: EmailParser = EmailParser {
    name: "interbank-pago-sunat",
    domain: DOMAIN,
    matches: |e| re!(r"(?i)^\s*pago de sunat\s*$").is_match(&e.subject),
    parse: |e| {
        let lines = body_lines(&e.body);
        let occurred_at = parse_abbreviated_24h(&inline_value(&lines, "Fecha")?, &inline_value(&lines, "Hora")?)?;
        let amount = parse_loose_amount(label_value(&lines, "Moneda y monto")?)?;
        Some(expense(amount, Some("Pago de Impuestos SUNAT".into()), occurred_at))
    },
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn un_emisor_de_tarjeta_como_comercio_es_un_pago_de_tarjeta() {
        assert_eq!(card_payment("IO*PAGO TARJETA").as_deref(), Some("Pago Tarjeta iO (IO*PAGO TARJETA)"));
        assert_eq!(
            card_payment(" BANCO FALABELLA ").as_deref(),
            Some("Pago Tarjeta CMR (Banco Falabella) (BANCO FALABELLA)")
        );
        assert_eq!(card_payment("Diners Club").as_deref(), Some("Pago Tarjeta Diners (Diners Club)"));
        for merchant in ["TOMMY HILFIGER", "Falabella Jockey", "RADIO*UNO", "Diners Clubes"] {
            assert_eq!(card_payment(merchant), None, "{merchant}");
        }
    }

    #[test]
    fn distingue_plin_de_plin_con_tarjeta() {
        assert_eq!(plin_with_card("Constancia de Pago Plin"), Some(false));
        assert_eq!(plin_with_card("Constancia de Pago en Plin"), Some(false));
        assert_eq!(plin_with_card("Constancia de Pago Plin TC"), Some(true));
        assert_eq!(plin_with_card("Constancia de pago"), None);
    }

    #[test]
    fn quita_solo_numeros_de_cuenta() {
        assert_eq!(strip_account("Ana Torres00200000000000000001"), "Ana Torres");
        assert_eq!(strip_account("TIENDA 24"), "TIENDA 24");
        assert_eq!(strip_account("1000000000004"), "");
    }

    #[test]
    fn un_apellido_parecido_a_la_moneda_no_es_cuenta_propia() {
        let lines = |name: &str| vec!["Cuenta destino:".to_owned(), name.to_owned()];
        assert_eq!(transfer_counterparty(&lines("Ana Solesmes")).as_deref(), Some("Ana Solesmes"));
        assert_eq!(
            transfer_counterparty(&lines("Cuenta Simple Dólares1000000000001")).as_deref(),
            Some("Transferencia entre mis cuentas Interbank (Cuenta Simple)")
        );
        assert_eq!(
            transfer_counterparty(&lines("Soles")).as_deref(),
            Some("Transferencia entre mis cuentas Interbank")
        );
        assert_eq!(transfer_counterparty(&["Cuenta destino".to_owned()]), None);
    }
}
