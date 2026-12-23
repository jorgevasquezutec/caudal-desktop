//! Los avisos del sistema por un pago a cuenta que está por vencer.

use caudal_core::services::{rhe, taxes};
use caudal_e2e::App;

const RECIBO: &str = "10/11/2026\tRH\tE001-1\tNO ANULADO\tRUC\t20111111111\tACME S.A.C.\tA\tNO\tSOLES\t10,000.00\t0.00\t0.00\t0.00\t0.00\t0.00\t10,000.00\t0.00";

#[test]
fn avisa_una_sola_vez_que_un_pago_a_cuenta_vence() {
    let mut app = App::open_with(
        |db| {
            rhe::import(db, RECIBO).unwrap();
            taxes::set_ruc(db, "10123456783").unwrap();
        },
        &[("CAUDAL_E2E_NOW", "2026-12-17T15:00:00Z")],
    );
    let alert = app.alerted();
    assert!(alert.starts_with("Tu pago a cuenta de noviembre vence en 4 días"), "{alert}");
    assert!(alert.contains("800.00"), "{alert}");

    // Se anota después de mostrarlo: cerrar justo en medio lo repetiría, que es mejor que perderlo.
    app.until("queda anotado que ya avisó", |db| taxes::pending_reminders(db).unwrap().is_empty());

    app.reopen();
    app.see("Resumen");
    std::thread::sleep(std::time::Duration::from_secs(2));
    assert!(!app.data_dir().join("aviso.txt").exists(), "no debe repetir el aviso");
}
