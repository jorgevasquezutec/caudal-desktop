//! Decodificación de cuerpos y adjuntos.
//!
//! De `emailDecoding.ts` aquí solo va lo que depende del transporte (base64 y juego de caracteres). Leer etiquetas y
//! montos del HTML es trabajo de los parsers, en `caudal-core`.

use base64::alphabet;
use base64::engine::{DecodePaddingMode, Engine, GeneralPurpose, GeneralPurposeConfig};
use encoding_rs::{Encoding, WINDOWS_1252};

/// Gmail manda base64url y Graph base64 normal; el relleno `=` puede venir o no.
const LENIENT: GeneralPurposeConfig =
    GeneralPurposeConfig::new().with_decode_padding_mode(DecodePaddingMode::Indifferent);
const URL_SAFE: GeneralPurpose = GeneralPurpose::new(&alphabet::URL_SAFE, LENIENT);
const STANDARD: GeneralPurpose = GeneralPurpose::new(&alphabet::STANDARD, LENIENT);

pub(crate) fn base64url(text: &str) -> Option<Vec<u8>> {
    URL_SAFE.decode(text).ok()
}

pub(crate) fn base64(text: &str) -> Option<Vec<u8>> {
    STANDARD.decode(text).ok()
}

/// Texto de una parte MIME. Gmail suele entregar UTF-8 aunque la cabecera declare otro juego de caracteres, así que
/// se prueba UTF-8 primero: un texto en ISO-8859-1 con tildes casi nunca es UTF-8 válido por casualidad.
pub(crate) fn text(bytes: Vec<u8>, content_type: Option<&str>) -> String {
    String::from_utf8(bytes).unwrap_or_else(|e| {
        let encoding = content_type
            .and_then(charset)
            .and_then(|label| Encoding::for_label(label.as_bytes()))
            .unwrap_or(WINDOWS_1252);
        encoding.decode(e.as_bytes()).0.into_owned()
    })
}

/// `text/html; charset="ISO-8859-1"` -> `ISO-8859-1`
fn charset(content_type: &str) -> Option<&str> {
    content_type.split(';').skip(1).find_map(|param| {
        let (name, value) = param.split_once('=')?;
        name.trim().eq_ignore_ascii_case("charset").then(|| value.trim().trim_matches('"'))
    })
}

/// Algunos bancos etiquetan el PDF como `application/octet-stream`: también vale la extensión.
pub(crate) fn is_pdf(content_type: &str, filename: &str) -> bool {
    content_type.eq_ignore_ascii_case("application/pdf") || filename.to_lowercase().ends_with(".pdf")
}

/// Cabecera `From` a partir de nombre y dirección ya decodificados.
pub(crate) fn from_header(name: Option<&str>, address: Option<&str>) -> String {
    let address = address.unwrap_or_default().trim();
    match name.map(str::trim).filter(|n| !n.is_empty() && *n != address) {
        Some(name) => format!("{name} <{address}>"),
        None => address.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn respeta_utf8_aunque_la_cabecera_declare_otra_cosa() {
        let html = "<p>Operación realizada</p>";
        assert_eq!(text(html.into(), Some("text/html; charset=ISO-8859-1")), html);
    }

    #[test]
    fn decodifica_iso_8859_1_y_windows_1252() {
        let latin1 = b"Cr\xe9dito a\xf1o".to_vec();
        assert_eq!(text(latin1.clone(), Some("text/html; charset=\"iso-8859-1\"")), "Crédito año");
        assert_eq!(text(latin1.clone(), Some("text/html; format=flowed; Charset=windows-1252")), "Crédito año");
        assert_eq!(text(latin1, None), "Crédito año");
    }

    #[test]
    fn base64_con_y_sin_relleno() {
        assert_eq!(base64url("aGk_").unwrap(), b"hi?");
        assert_eq!(base64url("aGk").unwrap(), b"hi");
        assert_eq!(base64url("aGk=").unwrap(), b"hi");
        assert_eq!(base64("aGk/").unwrap(), b"hi?");
        assert!(base64url("%%%").is_none());
    }

    #[test]
    fn arma_la_cabecera_from() {
        assert_eq!(from_header(Some("BCP"), Some("a@bcp.pe")), "BCP <a@bcp.pe>");
        assert_eq!(from_header(Some("a@bcp.pe"), Some("a@bcp.pe")), "a@bcp.pe");
        assert_eq!(from_header(Some(" "), Some("a@bcp.pe")), "a@bcp.pe");
        assert_eq!(from_header(None, None), "");
    }
}
