//! El otro lado de `caudal mcp`, para los modelos que no traen quien lo hable.

use crate::{command, Request};
use serde_json::{json, Value};
use std::io;
use std::process::Stdio;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, Lines};
use tokio::process::{Child, ChildStdin, ChildStdout};

pub struct Caudal {
    /// Al soltarlo se cierra.
    _child: Child,
    input: ChildStdin,
    lines: Lines<BufReader<ChildStdout>>,
    next: u64,
}

impl Caudal {
    pub async fn open(r: &Request) -> io::Result<Self> {
        command::work_dir(r)?;
        let mut c = crate::find::command(&r.caudal);
        c.args(command::mcp_args(r)).env("CAUDAL_DATA_DIR", &r.data_dir).kill_on_drop(true);
        let mut child = c.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn()?;
        let (Some(input), Some(output)) = (child.stdin.take(), child.stdout.take()) else {
            return Err(io::ErrorKind::BrokenPipe.into());
        };
        let mut caudal = Self { _child: child, input, lines: BufReader::new(output).lines(), next: 0 };
        let me = json!({"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "ollama", "version": env!("CARGO_PKG_VERSION")}});
        caudal.request("initialize", me).await?;
        caudal.send(&json!({"jsonrpc": "2.0", "method": "notifications/initialized"})).await?;
        Ok(caudal)
    }

    async fn send(&mut self, message: &Value) -> io::Result<()> {
        self.input.write_all(format!("{message}\n").as_bytes()).await?;
        self.input.flush().await
    }

    async fn request(&mut self, method: &str, params: Value) -> io::Result<Value> {
        self.next += 1;
        let id = self.next;
        self.send(&json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params})).await?;
        while let Some(line) = self.lines.next_line().await? {
            let Ok(answer) = serde_json::from_str::<Value>(&line) else { continue };
            if answer["id"] == json!(id) {
                return Ok(answer);
            }
        }
        Err(io::Error::other("Caudal dejó de responder a tu agente"))
    }

    /// Como las pide Ollama.
    pub async fn tools(&mut self) -> io::Result<Vec<Value>> {
        let answer = self.request("tools/list", json!({})).await?;
        let list = answer.pointer("/result/tools").and_then(Value::as_array).cloned().unwrap_or_default();
        Ok(list
            .iter()
            .map(|t| {
                json!({"type": "function", "function": {
                    "name": t["name"], "description": t["description"], "parameters": t["inputSchema"],
                }})
            })
            .collect())
    }

    /// Un error de la herramienta también es una respuesta: el modelo lo corrige.
    pub async fn call(&mut self, name: &str, arguments: Value) -> io::Result<String> {
        let answer = self.request("tools/call", json!({"name": name, "arguments": arguments})).await?;
        if let Some(text) = answer.pointer("/result/content/0/text").and_then(Value::as_str) {
            return Ok(text.to_owned());
        }
        let problem = answer.pointer("/error/message").and_then(Value::as_str).unwrap_or("No se pudo usar");
        Ok(format!("Error: {problem}"))
    }
}
