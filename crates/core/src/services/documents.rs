//! Todo lo que entra a Caudal (correos y archivos) y qué se hizo con ello.
//!
//! Si un parser lo reconoce, se convierte solo. Si no, el texto queda guardado
//! para que lo interprete el agente del usuario (ver `proposals`).

use crate::dates::to_iso;
use crate::db::new_id;
use crate::error::{Error, Result};
use crate::models::{instant_column, text_enum, MovementKind, MovementSource};
use crate::parsers::{self, CardContent, Outcome, ParsedMovement, ParserDeps, RawEmail, UserIgnoreRule};
use crate::services::movements::{self, NewMovement};
use crate::services::statement_import::Separate;
use crate::services::{attachments, donation_receipts, fx};
use crate::text::same_merchant;
use crate::Db;
use chrono::{DateTime, Utc};
use rusqlite::{params, OptionalExtension, Row};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::path::Path;

/// Cuánto de un documento lee el agente por vez: recortan las respuestas largas, y
/// es mejor por partes que cortado.
pub const PAGE_CHARS: usize = 20_000;

/// Alcanza para miles de filas. Si algo lo pasa, se dice en el propio texto.
const MAX_BODY_CHARS: usize = 1_000_000;
const CUT: &str = "\n\n[Caudal guardó solo hasta aquí: el documento es más largo. Divídelo para leer el resto.]";
/// Marca los correos cuyo remitente no se pudo comprobar.
const UNPROVEN_RULE: &str = "remitente-sin-comprobar";
pub const MAX_FILE_BYTES: usize = 20 * 1024 * 1024;

text_enum!(DocumentStatus {
    /// Ningún parser lo reconoce: espera al agente.
    NeedsAgent = "needs_agent",
    /// El agente propuso algo que falta aprobar.
    Proposed = "proposed",
    Done = "done",
    Ignored = "ignored",
    /// Un parser lo reconoció y no pudo leerlo.
    Failed = "failed",
});
text_enum!(DocumentSource { File = "file", Email = "email" });

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Document {
    pub id: String,
    pub source: DocumentSource,
    pub filename: Option<String>,
    pub content_type: String,
    pub sender: Option<String>,
    pub subject: Option<String>,
    pub received_at: DateTime<Utc>,
    #[serde(skip)]
    pub body: String,
    /// Ruta relativa a la carpeta de datos, si se conserva el original.
    #[serde(skip)]
    pub path: Option<String>,
    pub status: DocumentStatus,
    pub matched_by: Option<String>,
    pub error: Option<String>,
}

impl Document {
    pub fn title(&self) -> String {
        self.subject.clone().or_else(|| self.filename.clone()).unwrap_or_else(|| "Documento sin nombre".into())
    }
    /// Lo que hay que saber antes de creerle.
    pub fn warning(&self) -> Option<&'static str> {
        (self.matched_by.as_deref() == Some(UNPROVEN_RULE))
            .then_some("Tu correo no pudo comprobar que lo mandó quien dice: puede ser falso.")
    }
    pub fn is_image(&self) -> bool {
        self.content_type.starts_with("image/")
    }
}

fn from_row(r: &Row<'_>) -> rusqlite::Result<Document> {
    Ok(Document {
        id: r.get("id")?,
        source: r.get("source")?,
        filename: r.get("filename")?,
        content_type: r.get("content_type")?,
        sender: r.get("sender")?,
        subject: r.get("subject")?,
        received_at: instant_column(r, "received_at")?,
        body: r.get("body")?,
        path: r.get("path")?,
        status: r.get("status")?,
        matched_by: r.get("matched_by")?,
        error: r.get("error")?,
    })
}

pub fn get(db: &Db, id: &str) -> Result<Document> {
    db.conn
        .query_row("select * from documents where id = ?1", [id], from_row)
        .optional()?
        .ok_or_else(|| Error::not_found("El documento ya no existe"))
}

/// Los más recientes primero; sin `status`, todos.
pub fn list(db: &Db, status: Option<DocumentStatus>, limit: usize) -> Result<Vec<Document>> {
    let mut st = db.conn.prepare_cached(
        "select * from documents where ?1 is null or status = ?1 order by received_at desc, rowid desc limit ?2",
    )?;
    let rows = st.query_map(params![status, limit as i64], from_row)?.collect::<rusqlite::Result<_>>()?;
    Ok(rows)
}

pub fn count(db: &Db, status: DocumentStatus) -> Result<i64> {
    Ok(db.conn.query_row("select count(*) from documents where status = ?1", [status], |r| r.get(0))?)
}

