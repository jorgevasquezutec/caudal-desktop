//! `cargo run -p caudal-agents --example preguntar -- claude <caudal> <datos> [leer|proponer] "pregunta" [sesión]`

use caudal_agents::{find, run, Access, Agent, Request};

#[tokio::main]
async fn main() {
    let args: Vec<_> = std::env::args().skip(1).collect();
    let agent = Agent::ALL.into_iter().find(|a| a.binary() == args[0]).expect("claude, codex o gemini");
    let request = Request {
        agent,
        binary: find(agent).expect("no está instalado").path,
        caudal: args[1].clone().into(),
        data_dir: args[2].clone().into(),
        access: if args[3] == "leer" { Access::Read } else { Access::Propose },
        system: "Responde en español, breve. Usa las herramientas de Caudal para cualquier cifra.".into(),
        prompt: args[4].clone(),
        session: args.get(5).cloned(),
        timeout: std::time::Duration::from_secs(240),
    };
    println!("{:?}", run(&request, |e| println!("{e:?}")).await);
}
