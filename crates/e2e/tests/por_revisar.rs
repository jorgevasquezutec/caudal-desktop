//! La bandeja Por revisar en la app real.

use caudal_core::dates::lima_noon;
use caudal_core::models::{ExclusionReason, Movement, MovementKind, MovementSource};
use caudal_core::money::Cents;
use caudal_core::services::movements::{self, Bulk, Filter, NewMovement};
use caudal_core::services::{categories, exclusion, receivables, rules, tags};
use caudal_core::Db;
use caudal_e2e::App;

/// `order` mayor = más antiguo: así cada prueba decide quién sale primero.
fn arrived(db: &Db, kind: MovementKind, cents: i64, who: &str, order: i64) -> Movement {
    let mut m = NewMovement::new(kind, Cents(cents));
    m.counterparty = Some(who.into());
    m.provider = Some("BCP".into());
    m.source = MovementSource::Email;
    m.occurred_at = Some(lima_noon(db.today()) - chrono::Duration::minutes(order));
    movements::create(db, m).unwrap()
}

fn spent(db: &Db, cents: i64, who: &str, order: i64) -> Movement {
    arrived(db, MovementKind::Expense, cents, who, order)
}

fn all(db: &Db) -> Vec<Movement> {
    movements::list(db, &Filter::default()).unwrap()
}

fn pending(db: &Db) -> usize {
    all(db).iter().filter(|m| !m.reviewed).count()
}

fn category_id(db: &Db, name: &str) -> String {
    categories::list(db).unwrap().into_iter().find(|c| c.name == name).unwrap().id
}

fn open(seed: impl FnOnce(&Db)) -> App {
    let mut app = App::open(seed);
    app.go("movimientos").click("Por revisar");
    app
}

#[test]
fn elegir_categoria_revisa_ofrece_regla_y_se_deshace() {
    let mut app = open(|db| {
        spent(db, 1000, "TIENDA ROSITA", 1);
        spent(db, 2000, "TAXI APP", 2);
        spent(db, 3000, "TIENDA ROSITA", 3);
    });
    app.see("Por revisar (3)").see("Sin categoría").click("Comida");
    app.see("«TIENDA ROSITA» quedó en Comida.").see("¿Siempre categorizar").see("Por revisar (2)");
    let db = app.db();
    let food = category_id(&db, "Comida");
    assert_eq!(all(&db).iter().filter(|m| m.reviewed && m.category_id.as_ref() == Some(&food)).count(), 1);

    app.click("Deshacer").see("Por revisar (3)");
    assert!(all(&app.db()).iter().all(|m| !m.reviewed && m.category_id.is_none()));

    app.click("Comida").click("Sí, crear regla").see("Regla creada");
    let db = app.db();
    assert_eq!(rules::list(&db).unwrap().len(), 1);
    assert_eq!(all(&db).iter().filter(|m| m.category_id.as_ref() == Some(&food)).count(), 2);
}

#[test]
fn propone_la_categoria_que_ya_usaste() {
    let mut app = open(|db| {
        let before = spent(db, 900, "PANADERIA SOL", 500);
        let change = Bulk { category_id: Some(Some(category_id(db, "Comida"))), reviewed: Some(true), ..Default::default() };
        movements::bulk(db, &[before.id], &change).unwrap();
        spent(db, 1100, "PANADERIA SOL", 1);
    });
    app.see("Categoría sugerida: Comida").click("Listo · Comida").see("«PANADERIA SOL» quedó en Comida.").see("Todo revisado");
    let db = app.db();
    assert!(all(&db).iter().all(|m| m.reviewed && m.category_id.is_some()));
}

