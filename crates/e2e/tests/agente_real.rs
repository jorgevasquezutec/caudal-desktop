//! Con el agente de verdad de quien corre la prueba: gasta de su plan y tarda.
//! Los datos son inventados. Hay que pedirla:
//!
//! CAUDAL_AGENTE_REAL=claude cargo test -p caudal-e2e --test agente_real -- --ignored --nocapture

use caudal_core::models::MovementKind;
use caudal_core::services::movements::{self, Filter};
use caudal_core::services::{documents, proposals};
use caudal_core::Db;
use caudal_e2e::{demo_documents, App};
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

#[test]
#[ignore = "usa el agente y el plan de quien la corre"]
fn interpreta_documentos_y_responde() {
    let name = std::env::var("CAUDAL_AGENTE_REAL").unwrap_or_else(|_| "claude".into());
    let found = std::process::Command::new("which").arg(&name).output().unwrap();
    let path = String::from_utf8(found.stdout).unwrap().trim().to_owned();
    assert!(!path.is_empty(), "{name} no está instalado");

    let variable = format!("CAUDAL_{}", name.to_uppercase());
    let mut app = App::open_with(|db| drop(demo_documents(db)), &[(&variable, &path)]);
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
