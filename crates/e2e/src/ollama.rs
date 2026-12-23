//! Un Ollama de mentira: el mismo protocolo, con un "modelo" de reglas fijas.

use crate::http;
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};

pub struct FakeOllama {
    pub url: String,
    asked: Arc<Mutex<Vec<Value>>>,
}

impl FakeOllama {
    /// Con un modelo que sirve y tres que no: uno de la nube, uno sin herramientas y uno enorme.
    pub fn start() -> Self {
        let asked = Arc::new(Mutex::new(vec![]));
        let seen = asked.clone();
        let url = http::start(move |path: &str, body: &[u8]| match path {
            "/api/tags" => (200, tags().to_string()),
            "/api/chat" => {
                let request: Value = serde_json::from_slice(body).expect("json");
                seen.lock().unwrap().push(request.clone());
                (200, answer(&request))
            }
            _ => (404, json!({"error": "not found"}).to_string()),
        });
        Self { url, asked }
    }

    /// Lo que se le ha mandado al modelo.
    pub fn asked(&self) -> Vec<Value> {
        self.asked.lock().unwrap().clone()
    }
}

fn tags() -> Value {
    json!({"models": [
        {"name": "enorme:400b", "size": 400_000_000_000_u64, "capabilities": ["completion", "tools"]},
        {"name": "nube:cloud", "size": 340, "remote_host": "https://ollama.com:443", "capabilities": ["completion", "tools"]},
        {"name": "busca:latest", "size": 1_100_000_000, "capabilities": ["embedding"]},
        {"name": "casero:4b", "size": 3_000_000_000_u64, "capabilities": ["completion", "tools"]},
    ]})
}

fn answer(request: &Value) -> String {
    let messages = request["messages"].as_array().expect("mensajes");
    let last = messages.last().expect("último");
    let questions = messages.iter().filter(|m| m["role"] == "user").count();
    let text = |s: &str| json!({"message": {"role": "assistant", "content": s}, "done": false});
    let call = |name: &str, arguments: Value| {
        json!({"message": {"role": "assistant", "content": "", "tool_calls": [{"id": "c1", "function": {"index": 0, "name": name, "arguments": arguments}}]}, "done": false})
    };
    let content = last["content"].as_str().unwrap_or_default();
    let lines = if last["role"] == "tool" {
        let result: Value = serde_json::from_str(content).unwrap_or_default();
        match result["title"].as_str() {
            Some(title) => vec![text("Anoté: "), text(title)],
            None => vec![text("Gastaste "), text(result.pointer("/byCurrency/PEN/expense/total").and_then(Value::as_str).unwrap_or("0.00"))],
        }
    } else if content.contains("taxi") {
        // Los modelos chicos rellenan con null lo que no saben.
        vec![call("registrar_movimiento", json!({"kind": "expense", "amount": 25, "counterparty": "Taxi", "note": null, "tags": null}))]
    } else if content.contains("anúncialo") {
        vec![text("Un café de S/ 9.00. ¿Confirmas?")]
    } else if content.contains("No apareció ninguna tarjeta") {
        vec![call("registrar_movimiento", json!({"kind": "expense", "amount": 9, "counterparty": "Café"}))]
    } else if content.contains("cuántas preguntas") {
        vec![text(&format!("Van {questions} preguntas"))]
    } else {
        vec![call("resumen_mes", json!({}))]
    };
    lines.into_iter().chain([json!({"message": {"role": "assistant", "content": ""}, "done": true})]).map(|l| format!("{l}\n")).collect()
}
