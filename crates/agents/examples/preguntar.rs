//! `cargo run -p caudal-agents --example preguntar -- <claude|codex|agy|gemini|ollama:modelo> <caudal> <datos> <leer|proponer|respuesta> "pregunta" [sesión]`
//! `CAUDAL_SISTEMA` cambia las instrucciones con que trabaja.

use caudal_agents::{find_all, run, Access, Request};

#[tokio::main]
async fn main() {
    let args: Vec<_> = std::env::args().skip(1).collect();
    let mut found = find_all().await;
    found.retain(|i| i.key() == args[0]);
    let request = Request {
        installed: found.pop().expect("no está instalado"),
        caudal: args[1].clone().into(),
        data_dir: args[2].clone().into(),
        access: match args[3].as_str() {
            "leer" => Access::Read,
            "proponer" => Access::Propose,
            turn => Access::Chat(turn.into()),
        },
        system: std::env::var("CAUDAL_SISTEMA")
            .unwrap_or("Responde en español, breve. Usa las herramientas de Caudal para cualquier cifra.".into()),
        prompt: args[4].clone(),
        session: args.get(5).cloned(),
        timeout: std::time::Duration::from_secs(240),
    };
    println!("{:?}", run(&request, |e| println!("{e:?}")).await);
}
