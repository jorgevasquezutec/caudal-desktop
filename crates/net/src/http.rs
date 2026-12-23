//! Cliente HTTP común: tiempos límite y reintentos con espera acotada.

use crate::{Error, Result};
use reqwest::{header::RETRY_AFTER, redirect, Client, RequestBuilder, StatusCode};
use serde::de::DeserializeOwned;
use serde_json::Value;
use std::time::Duration;

/// Cuántas veces insistir ante 429/5xx. La espera se duplica en cada intento, salvo que el servidor diga cuánto
/// esperar; si pide más que `max_wait`, no se insiste.
#[derive(Debug, Clone, Copy)]
pub struct Retry {
    pub attempts: u32,
    pub base: Duration,
    pub max_wait: Duration,
}

impl Default for Retry {
    fn default() -> Self {
        Self { attempts: 4, base: Duration::from_secs(1), max_wait: Duration::from_secs(30) }
    }
}

impl Retry {
    pub(crate) const NONE: Retry = Retry { attempts: 1, base: Duration::ZERO, max_wait: Duration::ZERO };
}

pub(crate) fn client(timeout: Duration) -> Result<Client> {
    Client::builder()
        .timeout(timeout)
        .connect_timeout(timeout.min(Duration::from_secs(10)))
        // Ninguna de estas API redirige; seguir una redirección podría llevar el token a otro servidor.
        .redirect(redirect::Policy::none())
        .build()
        .map_err(|_| Error::Config("No se pudo preparar la conexión segura del sistema.".into()))
}

pub(crate) struct Reply {
    pub status: StatusCode,
    pub body: Vec<u8>,
}

impl Reply {
    pub fn json<T: DeserializeOwned>(&self, action: &'static str) -> Result<T> {
        serde_json::from_slice(&self.body).map_err(|_| Error::BadResponse(action))
    }

    /// Motivos con los que las API de Google y Microsoft explican un error. Google usa `errors[].reason` y, en
    /// las respuestas nuevas, `details[].reason`; Microsoft usa `code`.
    pub fn reasons(&self) -> Vec<String> {
        let body: Value = serde_json::from_slice(&self.body).unwrap_or_default();
        let error = &body["error"];
        let listed = ["errors", "details"].into_iter().filter_map(|k| error[k].as_array()).flatten();
        listed.map(|e| &e["reason"]).chain([&error["code"]]).filter_map(Value::as_str).map(str::to_owned).collect()
    }

    pub fn has_reason(&self, wanted: &[&str]) -> bool {
        self.reasons().iter().any(|r| wanted.contains(&r.as_str()))
    }

    fn should_retry(&self) -> bool {
        match self.status.as_u16() {
            429 | 500 | 502 | 503 | 504 => true,
            // Gmail también avisa el exceso de velocidad con 403.
            403 => self.has_reason(&["rateLimitExceeded", "userRateLimitExceeded", "RATE_LIMIT_EXCEEDED"]),
            _ => false,
        }
    }
}

/// Envía la petición y devuelve la última respuesta, sea cual sea su estado.
pub(crate) async fn send(request: RequestBuilder, retry: Retry) -> Result<Reply> {
    let mut wait = retry.base;
    let mut attempt = 1;
    loop {
        let this = request.try_clone().ok_or(Error::BadResponse("preparar la consulta"))?;
        let response = this.send().await?;
        let asked = response
            .headers()
            .get(RETRY_AFTER)
            .and_then(|v| v.to_str().ok()?.trim().parse().ok())
            .map(Duration::from_secs);
        let reply = Reply { status: response.status(), body: response.bytes().await?.to_vec() };
        let pause = asked.unwrap_or(wait);
        if attempt >= retry.attempts || pause > retry.max_wait || !reply.should_retry() {
            return Ok(reply);
        }
        tokio::time::sleep(pause).await;
        wait *= 2;
        attempt += 1;
    }
}
