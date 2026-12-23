//! Mide cuánto tarda cada pantalla con muchos movimientos (50 000 = unos diez
//! años de alguien que paga todo con tarjeta), con la app compilada para usarse:
//! `CAUDAL_E2E_RELEASE=1 cargo run --release -p caudal-e2e --example muchos -- 50000`

use caudal_core::models::MovementKind;
use caudal_core::dates::Period;
use caudal_core::money::{Cents, Currency};
use caudal_core::services::accounts::{self, AccountKind, BalanceSource, Input};
use caudal_core::services::{budgets, categories};
use caudal_core::services::movements::{self, NewMovement};
use caudal_core::Db;
use chrono::Duration;
use std::time::Instant;

const SHOPS: [&str; 12] = [
    "BODEGA LUZ", "TAXI PARQUE", "FARMACIA SUR", "MERCADO UNO", "CINE CENTRO", "GRIFO NORTE", "CAFE DEL PARQUE", "PANADERIA SOL",
    "FERRETERIA LUNA", "LIBRERIA EL FARO", "RESTAURANTE MAR", "TIENDA ANDES",
];

fn seed(db: &Db, n: i64) {
    let all = categories::list(db).unwrap();
    let of = |kind| all.iter().filter(|c| c.kind == kind).map(|c| c.id.clone()).collect::<Vec<_>>();
    let (spend, earn) = (of(MovementKind::Expense), of(MovementKind::Income));
    db.tx(|| {
        // Dos cuentas que se siguen desde el principio, y un presupuesto por categoría.
        for bank in ["BCP", "Interbank"] {
            let account = accounts::create(db, &Input { provider: Some(bank.into()), ..Input::new(bank, AccountKind::Bank) }, &[])?;
            accounts::check(db, &account.id, Currency::Pen, db.now() - Duration::days(3660), Cents(0), BalanceSource::Manual)?;
        }
        let since = Period::of_date(db.today()).shift(-24);
        for id in &spend {
            budgets::set(db, Some(id), Currency::Pen, Cents(100_000), true, since)?;
        }
        for i in 0..n {
            let (kind, list) = if i % 40 == 0 { (MovementKind::Income, &earn) } else { (MovementKind::Expense, &spend) };
            movements::insert(db, NewMovement {
                counterparty: Some(SHOPS[(i * 7 % 12) as usize].into()),
                provider: Some(["BCP", "Interbank", "Yape"][(i % 3) as usize].into()),
                category_id: Some(list[(i * 5) as usize % list.len()].clone()),
                occurred_at: Some(db.now() - Duration::minutes(i * 10 * 365 * 24 * 60 / n)),
                ..NewMovement::new(kind, Cents(500 + i * 37 % 20_000))
            })?;
        }
        Ok(())
    })
    .unwrap();
}

fn main() {
    let n: i64 = std::env::args().nth(1).map_or(50_000, |n| n.parse().expect("cuántos"));
    caudal_e2e::binary();
    let mut start = Instant::now();
    let mut app = caudal_e2e::App::open_with(
        |db| {
            seed(db, n);
            println!("{:>6} ms  crear {n} movimientos", start.elapsed().as_millis());
            start = Instant::now();
        },
        &[],
    );
    while app.try_js("return document.querySelector('h1') !== null") != Ok(true.into()) {}
    println!("{:>6} ms  abrir la app", start.elapsed().as_millis());
    let mut time = |what: &str, act: &str, until: &str| {
        let start = Instant::now();
        app.js(act);
        while app.try_js(until) != Ok(true.into()) {
            assert!(start.elapsed().as_secs() < 60, "{what}: {}", app.text());
        }
        println!("{:>6} ms  {what}", start.elapsed().as_millis());
    };
    let go = |id: &str| format!("document.getElementById('nav-{id}').click()");
    let title = |t: &str| format!("return document.querySelector('h1')?.innerText.includes('{t}') ?? false");
    let click = |text: &str| format!("e2e.click('{text}', true)");
    for (id, heading) in [("movimientos", "Movimientos"), ("resumen", ""), ("impuestos", "Pagos a cuenta"), ("apartados", ""), ("cuentas", "Cuentas"), ("presupuesto", "Presupuesto"), ("movimientos", "Movimientos")] {
        time(id, &go(id), &title(heading));
    }
    time("movimientos: abrir las fechas", "e2e.click('Fechas:')", "return e2e.has('Todas las fechas')");
    time("movimientos: todas las fechas", &click("Todas las fechas"), "return e2e.has('Fechas: Todas las fechas')");
    time("movimientos: abrir uno", "document.querySelector('tr[id^=\"fila-\"]').click()", "return e2e.text().includes('Editar movimiento')");
    time("movimientos: cerrarlo", &click("Cerrar"), "return !e2e.text().includes('Editar movimiento')");
    time("movimientos: cargar más", "window.antes = document.querySelectorAll('tr[id^=\"fila-\"]').length; e2e.click('Cargar más')",
        "return document.querySelectorAll('tr[id^=\"fila-\"]').length > window.antes");
    time("movimientos: buscar", "e2e.fill('Buscar', 'farmacia')", "return [...document.querySelectorAll('tr[id^=\"fila-\"]')].every(f => f.innerText.includes('FARMACIA'))");
    time("categorías y reglas", &go("reglas"), &title("ategor"));
    time("recurrentes", &go("recurrentes"), &title("ecurrentes"));
}