#[test]
fn agrupa_los_seguidos_del_mismo_comercio() {
    let mut app = open(|db| {
        let trip = tags::create(db, "Viaje").unwrap();
        let first = spent(db, 1000, "CAFE SOL", 1);
        movements::bulk(db, &[first.id], &Bulk { add_tag_ids: vec![trip.id], ..Default::default() }).unwrap();
        spent(db, 2550, "Café Sol", 2);
        tags::create(db, "Trabajo").unwrap();
    });
    app.see("· 2 movimientos").see("-S/ 35.50").click("Ver movimientos").see("-S/ 25.50").click("Ocultar movimientos");
    app.dont_see("-S/ 25.50");

    // Etiquetar el grupo suma a los dos y no borra la que tenía uno solo.
    app.click("Trabajo");
    app.until("etiqueta en ambos", |db| all(db).iter().all(|m| m.tags.iter().any(|t| t.name == "Trabajo")));
    assert_eq!(all(&app.db()).iter().filter(|m| m.tags.iter().any(|t| t.name == "Viaje")).count(), 1);
    app.see("Por revisar (2)");

    app.click("Transporte").see("2 movimientos de «CAFE SOL» quedaron en Transporte.").see("Todo revisado");
    assert_eq!(pending(&app.db()), 0);
}

#[test]
fn no_mezcla_categorias_distintas_al_dar_listo() {
    let mut app = open(|db| {
        for (name, order) in [("Comida", 1), ("Transporte", 2)] {
            let m = spent(db, 1000, "TIENDA ROSITA", order);
            let change = Bulk { category_id: Some(Some(category_id(db, name))), ..Default::default() };
            movements::bulk(db, std::slice::from_ref(&m.id), &change).unwrap();
            movements::set_reviewed(db, &[m.id], false).unwrap();
        }
    });
    app.see("Por revisar (2)").dont_see("2 movimientos").click("Listo").see("Marcado como revisado").see("Por revisar (1)");
    app.click("Listo").see("Todo revisado");
    let db = app.db();
    let mut used: Vec<_> = all(&db).into_iter().filter_map(|m| m.category_id).collect();
    used.sort();
    let mut expected = vec![category_id(&db, "Comida"), category_id(&db, "Transporte")];
    expected.sort();
    assert_eq!(used, expected);
}

#[test]
fn no_contar_y_volver_a_contar() {
    let mut app = open(|db| {
        spent(db, 5000, "PRESTAMO A LUIS", 1);
        let own = spent(db, 7000, "ANA TORRES", 2);
        exclusion::exclude(db, &[own.id], ExclusionReason::OwnTransfer).unwrap();
        movements::set_reviewed(db, &all(db).iter().map(|m| m.id.clone()).collect::<Vec<_>>(), false).unwrap();
    });
    app.see("No contabilizado: transferencia propia").click("Contabilizar").dont_see("No contabilizado");
    app.until("vuelve a contar", |db| all(db).iter().all(|m| !m.excluded));

    app.click("No contar").see("«PRESTAMO A LUIS» ya no cuenta en tus totales.");
    app.until("excluido", |db| all(db).iter().filter(|m| m.excluded).count() == 1);
    app.click("Deshacer");
    app.until("cuenta otra vez", |db| all(db).iter().all(|m| !m.excluded));
}

#[test]
fn marca_todo_con_confirmacion_y_deshacer() {
    let mut app = open(|db| {
        for i in 0..60 {
            spent(db, 1000, &format!("COMERCIO {i:02}"), i);
        }
    });
    app.see("COMERCIO 49").dont_see("COMERCIO 50").click("Cargar más").see("COMERCIO 59").dont_see("Cargar más");
    app.click("Marcar todo como revisado").see("¿Marcar 60 como revisados?").click("Cancelar");
    assert_eq!(pending(&app.db()), 60);
    app.click("Marcar todo como revisado").click("Marcar todo").see("60 movimientos marcados como revisados.");
    app.see("Todo revisado");
    assert_eq!(pending(&app.db()), 0);
    app.click("Deshacer").see("Por revisar (60)");
    assert_eq!(pending(&app.db()), 60);
}

