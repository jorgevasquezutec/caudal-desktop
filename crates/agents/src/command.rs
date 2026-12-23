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

/// Por si algo se le ofreciera a pesar de su lista cerrada: nada fuera de Caudal.
/// Sin nadie a quien preguntarle, lo que no está permitido aquí se niega.
const ANTIGRAVITY_SETTINGS: &str = r#"{"agentMode":"","toolPermission":"request-review","allowNonWorkspaceAccess":false,"permissions":{"allow":["mcp(caudal/*)"],"deny":["command(*)","read_file(*)","write_file(*)","read_url(*)","execute_url(*)"]}}"#;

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

/// Una clase de encargo. El chat y los documentos pueden ir a la vez: lo que un agente
/// lee de un archivo no se comparte entre ellos.
fn errand(access: &Access) -> &'static str {
    match access {
        Access::Read => "consulta",
        Access::Propose => "documentos",
        Access::Chat(_) => "chat",
    }
}

/// Una carpeta propia y estable: ahí guarda cada agente sus conversaciones, y no
/// encuentra instrucciones ni proyectos de la persona.
pub fn work_dir(r: &Request) -> io::Result<PathBuf> {
    let mut dir = r.data_dir.join("agente");
    // Lee sus permisos de la carpeta en la que se abre.
    if r.installed.agent == Agent::Gemini {
        dir.push(errand(&r.access));
    }
    std::fs::create_dir_all(&dir)?;
    Ok(dir)
}

/// `tools`: las de Caudal, como las describe `server::Caudal::tools`.
pub fn build(r: &Request, tools: &[Value]) -> io::Result<Command> {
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
        Agent::Antigravity => antigravity(r, &mut c, &dir, tools)?,
        Agent::Gemini => gemini(r, &mut c, &dir)?,
        // No tiene programa: habla con él `ollama::run`.
        Agent::Ollama => return Err(io::ErrorKind::Unsupported.into()),
    }
    Ok(c)
}

/// Lo que se le escribe. Va por la entrada estándar: como argumento lo vería
/// cualquier programa de la computadora.
pub fn prompt(r: &Request) -> String {
    match r.installed.agent {
        Agent::Antigravity => format!("{}\n", json!({"event": "user", "message": {"content": r.prompt}})),
        _ => r.prompt.clone(),
    }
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

/// Sus permisos no bastan: aun negándolo todo, el modelo ve los otros servidores de la
/// persona. Un agente propio que trae su servidor y ninguna herramienta más, no.
fn antigravity(r: &Request, c: &mut Command, dir: &std::path::Path, tools: &[Value]) -> io::Result<()> {
    let name = &format!("caudal-{}", errand(&r.access));
    let agents = dir.join(".agents").join("agents");
    std::fs::create_dir_all(&agents)?;
    let mut caudal = server(r);
    caudal["name"] = json!("caudal");
    // Si no, a veces espera que el modelo lea cómo se usan en un archivo, que tiene negado.
    let names = tools.iter().filter_map(|t| t.pointer("/function/name")?.as_str());
    caudal["tools"] = names.map(|name| (name.to_owned(), json!({"eager": true}))).collect();
    // Un valor en JSON también es YAML válido.
    let head = [
        ("name", json!(name)),
        ("description", json!("Asistente de Caudal")),
        ("tools", json!([])),
        ("excludeDefaultComponents", json!(true)),
        ("subagent", json!(false)),
        ("mcpServers", json!([caudal])),
    ];
    let head: String = head.iter().map(|(key, value)| format!("{key}: {value}\n")).collect();
    std::fs::write(agents.join(format!("{name}.md")), format!("---\n{head}---\n\n{}\n", r.system))?;
    // Con el servidor que comparte entre ventanas, seguiría vivo el Caudal de otro encargo.
    c.args(["--no-server", "--input-format", "stream-json", "--output-format", "stream-json"])
        .args(["--agent", name, "--settings", ANTIGRAVITY_SETTINGS]);
    if let Some(id) = &r.session {
        c.args(["--conversation", id]);
    }
    Ok(())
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

#[cfg(test)]
mod tests {
    use super::*;

    fn request(agent: Agent, access: Access, data_dir: &std::path::Path) -> Request {
        Request {
            installed: find::Installed { agent, path: "/x/agente".into(), model: None },
            caudal: "/x/con espacio/caudal".into(),
            data_dir: data_dir.into(),
            access,
            system: "Eres el asistente.\n---\nBreve.".into(),
            prompt: "¿cuánto\ngasté?".into(),
            session: Some("a1".into()),
            timeout: std::time::Duration::from_secs(1),
        }
    }

    #[test]
    fn gemini_no_mezcla_los_permisos_del_chat_con_los_de_los_documentos() {
        let dir = tempfile::tempdir().unwrap();
        let settings = |access| {
            let command = build(&request(Agent::Gemini, access, dir.path()), &[]).unwrap();
            command.as_std().get_current_dir().unwrap().join(".gemini/settings.json")
        };
        let (chat, documents) = (settings(Access::Chat("t1".into())), settings(Access::Propose));
        assert_ne!(chat, documents);
        let args = |path| -> Value {
            let text = std::fs::read_to_string(path).unwrap();
            serde_json::from_str::<Value>(&text).unwrap()["mcpServers"]["caudal"]["args"].clone()
        };
        assert_eq!((args(chat), args(documents)), (json!(["mcp", "--conversacion", "t1"]), json!(["mcp"])));
    }

    #[test]
    fn antigravity_solo_recibe_lo_de_caudal() {
        let dir = tempfile::tempdir().unwrap();
        let request = request(Agent::Antigravity, Access::Chat("t1".into()), dir.path());
        let command = build(&request, &[json!({"function": {"name": "resumen_mes"}})]).unwrap();
        let args: Vec<_> = command.as_std().get_args().map(|a| a.to_string_lossy().into_owned()).collect();
        assert!(args.windows(2).any(|a| a == ["--agent", "caudal-chat"]) && args.windows(2).any(|a| a == ["--conversation", "a1"]));
        assert!(!args.iter().any(|a| a.contains("gasté")), "lo vería cualquier programa: {args:?}");
        assert_eq!(prompt(&request).lines().count(), 1, "un mensaje por línea");

        let agent = std::fs::read_to_string(dir.path().join("agente/.agents/agents/caudal-chat.md")).unwrap();
        let (head, body) = agent.strip_prefix("---\n").unwrap().split_once("\n---\n").unwrap();
        assert_eq!(body.trim(), request.system);
        let value = |key: &str| -> Value {
            let line = head.lines().find_map(|l| l.strip_prefix(&format!("{key}: "))).unwrap();
            serde_json::from_str(line).unwrap()
        };
        assert_eq!((value("tools"), value("excludeDefaultComponents")), (json!([]), json!(true)));
        let servers = value("mcpServers");
        assert_eq!(servers.as_array().unwrap().len(), 1);
        assert_eq!(servers[0]["args"], json!(["mcp", "--conversacion", "t1"]));
        assert_eq!(servers[0]["tools"], json!({"resumen_mes": {"eager": true}}));
        assert!(serde_json::from_str::<Value>(ANTIGRAVITY_SETTINGS).is_ok());
    }
}
