//! Ajustes: agente, terminal, remitentes y copias de seguridad.

use caudal_core::services::movements::{self, Filter};
use caudal_core::services::{attachments, backup};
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
    let other = tempfile::tempdir().unwrap();
    assert_eq!(backup::unpack(other.path(), &copies[0].path(), None).unwrap().contents.movements, before);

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

/// Un movimiento de `demo` con comprobante.
fn with_receipt(app: &App) -> String {
    let db = app.db();
    let m = movements::list(&db, &Filter::default()).unwrap().remove(0);
    attachments::add(&db, app.data_dir(), &m.id, "boleta.pdf", PDF).unwrap().id
}
const PDF: &[u8] = b"%PDF-1.4\n%%EOF\n";

#[test]
fn la_copia_con_clave_lleva_los_comprobantes_a_otra_computadora() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().to_str().unwrap();
    let mut app = App::open_with(demo, &[("CAUDAL_E2E_SAVE_DIR", path)]);
    let (before, receipt) = (total(&app.db()), with_receipt(&app));
    app.go("ajustes").click("Poner una clave").fill("Clave nueva", "corta").fill("Repite la clave", "otra").click("Guardar la clave");
    app.see("Las dos no coinciden").fill("Repite la clave", "corta").click("Guardar la clave").see("Usa al menos 8 caracteres");
    app.fill("Clave nueva", "sol mar pan").fill("Repite la clave", "sol mar pan").click("Guardar la clave");
    app.see("Tus próximas copias llevan clave").see("Tus copias salen cifradas");
    app.click("Guardar una copia").see("Copia guardada en").see("1 comprobante o foto");
    let copy = std::fs::read_dir(dir.path()).unwrap().next().unwrap().unwrap().path();
    assert!(backup::is_locked(&copy).unwrap());

    // En otra computadora, sin nada guardado en el llavero.
    let mut new = App::open_with(|_| {}, &[("CAUDAL_E2E_PICK", path)]);
    new.go("ajustes").click("Restaurar una copia").see("Esta copia tiene clave");
    new.fill("Clave de la copia", "no es esta").click("Abrir la copia").see("Esa clave no abre la copia");
    new.fill("Clave de la copia", "sol mar pan").click("Abrir la copia").see("¿Restaurar esta copia?").see("1 comprobante o foto");
    assert_eq!(total(&new.db()), 0);
    new.click("Restaurar").see("Copia restaurada");
    let db = new.db();
    assert_eq!(total(&db), before);
    assert_eq!(attachments::read(&db, new.data_dir(), &receipt).unwrap(), PDF);
}

#[test]
fn guarda_una_copia_al_dia_en_otra_carpeta() {
    let away = tempfile::tempdir().unwrap();
    let mut app = App::open_with(demo, &[("CAUDAL_E2E_FOLDER", away.path().to_str().unwrap())]);
    let copy = away.path().join(format!("caudal-{}.caudal", app.db().today()));
    app.go("ajustes").see("Una copia al día fuera de esta computadora").click("Elegir carpeta");
    app.see("Copia hecha y comprobada").see("Última copia: hoy, comprobada").see("Sin clave, quien entre a esa carpeta");
    assert!(copy.exists() && !backup::is_locked(&copy).unwrap());

    // Al poner la clave, la de hoy se rehace cifrada.
    app.click("Poner una clave").fill("Clave nueva", "sol mar pan").fill("Repite la clave", "sol mar pan").click("Guardar la clave");
    app.see("Tus copias salen cifradas").dont_see("Sin clave, quien entre");
    assert!(backup::is_locked(&copy).unwrap());

    // Si la carpeta desaparece, lo dice.
    std::fs::remove_dir_all(away.path()).unwrap();
    app.click("Copiar ahora").see("La última vez no se pudo: No encuentro la carpeta");
    app.click("Dejar de copiar ahí").see("Las copias que hay se quedan").see("Elige un USB");
}

#[test]
fn si_la_base_no_abre_se_vuelve_a_una_copia_completa() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().to_str().unwrap();
    let mut app = App::open_with(demo, &[("CAUDAL_E2E_SAVE_DIR", path), ("CAUDAL_E2E_PICK", path)]);
    let receipt = with_receipt(&app);
    app.go("ajustes").click("Guardar una copia").see("Copia guardada en");
    let data = app.data_dir().to_owned();
    app.close();
    std::fs::remove_dir_all(data.join("attachments")).unwrap();
    for name in ["caudal.db-wal", "caudal.db-shm"] {
        let _ = std::fs::remove_file(data.join(name));
    }
    std::fs::write(data.join("caudal.db"), "basura ".repeat(5_000)).unwrap();
    app.reopen();
    app.see("No se pudo abrir tu base de datos").click("Elegir otra copia").see("¿Volver a «caudal-").click("Sí, continuar").see("Resumen");
    app.go("movimientos").see("CAFE DEL PARQUE");
    assert_eq!(attachments::read(&app.db(), &data, &receipt).unwrap(), PDF);
}

#[test]
fn un_archivo_que_no_es_una_copia_no_toca_nada() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("otra.db"), "esto no es una base").unwrap();
    let mut app = App::open_with(demo, &[("CAUDAL_E2E_PICK", dir.path().to_str().unwrap())]);
    let before = total(&app.db());
    app.go("ajustes").click("Restaurar una copia").see("no es una copia de Caudal o está dañado").dont_see("¿Restaurar esta copia?");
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
