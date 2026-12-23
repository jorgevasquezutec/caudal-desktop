//! Crear un apartado, registrar lo que se va apartando y revisar el año.

use caudal_core::dates::{lima_noon, Period, MONTHS};
use caudal_core::models::MovementKind;
use caudal_core::money::{Cents, Currency, Percent};
use caudal_core::parsers::{ParsedReceipt, ReceiptLine};
use caudal_core::services::allocations::{self, Allocation, Mark, MonthDetail};
use caudal_core::services::movements::{self, NewMovement};
use caudal_core::services::{categories, donation_receipts};
use caudal_core::Db;
use caudal_e2e::App;

fn month(db: &Db) -> Period {
    Period::of_date(db.today())
}
fn month_name(p: Period) -> &'static str {
    MONTHS[p.month as usize - 1]
}
fn movement(db: &Db, period: Period, cents: i64, who: &str, kind: MovementKind) -> String {
    let mut m = NewMovement::new(kind, Cents(cents));
    m.counterparty = Some(who.into());
    m.occurred_at = Some(lima_noon(period.first_day()));
    movements::create(db, m).unwrap().id
}
fn category(db: &Db, name: &str) -> String {
    categories::list(db).unwrap().into_iter().find(|c| c.name == name).unwrap().id
}
/// 10 % de cada ingreso desde este mes.
fn tithe(db: &Db) -> Allocation {
    let draft = Allocation { percent: Percent(1_000), ..Allocation::draft("Diezmo", month(db)) };
    allocations::create(db, &draft).unwrap()
}
fn detail(db: &Db) -> MonthDetail {
    allocations::month(db, &allocations::list(db).unwrap()[0].id, month(db)).unwrap()
}
fn marked(db: &Db) -> Vec<i64> {
    detail(db).marks.iter().map(|m| m.amount.0).collect()
}

#[test]
fn crea_el_primero_y_corrige_lo_que_falta() {
    let mut app = App::open(|db| {
        let this = month(db);
        movement(db, this, 100_000, "Empresa Ejemplo", MovementKind::Income);
        movement(db, this, 2_500, "IGLESIA CENTRAL", MovementKind::Expense);
    });
    app.go("apartados").see("Aún no tienes apartados").click("Crear el primero").click("Guardar");
    app.see("Ponle un nombre al apartado");
    app.fill("Nombre", "Diezmo").fill("Porcentaje de cada ingreso", "150").click("Guardar");
    app.see("El porcentaje debe estar entre 0 y 100");

    app.fill("Porcentaje de cada ingreso", "12,5");
    app.fill("Gastos cuyo comercio contiene…", "ig").click("Agregar").see("Escribe al menos 3 letras");
    app.fill("Gastos cuyo comercio contiene…", "iglesia").click("Agregar").dont_see("Escribe al menos 3 letras");
    // Escrito sin tocar "Agregar": también cuenta.
    app.fill("Gastos cuyo comercio contiene…", "Parroquia").click("Salud").click("Guardar");
    app.see("Apartado guardado").see("12.5% de cada ingreso").see("gastos en Salud · comercio con «iglesia», «Parroquia»");
    app.see("te toca S/ 125.00 de Diezmo y ya apartaste S/ 25.00").see("El comercio contiene «iglesia»");

    let db = app.db();
    let saved = allocations::list(&db).unwrap().remove(0);
    assert_eq!((saved.percent, saved.payment_category_ids), (Percent(1_250), vec![category(&db, "Salud")]));
    assert_eq!(saved.starts_on, Period { month: 1, ..month(&db) });
}

#[test]
fn registra_por_partes_lo_apartado_y_lo_deshace() {
    let mut app = App::open(|db| {
        movement(db, month(db), 100_000, "Empresa Ejemplo", MovementKind::Income);
        tithe(db);
    });
    let name = month_name(month(&app.db()));
    app.go("apartados").see("te toca S/ 100.00 de Diezmo y ya apartaste S/ 0.00").click("Ya lo aparté");
    app.see(&format!("Diezmo de {name}: faltan S/ 100.00"));
    assert_eq!(app.value("Cuánto apartaste"), "100.00");
    app.fill("Cuánto apartaste", "nada").click("Marcar").see("Escribe cuánto apartaste");
    app.fill("Cuánto apartaste", "40").fill("Nota (opcional)", "en efectivo").click("Marcar S/ 40.00");
    app.see(&format!("Marcaste S/ 40.00 como apartado en {name}")).see("Falta S/ 60.00 este mes").see("(en efectivo)");
    assert_eq!(marked(&app.db()), [4_000]);

    // La segunda se suma, y deshacerla deja la primera como estaba.
    app.click("Ya lo aparté").see("Ya habías marcado S/ 40.00 este mes; se suma").click("Marcar S/ 60.00");
    app.see("Este mes está al día · en total estás al día").dont_see("Ya lo aparté");
    assert_eq!(marked(&app.db()), [10_000]);
    app.click("Deshacer").see("Falta S/ 60.00 este mes");
    assert_eq!(detail(&app.db()).marks[0].note.as_deref(), Some("en efectivo"));

    app.click("Quitar la marca de S/ 40.00").see("Falta S/ 100.00 este mes");
    assert!(marked(&app.db()).is_empty());
    app.click("Deshacer").see("Falta S/ 60.00 este mes");
}