pub fn set_status(db: &Db, id: &str, status: DocumentStatus, note: Option<&str>) -> Result<()> {
    db.conn.execute("update documents set status = ?1, error = ?2 where id = ?3", params![status, note, id])?;
    Ok(())
}

/// Los que se leyeron a medias: `error` dice qué faltó.
pub fn incomplete(db: &Db) -> Result<Vec<Document>> {
    let mut st = db.conn.prepare_cached("select * from documents where status = 'done' and error is not null order by received_at desc")?;
    let rows = st.query_map([], from_row)?.collect::<rusqlite::Result<_>>()?;
    Ok(rows)
}

/// La persona ya completó lo que faltaba.
pub fn completed(db: &Db, id: &str) -> Result<()> {
    db.conn.execute("update documents set error = null where id = ?1 and status = 'done'", [id])?;
    Ok(())
}

/// Borra el registro (no los movimientos que salieron de él) y su archivo.
pub fn delete(db: &Db, data_dir: &Path, id: &str) -> Result<()> {
    let doc = get(db, id)?;
    db.conn.execute("delete from documents where id = ?1", [id])?;
    if let Some(path) = doc.path {
        let _ = std::fs::remove_file(data_dir.join(path));
    }
    Ok(())
}

/// Al abrir la app: de lo descartado y de lo terminado no se guarda el contenido, solo
/// lo justo para no volver a traerlo. La foto de la que salió un movimiento queda como
/// su comprobante.
pub fn forget_contents(db: &Db, data_dir: &Path) -> Result<()> {
    let settled = [DocumentStatus::Ignored, DocumentStatus::Done];
    let mut st = db.conn.prepare(
        "select * from documents where status in (?1, ?2) and (body <> '' or path is not null)",
    )?;
    let list = st.query_map(settled, from_row)?.collect::<rusqlite::Result<Vec<_>>>()?;
    for d in list {
        if let Some(file) = d.path.as_ref().map(|p| data_dir.join(p)).filter(|f| f.is_file()) {
            let mut st = db.conn.prepare_cached(
                "select id from movements m where document_id = ?1
                    and not exists (select 1 from attachments a where a.movement_id = m.id)",
            )?;
            let movements = st.query_map([&d.id], |r| r.get(0))?.collect::<rusqlite::Result<Vec<String>>>()?;
            let content = std::fs::read(&file)?;
            for id in movements {
                attachments::add(db, data_dir, &id, d.filename.as_deref().unwrap_or("foto"), &content)?;
            }
            std::fs::remove_file(file)?;
        }
        db.conn.execute("update documents set body = '', path = null where id = ?1", [&d.id])?;
    }
    Ok(())
}

