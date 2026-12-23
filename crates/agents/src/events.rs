//! De lo que imprime cada agente (una línea JSON por evento) a `Event`.

use crate::{Agent, Event, Failure};
use serde_json::Value;

pub struct Reader {
    agent: Agent,
    /// Hay texto ya enviado: el siguiente bloque va en otro párrafo.
    wrote: bool,
    /// Claude repite entero cada mensaje que ya envió por partes.
    streamed: bool,
    /// Gemini manda trozos seguidos del mismo mensaje.
    in_message: bool,
    /// El último paso de Antigravity ya contado: cada uno llega varias veces.
    step: Option<u64>,
    ended: Option<Result<(), String>>,
    too_many_steps: bool,
}

fn text<'a>(v: &'a Value, path: &str) -> Option<&'a str> {
    v.pointer(path)?.as_str().filter(|s| !s.is_empty())
}

/// "mcp__caudal__resumen_mes" (Claude) y "mcp_caudal_resumen_mes" (Gemini y Antigravity).
fn tool(name: &str) -> Event {
    let short = name.strip_prefix("mcp__caudal__").or_else(|| name.strip_prefix("mcp_caudal_")).unwrap_or(name);
    Event::Tool(short.into())
}

impl Reader {
    pub fn new(agent: Agent) -> Self {
        Self { agent, wrote: false, streamed: false, in_message: false, step: None, ended: None, too_many_steps: false }
    }

    pub fn line(&mut self, line: &str) -> Vec<Event> {
        // Alguno mezcla avisos en texto plano: se pasan por alto.
        let Ok(v) = serde_json::from_str::<Value>(line) else { return vec![] };
        match self.agent {
            Agent::Claude => self.claude(&v),
            Agent::Codex => self.codex(&v),
            Agent::Antigravity => self.antigravity(&v),
            Agent::Gemini => self.gemini(&v),
            Agent::Ollama => vec![],
        }
    }

    fn block(&mut self) -> Vec<Event> {
        let separator = std::mem::replace(&mut self.wrote, true).then(|| Event::Text("\n\n".into()));
        separator.into_iter().collect()
    }

    fn end(&mut self, ok: bool, detail: Option<&str>) {
        self.ended = Some(if ok { Ok(()) } else { Err(detail.unwrap_or_default().into()) });
    }

    fn claude(&mut self, v: &Value) -> Vec<Event> {
        match (text(v, "/type"), text(v, "/subtype")) {
            (Some("system"), Some("init")) => {
                text(v, "/session_id").map(|id| Event::Session(id.into())).into_iter().collect()
            }
            (Some("stream_event"), _) => match text(v, "/event/type") {
                Some("message_start") => {
                    self.streamed = false;
                    vec![]
                }
                Some("content_block_start") => match text(v, "/event/content_block/type") {
                    Some("tool_use") => text(v, "/event/content_block/name").map(tool).into_iter().collect(),
                    Some("text") => self.block(),
                    _ => vec![],
                },
                Some("content_block_delta") => {
                    let Some(t) = text(v, "/event/delta/text") else { return vec![] };
                    self.streamed = true;
                    vec![Event::Text(t.into())]
                }
                _ => vec![],
            },
            (Some("assistant"), _) if !self.streamed => {
                let blocks = v.pointer("/message/content").and_then(Value::as_array).cloned().unwrap_or_default();
                let mut out = vec![];
                for t in blocks.iter().filter_map(|b| text(b, "/text")) {
                    out.extend(self.block());
                    out.push(Event::Text(t.into()));
                }
                out
            }
            (Some("result"), subtype) => {
                self.too_many_steps = subtype == Some("error_max_turns");
                let ok = subtype == Some("success") && v["is_error"] != Value::Bool(true);
                self.end(ok, text(v, "/result").or(text(v, "/errors/0")));
                vec![]
            }
            _ => vec![],
        }
    }