#[test]
fn saca_los_pagos_de_tarjeta_de_los_totales() {
    let seed = |db: &Db| {
        let m = spent(db, 34_000, "Pago Tarjeta de crédito ****1234", 1);
        // Como los que entraron antes de que se reconocieran solos.
        db.conn.execute("update movements set excluded_at = null, excluded_reason = null where id = ?1", [&m.id]).unwrap();
    };
    let mut app = open(seed);
    app.see("Encontramos 1 pago de tarjeta que suma S/ 340.00 a tus gastos").click("Sacarlo de los totales");
    app.see("1 pago salió de los totales.").dont_see("Encontramos");
    assert_eq!(all(&app.db())[0].excluded_reason, Some(ExclusionReason::CardPayment));
    app.click("Deshacer");
    app.until("cuenta otra vez", |db| !all(db)[0].excluded);

    let mut app = open(seed);
    app.click("Ahora no").dont_see("Encontramos");
    app.reopen();
    app.go("movimientos").click("Por revisar").see("Pago Tarjeta").dont_see("Encontramos");
    assert!(!all(&app.db())[0].excluded);
}

#[test]
fn enlaza_un_ingreso_con_lo_que_te_deben() {
    let mut app = open(|db| {
        let due = vec![(db.today(), Cents(300_000))];
        receivables::create(db, &receivables::Input::new("Talleres Norte SAC", due)).unwrap();
        arrived(db, MovementKind::Income, 100_000, "TALLERES NORTE", 1);
        arrived(db, MovementKind::Income, 5_000, "OTRO CLIENTE", 2);
    });
    app.click("Es un cobro de Talleres Norte SAC").see("Cobro de Talleres Norte SAC registrado: S/ 1,000.00.");
    app.see("Por revisar (1)").dont_see("Es un cobro de");
    let db = app.db();
    let r = &receivables::list(&db).unwrap()[0];
    assert_eq!((r.remaining, r.payments.len()), (Cents(200_000), 1));
    assert_eq!(pending(&db), 1);
}

#[test]
fn con_teclado_el_foco_pasa_a_la_siguiente() {
    let mut app = open(|db| {
        for (i, who) in ["UNO", "DOS", "TRES"].into_iter().enumerate() {
            spent(db, 1000, who, i as i64);
        }
    });
    app.see("UNO");
    app.js("[...document.querySelectorAll('.review__done')][0].focus()");
    app.click("Listo").see("Por revisar (2)");
    let row = app.js("return document.activeElement.closest('.review__row')?.innerText ?? ''");
    assert!(row.as_str().unwrap_or_default().contains("DOS"), "el foco quedó en {row:?}");
}

#[test]
fn un_pago_anotado_a_mano_y_el_aviso_del_banco_se_juntan() {
    let mut app = open(|db| {
        let mine = NewMovement { counterparty: Some("Almuerzo con Ana".into()), ..NewMovement::expense(Cents(4_200)) };
        movements::create(db, mine).unwrap();
        db.conn
            .execute(
                "insert into documents (id, source, external_id, content_type, received_at, status, created_at)
                 values ('d', 'email', 'd', 'text/html', '2026-01-01T00:00:00.000Z', 'done', '2026-01-01T00:00:00.000Z')",
                [],
            )
            .unwrap();
        let mut bank = NewMovement::expense(Cents(4_200));
        bank.source = MovementSource::Email;
        bank.counterparty = Some("REST EL RINCON".into());
        bank.provider = Some("BCP".into());
        bank.document = Some(("d".into(), 0));
        movements::create(db, bank).unwrap();
        spent(db, 900, "BODEGA", 5);
    });
    app.see("Puede que un pago esté dos veces").see("«Almuerzo con Ana» del").see("Por revisar (2)");
    app.click("Es el mismo").see("«Almuerzo con Ana» quedó una sola vez.").see("Por revisar (1)");
    assert_eq!(all(&app.db()).len(), 2);
    app.click("Deshacer").see("Por revisar (2)").see("Puede que un pago esté dos veces");
    assert_eq!(all(&app.db()).len(), 3);

    // Darlos por revisados no responde la pregunta: se sigue viendo hasta decidir.
    app.click("Marcar todo como revisado").click("Marcar todo").see("Por revisar (1)").see("Puede que un pago esté dos veces");
    app.go("resumen").see("Tienes 1 movimiento por revisar").click("Revisar");
    app.click("Son distintos").see("Quedan los dos: son pagos distintos.").see("Todo revisado").dont_see("Por revisar (");
    app.click("Deshacer").see("Puede que un pago esté dos veces").click("Son distintos").see("Todo revisado");
    assert_eq!(all(&app.db()).len(), 3);
}
