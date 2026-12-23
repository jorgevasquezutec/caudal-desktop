//! La deducción de 3 UIT, en la app real. La hora va fija: la UIT es la de 2026.

use caudal_core::dates::{lima_noon, parse_date};
use caudal_core::models::DeductionConcept::{self, RestaurantesHoteles, ServiciosMedicos};
use caudal_core::money::Cents;
use caudal_core::services::movements::{self, NewMovement};
use caudal_core::services::{categories, deductions, taxes};
use caudal_core::Db;
use caudal_e2e::App;

const NOW: (&str, &str) = ("CAUDAL_E2E_NOW", "2026-12-10T15:00:00Z");

fn spend(db: &Db, day: &str, cents: i64, who: &str, category: Option<&str>) {
    let mut m = NewMovement::expense(Cents(cents));
    m.occurred_at = Some(lima_noon(parse_date(day).unwrap()));
    m.counterparty = Some(who.into());
    m.category_id = category.and_then(|name| categories::list(db).unwrap().into_iter().find(|c| c.name == name)).map(|c| c.id);
    movements::create(db, m).unwrap();
}

fn seed(db: &Db) {
    spend(db, "2026-11-20", 100_000, "PIZZERIA EL HORNO", None);
    spend(db, "2026-11-21", 20_000, "PIZZERIA EL HORNO", None);
    spend(db, "2026-11-22", 50_000, "CLINICA LOS SAUCES", Some("Salud"));
    spend(db, "2026-11-23", 30_000, "LIBRERIA EL FARO", None);
    spend(db, "2026-11-24", 9_000, "GRIFO LA CURVA", None);
}

/// Lo que se respondió por un comercio; `None` si nadie respondió.
fn answer(db: &Db, merchant: &str) -> Option<Option<DeductionConcept>> {
    let found = deductions::candidates(db, 2026).unwrap();
    found.answered_merchants.into_iter().find(|a| a.merchant == merchant).map(|a| a.concept)
}

#[test]
fn responde_por_sus_comercios_y_el_total_cambia_al_instante() {
    let mut app = App::open_with(seed, &[NOW]);
    app.go("impuestos").click("Deducción 3 UIT").see("Todavía no contamos ninguno de tus gastos");
    app.see("Tienes 5 gastos este año").see("Hay 3 comercios por revisar").see("Ya descartamos 1 comercio");
    app.see("de S/ 16,500 (tope de 3 UIT)").see("Pide tu boleta con DNI.").dont_see("GRIFO LA CURVA");

    app.click("PIZZERIA EL HORNO: sí, es restaurantes, bares y hoteles");
    app.see("PIZZERIA EL HORNO cuenta como restaurantes, bares y hoteles").see("S/ 180.00").see("Usaste 1 % del tope. Te quedan S/ 16,320 por usar.");
    app.see("Respondidos (1)");
    assert_eq!(answer(&app.db(), "PIZZERIA EL HORNO"), Some(Some(RestaurantesHoteles)));
    app.click("Deshacer").see("Todavía no contamos ninguno de tus gastos");
    assert_eq!(answer(&app.db(), "PIZZERIA EL HORNO"), None);

    app.choose("Qué es CLINICA LOS SAUCES", "Servicios médicos y odontológicos (30 %)").see("S/ 150.00");
    app.click("PIZZERIA EL HORNO no cuenta").see("Respondidos (2)");
    assert_eq!(answer(&app.db(), "PIZZERIA EL HORNO"), Some(None));

    // Cambiar de opinión, y deshacerlo, vuelve a la respuesta de antes.
    app.click("Respondidos (2)").choose("Cambiar respuesta de CLINICA LOS SAUCES", "No cuenta");
    app.see("CLINICA LOS SAUCES no cuenta").see("Todavía no contamos ninguno").click("Deshacer").see("S/ 150.00");
    assert_eq!(answer(&app.db(), "CLINICA LOS SAUCES"), Some(Some(ServiciosMedicos)));
}

#[test]
fn marca_el_resto_como_no_cuenta_y_lo_deshace() {
    let mut app = App::open_with(seed, &[NOW]);
    app.go("impuestos").click("Deducción 3 UIT").click("Marcar el resto como No cuenta");
    app.see("¿Marcar 3 comercios como «No cuenta»?").click("Cancelar").see("Comercios por revisar");
    app.click("Marcar el resto como No cuenta").click("Marcar como No cuenta");
    app.see("3 comercios marcados como No cuenta").see("Respondidos (3)").dont_see("Comercios por revisar");
    assert_eq!(answer(&app.db(), "LIBRERIA EL FARO"), Some(None));
    app.click("Deshacer").see("Hay 3 comercios por revisar").dont_see("Respondidos (");
    assert_eq!(answer(&app.db(), "LIBRERIA EL FARO"), None);
}

#[test]
fn una_categoria_cuenta_y_avisa_de_los_pagos_grandes() {
    let mut app = App::open_with(
        |db| {
            seed(db);
            spend(db, "2026-10-02", 250_000, "DR. EJEMPLO", Some("Salud"));
        },
        &[NOW],
    );
    app.go("impuestos").click("Deducción 3 UIT").see("Ningún concepto suma todavía.");
    app.choose("Concepto de deducción para Salud", "Servicios médicos y odontológicos (30 %)").see("S/ 900.00");
    app.see("1 gasto llega a S/ 2,000 o más").see("Cuánto aporta cada concepto").see("Solo honorarios profesionales");
    let health = |db: &Db| categories::list(db).unwrap().into_iter().find(|c| c.name == "Salud").unwrap().deduction_concept;
    assert_eq!(health(&app.db()), Some(ServiciosMedicos));
    app.choose("Concepto de deducción para Salud", "No cuenta").see("Ningún concepto suma todavía.");
    assert_eq!(health(&app.db()), None);
}

#[test]
fn si_falta_la_uit_la_pide_y_un_anio_cerrado_solo_se_consulta() {
    let mut app = App::open_with(
        |db| {
            seed(db);
            spend(db, "2027-01-08", 100_000, "PIZZERIA EL HORNO", None);
            deductions::set_merchant(db, "PIZZERIA EL HORNO", Some(RestaurantesHoteles)).unwrap();
        },
        &[("CAUDAL_E2E_NOW", "2027-01-20T15:00:00Z")],
    );
    app.go("impuestos").click("Deducción 3 UIT").see("Todavía no tenemos la UIT de 2027").see("Llevas S/ 150.00 antes del tope.");
    app.fill("Valor de la UIT de 2027", "55").click("Guardar UIT").see("Revisa el valor de la UIT (ej. 5500)");
    app.fill("Valor de la UIT de 2027", "5,600").click("Guardar UIT").see("UIT de 2027 guardada.").see("de S/ 16,800 (tope de 3 UIT)");
    assert_eq!(taxes::uit(&app.db(), 2027).unwrap(), Some(Cents(560_000)));

    app.click("2026").see("2026 ya cerró").see("Quedó sin usar S/ 16,320 del tope de 2026.").dont_see("Pide tu boleta con DNI.");
}
