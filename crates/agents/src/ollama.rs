//! Un modelo que corre en la computadora de la persona, con Ollama.
//!
//! Aquí no hay un programa que haga de agente: el ida y vuelta entre el modelo y
//! las herramientas de `caudal mcp` se hace en este archivo. Nada sale de la
//! computadora, y el modelo no puede tocar más que esas herramientas.

use crate::server::Caudal;
use crate::{Access, Agent, Event, Failure, Installed, Model, Request};
use reqwest::{Client, Url};
use serde_json::{json, Value};
use std::path::PathBuf;
use std::time::Duration;

const DEFAULT: &str = "http://127.0.0.1:11434";
/// Cuánto puede tener presente a la vez, en palabras del modelo ("tokens"). Más
/// ocupa más memoria, que es justo lo que falta en una computadora personal.
const CONTEXT: usize = 16_384;
/// Lo que rinde cada token con español y JSON, y lo que se guarda para responder.
const BYTES_PER_TOKEN: usize = 3;
const ANSWER: usize = 2_000;
const MAX_STEPS: usize = 24;
/// Un modelo más chico que esto no suele acertar con las herramientas.
const TOO_SMALL: u64 = 2_500_000_000;

/// Los modelos chicos a veces anuncian un cambio («¿Confirmas?») sin pedirlo, y la
/// persona se queda esperando una tarjeta que no existe. Se les dice una vez.
const NO_CARD: &str = "[Nota de Caudal, no de la persona. No apareció ninguna tarjeta: anunciaste un cambio, pero no usaste ninguna herramienta que lo pida. Si la persona pidió un cambio y tienes los datos, llama ahora a las herramientas que hagan falta, todas en esta respuesta. Si falta algo que solo ella puede decir, no llames a ninguna.]";

fn announces_a_change(text: &str) -> bool {
    text.to_lowercase().contains("confirm")
}

/// `CAUDAL_OLLAMA` permite indicar otra dirección; vacía, no lo busca.
fn base() -> Option<Url> {
    match std::env::var("CAUDAL_OLLAMA") {
        Ok(given) => Url::parse(&given).ok(),
        Err(_) => Url::parse(DEFAULT).ok(),
    }
}

/// ¿Corre aquí, o la persona apuntó a otra computadora suya?
pub fn is_here() -> bool {
    base().and_then(|u| u.host_str().map(|h| matches!(h, "127.0.0.1" | "localhost" | "[::1]"))).unwrap_or(true)
}

fn client() -> Option<(Client, Url)> {
    // Sin el proxy del sistema: es una dirección de aquí.
    let client = Client::builder().no_proxy().connect_timeout(Duration::from_secs(3)).build().ok()?;
    Some((client, base()?))
}

fn url(base: &Url, path: &str) -> Url {
    let mut url = base.clone();
    url.set_path(path);
    url
}

/// Los modelos descargados que saben usar herramientas, del más llevadero al más
/// pesado. Vacío si Ollama no está o no está abierto.
pub async fn models() -> Vec<Installed> {
    let mut found = read_models().await.unwrap_or_default();
    found.sort_by_key(|m| (m.size < TOO_SMALL, m.size));
    found.into_iter().map(|m| Installed { agent: Agent::Ollama, path: PathBuf::new(), model: Some(m) }).collect()
}

async fn read_models() -> Option<Vec<Model>> {
    let (client, base) = client()?;
    let limit = Duration::from_secs(5);
    let tags: Value = client.get(url(&base, "/api/tags")).timeout(limit).send().await.ok()?.json().await.ok()?;
    let mut found = vec![];
    let room = crate::find::room().await;
    for m in tags["models"].as_array()? {
        let Some(name) = m["name"].as_str() else { continue };
        // Ollama también lista modelos que corren en su nube: esos no son de aquí.
        if m["remote_host"].as_str().is_some_and(|h| !h.is_empty()) {
            continue;
        }
        let mut abilities = m["capabilities"].clone();
        if abilities.is_null() {
            // Las versiones anteriores solo lo dicen modelo por modelo.
            let ask = client.post(url(&base, "/api/show")).timeout(limit).json(&json!({"model": name})).send().await;
            let Ok(answer) = ask else { continue };
            abilities = answer.json::<Value>().await.unwrap_or_default()["capabilities"].take();
        }
        if abilities.as_array().is_some_and(|a| a.iter().any(|c| c == "tools")) {
            found.push(Model { name: name.into(), size: m["size"].as_u64().unwrap_or_default(), room });
        }
    }
    Some(found)
}

fn offline(e: &reqwest::Error) -> Failure {
    if e.is_connect() {
        Failure::NotRunning(Agent::Ollama)
    } else {
        Failure::Other(e.to_string().chars().take(300).collect())
    }
}

