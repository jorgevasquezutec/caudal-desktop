//! Registrar, buscar, corregir y borrar movimientos en la app real.

use caudal_core::dates::lima_noon;
use caudal_core::models::{Movement, MovementKind, MovementSource};
use caudal_core::money::{Cents, Currency, FxRate};
use caudal_core::services::movements::{self, Filter, NewMovement, Patch};
use caudal_core::services::{fx, rules, tags};
use caudal_core::Db;
use caudal_e2e::App;

fn expense(db: &Db, cents: i64, who: &str) -> Movement {
    let mut m = NewMovement::expense(Cents(cents));
    m.counterparty = Some(who.into());
    m.source = MovementSource::Email;
    m.occurred_at = Some(lima_noon(db.today()));
    movements::create(db, m).unwrap()
}
fn all(db: &Db) -> Vec<Movement> {
    movements::list(db, &Filter::default()).unwrap()
}

#[test]
fn registra_un_gasto_y_un_ingreso_en_dolares() {
    let mut app = App::open(|db| fx::save(db, db.today(), FxRate(37_000), FxRate(37_500)).unwrap());
    app.go("movimientos").see("Sin movimientos en este período");

    app.click("+ Nuevo movimiento").click("Guardar").see("Escribe un monto mayor que cero");
    app.fill("Monto", "1,250.50").fill("Comercio", "Bodega La Esquina").click("Comida").click("Guardar");
    app.see("Movimiento guardado").see("Bodega La Esquina").see("-S/ 1,250.50").see("Gastaste de más");

    app.click("+ Nuevo movimiento").click("Ingreso").click("US$");
    app.fill("Monto", "100").fill("De quién", "Cliente del exterior").click("Guardar");
    app.see("+US$ 100.00").see("≈ S/ 375.00 · TC 3.75");

    let saved = all(&app.db());
    assert_eq!(saved.len(), 2);
    let usd = saved.iter().find(|m| m.currency == Currency::Usd).unwrap();
    assert_eq!((usd.amount, usd.fx_rate), (Cents(10_000), Some(FxRate(37_500))));
    // Lo que escribe la persona no pasa por "Por revisar".
    assert!(saved.iter().all(|m| m.reviewed && m.source == MovementSource::Manual));
}

#[test]
fn si_llega_un_correo_no_se_cierra_la_ficha_que_se_edita() {
    // Una página exacta: el que llegue empuja al último fuera de lo que se ve.
    let mut app = App::open(|db| (0..60).for_each(|i| drop(expense(db, 100 + i, &format!("TIENDA {i}")))));
    app.go("movimientos").see("TIENDA");
    app.js("[...document.querySelectorAll('tr[id^=\"fila-\"]')].at(-1).click()");
    app.see("Editar movimiento").fill("Comercio", "Lo que estaba escribiendo");
    let db = app.db();
    let mut late = NewMovement::expense(Cents(999));
    late.counterparty = Some("RECIEN LLEGADO".into());
    late.occurred_at = Some(lima_noon(db.today()) + chrono::Duration::minutes(1));
    movements::create(&db, late).unwrap();
    // La lista queda detrás de la ficha: se mira en la página, no en lo que se ve.
    let arrived = (0..200).any(|_| {
        std::thread::sleep(std::time::Duration::from_millis(50));
        app.js("return document.body.textContent.includes('RECIEN LLEGADO')") == true
    });
    assert!(arrived, "el correo nuevo entra a la lista");
    app.see("Editar movimiento").click("Guardar cambios").see("Cambios guardados");
    assert!(all(&db).iter().any(|m| m.counterparty.as_deref() == Some("Lo que estaba escribiendo")));
}

#[test]
fn filtra_por_texto_tipo_y_fecha() {
    // A fin de mes: los datos de ejemplo de los últimos días caen en el mismo.
    let mut app = App::open_with(caudal_e2e::demo, &[("CAUDAL_E2E_NOW", "2026-12-23T15:00:00Z")]);
    app.go("movimientos").see("CAFE DEL PARQUE").see("EMPRESA EJEMPLO SAC");

    app.fill("Buscar por comercio o descripción", "café").see("CAFE DEL PARQUE").dont_see("FARMACIA SALUD");
    app.see("Últimos 12 meses");
    app.click("Limpiar búsqueda").see("FARMACIA SALUD");

    app.click("Tipo: Todos").click("Ingresos").see("EMPRESA EJEMPLO SAC").dont_see("CAFE DEL PARQUE");
    app.click("Quitar filtros").see("CAFE DEL PARQUE");

    app.dont_see("HOTEL VALLE SAGRADO").click("Fechas: Diciembre 2026").click("Todas las fechas").see("HOTEL VALLE SAGRADO");
    app.click("Etiqueta: Todas").click("#Viaje a Cusco").see("HOTEL VALLE SAGRADO").dont_see("CAFE DEL PARQUE");
}

