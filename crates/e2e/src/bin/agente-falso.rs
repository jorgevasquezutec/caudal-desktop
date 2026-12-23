//! Hace de Claude Code en las pruebas: se lanza con las mismas opciones, habla
//! MCP de verdad con `caudal mcp` y contesta en el mismo formato. Lo único
//! inventado es el modelo: aquí las decisiones son reglas fijas.

use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Read, Write};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

struct Caudal {
    child: Child,
    input: ChildStdin,
    output: BufReader<ChildStdout>,
    next: u64,
}

impl Caudal {
    fn connect(config: &Value) -> Self {
        let server = &config["mcpServers"]["caudal"];
        let args = server["args"].as_array().expect("args").iter().filter_map(Value::as_str);
        let env = server["env"].as_object().expect("env").iter().filter_map(|(k, v)| Some((k, v.as_str()?)));
        let mut child = Command::new(server["command"].as_str().expect("command"))
            .args(args)
            .envs(env)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .expect("abrir caudal mcp");
        let (input, output) = (child.stdin.take().expect("stdin"), child.stdout.take().expect("stdout"));
        let mut caudal = Self { child, input, output: BufReader::new(output), next: 0 };
        let me = json!({"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "claude-code", "version": "0"}});
        caudal.request("initialize", me);
        writeln!(caudal.input, "{}", json!({"jsonrpc": "2.0", "method": "notifications/initialized"})).expect("escribir");
        caudal
    }

    fn request(&mut self, method: &str, params: Value) -> Value {
        self.next += 1;
        writeln!(self.input, "{}", json!({"jsonrpc": "2.0", "id": self.next, "method": method, "params": params})).expect("escribir");
        loop {
            let mut line = String::new();
            assert!(self.output.read_line(&mut line).expect("leer") > 0, "caudal mcp se cerró");
            let answer: Value = serde_json::from_str(&line).expect("json");
            if answer["id"] == json!(self.next) {
                return answer["result"].clone();
            }
        }
    }

    /// Avisa que la usa, como Claude, y devuelve su respuesta ya leída.
    fn tool(&mut self, name: &str, arguments: Value) -> Value {
        let block = json!({"type": "tool_use", "name": format!("mcp__caudal__{name}")});
        say(&json!({"type": "stream_event", "event": {"type": "content_block_start", "content_block": block}}));
        let result = self.request("tools/call", json!({"name": name, "arguments": arguments}));
        assert_ne!(result["isError"], json!(true), "{name}: {result}");
        serde_json::from_str(result["content"][0]["text"].as_str().unwrap_or("null")).unwrap_or(Value::Null)
    }
}
impl Drop for Caudal {
    fn drop(&mut self) {
        let _ = self.child.kill();
    }
}

fn say(event: &Value) {
    println!("{event}");
    std::io::stdout().flush().expect("salida");
}

fn answer(text: &str) {
    say(&json!({"type": "stream_event", "event": {"type": "content_block_start", "content_block": {"type": "text"}}}));
    for part in text.split_inclusive(' ') {
        say(&json!({"type": "stream_event", "event": {"type": "content_block_delta", "delta": {"type": "text_delta", "text": part}}}));
    }
    say(&json!({"type": "result", "subtype": "success", "is_error": false, "result": text}));
}

/// Los documentos con "pago" o "cobrado" son compras; el resto, publicidad.
fn read_documents(caudal: &mut Caudal) {
    let pending = caudal.tool("documentos_pendientes", json!({}));
    for d in pending["documents"].as_array().into_iter().flatten() {
        let (id, day) = (&d["id"], &d["date"]);
        let read = caudal.tool("leer_documento", json!({"id": id}));
        let text = read["content"].as_str().unwrap_or_default();
        let amount = text.split("S/ ").nth(1).and_then(|t| t.split_whitespace().next()).map(|t| t.trim_end_matches([',', '.']));
        match amount.and_then(|a| a.parse::<f64>().ok()) {
            Some(amount) if text.contains("pago") || text.contains("cobrado") => {
                let item = json!({"kind": "expense", "amount": amount, "currency": "PEN", "date": day,
                    "counterparty": d["title"], "reason": "Lo dice el documento"});
                caudal.tool("proponer_movimientos", json!({"documentId": id, "movements": [item]}));
            }
            _ => {
                caudal.tool("documento_sin_movimientos", json!({"documentId": id, "reason": "Es publicidad"}));
            }
        }
    }
    answer("Listo.");
}

fn categorize(caudal: &mut Caudal) {
    let found = caudal.tool("buscar_movimientos", json!({"category": "Sin categoría", "kind": "expense"}));
    let items: Vec<Value> = found["movements"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|m| json!({"movementId": m["id"], "category": "Entretenimiento", "reason": "Parece un libro"}))
        .collect();
    caudal.tool("proponer_categorias", json!({"items": items}));
    caudal.tool("proponer_regla", json!({"keyword": "libreria", "category": "Entretenimiento", "kind": "expense"}));
    answer("Listo.");
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "--version") {
        println!("9.9.9 (de prueba)");
        return;
    }
    let after = |flag: &str| args.iter().position(|a| a == flag).and_then(|i| args.get(i + 1));
    let config: Value = serde_json::from_str(after("--mcp-config").expect("--mcp-config")).expect("configuración");
    let mut prompt = String::new();
    std::io::stdin().read_to_string(&mut prompt).expect("entrada");
    say(&json!({"type": "system", "subtype": "init", "session_id": "conversacion-1"}));

    if prompt.contains("sin sesión") && !std::path::Path::new("sesion-iniciada").exists() {
        std::fs::write("sesion-iniciada", "").expect("marca");
        say(&json!({"type": "result", "subtype": "success", "is_error": true, "result": "Not logged in · Please run /login"}));
        std::process::exit(1);
    }
    let mut caudal = Caudal::connect(&config);
    if prompt.starts_with("Interpreta los documentos") {
        return read_documents(&mut caudal);
    }
    if prompt.starts_with("Hay movimientos sin categoría") {
        return categorize(&mut caudal);
    }
    let month = caudal.tool("resumen_mes", json!({}));
    if prompt.contains("sin apuro") {
        std::fs::write("trabajando", std::process::id().to_string()).expect("marca");
        std::thread::sleep(std::time::Duration::from_secs(60));
    }
    let again = if after("--resume").is_some() { "Como te decía: " } else { "" };
    let spent = month.pointer("/byCurrency/PEN/expense/total").and_then(Value::as_str).unwrap_or("0.00");
    answer(&format!("{again}gastaste **S/ {spent}** este mes.\n\n| Moneda | Gasto |\n|---|---|\n| Soles | {spent} |\n\n- <b>uno</b>"));
}
