//! El resumen en la app real: vacío, con un mes, con dos monedas, y los saltos
//! a Movimientos ya filtrado. Usa el mes anterior, que siempre está completo.

use caudal_core::dates::{lima_noon, Period};
use caudal_core::models::{MovementKind, MovementSource};
use caudal_core::money::{Cents, Currency, FxRate, Percent};
use caudal_core::services::movements::{self, NewMovement};
use caudal_core::services::{allocations, categories, receivables, recurring};
use caudal_core::Db;
use caudal_e2e::App;
use chrono::{Datelike, Duration};

/// Cuántos meses atrás, contando desde el actual.
fn month(db: &Db, ago: i32) -> Period {
    Period::of_date(db.today()).shift(-ago)
}
/// "noviembre"
fn name(p: Period) -> String {
    p.label().split(' ').next().unwrap().to_lowercase()
}
fn add(db: &Db, period: Period, day: u32, who: &str, category: Option<&str>, new: NewMovement) {
    let found = |n: &str| categories::list(db).unwrap().into_iter().find(|c| c.name == n && c.kind == new.kind).unwrap().id;
    let category_id = category.map(found);
    let occurred_at = Some(lima_noon(period.day_clamped(day)));
    movements::create(db, NewMovement { counterparty: Some(who.into()), category_id, occurred_at, ..new }).unwrap();
}
fn spent(soles: i64) -> NewMovement {
    NewMovement::expense(Cents(soles * 100))
}
fn earned(soles: i64) -> NewMovement {
    NewMovement::income(Cents(soles * 100))
}
/// El mes anterior con S/ 3,000 de ingresos y S/ 750 de gastos; el previo, S/ 450.
fn two_months(db: &Db) {
    let (last, before) = (month(db, 1), month(db, 2));
    add(db, last, 1, "EMPRESA EJEMPLO SAC", Some("Sueldo"), earned(3_000));
    add(db, last, 3, "METRO", Some("Comida"), spent(400));
    add(db, last, 10, "Metro", Some("Comida"), spent(100));
    add(db, last, 5, "TAXI APP", Some("Transporte"), NewMovement { provider: Some("BCP".into()), ..spent(200) });
    add(db, last, 7, "BODEGA ROSITA", None, spent(50));
    add(db, before, 4, "METRO", Some("Comida"), spent(300));
    add(db, before, 6, "FARMACIA SALUD", Some("Salud"), spent(150));
}
/// Abre el resumen en el mes anterior.
fn last_month(app: &mut App) -> Period {
    let last = month(&app.db(), 1);
    app.go("resumen").see("Resumen").click("Mes anterior").see(&last.label());
    last
}
fn has(app: &mut App, button: &str) -> bool {
    app.js(&format!("return e2e.has({button:?})")) == true
}
/// Qué sección del menú está activa.
fn section(app: &mut App) -> String {
    app.js("return document.querySelector('nav [aria-current=page]').id").as_str().unwrap().to_owned()
}
fn on_flow_node(app: &mut App, label: &str, event: &str) {
    app.js(&format!("document.querySelector('g[role=button][aria-label^={label:?}]').dispatchEvent({event})"));
}

#[test]
fn vacia_no_muestra_pendientes_ni_tendencia() {
    let mut app = App::open(|_| {});
    let (now, last) = (month(&app.db(), 0), month(&app.db(), 1));
    app.go("resumen").see("recién empieza").see(&now.label());
    app.dont_see("Pendientes").dont_see("Lo que viene").dont_see("Tendencia mensual");

    let previous = last.label();
    app.click(&format!("Ver {}", previous.split(' ').next().unwrap())).see(&previous).see("Sin movimientos este mes");
    app.click("Ver todos los meses").see("Todos los meses").dont_see("Sin movimientos este mes").see("Sin movimientos");
    assert!(!has(&mut app, "Ver todos los meses"));
    app.click("Este mes").see("recién empieza");
}