#[test]
fn categorizar_ofrece_una_regla_y_se_puede_deshacer() {
    let mut app = App::open(|db| {
        expense(db, 1000, "PLIN TIENDA ROSITA");
        expense(db, 2000, "PLIN TIENDA ROSITA");
    });
    app.go("movimientos").see("Por revisar 2");
    app.click("Cambiar categoría de PLIN TIENDA ROSITA").click("Comida");
    app.see("Categoría cambiada a Comida").see("¿Siempre categorizar").see("Cambiaría 1 movimiento más");
    app.click("Sí, crear regla").see("Regla creada: 1 movimiento actualizado");
    assert!(all(&app.db()).iter().all(|m| m.category_id.is_some()));
    assert_eq!(rules::list(&app.db()).unwrap().len(), 1);

    app.click("Deshacer").dont_see("Regla creada");
    let db = app.db();
    assert!(rules::list(&db).unwrap().is_empty());
    assert_eq!(all(&db).iter().filter(|m| m.category_id.is_some()).count(), 1);
}

#[test]
fn acciones_sobre_varios_con_deshacer() {
    let mut app = App::open(|db| {
        tags::create(db, "Pareja").unwrap();
        for (i, who) in ["UNO", "DOS", "TRES"].into_iter().enumerate() {
            expense(db, 1000 * (i as i64 + 1), who);
        }
    });
    app.go("movimientos").check("Seleccionar UNO", true).check("Seleccionar DOS", true).see("2 seleccionados");
    app.click("No contabilizar").see("2 movimientos actualizados");
    app.until("dos excluidos", |db| all(db).iter().filter(|m| m.excluded).count() == 2);
    app.click("Deshacer");
    app.until("ninguno excluido", |db| all(db).iter().all(|m| !m.excluded && !m.reviewed));

    app.check("Seleccionar todos los de la lista", true).see("3 seleccionados");
    app.click("Etiqueta").click("#Pareja");
    app.until("tres etiquetados", |db| all(db).iter().all(|m| m.tags.len() == 1));
}

#[test]
fn borra_varios_y_quita_etiquetas_con_deshacer() {
    let mut app = App::open(|db| {
        let tag = tags::create(db, "Pareja").unwrap().id;
        for who in ["UNO", "DOS", "TRES"] {
            let m = expense(db, 1000, who);
            if who != "TRES" {
                movements::update(db, &m.id, Patch { tag_ids: Some(vec![tag.clone()]), ..Default::default() }).unwrap();
            }
        }
    });
    app.go("movimientos").check("Seleccionar TRES", true).see("1 seleccionado").dont_see("Quitar etiqueta");
    app.check("Seleccionar UNO", true).click("Quitar etiqueta").click("#Pareja").see("2 movimientos actualizados");
    app.until("queda una etiquetada", |db| all(db).iter().filter(|m| !m.tags.is_empty()).count() == 1);

    app.check("Seleccionar UNO", true).check("Seleccionar DOS", true).click("Eliminar").see("¿Eliminar 2 movimientos?");
    app.click("Cancelar").see("2 seleccionados").click("Eliminar").see("¿Eliminar 2").click("Eliminar");
    app.see("2 movimientos eliminados").dont_see("DOS").see("TRES");
    assert_eq!(all(&app.db()).len(), 1);
    app.click("Deshacer").see("DOS");
    let back = all(&app.db());
    assert_eq!((back.len(), back.iter().filter(|m| !m.tags.is_empty()).count()), (3, 1), "con sus etiquetas");
}

