//! Presupuesto, compras repartidas y devoluciones.

use caudal_core::dates::{lima_noon, Period};
use caudal_core::models::MovementKind;
use caudal_core::money::{Cents, Currency};
use caudal_core::services::movements::{self, Filter, NewMovement};
use caudal_core::services::{budgets, names, reports};
use caudal_core::Db;
use caudal_e2e::App;

fn category(db: &Db, name: &str) -> String {
    names::category_id(db, name, Some(MovementKind::Expense)).unwrap()
}
fn spend(db: &Db, who: &str, category_name: &str, cents: i64, months_ago: i32) {
    let day = if months_ago == 0 { db.today() } else { Period::of_date(db.today()).shift(-months_ago).day_clamped(5) };
    let new = NewMovement {
        counterparty: Some(who.into()),
        category_id: Some(category(db, category_name)),
        occurred_at: Some(lima_noon(day)),
        ..NewMovement::expense(Cents(cents))
    };
    movements::create(db, new).unwrap();
}
fn total(db: &Db) -> (i64, i64) {
    let s = reports::summary(db, &Filter::default()).unwrap();
    let t = s.currencies.get(&Currency::Pen).cloned().unwrap_or_default();
    (t.income.total.0, t.expense.total.0)
}
fn open_row(app: &mut App, who: &str) {
    app.wait(who, &format!("[...document.querySelectorAll('tr[id^=\"fila-\"]')].some(r => r.innerText.includes('{who}') && (r.click(), true))"));
    app.see("Editar movimiento").wait("la ficha es la de la fila", &format!("[...document.querySelectorAll('input')].some(i => i.value === '{who}')"));
}

#[test]
fn pone_un_presupuesto_y_ve_cuanto_queda() {
    let mut app = App::open(|db| {
        spend(db, "MERCADO UNO", "Comida", 60_000, 1);
        spend(db, "MERCADO DOS", "Comida", 25_000, 0);
        spend(db, "FARMACIA", "Salud", 9_000, 1);
    });
    app.go("presupuesto").see("Ponle un límite a tus gastos del mes").click("Usar lo que suelo gastar");
    app.see("Presupuesto creado").see("S/ 250.00 de S/ 600.00").see("Te quedan S/ 350.00");
    app.click("Deshacer").see("Ponle un límite").click("Crear uno").choose("Para", "Comida").fill("Cuánto al mes", "200").click("Guardar");
    app.see("Presupuesto guardado").see("Te pasaste por S/ 50.00");
    app.click("Ver gastos de Comida").see("MERCADO DOS").dont_see("MERCADO UNO");
    app.go("resumen").see("Te pasaste por S/ 50.00").click("Ver presupuesto");
    // Salud no tiene: se ofrece lo que se suele gastar.
    app.see("Sin presupuesto").click("Poner presupuesto a Salud").see("Nuevo presupuesto");
    assert_eq!(app.value("Cuánto al mes"), "90.00");
    app.check("Lo que sobra o gasto de más pasa al mes siguiente", true).click("Guardar").see("Te quedan S/ 90.00");
    app.click("Mes anterior").see("no tenías presupuesto").click("Este mes");
    app.click("Editar presupuesto de Comida").fill("Cuánto al mes", "500").click("Guardar").see("S/ 250.00 de S/ 500.00");
    app.click("Editar presupuesto de Comida").click("Quitar").see("Presupuesto quitado").dont_see("S/ 250.00 de S/ 500.00");
    let db = app.db();
    let left = budgets::progress(&db, Period::of_date(db.today())).unwrap();
    assert_eq!(left.iter().map(|p| (p.budget.name.as_str(), p.budget.carry)).collect::<Vec<_>>(), [("Salud", true)]);
}

#[test]
fn reparte_una_compra_entre_categorias() {
    let mut app = App::open(|db| spend(db, "HIPERMERCADO", "Comida", 30_000, 0));
    app.go("movimientos");
    open_row(&mut app, "HIPERMERCADO");
    app.click("Repartir entre varias categorías").choose("Categoría 2", "Salud").fill("Monto 2", "300").see("Sobran S/ 0.00");
    app.click("Guardar reparto").see("Las partes deben sumar menos que el total");
    app.fill("Monto 2", "80").see("S/ 220.00").click("Guardar reparto").see("Reparto guardado").see("Cambiar el reparto").see("Comida + 1");
    app.go("resumen").see("S/ 220.00").see("S/ 80.00");
    app.go("movimientos").click("Categoría: Todas").click("Salud").see("suma S/ 80.00").see("−S/ 80.00");
    assert_eq!(total(&app.db()).1, 30_000);
    open_row(&mut app, "HIPERMERCADO");
    app.click("Cambiar el reparto").click("No repartir").see("Todo es de una sola categoría");
    assert!(movements::list(&app.db(), &Filter::default()).unwrap()[0].parts.is_empty());
}

#[test]
fn une_una_devolucion_con_su_compra() {
    let mut app = App::open(|db| {
        spend(db, "TIENDA SUR", "Otros", 30_000, 0);
        movements::create(db, NewMovement { counterparty: Some("TIENDA SUR SAC".into()), ..NewMovement::income(Cents(10_000)) }).unwrap();
    });
    assert_eq!(total(&app.db()), (10_000, 30_000));
    app.go("movimientos");
    open_row(&mut app, "TIENDA SUR SAC");
    app.click("Es la devolución de una compra");
    app.js("const s = [...document.querySelectorAll('select')].find(s => [...s.options].some(o => o.text === 'Elige la compra')); s.value = s.options[1].value; s.dispatchEvent(new Event('change', { bubbles: true }))");
    app.see("Es la devolución de TIENDA SUR").see("la compra cuesta menos").see("Salió S/ 200.00");
    assert_eq!(total(&app.db()), (0, 20_000));
    app.click("No es una devolución").see("Vuelve a contar como ingreso");
    assert_eq!(total(&app.db()), (10_000, 30_000));
}
