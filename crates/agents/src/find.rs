//! Dónde está instalado cada agente. Una app abierta desde Finder no hereda el
//! PATH de la terminal, así que también se mira en los lugares habituales.

use crate::{ollama, Agent};
use std::path::{Path, PathBuf};
use std::time::Duration;
use tokio::process::Command;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Installed {
    pub agent: Agent,
    /// Su programa; vacío si es un modelo de la computadora.
    pub path: PathBuf,
    pub model: Option<Model>,
}

/// Un modelo que corre en la computadora.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Model {
    pub name: String,
    /// Bytes: casi lo mismo ocupa en memoria al usarlo.
    pub size: u64,
    /// La memoria de la computadora, más la de su tarjeta gráfica si tiene una aparte.
    pub room: u64,
}

impl Model {
    /// Si ocuparía más de la mitad de la memoria, que además usan los otros programas.
    pub fn is_heavy(&self) -> bool {
        self.room > 0 && self.size + self.size / 3 > self.room / 2
    }
}

/// Memoria donde puede ir un modelo. Una tarjeta NVIDIA trae la suya; en una Mac es la misma.
pub(crate) async fn room() -> u64 {
    let mut ask = command(Path::new("nvidia-smi"));
    ask.args(["--query-gpu=memory.total", "--format=csv,noheader,nounits"]).kill_on_drop(true);
    let output = tokio::time::timeout(Duration::from_secs(5), ask.output()).await;
    let graphics: u64 = output.ok().and_then(std::result::Result::ok).map_or(0, |o| {
        String::from_utf8_lossy(&o.stdout).lines().filter_map(|l| l.trim().parse::<u64>().ok()).sum::<u64>() << 20
    });
    memory().map_or(0, |m| m + graphics)
}

/// Memoria de la computadora, en bytes.
#[cfg(unix)]
pub fn memory() -> Option<u64> {
    // SAFETY: solo consulta dos números del sistema.
    let (pages, size) = unsafe { (libc::sysconf(libc::_SC_PHYS_PAGES), libc::sysconf(libc::_SC_PAGESIZE)) };
    Some(u64::try_from(pages).ok()? * u64::try_from(size).ok()?)
}
#[cfg(windows)]
pub fn memory() -> Option<u64> {
    use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    let mut status = MEMORYSTATUSEX { dwLength: size_of::<MEMORYSTATUSEX>() as u32, ..Default::default() };
    // SAFETY: recibe la estructura que pide, con su tamaño puesto.
    (unsafe { GlobalMemoryStatusEx(&mut status) } != 0).then_some(status.ullTotalPhys)
}

impl Installed {
    /// Distingue también entre dos modelos de la misma computadora.
    pub fn key(&self) -> String {
        match &self.model {
            Some(m) => format!("{}:{}", self.agent.binary(), m.name),
            None => self.agent.binary().to_owned(),
        }
    }
    pub fn label(&self) -> String {
        match &self.model {
            Some(m) => format!("{} · {}", m.name, self.agent.name()),
            None => self.agent.name().to_owned(),
        }
    }
    /// Cómo se llama el de esta `key`, aunque ya no esté.
    pub fn label_of(key: &str) -> String {
        let (binary, model) = key.split_once(':').map_or((key, None), |(b, m)| (b, Some(m)));
        let name = Agent::ALL.into_iter().find(|a| a.binary() == binary).map_or(binary, |a| a.name());
        model.map_or(name.to_owned(), |m| format!("{m} · {name}"))
    }
    /// Un aviso si usar este modelo puede dejar a la computadora sin memoria.
    pub fn warning(&self) -> Option<String> {
        let model = self.model.as_ref()?;
        let gigas = |bytes: u64| (bytes as f64 / 1e9).round();
        (ollama::is_here() && model.is_heavy()).then(|| {
            format!(
                "{} ocupa {} GB y tu computadora tiene {} GB de memoria para todo: puede ponerse muy lenta. Uno más chico irá mejor.",
                model.name,
                gigas(model.size),
                gigas(model.room),
            )
        })
    }

    /// Lo que responde a `--version`; sirve para saber que de verdad arranca.
    pub async fn version(&self) -> Option<String> {
        if let Some(model) = &self.model {
            // Lo acaba de decir Ollama: no hay nada que ejecutar.
            return Some(format!("{:.1} GB, en tu computadora", model.size as f64 / 1e9));
        }
        let mut command = command(&self.path);
        command.arg("--version").kill_on_drop(true);
        let output = tokio::time::timeout(Duration::from_secs(10), command.output()).await.ok()?.ok()?;
        let text = String::from_utf8_lossy(&output.stdout);
        let version = text.split_whitespace().find(|w| w.starts_with(|c: char| c.is_ascii_digit()))?;
        output.status.success().then(|| version.to_owned())
    }
}

