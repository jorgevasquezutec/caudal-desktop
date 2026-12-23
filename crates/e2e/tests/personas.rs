//! A quién le envía dinero y quién se lo envía, con los nombres que cada banco escribe distinto.

use caudal_core::dates::lima_noon;
use caudal_core::models::MovementKind;
use caudal_core::money::Cents;
use caudal_core::services::movements::{self, NewMovement};
use caudal_core::services::people;
use caudal_core::Db;
use caudal_e2e::App;
use chrono::Days;

fn movement(db: &Db, days_ago: u64, cents: i64, who: &str, kind: MovementKind) {
    let mut m = NewMovement::new(kind, Cents(cents));
    m.counterparty = Some(who.into());
    m.occurred_at = Some(lima_noon(db.today() - Days::new(days_ago)));
    movements::create(db, m).unwrap();
}
fn sent(db: &Db) -> Vec<(String, i64)> {
    let (from, to) = (db.today() - Days::new(6), db.today());
    people::report(db, from, to).unwrap().sent.into_iter().map(|p| (p.name, p.total_pen.0)).collect()
}
/// Con los últimos 7 días, el reporte no depende del día en que corra la prueba.
fn open_page(app: &mut App) -> &mut App {
    app.go("movimientos").click("Personas").see("A quién le envías dinero y quién te lo envía");
    app.click("Fechas").click("Últimos 7 días").see("En los últimos 7 días")
}

#[test]
fn sin_transferencias_lo_dice() {
    let mut app = App::open(|_| {});
    open_page(&mut app).see("En los últimos 7 días no hay transferencias con personas.");
    app.see("No enviaste dinero a nadie en este periodo.").see("Nadie te envió dinero en este periodo.");
}

#[test]
fn junta_y_separa_nombres_y_lo_deshace() {
    let mut app = App::open(|db| {
        movement(db, 0, 20_000, "YAPE LUCIA RAMOS VEGA", MovementKind::Expense);
        movement(db, 1, 5_000, "PLIN LUCIA RAMOS", MovementKind::Expense);
        movement(db, 1, 3_000, "PLIN LUCHITA", MovementKind::Expense);
        movement(db, 1, 90_000, "Talleres Norte SAC", MovementKind::Income);
    });
    open_page(&mut app).see("le enviaste S/ 280.00 a 2 personas; te enviaron S/ 900.00.");
    app.see("También como LUCIA RAMOS").see("2 transferencias").click("Lucia Ramos Vega");
    app.click("No es la misma persona: LUCIA RAMOS").see("Separaste «LUCIA RAMOS» de Lucia Ramos Vega.").see("a 3 personas");
    assert_eq!(sent(&app.db()).len(), 3);
    app.click("Deshacer").see("a 2 personas");

    app.click("Juntar con…").fill("Buscar persona", "nadie así").see("Nada con «nadie así».");
    app.fill("Buscar persona", "luchi").click("Luchita").see("con Luchita.").see("a 1 persona;");
    assert_eq!(sent(&app.db()).iter().map(|p| p.1).collect::<Vec<_>>(), [28_000]);
    app.click("Deshacer").see("a 2 personas");
}

#[test]
fn busca_por_cualquiera_de_sus_nombres_y_abre_sus_movimientos() {
    let mut app = App::open(|db| {
        movement(db, 0, 20_000, "YAPE LUCIA RAMOS VEGA", MovementKind::Expense);
        movement(db, 1, 5_000, "PLIN RAMOS VEGA", MovementKind::Expense);
        movement(db, 1, 3_000, "PLIN HUGO LEON PRADO", MovementKind::Expense);
        movement(db, 1, 7_000, "Hugo León Prado", MovementKind::Income);
    });
    open_page(&mut app).fill("Buscar por nombre", "león").see("Hugo").dont_see("Lucia Ramos Vega");
    app.fill("Buscar por nombre", "zzz").see("Nadie con «zzz» aquí.").fill("Buscar por nombre", "");
    app.click("Ver movimientos de Lucia Ramos Vega").see("YAPE LUCIA RAMOS VEGA").dont_see("HUGO LEON");
    // Llega con el mismo rango y solo los gastos.
    app.see("Últimos 7 días").see("Gastos");
}

#[test]
fn con_muchos_muestra_los_diez_primeros() {
    let names = ["ROSA", "CARMEN", "ELENA", "SOFIA", "BRUNO", "MARIO", "HUGO", "DIEGO", "JULIA", "PABLO", "INES", "OSCAR"];
    let mut app = App::open(move |db| {
        for (i, name) in names.iter().enumerate() {
            movement(db, 1, 10_000 - i as i64 * 100, &format!("PLIN {name} EJEMPLO{i}"), MovementKind::Expense);
        }
    });
    open_page(&mut app).see("a 12 personas").see("Pablo").dont_see("Oscar").click("Ver todos (12)").see("Oscar");
    app.click("Ver solo los primeros 10").dont_see("Oscar");
}
