//! Conectar buzones y traer los correos de los bancos.

use super::parser_deps;
use caudal_core::parsers;
use caudal_core::services::documents::{self, DocumentStatus};
use caudal_core::services::donation_receipts;
use caudal_core::services::mailboxes::{self, Mailbox};
use caudal_core::Db;
use caudal_net::error::Error;
use caudal_net::mailbox::Mailbox as Remote;
use caudal_net::oauth::{authorize, MailApp};
use caudal_net::secrets::Secrets;
use caudal_net::Provider;
use futures_util::StreamExt;
use std::time::Duration;
use tokio::sync::mpsc::UnboundedSender;

/// Remitentes que la persona agregó a los bancos conocidos.
pub const EXTRA_SENDERS: &str = "mail.extra_senders";
const LOGIN_TIMEOUT: Duration = Duration::from_secs(5 * 60);
/// Un correo puede aparecer en el buzón un poco después de su fecha.
const OVERLAP: chrono::Duration = chrono::Duration::days(2);
const PARALLEL: usize = 6;

pub fn client_id_key(provider: Provider) -> String {
    format!("mail.{}.client_id", provider.as_str())
}
/// Marca de que Google ya tiene su secreto en el llavero.
pub const HAS_GOOGLE_SECRET: &str = "mail.gmail.has_secret";
fn client_secret_key(provider: Provider) -> String {
    format!("{}-cliente", provider.as_str())
}
fn token_key(provider: &str, email: &str) -> String {
    format!("{provider}:{email}")
}

pub fn client_id(db: &Db, provider: Provider) -> String {
    db.setting(&client_id_key(provider)).ok().flatten().unwrap_or_default()
}

/// Guarda la credencial OAuth propia de la persona. El secreto vacío no cambia
/// el que ya estaba.
pub fn set_client(db: &Db, provider: Provider, id: &str, secret: &str) -> Result<(), String> {
    if !secret.trim().is_empty() {
        Secrets::from_env().set(&client_secret_key(provider), secret.trim()).map_err(|e| e.to_string())?;
        db.set_setting(HAS_GOOGLE_SECRET, &true).map_err(|e| e.to_string())?;
    }
    db.set_setting(&client_id_key(provider), &id.trim()).map_err(|e| e.to_string())
}

fn mail_app(db: &Db, secrets: &Secrets, provider: Provider) -> Result<MailApp, Error> {
    let id = client_id(db, provider);
    let app = match provider {
        Provider::Gmail => MailApp::gmail(&id, secrets.get(&client_secret_key(provider))?.as_deref()),
        Provider::Outlook => MailApp::outlook(&id),
    }?;
    #[cfg(feature = "e2e")]
    if let Some(endpoints) = fake_endpoints() {
        return Ok(app.with_endpoints(endpoints));
    }
    Ok(app)
}

/// En las pruebas, un proveedor de correo de mentira en esta misma computadora.
#[cfg(feature = "e2e")]
fn fake_endpoints() -> Option<caudal_net::oauth::Endpoints> {
    let base = std::env::var("CAUDAL_E2E_MAIL").ok()?;
    let url = |path: &str| format!("{base}/{path}").parse().expect("dirección de prueba");
    Some(caudal_net::oauth::Endpoints { authorize: url("authorize"), token: url("token"), api: url("api/me") })
}

/// Pide permiso en el navegador y deja el buzón conectado. Devuelve su dirección.
pub async fn connect(db: Db, provider: Provider) -> Result<String, String> {
    let work = async {
        let secrets = Secrets::from_env();
        let app = mail_app(&db, &secrets, provider)?;
        let tokens = authorize(&app, LOGIN_TIMEOUT, |url| crate::opener::open(url.as_str())).await?;
        let remote = Remote::from_tokens(app, tokens);
        let email = remote.email().await?.to_lowercase();
        secrets.set(&token_key(provider.as_str(), &email), &remote.refresh_token().await)?;
        Ok::<_, Error>(email)
    };
    let email = work.await.map_err(|e| e.to_string())?;
    mailboxes::connect(&db, provider.as_str(), &email).map_err(|e| e.to_string())?;
    Ok(email)
}

pub fn disconnect(db: &Db, mailbox: &Mailbox) -> Result<(), String> {
    Secrets::from_env().delete(&token_key(&mailbox.provider, &mailbox.email)).map_err(|e| e.to_string())?;
    mailboxes::disconnect(db, &mailbox.id).map_err(|e| e.to_string())
}

