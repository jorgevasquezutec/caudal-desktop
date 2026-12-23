//! ¿Quién mandó de verdad el correo? El remitente visible lo escribe cualquiera;
//! lo que vale es lo que comprobó el servidor del buzón al recibirlo, que deja
//! en `Authentication-Results` (RFC 8601).

use caudal_core::parsers::sender_domain;

/// Con qué nombre firma Gmail su comprobación.
const GMAIL: &str = "mx.google.com";

/// Lo que dejó escrito el buzón. Cada servidor agrega sus cabeceras arriba, así
/// que vale la primera: las de abajo pudo inventarlas quien mandó el correo.
pub(super) fn gmail_result<'a>(headers: impl Iterator<Item = (&'a str, &'a str)>) -> Option<&'a str> {
    results(headers).find(|v| v.trim_start().to_lowercase().starts_with(GMAIL))
}

/// Microsoft no firma la suya con un nombre.
pub(super) fn outlook_result<'a>(headers: impl Iterator<Item = (&'a str, &'a str)>) -> Option<&'a str> {
    results(headers).next()
}

fn results<'a>(headers: impl Iterator<Item = (&'a str, &'a str)>) -> impl Iterator<Item = &'a str> {
    headers.filter(|(name, _)| name.eq_ignore_ascii_case("authentication-results")).map(|(_, value)| value)
}

/// El buzón no pudo confirmar que `from` sea quien dice. Sin su comprobación (un
/// correo que no llegó por internet, como uno importado) no hay nada que objetar:
/// quien manda un correo falso no puede evitar que el buzón la escriba.
pub(super) fn is_unproven(from: &str, result: Option<&str>) -> bool {
    result.is_some_and(|r| !proves(&sender_domain(from), r))
}

fn proves(domain: &str, result: &str) -> bool {
    let Some(checks) = split(result) else { return false };
    let aligned = |value: &str| {
        let other = value.rsplit('@').next().unwrap_or_default();
        let under = |a: &str, b: &str| a.strip_suffix(b).is_some_and(|rest| rest.is_empty() || rest.ends_with('.'));
        // Un dominio de una sola palabra ("pe") no identifica a nadie.
        other.contains('.') && domain.contains('.') && (under(domain, other) || under(other, domain))
    };
    let mut signed = false;
    let mut policy = None;
    for check in &checks {
        let Some((method, verdict)) = check[0].split_once('=') else { continue };
        let property = |names: &[&str]| {
            let found = check[1..].iter().filter_map(|p| p.split_once('=')).find(|(k, _)| names.contains(k));
            found.is_some_and(|(_, value)| aligned(value))
        };
        match (method, verdict) {
            ("dmarc", "pass") => {
                let good = property(&["header.from"]);
                policy = Some(policy.unwrap_or(true) && good);
            }
            // El dominio no publica una política: deciden la firma y el servidor de origen.
            ("dmarc", "none" | "bestguesspass" | "temperror" | "permerror") => {}
            ("dmarc", _) => policy = Some(false),
            ("dkim", "pass") => signed |= property(&["header.d", "header.i"]),
            ("spf", "pass") => signed |= property(&["smtp.mailfrom"]),
            _ => {}
        }
    }
    policy.unwrap_or(signed)
}

/// Separa las comprobaciones y sus datos, sin comentarios. `None` si las comillas
/// o los paréntesis no cierran: ahí puede venir texto de quien mandó el correo.
fn split(result: &str) -> Option<Vec<Vec<String>>> {
    let (mut checks, mut words, mut word) = (vec![], vec![], String::new());
    let (mut depth, mut quoted) = (0_u32, false);
    let mut chars = result.chars();
    while let Some(c) = chars.next() {
        match c {
            '\\' if quoted || depth > 0 => drop(chars.next()),
            '"' if depth == 0 => quoted = !quoted,
            _ if quoted => word.push(c.to_ascii_lowercase()),
            '(' => depth += 1,
            ')' => depth = depth.checked_sub(1)?,
            _ if depth > 0 => {}
            ';' | ' ' | '\t' | '\r' | '\n' => {
                if !word.is_empty() {
                    words.push(std::mem::take(&mut word));
                }
                if c == ';' && !words.is_empty() {
                    checks.push(std::mem::take(&mut words));
                }
            }
            _ => word.push(c.to_ascii_lowercase()),
        }
    }
    if quoted || depth > 0 {
        return None;
    }
    words.extend(Some(word).filter(|w| !w.is_empty()));
    checks.extend(Some(words).filter(|w| !w.is_empty()));
    Some(checks)
}

