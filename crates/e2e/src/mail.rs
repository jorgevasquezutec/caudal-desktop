//! Un Gmail de mentira en esta computadora: permiso, buzón y mensajes.

use base64::prelude::{Engine, BASE64_URL_SAFE_NO_PAD};
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use url::Url;

pub const EMAIL: &str = "ana@example.com";

#[derive(Default)]
struct State {
    /// (id, de, asunto, cuerpo)
    messages: Vec<(String, String, String, String)>,
    revoked: bool,
    asked: Vec<String>,
}

pub struct FakeGmail {
    pub url: String,
    state: Arc<Mutex<State>>,
}

impl FakeGmail {
    pub fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("puerto libre");
        let url = format!("http://{}", listener.local_addr().expect("dirección"));
        let state = Arc::new(Mutex::new(State::default()));
        let shared = state.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let shared = shared.clone();
                std::thread::spawn(move || serve(stream, &shared));
            }
        });
        Self { url, state }
    }

    pub fn deliver(&self, id: &str, from: &str, subject: &str, body: &str) {
        self.state.lock().unwrap().messages.push((id.into(), from.into(), subject.into(), body.into()));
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

fn serve(stream: TcpStream, state: &Mutex<State>) {
    let mut reader = BufReader::new(stream.try_clone().expect("conexión"));
    // La conexión se reutiliza: varios pedidos seguidos.
    loop {
        let mut first = String::new();
        if reader.read_line(&mut first).unwrap_or(0) == 0 {
            return;
        }
        let mut length = 0;
        loop {
            let mut line = String::new();
            if reader.read_line(&mut line).unwrap_or(0) == 0 || line.trim().is_empty() {
                break;
            }
            if let Some(n) = line.to_lowercase().strip_prefix("content-length:") {
                length = n.trim().parse().unwrap_or(0);
            }
        }
        let mut body = vec![0; length];
        let _ = reader.read_exact(&mut body);
        let target = first.split_whitespace().nth(1).unwrap_or("/").to_owned();
        let (status, answer) = respond(&target, &mut state.lock().unwrap());
        let answer = answer.to_string();
        let head = format!("HTTP/1.1 {status} X\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\r\n", answer.len());
        if (&stream).write_all(format!("{head}{answer}").as_bytes()).is_err() {
            return;
        }
    }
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
        let ids: Vec<Value> = state.messages.iter().map(|m| json!({"id": m.0})).collect();
        return (200, json!({"messages": ids}));
    }
    let found = path.strip_prefix("/api/me/messages/").and_then(|id| state.messages.iter().find(|m| m.0 == id));
    let Some((id, from, subject, body)) = found else { return (404, json!({"error": {"code": 404}})) };
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_millis();
    (200, json!({
        "id": id,
        "internalDate": now.to_string(),
        "payload": {
            "mimeType": "text/html",
            "headers": [{"name": "From", "value": from}, {"name": "Subject", "value": subject}],
            "body": {"data": BASE64_URL_SAFE_NO_PAD.encode(body)},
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
