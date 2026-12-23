//! API de Gmail: <https://developers.google.com/workspace/gmail/api/reference/rest>

use super::{sender, Mailbox, MessageList};
use crate::{decode, Error, Result};
use caudal_core::parsers::{Attachment, RawEmail};
use chrono::{DateTime, Utc};
use serde::Deserialize;

/// El máximo que admite la API.
const PAGE_SIZE: &str = "500";
/// Freno de seguridad, no un tope esperado: son 200 000 mensajes de bancos.
const MAX_PAGES: usize = 400;

pub(super) async fn email(mailbox: &Mailbox) -> Result<String> {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Profile {
        email_address: String,
    }
    const ACTION: &str = "leer la cuenta de Gmail";
    let reply = mailbox.get(mailbox.url(&["profile"])?, ACTION).await?;
    Ok(reply.json::<Profile>(ACTION)?.email_address)
}

pub(super) async fn list(mailbox: &Mailbox, clause: &str, after: Option<DateTime<Utc>>) -> Result<MessageList> {
    #[derive(Deserialize)]
    struct Item {
        id: String,
    }
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Page {
        #[serde(default)]
        messages: Vec<Item>,
        next_page_token: Option<String>,
    }
    const ACTION: &str = "listar los correos de Gmail";

    let query = match after {
        // `after:` admite segundos desde 1970; los paréntesis hacen que valga para todos los remitentes.
        Some(after) => format!("({clause}) after:{}", after.timestamp()),
        None => clause.to_owned(),
    };
    let mut url = mailbox.url(&["messages"])?;
    url.query_pairs_mut()
        .append_pair("q", &query)
        .append_pair("maxResults", PAGE_SIZE)
        // Gmail manda a spam avisos legítimos de bancos: sin esto nunca aparecerían. Los falsos los descarta `sender`.
        .append_pair("includeSpamTrash", "true");

    let mut list = MessageList::default();
    let mut next: Option<String> = None;
    for _ in 0..MAX_PAGES {
        let mut page_url = url.clone();
        if let Some(token) = &next {
            page_url.query_pairs_mut().append_pair("pageToken", token);
        }
        let page: Page = mailbox.get(page_url, ACTION).await?.json(ACTION)?;
        list.ids.extend(page.messages.into_iter().map(|m| m.id));
        next = page.next_page_token.filter(|t| !t.is_empty());
        if next.is_none() {
            return Ok(list);
        }
    }
    list.truncated = true;
    Ok(list)
}

pub(super) async fn message(mailbox: &Mailbox, id: &str) -> Result<RawEmail> {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Message {
        internal_date: Option<String>,
        payload: Part,
    }
    const ACTION: &str = "leer un correo de Gmail";

    let mut url = mailbox.url(&["messages", id])?;
    url.query_pairs_mut().append_pair("format", "full");
    let Message { internal_date, payload } = mailbox.get(url, ACTION).await?.json(ACTION)?;

    let mut attachments = Vec::new();
    for part in payload.pdf_parts() {
        let data = match (&part.body.attachment_id, &part.body.data) {
            (Some(attachment), _) => download(mailbox, id, attachment).await?,
            // Los adjuntos muy chicos llegan dentro del propio mensaje.
            (None, Some(data)) => decode::base64url(data).ok_or(Error::BadResponse(ACTION))?,
            (None, None) => continue,
        };
        attachments.push(Attachment { filename: part.filename.clone(), content_type: part.mime_type.clone(), data });
    }
    let from = payload.header("from").unwrap_or_default().to_owned();
    let headers = payload.headers.iter().map(|h| (h.name.as_str(), h.value.as_str()));
    Ok(RawEmail {
        unproven_sender: sender::is_unproven(&from, sender::gmail_result(headers)),
        from,
        subject: payload.header("subject").unwrap_or_default().to_owned(),
        body: payload.text_body(),
        received_at: internal_date.and_then(|ms| DateTime::from_timestamp_millis(ms.parse().ok()?)),
        attachments,
    })
}

