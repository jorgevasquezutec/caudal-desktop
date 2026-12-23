use super::*;
use crate::dates::{from_iso, parse_date};
use crate::models::MovementSource;
use crate::parsers::{AccountBank, AccountStatement, StatementLine};
use crate::services::movements::{Filter, Pick};
use crate::services::statement_import::{self, Separate};
use std::sync::{Arc, Mutex};

fn d(s: &str) -> NaiveDate {
    parse_date(s).unwrap()
}
fn t(s: &str) -> DateTime<Utc> {
    from_iso(s).unwrap()
}
/// Una base cuyo reloj se adelanta a mano.
fn at(start: &str) -> (Db, impl Fn(&str)) {
    let now = Arc::new(Mutex::new(t(start)));
    let clock = now.clone();
    let db = Db::in_memory().unwrap().with_clock(move || *clock.lock().unwrap());
    (db, move |s: &str| *now.lock().unwrap() = t(s))
}
fn bank(db: &Db, name: &str, cents: i64) -> Account {
    let input = Input { provider: Some(name.into()), ..Input::new(name, AccountKind::Bank) };
    create(db, &input, &[(Currency::Pen, Cents(cents))]).unwrap()
}
fn card(db: &Db, name: &str, debt: i64) -> Account {
    let input = Input { provider: Some(name.into()), closing_day: Some(25), due_day: Some(10), ..Input::new(name, AccountKind::Card) };
    create(db, &input, &[(Currency::Pen, Cents(-debt))]).unwrap()
}
fn moved(db: &Db, provider: Option<&str>, who: &str, cents: i64, at: DateTime<Utc>, source: MovementSource) -> Movement {
    let kind = if cents > 0 { MovementKind::Income } else { MovementKind::Expense };
    movements::create(db, NewMovement {
        provider: provider.map(Into::into),
        counterparty: Some(who.into()),
        occurred_at: Some(at),
        source,
        ..NewMovement::new(kind, Cents(cents.abs()))
    })
    .unwrap()
}
fn balance(db: &Db, a: &Account) -> i64 {
    standings(db, a).unwrap()[0].balance.0
}

#[test]
fn el_saldo_sigue_lo_que_llega_de_ese_banco() {
    let (db, set) = at("2026-03-10T15:00:00.000Z");
    // Lo de antes de anotar el saldo ya está dentro de él.
    moved(&db, Some("BCP"), "Tienda", -5_000, t("2026-03-09T15:00:00.000Z"), MovementSource::Email);
    let bcp = bank(&db, "BCP", 100_000);
    assert_eq!(movements::list(&db, &Filter::default()).unwrap()[0].account_id.as_ref(), Some(&bcp.id), "adopta lo que ya había");
    assert_eq!(balance(&db, &bcp), 100_000);
    set("2026-03-11T15:00:00.000Z");
    moved(&db, Some("BCP"), "Tienda", -5_000, db.now(), MovementSource::Email);
    moved(&db, Some("Interbank"), "Otro banco", -900, db.now(), MovementSource::Email);
    moved(&db, Some("BCP"), "Cliente", 20_000, db.now(), MovementSource::Email);
    assert_eq!(balance(&db, &bcp), 115_000);
    let only = Filter { account: Some(Pick::Is(bcp.id.clone())), ..Default::default() };
    assert_eq!(movements::count(&db, &only).unwrap(), 3);
    delete(&db, &bcp.id).unwrap();
    assert_eq!(movements::count(&db, &Filter { account: Some(Pick::None), ..Default::default() }).unwrap(), 4);
}

#[test]
fn lo_anotado_a_mano_el_mismo_dia_se_ordena_por_cuando_se_anoto() {
    let (db, set) = at("2026-03-10T14:00:00.000Z");
    let noon = lima_noon(d("2026-03-10"));
    // Se anotó antes que el saldo: ya estaba descontado, aunque su hora sea el mediodía.
    moved(&db, Some("Efectivo"), "Desayuno", -1_000, noon, MovementSource::Manual);
    set("2026-03-10T14:30:00.000Z");
    let input = Input { provider: Some("Efectivo".into()), ..Input::new("Efectivo", AccountKind::Cash) };
    let cash = create(&db, &input, &[(Currency::Pen, Cents(10_000))]).unwrap();
    assert_eq!(balance(&db, &cash), 10_000);
    set("2026-03-10T23:00:00.000Z");
    moved(&db, Some("Efectivo"), "Cena", -3_000, noon, MovementSource::Manual);
    assert_eq!(balance(&db, &cash), 7_000);
}

