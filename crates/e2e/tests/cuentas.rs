//! Cuentas y tarjetas: crear, cuadrar, pagar y ver cuánto hay.

use caudal_core::models::MovementSource;
use caudal_core::money::{Cents, Currency};
use caudal_core::services::accounts::{self, Account, AccountKind, Input};
use caudal_core::services::movements::{self, Filter, NewMovement};
use caudal_core::Db;
use caudal_e2e::{demo, App};

fn bank(db: &Db, name: &str, cents: i64) -> Account {
    let input = Input { provider: Some(name.into()), ..Input::new(name, AccountKind::Bank) };
    accounts::create(db, &input, &[(Currency::Pen, Cents(cents))]).unwrap()
}
fn card(db: &Db, name: &str, debt: i64) -> Account {
    // Cierra ayer y se paga en unos días, sea cual sea la fecha de la prueba.
    let day = |offset: i64| {
        use chrono::Datelike;
        (db.today() + chrono::Duration::days(offset)).day()
    };
    let input = Input {
        provider: Some(name.into()),
        closing_day: Some(day(-1)),
        due_day: Some(day(6)),
        ..Input::new(name, AccountKind::Card)
    };
    accounts::create(db, &input, &[(Currency::Pen, Cents(-debt))]).unwrap()
}
fn balance(db: &Db, name: &str) -> i64 {
    let a = accounts::find(db, name).unwrap();
    accounts::standings(db, &a).unwrap()[0].balance.0
}
fn spend(db: &Db, provider: &str, who: &str, cents: i64) {
    // Después del saldo anotado, no en el mismo milisegundo.
    std::thread::sleep(std::time::Duration::from_millis(5));
    let mut m = NewMovement::expense(Cents(cents));
    m.provider = Some(provider.into());
    m.counterparty = Some(who.into());
    m.source = MovementSource::Email;
    movements::create(db, m).unwrap();
}

/// Abre la ficha tocando la fila, no uno de sus botones.
fn open_row(app: &mut App, who: &str) {
    app.wait(who, &format!("[...document.querySelectorAll('tr[id^=\"fila-\"]')].some(r => r.innerText.includes('{who}') && (r.click(), true))"));
    app.see("Editar movimiento").wait("la ficha es la de la fila", &format!("[...document.querySelectorAll('input')].some(i => i.value === '{who}')"));
}

#[test]
fn crea_una_cuenta_y_el_saldo_sigue_a_los_movimientos() {
    let mut app = App::open(demo);
    app.go("cuentas").see("Agrega tus cuentas para ver cuánto tienes").click("+ Nueva cuenta");
    app.click("Guardar").see("Escribe un nombre para la cuenta");
    app.fill("Nombre", "Sueldo").fill("Banco", "BCP").fill("En soles", "1500,50").click("Guardar");
    app.see("Cuenta guardada").see("S/ 1,500.50").see("Parte del saldo de hoy, que anotaste tú");
    // Un gasto nuevo de ese banco baja el saldo solo.
    app.menu("nuevo").fill("Monto", "100.50").fill("Comercio", "ZAPATERIA").choose("Cuenta", "Sueldo").click("Guardar");
    app.see("Movimiento guardado").go("cuentas").see("S/ 1,400.00");
    let db = app.db();
    let m = movements::list(&db, &Filter { query: Some("zapateria".into()), ..Default::default() }).unwrap().remove(0);
    assert_eq!((m.provider.as_deref(), m.account_id.is_some()), (Some("BCP"), true));
    app.click("Ver movimientos de Sueldo").see("ZAPATERIA").see("ALQUILER DEPARTAMENTO").dont_see("CINE CENTRAL");
    app.go("resumen").see("Tus cuentas").see("S/ 1,400.00");
}

