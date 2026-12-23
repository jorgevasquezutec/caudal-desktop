//! Abre la app con datos inventados y guarda una captura de una sección:
//! `cargo run -p caudal-e2e --example mirar -- movimientos salida.png ["js opcional"]`
//! Con `CAUDAL_CLAUDE`, `CAUDAL_CODEX`, `CAUDAL_AGY` o `CAUDAL_GEMINI`, usa ese agente.

fn main() {
    let mut args = std::env::args().skip(1);
    let section = args.next().unwrap_or_else(|| "resumen".into());
    let out = args.next().unwrap_or_else(|| format!("{section}.png"));
    let agents: Vec<(&str, String)> = ["CAUDAL_CLAUDE", "CAUDAL_CODEX", "CAUDAL_AGY", "CAUDAL_GEMINI"]
        .into_iter()
        .filter_map(|name| Some((name, std::env::var(name).ok()?)))
        .collect();
    let env: Vec<(&str, &str)> = agents.iter().map(|(k, v)| (*k, v.as_str())).collect();
    let seed = |db: &caudal_core::Db| {
        caudal_e2e::demo(db);
        caudal_e2e::demo_documents(db);
    };
    let mut app = caudal_e2e::App::open_with(seed, &env);
    app.go(&section);
    if let Some(js) = args.next() {
        std::thread::sleep(std::time::Duration::from_millis(300));
        println!("{:?}", app.try_js(&js));
    }
    std::thread::sleep(std::time::Duration::from_millis(1500));
    app.screenshot(std::path::Path::new(&out));
    println!("{}", app.text());
}