#[test]
fn cuenta_el_mes_cerrado() {
    let mut app = App::open(two_months);
    let (last, before) = (month(&app.db(), 1), name(month(&app.db(), 2)));
    let label = last.label();
    app.go("resumen").see("recién empieza").click(&format!("{} cerró con +S/ 2,250.00", label.split(' ').next().unwrap()));

    app.see(&format!("Tu {}", name(last))).see("Entró S/ 3,000.00 Salió S/ 750.00 Te quedó +S/ 2,250.00");
    app.see(&format!("Gastaste S/ 300.00 más que en {before}"));
    app.see("Comida S/ 500.00 ▲ +S/ 400.00 vs tu promedio (S/ 100.00)");
    app.see("Transporte S/ 200.00 ▲ +S/ 200.00 · nueva este mes");
    app.see("Salud S/ 0.00 ▼ -S/ 50.00 vs tu promedio (S/ 50.00)");
    app.see("Metro S/ 500.00 2 compras").see("TAXI APP S/ 200.00 1 compra");
    app.see("De S/ 3,000.00 que entraron, gastaste S/ 750.00 y te quedaron S/ 2,250.00.");
    app.see("Gasto por categoría").see("Gasto por origen").see("Ingreso por categoría").see("Ingreso por origen");
    // Con una sola moneda no hace falta nombrarla.
    app.dont_see("Soles ·").dont_see("Con dólares").dont_see("Apartados de");

    app.js("document.querySelectorAll('.insights__pace-hit')[4].dispatchEvent(new MouseEvent('mouseenter'))");
    app.see("Día 5 · Este mes S/ 600.00 ·").see("S/ 300.00");
}

#[test]
fn gastar_de_mas_sale_de_los_ahorros() {
    let mut app = App::open(|db| {
        add(db, month(db, 1), 1, "EMPRESA EJEMPLO SAC", Some("Sueldo"), earned(1_000));
        add(db, month(db, 1), 2, "HOTEL VALLE", Some("Entretenimiento"), spent(1_500));
    });
    last_month(&mut app);
    app.see("Gastaste de más −S/ 500.00");
    app.see("Gastaste S/ 1,500.00: S/ 1,000.00 de lo que ganaste y S/ 500.00 de tus ahorros.").see("De tus ahorros");
    // Sin mes con que comparar no hay ritmo.
    app.dont_see("Ritmo del mes");
}

#[test]
fn cada_grafico_abre_sus_movimientos() {
    let mut app = App::open(two_months);
    let last = last_month(&mut app);

    app.click("Comida: S/ 500.00").see("+ Nuevo movimiento").see(&last.label());
    app.see("METRO").dont_see("TAXI APP").dont_see("EMPRESA EJEMPLO SAC");
    assert!(has(&mut app, "Categoría: Comida") && has(&mut app, "Tipo: Gastos") && has(&mut app, "Origen: Todos"));

    last_month(&mut app);
    app.click("BCP: S/ 200.00").see("+ Nuevo movimiento").see("TAXI APP").dont_see("METRO");
    assert!(has(&mut app, "Origen: BCP") && has(&mut app, "Categoría: Todas"));

    last_month(&mut app);
    app.click("Manual: S/ 550.00").see("+ Nuevo movimiento").see("BODEGA ROSITA").dont_see("TAXI APP");

    last_month(&mut app);
    app.click("Metro: S/ 500.00 en 2 compras").see("+ Nuevo movimiento").see("METRO").dont_see("TAXI APP");
    assert_eq!(app.value("Buscar por comercio o descripción"), "Metro");

    last_month(&mut app);
    app.click("Transporte: S/ 200.00, categoría nueva").see("+ Nuevo movimiento").see("TAXI APP").dont_see("METRO");

    // El flujo, con el ratón y con el teclado.
    last_month(&mut app);
    on_flow_node(&mut app, "Transporte", "new MouseEvent('click', { bubbles: true })");
    app.see("+ Nuevo movimiento").see("TAXI APP").dont_see("METRO");
    last_month(&mut app);
    on_flow_node(&mut app, "Sin categoría", "new KeyboardEvent('keydown', { key: 'Enter', bubbles: true })");
    app.see("+ Nuevo movimiento").see("BODEGA ROSITA").dont_see("TAXI APP");

    // Desde todos los meses, la lista tampoco se limita a uno.
    app.go("resumen").click("Ver todos los meses").see("Salió S/ 1,200.00").click("Comida: S/ 800.00");
    app.see("+ Nuevo movimiento").see("Todas las fechas").see("METRO").dont_see("FARMACIA SALUD");
}

