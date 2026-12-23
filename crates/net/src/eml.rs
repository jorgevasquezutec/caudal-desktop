//! Lectura de un archivo `.eml` que la persona arrastra a la app.

use crate::{decode, Error, Result};
use caudal_core::parsers::{Attachment, RawEmail};
use chrono::DateTime;
use mail_parser::{HeaderName, MessageParser, MessagePart, MimeHeaders, PartType};

/// Convierte los bytes de un `.eml` en el mismo `RawEmail` que entregan Gmail y Outlook: HTML si lo hay, si no el
/// texto plano, y solo los adjuntos PDF.
pub fn read(bytes: &[u8]) -> Result<RawEmail> {
    const NOT_EML: Error = Error::BadFile("Ese archivo no parece un correo .eml. Descárgalo de nuevo desde tu correo.");
    let message = MessageParser::default().parse(bytes).ok_or(NOT_EML)?;
    // El lector acepta casi cualquier texto: un correo de verdad siempre trae remitente.
    let sender = message.from().and_then(|a| a.first()).ok_or(NOT_EML)?;
    let from = decode::from_header(sender.name(), sender.address());
    if !from.contains('@') {
        return Err(NOT_EML);
    }

    // Se busca la parte a mano porque `body_html` inventa un HTML cuando el correo solo trae texto.
    let parts = |ids: &[u32]| ids.iter().filter_map(|id| message.parts.get(*id as usize)).collect::<Vec<_>>();
    let html = parts(&message.html_body).into_iter().find_map(|p| match &p.body {
        PartType::Html(html) if !html.is_empty() => Some(html.to_string()),
        _ => None,
    });
    let plain = || {
        parts(&message.text_body).into_iter().find_map(|p| match &p.body {
            PartType::Text(text) => Some(text.to_string()),
            _ => None,
        })
    };

    // Cada servidor agrega su `Received` arriba: el primero es la llegada al buzón.
    let arrival = message.header_values(HeaderName::Received).find_map(|h| h.as_received()?.date());
    let received_at = arrival
        .or_else(|| message.date().copied())
        .filter(|d| d.is_valid())
        .and_then(|d| DateTime::from_timestamp(d.to_timestamp(), 0));

    Ok(RawEmail {
        from,
        subject: message.subject().unwrap_or_default().to_owned(),
        body: html.or_else(plain).unwrap_or_default(),
        received_at,
        attachments: message.attachments().filter_map(pdf).collect(),
        // Lo trajo la propia persona; sus cabeceras no dicen quién las escribió.
        unproven_sender: false,
    })
}

fn pdf(part: &MessagePart<'_>) -> Option<Attachment> {
    let content_type = part.content_type().map_or_else(String::new, |t| match t.subtype() {
        Some(subtype) => format!("{}/{subtype}", t.ctype()),
        None => t.ctype().to_owned(),
    });
    let filename = part.attachment_name().unwrap_or("adjunto.pdf").to_owned();
    let is_file = matches!(part.body, PartType::Binary(_) | PartType::InlineBinary(_));
    let named_pdf = part.attachment_name().is_some_and(|n| decode::is_pdf(&content_type, n));
    (is_file && (named_pdf || decode::is_pdf(&content_type, ""))).then(|| Attachment {
        filename,
        content_type,
        data: part.contents().to_vec(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::prelude::{Engine, BASE64_STANDARD};
    use caudal_core::dates::to_iso;

    fn eml(text: &str) -> Vec<u8> {
        text.replace('\n', "\r\n").into_bytes()
    }

    #[test]
    fn lee_un_correo_con_html_y_pdf_adjunto() {
        let pdf = b"%PDF-1.7 contenido \x00\xff";
        let raw = eml(&format!(
            "Received: from mx.example.com by buzon.example.com; Tue, 14 Jul 2026 10:00:05 -0500\n\
             Received: from banco by mx.example.com; Tue, 14 Jul 2026 09:00:00 -0500\n\
             From: =?UTF-8?Q?Notificaciones_Cr=C3=A9dito?= <avisos@notificacionesbcp.com.pe>\n\
             To: ana@example.com\n\
             Subject: =?ISO-8859-1?Q?Constancia_de_operaci=F3n?=\n\
             Date: Tue, 14 Jul 2026 08:59:00 -0500\n\
             MIME-Version: 1.0\n\
             Content-Type: multipart/mixed; boundary=\"mixto\"\n\n\
             --mixto\n\
             Content-Type: multipart/alternative; boundary=\"alt\"\n\n\
             --alt\nContent-Type: text/plain; charset=utf-8\n\nversion en texto\n\
             --alt\nContent-Type: text/html; charset=ISO-8859-1\nContent-Transfer-Encoding: quoted-printable\n\n\
             <p>Operaci=F3n reali=\nzada</p>\n\
             --alt--\n\
             --mixto\nContent-Type: application/octet-stream\nContent-Transfer-Encoding: base64\n\
             Content-Disposition: attachment; filename=\"Estado Junio.PDF\"\n\n{}\n\
             --mixto\nContent-Type: image/png; name=\"logo.png\"\nContent-Transfer-Encoding: base64\n\
             Content-Disposition: attachment; filename=\"logo.png\"\n\nAAAA\n\
             --mixto--\n",
            BASE64_STANDARD.encode(pdf)
        ));
        let email = read(&raw).unwrap();
        assert_eq!(email.from, "Notificaciones Crédito <avisos@notificacionesbcp.com.pe>");
        assert_eq!(email.subject, "Constancia de operación");
        assert_eq!(email.body.trim(), "<p>Operación realizada</p>");
        assert_eq!(to_iso(email.received_at.unwrap()), "2026-07-14T15:00:05.000Z");
        assert_eq!(email.attachments.len(), 1);
        assert_eq!(email.attachments[0].filename, "Estado Junio.PDF");
        assert_eq!(email.attachments[0].data, pdf);
    }

    #[test]
    fn sin_html_entrega_el_texto_tal_cual() {
        let raw =
            eml("From: a@example.com\nSubject: Hola\nDate: Tue, 14 Jul 2026 08:59:00 -0500\n\nMonto: S/ 8.70 <ok>\n");
        let email = read(&raw).unwrap();
        assert_eq!(email.from, "a@example.com");
        assert_eq!(email.body.trim(), "Monto: S/ 8.70 <ok>");
        assert_eq!(to_iso(email.received_at.unwrap()), "2026-07-14T13:59:00.000Z");
        assert!(email.attachments.is_empty());
    }

    #[test]
    fn rechaza_lo_que_no_es_un_correo() {
        for bad in [&b""[..], b"hola", b"%PDF-1.7 \x00\x01", b"From: sin direccion\r\n\r\nx", b"\xff\xfe\x00"] {
            assert!(matches!(read(bad), Err(Error::BadFile(_))), "{bad:?}");
        }
    }

    #[test]
    fn una_fecha_imposible_no_rompe_la_lectura() {
        let email = read(&eml("From: a@example.com\nDate: Tue, 99 Foo 2026 77:88:99 -0500\n\nx\n")).unwrap();
        assert_eq!(email.received_at, None);
    }
}
