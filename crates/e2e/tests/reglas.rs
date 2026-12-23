//! Reglas, categorías y nombres propios en la app real.

use caudal_core::dates::lima_noon;
use caudal_core::models::{Category, DeductionConcept, ExclusionReason, Movement, MovementKind, MovementSource};
use caudal_core::money::Cents;
use caudal_core::services::movements::{self, Filter, NewMovement};
use caudal_core::services::{categories, exclusion, rules, tags};
use caudal_core::Db;
use caudal_e2e::App;

fn expense(db: &Db, cents: i64, who: &str, bank: &str) -> Movement {
    let mut m = NewMovement::expense(Cents(cents));
    m.counterparty = Some(who.into());
    m.provider = Some(bank.into());
    m.source = MovementSource::Email;
    m.occurred_at = Some(lima_noon(db.today()));
    movements::create(db, m).unwrap()
}

fn all(db: &Db) -> Vec<Movement> {
    movements::list(db, &Filter::default()).unwrap()
}

fn category(db: &Db, name: &str) -> Option<Category> {
    categories::list(db).unwrap().into_iter().find(|c| c.name == name)
}

fn category_id(db: &Db, name: &str) -> String {
    category(db, name).unwrap().id
}

#[test]
fn crea_una_regla_con_vista_previa_y_la_aplica() {
    let mut app = App::open(|db| {
        expense(db, 1250, "BODEGA ROSITA", "BCP");
        expense(db, 890, "Bodega Rosita", "BCP");
        expense(db, 3000, "TAXI APP", "BCP");
    });
    app.go("reglas").see("Todavía no creaste ninguna regla.").dont_see("Aplicar a movimientos sin categoría");

    app.click("+ Nueva regla").fill("Palabra clave", "bo").see("Usa al menos 3 letras");
    app.fill("Palabra clave", "zapatería").see("No coincide con ningún movimiento todavía");
    app.fill("Palabra clave", "bodega").see("Coincide con 2 movimientos (2 sin categoría)").see("BODEGA ROSITA");
    app.click("Guardar").see("La regla necesita una categoría o al menos una etiqueta");
    assert!(rules::list(&app.db()).unwrap().is_empty());

    app.click("Comida").click("+ Etiqueta").fill("Nombre de la nueva etiqueta", "Barrio").click("Crear");
    app.see("Barrio").click("Guardar").dont_see("Asigna una categoría").see("bodega").see("Comida");

    app.click("Aplicar a movimientos sin categoría");
    app.see("2 movimientos categorizados y 2 movimientos etiquetados con tus reglas.");
    let db = app.db();
    let food = category_id(&db, "Comida");
    let done: Vec<Movement> = all(&db).into_iter().filter(|m| m.category_id.as_ref() == Some(&food)).collect();
    assert_eq!(done.len(), 2);
    assert!(done.iter().all(|m| m.tags.len() == 1));

    app.click("Aplicar bodega a movimientos sin categoría").see("Ningún movimiento sin categoría coincidió con «bodega».");
}

#[test]
fn edita_y_elimina_una_regla() {
    let mut app = App::open(|db| {
        let trip = tags::create(db, "Viaje").unwrap();
        rules::create(db, "hotel", Some(&category_id(db, "Entretenimiento")), &[trip.id]).unwrap();
        rules::create(db, "taxi", Some(&category_id(db, "Transporte")), &[]).unwrap();
    });
    app.go("reglas").click("Editar regla hotel").see("Editar regla");
    assert_eq!(app.value("Palabra clave"), "hotel");
    app.fill("Palabra clave", "hostal").click("Entretenimiento").click("Guardar").see("hostal").dont_see("Editar regla");
    let saved = rules::list(&app.db()).unwrap();
    // Conserva su lugar (la más antigua gana) y se queda solo con la etiqueta.
    assert_eq!((saved[0].keyword.as_str(), &saved[0].category_id, saved[0].tag_ids.len()), ("hostal", &None, 1));

    app.click("Eliminar regla taxi").see("Se dejará de asignar «Transporte» automáticamente").click("Cancelar");
    assert_eq!(rules::list(&app.db()).unwrap().len(), 2);
    app.click("Eliminar regla taxi").click("Eliminar");
    app.until("queda una regla", |db| rules::list(db).unwrap().len() == 1);
    app.dont_see("taxi");
}

