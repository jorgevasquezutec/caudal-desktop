//! Lo que se repite cada mes, en la app real.

use caudal_core::dates::{lima_noon, Period};
use caudal_core::models::{Movement, MovementKind};
use caudal_core::money::{Cents, Currency};
use caudal_core::services::movements::{self, Filter, NewMovement, Patch};
use caudal_core::services::recurring::{self, Input};
use caudal_core::services::categories;
use caudal_core::Db;
use caudal_e2e::App;

fn all(db: &Db) -> Vec<Movement> {
    movements::list(db, &Filter::default()).unwrap()
}

/// Cuántos salen de un recurrente del día 1 que empezó hace `back` meses. El de
/// este mes sale el día 1 a mediodía: ese día, por la mañana, aún no está.
fn generated(db: &Db, back: usize) -> usize {
    let this_month = lima_noon(Period::of_date(db.today()).day_clamped(1));
    back + usize::from(this_month <= db.now())
}

/// Un gasto del día 1 de cada mes que empezó hace `back` meses.
fn monthly(db: &Db, who: &str, cents: i64, back: i32) -> recurring::Recurring {
    let input = Input {
        kind: MovementKind::Expense,
        amount: Cents(cents),
        currency: Currency::Pen,
        counterparty: Some(who.into()),
        note: Some("Piso 3".into()),
        category_id: None,
        day_of_month: 1,
        start_period: Period::of_date(db.today()).shift(-back),
    };
    recurring::create(db, &input).unwrap().0
}

#[test]
fn crea_un_recurrente_y_genera_los_meses_pasados() {
    let mut app = App::open(|db| {
        // El sueldo del mes pasado ya llegó por correo.
        let mut m = NewMovement::income(Cents(451_000));
        m.occurred_at = Some(lima_noon(Period::of_date(db.today()).shift(-1).day_clamped(1)));
        movements::create(db, m).unwrap();
    });
    let start = Period::of_date(app.db().today()).shift(-2);
    let n = generated(&app.db(), 2);
    app.go("recurrentes").see("Todavía no configuraste ningún recurrente.");

    app.click("+ Nuevo recurrente").click("Guardar").see("Ingresa un monto válido");
    app.fill("Monto", "4,500").fill("Día de pago", "32").click("Guardar").see("El día de pago debe ser un número entre 1 y 31");
    app.fill("Día de pago", "1").choose("Mes de inicio", &start.label().to_lowercase());
    app.see(&format!("Se crearán {n} movimientos"));
    // Avisa antes de duplicar uno que ya está.
    app.see("Ya hay 1 ingreso parecido en esos meses");
    app.fill("Descripción", "Sueldo de prueba").click("Sueldo").click("Guardar");

    app.see(&format!("Recurrente creado. Se generaron {n} movimientos.")).see("S/ 4,500.00 al mes en ingresos fijos");
    app.see("+S/ 4,500.00").see(&format!("{n} generados")).see("ACTIVO");
    let db = app.db();
    let saved = &recurring::list(&db).unwrap()[0];
    assert_eq!((saved.kind, saved.amount, saved.day_of_month), (MovementKind::Income, Cents(450_000), 1));
    assert_eq!((saved.start_period, saved.category_id.is_some()), (start, true));
    let made: Vec<Movement> = all(&db).into_iter().filter(|m| m.amount == Cents(450_000)).collect();
    assert_eq!(made.len(), n);
    assert!(made.iter().all(|m| m.counterparty.as_deref() == Some("Sueldo de prueba") && m.reviewed));

}

#[test]
fn cambiar_el_tipo_quita_la_categoria() {
    let mut app = App::open(|_| {});
    app.go("recurrentes").click("+ Nuevo recurrente").click("Sueldo").click("Gasto").dont_see("Sueldo");
    app.click("US$").fill("Monto", "20").fill("Día de pago", "1").fill("Descripción", "Nube").click("Guardar");
    app.see("-US$ 20.00").see("US$ 20.00 al mes en gastos fijos");
    let saved = &recurring::list(&app.db()).unwrap()[0];
    assert_eq!((saved.kind, saved.currency, &saved.category_id), (MovementKind::Expense, Currency::Usd, &None));
}