/// Bancos conocidos más los que agregó la persona. Los recibos de donación, solo si
/// ya los usa: Caudal no pregunta por ellos en el buzón de todos.
fn senders(db: &Db) -> Vec<String> {
    let mut extra: Vec<String> = db.setting(EXTRA_SENDERS).ok().flatten().unwrap_or_default();
    let donations = parsers::DONATION_SENDER.to_owned();
    if !extra.contains(&donations) && donation_receipts::any(db).unwrap_or(false) {
        extra.push(donations);
    }
    parsers::known_sender_domains().into_iter().map(str::to_owned).chain(extra).collect()
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Report {
    pub created: usize,
    pub waiting: usize,
    pub failed: usize,
    /// Buzones con tanto correo que no se alcanzó a mirar lo más antiguo.
    pub truncated: bool,
    /// (buzón, qué pasó)
    pub errors: Vec<(String, String)>,
}

/// Correos leídos de los que hay que leer.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Progress {
    pub done: usize,
    pub total: usize,
}

/// Microsoft cambia el permiso en cada renovación y el anterior caduca: se guarda
/// aunque la búsqueda haya fallado a medio camino.
async fn keep_token(remote: &Remote, secrets: &Secrets, key: &str, before: &str) -> Result<(), Error> {
    let latest = remote.refresh_token().await;
    if latest != before {
        secrets.set(key, &latest)?;
    }
    Ok(())
}

/// Sincroniza todos los buzones. El problema de uno no detiene a los demás.
pub async fn sync(db: Db, progress: UnboundedSender<Progress>) -> Result<Report, String> {
    let mut report = Report::default();
    for mailbox in mailboxes::list(&db).map_err(|e| e.to_string())? {
        if mailbox.needs_reconnect {
            continue;
        }
        if let Err(e) = sync_one(&db, &mailbox, &mut report, &progress).await {
            let reconnect = matches!(e, Error::Reconnect { .. } | Error::MissingPermission(_));
            mailboxes::failed(&db, &mailbox.id, &e.to_string(), reconnect).map_err(|e| e.to_string())?;
            report.errors.push((mailbox.email, e.to_string()));
        }
    }
    documents::after_sync(&db).map_err(|e| e.to_string())?;
    Ok(report)
}

async fn sync_one(
    db: &Db,
    mailbox: &Mailbox,
    report: &mut Report,
    progress: &UnboundedSender<Progress>,
) -> Result<(), Error> {
    let provider = Provider::parse(&mailbox.provider).ok_or_else(|| Error::Config("Buzón desconocido".into()))?;
    let secrets = Secrets::from_env();
    let key = token_key(&mailbox.provider, &mailbox.email);
    let token = secrets.get(&key)?.ok_or(Error::Reconnect { provider, code: "sin permiso guardado".into() })?;
    let remote = Remote::new(mail_app(db, &secrets, provider)?, &token);
    let read = read_mailbox(db, mailbox, &remote, report, progress).await;
    read.and(keep_token(&remote, &secrets, &key, &token).await)
}

async fn read_mailbox(
    db: &Db,
    mailbox: &Mailbox,
    remote: &Remote,
    report: &mut Report,
    progress: &UnboundedSender<Progress>,
) -> Result<(), Error> {
    let core = |e: caudal_core::Error| Error::Config(e.to_string());
    let started = db.now();
    let senders = senders(db);
    // De los remitentes agregados después falta todo el historial, no solo lo nuevo.
    let (fresh, seen): (Vec<&String>, Vec<_>) = senders.iter().partition(|s| mailbox.needs_history(s));
    let recent = remote.list(&seen, mailbox.synced_through.map(|t| t - OVERLAP)).await?;
    let history = remote.list(&fresh, None).await?;
    let prefix = mailbox.prefix();
    let external: Vec<String> = recent.ids.iter().chain(&history.ids).map(|id| mailbox.external_id(id)).collect();
    let known = documents::known_ids(db, &external).map_err(core)?;
    let mut ids: Vec<String> = documents::failed_ids(db, &prefix).map_err(core)?;
    ids.extend(external.into_iter().filter(|id| !known.contains(id)));
    ids.sort_unstable();
    ids.dedup();

    let total = ids.len();
    let deps = parser_deps();
    // Se bajan varios a la vez, pero se guardan de a uno.
    let fetches = ids.into_iter().map(|id| {
        let message = id[prefix.len()..].to_owned();
        async move { (id, remote.message(&message).await) }
    });
    let mut fetched = futures_util::stream::iter(fetches).buffer_unordered(PARALLEL);
    let mut done = 0;
    while let Some((id, message)) = fetched.next().await {
        match message {
            Ok(mail) => {
                let ingested = documents::ingest_email(db, &id, &mail, &deps).map_err(core)?;
                report.created += ingested.created;
                report.waiting += usize::from(ingested.status == DocumentStatus::NeedsAgent);
                report.failed += usize::from(ingested.status == DocumentStatus::Failed);
            }
            Err(Error::MessageGone) => {}
            Err(e) => return Err(e),
        }
        done += 1;
        let _ = progress.send(Progress { done, total });
    }
    // Con correo sin mirar no se da por leído el período: la próxima vuelve a buscar.
    if recent.truncated || history.truncated {
        report.truncated = true;
        return mailboxes::looked(db, &mailbox.id).map_err(core);
    }
    mailboxes::synced(db, &mailbox.id, started, &senders).map_err(core)
}