#[test]
fn corrige_tipo_moneda_y_tasa() {
    let mut app = App::open(|db| {
        fx::save(db, db.today(), FxRate(37_000), FxRate(37_500)).unwrap();
        expense(db, 1000, "TIENDA");
    });
    app.go("movimientos").see("TIENDA");
    app.js("document.querySelector('tr[id^=\"fila-\"]').click()");
    app.see("Editar movimiento").click("US$").fill("Tipo de cambio", "4").click("Guardar cambios").see("-US$ 10.00");
    app.until("la tasa escrita", |db| all(db)[0].fx_rate == Some(FxRate(40_000)));
    // Vacío vuelve a la de SUNAT.
    app.fill("Tipo de cambio", "").click("Guardar cambios");
    app.until("la de SUNAT", |db| all(db)[0].fx_rate == Some(FxRate(37_500)));
    assert_eq!(app.value("Tipo de cambio"), "3.75");
    app.click("Ingreso").click("S/").click("Guardar cambios").see("+S/ 10.00");
    let m = all(&app.db()).remove(0);
    assert_eq!((m.kind, m.currency, m.fx_rate), (MovementKind::Income, Currency::Pen, None));
}

#[test]
fn lo_que_no_se_contabiliza_se_lista_sin_sumarse() {
    let mut app = App::open(|db| {
        expense(db, 1000, "CUENTA");
        let out = expense(db, 5000, "NO CUENTA");
        movements::update(db, &out.id, Patch { excluded: Some(true), ..Default::default() }).unwrap();
    });
    app.go("movimientos").see("CUENTA").click("Reportes").click("No contabilizados");
    app.see("NO CUENTA").see("1 movimiento").see("No suma en tus totales").dont_see("S/ 60.00");
}

#[test]
fn exporta_el_mes_para_el_contador() {
    let out = tempfile::tempdir().unwrap();
    let mut app = App::open_with(caudal_e2e::demo, &[("CAUDAL_E2E_SAVE_DIR", out.path().to_str().unwrap())]);
    app.go("movimientos").click("Exportar").click("CSV del mes para tu contador").see("Guardado en");
    let file = std::fs::read_dir(out.path()).unwrap().next().unwrap().unwrap().path();
    assert!(file.file_name().unwrap().to_str().unwrap().starts_with("contador-"));
    let csv = std::fs::read_to_string(&file).unwrap();
    assert!(csv.contains("Comprobante adjunto") && csv.contains("Concepto deducible"), "{csv}");
}

#[test]
fn corrige_y_elimina_con_confirmacion() {
    let mut app = App::open(|db| {
        expense(db, 1000, "TIENDA");
    });
    app.go("movimientos").see("TIENDA");
    app.js("document.querySelector('tr[id^=\"fila-\"]').click()");
    app.see("Editar movimiento").fill("Monto", "45.90").fill("Descripción", "Regalo de Ana").click("Guardar cambios");
    app.see("Cambios guardados").see("-S/ 45.90");
    let m = all(&app.db()).remove(0);
    assert_eq!((m.amount, m.note.as_deref()), (Cents(4590), Some("Regalo de Ana")));

    app.js("document.querySelector('tr[id^=\"fila-\"]').click()");
    app.click("Eliminar este movimiento").see("¿Eliminar este movimiento?").click("Cancelar");
    assert_eq!(all(&app.db()).len(), 1);
    app.click("Eliminar este movimiento").click("Eliminar").see("Movimiento eliminado");
    assert!(all(&app.db()).is_empty());
}

#[test]
fn se_maneja_con_el_teclado() {
    let mut app = App::open(|db| {
        expense(db, 1000, "UNO");
    });
    app.go("movimientos").see("UNO");
    let press = |app: &mut App, key: &str| {
        app.js(&format!(
            "const r = document.querySelector('tr[id^=\"fila-\"]'); r.focus();
             r.dispatchEvent(new KeyboardEvent('keydown', {{ key: '{key}', bubbles: true }}));"
        ));
    };
    press(&mut app, "e");
    app.until("excluido", |db| all(db)[0].excluded);
    press(&mut app, "x");
    app.see("1 seleccionado");
    press(&mut app, "Enter");
    app.see("Editar movimiento").click("Cerrar").dont_see("Editar movimiento");

    // Sin una fila enfocada también responde.
    let anywhere = |app: &mut App, key: &str| {
        app.js(&format!(
            "document.activeElement?.blur();
             document.body.dispatchEvent(new KeyboardEvent('keydown', {{ key: '{key}', bubbles: true, cancelable: true }}));
             return document.activeElement.closest('[id]')?.id ?? ''"
        ))
    };
    assert!(anywhere(&mut app, "ArrowDown").as_str().unwrap().starts_with("fila-"));
    assert_eq!(anywhere(&mut app, "/"), "buscar-movimientos");
    app.see("1 seleccionado");
    anywhere(&mut app, "Escape");
    app.dont_see("1 seleccionado").click("Atajos").see("Moverte entre movimientos");
}

