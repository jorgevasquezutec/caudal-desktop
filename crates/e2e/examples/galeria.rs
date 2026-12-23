//! Una captura de cada pantalla con datos inventados:
//! `cargo run -p caudal-e2e --example galeria -- carpeta`

use caudal_core::dates::lima_noon;
use caudal_core::models::{MovementKind, MovementSource};
use caudal_core::money::{Cents, Percent};
use caudal_core::services::allocations::{self, Allocation};
use caudal_core::services::movements::{self, NewMovement};
use caudal_core::services::{receivables, rhe, taxes};
use caudal_core::Db;
use caudal_e2e::{demo, demo_documents, App};
use chrono::{Datelike, Days};
use std::path::PathBuf;
use std::time::Duration;

fn seed(db: &Db) {
    demo(db);
    demo_documents(db);
    let today = db.today();
    let add = |kind, days, cents, who: &str| {
        let mut m = NewMovement::new(kind, Cents(cents));
        m.counterparty = Some(who.into());
        m.provider = Some("Yape".into());
        m.occurred_at = Some(lima_noon(today - Days::new(days)));
        movements::create(db, m).unwrap();
    };
    for (days, cents, who) in [(2, 5_000, "Yape a Ana Torres"), (9, 12_000, "Yape a Ana Torres"), (4, 3_500, "Yape a Luis Rojas")] {
        add(MovementKind::Expense, days, cents, who);
    }
    add(MovementKind::Income, 6, 8_000, "Carla Medina");
    // Anotado a mano y avisado por el banco.
    add(MovementKind::Expense, 3, 150_000, "Alquiler");
    let doc = caudal_core::db::new_id();
    db.conn
        .execute(
            "insert into documents (id, source, external_id, content_type, received_at, status, created_at)
             values (?1, 'email', ?1, 'text/html', ?2, 'done', ?2)",
            [&doc, &db.now_iso()],
        )
        .unwrap();
    movements::create(db, NewMovement {
        counterparty: Some("JUAN PEREZ".into()),
        provider: Some("BCP".into()),
        source: MovementSource::Email,
        occurred_at: Some(lima_noon(today - Days::new(2))),
        document: Some((doc, 0)),
        ..NewMovement::expense(Cents(150_000))
    })
    .unwrap();

    let first = caudal_core::dates::Period { year: today.year(), month: 1 };
    allocations::create(db, &Allocation { percent: Percent(1_000), ..Allocation::draft("Ahorro", first) }).unwrap();
    let rows = vec![(today + Days::new(6), Cents(150_000)), (today + Days::new(36), Cents(150_000))];
    receivables::create(db, &receivables::Input::new("Talleres Norte SAC", rows)).unwrap();
    receivables::create(db, &receivables::Input::new("Carla Medina", vec![(today - Days::new(3), Cents(20_000))])).unwrap();

    let year = today.year();
    let receipts: Vec<String> = [("05/02", "E001-1", "4,200.00"), ("07/05", "E001-2", "5,000.00"), ("03/11", "E001-3", "6,500.00")]
        .iter()
        .map(|(day, number, gross)| {
            format!("{day}/{year}\tRH\t{number}\tNO ANULADO\tRUC\t20111111111\tEMPRESA EJEMPLO SAC\tA\tNO\tSOLES\t{gross}\t0.00\t0.00\t0.00\t0.00\t0.00\t{gross}\t0.00")
        })
        .collect();
    rhe::import(db, &receipts.join("\n")).unwrap();
    taxes::set_ruc(db, "10123456783").unwrap();
}

fn main() {
    let dir: PathBuf = std::env::args().nth(1).unwrap_or_else(|| "capturas".into()).into();
    std::fs::create_dir_all(&dir).unwrap();
    let mut app = App::open(seed);
    let shot = |app: &mut App, name: &str| {
        std::thread::sleep(Duration::from_millis(900));
        app.screenshot(&dir.join(format!("{name}.png")));
    };
    for section in ["resumen", "movimientos", "apartados", "impuestos", "conexiones", "reglas", "recurrentes", "asistente", "ajustes"] {
        app.go(section);
        shot(&mut app, section);
    }
    for (tab, name) in [("Por revisar", "por-revisar"), ("Por cobrar", "por-cobrar"), ("Personas", "personas")] {
        app.go("movimientos").click(tab);
        shot(&mut app, name);
    }
    app.go("impuestos").click("Deducción 3 UIT");
    shot(&mut app, "deducciones");
    app.go("movimientos").see("CAFE DEL PARQUE");
    app.js("document.querySelector('tr[id^=\"fila-\"]').click()");
    shot(&mut app, "detalle");

    // La base quedó en 0 bytes y hay una copia.
    let base = app.data_dir().join("caudal.db");
    let backups = app.data_dir().join("respaldos");
    std::fs::create_dir_all(&backups).unwrap();
    app.db().backup_to(&backups.join("caudal-ayer.db")).unwrap();
    app.close();
    for end in ["-wal", "-shm"] {
        let _ = std::fs::remove_file(base.with_file_name(format!("caudal.db{end}")));
    }
    std::fs::write(&base, "").unwrap();
    app.reopen();
    app.see("No encuentro tus datos");
    shot(&mut app, "sin-datos");
}