#[test]
fn la_segunda_moneda_va_plegada_y_no_se_suma() {
    let mut app = App::open(|db| {
        let last = month(db, 1);
        let usd = |new| NewMovement { currency: Currency::Usd, ..new };
        add(db, last, 2, "METRO", None, NewMovement::expense(Cents(12_840)));
        add(db, last, 3, "CLIENTE EJEMPLO LLC", None, NewMovement { fx_rate: Some(FxRate(37_500)), ..usd(earned(50)) });
        add(db, last, 4, "TIENDA ONLINE", None, usd(spent(20)));
    });
    last_month(&mut app);
    app.see("Salió S/ 128.40").see("Con dólares, al tipo de cambio de cada movimiento: saldo ≈ +S/ 59.10 · 1 mov. USD sin TC");
    // Los dólares pueden cubrir lo que falta en soles: no es "gastaste de más".
    app.see("Saldo en esta moneda").dont_see("Gastaste de más");
    app.see("Soles · PEN").see("Dólares · USD Ingresos US$ 50.00 Gastos US$ 20.00").dont_see("Ingreso por categoría");

    app.click("Ver detalle de Dólares").see("Ingreso por categoría").see("Saldo +US$ 30.00");
    app.click("Ocultar detalle").dont_see("Ingreso por categoría");
}

#[test]
fn solo_en_dolares_es_la_moneda_principal() {
    let mut app = App::open(|db| {
        add(db, month(db, 1), 2, "TIENDA ONLINE", None, NewMovement { currency: Currency::Usd, ..spent(20) });
    });
    last_month(&mut app);
    app.see("Salió US$ 20.00").see("Gasto por categoría").dont_see("Dólares ·").dont_see("Con dólares");
    assert!(!has(&mut app, "Ver detalle"));
}

#[test]
fn junta_las_categorias_chicas() {
    let mut app = App::open(|db| {
        for i in 0..9 {
            let c = categories::create(db, &format!("Rubro {i}"), MovementKind::Expense).unwrap();
            add(db, month(db, 1), 2, "TIENDA", Some(&c.name), spent(100 - i));
        }
    });
    last_month(&mut app);
    app.see("Otras (3) S/ 279.00").dont_see("Rubro 8");
    app.click("Ver las 9").see("Rubro 8").dont_see("Otras (3)");
    app.click("Ver menos").see("Otras (3)");
    app.click("Otras (3): S/ 279.00").see("Rubro 8");
}

#[test]
fn tocar_una_columna_lleva_a_ese_mes() {
    let mut app = App::open(two_months);
    let before = month(&app.db(), 2);
    app.go("resumen").see("Ingresos (12 meses) S/ 3,000.00").see("Gastos (12 meses) S/ 1,200.00");
    app.see("Ahorro acumulado +S/ 1,800.00").see("Ahorro promedio por mes +S/ 900.00").see("Tasa de ahorro 60%");
    app.click(&format!("{}. Ahorro", before.label()));
    app.see(&format!("Tu {}", name(before))).see(&format!("12 meses hasta {}", before.label())).see("Salió S/ 450.00");
}