#[test]
fn edita_apaga_ordena_y_borra() {
    let mut app = App::open(|db| {
        tithe(db);
        allocations::create(db, &Allocation::draft("Ahorro", month(db))).unwrap();
    });
    let names = |db: &Db| allocations::list(db).unwrap().into_iter().map(|a| a.name).collect::<Vec<_>>();
    app.go("apartados").see("Define el porcentaje").click("Subir Ahorro");
    app.until("Ahorro primero", |db| names(db) == ["Ahorro", "Diezmo"]);

    app.click("Editar Diezmo").fill("Nombre", "ahorro").click("Guardar").see("Ya tienes un apartado con ese nombre");
    app.fill("Nombre", "Ofrenda").click("Solo recibos por honorarios").check("Descontar el 8% de los recibos antes", true);
    app.click("Guardar").see("10% de recibos por honorarios (menos 8% de renta en los recibos)");

    app.click("Activo Ofrenda").see("Ofrenda apagado");
    app.until("apagado", |db| !allocations::list(db).unwrap()[1].enabled);
    app.click("Deshacer");
    app.until("activo otra vez", |db| allocations::list(db).unwrap()[1].enabled);

    app.click("Editar Ofrenda").click("Eliminar").see("no se puede deshacer").click("Cancelar");
    assert_eq!(names(&app.db()).len(), 2);
    app.click("Eliminar").see("¿Eliminar «Ofrenda»?").click("Eliminar").see("Apartado eliminado").dont_see("Ofrenda ");
    assert_eq!(names(&app.db()), ["Ahorro"]);
}

#[test]
fn un_mes_del_anio_pasado_se_marca_desde_su_fila() {
    let mut app = App::open(|db| {
        let december = Period { year: month(db).year - 1, month: 12 };
        movement(db, december, 50_000, "Empresa Ejemplo", MovementKind::Income);
        let a = Allocation { starts_on: december, ..tithe(db) };
        allocations::update(db, &a).unwrap();
    });
    let year = month(&app.db()).year;
    app.go("apartados").see("debes S/ 50.00 en total").click(&(year - 1).to_string());
    app.see(&format!("Diezmo en diciembre {}", year - 1)).see("Debes S/ 50.00");
    app.click("noviembre").see("Sin ingresos que cuenten").click("Ya lo aparté en diciembre").click("Marcar S/ 50.00");
    app.see("Marcaste S/ 50.00 como apartado").dont_see("Debes S/ 50.00");
    let db = app.db();
    let id = allocations::list(&db).unwrap().remove(0).id;
    let marks = allocations::month(&db, &id, Period { year: year - 1, month: 12 }).unwrap().marks;
    assert_eq!(marks, [Mark { period: Period { year: year - 1, month: 12 }, currency: Currency::Pen, amount: Cents(5_000), note: None }]);
}

#[test]
fn un_recibo_de_donacion_aporta_solo_sus_conceptos() {
    let mut app = App::open(|db| {
        movement(db, month(db), 100_000, "Empresa Ejemplo", MovementKind::Income);
        tithe(db);
        db.conn
            .execute(
                "insert into documents (id, source, external_id, content_type, received_at, status, created_at)
                 values ('doc', 'email', 'doc', 'text/html', '', 'done', '')",
                [],
            )
            .unwrap();
        let line = |concept: &str, cents| ReceiptLine { concept: concept.into(), amount: Cents(cents) };
        let receipt = ParsedReceipt {
            issuer: "Iglesia Central".into(),
            receipt_number: "00123".into(),
            received_on: month(db).first_day(),
            currency: Currency::Pen,
            total: Cents(5_000),
            lines: vec![line("Diezmos", 4_500), line("Ofrendas", 500)],
        };
        donation_receipts::save(db, "doc", &receipt).unwrap();
    });
    app.go("apartados").see("ya apartaste S/ 0.00").click("Editar Diezmo");
    app.fill("Recibos de donación con el concepto…", "diezmos").click("Guardar");
    app.see("ya apartaste S/ 45.00").see("00123").see("Ofrendas S/ 5.00 (no cuenta aquí)").see("Sin pago en el banco (efectivo)");
}