#[test]
fn edita_y_renombra_los_ya_generados() {
    let mut app = App::open(|db| {
        monthly(db, "Alquiler", 150_000, 3);
        // Este lo cambió la persona: no se vuelve a tocar.
        let change = Patch { counterparty: Some(Some("Alquiler con cochera".into())), ..Default::default() };
        movements::update(db, &all(db)[0].id, change).unwrap();
    });
    let n = generated(&app.db(), 3);
    app.go("recurrentes").click("Editar Alquiler").see("Los movimientos ya generados no se modifican.");
    app.dont_see("¿Renombrar también").dont_see("Mes de inicio");
    app.fill("Monto", "1600").click("Guardar").see("Recurrente actualizado. Aplica desde los próximos meses.");
    assert!(all(&app.db()).iter().all(|m| m.amount == Cents(150_000)));

    app.click("Editar Alquiler").fill("Descripción", "Departamento").see(&format!("¿Renombrar también los {n} ya generados?"));
    app.click("Guardar").see(&format!("Recurrente actualizado. Se renombraron {} movimientos ya generados", n - 1));
    let db = app.db();
    let saved = &recurring::list(&db).unwrap()[0];
    // La nota no se ve en el formulario, pero no se pierde.
    assert_eq!((saved.amount, saved.note.as_deref()), (Cents(160_000), Some("Piso 3")));
    let names = |who: &str| all(&db).iter().filter(|m| m.counterparty.as_deref() == Some(who)).count();
    assert_eq!((names("Departamento"), names("Alquiler con cochera")), (n - 1, 1));

    app.click("Editar Departamento").fill("Descripción", "Casa").check("¿Renombrar también", false).click("Guardar");
    app.until("el recurrente cambió", |db| recurring::list(db).unwrap()[0].counterparty.as_deref() == Some("Casa"));
    assert!(all(&app.db()).iter().all(|m| m.counterparty.as_deref() != Some("Casa")));
}

#[test]
fn finaliza_y_elimina_sin_borrar_movimientos() {
    let mut app = App::open(|db| {
        monthly(db, "Gimnasio", 9_990, 1);
    });
    let before = all(&app.db()).len();
    app.go("recurrentes").see("S/ 99.90 al mes en gastos fijos");
    app.click("Finalizar Gimnasio").see("Dejará de generar movimientos").click("Cancelar").see("ACTIVO");
    app.click("Finalizar Gimnasio").click("Finalizar").see("Recurrente finalizado.").see("FINALIZADO");
    app.dont_see("al mes en gastos fijos");
    assert!(recurring::list(&app.db()).unwrap()[0].ended);

    app.click("Eliminar Gimnasio").see("los movimientos ya generados se conservan").click("Eliminar");
    app.see("Todavía no configuraste ningún recurrente.");
    let db = app.db();
    assert!(recurring::list(&db).unwrap().is_empty());
    assert!(before > 0);
    assert_eq!(all(&db).len(), before);
}

#[test]
fn busca_por_descripcion_o_categoria() {
    let mut app = App::open(|db| {
        for i in 1..=11 {
            monthly(db, &format!("Cuota {i:02}"), 1_000 * i, 0);
        }
        let r = monthly(db, "Curso", 5_000, 0);
        let fun = categories::list(db).unwrap().into_iter().find(|c| c.name == "Entretenimiento").unwrap();
        let input = Input {
            kind: r.kind,
            amount: r.amount,
            currency: r.currency,
            counterparty: r.counterparty.clone(),
            note: None,
            category_id: Some(fun.id),
            day_of_month: 1,
            start_period: r.start_period,
        };
        recurring::update(db, &r.id, &input, false).unwrap();
    });
    app.go("recurrentes").fill("Buscar por descripción o categoría", "cuota 07").see("1 resultado").dont_see("Cuota 08");
    app.fill("Buscar por descripción o categoría", "ENTRETEN").see("Curso").dont_see("Cuota 07");
    app.fill("Buscar por descripción o categoría", "xyz").see("Sin resultados para «xyz»");
}
