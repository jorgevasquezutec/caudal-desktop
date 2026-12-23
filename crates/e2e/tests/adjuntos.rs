//! Comprobantes, "Aún no me pagan", los apartados del ingreso y el PDF, desde Movimientos.

use caudal_core::dates::{lima_noon, Period};
use caudal_core::models::MovementKind;
use caudal_core::money::{Cents, Currency, Percent};
use caudal_core::services::allocations::{self, Allocation};
use caudal_core::services::movements::{self, Filter, NewMovement};
use caudal_core::services::{attachments, receivables};
use caudal_core::Db;
use caudal_e2e::App;
use chrono::Days;
use std::path::Path;

const PDF: &[u8] = b"%PDF-1.4\n%%EOF\n";

fn movement(db: &Db, cents: i64, who: &str, kind: MovementKind) -> String {
    let mut m = NewMovement::new(kind, Cents(cents));
    m.counterparty = Some(who.into());
    m.occurred_at = Some(lima_noon(db.today()));
    movements::create(db, m).unwrap().id
}
fn all(db: &Db) -> Vec<caudal_core::models::Movement> {
    movements::list(db, &Filter::default()).unwrap()
}
/// Abre el detalle del único movimiento.
fn open_detail<'a>(app: &'a mut App, who: &str) -> &'a mut App {
    app.go("movimientos").see(who);
    app.js("document.querySelector('tr[id^=\"fila-\"]').click()");
    app.see("Editar movimiento")
}
fn files_in(dir: &Path) -> usize {
    std::fs::read_dir(dir).map_or(0, |d| d.flatten().filter(|e| e.path().is_file()).count())
}
fn stored(data_dir: &Path) -> usize {
    files_in(&data_dir.join("attachments"))
}
/// Los apartados por 30 días, por si el movimiento vuelve.
fn set_aside(data_dir: &Path) -> usize {
    files_in(&data_dir.join("attachments/sueltos"))
}
/// Una carpeta con lo que "elegirá" el diálogo de archivos.
fn folder(files: &[(&str, &[u8])]) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    for (name, data) in files {
        std::fs::write(dir.path().join(name), data).unwrap();
    }
    dir
}

#[test]
fn adjunta_abre_y_borra_un_comprobante() {
    let files = folder(&[("boleta.pdf", PDF), ("falsa.png", b"esto no es una imagen")]);
    let seed = |db: &Db| {
        movement(db, 4_500, "FARMACIA SALUD", MovementKind::Expense);
    };
    let mut app = App::open_with(seed, &[("CAUDAL_E2E_PICK", files.path().to_str().unwrap())]);
    open_detail(&mut app, "FARMACIA SALUD").see("Sin comprobante, este gasto no sustenta una deducción ante SUNAT.");
    app.click("+ Adjuntar comprobante").see("boleta.pdf").see("15 B").dont_see("Sin comprobante, este gasto");
    app.see("falsa.png: Solo se aceptan imágenes (JPEG, PNG, WebP, HEIC) o PDF");
    assert_eq!(stored(app.data_dir()), 1);

    app.click("Abrir boleta.pdf");
    let opened = app.opened();
    assert_eq!(std::fs::read(&opened).unwrap(), PDF, "{opened}");

    app.click("Eliminar boleta.pdf").see("boleta.pdf se borra para siempre").click("Cancelar").see("15 B");
    app.click("Eliminar boleta.pdf").click("Eliminar").see("Sin comprobante, este gasto");
    assert_eq!((stored(app.data_dir()), set_aside(app.data_dir())), (0, 0), "este sí se borra para siempre");
}

#[test]
fn borrar_el_movimiento_aparta_sus_archivos() {
    let files = folder(&[("boleta.pdf", PDF)]);
    let seed = |db: &Db| {
        movement(db, 4_500, "FARMACIA SALUD", MovementKind::Expense);
    };
    let mut app = App::open_with(seed, &[("CAUDAL_E2E_PICK", files.path().to_str().unwrap())]);
    open_detail(&mut app, "FARMACIA SALUD").click("+ Adjuntar comprobante").see("boleta.pdf");
    app.click("Eliminar este movimiento").click("Eliminar").see("Movimiento eliminado");
    assert!(all(&app.db()).is_empty());
    assert_eq!((stored(app.data_dir()), set_aside(app.data_dir())), (0, 1));
}