    fn codex(&mut self, v: &Value) -> Vec<Event> {
        match (text(v, "/type"), text(v, "/item/type")) {
            (Some("thread.started"), _) => {
                text(v, "/thread_id").map(|id| Event::Session(id.into())).into_iter().collect()
            }
            (Some("item.started"), Some("mcp_tool_call")) => text(v, "/item/tool").map(tool).into_iter().collect(),
            (Some("item.completed"), Some("agent_message")) => {
                let Some(t) = text(v, "/item/text") else { return vec![] };
                let mut out = self.block();
                out.push(Event::Text(t.into()));
                out
            }
            (Some("turn.completed"), _) => {
                self.end(true, None);
                vec![]
            }
            (Some("turn.failed"), _) => {
                self.end(false, text(v, "/error/message"));
                vec![]
            }
            // Puede ser un reintento: solo cuenta si después no termina bien.
            (Some("error"), _) => {
                self.end(false, text(v, "/message"));
                vec![]
            }
            _ => vec![],
        }
    }

    fn antigravity(&mut self, v: &Value) -> Vec<Event> {
        let step = v.pointer("/step_update/step_index").and_then(Value::as_u64);
        match (text(v, "/event"), text(v, "/step_update/step_type")) {
            (Some("init"), _) => {
                text(v, "/conversation_id").map(|id| Event::Session(id.into())).into_iter().collect()
            }
            (Some("step_update"), Some("tool")) if step != self.step => {
                self.step = step;
                let name = text(v, "/step_update/tool_info/parameters/ToolName").or(text(v, "/step_update/tool_name"));
                name.map(tool).into_iter().collect()
            }
            (Some("step_update"), Some("agent_response")) => {
                let Some(t) = text(v, "/step_update/text_delta") else { return vec![] };
                let mut out = vec![];
                if step != self.step {
                    if t.trim().is_empty() {
                        return vec![];
                    }
                    self.step = step;
                    out = self.block();
                }
                out.push(Event::Text(t.into()));
                out
            }
            (Some("result"), _) => {
                self.end(text(v, "/result/status") == Some("SUCCESS"), text(v, "/result/error"));
                vec![]
            }
            _ => vec![],
        }
    }

    fn gemini(&mut self, v: &Value) -> Vec<Event> {
        let kind = text(v, "/type");
        let assistant = kind == Some("message") && text(v, "/role") == Some("assistant");
        let first = !std::mem::replace(&mut self.in_message, assistant);
        match kind {
            Some("init") => text(v, "/session_id").map(|id| Event::Session(id.into())).into_iter().collect(),
            Some("message") if assistant => {
                let Some(t) = text(v, "/content") else { return vec![] };
                let mut out = if first { self.block() } else { vec![] };
                out.push(Event::Text(t.into()));
                out
            }
            Some("tool_use") => text(v, "/tool_name").map(tool).into_iter().collect(),
            Some("result") => {
                self.end(text(v, "/status") == Some("success"), text(v, "/error/message"));
                vec![]
            }
            _ => vec![],
        }
    }

    pub fn finish(self, exited_well: bool, stderr: &str) -> Result<(), Failure> {
        let detail = match self.ended {
            Some(Ok(())) => return Ok(()),
            Some(Err(detail)) if !detail.is_empty() => detail,
            _ if exited_well && self.wrote => return Ok(()),
            _ => stderr.to_owned(),
        };
        if self.too_many_steps {
            return Err(Failure::TooManySteps);
        }
        Err(classify(self.agent, &detail))
    }
}