async fn download(mailbox: &Mailbox, message: &str, attachment: &str) -> Result<Vec<u8>> {
    #[derive(Deserialize)]
    struct Body {
        data: String,
    }
    const ACTION: &str = "descargar un adjunto de Gmail";
    let url = mailbox.url(&["messages", message, "attachments", attachment])?;
    let body: Body = mailbox.get(url, ACTION).await?.json(ACTION)?;
    decode::base64url(&body.data).ok_or(Error::BadResponse(ACTION))
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
struct Part {
    mime_type: String,
    filename: String,
    headers: Vec<Header>,
    body: PartBody,
    parts: Vec<Part>,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
struct PartBody {
    data: Option<String>,
    attachment_id: Option<String>,
}

#[derive(Deserialize)]
struct Header {
    name: String,
    value: String,
}

impl Part {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|h| h.name.eq_ignore_ascii_case(name)).map(|h| h.value.as_str())
    }

    /// Primer HTML del mensaje; si no hay, el primer texto plano que no sea un archivo adjunto.
    fn text_body(&self) -> String {
        self.find_text("text/html").or_else(|| self.find_text("text/plain")).unwrap_or_default()
    }

    fn find_text(&self, mime_type: &str) -> Option<String> {
        let is_body = self.mime_type == mime_type && (mime_type == "text/html" || self.filename.is_empty());
        let own = self.body.data.as_deref().filter(|_| is_body).and_then(decode::base64url);
        own.map(|bytes| decode::text(bytes, self.header("content-type")))
            .filter(|text| !text.is_empty())
            .or_else(|| self.parts.iter().find_map(|p| p.find_text(mime_type)))
    }

    fn pdf_parts(&self) -> Vec<&Part> {
        let mut found: Vec<&Part> = self.parts.iter().flat_map(Part::pdf_parts).collect();
        if !self.filename.is_empty() && decode::is_pdf(&self.mime_type, &self.filename) {
            found.insert(0, self);
        }
        found
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::prelude::{Engine, BASE64_URL_SAFE_NO_PAD};
    use serde_json::{json, Value};

    fn b64(text: impl AsRef<[u8]>) -> String {
        BASE64_URL_SAFE_NO_PAD.encode(text)
    }

    fn part(v: Value) -> Part {
        serde_json::from_value(v).unwrap()
    }

    #[test]
    fn encuentra_el_html_en_la_raiz() {
        let p = part(json!({"mimeType": "text/html", "body": {"data": b64("<p>hola</p>")}}));
        assert_eq!(p.text_body(), "<p>hola</p>");
    }

    #[test]
    fn busca_el_html_dentro_de_partes_anidadas() {
        let p = part(json!({"mimeType": "multipart/alternative", "parts": [
            {"mimeType": "text/plain", "body": {"data": b64("texto plano")}},
            {"mimeType": "multipart/related", "parts": [{"mimeType": "text/html", "body": {"data": b64("<p>anidado</p>")}}]},
        ]}));
        assert_eq!(p.text_body(), "<p>anidado</p>");
    }

    #[test]
    fn sin_html_usa_el_texto_plano_pero_no_un_txt_adjunto() {
        let p = part(json!({"mimeType": "multipart/mixed", "parts": [
            {"mimeType": "text/plain", "filename": "notas.txt", "body": {"data": b64("adjunto")}},
            {"mimeType": "text/plain", "filename": "", "body": {"data": b64("solo texto")}},
        ]}));
        assert_eq!(p.text_body(), "solo texto");
        assert_eq!(part(json!({"mimeType": "multipart/mixed"})).text_body(), "");
    }

    #[test]
    fn decodifica_un_cuerpo_en_iso_8859_1() {
        let p = part(json!({
            "mimeType": "text/html",
            "headers": [{"name": "Content-Type", "value": "text/html; charset=ISO-8859-1"}],
            "body": {"data": b64(b"<p>Cr\xe9dito</p>")},
        }));
        assert_eq!(p.text_body(), "<p>Crédito</p>");
    }

    #[test]
    fn encuentra_todos_los_pdf_y_acepta_un_tipo_mal_puesto() {
        let p = part(json!({"mimeType": "multipart/mixed", "parts": [
            {"mimeType": "text/html", "body": {"data": b64("<p>hola</p>")}},
            {"mimeType": "application/pdf", "filename": "EECC_JUNIO2026.PDF", "body": {"attachmentId": "att-123", "size": 512000}},
            {"mimeType": "application/octet-stream", "filename": "estado.pdf", "body": {"attachmentId": "att-456"}},
            {"mimeType": "image/png", "filename": "logo.png", "body": {"attachmentId": "att-789"}},
        ]}));
        let ids: Vec<_> = p.pdf_parts().iter().filter_map(|p| p.body.attachment_id.as_deref()).collect();
        assert_eq!(ids, ["att-123", "att-456"]);
        assert!(part(json!({"mimeType": "text/html", "body": {"data": "aGVsbG8"}})).pdf_parts().is_empty());
    }
}
