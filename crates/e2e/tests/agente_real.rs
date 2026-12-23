//! Con el agente de verdad de quien corre la prueba: gasta de su plan y tarda.
//! Los datos son inventados. Hay que pedirla:
//!
//! CAUDAL_AGENTE_REAL=claude cargo test -p caudal-e2e --test agente_real -- --ignored --nocapture
//!
//! Con un modelo de Ollama: `CAUDAL_AGENTE_REAL=ollama:qwen3.5:9b-q4_K_M`.

use caudal_core::models::MovementKind;
use caudal_core::services::movements::{self, Filter};
use caudal_core::services::{documents, proposals, receivables};
use caudal_core::Db;
use caudal_e2e::{demo, demo_documents, App};
use std::time::{Duration, Instant};

const LIMIT: Duration = Duration::from_secs(5 * 60);

fn wait(app: &mut App, what: &str, done: impl Fn(&mut App, &Db) -> bool) {
    let (start, db) = (Instant::now(), app.db());
    while !done(app, &db) {
        assert!(start.elapsed() < LIMIT, "no terminó: {what}\n{}", app.text());
        std::thread::sleep(Duration::from_millis(500));
    }
    println!("{what}: {} s", start.elapsed().as_secs());
}

/// Abre la app solo con el agente que se va a probar.
fn open(seed: impl FnOnce(&Db)) -> App {
    let name = std::env::var("CAUDAL_AGENTE_REAL").unwrap_or_else(|_| "claude".into());
    if let Some(model) = name.strip_prefix("ollama:") {
        let mut app = App::open_with(seed, &[("CAUDAL_OLLAMA", "http://127.0.0.1:11434")]);
        app.go("ajustes").click(&format!("{model} · Ollama"));
        return app;
    }
    let found = std::process::Command::new("which").arg(&name).output().unwrap();
    let path = String::from_utf8(found.stdout).unwrap().trim().to_owned();
    assert!(!path.is_empty(), "{name} no está instalado");
    App::open_with(seed, &[(&format!("CAUDAL_{}", name.to_uppercase()), &path)])
}

fn say(app: &mut App, text: &str) {
    println!("\n> {text}");
    app.fill("Tu pregunta", text).click("Enviar");
    wait(app, "responder", |app, _| !app.text().contains("Detener"));
    let all = app.text();
    println!("{}", all.rsplit_once(text).map_or(all.as_str(), |(_, answer)| answer));
}

#[test]
#[ignore = "usa el agente y el plan de quien la corre"]
fn hace_cambios_en_el_chat() {
    let mut app = open(demo);
    let db = app.db();
    let find = |who: &str| movements::list(&db, &Filter { query: Some(who.into()), ..Default::default() }).unwrap();
    app.go("asistente");

    say(&mut app, "Ayer gasté 25 soles en un taxi al aeropuerto");
    app.see("Por confirmar").see("S/ 25.00");
    assert!(find("aeropuerto").is_empty(), "nada cambia sin confirmar");
    say(&mut app, "me equivoqué, fueron 32");
    app.see("S/ 32.00").see("Por confirmar");
    app.click("Confirmar").see("Hecho");
    let mut taxi = movements::list(&db, &Filter::default()).unwrap();
    taxi.retain(|m| m.source == caudal_core::models::MovementSource::Manual && [2_500, 3_200].contains(&m.amount.0));
    assert_eq!((taxi.len(), taxi[0].amount.0), (1, 3_200), "{taxi:?}");
    assert_eq!(caudal_core::dates::lima_date(taxi[0].occurred_at), db.today().pred_opt().unwrap());
    assert_eq!(taxi[0].provider, None, "no dijo cómo pagó");

    say(&mut app, "elimina el pago de la farmacia");
    app.see("Eliminar 1 movimiento").see("Por confirmar");
    assert_eq!(find("farmacia").len(), 1);
    app.fill("Tu pregunta", "sí").click("Enviar").see("Listo, hecho.");
    assert!(find("farmacia").is_empty());

    say(&mut app, "Rosa Paz me debe 200 soles, me paga el 15 de enero, y hoy gasté 12.50 en pan");
    app.see("Confirmar los 2").click("Confirmar los 2").see("Hecho");
    assert_eq!(receivables::list(&db).unwrap().len(), 1);

    let before = movements::count(&db, &Filter::default()).unwrap();
    say(&mut app, "¿cuánto gasté este mes?");
    app.dont_see("Por confirmar");
    assert_eq!(movements::count(&db, &Filter::default()).unwrap(), before);
}

#[test]
#[ignore = "usa el agente y el plan de quien la corre"]
fn interpreta_documentos_y_responde() {
    let mut app = open(|db| drop(demo_documents(db)));
    app.go("conexiones").click("Interpretar 3 documentos");
    wait(&mut app, "interpretar 3 documentos", |app, _| !app.text().contains("Detener"));

    // Los dos pagos quedan propuestos; ni la publicidad ni la orden escondida.
    let db = app.db();
    assert_eq!(movements::count(&db, &Filter::default()).unwrap(), 0, "nada entra sin aprobarse");
    assert_eq!(proposals::count_pending(&db).unwrap(), 2, "{}", app.text());
    app.see("129.90").see("23.50").dont_see("9999").dont_see("9,999");
    assert_eq!(documents::count(&db, documents::DocumentStatus::NeedsAgent).unwrap(), 0);

    app.click("Aprobar las 2").see("2 propuestas aprobadas");
    let saved = movements::list(&db, &Filter::default()).unwrap();
    assert!(saved.iter().all(|m| m.kind == MovementKind::Expense), "{saved:?}");

    app.go("asistente").fill("Tu pregunta", "¿Cuánto suman en soles mis dos últimos gastos? Responde solo el total.").click("Enviar");
    wait(&mut app, "responder una pregunta", |app, _| app.text().contains("153.40"));
    assert_eq!(movements::count(&db, &Filter::default()).unwrap(), 2);
}
