//! Los cambios que se piden en el chat: se ven antes, se confirman y se deshacen.
//! El agente de prueba los pide de verdad, por `caudal mcp`.

use caudal_core::money::Cents;
use caudal_core::services::movements::{self, Filter};
use caudal_core::services::{attachments, receivables, tags};
use caudal_core::Db;
use caudal_e2e::ollama::FakeOllama;
use caudal_e2e::{demo, App};

const FAKE: &str = env!("CARGO_BIN_EXE_agente-falso");

fn open() -> App {
    let mut app = App::open_with(demo, &[("CAUDAL_CLAUDE", FAKE)]);
    app.go("asistente").see("o pide un cambio");
    app
}
fn say<'a>(app: &'a mut App, text: &str) -> &'a mut App {
    app.fill("Tu pregunta", text).click("Enviar")
}
fn find(db: &Db, who: &str) -> Vec<caudal_core::models::Movement> {
    movements::list(db, &Filter { query: Some(who.into()), ..Default::default() }).unwrap()
}

#[test]
fn registra_un_gasto_lo_confirma_y_lo_deshace() {
    let mut app = open();
    let db = app.db();
    say(&mut app, "Gasté 25 soles en taxi").see("Un gasto de taxi, de hoy.").see("Por confirmar");
    app.see("Registrar gasto de S/ 25.00").see("Comercio o persona: Taxi del parque").see("Categoría: Transporte");
    assert!(find(&db, "taxi del parque").is_empty(), "nada cambia sin confirmar");

    app.click("Confirmar").see("Hecho").dont_see("Por confirmar");
    assert_eq!(find(&db, "taxi del parque")[0].amount, Cents(2_500));
    app.go("movimientos").see("Taxi del parque").go("asistente").see("Hecho");

    app.click("Deshacer").see("Deshecho: quedó como estaba");
    assert!(find(&db, "taxi del parque").is_empty());
    // El agente se entera de lo que se decidió en la app.
    say(&mut app, "¿qué pasó?").see("La persona confirmó, y ya está hecho: Registrar gasto de S/ 25.00.");
    app.see("La persona deshizo: Registrar gasto de S/ 25.00.");
}

#[test]
fn se_decide_tambien_escribiendo_si_no_o_deshazlo() {
    let mut app = open();
    let db = app.db();
    say(&mut app, "Gasté 25 soles en taxi").see("Por confirmar");
    say(&mut app, "Sí").see("Listo, hecho.");
    assert_eq!(find(&db, "taxi del parque").len(), 1);
    say(&mut app, "deshazlo").see("Listo, quedó como estaba.");
    assert!(find(&db, "taxi del parque").is_empty());

    say(&mut app, "Gasté 40 soles en taxi").see("Registrar gasto de S/ 40.00");
    say(&mut app, "no, gracias").see("no se hizo ningún cambio.").see("Cancelado");
    assert!(find(&db, "taxi del parque").is_empty());
    // Sin nada que decidir, «sí» es una pregunta más.
    say(&mut app, "sí").see("gastaste");
}

#[test]
fn una_correccion_reemplaza_lo_que_estaba_por_confirmar() {
    let mut app = open();
    say(&mut app, "Gasté 25 soles en taxi").see("Registrar gasto de S/ 25.00");
    say(&mut app, "No, fueron 30 soles").see("Corregido.").see("Registrar gasto de S/ 30.00").dont_see("S/ 25.00");
    app.click("Confirmar").see("Hecho");
    let saved = find(&app.db(), "taxi del parque");
    assert_eq!((saved.len(), saved[0].amount), (1, Cents(3_000)));

    // Si el agente olvida retirar lo anterior, la tarjeta lo advierte.
    say(&mut app, "Gasté 25 soles en taxi").see("Registrar gasto de S/ 25.00").see("Por confirmar");
    say(&mut app, "mejor 28 soles").see("Se parece a otro de esta lista: Registrar gasto de S/ 25.00");
    app.click("Quitar: Registrar gasto de S/ 25.00").dont_see("Se parece a otro").click("Confirmar");
    app.until("queda solo el corregido", |db| find(db, "taxi del parque").len() == 2);
}

#[test]
fn varios_cambios_se_confirman_juntos_y_se_puede_quitar_uno() {
    let mut app = open();
    say(&mut app, "Anota varias cosas").see("Son tres cambios.").see("Confirmar los 3");
    app.see("Crear la etiqueta «Mudanza»").see("Anotar que Luis Paz te debe S/ 100.00");
    app.click("Quitar: Crear la etiqueta «Mudanza»").see("Confirmar los 2").dont_see("Mudanza");
    app.click("Confirmar los 2").see("Hecho");
    let db = app.db();
    assert_eq!((find(&db, "bus al centro").len(), receivables::list(&db).unwrap().len()), (1, 1));
    assert!(tags::list(&db).unwrap().iter().all(|t| t.tag.name != "Mudanza"));
    app.go("movimientos").click("Por cobrar (1)").see("Luis Paz").go("asistente").click("Deshacer").see("Deshecho");
    assert_eq!((find(&db, "bus al centro").len(), receivables::list(&db).unwrap().len()), (0, 0));
}