/// La conversación que puede continuar: una sola, la última.
fn memory(r: &Request) -> PathBuf {
    r.data_dir.join("agente").join("ollama.json")
}

fn recall(r: &Request) -> Option<(String, Vec<Value>)> {
    let wanted = r.session.as_ref()?;
    let saved: Value = serde_json::from_slice(&std::fs::read(memory(r)).ok()?).ok()?;
    (saved["id"].as_str() == Some(wanted)).then(|| (wanted.clone(), saved["messages"].as_array().cloned().unwrap_or_default()))
}

fn new_id() -> String {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
    format!("{:x}", now.as_nanos())
}

fn weight(messages: &[Value]) -> usize {
    messages.iter().map(|m| m.to_string().len()).sum()
}

/// Deja solo lo que cabe. Si no, Ollama recorta por su cuenta y sin avisar, y lo
/// primero que se pierde son las instrucciones.
fn fit(messages: &mut Vec<Value>, room: usize) {
    let is_question = |m: &Value| m["role"] == "user";
    while weight(messages) > room {
        let Some(second) = messages.iter().skip(1).position(is_question).map(|i| i + 1) else { break };
        messages.drain(..second);
    }
    // Una sola pregunta con muchas consultas: se sueltan las respuestas más antiguas.
    let results: Vec<usize> = (0..messages.len()).filter(|i| messages[*i]["role"] == "tool").collect();
    for i in results.iter().take(results.len().saturating_sub(1)) {
        if weight(messages) <= room {
            break;
        }
        messages[*i]["content"] = json!("(respuesta anterior: si la necesitas, consulta otra vez)");
    }
}

fn shorten(text: String, max: usize) -> String {
    if text.len() <= max {
        return text;
    }
    let end = (0..=max).rev().find(|i| text.is_char_boundary(*i)).unwrap_or(0);
    format!("{}… (recortado: es muy largo. Pide menos filas o filtra más)", &text[..end])
}

/// Un modelo a veces manda `null` en lo que no quiso decir.
fn without_nulls(arguments: &Value) -> Value {
    let given = arguments.as_object().into_iter().flatten().filter(|(_, v)| !v.is_null());
    Value::Object(given.map(|(k, v)| (k.clone(), v.clone())).collect())
}

/// Lo que va llegando de una respuesta: una línea JSON por trozo.
#[derive(Default)]
struct Answer {
    buffer: Vec<u8>,
    text: String,
    calls: Vec<Value>,
}

impl Answer {
    /// Devuelve el texto nuevo.
    fn push(&mut self, bytes: &[u8]) -> Result<String, Failure> {
        self.buffer.extend_from_slice(bytes);
        let mut new = String::new();
        while let Some(end) = self.buffer.iter().position(|b| *b == b'\n') {
            let line: Vec<u8> = self.buffer.drain(..=end).collect();
            let Ok(v) = serde_json::from_slice::<Value>(&line) else { continue };
            if let Some(e) = v["error"].as_str() {
                return Err(Failure::Other(e.chars().take(300).collect()));
            }
            new.push_str(v.pointer("/message/content").and_then(Value::as_str).unwrap_or_default());
            self.calls.extend(v.pointer("/message/tool_calls").and_then(Value::as_array).cloned().unwrap_or_default());
        }
        self.text.push_str(&new);
        Ok(new)
    }

    fn message(&self) -> Value {
        let mut m = json!({"role": "assistant", "content": self.text});
        if !self.calls.is_empty() {
            m["tool_calls"] = json!(self.calls);
        }
        m
    }
}