#[test]
fn pagar_la_tarjeta_baja_la_cuenta_y_la_deuda_sin_ser_gasto() {
    let (db, set) = at("2026-03-10T15:00:00.000Z");
    let (bcp, io) = (bank(&db, "BCP", 100_000), card(&db, "iO", 30_000));
    set("2026-03-11T15:00:00.000Z");
    let paid = moved(&db, Some("BCP"), "Pago Tarjeta iO (IO*PAGO)", -30_000, db.now(), MovementSource::Email);
    assert_eq!((paid.excluded, paid.to_account_id.as_ref()), (true, Some(&io.id)), "reconoce qué tarjeta es");
    assert_eq!((balance(&db, &bcp), standings(&db, &io).unwrap()[0].balance.0), (70_000, 0));
    // Volver a contarlo le quita el destino.
    movements::update(&db, &paid.id, Patch { excluded: Some(false), ..Default::default() }).unwrap();
    assert_eq!(standings(&db, &io).unwrap()[0].balance.0, -30_000);
}

#[test]
fn un_pase_entre_cuentas_no_cambia_el_total() {
    let (db, set) = at("2026-03-10T15:00:00.000Z");
    let (bcp, cash) = (bank(&db, "BCP", 100_000), create(&db, &Input::new("Efectivo", AccountKind::Cash), &[(Currency::Pen, Cents(0))]).unwrap());
    set("2026-03-11T15:00:00.000Z");
    let t = Transfer { from: bcp.id.clone(), to: cash.id.clone(), currency: Currency::Pen, amount: Cents(20_000), at: db.now() };
    let m = transfer(&db, &t).unwrap();
    assert_eq!((m.excluded_reason, m.counterparty.as_deref()), (Some(ExclusionReason::OwnTransfer), Some("Pase a Efectivo")));
    assert_eq!((balance(&db, &bcp), balance(&db, &cash)), (80_000, 20_000));
    let all: Vec<_> = list(&db).unwrap().iter().flat_map(|a| standings(&db, a).unwrap()).collect();
    assert_eq!(totals(&db, &all).unwrap().net_pen, Some(Cents(100_000)));
    assert!(transfer(&db, &Transfer { to: bcp.id.clone(), ..t }).is_err());
}

fn january(lines: &[(&str, &str, i64)], opening: i64) -> AccountStatement {
    AccountStatement {
        bank: AccountBank::Bcp,
        account: "191-00000000-0-07".into(),
        currency: Currency::Pen,
        period_start: d("2026-01-01"),
        period_end: d("2026-01-31"),
        balance: Some((Cents(opening), Cents(opening + lines.iter().map(|l| l.2).sum::<i64>()))),
        table: false,
        account_id: None,
        lines: lines.iter().map(|(day, what, c)| StatementLine { date: d(day), description: (*what).into(), amount: Cents(*c) }).collect(),
    }
}