#[test]
fn anota_un_saldo_que_no_calza_y_lo_explica() {
    let mut app = App::open(|db| {
        bank(db, "BCP", 50_000);
        spend(db, "BCP", "BOTICA SOL", 10_000);
    });
    app.go("cuentas").see("S/ 400.00").click("Anotar saldo de BCP").click("Guardar saldo").see("Escribe cuánto hay");
    app.fill("Cuánto hay", "380").click("Guardar saldo").see("No calza por S/ 20.00 con tus movimientos");
    app.see("S/ 380.00").see("faltan S/ 20.00 por explicar").click("Anotarlo como un solo movimiento").see("Se anotó como un gasto");
    app.dont_see("por explicar").see("S/ 380.00");
    app.click("Detalle de BCP").see("Saldos comprobados").see("Cuadra");
    app.go("movimientos").see("Diferencia de saldo");
}

#[test]
fn paga_la_tarjeta_sin_contarla_como_gasto() {
    let mut app = App::open(|db| {
        bank(db, "BCP", 100_000);
        card(db, "iO", 30_000);
    });
    app.see("Pagar tarjeta iO").see("S/ 300.00").go("cuentas");
    app.see("Debes S/ 300.00").see("Por pagar: S/ 300.00").see("En total, te queda").see("S/ 700.00");
    app.see("Próximos 30 días").see("Pagar iO").see("te quedarían S/ 700.00").dont_see("no te alcanzaría");
    app.click("Registrar pago de iO").see("Pagar tarjeta");
    assert_eq!(app.value("Monto"), "300.00");
    app.click("Guardar").see("No cuenta como gasto").see("Nada por pagar del último cierre");
    let db = app.db();
    assert_eq!((balance(&db, "BCP"), balance(&db, "iO")), (70_000, 0));
    assert_eq!(movements::count(&db, &Filter::default().counted()).unwrap(), 0);
    app.click("Deshacer").see("Debes S/ 300.00");
    assert_eq!(balance(&app.db(), "BCP"), 100_000);
}

#[test]
fn un_retiro_que_llego_a_la_billetera_y_una_compra_en_cuotas() {
    let mut app = App::open(|db| {
        bank(db, "BCP", 100_000);
        card(db, "iO", 0);
        accounts::create(db, &Input::new("Billetera", AccountKind::Cash), &[(Currency::Pen, Cents(0))]).unwrap();
        spend(db, "BCP", "RETIRO EN CAJERO", 20_000);
        spend(db, "iO", "TELEVISORES SUR", 120_000);
    });
    app.go("movimientos");
    open_row(&mut app, "RETIRO EN CAJERO");
    app.choose("¿Llegó a otra cuenta tuya?", "Billetera").click("Guardar cambios").see("Cambios guardados");
    assert_eq!((balance(&app.db(), "BCP"), balance(&app.db(), "Billetera")), (80_000, 20_000));
    open_row(&mut app, "TELEVISORES SUR");
    app.fill("Cuotas", "12").click("Guardar cambios").see("Cambios guardados");
    app.until("quedan las cuotas", |db| {
        movements::list(db, &Filter::default()).unwrap().iter().any(|m| m.installments == Some(12))
    });
    app.go("cuentas").see("En este ciclo llevas S/ 100.00").see("Debes S/ 1,200.00");
}

#[test]
fn edita_y_elimina_una_cuenta() {
    let mut app = App::open(|db| {
        bank(db, "BCP", 50_000);
        spend(db, "BCP", "BOTICA SOL", 10_000);
    });
    app.go("cuentas").click("Detalle de BCP").click("Editar BCP").fill("Nombre", "Ahorros").fill("Últimos números", "0011").click("Guardar");
    app.see("Cuenta guardada").see("BCP ··0011");
    app.click("Eliminar Ahorros").see("Sus movimientos se quedan").click("Eliminar").see("Cuenta eliminada");
    app.see("Agrega tus cuentas");
    assert_eq!(movements::count(&app.db(), &Filter::default()).unwrap(), 1);
}