/// Cuáles de estos ids de buzón ya no hay que volver a traer. Los que fallaron
/// sí: puede que ahora exista la clave que faltaba.
pub fn known_ids(db: &Db, external_ids: &[String]) -> Result<std::collections::HashSet<String>> {
    let mut st = db.conn.prepare(
        "select external_id from documents
          where external_id in (select value from json_each(?1)) and status <> 'failed'",
    )?;
    let ids = st
        .query_map([serde_json::to_string(external_ids)?], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    Ok(ids)
}

/// Los correos de un buzón (`prefix`) que fallaron, para volver a intentarlos.
pub fn failed_ids(db: &Db, prefix: &str) -> Result<Vec<String>> {
    let mut st = db.conn.prepare(
        "select external_id from documents where status = 'failed' and substr(external_id, 1, length(?1)) = ?1",
    )?;
    let ids = st.query_map([prefix], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
    Ok(ids)
}

/// Pasa al agente uno que un parser no pudo leer.
pub fn hand_to_agent(db: &Db, id: &str) -> Result<()> {
    if get(db, id)?.status != DocumentStatus::Failed {
        return Err(Error::invalid("Ese documento ya se procesó"));
    }
    set_status(db, id, DocumentStatus::NeedsAgent, None)
}

pub fn file_id(bytes: &[u8]) -> String {
    Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect()
}

struct New<'a> {
    source: DocumentSource,
    external_id: &'a str,
    filename: Option<&'a str>,
    content_type: &'a str,
    sender: Option<&'a str>,
    subject: Option<&'a str>,
    received_at: DateTime<Utc>,
}

/// Crea o actualiza (al reprocesar) el registro. Devuelve su id.
fn record(
    db: &Db,
    new: &New<'_>,
    status: DocumentStatus,
    matched_by: Option<&str>,
    error: Option<&str>,
    body: &str,
) -> Result<String> {
    // El contenido solo se guarda si alguien tendrá que leerlo.
    let keep = matches!(status, DocumentStatus::NeedsAgent | DocumentStatus::Failed);
    let body = match body.char_indices().nth(MAX_BODY_CHARS) {
        _ if !keep => String::new(),
        Some((end, _)) => format!("{}{CUT}", &body[..end]),
        None => body.to_owned(),
    };
    Ok(db.conn.query_row(
        "insert into documents (id, source, external_id, filename, content_type, sender, subject, received_at, body,
                                status, matched_by, error, created_at)
         values (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)
         on conflict (external_id) do update set
           status = excluded.status, matched_by = excluded.matched_by, error = excluded.error, body = excluded.body
         returning id",
        params![
            new_id(),
            new.source,
            new.external_id,
            new.filename,
            new.content_type,
            new.sender,
            new.subject,
            to_iso(new.received_at),
            body,
            status,
            matched_by,
            error,
            db.now_iso()
        ],
        |r| r.get(0),
    )?)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Ingested {
    pub document_id: String,
    pub status: DocumentStatus,
    pub created: usize,
}

const DUPLICATE_RULE: &str = "duplicado-de-otro-correo";
const DUPLICATE_WINDOW_SECS: i64 = 120;

/// Una compra puede avisar con dos correos distintos ("Constancia de pago" y
/// "realizaste un consumo"). El asunto distinto es lo que separa eso de dos
/// compras iguales hechas con un minuto de diferencia.
fn is_duplicate(db: &Db, m: &ParsedMovement, external_id: &str, subject: &str) -> Result<bool> {
    let window = chrono::Duration::seconds(DUPLICATE_WINDOW_SECS);
    let mut st = db.conn.prepare_cached(
        "select m.counterparty from movements m join documents d on d.id = m.document_id
          where m.source = 'email' and m.kind = ?1 and m.amount = ?2 and m.currency = ?3 and m.provider = ?4
            and d.external_id <> ?5 and fold(d.subject) <> fold(?6) and m.occurred_at between ?7 and ?8",
    )?;
    let others = st
        .query_map(
            params![
                m.kind,
                m.amount,
                m.currency,
                m.provider,
                external_id,
                subject,
                to_iso(m.occurred_at - window),
                to_iso(m.occurred_at + window)
            ],
            |r| r.get::<_, Option<String>>(0),
        )?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(others.iter().any(|c| same_merchant(c.as_deref(), m.counterparty.as_deref())))
}

/// El mismo estado de tarjeta puede llegar como archivo y por correo, con bytes
/// distintos: lo que lo identifica son sus filas.
fn card_reference(items: &[ParsedMovement]) -> String {
    let mut hash = Sha256::new();
    for m in items {
        let who = m.counterparty.as_deref().unwrap_or_default();
        hash.update(format!("{}|{}|{}|{}|{who}\n", m.provider, to_iso(m.occurred_at), m.currency.code(), m.amount));
    }
    let hex: String = hash.finalize().iter().take(16).map(|b| format!("{b:02x}")).collect();
    format!("tarjeta:{hex}")
}

fn insert_all(
    db: &Db,
    document_id: &str,
    source: MovementSource,
    items: Vec<ParsedMovement>,
    is_card: bool,
) -> Result<usize> {
    let mut created = 0;
    let statement = is_card.then(|| card_reference(&items));
    for (row, m) in items.into_iter().enumerate() {
        let new = NewMovement {
            currency: m.currency,
            source,
            provider: Some(m.provider),
            counterparty: m.counterparty,
            occurred_at: Some(m.occurred_at),
            document: Some((document_id.to_owned(), row as i64)),
            statement: statement.clone().map(|reference| (reference, row as i64)),
            ..NewMovement::new(m.kind, m.amount)
        };
        created += usize::from(movements::insert(db, new)?.is_some());
    }
    Ok(created)
}

/// Procesa un correo. Volver a pasarle el mismo no duplica movimientos.
pub fn ingest_email(db: &Db, external_id: &str, email: &RawEmail, deps: &dyn ParserDeps) -> Result<Ingested> {
    let outcome = parsers::interpret_email(email, &ignore_rules(db)?, deps);
    let new = New {
        source: DocumentSource::Email,
        external_id,
        filename: None,
        content_type: "text/html",
        sender: Some(&email.from),
        subject: Some(&email.subject),
        received_at: email.received_at.unwrap_or_else(|| db.now()),
    };
    let done = |status, matched: Option<&str>, error: Option<&str>| {
        let body = parsers::email_text(&email.body);
        record(db, &new, status, matched, error, &body)
    };
    db.tx(|| {
        let mut created = 0;
        let (status, document_id) = match outcome {
            Outcome::Movements { matched_by, movements, .. } if movements.is_empty() => {
                (DocumentStatus::NeedsAgent, done(DocumentStatus::NeedsAgent, Some(&matched_by), None)?)
            }
            Outcome::Movements { matched_by, movements, notice } => {
                let duplicate = match movements.as_slice() {
                    [only] => is_duplicate(db, only, external_id, &email.subject)?,
                    _ => false,
                };
                if duplicate {
                    (DocumentStatus::Ignored, done(DocumentStatus::Ignored, Some(DUPLICATE_RULE), None)?)
                } else {
                    let id = done(DocumentStatus::Done, Some(&matched_by), notice.as_deref())?;
                    let is_card = parsers::is_card_statement(&matched_by);
                    created = insert_all(db, &id, MovementSource::Email, movements, is_card)?;
                    (DocumentStatus::Done, id)
                }
            }
            // El dinero ya llega por el aviso del banco: el recibo solo lo documenta.
            Outcome::Receipt { matched_by, receipt } => {
                let id = done(DocumentStatus::Done, Some(&matched_by), None)?;
                donation_receipts::save(db, &id, &receipt)?;
                (DocumentStatus::Done, id)
            }
            Outcome::Ignored { matched_by } => {
                (DocumentStatus::Ignored, done(DocumentStatus::Ignored, Some(&matched_by), None)?)
            }
            Outcome::Failed { matched_by, reason } => {
                (DocumentStatus::Failed, done(DocumentStatus::Failed, Some(&matched_by), Some(&reason))?)
            }
            Outcome::Unknown => {
                let rule = email.unproven_sender.then_some(UNPROVEN_RULE);
                (DocumentStatus::NeedsAgent, done(DocumentStatus::NeedsAgent, rule, None)?)
            }
        };
        Ok(Ingested { document_id, status, created })
    })
}

/// Qué hay en un archivo que el usuario soltó en la app.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FileContent {
    /// Estado de ahorros: se muestra lo que haría y se confirma antes de importar.
    /// Con las filas que, según la persona, no son el movimiento que se les parece.
    Account(parsers::AccountStatement, Separate),
    /// Estado de tarjeta con sus consumos.
    Card(CardContent),
    /// Texto sin formato conocido.
    Text(String),
}