#[test]
fn un_estado_crea_la_cuenta_y_deja_todo_cuadrado() {
    let (db, set) = at("2026-02-05T15:00:00.000Z");
    // Llegó por correo el 31 y el banco lo pasó con esa fecha; otro no sale en el estado.
    moved(&db, Some("BCP"), "Tambo", -2_000, t("2026-01-30T20:00:00.000Z"), MovementSource::Email);
    let s = january(&[("2026-01-31", "TAMBO LIMA", -2_000), ("2026-01-15", "ABON PLIN-ANA", 9_000), ("2026-01-31", "ITF 0.005%", -5), ("2026-01-31", "MANT. CUENTA ENE26", -700)], 50_000);
    let r = statement_import::preview(&db, &s, &Separate::new()).unwrap();
    assert_eq!((r.fees, r.fee_total, r.closing, r.balance_known), (2, Cents(705), Some(Cents(56_295)), false));
    assert!(list(&db).unwrap().is_empty(), "mirar no escribe");
    statement_import::import(&db, &s, &Separate::new()).unwrap();
    let account = list(&db).unwrap().remove(0);
    assert_eq!((account.name.as_str(), account.ending().as_deref()), ("BCP", Some("··0007")));
    assert_eq!(balance(&db, &account), 56_295);
    let h = history(&db, &account.id).unwrap();
    assert_eq!(h.iter().map(|c| c.gap).collect::<Vec<_>>(), [Some(Cents::ZERO), None]);

    // Otra vez: ni un movimiento más, y el saldo ya se conoce.
    let n = movements::count(&db, &Filter::default()).unwrap();
    assert!(statement_import::import(&db, &s, &Separate::new()).unwrap().balance_known);
    assert_eq!(movements::count(&db, &Filter::default()).unwrap(), n);

    // Algo de enero que el banco no conoce: se ve que no cuadra, y cuánto.
    moved(&db, Some("BCP"), "Repetido", -1_500, t("2026-01-20T20:00:00.000Z"), MovementSource::Email);
    let gap = history(&db, &account.id).unwrap().remove(0);
    assert_eq!((gap.gap, balance(&db, &account)), (Some(Cents(1_500)), 56_295), "el saldo de hoy sigue siendo el del banco");
    settle_gap(&db, &account.id, &gap).unwrap();
    assert_eq!(history(&db, &account.id).unwrap()[0].gap, Some(Cents::ZERO));

    set("2026-02-06T15:00:00.000Z");
    check(&db, &account.id, Currency::Pen, db.now(), Cents(50_000), BalanceSource::Manual).unwrap();
    assert_eq!((balance(&db, &account), history(&db, &account.id).unwrap()[0].gap), (50_000, Some(Cents(-6_295))));
}

#[test]
fn la_llegada_de_un_pase_no_suma_dos_veces() {
    let (db, _) = at("2026-02-05T15:00:00.000Z");
    let input = Input { provider: Some("BCP".into()), number: Some("0007".into()), ..Input::new("Sueldo", AccountKind::Bank) };
    let bcp = create(&db, &input, &[]).unwrap();
    let ibk = create(&db, &Input { provider: Some("Interbank".into()), ..Input::new("Interbank", AccountKind::Bank) }, &[]).unwrap();
    transfer(&db, &Transfer {
        from: ibk.id, to: bcp.id.clone(), currency: Currency::Pen, amount: Cents(4_000), at: t("2026-01-10T15:00:00.000Z"),
    }).unwrap();
    statement_import::import(&db, &january(&[("2026-01-10", "TRANSF WEB/APP", 4_000)], 0), &Separate::new()).unwrap();
    assert_eq!(list(&db).unwrap().len(), 2, "la reconoce por los últimos números");
    assert_eq!(history(&db, &bcp.id).unwrap()[0].gap, Some(Cents::ZERO));
}

#[test]
fn la_tarjeta_dice_cuanto_y_cuando_pagar() {
    let (db, set) = at("2026-03-01T15:00:00.000Z");
    let io = card(&db, "iO", 0);
    set("2026-03-10T15:00:00.000Z");
    moved(&db, Some("iO"), "Zapatos", -10_000, db.now(), MovementSource::Email);
    let tv = moved(&db, Some("iO"), "Televisor", -120_000, db.now(), MovementSource::Email);
    movements::update(&db, &tv.id, Patch { installments: Some(Some(12)), ..Default::default() }).unwrap();
    // Cierra el 25: ese día el ciclo sigue abierto.
    set("2026-03-25T15:00:00.000Z");
    let b = |db: &Db| standings(db, &io).unwrap()[0].bill.clone().unwrap();
    assert_eq!((b(&db).closes_on, b(&db).running), (d("2026-03-25"), Cents(20_000)));
    set("2026-03-28T15:00:00.000Z");
    moved(&db, Some("iO"), "Cine", -3_000, db.now(), MovementSource::Email);
    let bill = b(&db);
    assert_eq!((bill.closed_on, bill.due_on, bill.amount), (d("2026-03-25"), d("2026-04-10"), Cents(20_000)));
    assert_eq!((bill.closes_on, bill.running), (d("2026-04-25"), Cents(13_000)), "la segunda cuota y el cine");
    assert_eq!(standings(&db, &io).unwrap()[0].balance, Cents(-133_000));
    assert!(dues(&db, 7).unwrap().is_empty());

    set("2026-04-05T15:00:00.000Z");
    let bcp = bank(&db, "BCP", 100_000);
    transfer(&db, &Transfer { from: bcp.id, to: io.id.clone(), currency: Currency::Pen, amount: Cents(15_000), at: db.now() }).unwrap();
    assert_eq!(dues(&db, 7).unwrap()[0].2.amount, Cents(5_000), "falta una parte");
}