/// El PATH con la carpeta del agente primero: Codex y Gemini necesitan el `node`
/// que está a su lado.
fn path_for(binary: &Path) -> std::ffi::OsString {
    let current = std::env::var_os("PATH").unwrap_or_default();
    let dirs = binary.parent().map(Path::to_path_buf).into_iter().chain(std::env::split_paths(&current));
    std::env::join_paths(dirs).unwrap_or(current)
}

/// En Windows, npm deja un `claude.cmd` que abre el programa de verdad. Pasar por
/// `cmd.exe` no sirve: no admite argumentos de varias líneas. Este es su destino.
fn shim_target(shim: &Path) -> Option<PathBuf> {
    let text = std::fs::read_to_string(shim).ok()?;
    let quoted = text.lines().find(|l| l.contains("%*"))?.split('"').skip(1).step_by(2);
    let relative = quoted.filter_map(|q| q.strip_prefix(r"%dp0%\").or(q.strip_prefix(r"%~dp0\"))).last()?;
    let target = relative.split('\\').fold(shim.parent()?.to_path_buf(), |path, part| path.join(part));
    target.is_file().then_some(target)
}

fn is_shim(path: &Path) -> bool {
    path.extension().is_some_and(|e| e.eq_ignore_ascii_case("cmd"))
}

/// Listo para agregarle argumentos.
pub fn command(path: &Path) -> Command {
    let target = if is_shim(path) { shim_target(path) } else { None };
    let mut command = match target {
        Some(program) if program.extension().is_some_and(|e| e.eq_ignore_ascii_case("exe")) => Command::new(program),
        Some(script) => {
            let node = path.with_file_name("node.exe");
            let mut command = Command::new(if node.is_file() { node } else { "node".into() });
            command.arg(script);
            command
        }
        None => Command::new(path),
    };
    // CREATE_NO_WINDOW: Caudal no tiene consola y Windows abriría una por cada agente.
    #[cfg(windows)]
    command.creation_flags(0x0800_0000);
    command.env("PATH", path_for(path));
    command
}

fn usual_dirs(home: &Path) -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = [".local/bin", ".claude/local", ".volta/bin", ".bun/bin", ".npm-global/bin", ".cargo/bin"]
        .iter()
        .map(|d| home.join(d))
        .collect();
    if cfg!(windows) {
        dirs.push(home.join("AppData/Roaming/npm"));
        return dirs;
    }
    dirs.extend(["/opt/homebrew/bin", "/usr/local/bin", "/usr/bin"].map(PathBuf::from));
    // nvm guarda cada versión de node aparte: primero la más nueva.
    let mut versions: Vec<_> = std::fs::read_dir(home.join(".nvm/versions/node"))
        .map(|entries| entries.flatten().map(|e| e.path()).collect())
        .unwrap_or_default();
    versions.sort_by_key(|p: &PathBuf| {
        let name = p.file_name().unwrap_or_default().to_string_lossy().into_owned();
        std::cmp::Reverse(name.split(['v', '.']).filter_map(|n| n.parse().ok()).collect::<Vec<u32>>())
    });
    dirs.extend(versions.into_iter().map(|v| v.join("bin")));
    dirs
}

fn is_program(path: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        path.metadata().is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
    }
    #[cfg(not(unix))]
    if is_shim(path) {
        shim_target(path).is_some()
    } else {
        path.is_file()
    }
}

fn find_in(name: &str, dirs: impl IntoIterator<Item = PathBuf>) -> Option<PathBuf> {
    let endings: &[&str] = if cfg!(windows) { &[".exe", ".cmd"] } else { &[""] };
    // Una ruta relativa en el PATH dependería de dónde se abrió la app.
    let mut paths = dirs
        .into_iter()
        .filter(|d| d.is_absolute())
        .flat_map(|d| endings.iter().map(move |end| d.join(format!("{name}{end}"))));
    paths.find(|p| is_program(p))
}