#[test]
fn un_ingreso_que_aun_no_pagan_pasa_a_por_cobrar() {
    let mut app = App::open(|db| {
        movement(db, 80_000, "Talleres Norte SAC", MovementKind::Income);
    });
    let due = app.db().today() + Days::new(15);
    let id = all(&app.db())[0].id.clone();
    attachments::add(&app.db(), app.data_dir(), &id, "recibo.pdf", PDF).unwrap();

    open_detail(&mut app, "Talleres Norte SAC").dont_see("no sustenta una deducción");
    app.click("Aún no me pagan → pasar a Por cobrar").see("deja de contar hasta que registres el cobro");
    app.see("Sus comprobantes se quitan y se borran a los 30 días.").fill("¿Cuándo te pagan?", &due.to_string()).click("Pasar a Por cobrar");
    app.see("El ingreso pasó a Por cobrar").see("Por cobrar 1").click("Ver").see("Faltan S/ 800.00");
    let db = app.db();
    assert!(all(&db).is_empty());
    assert_eq!(receivables::list(&db).unwrap()[0].next_due_on, Some(due));
    assert_eq!((stored(app.data_dir()), set_aside(app.data_dir())), (0, 1));
}

#[test]
fn el_cobro_de_un_por_cobrar_no_puede_volver_a_serlo() {
    let mut app = App::open(|db| {
        let r = receivables::create(db, &receivables::Input::new("Mario Quiroz", vec![(db.today(), Cents(20_000))])).unwrap();
        receivables::add_payment(db, &r.id, Cents(20_000), db.today(), None).unwrap();
    });
    open_detail(&mut app, "Mario Quiroz").click("Aún no me pagan → pasar a Por cobrar").click("Pasar a Por cobrar");
    app.see("Este ingreso es el cobro de un por cobrar");
    assert_eq!(all(&app.db()).len(), 1);
}

#[test]
fn el_alta_dice_cuanto_apartar_y_guarda_lo_que_aun_no_pagan() {
    let mut app = App::open(|db| {
        let start = Period::of_date(db.today());
        for (name, percent) in [("Diezmo", 1_000), ("Ahorro", 500)] {
            allocations::create(db, &Allocation { percent: Percent(percent), ..Allocation::draft(name, start) }).unwrap();
        }
    });
    app.go("movimientos").click("+ Nuevo movimiento").fill("Monto", "1000").dont_see("Apartar:").click("Ingreso");
    app.see("Apartar: Diezmo S/ 100.00 · Ahorro S/ 50.00").see("Etiquetas").click("Todavía no");
    app.see("Cuando te paguen, aparta: Diezmo S/ 100.00").dont_see("Etiquetas").click("Guardar").see("Escribe quién te debe");
    app.fill("¿Quién te debe?", "Lucía Ramos Vega").fill("Descripción", "Clases").click("US$").click("Guardar");
    app.see("Guardado en Por cobrar").see("Por cobrar 1").click("Ver").see("Faltan US$ 1,000.00").see("Clases");
    let db = app.db();
    assert!(all(&db).is_empty());
    let r = receivables::list(&db).unwrap().remove(0);
    assert_eq!((r.currency, r.total, r.next_due_on), (Currency::Usd, Cents(100_000), Some(db.today())));

    // Si ya pagaron, es un ingreso y el mes muestra sus apartados.
    app.go("movimientos").click("+ Nuevo movimiento").click("Ingreso").fill("Monto", "500").click("Guardar");
    app.see("Movimiento guardado").see("Falta apartar S/ 75.00");
    app.fill("Buscar por comercio o descripción", "nada").dont_see("Falta apartar");
}

#[test]
fn exporta_el_estado_de_cuenta_en_pdf() {
    let out = tempfile::tempdir().unwrap();
    let seed = |db: &Db| {
        movement(db, 4_500, "FARMACIA SALUD", MovementKind::Expense);
    };
    let mut app = App::open_with(seed, &[("CAUDAL_E2E_SAVE_DIR", out.path().to_str().unwrap())]);
    let file = out.path().join(format!("estado-de-cuenta-{}.pdf", Period::of_date(app.db().today())));
    app.go("movimientos").click("Exportar").click("Exportar PDF").see("Guardado en");
    assert!(std::fs::read(file).unwrap().starts_with(b"%PDF-"));
}
