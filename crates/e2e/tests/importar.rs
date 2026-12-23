//! Venir de la versión web: el comando y lo que se ve después en la app.

use caudal_core::services::categories;
use caudal_e2e::{binary, App};
use std::path::Path;
use std::process::{Command, Output};

const RESPALDO: &str = "\
COPY public.users (id, email) FROM stdin;
u1\tana@example.com
u2\tluis@example.com
\\.
COPY public.categories (id, user_id, name, kind, created_at) FROM stdin;
c1\t\\N\tComida\texpense\t2026-01-01 00:00:00+00
\\.
COPY public.gmail_connections (id, user_id, email, created_at) FROM stdin;
g1\tu1\tana@example.com\t2026-01-01 00:00:00+00
\\.
COPY public.movements (id, user_id, kind, amount, currency, source, provider, counterparty, category_id, occurred_at, created_at) FROM stdin;
m1\tu1\texpense\t25.50\tPEN\temail\tBCP\tBodega Norte\tc1\t2026-12-02 15:00:00+00\t2026-12-02 15:01:00+00
m2\tu2\texpense\t99.00\tPEN\tmanual\t\\N\tNo es de Ana\t\\N\t2026-12-02 15:00:00+00\t2026-12-02 15:01:00+00
\\.
";

fn import(data_dir: &Path, args: &[&str]) -> Output {
    let dump = data_dir.join("respaldo.sql");
    std::fs::write(&dump, RESPALDO).unwrap();
    Command::new(binary()).env("CAUDAL_DATA_DIR", data_dir).arg("importar-web").arg(dump).args(args).output().unwrap()
}

#[test]
fn trae_las_cuentas_de_la_version_web() {
    let mut app = App::open_with(|_| {}, &[("CAUDAL_E2E_NOW", "2026-12-10T15:00:00Z")]);
    app.see("Resumen");

    let two = import(app.data_dir(), &[]);
    assert!(!two.status.success());
    assert!(String::from_utf8_lossy(&two.stderr).contains("--correo"));

    let done = import(app.data_dir(), &["--correo", "ana@example.com"]);
    let said = String::from_utf8_lossy(&done.stdout).into_owned();
    assert!(done.status.success(), "{}", String::from_utf8_lossy(&done.stderr));
    assert!(said.contains("1 movimientos") && said.contains("volver a conectar en Ajustes: ana@example.com"), "{said}");

    // La ventana abierta se entera sola.
    app.go("movimientos").see("Bodega Norte").see("25.50").dont_see("No es de Ana");
    app.go("conexiones").see("ana@example.com").see("Vuelve a conectarlo");
    assert_eq!(categories::list(&app.db()).unwrap().len(), 1);

    let again = import(app.data_dir(), &["--correo", "ana@example.com"]);
    assert!(String::from_utf8_lossy(&again.stderr).contains("ya tiene movimientos"));
}
