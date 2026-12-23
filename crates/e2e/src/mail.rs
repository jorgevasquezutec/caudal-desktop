//! Un Gmail de mentira en esta computadora: permiso, buzón y mensajes.

use crate::http;
use base64::prelude::{Engine, BASE64_URL_SAFE_NO_PAD};
use serde_json::{json, Value};
use std::io::{Read, Write};
use std::net::TcpStream;
use std::sync::{Arc, Mutex};
use url::Url;

pub const EMAIL: &str = "ana@example.com";

struct Message {
    id: String,
    from: String,
    subject: String,
    body: String,
    /// Segundos desde 1970.
    at: u64,
    /// Lo que Gmail comprobó del remitente.
    dmarc: &'static str,
}

#[derive(Default)]
struct State {
    messages: Vec<Message>,
    revoked: bool,
    asked: Vec<String>,
}

pub struct FakeGmail {
    pub url: String,
    state: Arc<Mutex<State>>,
}

impl FakeGmail {
    pub fn start() -> Self {
        let state = Arc::new(Mutex::new(State::default()));
        let shared = state.clone();
        let url = http::start(move |target: &str, _: &[u8]| {
            let (status, answer) = respond(target, &mut shared.lock().unwrap());
            (status, answer.to_string())
        });
        Self { url, state }
    }

    pub fn deliver(&self, id: &str, from: &str, subject: &str, body: &str) {
        self.push(id, from, subject, body, now(), "pass");
    }
    /// Uno que ya estaba en el buzón hace tiempo.
    pub fn deliver_old(&self, id: &str, from: &str, subject: &str, body: &str) {
        self.push(id, from, subject, body, now() - 200 * 24 * 3600, "pass");
    }
    /// Uno que se hace pasar por otro.
    pub fn deliver_forged(&self, id: &str, from: &str, subject: &str, body: &str) {
        self.push(id, from, subject, body, now(), "fail");
    }
    fn push(&self, id: &str, from: &str, subject: &str, body: &str, at: u64, dmarc: &'static str) {
        let message = Message { id: id.into(), from: from.into(), subject: subject.into(), body: body.into(), at, dmarc };
        self.state.lock().unwrap().messages.push(message);
    }
    /// La persona quitó el permiso desde su cuenta.
    pub fn revoke(&self, revoked: bool) {
        self.state.lock().unwrap().revoked = revoked;
    }
    /// Rutas pedidas hasta ahora, con sus parámetros.
    pub fn asked(&self) -> Vec<String> {
        self.state.lock().unwrap().asked.clone()
    }
}

fn now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_secs()
}

/// Entiende lo que pide Caudal: `(from:a OR from:b) after:segundos`.
fn is_asked(message: &Message, query: &str) -> bool {
    let mut words = query.split(|c: char| c.is_whitespace() || c == '(' || c == ')');
    let after = words.clone().find_map(|w| w.strip_prefix("after:")?.parse::<u64>().ok());
    words.any(|w| w.strip_prefix("from:").is_some_and(|from| message.from.contains(from))) && after.is_none_or(|a| message.at >= a)
}

fn respond(target: &str, state: &mut State) -> (u16, Value) {
    state.asked.push(target.to_owned());
    let path = target.split('?').next().unwrap_or_default();
    if path == "/token" {
        return if state.revoked {
            (400, json!({"error": "invalid_grant", "error_description": "Token has been expired or revoked."}))
        } else {
            (200, json!({
                "access_token": "acceso", "refresh_token": "renovacion", "expires_in": 3599, "token_type": "Bearer",
                "scope": "https://www.googleapis.com/auth/gmail.readonly",
            }))
        };
    }
    if path == "/api/me/profile" {
        return (200, json!({"emailAddress": EMAIL}));
    }
    if path == "/api/me/messages" {
        let url = Url::parse("http://x").and_then(|base| base.join(target)).expect("ruta válida");
        let query = url.query_pairs().find(|(k, _)| k == "q").map(|(_, v)| v.into_owned()).unwrap_or_default();
        let ids: Vec<Value> = state.messages.iter().filter(|m| is_asked(m, &query)).map(|m| json!({"id": m.id})).collect();
        return (200, json!({"messages": ids}));
    }
    let found = path.strip_prefix("/api/me/messages/").and_then(|id| state.messages.iter().find(|m| m.id == id));
    let Some(m) = found else { return (404, json!({"error": {"code": 404}})) };
    let domain = m.from.rsplit('@').next().unwrap_or_default().trim_end_matches('>');
    let checked = format!("mx.google.com; dmarc={} header.from={domain}", m.dmarc);
    (200, json!({
        "id": m.id,
        "internalDate": (m.at * 1000).to_string(),
        "payload": {
            "mimeType": "text/html",
            "headers": [
                {"name": "Authentication-Results", "value": checked},
                {"name": "From", "value": m.from},
                {"name": "Subject", "value": m.subject},
            ],
            "body": {"data": BASE64_URL_SAFE_NO_PAD.encode(&m.body)},
        },
    }))
}

/// Hace de navegador: la persona acepta (o no) y vuelve a la app.
pub fn answer_consent(authorize_url: &str, accept: bool) {
    let url = Url::parse(authorize_url).expect("dirección de permiso");
    let param = |name: &str| url.query_pairs().find(|(k, _)| k == name).map(|(_, v)| v.into_owned()).unwrap_or_default();
    let mut back = Url::parse(&param("redirect_uri")).expect("dirección de retorno");
    let outcome = if accept { ("code", "codigo") } else { ("error", "access_denied") };
    back.query_pairs_mut().append_pair("state", &param("state")).append_pair(outcome.0, outcome.1);
    let port = back.port().expect("puerto de retorno");
    let mut stream = TcpStream::connect(("127.0.0.1", port)).expect("la app espera la respuesta");
    let target = format!("{}?{}", back.path(), back.query().unwrap_or_default());
    write!(stream, "GET {target} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n").expect("responder");
    let _ = stream.read_to_string(&mut String::new());
}
