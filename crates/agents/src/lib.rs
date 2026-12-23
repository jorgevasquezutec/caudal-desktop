//! El agente de cada persona: Caudal ejecuta el programa oficial que ya tiene
//! instalado y con su sesión iniciada, o un modelo que corre en su computadora.
//! Nunca lee ni guarda sus credenciales.
//!
//! Cada uno se lanza encerrado: sin terminal, archivos, web ni otros servidores
//! MCP. Lo único que puede usar son las herramientas de `caudal mcp`.

mod command;
mod events;
mod find;
mod group;
mod ollama;
mod server;

pub use find::{command as prepare, find, find_all, program, Installed, Model};
pub use ollama::is_here as ollama_is_here;

use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::process::Stdio;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Agent {
    Claude,
    Codex,
    /// Antigravity CLI: el que Google ofrece hoy para cuentas personales.
    Antigravity,
    Gemini,
    /// Un modelo de la propia computadora. No tiene programa que abrir.
    Ollama,
}

impl Agent {
    pub const ALL: [Agent; 5] = [Agent::Claude, Agent::Codex, Agent::Antigravity, Agent::Gemini, Agent::Ollama];

    pub fn name(self) -> &'static str {
        match self {
            Self::Claude => "Claude Code",
            Self::Codex => "Codex",
            Self::Antigravity => "Antigravity CLI",
            Self::Gemini => "Gemini CLI",
            Self::Ollama => "Ollama",
        }
    }
    /// El programa, y también lo que se escribe en la terminal para abrirlo.
    pub fn binary(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::Codex => "codex",
            Self::Antigravity => "agy",
            Self::Gemini => "gemini",
            Self::Ollama => "ollama",
        }
    }
    /// A quién le llega lo que el agente lee. `None` = a nadie: no sale de aquí.
    pub fn company(self) -> Option<&'static str> {
        match self {
            Self::Claude => Some("Anthropic"),
            Self::Codex => Some("OpenAI"),
            Self::Antigravity | Self::Gemini => Some("Google"),
            Self::Ollama => None,
        }
    }
    pub fn website(self) -> &'static str {
        match self {
            Self::Claude => "https://claude.com/claude-code",
            Self::Codex => "https://developers.openai.com/codex/cli",
            Self::Antigravity => "https://antigravity.google/docs/install",
            Self::Gemini => "https://geminicli.com",
            Self::Ollama => "https://ollama.com/download",
        }
    }
    fn sign_in(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::Codex => "codex login",
            Self::Antigravity => "agy login",
            Self::Gemini => "gemini",
            Self::Ollama => "ollama serve",
        }
    }
}

/// Qué herramientas de Caudal recibe.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Access {
    /// Consultar cifras.
    Read,
    /// Además, leer los documentos y dejar propuestas.
    Propose,
    /// Consultar y pedir cambios, que quedan por confirmar en esa respuesta del chat.
    Chat(String),
}

#[derive(Debug, Clone)]
pub struct Request {
    pub installed: Installed,
    /// El propio Caudal, que hace de servidor MCP.
    pub caudal: PathBuf,
    pub data_dir: PathBuf,
    pub access: Access,
    pub system: String,
    pub prompt: String,
    /// Conversación que continúa.
    pub session: Option<String>,
    pub timeout: Duration,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    /// Con qué id continuar esta conversación.
    Session(String),
    /// Un trozo más de la respuesta.
    Text(String),
    /// Empezó a usar una herramienta de Caudal (sin prefijos).
    Tool(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Failure {
    /// Está instalado, pero hay que abrirlo.
    NotRunning(Agent),
    NotSignedIn(Agent),
    LimitReached(Agent),
    /// Su empresa ya no permite usarlo con el tipo de cuenta de la persona.
    Unsupported(Agent),
    TooManySteps,
    TimedOut,
    /// No se pudo ejecutar o terminó mal; lleva lo que dijo.
    Other(String),
}

impl std::fmt::Display for Failure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotRunning(a) => write!(f, "{} no está abierto. Ábrelo y vuelve a intentar.", a.name()),
            Self::NotSignedIn(a) => write!(
                f,
                "{} no tiene la sesión iniciada. Abre una terminal, ejecuta «{}» y vuelve a intentar.",
                a.name(),
                a.sign_in()
            ),
            Self::LimitReached(a) => write!(f, "Llegaste al límite de tu plan en {}. Intenta más tarde.", a.name()),
            Self::Unsupported(a) => write!(
                f,
                "{} ya no funciona con tu tipo de cuenta. Configúralo con una clave de API o elige otro agente en Ajustes.",
                a.name()
            ),
            Self::TooManySteps => f.write_str("Necesitó demasiados pasos. Prueba con algo más específico."),
            Self::TimedOut => f.write_str("El agente tardó demasiado y se detuvo."),
            Self::Other(detail) if detail.is_empty() => f.write_str("El agente terminó sin responder. Intenta de nuevo."),
            Self::Other(detail) => write!(f, "El agente no pudo responder: {detail}"),
        }
    }
}
impl std::error::Error for Failure {}

/// Ejecuta el agente hasta que termina. Soltar el futuro lo detiene.
pub async fn run(request: &Request, mut on_event: impl FnMut(Event)) -> Result<(), Failure> {
    if request.installed.agent == Agent::Ollama {
        let work = ollama::run(request, &mut on_event);
        return tokio::time::timeout(request.timeout, work).await.map_err(|_| Failure::TimedOut)?;
    }
    let other = |e: std::io::Error| Failure::Other(e.to_string());
    // Antigravity pide nombrar las que quiere tener a mano desde el principio.
    let tools = match request.installed.agent {
        Agent::Antigravity => server::Caudal::open(request).await.map_err(other)?.tools().await.map_err(other)?,
        _ => vec![],
    };
    let mut command = command::build(request, &tools).map_err(other)?;
    command.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
    #[cfg(unix)]
    command.process_group(0);
    let mut child = command.spawn().map_err(other)?;
    let _group = group::Group::of(&child);

    let (stdin, stdout, stderr) = (child.stdin.take(), child.stdout.take(), child.stderr.take());
    let work = async {
        // Las tres a la vez: si una tubería se llena, el agente se queda esperando.
        let write = async {
            if let Some(mut stdin) = stdin {
                // Si no la lee entera, el motivo sale por su propia respuesta.
                let _ = stdin.write_all(command::prompt(request).as_bytes()).await;
            }
        };
        let errors = async {
            let mut text = vec![];
            if let Some(stderr) = stderr {
                let _ = stderr.take(64 * 1024).read_to_end(&mut text).await;
            }
            String::from_utf8_lossy(&text).into_owned()
        };
        let read = async {
            let mut reader = events::Reader::new(request.installed.agent);
            let mut lines = BufReader::new(stdout?).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                reader.line(&line).into_iter().for_each(&mut on_event);
            }
            Some(reader)
        };
        let ((), stderr, reader) = tokio::join!(write, errors, read);
        (stderr, reader, child.wait().await)
    };
    let (stderr, reader, status) = tokio::time::timeout(request.timeout, work).await.map_err(|_| Failure::TimedOut)?;
    let Some(reader) = reader else { return Err(Failure::Other(String::new())) };
    reader.finish(status.map_err(other)?.success(), &stderr)
}
