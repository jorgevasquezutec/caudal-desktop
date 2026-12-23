//! Con qué opciones se lanza cada agente. Todas buscan lo mismo: que su única
//! forma de tocar el mundo sea `caudal mcp`, y que nada de lo que la persona
//! tenga configurado (otros servidores, extensiones, permisos) entre aquí.

use crate::find;
use crate::{Access, Agent, Request};
use serde_json::{json, Value};
use std::io;
use std::path::PathBuf;
use tokio::process::Command;

const MAX_TURNS: &str = "60";

/// Funciones de Codex que dan otra salida además de Caudal.
const CODEX_OFF: [&str; 17] = [
    "apps", "browser_use", "browser_use_external", "computer_use", "goals", "hooks", "image_generation", "in_app_browser",
    "multi_agent", "plugins", "remote_plugin", "shell_snapshot", "shell_tool", "skill_mcp_dependency_install",
    "tool_suggest", "unified_exec", "view_image",
];

/// Sin permiso para nada, salvo lo que ofrece Caudal.
const GEMINI_POLICY: &str = r#"[[rule]]
toolName = "*"
decision = "deny"
priority = 900

[[rule]]
mcpName = "caudal"
decision = "allow"
priority = 950
"#;

pub fn mcp_args(r: &Request) -> Vec<&str> {
    match &r.access {
        Access::Read => vec!["mcp", "--solo-lectura"],
        Access::Propose => vec!["mcp"],
        Access::Chat(turn) => vec!["mcp", "--conversacion", turn],
    }
}

fn server(r: &Request) -> Value {
    json!({
        "command": r.caudal,
        "args": mcp_args(r),
        "env": {"CAUDAL_DATA_DIR": r.data_dir},
    })
}

/// Una carpeta propia y estable: ahí guarda cada agente sus conversaciones, y no
/// encuentra instrucciones ni proyectos de la persona.
pub fn work_dir(r: &Request) -> io::Result<PathBuf> {
    let dir = r.data_dir.join("agente");
    std::fs::create_dir_all(&dir)?;
    Ok(dir)
}

pub fn build(r: &Request) -> io::Result<Command> {
    let dir = work_dir(r)?;
    let mut c = find::command(&r.installed.path);
    c.current_dir(&dir).env("NO_COLOR", "1");
    // Abierto desde otro agente (al desarrollar), no debe creerse parte de él.
    for (name, _) in std::env::vars_os() {
        let name = name.to_string_lossy();
        if name == "CLAUDECODE" || name.starts_with("CLAUDE_CODE_") || name.starts_with("CODEX_SANDBOX") {
            c.env_remove(&*name);
        }
    }
    match r.installed.agent {
        Agent::Claude => claude(r, &mut c),
        Agent::Codex => codex(r, &mut c),
        Agent::Gemini => gemini(r, &mut c, &dir)?,
        // No tiene programa: habla con él `ollama::run`.
        Agent::Ollama => return Err(io::ErrorKind::Unsupported.into()),
    }
    Ok(c)
}

/// Lo que se le escribe. Va por la entrada estándar: como argumento lo vería
/// cualquier programa de la computadora.
pub fn prompt(r: &Request) -> String {
    r.prompt.clone()
}

fn claude(r: &Request, c: &mut Command) {
    c.args(["-p", "--output-format", "stream-json", "--verbose", "--include-partial-messages"])
        .args(["--mcp-config", &json!({"mcpServers": {"caudal": server(r)}}).to_string(), "--strict-mcp-config"])
        .args(["--tools", "", "--allowedTools", "mcp__caudal", "--permission-mode", "dontAsk"])
        .args(["--setting-sources", "", "--disable-slash-commands"])
        .args(["--max-turns", MAX_TURNS, "--append-system-prompt", &r.system]);
    if let Some(id) = &r.session {
        c.args(["--resume", id]);
    }
}

fn codex(r: &Request, c: &mut Command) {
    // Un texto o una lista en JSON también es TOML válido.
    let mut set = |key: &str, value: Value| {
        c.args(["-c", &format!("{key}={value}")]);
    };
    set("mcp_servers.caudal.command", json!(r.caudal));
    set("mcp_servers.caudal.args", json!(mcp_args(r)));
    set("mcp_servers.caudal.env.CAUDAL_DATA_DIR", json!(r.data_dir));
    set("mcp_servers.caudal.default_tools_approval_mode", json!("approve"));
    set("mcp_servers.caudal.required", json!(true));
    set("developer_instructions", json!(r.system));
    set("sandbox_mode", json!("read-only"));
    set("approval_policy", json!("never"));
    set("web_search", json!("disabled"));
    for feature in CODEX_OFF {
        set(&format!("features.{feature}"), json!(false));
    }
    c.arg("exec");
    if r.session.is_some() {
        c.arg("resume");
    }
    c.args(["--json", "--skip-git-repo-check", "--ignore-user-config", "--ignore-rules"]);
    c.args(r.session.as_deref());
    c.arg("-");
}

fn gemini(r: &Request, c: &mut Command, dir: &std::path::Path) -> io::Result<()> {
    let config = dir.join(".gemini");
    std::fs::create_dir_all(&config)?;
    let mut caudal = server(r);
    caudal["trust"] = json!(true);
    let settings = json!({"mcpServers": {"caudal": caudal}, "mcp": {"allowed": ["caudal"]}});
    std::fs::write(config.join("settings.json"), settings.to_string())?;
    let (policy, system) = (dir.join("gemini-permisos.toml"), dir.join("gemini-instrucciones.md"));
    std::fs::write(&policy, GEMINI_POLICY)?;
    std::fs::write(&system, &r.system)?;
    c.env("GEMINI_SYSTEM_MD", system)
        .args(["--output-format", "stream-json", "--skip-trust", "--extensions", "none"])
        .args(["--allowed-mcp-server-names", "caudal", "--policy"])
        .arg(policy);
    if let Some(id) = &r.session {
        c.args(["--resume", id]);
    }
    Ok(())
}