/// Interpreta un PDF sin guardar nada.
pub fn read_pdf(pdf: &[u8], password: Option<&str>, deps: &dyn ParserDeps) -> Result<FileContent> {
    let text = deps.pdf_layout(pdf, password).map_err(Error::Invalid)?;
    if let Some(statement) = parsers::parse_account_statement(&text) {
        return statement.map(|s| FileContent::Account(s, Separate::new())).map_err(Error::Invalid);
    }
    if let Some(card) = parsers::parse_card_statement(&text) {
        return card.map(FileContent::Card).map_err(Error::Invalid);
    }
    Ok(FileContent::Text(text))
}

/// Registra un archivo ya interpretado y crea lo que corresponda. El original
/// solo se conserva cuando el agente va a necesitar verlo.
pub fn ingest_file(
    db: &Db,
    data_dir: &Path,
    filename: &str,
    content_type: &str,
    bytes: &[u8],
    content: FileContent,
) -> Result<Ingested> {
    if bytes.is_empty() || bytes.len() > MAX_FILE_BYTES {
        return Err(Error::invalid("El archivo está vacío o pesa más de 20 MB"));
    }
    let external_id = file_id(bytes);
    let new = New {
        source: DocumentSource::File,
        external_id: &external_id,
        filename: Some(filename),
        content_type,
        sender: None,
        subject: None,
        received_at: db.now(),
    };
    let previous: Option<(String, DocumentStatus)> = db
        .conn
        .query_row("select id, status from documents where external_id = ?1", [&external_id], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .optional()?;
    db.tx(|| match content {
        FileContent::Account(statement, separate) => {
            let id = record(db, &new, DocumentStatus::Done, Some("estado-de-cuenta"), None, "")?;
            let summary = super::statement_import::import(db, &statement, &separate)?;
            Ok(Ingested {
                document_id: id,
                status: DocumentStatus::Done,
                created: summary.created + summary.created_excluded,
            })
        }
        FileContent::Card(card) => {
            let id = record(db, &new, DocumentStatus::Done, Some("estado-de-tarjeta"), card.notice.as_deref(), "")?;
            let created = insert_all(db, &id, MovementSource::Statement, card.movements, true)?;
            Ok(Ingested { document_id: id, status: DocumentStatus::Done, created })
        }
        FileContent::Text(text) => {
            // El mismo archivo otra vez: se conserva lo que el agente ya propuso.
            if let Some((document_id, status)) = previous {
                return Ok(Ingested { document_id, status, created: 0 });
            }
            let id = record(db, &new, DocumentStatus::NeedsAgent, None, None, &text)?;
            // Una imagen no tiene texto: el agente necesita el original.
            if content_type.starts_with("image/") {
                // Con su extensión, para que el sistema sepa con qué abrirla.
                let kind = content_type.trim_start_matches("image/");
                let relative = format!("documentos/{id}.{}", if kind == "jpeg" { "jpg" } else { kind });
                std::fs::create_dir_all(data_dir.join("documentos"))?;
                std::fs::write(data_dir.join(&relative), bytes)?;
                db.conn.execute("update documents set path = ?1 where id = ?2", [&relative, &id])?;
            }
            Ok(Ingested { document_id: id, status: DocumentStatus::NeedsAgent, created: 0 })
        }
    })
}

// Correos que el usuario decidió ignorar ------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct IgnoreRule {
    pub id: String,
    pub from_domain: String,
    pub subject_contains: String,
}

