//! Lo que le deben a la persona: anotarlo, cobrarlo y corregirlo.

use caudal_core::dates::lima_noon;
use caudal_core::models::MovementKind;
use caudal_core::money::{Cents, Currency};
use caudal_core::services::movements::{self, Filter, NewMovement};
use caudal_core::services::receivables::{self, Input, Receivable, Status};
use caudal_core::Db;
use caudal_e2e::App;
use chrono::{Days, NaiveDate};

fn owed(db: &Db, who: &str, installments: &[(i64, i64)]) -> Receivable {
    let rows = installments.iter().map(|(days, cents)| (day(db, *days), Cents(*cents))).collect();
    receivables::create(db, &Input::new(who, rows)).unwrap()
}
fn day(db: &Db, offset: i64) -> NaiveDate {
    let days = Days::new(offset.unsigned_abs());
    if offset < 0 { db.today() - days } else { db.today() + days }
}
fn income(db: &Db, cents: i64, who: &str) -> String {
    let mut m = NewMovement::new(MovementKind::Income, Cents(cents));
    m.counterparty = Some(who.into());
    m.occurred_at = Some(lima_noon(db.today()));
    movements::create(db, m).unwrap().id
}
fn only(db: &Db) -> Receivable {
    receivables::list(db).unwrap().remove(0)
}
fn incomes(db: &Db) -> usize {
    movements::list(db, &Filter::default()).unwrap().len()
}
fn open_page(app: &mut App) -> &mut App {
    app.go("movimientos").click("Por cobrar").see("Lo que te deben y todavía no entró")
}

#[test]
fn anota_un_por_cobrar_en_cuotas_y_corrige_lo_que_falta() {
    let mut app = App::open(|_| {});
    let (first, second) = (day(&app.db(), 5), day(&app.db(), 40));
    open_page(&mut app).see("Nadie te debe nada por ahora").click("+ Nuevo por cobrar").click("Guardar");
    app.see("Escribe quién te debe").fill("¿Quién te debe?", "Talleres Norte SAC").click("Guardar");
    app.see("Indica el monto total y la fecha en que te pagan");
    app.fill("Descripción", "Página web").fill("Monto total", "1500").click("Sueldo").click("Dividir en cuotas");
    app.click("Guardar").see("Cada cuota necesita un monto y una fecha");
    app.fill("Fecha cuota 1", &first.to_string());
    app.fill("Monto cuota 2", "750,50").fill("Fecha cuota 2", &second.to_string()).see("Monto total: S/ 2,250.50");
    app.click("+ Agregar cuota").click("Quitar cuota 3").click("Guardar");
    app.see("Por cobrar guardado").see("Faltan S/ 2,250.50").see("S/ 0.00 de S/ 2,250.50").see("Próximo: S/ 1,500.00");

    let r = only(&app.db());
    assert_eq!((r.counterparty.as_str(), r.description.as_deref()), ("Talleres Norte SAC", Some("Página web")));
    let rows: Vec<_> = r.installments.iter().map(|i| (i.due_on, i.amount.0)).collect();
    assert_eq!(rows, [(first, 150_000), (second, 75_050)]);
    assert!(r.category_id.is_some());
    // Lo que falta cobrar todavía no es un ingreso.
    assert_eq!(incomes(&app.db()), 0);
}

#[test]
fn registra_un_cobro_a_mano_y_lo_deshace() {
    let mut app = App::open(|db| {
        owed(db, "Lucía Ramos Vega", &[(-3, 30_000), (30, 20_000)]);
    });
    open_page(&mut app).see("vencido").click("Registrar cobro de Lucía Ramos Vega").see("faltan S/ 500.00");
    assert_eq!(app.value("Monto"), "300.00");
    app.fill("Monto", "nada").click("Registrar cobro").see("Escribe un monto mayor que cero");
    app.fill("Monto", "900").click("Registrar cobro").see("El monto supera lo que falta cobrar (S/ 500.00)");
    app.fill("Monto", "100").click("Registrar cobro");
    app.see("Cobro de S/ 100.00 registrado como ingreso nuevo. Lucía Ramos Vega aún te debe S/ 400.00.");
    assert_eq!((only(&app.db()).paid, incomes(&app.db())), (Cents(10_000), 1));

    app.click("Detalle de Lucía Ramos Vega").see("Vencida · faltan S/ 200.00").click("Deshacer").see("Faltan S/ 500.00");
    assert_eq!((only(&app.db()).payments.len(), incomes(&app.db())), (0, 0));
}

