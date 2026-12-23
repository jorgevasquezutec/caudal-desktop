//! Lectura del buzón, con la misma interfaz para Gmail y Outlook.

mod gmail;
mod graph;
mod sender;

use crate::http::{self, Reply};
use crate::{Error, MailApp, Provider, Result, Retry, Tokens};
use caudal_core::parsers::RawEmail;
use chrono::{DateTime, Utc};
use std::time::Instant;
use tokio::sync::Mutex;
use url::Url;

/// Resultado de listar. `truncated` avisa que quedó correo sin mirar por el tope de páginas: quien llama no debe
/// dar por sincronizado todo el período.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct MessageList {
    pub ids: Vec<String>,
    pub truncated: bool,
}

/// Un buzón conectado. Guarda el token de acceso en memoria y lo renueva solo.
#[derive(Debug)]
pub struct Mailbox {
    app: MailApp,
    retry: Retry,
    tokens: Mutex<Tokens>,
}

impl Mailbox {
    /// Abre un buzón ya conectado, con el token de renovación guardado en el llavero.
    pub fn new(app: MailApp, refresh_token: &str) -> Self {
        let tokens =
            Tokens { refresh_token: refresh_token.to_owned(), access_token: String::new(), expires_at: Instant::now() };
        Self::from_tokens(app, tokens)
    }

    /// Abre un buzón recién autorizado con `oauth::authorize`.
    pub fn from_tokens(app: MailApp, tokens: Tokens) -> Self {
        Self { app, retry: Retry::default(), tokens: Mutex::new(tokens) }
    }

    pub fn with_retry(mut self, retry: Retry) -> Self {
        self.retry = retry;
        self
    }

    /// Token de renovación vigente. Microsoft entrega uno nuevo en cada renovación y el anterior caduca a los 90
    /// días: después de sincronizar hay que volver a guardarlo si cambió.
    pub async fn refresh_token(&self) -> String {
        self.tokens.lock().await.refresh_token.clone()
    }

    /// Dirección de la cuenta conectada.
    pub async fn email(&self) -> Result<String> {
        match self.app.provider {
            Provider::Gmail => gmail::email(self).await,
            Provider::Outlook => graph::email(self).await,
        }
    }

    /// Ids de los mensajes de esos remitentes (dominios o direcciones), desde `after` o de todo el historial.
    pub async fn list(&self, senders: &[impl AsRef<str>], after: Option<DateTime<Utc>>) -> Result<MessageList> {
        // Sin remitentes la consulta quedaría vacía y traería el buzón completo.
        if senders.is_empty() {
            return Ok(MessageList::default());
        }
        let clause = senders.iter().map(|s| format!("from:{}", s.as_ref())).collect::<Vec<_>>().join(" OR ");
        match self.app.provider {
            Provider::Gmail => gmail::list(self, &clause, after).await,
            Provider::Outlook => graph::list(self, &clause, after).await,
        }
    }

    /// Un mensaje con sus adjuntos PDF ya descargados. Los demás adjuntos se ignoran.
    pub async fn message(&self, id: &str) -> Result<RawEmail> {
        let message = match self.app.provider {
            Provider::Gmail => gmail::message(self, id).await,
            Provider::Outlook => graph::message(self, id).await,
        };
        message.map_err(|e| match e {
            Error::Server { status: 404, .. } => Error::MessageGone,
            other => other,
        })
    }

    /// Dirección bajo la raíz del buzón; cada segmento se codifica.
    fn url(&self, segments: &[&str]) -> Result<Url> {
        let mut url = self.app.endpoints.api.clone();
        url.path_segments_mut()
            .map_err(|()| Error::Config("La dirección del servidor de correo no es válida.".into()))?
            .pop_if_empty()
            .extend(segments);
        Ok(url)
    }

    async fn get(&self, url: Url, action: &'static str) -> Result<Reply> {
        let token = self.access_token(None).await?;
        let mut reply = self.send(&url, &token).await?;
        if reply.status == 401 {
            // El acceso pudo anularse antes de su hora: se renueva una vez.
            let token = self.access_token(Some(&token)).await?;
            reply = self.send(&url, &token).await?;
        }
        if reply.status.is_success() {
            Ok(reply)
        } else {
            Err(api_error(self.app.provider, &reply, action))
        }
    }

    async fn send(&self, url: &Url, token: &str) -> Result<Reply> {
        let mut request = self.app.http.get(url.clone()).bearer_auth(token);
        if self.app.provider == Provider::Outlook {
            // Sin esto, el id cambia cuando la persona mueve el correo de carpeta y se registraría dos veces.
            request = request.header("Prefer", "IdType=\"ImmutableId\"");
        }
        http::send(request, self.retry).await
    }

    /// `rejected` es un token que el servidor acaba de rechazar aunque pareciera vigente.
    async fn access_token(&self, rejected: Option<&str>) -> Result<String> {
        let mut tokens = self.tokens.lock().await;
        if tokens.expires_at <= Instant::now() || rejected == Some(&tokens.access_token) {
            *tokens = self.app.refresh(&tokens.refresh_token, self.retry).await?;
        }
        Ok(tokens.access_token.clone())
    }
}

fn api_error(provider: Provider, reply: &Reply, action: &'static str) -> Error {
    let config = |m: &str| Error::Config(m.to_owned());
    match reply.status.as_u16() {
        401 => Error::Reconnect { provider, code: "401".into() },
        429 => Error::Busy,
        403 if reply.has_reason(&["accessNotConfigured", "SERVICE_DISABLED"]) => {
            config("La API de Gmail no está activada en tu proyecto de Google Cloud. Actívala y vuelve a intentarlo.")
        }
        403 if reply.has_reason(&["domainPolicy"]) => {
            config("El administrador de tu dominio no permite que otras apps lean Gmail.")
        }
        403 if reply.has_reason(&[
            "rateLimitExceeded",
            "userRateLimitExceeded",
            "dailyLimitExceeded",
            "RATE_LIMIT_EXCEEDED",
        ]) =>
        {
            Error::Busy
        }
        403 if reply.has_reason(&[
            "insufficientPermissions",
            "ACCESS_TOKEN_SCOPE_INSUFFICIENT",
            "ErrorAccessDenied",
        ]) =>
        {
            Error::MissingPermission(provider)
        }
        404 if reply.has_reason(&["MailboxNotEnabledForRESTAPI"]) => {
            config("Esa cuenta de Microsoft no tiene un buzón de Outlook.")
        }
        status => Error::Server { action, status },
    }
}