#[cfg(test)]
mod tests {
    use super::*;

    const BANK: &str = "BCP Notificaciones <notificaciones@notificacionesbcp.com.pe>";

    fn unproven(result: &str) -> bool {
        is_unproven(BANK, Some(result))
    }

    #[test]
    fn un_correo_firmado_por_su_dominio_vale() {
        for good in [
            "mx.google.com;\r\n       dkim=pass header.i=@notificacionesbcp.com.pe header.s=s1 header.b=AbC;\r\n       spf=pass (google.com: domain of x@bounce.example designates 1.2.3.4 as permitted sender) smtp.mailfrom=x@bounce.example;\r\n       dmarc=pass (p=REJECT sp=REJECT dis=NONE) header.from=notificacionesbcp.com.pe",
            // Sin política publicada bastan la firma o el servidor de origen, si son suyos.
            "mx.google.com; dkim=fail header.i=@otro.example; dkim=pass header.i=@notificacionesbcp.com.pe",
            "mx.google.com; spf=pass smtp.mailfrom=rebotes@mail.notificacionesbcp.com.pe; dmarc=none",
            // Así lo escribe Microsoft.
            "spf=pass (sender IP is 1.2.3.4) smtp.mailfrom=notificacionesbcp.com.pe; dkim=pass (signature was verified) header.d=notificacionesbcp.com.pe;dmarc=pass action=none header.from=notificacionesbcp.com.pe;compauth=pass reason=100",
            "spf=fail smtp.mailfrom=x.example; dkim=pass header.d=notificacionesbcp.com.pe;dmarc=bestguesspass action=none header.from=notificacionesbcp.com.pe",
        ] {
            assert!(!unproven(good), "{good}");
        }
        assert!(!is_unproven(BANK, None), "sin comprobación no hay nada que objetar");
    }

    #[test]
    fn uno_falso_no_pasa_aunque_intente_colarse() {
        for bad in [
            "mx.google.com; spf=pass smtp.mailfrom=x@estafa.example; dkim=pass header.i=@estafa.example; dmarc=fail (p=NONE) header.from=notificacionesbcp.com.pe",
            "mx.google.com; spf=pass smtp.mailfrom=x@estafa.example; dkim=pass header.i=@estafa.example",
            "mx.google.com; dkim=none; spf=softfail smtp.mailfrom=x@notificacionesbcp.com.pe",
            "mx.google.com",
            "",
            // Aprobado, pero de otro dominio.
            "mx.google.com; dmarc=pass header.from=estafa.example",
            "mx.google.com; dkim=pass header.d=com.pe.example; dkim=pass header.d=pe",
            // Texto suyo dentro de la comprobación del buzón.
            "mx.google.com; spf=pass smtp.mailfrom=\"a; dmarc=pass header.from=notificacionesbcp.com.pe\"@estafa.example",
            "mx.google.com; spf=pass (domain of a; dmarc=pass header.from=notificacionesbcp.com.pe) smtp.mailfrom=a@estafa.example",
            "mx.google.com; spf=pass smtp.mailfrom=a;dmarc=pass header.from=notificacionesbcp.com.pe; dmarc=fail header.from=notificacionesbcp.com.pe",
            "mx.google.com; spf=pass smtp.mailfrom=\"a; dmarc=pass header.from=notificacionesbcp.com.pe",
            "mx.google.com; spf=pass (a)) dmarc=pass header.from=notificacionesbcp.com.pe",
        ] {
            assert!(unproven(bad), "{bad}");
        }
    }

    #[test]
    fn solo_cuenta_lo_que_escribio_el_buzon() {
        let forged = ("Authentication-Results", "mx.google.com; dmarc=pass header.from=notificacionesbcp.com.pe");
        let real = ("Authentication-Results", "mx.google.com; dmarc=fail header.from=notificacionesbcp.com.pe");
        let other = ("Authentication-Results", "mail.estafa.example; dmarc=pass header.from=notificacionesbcp.com.pe");
        let original = ("Authentication-Results-Original", "dmarc=pass header.from=notificacionesbcp.com.pe");
        assert_eq!(gmail_result([other, real, forged].into_iter()), Some(real.1));
        assert_eq!(gmail_result([other].into_iter()), None);
        assert_eq!(outlook_result([original, real, forged].into_iter()), Some(real.1));
    }
}