fn classify(agent: Agent, detail: &str) -> Failure {
    // Entre avisos y rastro interno, la línea que explica dice "error"; si no, la última.
    let mut lines = detail.lines().map(str::trim).filter(|l| !l.is_empty());
    let line = lines.clone().find(|l| l.to_lowercase().contains("error")).or(lines.next_back()).unwrap_or_default();
    let lower = line.to_lowercase();
    let has = |words: &[&str]| words.iter().any(|w| lower.contains(w));
    if has(&["ineligibletier", "no longer supported"]) {
        return Failure::Unsupported(agent);
    }
    if has(&["usage limit", "limit reached", "rate limit", "quota", "too many requests", "429", "hit your limit"]) {
        return Failure::LimitReached(agent);
    }
    if has(&["not logged in", "/login", "log in", "login", "api key", "unauthorized", "authenticat", "auth method", "401"]) {
        return Failure::NotSignedIn(agent);
    }
    Failure::Other(line.chars().take(300).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(agent: Agent, lines: &[&str]) -> (Vec<Event>, Reader) {
        let mut r = Reader::new(agent);
        let events = lines.iter().flat_map(|l| r.line(l)).collect();
        (events, r)
    }
    fn answer(events: &[Event]) -> String {
        events.iter().filter_map(|e| if let Event::Text(t) = e { Some(t.as_str()) } else { None }).collect()
    }

    #[test]
    fn claude_por_partes_sin_repetir_el_mensaje_completo() {
        let (events, r) = read(Agent::Claude, &[
            r#"{"type":"system","subtype":"init","session_id":"s1"}"#,
            r#"{"type":"stream_event","event":{"type":"message_start"}}"#,
            r#"{"type":"stream_event","event":{"type":"content_block_start","content_block":{"type":"tool_use","name":"mcp__caudal__resumen_mes"}}}"#,
            r#"{"type":"stream_event","event":{"type":"message_start"}}"#,
            r#"{"type":"stream_event","event":{"type":"content_block_start","content_block":{"type":"text"}}}"#,
            r#"{"type":"stream_event","event":{"type":"content_block_delta","delta":{"type":"text_delta","text":"Gas"}}}"#,
            r#"{"type":"stream_event","event":{"type":"content_block_delta","delta":{"type":"text_delta","text":"taste"}}}"#,
            r#"{"type":"assistant","message":{"content":[{"type":"text","text":"Gastaste"}]}}"#,
            r#"{"type":"result","subtype":"success","is_error":false,"result":"Gastaste"}"#,
        ]);
        assert_eq!(events[..2], [Event::Session("s1".into()), Event::Tool("resumen_mes".into())]);
        assert_eq!(answer(&events), "Gastaste");
        assert_eq!(r.finish(true, ""), Ok(()));
    }

    #[test]
    fn claude_sin_partes_y_con_errores() {
        let (events, _) = read(Agent::Claude, &[
            r#"{"type":"assistant","message":{"content":[{"type":"text","text":"Uno"},{"type":"tool_use","name":"x"}]}}"#,
            r#"{"type":"assistant","message":{"content":[{"type":"text","text":"Dos"}]}}"#,
        ]);
        assert_eq!(answer(&events), "Uno\n\nDos");
        let failure = |line| read(Agent::Claude, &[line]).1.finish(false, "").unwrap_err();
        assert_eq!(
            failure(r#"{"type":"result","subtype":"success","is_error":true,"result":"Not logged in · Please run /login"}"#),
            Failure::NotSignedIn(Agent::Claude)
        );
        assert_eq!(failure(r#"{"type":"result","subtype":"error_max_turns","is_error":true}"#), Failure::TooManySteps);
    }

    #[test]
    fn codex_mensajes_enteros_y_errores_pasajeros() {
        let (events, r) = read(Agent::Codex, &[
            "aviso suelto",
            r#"{"type":"thread.started","thread_id":"t1"}"#,
            r#"{"type":"item.started","item":{"type":"mcp_tool_call","server":"caudal","tool":"tendencias"}}"#,
            r#"{"type":"item.completed","item":{"type":"agent_message","text":"Uno"}}"#,
            r#"{"type":"error","message":"Reconnecting..."}"#,
            r#"{"type":"item.completed","item":{"type":"agent_message","text":"Dos"}}"#,
            r#"{"type":"turn.completed","usage":{}}"#,
        ]);
        assert_eq!(events[..2], [Event::Session("t1".into()), Event::Tool("tendencias".into())]);
        assert_eq!((answer(&events).as_str(), r.finish(true, "")), ("Uno\n\nDos", Ok(())));
        let limit = r#"{"type":"turn.failed","error":{"message":"You've hit your usage limit."}}"#;
        assert_eq!(read(Agent::Codex, &[limit]).1.finish(false, ""), Err(Failure::LimitReached(Agent::Codex)));
    }

    #[test]
    fn gemini_junta_los_trozos_de_un_mismo_mensaje() {
        let (events, r) = read(Agent::Gemini, &[
            r#"{"type":"init","session_id":"g1","model":"x"}"#,
            r#"{"type":"message","role":"user","content":"hola"}"#,
            r#"{"type":"message","role":"assistant","content":"Un","delta":true}"#,
            r#"{"type":"message","role":"assistant","content":"o","delta":true}"#,
            r#"{"type":"tool_use","tool_name":"mcp_caudal_por_cobrar","tool_id":"1","parameters":{}}"#,
            r#"{"type":"message","role":"assistant","content":"Dos","delta":true}"#,
            r#"{"type":"result","status":"success"}"#,
        ]);
        assert!(events.contains(&Event::Tool("por_cobrar".into())));
        assert_eq!((answer(&events).as_str(), r.finish(true, "")), ("Uno\n\nDos", Ok(())));
    }

    #[test]
    fn antigravity_un_parrafo_por_paso() {
        let (events, r) = read(Agent::Antigravity, &[
            r#"{"event":"init","conversation_id":"a1","init":{"tools":["run_command"]}}"#,
            r#"{"event":"step_update","step_update":{"step_index":0,"state":"DONE","step_type":"user_input"}}"#,
            r#"{"event":"step_update","step_update":{"step_index":1,"state":"DONE","step_type":"agent_response","text_delta":"\n"}}"#,
            r#"{"event":"step_update","step_update":{"step_index":2,"state":"ACTIVE","step_type":"tool","tool_name":"mcp_caudal_resumen_mes"}}"#,
            r#"{"event":"step_update","step_update":{"step_index":2,"state":"DONE","step_type":"tool","tool_name":"mcp_caudal_resumen_mes"}}"#,
            r#"{"event":"step_update","step_update":{"step_index":3,"state":"ACTIVE","step_type":"agent_response","text_delta":"Un"}}"#,
            r#"{"event":"step_update","step_update":{"step_index":3,"state":"DONE","step_type":"agent_response","text_delta":"o"}}"#,
            r#"{"event":"step_update","step_update":{"step_index":5,"state":"DONE","step_type":"agent_response","text_delta":"Dos"}}"#,
            r#"{"event":"result","result":{"status":"SUCCESS","response":"Dos"}}"#,
        ]);
        assert_eq!(events[..2], [Event::Session("a1".into()), Event::Tool("resumen_mes".into())]);
        assert_eq!(events.iter().filter(|e| matches!(e, Event::Tool(_))).count(), 1);
        assert_eq!((answer(&events).as_str(), r.finish(true, "")), ("Uno\n\nDos", Ok(())));
        // Sale con 0 aunque haya fallado: manda lo que dice al terminar.
        let fail = |error: &str| {
            let line = format!(r#"{{"event":"result","result":{{"status":"ERROR","error":"{error}"}}}}"#);
            read(Agent::Antigravity, &[&line]).1.finish(true, "").unwrap_err()
        };
        assert_eq!(fail("authentication required"), Failure::NotSignedIn(Agent::Antigravity));
        assert_eq!(fail("quota exceeded"), Failure::LimitReached(Agent::Antigravity));
    }

    #[test]
    fn explica_un_fallo_que_solo_salio_por_la_salida_de_errores() {
        let stderr = "Aviso: login opcional\nAn unexpected critical error occurred:IneligibleTierError: This client is no longer supported\n    at f (x.js:1)";
        let fail = |text: &str| Reader::new(Agent::Gemini).finish(false, text).unwrap_err();
        assert_eq!(fail(stderr), Failure::Unsupported(Agent::Gemini));
        assert_eq!(fail("uno\nse rompió\n"), Failure::Other("se rompió".into()));
        assert!(fail("").to_string().contains("sin responder"));
    }
}