pub async fn run(r: &Request, on_event: &mut impl FnMut(Event)) -> Result<(), Failure> {
    let model = r.installed.model.as_ref().map(|m| m.name.as_str()).unwrap_or_default();
    let (client, base) = client().ok_or(Failure::NotRunning(Agent::Ollama))?;
    let broken = |e: std::io::Error| Failure::Other(e.to_string());
    let mut caudal = Caudal::open(r).await.map_err(broken)?;
    let tools = caudal.tools().await.map_err(broken)?;

    let (id, mut messages) = recall(r).unwrap_or_else(|| (new_id(), vec![]));
    on_event(Event::Session(id.clone()));
    messages.push(json!({"role": "user", "content": r.prompt}));
    let taken = json!(tools).to_string().len() + r.system.len();
    let room = ((CONTEXT - ANSWER) * BYTES_PER_TOKEN).saturating_sub(taken).max(9_000);
    let mut wrote = false;
    // Si dejó algo por confirmar, y desde qué mensaje se le hizo notar que no.
    let (mut asked, mut reminded) = (!matches!(r.access, Access::Chat(_)), None);

    for _ in 0..MAX_STEPS {
        fit(&mut messages, room);
        let mut all = vec![json!({"role": "system", "content": r.system})];
        all.extend(messages.iter().cloned());
        let body = json!({
            "model": model, "messages": all, "tools": tools, "stream": true, "think": false, "keep_alive": "10m",
            "options": {"num_ctx": CONTEXT, "temperature": 0.2},
        });
        let mut reply = client.post(url(&base, "/api/chat")).json(&body).send().await.map_err(|e| offline(&e))?;
        if !reply.status().is_success() {
            let text = reply.text().await.unwrap_or_default();
            let said = serde_json::from_str::<Value>(&text).ok().and_then(|v| Some(v["error"].as_str()?.to_owned()));
            return Err(Failure::Other(said.unwrap_or(text).chars().take(300).collect()));
        }
        let mut answer = Answer::default();
        while let Some(bytes) = reply.chunk().await.map_err(|e| offline(&e))? {
            let new = answer.push(&bytes)?;
            // Lo que diga después del recordatorio repetiría lo que la persona ya leyó.
            if new.is_empty() || reminded.is_some() {
                continue;
            }
            if answer.text.len() == new.len() && std::mem::replace(&mut wrote, true) {
                on_event(Event::Text("\n\n".into()));
            }
            on_event(Event::Text(new));
        }
        messages.push(answer.message());
        if answer.calls.is_empty() {
            if !asked && reminded.is_none() && announces_a_change(&answer.text) {
                reminded = Some(messages.len());
                messages.push(json!({"role": "user", "content": NO_CARD}));
                continue;
            }
            if let Some(start) = reminded.filter(|_| !asked) {
                messages.truncate(start);
            }
            // Los encargos no se continúan: guardarlos taparía la conversación.
            if matches!(r.access, Access::Chat(_)) {
                let saved = json!({"id": id, "messages": messages}).to_string();
                std::fs::write(memory(r), saved).map_err(broken)?;
            }
            return if wrote { Ok(()) } else { Err(Failure::Other(String::new())) };
        }
        for call in &answer.calls {
            let name = call.pointer("/function/name").and_then(Value::as_str).unwrap_or_default();
            on_event(Event::Tool(name.into()));
            let arguments = without_nulls(&call["function"]["arguments"]);
            let result = caudal.call(name, arguments).await.map_err(broken)?;
            asked |= result.contains("\"pendingId\"");
            let mut m = json!({"role": "tool", "tool_name": name, "content": shorten(result, room * 2 / 3)});
            if let Some(id) = call["id"].as_str() {
                m["tool_call_id"] = json!(id);
            }
            messages.push(m);
        }
    }
    Err(Failure::TooManySteps)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn m(role: &str, content: &str) -> Value {
        json!({"role": role, "content": content})
    }

    #[test]
    fn junta_los_trozos_aunque_corten_una_linea_o_una_tilde() {
        let lines = "{\"message\":{\"content\":\"Gastaste más\"}}\n{\"message\":{\"content\":\"\",\"tool_calls\":[{\"function\":{\"name\":\"resumen_mes\",\"arguments\":{}}}]}}\n{\"done\":true}\n";
        let mut a = Answer::default();
        let text: String = lines.as_bytes().chunks(7).map(|c| a.push(c).unwrap()).collect();
        assert_eq!((text.as_str(), a.text.as_str(), a.calls.len()), ("Gastaste más", "Gastaste más", 1));
        assert_eq!(a.message()["tool_calls"][0]["function"]["name"], "resumen_mes");
        assert_eq!(a.push(b"{\"error\":\"sin memoria\"}\n"), Err(Failure::Other("sin memoria".into())));
    }

    #[test]
    fn olvida_primero_lo_mas_antiguo_y_nunca_la_pregunta_actual() {
        let long = "x".repeat(400);
        let mut all = vec![m("user", "uno"), m("tool", &long), m("assistant", "a"), m("user", "dos"), m("tool", &long), m("tool", &long), m("tool", "última")];
        fit(&mut all, 700);
        assert_eq!(all[0]["content"], "dos");
        assert_eq!(all.len(), 4);
        assert!(all[1]["content"].as_str().unwrap().starts_with("(respuesta anterior"));
        assert_eq!((all[2]["content"].as_str().unwrap().len(), all[3]["content"].as_str().unwrap()), (400, "última"));
        fit(&mut all, 1);
        assert_eq!((all[0]["content"].as_str(), all[3]["content"].as_str()), (Some("dos"), Some("última")));
    }

    #[test]
    fn recorta_sin_partir_letras_y_quita_lo_que_no_dijo() {
        assert_eq!(shorten("corto".into(), 10), "corto");
        assert!(shorten("ñññññ".into(), 5).starts_with("ññ…"));
        let clean = without_nulls(&json!({"note": "", "amount": 5, "tags": null}));
        assert_eq!(clean, json!({"note": "", "amount": 5}));
    }
}
