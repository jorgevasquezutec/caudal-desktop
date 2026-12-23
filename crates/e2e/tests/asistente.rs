//! La conversación con el agente. El de prueba consulta de verdad `caudal mcp`.

use caudal_e2e::{demo, App};
use std::time::Duration;

const FAKE: &str = env!("CARGO_BIN_EXE_agente-falso");

fn with_agent() -> App {
    let mut app = App::open_with(demo, &[("CAUDAL_CLAUDE", FAKE)]);
    app.go("asistente").see("Pregunta lo que quieras").dont_see("ocupa");
    app
}

/// El gasto del mes que dice la base, para comparar con lo que contesta.
fn spent(app: &App) -> String {
    use caudal_core::services::{movements::Filter, reports};
    let db = app.db();
    let summary = reports::summary(&db, &Filter::month(caudal_core::dates::Period::of(db.now()))).unwrap();
    summary.currencies[&caudal_core::money::Currency::Pen].expense.total.to_string()
}

#[test]
fn sin_agente_explica_como_conseguir_uno() {
    let mut app = App::open(demo);
    app.go("asistente").see("Falta un agente").see("Claude Code").see("Codex").see("Antigravity CLI").see("Gemini CLI");
    app.click("Cómo instalar Codex");
    assert!(app.opened().starts_with("https://developers.openai.com/"));
}

#[test]
fn responde_con_datos_reales_y_sigue_la_conversacion() {
    let mut app = with_agent();
    let spent = spent(&app);
    app.click("¿Cuánto gasté este mes y en qué?").see(&format!("gastaste S/ {spent} este mes."));
    // La negrita y la tabla se dibujan; el HTML que escriba el modelo, no.
    assert_eq!(app.js("return document.querySelectorAll('#conversacion strong').length"), 1);
    assert_eq!(app.js("return document.querySelectorAll('#conversacion table td').length"), 2);
    app.see("<b>uno</b>");

    app.fill("Tu pregunta", "¿Y ahora?").click("Enviar").see("Como te decía: gastaste");
    // Sigue ahí al volver de otra pantalla, y no cambió ningún dato.
    app.go("movimientos").see("CAFE DEL PARQUE").go("asistente").see("Como te decía");
    app.click("Nueva conversación").see("Pregunta lo que quieras").dont_see("Como te decía");
    app.click("¿Quién me debe y cuánto?").see("gastaste").dont_see("Como te decía");
}

#[test]
fn se_puede_detener_y_el_agente_se_cierra() {
    let mut app = with_agent();
    app.fill("Tu pregunta", "Responde sin apuro").click("Enviar").see("Revisando el resumen del mes");
    let mark = app.data_dir().join("agente/trabajando");
    let pid = loop {
        match std::fs::read_to_string(&mark) {
            Ok(pid) if !pid.is_empty() => break pid,
            _ => std::thread::sleep(Duration::from_millis(40)),
        }
    };
    let alive = || std::process::Command::new("kill").args(["-0", &pid]).stderr(std::process::Stdio::null()).status().unwrap().success();
    assert!(alive());
    app.click("Detener").dont_see("Revisando el resumen").see("Enviar");
    for _ in 0..100 {
        if !alive() {
            return;
        }
        std::thread::sleep(Duration::from_millis(40));
    }
    panic!("el agente siguió trabajando después de detenerlo");
}

#[test]
fn si_falta_iniciar_sesion_lo_dice_y_deja_reintentar() {
    let mut app = with_agent();
    app.fill("Tu pregunta", "Pregunta sin sesión").click("Enviar");
    app.see("Claude Code no tiene la sesión iniciada").click("Reintentar");
    app.see("gastaste S/").dont_see("no tiene la sesión iniciada");
}