#[test]
fn vincula_el_ingreso_que_ya_estaba_y_lo_desvincula() {
    let mut app = App::open(|db| {
        owed(db, "Talleres Norte SAC", &[(0, 50_000)]);
        income(db, 60_000, "PLIN TALLERES NORTE");
        income(db, 7_000, "Bruno Salas");
    });
    open_page(&mut app).click("Registrar cobro de Talleres Norte SAC");
    app.see("¿Es este? Ya está en Caudal, sin vincular").see("se toman S/ 500.00").dont_see("Bruno Salas");
    app.click("¿Llegó con otro nombre? Ver 1 ingreso de esas fechas").see("Bruno Salas");
    app.click("Es este: vincular S/ 600.00").see("y vinculado al ingreso que ya tenías. Talleres Norte SAC ya te pagó todo.");
    app.see("Nadie te debe nada por ahora").see("Cobrados (1)");
    let r = only(&app.db());
    assert_eq!((r.status, r.paid, incomes(&app.db())), (Status::Paid, Cents(50_000), 2));

    app.click("Cobrados (1)").click("Detalle de Talleres Norte SAC").click("Desvincular cobro de S/ 500.00");
    app.see("El ingreso sigue en Movimientos").see("Faltan S/ 500.00");
    assert_eq!((only(&app.db()).payments.len(), incomes(&app.db())), (0, 2));
    app.click("Deshacer").see("Cobrados (1)");
    assert_eq!(only(&app.db()).paid, Cents(50_000));
}

#[test]
fn anota_la_fecha_que_prometieron_y_la_quita() {
    let mut app = App::open(|db| {
        owed(db, "Mario Quiroz", &[(-10, 40_000)]);
    });
    let promised = day(&app.db(), 12);
    open_page(&mut app).see("vencido").click("Detalle de Mario Quiroz").see("Vencida").see("Todavía no registraste cobros");
    app.click("Cambiar fecha prometida de la cuota 1").fill("Nueva fecha prometida", &promised.to_string());
    app.click("Guardar fecha").see("prometido (era").see("Pendiente").dont_see("vencido");
    assert_eq!(only(&app.db()).installments[0].promised_on, Some(promised));
    app.click("Cambiar fecha prometida de la cuota 1").click("Quitar promesa").see("vencido").dont_see("prometido (era");
    assert_eq!(only(&app.db()).installments[0].promised_on, None);
}

#[test]
fn edita_cierra_reabre_y_borra() {
    let mut app = App::open(|db| {
        let r = receivables::create(db, &Input {
            currency: Currency::Usd,
            ..Input::new("Ana Torres Quispe", vec![(day(db, 20), Cents(80_000))])
        })
        .unwrap();
        receivables::add_payment(db, &r.id, Cents(30_000), db.today(), Some("BCP")).unwrap();
    });
    open_page(&mut app).see("Faltan US$ 500.00").click("Detalle de Ana Torres Quispe").click("Editar");
    // Con cobros ya registrados, la moneda no se puede cambiar.
    app.click("S/").click("Guardar").see("No se puede cambiar la moneda: ya tiene cobros registrados");
    app.click("US$").fill("Monto total", "1000").fill("Descripción", "Asesoría").click("Guardar");
    app.see("Faltan US$ 700.00").see("Asesoría");

    app.click("Ya no me van a pagar").see("Dejas de contar lo que falta de Ana Torres Quispe").click("Cerrar");
    app.see("Nadie te debe nada por ahora");
    assert_eq!(only(&app.db()).status, Status::Closed);
    app.click("Cobrados (1)").see("US$ 300.00 de US$ 1,000.00 · cerrado").click("Detalle de Ana Torres Quispe").click("Reabrir");
    app.see("Faltan US$ 700.00");

    app.click("Detalle de Ana Torres Quispe").click("Eliminar").see("Los ingresos que ya cobraste se conservan");
    app.click("Cancelar").see("Ana Torres Quispe").click("Eliminar").click("Eliminar").see("Por cobrar eliminado");
    assert!(receivables::list(&app.db()).unwrap().is_empty());
    assert_eq!(incomes(&app.db()), 1);
}