#[test]
fn eliminar_se_pregunta_siempre_y_al_deshacer_vuelve_con_su_comprobante() {
    let mut app = open();
    let db = app.db();
    let id = find(&db, "farmacia")[0].id.clone();
    let paper = attachments::add(&db, app.data_dir(), &id, "boleta.pdf", b"%PDF-1.4\n%%EOF\n").unwrap();
    app.go("ajustes").check("Hacer sin preguntarme los cambios simples que pida en el chat", true).go("asistente");

    // Lo simple se hace solo, y se puede deshacer.
    say(&mut app, "Gasté 25 soles en taxi").see("Hecho").see("Deshacer").dont_see("Por confirmar");
    assert_eq!(find(&db, "taxi del parque").len(), 1);

    say(&mut app, "Elimina la farmacia").see("Por confirmar").see("Eliminar 1 movimiento").see("FARMACIA SALUD");
    assert_eq!(find(&db, "farmacia").len(), 1);
    app.click("Confirmar").dont_see("Por confirmar");
    assert!(find(&db, "farmacia").is_empty());
    say(&mut app, "deshazlo").see("Listo, quedó como estaba.");
    assert_eq!(find(&db, "farmacia")[0].id, id);
    assert!(attachments::read(&db, app.data_dir(), &paper.id).unwrap().starts_with(b"%PDF"));
}

#[test]
fn lo_que_no_se_confirmo_no_sobrevive_a_la_conversacion() {
    let mut app = open();
    let db = app.db();
    let waiting = |db: &Db| -> i64 {
        db.conn.query_row("select count(*) from chat_changes where status = 'pending'", [], |r| r.get(0)).unwrap()
    };
    say(&mut app, "Gasté 25 soles en taxi").see("Por confirmar");
    assert_eq!(waiting(&db), 1);
    app.click("Nueva conversación").see("o pide un cambio").dont_see("Por confirmar");
    assert_eq!(waiting(&db), 0);
    say(&mut app, "Gasté 25 soles en taxi").see("Por confirmar");
    app.reopen();
    app.go("asistente").see("o pide un cambio");
    app.until("lo pendiente se descarta al abrir", |db| waiting(db) == 0);
    assert!(find(&db, "taxi del parque").is_empty());
}

#[test]
fn un_modelo_de_la_computadora_tambien_pide_cambios() {
    let ollama = FakeOllama::start();
    let mut app = App::open_with(demo, &[("CAUDAL_OLLAMA", &ollama.url)]);
    app.go("asistente").see("Lo que consulte no sale de tu computadora");
    // Ni el de la nube ni el que no sabe usar herramientas; primero, el más llevadero.
    let offered = app.js("return [...document.querySelectorAll('[aria-label=\"Agente\"] option')].map((o) => o.textContent).join()");
    assert_eq!(offered, "casero:4b · Ollama,enorme:400b · Ollama");

    say(&mut app, "Gasté 25 soles en taxi").see("Anoté: Registrar gasto de S/ 25.00").see("Por confirmar");
    app.click("Confirmar").see("Hecho");
    assert_eq!(find(&app.db(), "Taxi")[0].amount, Cents(2_500));
    say(&mut app, "¿cuántas preguntas van?").see("Van 2 preguntas");
    app.click("Nueva conversación");
    say(&mut app, "¿cuántas preguntas van?").see("Van 1 preguntas");

    // Si anuncia un cambio sin pedirlo, Caudal se lo hace notar y la tarjeta aparece igual.
    say(&mut app, "anúncialo nomás").see("¿Confirmas?").see("Registrar gasto de S/ 9.00").dont_see("Anoté: Registrar gasto de S/ 9.00");
    app.click("Cancelar");

    let first = &ollama.asked()[0];
    assert_eq!((first["model"].as_str(), first["think"].as_bool()), (Some("casero:4b"), Some(false)));
    assert!(first["messages"][0]["content"].as_str().unwrap().contains("Categorías de gasto: "));
    let tools: Vec<_> = first["tools"].as_array().unwrap().iter().filter_map(|t| t.pointer("/function/name")?.as_str()).collect();
    assert!(tools.contains(&"registrar_movimiento") && !tools.contains(&"leer_documento"), "{tools:?}");

    // Uno que no cabe se puede elegir, pero avisa.
    app.choose("Agente", "enorme:400b · Ollama").see("puede ponerse muy lenta");
}