#[test]
fn una_tarjeta_que_empieza_con_deuda_sabe_que_parte_toca_pagar() {
    let (db, _) = at("2026-03-28T15:00:00.000Z");
    moved(&db, Some("iO"), "Después del cierre", -4_000, t("2026-03-27T15:00:00.000Z"), MovementSource::Email);
    let io = card(&db, "iO", 30_000);
    assert_eq!(standings(&db, &io).unwrap()[0].bill.as_ref().unwrap().amount, Cents(26_000));
}

#[test]
fn ante_la_duda_no_elige_cuenta() {
    let (db, _) = at("2026-03-10T15:00:00.000Z");
    bank(&db, "Interbank", 0);
    let m = moved(&db, Some("Interbank"), "Tienda", -1_000, db.now(), MovementSource::Email);
    assert!(m.account_id.is_some(), "con una sola no hay duda");
    let input = Input { provider: Some("Interbank".into()), ..Input::new("Visa Interbank", AccountKind::Card) };
    let visa = create(&db, &input, &[]).unwrap();
    // El aviso de consumo no dice si fue débito o crédito.
    let m = moved(&db, Some("Interbank"), "Otra tienda", -1_000, db.now(), MovementSource::Email);
    assert_eq!(m.account_id, None);
    let m = movements::update(&db, &m.id, Patch { account_id: Some(Some(visa.id.clone())), ..Default::default() }).unwrap();
    assert_eq!(m.account_id, Some(visa.id));
}

#[test]
fn valida_lo_que_se_escribe() {
    let (db, _) = at("2026-03-10T15:00:00.000Z");
    let bcp = bank(&db, "BCP", 0);
    let fails = |i: Input| create(&db, &i, &[]).unwrap_err().to_string();
    assert!(fails(Input::new("bcp", AccountKind::Cash)).contains("Ya tienes una cuenta"));
    assert!(fails(Input { currency: None, ..Input::new("Dos", AccountKind::Bank) }).contains("una por cada moneda"));
    assert!(fails(Input { closing_day: Some(5), ..Input::new("Visa", AccountKind::Card) }).contains("el de pago"));
    assert!(check(&db, &bcp.id, Currency::Usd, db.now(), Cents(1), BalanceSource::Manual).is_err());
    assert!(check(&db, &bcp.id, Currency::Pen, t("2026-03-11T15:00:00.000Z"), Cents(1), BalanceSource::Manual).is_err());
    assert!(forget(&db, &bcp.id, Currency::Pen, db.now()).is_err(), "no se queda sin saldo");
    assert_eq!(find(&db, "bcp").unwrap().id, bcp.id);
}

#[test]
fn los_dolares_de_la_tarjeta_van_aparte() {
    let (db, set) = at("2026-03-10T15:00:00.000Z");
    let io = card(&db, "iO", 10_000);
    assert_eq!(standings(&db, &io).unwrap().len(), 1);
    set("2026-03-11T15:00:00.000Z");
    movements::create(&db, NewMovement {
        currency: Currency::Usd, provider: Some("iO".into()), ..NewMovement::expense(Cents(2_000))
    }).unwrap();
    let s = standings(&db, &io).unwrap();
    assert_eq!(s.iter().map(|s| (s.currency, s.balance.0)).collect::<Vec<_>>(), [(Currency::Pen, -10_000), (Currency::Usd, -2_000)]);
    assert_eq!(totals(&db, &s).unwrap().net_pen, None, "sin tasa no inventa el total");
}