#[test]
fn exporta_csv_con_los_filtros() {
    let out = std::env::temp_dir().join(format!("caudal-e2e-csv-{}", std::process::id()));
    std::fs::create_dir_all(&out).unwrap();
    let mut app = App::open_with(caudal_e2e::demo, &[("CAUDAL_E2E_SAVE_DIR", out.to_str().unwrap())]);
    app.go("movimientos").fill("Buscar por comercio o descripción", "cafe").dont_see("FARMACIA");
    app.click("Exportar").click("Exportar CSV").see("Guardado en");
    let file = std::fs::read_dir(&out).unwrap().next().unwrap().unwrap().path();
    let csv = std::fs::read_to_string(&file).unwrap();
    std::fs::remove_dir_all(&out).unwrap();
    assert!(csv.contains("CAFE DEL PARQUE") && !csv.contains("FARMACIA"), "{csv}");
}

#[test]
fn se_entera_de_lo_que_escribe_otro_proceso() {
    let mut app = App::open(|_| {});
    app.go("movimientos").see("Sin movimientos en este período");
    expense(&app.db(), 777, "DESDE EL AGENTE");
    app.see("DESDE EL AGENTE");
}

fn row(app: &mut App, who: &str, event: &str) {
    app.js(&format!(
        "[...document.querySelectorAll('tr[id^=\"fila-\"]')].find((r) => r.textContent.includes({who:?})).dispatchEvent({event})"
    ));
}
const CLICK: &str = "new MouseEvent('click', { bubbles: true })";
const RIGHT_CLICK: &str = "new MouseEvent('contextmenu', { bubbles: true, cancelable: true, clientX: 500, clientY: 300 })";

#[test]
fn el_detalle_se_queda_abierto_al_lado_de_la_lista() {
    let mut app = App::open(|db| {
        expense(db, 1000, "UNO");
        expense(db, 2000, "DOS");
    });
    app.go("movimientos").see("UNO");
    row(&mut app, "UNO", CLICK);
    let shows = |app: &mut App, who: &str| {
        app.wait("el detalle", &format!("document.querySelector('.recategorize-drawer__merchant')?.textContent === '{who}'"));
        assert_eq!(app.value("Comercio"), who);
    };
    shows(&mut app, "UNO");
    // La lista sigue ahí: elegir otro cambia el detalle, y guardar no lo cierra.
    row(&mut app, "DOS", CLICK);
    shows(&mut app, "DOS");
    app.fill("Comercio", "DOS CORREGIDO").click("Guardar cambios").see("Cambios guardados").see("Editar movimiento");

    // Con algo a medio escribir, pregunta antes de perderlo.
    app.fill("Monto", "99");
    row(&mut app, "UNO", CLICK);
    app.see("Hay cambios sin guardar").click("Cancelar");
    assert_eq!(app.value("Monto"), "99");
    app.go("resumen").see("Hay cambios sin guardar").click("Descartar cambios").see("Pendientes");
    assert!(all(&app.db()).iter().all(|m| m.amount != Cents(9_900)));
}

#[test]
fn el_boton_derecho_ofrece_lo_que_se_puede_hacer() {
    let mut app = App::open(|db| {
        expense(db, 1000, "UNO");
        expense(db, 2000, "DOS");
    });
    app.go("movimientos").see("UNO");
    row(&mut app, "UNO", RIGHT_CLICK);
    app.click("No contabilizar");
    app.until("uno excluido", |db| all(db).iter().filter(|m| m.excluded).count() == 1);
    row(&mut app, "UNO", RIGHT_CLICK);
    app.click("Volver a contar");
    app.until("ninguno excluido", |db| all(db).iter().all(|m| !m.excluded));

    row(&mut app, "DOS", RIGHT_CLICK);
    app.click("Eliminar…").see("¿Eliminar este movimiento?").click("Eliminar").see("Movimiento eliminado");
    app.click("Deshacer");
    app.until("volvió", |db| all(db).len() == 2);

    // Sobre algo elegido, vale para todo lo elegido.
    app.check("Seleccionar UNO", true).check("Seleccionar DOS", true).see("2 seleccionados");
    row(&mut app, "UNO", RIGHT_CLICK);
    app.click("Marcar como revisado (2)");
    app.until("los dos revisados", |db| all(db).iter().all(|m| m.reviewed));
}
