//! Correos que a propósito NO son un movimiento: compras rechazadas, avisos de
//! seguridad, publicidad.
//!
//! Los bancos mandan todo desde el mismo remitente que los movimientos reales, así
//! que cada regla mira el asunto. Corren antes que los parsers: una regla demasiado
//! amplia haría desaparecer gastos sin avisar.

use super::{is_from, re, RawEmail, UserIgnoreRule};
use crate::text::fold;

struct IgnoreRule {
    name: &'static str,
    domain: &'static str,
    matches: fn(&str) -> bool,
}

static RULES: [IgnoreRule; 8] = [
    IgnoreRule {
        name: "bcp-compra-rechazada",
        domain: super::bcp::DOMAIN,
        matches: |s| re!("(?i)rechaz").is_match(s),
    },
    // Todo lo que no es el estado de cuenta ha sido publicidad, con asuntos demasiado
    // variados para una lista. Lo que suene a operación se deja pasar.
    IgnoreRule {
        name: "scotiabank-marketing",
        domain: "scotiabank.com.pe",
        matches: |s| {
            !re!("(?i)estado de cuenta|constancia|realizaste|consumo|transferencia|retiro|abono|cargo|operaci[oó]n|dep[oó]sito recibido")
                .is_match(s)
        },
    },
    IgnoreRule {
        name: "interbank-aviso-no-movimiento",
        domain: "netinterbank.com.pe",
        matches: |s| {
            re!("(?i)tarjeta ha sido (?:apagada|prendida)|bienvenida a apple pay|cambio de contrase[nñ]a|bloqueo de acceso|creaci[oó]n de usuario digital|actualizaci[oó]n de correo|afiliaci[oó]n a datos biom[eé]tricos|apertura de cuenta|solicitud de (?:actualizaci[oó]n de l[ií]mite|acceso a banca|anulaci[oó]n|retiro sin tarjeta)|c[oó]digo de verificaci[oó]n|ya eres un plinero|pago recurrente a tu tarjeta")
                .is_match(s)
        },
    },
    // Solo el subdominio de publicidad; los consumos CMR llegan de pe.notificaciones.
    IgnoreRule {
        name: "falabella-promo",
        domain: "pe.bancofalabella.com",
        matches: |s| !re!("(?i)operaci|consumo|pago|estado de cuenta").is_match(s),
    },
    // "Aviso de pago de tarjeta" es el pago de la tarjeta: nunca cuenta en los totales.
    IgnoreRule {
        name: "falabella-aviso-no-movimiento",
        domain: "bancofalabella.com",
        matches: |s| {
            re!("(?i)token m[oó]vil|clave pin|emisi[oó]n de tarjeta|emboce|bloqueo de tarjeta|ampliaci[oó]n de l[ií]nea|cambio en la configuraci[oó]n|datos personales|creaci[oó]n de clave|servicios adicionales|adicional ya tiene su tarjeta|aviso de pago de tarjeta")
                .is_match(s)
                && !re!("(?i)operaciones cmr").is_match(s)
        },
    },
    // iO solo informa movimientos en el estado de cuenta mensual.
    IgnoreRule {
        name: "io-aviso-y-promo",
        domain: "io.pe",
        matches: |s| !re!("(?i)estado de cuenta").is_match(s),
    },
    IgnoreRule {
        name: "bbva-aviso-no-movimiento",
        domain: "bbva.com.pe",
        matches: |s| {
            re!("(?i)activaci[oó]n|bienvenid|afiliado con [eé]xito a plin|afiliaci[oó]n|cambio de banco en plin").is_match(s)
        },
    },
    IgnoreRule {
        name: "bcp-aviso-no-movimiento",
        domain: super::bcp::DOMAIN,
        matches: |s| {
            re!("(?i)token digital|afiliaci[oó]n a pagos m[oó]viles|otp apple pay|billetera digital").is_match(s)
        },
    },
];

/// La regla que descarta este correo, si hay alguna: primero las fijas, luego las del usuario.
pub(super) fn ignored_by(email: &RawEmail, user_rules: &[UserIgnoreRule]) -> Option<String> {
    if let Some(rule) = RULES.iter().find(|r| is_from(email, r.domain) && (r.matches)(&email.subject)) {
        return Some(rule.name.to_owned());
    }
    // El dominio de verdad, no el nombre visible, que cualquiera escribe.
    let subject = fold(&email.subject);
    user_rules
        .iter()
        .find(|r| is_from(email, &r.from_domain.trim().to_lowercase()) && subject.contains(&fold(r.subject_contains.trim())))
        .map(|r| r.name.clone())
}