pub fn list_ignore_rules(db: &Db) -> Result<Vec<IgnoreRule>> {
    let mut st =
        db.conn.prepare("select id, from_domain, subject_contains from email_ignore_rules order by created_at, rowid")?;
    let rows = st
        .query_map([], |r| Ok(IgnoreRule { id: r.get(0)?, from_domain: r.get(1)?, subject_contains: r.get(2)? }))?
        .collect::<rusqlite::Result<_>>()?;
    Ok(rows)
}

fn ignore_rules(db: &Db) -> Result<Vec<UserIgnoreRule>> {
    Ok(list_ignore_rules(db)?
        .into_iter()
        .map(|r| UserIgnoreRule {
            name: format!("regla:{}", r.id),
            from_domain: r.from_domain,
            subject_contains: r.subject_contains,
        })
        .collect())
}

/// Dominio de "Nombre <algo@dominio>".
pub fn sender_domain(from: &str) -> Option<String> {
    let (_, rest) = from.rsplit_once('@')?;
    let domain: String = rest.chars().take_while(|c| !c.is_whitespace() && *c != '>').collect();
    (!domain.is_empty()).then(|| domain.to_lowercase())
}

/// "No volver a mostrar correos así": crea la regla y la aplica a los que
/// estaban pendientes. Devuelve cuántos sacó de la bandeja.
pub fn ignore_like(db: &Db, document_id: &str, subject_contains: &str) -> Result<usize> {
    let doc = get(db, document_id)?;
    let domain = doc
        .sender
        .as_deref()
        .and_then(sender_domain)
        .ok_or_else(|| Error::invalid("Este documento no es un correo"))?;
    let subject = subject_contains.trim();
    if subject.chars().count() < 4 {
        return Err(Error::invalid("Escribe al menos 4 letras del asunto"));
    }
    db.tx(|| {
        db.conn.execute(
            "insert into email_ignore_rules (id, from_domain, subject_contains, created_at) values (?1, ?2, ?3, ?4)",
            params![new_id(), domain, subject, db.now_iso()],
        )?;
        let needle = crate::text::fold(subject);
        let mut n = 0;
        for d in list(db, None, usize::MAX >> 1)? {
            let pending = matches!(d.status, DocumentStatus::NeedsAgent | DocumentStatus::Failed);
            let same_sender = d.sender.as_deref().and_then(sender_domain).as_deref() == Some(domain.as_str());
            if pending && same_sender && crate::text::fold(d.subject.as_deref().unwrap_or_default()).contains(&needle) {
                set_status(db, &d.id, DocumentStatus::Ignored, None)?;
                n += 1;
            }
        }
        Ok(n)
    })
}

pub fn delete_ignore_rule(db: &Db, id: &str) -> Result<()> {
    db.conn.execute("delete from email_ignore_rules where id = ?1", [id])?;
    Ok(())
}

/// Tras sincronizar: tasas ya conocidas y recibos que esperaban su pago.
pub fn after_sync(db: &Db) -> Result<()> {
    fx::fill(db)?;
    donation_receipts::link_pending(db)?;
    Ok(())
}