#[test]
fn crea_renombra_y_elimina_una_categoria() {
    let mut app = App::open(|db| {
        for _ in 0..3 {
            let m = expense(db, 1000, "VETERINARIA", "BCP");
            movements::bulk(
                db,
                &[m.id],
                &movements::Bulk { category_id: Some(Some(category_id(db, "Comida"))), ..Default::default() },
            )
            .unwrap();
        }
        rules::create(db, "menú", Some(&category_id(db, "Comida")), &[]).unwrap();
    });
    app.go("reglas").click("+ Nueva categoría").click("Guardar").see("Ingresa un nombre");
    app.fill("Nombre", "comida").click("Guardar").see("Ya existe la categoría");
    app.fill("Nombre", "Dentista").choose("Deducción de impuestos", "Servicios médicos y odontológicos (30 %)");
    app.click("Guardar").see("Dentista").see("Propia").see("Servicios médicos y odontológicos");
    let saved = category(&app.db(), "Dentista").unwrap();
    assert_eq!((saved.kind, saved.deduction_concept), (MovementKind::Expense, Some(DeductionConcept::ServiciosMedicos)));

    // Un ingreso no se deduce.
    app.click("+ Nueva categoría").click("Ingreso").dont_see("Deducción de impuestos");
    app.fill("Nombre", "Clases").click("Guardar").see("Ingresos (3)");
    assert_eq!(category(&app.db(), "Clases").unwrap().kind, MovementKind::Income);

    app.click("Editar categoría Dentista").fill("Nombre", "Salud dental");
    app.choose("Deducción de impuestos", "No es deducible").click("Guardar").see("Salud dental");
    let renamed = category(&app.db(), "Salud dental").unwrap();
    assert_eq!((renamed.id, renamed.deduction_concept), (saved.id, None));

    app.click("Eliminar categoría Comida").see("Los movimientos que usaban «Comida» quedarán sin categoría").click("Cancelar");
    assert!(category(&app.db(), "Comida").is_some());
    app.click("Eliminar categoría Comida").click("Eliminar");
    app.see("Categoría eliminada: 3 movimientos quedaron sin categoría y se eliminó 1 regla.");
    let db = app.db();
    assert!(category(&db, "Comida").is_none() && rules::list(&db).unwrap().is_empty());
    assert!(all(&db).len() == 3 && all(&db).iter().all(|m| m.category_id.is_none()));
}

#[test]
fn busca_y_muestra_de_a_pocas() {
    let mut app = App::open(|db| {
        for i in 1..=40 {
            categories::create(db, &format!("Rubro {i:02}"), MovementKind::Expense).unwrap();
            rules::create(db, &format!("tienda{i:02}"), Some(&category_id(db, &format!("Rubro {i:02}"))), &[]).unwrap();
        }
    });
    app.go("reglas").see("tienda25").dont_see("tienda26").click("Mostrar más (15 restantes)").see("tienda40");
    app.fill("Buscar por palabra clave o categoría", "rubro 07").see("1 resultado").see("tienda07").dont_see("tienda08");
    app.fill("Buscar por palabra clave o categoría", "nada").see("Sin resultados para «nada»");

    app.fill("Buscar por nombre", "SUELDO").see("Sueldo").dont_see("Rubro 01");
    app.click("Gastos (").see("Sin resultados para «SUELDO»");
}

#[test]
fn no_cuenta_lo_que_se_manda_a_si_misma() {
    let mut app = App::open(|db| {
        expense(db, 5_000, "PLIN-ANA LUCIA TORRES", "BCP");
        expense(db, 12_000, "Ana Lucia Torres Quispe", "BCP");
        expense(db, 3_000, "Luis Torres", "Interbank");
    });
    app.go("reglas").see("Tus nombres").dont_see("¿A qué banco te llega");
    app.fill("Agregar un nombre", "An").click("Agregar").see("Cada nombre debe tener entre 3 y 80 caracteres");
    app.fill("Agregar un nombre", "Ana Lucía Torres").click("Agregar");
    app.see("Esto marcará 2 movimientos como «no contar».").dont_see("Cada nombre debe");
    assert_eq!(app.value("Agregar un nombre"), "");
    app.click("Aplicar a 2 movimientos").see("Listo: 2 movimientos ahora figuran como «no contar».");
    app.dont_see("Esto marcará");
    let excluded = |db: &Db| all(db).iter().filter(|m| m.excluded_reason == Some(ExclusionReason::OwnTransfer)).count();
    assert_eq!(excluded(&app.db()), 2);

    app.click("BCP: Sin definir").click("Interbank").click("Guardar bancos");
    app.see("Listo: registré 2 entradas en tus otras cuentas.");
    let db = app.db();
    let mirrors: Vec<Movement> = all(&db).into_iter().filter(|m| m.kind == MovementKind::Income).collect();
    assert_eq!(mirrors.len(), 2);
    assert!(mirrors.iter().all(|m| m.excluded && m.provider.as_deref() == Some("Interbank")));

    app.click("Quitar Ana Lucía Torres");
    app.until("sin nombres", |db| exclusion::own_names(db).unwrap().is_empty());
}
