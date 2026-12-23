//! Del cuerpo HTML de un correo a líneas de texto, y de ahí a campos.
//!
//! Los correos de los bancos son tablas: cada celda queda en su propia línea y
//! los valores se buscan por la etiqueta que tienen encima.

use super::re;
use crate::money::{Cents, Currency};
use regex::{Captures, Regex};

/// Tope de un monto creíble (S/ 9,999,999,999.99). Un correo falso con una cifra
/// enorme desbordaría las sumas de los totales.
const MAX_AMOUNT: Cents = Cents(1_000_000_000_000);

/// Lee un monto y descarta los que ningún banco imprimiría.
pub(super) fn cents(text: &str) -> Option<Cents> {
    Cents::parse(text).filter(|c| c.abs() < MAX_AMOUNT)
}

/// Deshace quoted-printable ("operaci=C3=B3n"). Tolera correos que lo declaran
/// pero traen además tildes sin escapar.
fn decode_quoted_printable(input: &str) -> String {
    let joined = input.replace("=\r\n", "").replace("=\n", "");
    let bytes = joined.as_bytes();
    let hex = |i: usize| bytes.get(i).and_then(|b| char::from(*b).to_digit(16));
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if let (b'=', Some(high), Some(low)) = (bytes[i], hex(i + 1), hex(i + 2)) {
            out.push((high * 16 + low) as u8);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn named_entity(name: &str) -> Option<char> {
    Some(match name {
        "aacute" => 'á',
        "eacute" => 'é',
        "iacute" => 'í',
        "oacute" => 'ó',
        "uacute" => 'ú',
        "Aacute" => 'Á',
        "Eacute" => 'É',
        "Iacute" => 'Í',
        "Oacute" => 'Ó',
        "Uacute" => 'Ú',
        "ntilde" => 'ñ',
        "Ntilde" => 'Ñ',
        "uuml" => 'ü',
        "Uuml" => 'Ü',
        "iquest" => '¿',
        "iexcl" => '¡',
        "ndash" => '–',
        "mdash" => '—',
        "hellip" => '…',
        "lsquo" => '‘',
        "rsquo" => '’',
        "ldquo" => '“',
        "rdquo" => '”',
        "laquo" => '«',
        "raquo" => '»',
        "bull" => '•',
        "middot" => '·',
        "deg" => '°',
        "ordm" => 'º',
        "ordf" => 'ª',
        "copy" => '©',
        "reg" => '®',
        "trade" => '™',
        "euro" => '€',
        "zwnj" => '\u{200c}',
        "zwj" => '\u{200d}',
        "shy" => '\u{ad}',
        _ => match name.to_ascii_lowercase().as_str() {
            "nbsp" => ' ',
            "amp" => '&',
            "lt" => '<',
            "gt" => '>',
            "quot" => '"',
            "apos" => '\'',
            _ => return None,
        },
    })
}

/// Una sola pasada, para que "&amp;ntilde;" quede como "&ntilde;" y no como "ñ".
/// Lo que no se reconoce (o apunta a un carácter que no existe) se deja igual.
fn decode_entities(text: &str) -> String {
    re!(r"&(?:#([0-9]+)|#[xX]([0-9a-fA-F]+)|([a-zA-Z]+));")
        .replace_all(text, |c: &Captures| {
            let code = match (c.get(1), c.get(2)) {
                (Some(dec), _) => dec.as_str().parse().ok(),
                (_, Some(hex)) => u32::from_str_radix(hex.as_str(), 16).ok(),
                _ => None,
            };
            code.filter(|n| *n != 0)
                .and_then(char::from_u32)
                .or_else(|| named_entity(c.get(3)?.as_str()))
                .map_or_else(|| c[0].to_owned(), String::from)
        })
        .into_owned()
}

/// Una línea por celda, párrafo, título o salto; sin líneas vacías.
pub(super) fn html_to_lines(html: &str) -> Vec<String> {
    let broken = re!(r"(?i)</(?:td|tr|p|div|h[1-6])>|<br\s*/?>").replace_all(html, "\n");
    let text = re!(r"<[^>]+>").replace_all(&broken, "");
    // Algunos remitentes dejan suelta una marca BOM: cuenta como espacio.
    let text = decode_entities(&text).replace('\u{feff}', " ");
    text.split('\n').map(str::trim).filter(|l| !l.is_empty()).map(str::to_owned).collect()
}

/// Las líneas del cuerpo. Los bancos mandan quoted-printable y algunos buzones
/// lo entregan sin deshacer.
pub(super) fn body_lines(body: &str) -> Vec<String> {
    html_to_lines(&decode_quoted_printable(body))
}

/// Texto legible de un correo cualquiera, para mostrarlo o dárselo a un agente:
/// sin estilos, scripts, comentarios ni caracteres invisibles.
pub fn email_text(body: &str) -> String {
    // Aquí llega cualquier correo: "total=20.00" solo se deshace si de verdad
    // parece quoted-printable.
    let encoded = body.contains("=3D") || body.contains("=\n") || body.contains("=\r\n");
    let html = if encoded { decode_quoted_printable(body) } else { body.to_owned() };
    let html = re!(r"(?is)<!--.*?-->|<style\b.*?</style\s*>|<script\b.*?</script\s*>").replace_all(&html, "");
    let html = re!(r"(?i)</(?:li|title|table|section|article|blockquote)>|<hr\s*/?>").replace_all(&html, "\n");
    html_to_lines(&html)
        .iter()
        .map(|line| {
            let visible = line.replace(['\u{ad}', '\u{34f}', '\u{200b}', '\u{200c}', '\u{200d}'], "");
            collapse_spaces(&visible)
        })
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

pub(super) fn collapse_spaces(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Posición de una etiqueta, lleve o no los dos puntos al final.
pub(super) fn label_index(lines: &[String], label: &str) -> Option<usize> {
    let wanted = label.to_lowercase();
    lines.iter().position(|line| is_label(line, &wanted))
}

/// `label` en minúsculas.
pub(super) fn is_label(line: &str, label: &str) -> bool {
    let line = line.trim();
    line.strip_suffix(':').unwrap_or(line).trim_end().to_lowercase() == label
}

/// La línea que sigue a una etiqueta.
pub(super) fn label_value<'a>(lines: &'a [String], label: &str) -> Option<&'a str> {
    lines.get(label_index(lines, label)? + 1).map(String::as_str)
}

/// El valor en la misma línea que su etiqueta: "Monto: S/ 31.64".
pub(super) fn inline_value(lines: &[String], label: &str) -> Option<String> {
    let wanted = label.to_lowercase();
    lines.iter().find_map(|line| {
        let (key, value) = line.split_once(':')?;
        (key.trim().to_lowercase() == wanted).then(|| collapse_spaces(value))
    })
}

/// Un monto con sus dos decimales: "S/ 3.00", "S/. 45.00", "US$ 1,234.56".
///
/// Se exigen los decimales porque sin ellos un valor cortado ("S/ 27" en vez de
/// "S/ 33.25") pasaría por bueno.
pub(super) fn parse_amount(text: &str) -> Option<(Cents, Currency)> {
    read_amount(text, re!(r"^(?:[0-9]+|[0-9]{1,3}(?:,[0-9]{3})+)\.[0-9]{2}$"))
}

/// Como `parse_amount`, pero acepta "S/ 10": Interbank omite a veces los decimales.
pub(super) fn parse_loose_amount(text: &str) -> Option<(Cents, Currency)> {
    read_amount(text, re!(r"^(?:[0-9]+|[0-9]{1,3}(?:,[0-9]{3})+)(?:\.[0-9]{1,2})?$"))
}

/// Un número ambiguo ("1,50" o "1.250", con la coma y el punto al revés) no se
/// adivina: confundirlo cambiaría el monto por cien o por mil.
fn read_amount(text: &str, valid: &Regex) -> Option<(Cents, Currency)> {
    let c = re!(r"(?i)(US\$|USD|S/\.?|\$)\s*([0-9][0-9,]*(?:\.[0-9]+)?)").captures(text)?;
    if !valid.is_match(&c[2]) {
        return None;
    }
    let currency = if c[1].starts_with(['S', 's']) { Currency::Pen } else { Currency::Usd };
    Some((cents(&c[2])?, currency))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn deshace_quoted_printable() {
        assert_eq!(
            decode_quoted_printable("Operaci=C3=B3n=20realizada=0D=0Al=C3=ADnea=20nue=\r\nva"),
            "Operación realizada\r\nlínea nueva"
        );
        assert_eq!(decode_quoted_printable("Total del consumo"), "Total del consumo");
        assert_eq!(decode_quoted_printable("Tarjeta de crédito y c=C3=B3digo"), "Tarjeta de crédito y código");
    }

    #[test]
    fn quoted_printable_malformado_no_revienta() {
        assert_eq!(decode_quoted_printable("a=C3"), "a\u{fffd}");
        assert_eq!(decode_quoted_printable("a=C"), "a=C");
        assert_eq!(decode_quoted_printable("a="), "a=");
        assert_eq!(decode_quoted_printable("=é=ñ"), "=é=ñ");
        assert_eq!(decode_quoted_printable("=C3é=A9"), "\u{fffd}é\u{fffd}");
    }

    #[test]
    fn cada_celda_en_su_linea() {
        assert_eq!(
            html_to_lines("<tr><td>Empresa</td><td><b>PLIN-Ana Torres</b></td></tr>"),
            ["Empresa", "PLIN-Ana Torres"]
        );
        assert_eq!(html_to_lines("<tr><td>&nbsp;</td></tr><tr><td>Monto</td></tr>"), ["Monto"]);
        assert_eq!(html_to_lines("uno<BR />dos<br>tres"), ["uno", "dos", "tres"]);
        assert_eq!(html_to_lines("\u{feff}Monto\u{a0}"), ["Monto"]);
    }

    #[test]
    fn decodifica_entidades_una_sola_vez() {
        assert_eq!(
            html_to_lines("<p>Mar&iacute;a Pe&ntilde;a &iquest;operaci&oacute;n&#63;</p>"),
            ["María Peña ¿operación?"]
        );
        assert_eq!(html_to_lines("<p>Pe&#xF1;a &#39;x&#39;</p>"), ["Peña 'x'"]);
        assert_eq!(html_to_lines("<p>A &amp;ntilde; B</p>"), ["A &ntilde; B"]);
        assert_eq!(html_to_lines("<p>A &amp;lt; B</p>"), ["A &lt; B"]);
    }

    #[test]
    fn una_entidad_imposible_se_deja_como_vino() {
        for raw in ["&#9999999999999;", "&#55296;", "&#0;", "&#xD800;", "&rara;", "&;"] {
            assert_eq!(html_to_lines(raw), [raw]);
        }
    }

    #[test]
    fn valor_debajo_de_su_etiqueta() {
        let l = lines(&["Fecha y hora:", "13 de julio", "Empresa", "PLIN-Ana Torres", "Monto"]);
        assert_eq!(label_value(&l, "fecha y hora"), Some("13 de julio"));
        assert_eq!(label_value(&l, "Empresa"), Some("PLIN-Ana Torres"));
        assert_eq!(label_value(&l, "Destinatario"), None);
        assert_eq!(label_value(&l, "Monto"), None);
    }

    #[test]
    fn valor_en_la_misma_linea() {
        let l = lines(&["Fecha : 18-julio-2026", "Comercio: E S Prueba            Lima          Pe"]);
        assert_eq!(inline_value(&l, "Fecha").as_deref(), Some("18-julio-2026"));
        assert_eq!(inline_value(&l, "Comercio").as_deref(), Some("E S Prueba Lima Pe"));
        assert_eq!(inline_value(&l, "Monto"), None);
    }

    #[test]
    fn montos() {
        use Currency::*;
        for (text, exact, loose) in [
            ("S/ 8.70", Some((870, Pen)), Some((870, Pen))),
            ("S/. 45.00", Some((4_500, Pen)), Some((4_500, Pen))),
            ("$ 118.00", Some((11_800, Usd)), Some((11_800, Usd))),
            ("US$ 1,234.56", Some((123_456, Usd)), Some((123_456, Usd))),
            ("S/ 10", None, Some((1_000, Pen))),
            ("USD 7.5", None, Some((750, Usd))),
            ("Sin monto aquí", None, None),
            ("S/", None, None),
            ("S/ ,", None, None),
        ] {
            assert_eq!(parse_amount(text), exact.map(|(n, c)| (Cents(n), c)), "{text}");
            assert_eq!(parse_loose_amount(text), loose.map(|(n, c)| (Cents(n), c)), "{text}");
        }
    }

    #[test]
    fn un_monto_ambiguo_o_desmesurado_no_se_adivina() {
        for text in ["S/ 1,50", "S/ 1.250", "S/ 1.250,00", "S/ 99999999999999.00", "S/ 99999999999999999999999999.00"] {
            assert_eq!(parse_amount(text), None, "{text}");
            assert_eq!(parse_loose_amount(text), None, "{text}");
        }
    }

    #[test]
    fn texto_legible_sin_estilos_ni_comentarios() {
        let html = "<html><head><style>p { color: red }</style><title>Aviso</title></head><body>\
            <!-- <p>oculto</p> --><script>alert(1)</script><ul><li>Uno</li><li>Dos&nbsp;  tres</li></ul>\
            <p>&zwnj;&nbsp;&#8203;</p><p>total=20.00 &rsquo;s</p></body></html>";
        assert_eq!(email_text(html), "Aviso\nUno\nDos tres\ntotal=20.00 ’s");
        assert_eq!(email_text("<p style=3D\"x\">Operaci=C3=B3n</p>"), "Operación");
        assert_eq!(email_text("Hola\n\nchau"), "Hola\nchau");
    }

    /// Entradas pensadas para que una expresión regular ingenua tarde minutos.
    #[test]
    fn un_correo_hostil_se_lee_en_tiempo_lineal() {
        let n = 300_000;
        let start = std::time::Instant::now();
        for body in [
            "<".repeat(n),
            "&".repeat(n),
            "=".repeat(n),
            "<!--".repeat(n / 4),
            "<style>".repeat(n / 7),
            "<br".repeat(n / 3),
            format!("S/{}", " ".repeat(n)),
            "S/ 1,".repeat(n / 5),
            "9".repeat(n),
        ] {
            email_text(&body);
            for line in body_lines(&body) {
                parse_amount(&line);
            }
        }
        assert!(start.elapsed().as_secs() < 20, "tardó {:?}", start.elapsed());
    }
}
