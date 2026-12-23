//! Ajustes: agente, terminal, remitentes y copias de seguridad.

use caudal_core::services::movements::{self, Filter};
use caudal_core::Db;
use caudal_e2e::{demo, App};

const FAKE: &str = env!("CARGO_BIN_EXE_agente-falso");

fn total(db: &Db) -> usize {
    movements::count(db, &Filter::default()).unwrap()
}

#[test]
fn elegir_entre_los_agentes_instalados() {
    let mut app = App::open_with(|_| (), &[("CAUDAL_CLAUDE", FAKE), ("CAUDAL_CODEX", FAKE), ("CAUDAL_GEMINI", "/usr/bin/false")]);
    app.go("ajustes").see("9.9.9").see("Está instalado, pero no arranca");
    app.check("Codex", true);
    app.until("queda elegido", |db| db.setting::<String>("agent.chosen").unwrap().as_deref() == Some("codex"));
    app.go("asistente");
    assert_eq!(app.value("Agente"), "codex");
}

#[test]
fn copiar_el_comando_para_la_terminal() {
    let mut app = App::open(|_| ());
    app.go("ajustes").click("Copiar el comando de Claude Code");
    let command = app.copied();
    assert!(command.starts_with("claude mcp add caudal -- '/") && command.ends_with("/caudal' mcp"), "{command}");
    for (name, start) in [("Gemini CLI", "gemini mcp add caudal '/"), ("Antigravity CLI", "agy mcp add caudal '/")] {
        app.see("Copiado").click(&format!("Copiar el comando de {name}"));
        let command = app.copied();
        assert!(command.starts_with(start) && command.ends_with("/caudal' mcp"), "{command}");
    }
}

#[test]
fn remitentes_propios() {
    let mut app = App::open(|_| ());
    app.go("ajustes").fill("También leer correos de", "tienda").click("Guardar remitentes").see("«tienda» no parece un remitente");
    app.fill("También leer correos de", "Tienda.pe recibos@taxi.pe").click("Guardar remitentes").see("Remitentes guardados");
    assert_eq!(app.value("También leer correos de"), "tienda.pe, recibos@taxi.pe");
    let saved: Vec<String> = app.db().setting("mail.extra_senders").unwrap().unwrap();
    assert_eq!(saved, ["tienda.pe", "recibos@taxi.pe"]);
}

#[test]
fn copia_y_restauracion() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().to_str().unwrap();
    let mut app = App::open_with(demo, &[("CAUDAL_E2E_SAVE_DIR", path), ("CAUDAL_E2E_PICK", path)]);
    let before = total(&app.db());
    app.go("ajustes").click("Guardar una copia").see("Copia guardada en");
    let copies: Vec<_> = std::fs::read_dir(dir.path()).unwrap().flatten().collect();
    assert_eq!(copies.len(), 1);
    assert_eq!(total(&Db::open(&copies[0].path()).unwrap()), before);

    // Se pierde algo y se recupera, sin reiniciar la app.
    let db = app.db();
    let ids = movements::list(&db, &Filter::default()).unwrap();
    ids.iter().take(5).for_each(|m| movements::delete(&db, &m.id).unwrap());
    app.click("Restaurar una copia").see("¿Restaurar esta copia?").click("Restaurar").see("Copia restaurada");
    app.go("movimientos").see("CAFE DEL PARQUE");
    assert_eq!(total(&app.db()), before);

    // Lo que había antes de restaurar también se guardó.
    let saved = std::fs::read_dir(app.data_dir().join("respaldos")).unwrap().flatten();
    let previous = saved.map(|e| e.path()).find(|p| p.to_string_lossy().contains("antes-de-restaurar")).expect("copia previa");
    assert_eq!(total(&Db::open(&previous).unwrap()), before - 5);
}

#[test]
fn un_archivo_que_no_es_una_copia_no_toca_nada() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("otra.db"), "esto no es una base").unwrap();
    let mut app = App::open_with(demo, &[("CAUDAL_E2E_PICK", dir.path().to_str().unwrap())]);
    let before = total(&app.db());
    app.go("ajustes").click("Restaurar una copia").see("¿Restaurar esta copia?").click("Restaurar").dont_see("¿Restaurar esta copia?");
    app.go("movimientos").see("CAFE DEL PARQUE").dont_see("Copia restaurada");
    assert_eq!(total(&app.db()), before);
}

#[test]
fn guarda_una_copia_al_dia_sin_pedirla() {
    let mut app = App::open(demo);
    let expected = app.data_dir().join(format!("respaldos/caudal-{}.db", app.db().today()));
    app.go("ajustes").click("Copias automáticas de los últimos días").see("caudal-20");
    assert_eq!(total(&Db::open(&expected).unwrap()), total(&app.db()));
}

#[test]
fn si_la_base_no_abre_se_vuelve_a_una_copia() {
    let mut app = App::open(demo);
    let today = app.db().today();
    app.until("se guarda la copia del día", |db| {
        let dir = std::path::Path::new(db.conn.path().unwrap()).with_file_name("respaldos");
        dir.join(format!("caudal-{today}.db")).exists()
    });
    let dir = app.data_dir().to_owned();
    app.close();
    for name in ["caudal.db-wal", "caudal.db-shm"] {
        let _ = std::fs::remove_file(dir.join(name));
    }
    std::fs::write(dir.join("caudal.db"), "basura ".repeat(5_000)).unwrap();
    app.reopen();
    app.see("No se pudo abrir tu base de datos").click("Intentar otra vez").see("No se pudo abrir");
    let copy = format!("Restaurar caudal-{today}");
    app.click(&copy).see("no estará").click("Cancelar").see("Puedes volver a una copia");
    app.click(&copy).click("Sí, continuar").see("Resumen");
    app.go("movimientos").see("CAFE DEL PARQUE");
    let aside = std::fs::read_dir(&dir).unwrap().flatten().any(|e| e.file_name().to_string_lossy().starts_with("caudal-apartada"));
    assert!(aside, "lo dañado no se borra");

    // Un archivo de 0 bytes parece una base nueva: no se abre como si nunca hubiera habido datos.
    let empty = |app: &mut App| {
        app.close();
        for (name, data) in [("caudal.db", Some("")), ("caudal.db-wal", None), ("caudal.db-shm", None)] {
            match data {
                Some(data) => std::fs::write(dir.join(name), data).unwrap(),
                None => drop(std::fs::remove_file(dir.join(name))),
            }
        }
        app.reopen();
        app.see("No encuentro tus datos");
    };
    empty(&mut app);
    app.click(&copy).click("Sí, continuar").see("Resumen").go("movimientos").see("CAFE DEL PARQUE");
    empty(&mut app);
    app.click("Empezar de cero").see("¿Empezar sin ningún movimiento?").click("Sí, continuar").see("Resumen");
    app.go("movimientos").dont_see("CAFE DEL PARQUE");
}

#[test]
fn si_los_datos_estan_bien_no_ofrece_reemplazarlos() {
    let mut app = App::open(demo);
    app.db().conn.pragma_update(None, "user_version", 999).unwrap();
    app.close();
    app.reopen();
    app.see("más nueva de Caudal").see("Tus datos siguen ahí").dont_see("Elegir otra copia").see("Intentar otra vez");
}