#[test]
fn pendientes_lleva_a_cada_pantalla() {
    let mut app = App::open(|db| {
        for who in ["UNO", "DOS", "TRES"] {
            add(db, month(db, 1), 2, who, None, NewMovement { source: MovementSource::Email, ..spent(10) });
        }
        let day = |n| db.today() + Duration::days(n);
        let owed = vec![(day(-2), Cents(100_000)), (day(5), Cents(250_000)), (day(60), Cents(50_000))];
        receivables::create(db, &receivables::Input::new("ACME SOCIEDAD ANONIMA CERRADA - ACME S.A.C.", owed)).unwrap();
        let rent = recurring::Input {
            kind: MovementKind::Expense,
            amount: Cents(90_000),
            currency: Currency::Pen,
            counterparty: Some("Alquiler".into()),
            note: None,
            category_id: None,
            day_of_month: day(3).day(),
            start_period: Period::of_date(day(3)),
        };
        recurring::create(db, &rent).unwrap();
    });
    app.go("resumen").see("Pendientes al día de hoy").see("Lo que viene (14 días)");
    app.see("venció").see("Cobro: ACME S.A.C. S/ 1,000.00").see("Cobro: ACME S.A.C. S/ 2,500.00").dont_see("S/ 500.00");
    app.see("Alquiler -S/ 900.00");

    app.click("Tienes 3 movimientos por revisar").dont_see("Pendientes al día de hoy");
    assert_eq!(section(&mut app), "nav-por-revisar");
    app.go("resumen").click("Te deben S/ 4,000.00").dont_see("Pendientes al día de hoy");
    assert_eq!(section(&mut app), "nav-por-cobrar");
}

#[test]
fn muestra_como_van_los_apartados_del_mes() {
    let mut app = App::open(|db| {
        let last = month(db, 1);
        add(db, month(db, 2), 5, "EMPRESA EJEMPLO SAC", None, earned(500));
        add(db, last, 5, "EMPRESA EJEMPLO SAC", None, earned(1_000));
        for (title, percent, paid) in [("Diezmo", 1_000, 4_000), ("Ahorro", 2_000, 20_000), ("Sin definir", 0, 0)] {
            let draft = allocations::Allocation::draft(title, month(db, 2));
            let a = allocations::create(db, &allocations::Allocation { percent: Percent(percent), ..draft }).unwrap();
            for (period, amount) in [(last, paid), (month(db, 2), if title == "Ahorro" { 10_000 } else { 0 })] {
                if amount > 0 {
                    let mark = allocations::Mark { period, currency: Currency::Pen, amount: Cents(amount), note: None };
                    allocations::set_mark(db, &a.id, &mark).unwrap();
                }
            }
        }
    });
    let last = last_month(&mut app);
    app.see(&format!("Apartados de {}", name(last))).dont_see("Sin definir");
    app.see("S/ 40.00 de S/ 100.00 Faltan S/ 60.00").see("S/ 200.00 de S/ 200.00 Completo");
    app.click("Ver apartados").dont_see("Apartados de");
    assert_eq!(section(&mut app), "nav-apartados");
}

#[test]
fn se_entera_de_lo_que_escribe_otro_proceso() {
    let mut app = App::open(|_| {});
    app.go("resumen").see("recién empieza");
    let db = app.db();
    add(&db, month(&db, 0), db.today().day(), "DESDE EL AGENTE", None, spent(77));
    app.see(&format!("Tu {}", name(month(&db, 0)))).see("Salió S/ 77.00").dont_see("recién empieza");
}

#[test]
fn la_primera_vez_dice_por_donde_empezar() {
    let mut app = App::open(|_| {});
    app.go("resumen").see("Para empezar").click("Agregar una cuenta").see("Cuentas").go("resumen");
    app.click("Subir archivos").see("Elegir archivos").go("resumen");
    app.click("Anotar un movimiento").fill("Monto", "25").click("Guardar").dont_see("Para empezar");
}