/// Movimientos que ya existen y podrían ser el mismo que se está por crear.
pub fn similar(
    db: &Db,
    kind: MovementKind,
    amount: crate::money::Cents,
    currency: crate::money::Currency,
    at: DateTime<Utc>,
) -> Result<Vec<crate::models::Movement>> {
    let days = chrono::Duration::days(2);
    let filter = movements::Filter {
        kind: Some(kind),
        currency: Some(currency),
        from: Some(at - days),
        to: Some(at + days),
        ..Default::default()
    };
    Ok(movements::list(db, &filter)?.into_iter().filter(|m| m.amount == amount).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dates::from_iso;
    use crate::money::{Cents, Currency};
    use crate::parsers::Attachment;
    use crate::services::movements::Filter;

    struct NoPdf;
    impl ParserDeps for NoPdf {
        fn pdf_layout(&self, _: &[u8], _: Option<&str>) -> std::result::Result<String, String> {
            Err("No se pudo leer el PDF".into())
        }
        fn pdf_raw_first_page(&self, _: &[u8]) -> std::result::Result<String, String> {
            Err("No se pudo leer el PDF".into())
        }
        fn statement_secret(&self, _: &str) -> Option<String> {
            None
        }
    }

    fn db() -> Db {
        Db::in_memory().unwrap().with_clock(|| from_iso("2026-07-15T17:00:00Z").unwrap())
    }
    fn fixture(name: &str) -> String {
        std::fs::read_to_string(format!("{}/tests/fixtures/{name}", env!("CARGO_MANIFEST_DIR"))).unwrap()
    }
    fn bank_mail() -> RawEmail {
        RawEmail {
            from: "BCP Notificaciones <notificaciones@notificacionesbcp.com.pe>".into(),
            subject: "Realizaste un consumo con tu Tarjeta de Débito BCP - Servicio de Notificaciones BCP".into(),
            body: fixture("bcp-debito-email.txt"),
            ..Default::default()
        }
    }
    fn unknown_mail(subject: &str) -> RawEmail {
        RawEmail {
            from: "Tienda <ventas@tienda.example>".into(),
            subject: subject.into(),
            body: "<p>Gracias por tu compra de <b>S/ 45.00</b></p>".into(),
            ..Default::default()
        }
    }
    fn all(db: &Db) -> Vec<crate::models::Movement> {
        movements::list(db, &Filter::default()).unwrap()
    }

    #[test]
    fn un_correo_que_se_hace_pasar_por_el_banco_no_registra_nada() {
        let db = db();
        let fake = RawEmail { unproven_sender: true, ..bank_mail() };
        let r = ingest_email(&db, "f", &fake, &NoPdf).unwrap();
        assert_eq!((r.status, r.created), (DocumentStatus::NeedsAgent, 0));
        assert!(all(&db).is_empty());
        assert!(get(&db, &r.document_id).unwrap().warning().unwrap().contains("puede ser falso"));
        // El aviso sigue a la vista cuando el agente propone algo.
        set_status(&db, &r.document_id, DocumentStatus::Proposed, None).unwrap();
        assert!(get(&db, &r.document_id).unwrap().warning().is_some());
        let real = ingest_email(&db, "r", &bank_mail(), &NoPdf).unwrap();
        assert!(real.created == 1 && get(&db, &real.document_id).unwrap().warning().is_none());
    }

    #[test]
    fn de_lo_descartado_y_lo_terminado_no_queda_el_contenido() {
        const PNG: &[u8] = b"\x89PNG\r\n\x1a\nfoto";
        let (db, dir) = (db(), tempfile::tempdir().unwrap());
        let photo = |name: &str| {
            let data = [PNG, name.as_bytes()].concat();
            ingest_file(&db, dir.path(), name, "image/png", &data, FileContent::Text(String::new())).unwrap().document_id
        };
        let mail = ingest_email(&db, "m", &unknown_mail("Compra"), &NoPdf).unwrap().document_id;
        let (dropped, used, waiting) = (photo("mala.png"), photo("boleta.png"), photo("nueva.png"));
        let m = movements::create(&db, NewMovement { document: Some((used.clone(), 0)), ..NewMovement::expense(Cents(100)) }).unwrap();
        for (id, status) in [(&mail, DocumentStatus::Ignored), (&dropped, DocumentStatus::Ignored), (&used, DocumentStatus::Done)] {
            set_status(&db, id, status, None).unwrap();
        }
        for _ in 0..2 {
            forget_contents(&db, dir.path()).unwrap();
        }
        let left = |id: &str| get(&db, id).map(|d| (d.body.is_empty(), d.path.is_none())).unwrap();
        assert_eq!((left(&mail), left(&dropped), left(&used), left(&waiting).1), ((true, true), (true, true), (true, true), false));
        assert_eq!(std::fs::read_dir(dir.path().join("documentos")).unwrap().count(), 1);
        let receipts = attachments::list(&db, &m.id).unwrap();
        assert_eq!(receipts.iter().map(|a| a.filename.as_str()).collect::<Vec<_>>(), ["boleta.png"]);
        // Sigue sabiendo que ya lo vio.
        assert_eq!(known_ids(&db, &["m".into()]).unwrap().len(), 1);
    }

    #[test]
    fn un_documento_larguisimo_dice_donde_se_corto() {
        let db = db();
        let body = |n: usize| RawEmail { body: "ñ".repeat(n), ..unknown_mail("Largo") };
        let stored = |id: &str, n| get(&db, &ingest_email(&db, id, &body(n), &NoPdf).unwrap().document_id).unwrap().body;
        assert_eq!(stored("justo", 70_000).chars().count(), 70_000);
        let cut = stored("largo", MAX_BODY_CHARS + 1);
        assert!(cut.ends_with(CUT) && cut.chars().count() == MAX_BODY_CHARS + CUT.chars().count());
    }

    #[test]
    fn un_correo_del_banco_se_convierte_solo_y_no_se_duplica() {
        let db = db();
        let first = ingest_email(&db, "msg-1", &bank_mail(), &NoPdf).unwrap();
        assert_eq!((first.status, first.created), (DocumentStatus::Done, 1));
        let again = ingest_email(&db, "msg-1", &bank_mail(), &NoPdf).unwrap();
        assert_eq!((again.document_id, again.created), (first.document_id.clone(), 0));
        let m = all(&db);
        assert_eq!((m.len(), m[0].source, m[0].reviewed), (1, MovementSource::Email, false));
        // De lo ya convertido no se guarda el contenido del correo.
        assert_eq!(get(&db, &first.document_id).unwrap().body, "");
        assert!(known_ids(&db, &["msg-1".into(), "msg-2".into()]).unwrap().contains("msg-1"));
    }

    #[test]
    fn la_misma_compra_avisada_con_otro_asunto_no_cuenta_dos_veces() {
        let db = db();
        ingest_email(&db, "msg-1", &bank_mail(), &NoPdf).unwrap();
        let other = RawEmail { subject: "Realizaste un consumo - copia".into(), ..bank_mail() };
        let second = ingest_email(&db, "msg-2", &other, &NoPdf).unwrap();
        assert_eq!(second.created, 0);
        // Mismo asunto: son dos compras iguales de verdad.
        let twin = ingest_email(&db, "msg-3", &bank_mail(), &NoPdf).unwrap();
        assert_eq!((twin.status, twin.created, all(&db).len()), (DocumentStatus::Done, 1, 2));
    }

    #[test]
    fn lo_que_nadie_reconoce_espera_al_agente_con_su_texto() {
        let db = db();
        let r = ingest_email(&db, "x", &unknown_mail("Tu pedido"), &NoPdf).unwrap();
        assert_eq!(r.status, DocumentStatus::NeedsAgent);
        let doc = get(&db, &r.document_id).unwrap();
        assert!(doc.body.contains("S/ 45.00") && !doc.body.contains("<b>"), "{}", doc.body);
        assert_eq!(count(&db, DocumentStatus::NeedsAgent).unwrap(), 1);
        assert!(all(&db).is_empty());
    }

    #[test]
    fn un_recibo_que_no_se_pudo_leer_queda_como_fallido() {
        let db = db();
        let mail = RawEmail {
            from: "Tesorería <noreply@acmsnet.org>".into(),
            subject: "Recibo".into(),
            attachments: vec![Attachment {
                filename: "recibo.pdf".into(),
                content_type: "application/pdf".into(),
                data: b"x".to_vec(),
            }],
            ..Default::default()
        };
        let r = ingest_email(&db, "gmail:a@b.c:r", &mail, &NoPdf).unwrap();
        let doc = get(&db, &r.document_id).unwrap();
        assert_eq!((doc.status, doc.error.is_some()), (DocumentStatus::Failed, true));
        // La próxima sincronización lo vuelve a traer.
        assert!(known_ids(&db, &["gmail:a@b.c:r".into()]).unwrap().is_empty());
        assert_eq!(failed_ids(&db, "gmail:a@b.c:").unwrap(), ["gmail:a@b.c:r"]);
        assert!(failed_ids(&db, "gmail:otro@b.c:").unwrap().is_empty());
        hand_to_agent(&db, &r.document_id).unwrap();
        assert!(hand_to_agent(&db, &r.document_id).is_err());
    }

    #[test]
    fn ignorar_correos_parecidos_limpia_la_bandeja_y_los_futuros() {
        let db = db();
        let a = ingest_email(&db, "a", &unknown_mail("Ofertas de julio"), &NoPdf).unwrap();
        ingest_email(&db, "b", &unknown_mail("OFERTAS de agosto"), &NoPdf).unwrap();
        ingest_email(&db, "c", &unknown_mail("Tu pedido"), &NoPdf).unwrap();
        assert!(ignore_like(&db, &a.document_id, "of").is_err());
        assert_eq!(ignore_like(&db, &a.document_id, "ofertas").unwrap(), 2);
        assert_eq!(count(&db, DocumentStatus::NeedsAgent).unwrap(), 1);
        let later = ingest_email(&db, "d", &unknown_mail("Ofertas de setiembre"), &NoPdf).unwrap();
        assert_eq!(later.status, DocumentStatus::Ignored);
        let rule = list_ignore_rules(&db).unwrap().remove(0);
        assert_eq!(rule.from_domain, "tienda.example");
        delete_ignore_rule(&db, &rule.id).unwrap();
    }

    #[test]
    fn un_archivo_de_imagen_guarda_el_original_para_el_agente() {
        let (db, dir) = (db(), tempfile::tempdir().unwrap());
        let content = || FileContent::Text(String::new());
        let r = ingest_file(&db, dir.path(), "boleta.png", "image/png", b"png", content()).unwrap();
        let doc = get(&db, &r.document_id).unwrap();
        let path = dir.path().join(doc.path.clone().unwrap());
        assert!(doc.is_image() && path.is_file());
        // El mismo archivo otra vez es el mismo documento.
        let again = ingest_file(&db, dir.path(), "otra.png", "image/png", b"png", content()).unwrap();
        assert_eq!(again.document_id, r.document_id);
        assert!(ingest_file(&db, dir.path(), "vacio.png", "image/png", b"", content()).is_err());
        delete(&db, dir.path(), &r.document_id).unwrap();
        assert!(!path.exists() && get(&db, &r.document_id).is_err());
    }

    #[test]
    fn un_estado_de_tarjeta_crea_sus_consumos_una_sola_vez() {
        let (db, dir) = (db(), tempfile::tempdir().unwrap());
        let item = ParsedMovement {
            kind: MovementKind::Expense,
            amount: Cents(2500),
            currency: Currency::Pen,
            occurred_at: db.now(),
            provider: "iO".into(),
            counterparty: Some("CAFE".into()),
        };
        // Dos cafés iguales el mismo día son dos consumos.
        let notice = Some("Trae 1 consumo en cuotas".to_owned());
        let card = FileContent::Card(CardContent { movements: vec![item.clone(), item], notice });
        let r = ingest_file(&db, dir.path(), "eecc.pdf", "application/pdf", b"%PDF", card.clone()).unwrap();
        let again_card = card.clone();
        assert_eq!((r.status, r.created), (DocumentStatus::Done, 2));
        let again = ingest_file(&db, dir.path(), "eecc.pdf", "application/pdf", b"%PDF", card).unwrap();
        assert_eq!((again.created, all(&db).len()), (0, 2));
        // El que llega por correo es el mismo estado, aunque el archivo tenga otros bytes.
        let other = ingest_file(&db, dir.path(), "otro.pdf", "application/pdf", b"%PDF-2", again_card).unwrap();
        assert_ne!(other.document_id, r.document_id);
        assert_eq!((other.created, all(&db).len()), (0, 2));
        // Lo que no se pudo leer queda a la vista hasta que la persona lo resuelva.
        assert_eq!(incomplete(&db).unwrap()[0].error.as_deref(), Some("Trae 1 consumo en cuotas"));
        completed(&db, &r.document_id).unwrap();
        completed(&db, &other.document_id).unwrap();
        assert!(incomplete(&db).unwrap().is_empty());
    }

    #[test]
    fn dominio_del_remitente() {
        assert_eq!(sender_domain("Ana <ana@Correo.example>").as_deref(), Some("correo.example"));
        assert_eq!(sender_domain("sin arroba"), None);
    }
}
