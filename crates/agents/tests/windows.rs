//! Un agente instalado con npm en Windows: se encuentra, recibe sus argumentos
//! intactos y, al detenerlo, se detiene también lo que él abrió.
//! Este mismo programa hace de `node.exe` y de agente.

#[cfg(not(windows))]
fn main() {}

#[cfg(windows)]
fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("--dormir") => {
            std::thread::sleep(std::time::Duration::from_secs(4));
            std::fs::write(&args[1], "").unwrap();
        }
        Some(script) if script.ends_with("codex.js") => agent(&args[1..]),
        _ => tokio::runtime::Runtime::new().unwrap().block_on(check()),
    }
}

#[cfg(windows)]
#[expect(clippy::zombie_processes, reason = "de eso trata la prueba")]
fn agent(args: &[String]) {
    if args == ["--version"] {
        return println!("codex-cli 1.2.3");
    }
    std::fs::write("argumentos.txt", args.join("\u{1}")).unwrap();
    std::process::Command::new(std::env::current_exe().unwrap()).args(["--dormir", "sigue-vivo.txt"]).spawn().unwrap();
    std::fs::write("hijo.txt", "").unwrap();
    std::thread::sleep(std::time::Duration::from_secs(60));
}

#[cfg(windows)]
async fn check() {
    use caudal_agents::{find, run, Access, Agent, Failure, Request};
    use std::time::Duration;

    let dir = tempfile::tempdir().unwrap();
    // Con espacio y tilde, como muchas carpetas de usuario.
    let npm = dir.path().join("José Pérez").join("npm");
    let bin = npm.join(r"node_modules\@openai\codex\bin");
    std::fs::create_dir_all(&bin).unwrap();
    std::fs::write(bin.join("codex.js"), "").unwrap();
    std::fs::write(npm.join("codex"), "#!/bin/sh\n").unwrap();
    std::fs::write(npm.join("codex.cmd"), include_str!("codex.cmd")).unwrap();
    std::fs::copy(std::env::current_exe().unwrap(), npm.join("node.exe")).unwrap();
    // SAFETY: todavía no hay otros hilos que lean el entorno.
    unsafe { std::env::set_var("PATH", &npm) };

    let found = find(Agent::Codex).expect("no encontró el agente de npm");
    assert_eq!(found.path, npm.join("codex.cmd"));
    assert_eq!(found.version().await.as_deref(), Some("1.2.3"));

    let system = "Primera línea\ncon \"comillas\", 100% y ^&|<>\nfin\\";
    let request = Request {
        agent: Agent::Codex,
        binary: found.path,
        caudal: r"C:\Program Files\Caudal\caudal.exe".into(),
        data_dir: dir.path().join("datos"),
        access: Access::Read,
        system: system.into(),
        prompt: "hola".into(),
        session: None,
        timeout: Duration::from_secs(3),
    };
    assert_eq!(run(&request, |_| ()).await, Err(Failure::TimedOut));

    let work = request.data_dir.join("agente");
    let args = std::fs::read_to_string(work.join("argumentos.txt")).unwrap();
    let instructions = args.split('\u{1}').find_map(|a| a.strip_prefix("developer_instructions=")).unwrap();
    assert_eq!(serde_json::from_str::<String>(instructions).unwrap(), system);
    assert!(work.join("hijo.txt").exists(), "el agente no llegó a abrir nada");
    tokio::time::sleep(Duration::from_secs(5)).await;
    assert!(!work.join("sigue-vivo.txt").exists(), "lo que abrió el agente sobrevivió");
    println!("windows: ok");
}