/// Un programa de la persona. `CAUDAL_<NOMBRE>` permite indicar otro lugar; vacío, no se busca.
pub fn program(name: &str) -> Option<PathBuf> {
    if let Some(path) = std::env::var_os(format!("CAUDAL_{}", name.to_uppercase())) {
        return Some(PathBuf::from(path)).filter(|p| is_program(p));
    }
    let path = std::env::var_os("PATH").unwrap_or_default();
    let usual = dirs::home_dir().map(|h| usual_dirs(&h)).unwrap_or_default();
    find_in(name, std::env::split_paths(&path).chain(usual))
}

pub fn find(agent: Agent) -> Option<Installed> {
    program(agent.binary()).map(|path| Installed { agent, path, model: None })
}

/// Todos los que hay: los programas instalados y los modelos de Ollama.
pub async fn find_all() -> Vec<Installed> {
    let programs = Agent::ALL.into_iter().filter(|a| *a != Agent::Ollama).filter_map(find);
    let mut found: Vec<_> = programs.collect();
    found.extend(ollama::models().await);
    found
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn program(path: &Path, mode: u32) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, "#!/bin/sh\necho 'codex-cli 1.2.3'\n").unwrap();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
    }

    #[tokio::test]
    async fn prefiere_el_node_mas_nuevo_y_pregunta_la_version() {
        let home = tempfile::tempdir().unwrap();
        for v in ["v9.0.0", "v22.21.1", "v22.3.0"] {
            program(&home.path().join(".nvm/versions/node").join(v).join("bin/codex"), 0o755);
        }
        let only_nvm = usual_dirs(home.path()).into_iter().filter(|d| d.starts_with(home.path()));
        let path = find_in("codex", only_nvm).unwrap();
        let found = Installed { agent: Agent::Codex, path, model: None };
        assert!(found.path.to_string_lossy().contains("v22.21.1"), "{found:?}");
        assert_eq!(found.version().await.as_deref(), Some("1.2.3"));
        assert_eq!(find_in(Agent::Gemini.binary(), usual_dirs(home.path()).into_iter().take(1)), None);
    }

    /// Los dos formatos que escribe npm (`cmd-shim`) y el de pnpm.
    #[test]
    fn sigue_el_acceso_directo_de_npm_hasta_el_programa() {
        let dir = tempfile::tempdir().unwrap();
        let bin = dir.path().join("bin");
        for (line, target) in [
            (r#""%dp0%\node_modules\claude\claude.exe"   %*"#, "bin/node_modules/claude/claude.exe"),
            (
                r#"endLocal & goto #_undefined_# 2>NUL || title %COMSPEC% & "%_prog%"  "%dp0%\node_modules\codex\codex.js" %*"#,
                "bin/node_modules/codex/codex.js",
            ),
            (r#"  "%~dp0\node.exe"  "%~dp0\..\global\gemini.js" %*"#, "bin/../global/gemini.js"),
        ] {
            let target = dir.path().join(target);
            std::fs::create_dir_all(target.parent().unwrap()).unwrap();
            std::fs::create_dir_all(&bin).unwrap();
            std::fs::write(bin.join("x.cmd"), format!("@ECHO off\r\nCALL :find_dp0\r\n{line}\r\n")).unwrap();
            assert_eq!(shim_target(&bin.join("x.cmd")), None, "todavía no existe");
            std::fs::write(&target, "").unwrap();
            assert_eq!(shim_target(&bin.join("x.cmd")), Some(target));
        }
    }

    #[test]
    fn dice_como_se_llama_uno_que_ya_no_esta() {
        assert_eq!(Installed::label_of("codex"), "Codex");
        assert_eq!(Installed::label_of("ollama:qwen3.5:9b"), "qwen3.5:9b · Ollama");
    }

    #[test]
    fn avisa_cuando_un_modelo_no_cabe_comodo() {
        let gb = 1_000_000_000;
        let model = |size: u64, room: u64| Model { name: "x".into(), size: size * gb, room: room * gb };
        assert!(model(9, 18).is_heavy(), "el caso que dejó a una Mac sin memoria");
        assert!(!model(6, 18).is_heavy() && model(6, 8).is_heavy());
        assert!(!model(6, 0).is_heavy(), "si no se sabe, no se asusta");
        assert!(memory().unwrap() > gb);
    }

    #[test]
    fn ignora_lo_que_no_se_puede_ejecutar_y_las_rutas_relativas() {
        let dir = tempfile::tempdir().unwrap();
        program(&dir.path().join("claude"), 0o644);
        assert_eq!(find_in(Agent::Claude.binary(), [dir.path().to_owned(), PathBuf::from(".")]), None);
    }
}
