//! Correo de Outlook por Microsoft Graph: <https://learn.microsoft.com/graph/api/resources/message>

use super::{sender, Mailbox, MessageList};
use crate::{decode, Error, Result};
use caudal_core::parsers::{Attachment, RawEmail};
use chrono::{DateTime, Days, NaiveDate, TimeDelta, Utc};
use serde::Deserialize;
use std::collections::HashSet;
use url::Url;

const PAGE_SIZE: &str = "50";
/// Freno de seguridad, no un tope esperado: son 200 000 mensajes de bancos.
const MAX_PAGES: usize = 4000;
/// `$search` devuelve como máximo 1000 resultados por consulta, aunque haya más.
const SEARCH_CAP: usize = 1000;

pub(super) async fn email(mailbox: &Mailbox) -> Result<String> {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Profile {
        mail: Option<String>,
        user_principal_name: Option<String>,
    }
    const ACTION: &str = "leer la cuenta de Outlook";
    let mut url = mailbox.url(&[])?;
    url.query_pairs_mut().append_pair("$select", "mail,userPrincipalName");
    let profile: Profile = mailbox.get(url, ACTION).await?.json(ACTION)?;
    let present = |s: &String| !s.is_empty();
    profile.mail.filter(present).or(profile.user_principal_name.filter(present)).ok_or(Error::BadResponse(ACTION))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Item {
    id: String,
    received_date_time: Option<DateTime<Utc>>,
}

#[derive(Deserialize)]
struct Page {
    #[serde(default)]
    value: Vec<Item>,
    #[serde(rename = "@odata.nextLink")]
    next_link: Option<Url>,
}

/// `$search` no se combina con `$filter` ni `$orderby`, así que `after` se aplica aquí. Los resultados llegan del más
/// nuevo al más viejo; cuando una búsqueda toca su tope se repite pidiendo solo lo anterior a lo ya visto.
pub(super) async fn list(mailbox: &Mailbox, clause: &str, after: Option<DateTime<Utc>>) -> Result<MessageList> {
    const ACTION: &str = "listar los correos de Outlook";
    let mut list = MessageList::default();
    let mut seen = HashSet::new();
    let mut until: Option<NaiveDate> = None;
    let mut pages = 0;
    loop {
        let mut next = Some(search_url(mailbox, clause, until)?);
        let mut found = 0;
        let mut oldest: Option<DateTime<Utc>> = None;
        while let Some(url) = next {
            if pages == MAX_PAGES {
                list.truncated = true;
                return Ok(list);
            }
            let page: Page = mailbox.get(url, ACTION).await?.json(ACTION)?;
            pages += 1;
            found += page.value.len();
            // El orden es por fecha de envío: el margen cubre correos que tardaron en llegar.
            let past = |i: &Item| after.zip(i.received_date_time).is_some_and(|(a, r)| r < a - TimeDelta::days(7));
            if !page.value.is_empty() && page.value.iter().all(past) {
                return Ok(list);
            }
            for item in page.value {
                oldest = oldest.into_iter().chain(item.received_date_time).min();
                let old = after.zip(item.received_date_time).is_some_and(|(after, received)| received < after);
                if !old && seen.insert(item.id.clone()) {
                    list.ids.push(item.id);
                }
            }
            next = page.next_link;
            // El token viaja con la petición: nunca a un servidor distinto.
            if next.as_ref().is_some_and(|n| n.origin() != mailbox.app.endpoints.api.origin()) {
                return Err(Error::BadResponse(ACTION));
            }
        }
        let Some(oldest) = oldest.filter(|_| found >= SEARCH_CAP) else { return Ok(list) };
        // Un día de más porque la búsqueda va por días enteros y no dice en qué zona horaria; `seen` quita repetidos.
        let day = oldest.date_naive() + Days::new(1);
        if until.is_some_and(|u| day >= u) {
            list.truncated = true;
            return Ok(list);
        }
        until = Some(day);
    }
}

fn search_url(mailbox: &Mailbox, clause: &str, until: Option<NaiveDate>) -> Result<Url> {
    // Graph exige que toda la expresión vaya entre comillas dobles.
    let search = match until {
        Some(day) => format!("\"({clause}) AND received<={day}\""),
        None => format!("\"{clause}\""),
    };
    let mut url = mailbox.url(&["messages"])?;
    url.query_pairs_mut()
        .append_pair("$search", &search)
        .append_pair("$select", "id,receivedDateTime")
        .append_pair("$top", PAGE_SIZE);
    Ok(url)
}

#[derive(Deserialize)]
struct FileInfo {
    id: String,
    #[serde(rename = "@odata.type")]
    kind: Option<String>,
    name: Option<String>,
    #[serde(rename = "contentType")]
    content_type: Option<String>,
}

impl FileInfo {
    /// Un enlace a OneDrive o un correo adjunto no tienen bytes que descargar.
    fn is_pdf_file(&self) -> bool {
        self.kind.as_deref().is_none_or(|k| k == "#microsoft.graph.fileAttachment")
            && decode::is_pdf(
                self.content_type.as_deref().unwrap_or_default(),
                self.name.as_deref().unwrap_or_default(),
            )
    }
}

pub(super) async fn message(mailbox: &Mailbox, id: &str) -> Result<RawEmail> {
    #[derive(Deserialize)]
    struct Address {
        name: Option<String>,
        address: Option<String>,
    }
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Sender {
        email_address: Option<Address>,
    }
    #[derive(Deserialize)]
    struct Body {
        content: Option<String>,
    }
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Message {
        from: Option<Sender>,
        subject: Option<String>,
        body: Option<Body>,
        received_date_time: Option<DateTime<Utc>>,
        #[serde(default)]
        attachments: Vec<FileInfo>,
        #[serde(default)]
        internet_message_headers: Vec<Header>,
    }
    #[derive(Deserialize)]
    struct Header {
        name: String,
        value: Option<String>,
    }
    const ACTION: &str = "leer un correo de Outlook";

    let mut url = mailbox.url(&["messages", id])?;
    url.query_pairs_mut()
        .append_pair("$select", "from,subject,body,receivedDateTime,internetMessageHeaders")
        .append_pair("$expand", "attachments($select=id,name,contentType)");
    let message: Message = mailbox.get(url, ACTION).await?.json(ACTION)?;

    let mut attachments = Vec::new();
    for file in message.attachments.into_iter().filter(FileInfo::is_pdf_file) {
        attachments.push(Attachment {
            data: download(mailbox, id, &file.id).await?,
            filename: file.name.unwrap_or_else(|| "adjunto.pdf".into()),
            content_type: file.content_type.unwrap_or_default(),
        });
    }
    let address = message.from.and_then(|f| f.email_address);
    let from = address.map(|a| decode::from_header(a.name.as_deref(), a.address.as_deref())).unwrap_or_default();
    let headers = message.internet_message_headers.iter().map(|h| (h.name.as_str(), h.value.as_deref().unwrap_or_default()));
    Ok(RawEmail {
        unproven_sender: sender::is_unproven(&from, sender::outlook_result(headers)),
        from,
        subject: message.subject.unwrap_or_default(),
        // Graph ya elige HTML o, si el correo no lo trae, texto.
        body: message.body.and_then(|b| b.content).unwrap_or_default(),
        received_at: message.received_date_time,
        attachments,
    })
}

async fn download(mailbox: &Mailbox, message: &str, attachment: &str) -> Result<Vec<u8>> {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct File {
        content_bytes: Option<String>,
    }
    const ACTION: &str = "descargar un adjunto de Outlook";
    let url = mailbox.url(&["messages", message, "attachments", attachment])?;
    let file: File = mailbox.get(url, ACTION).await?.json(ACTION)?;
    file.content_bytes.as_deref().and_then(decode::base64).ok_or(Error::BadResponse(ACTION))
}
