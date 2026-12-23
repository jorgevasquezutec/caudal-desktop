//! Pagos a cuenta de 4ta y recibos por honorarios, en la app real. La hora va
//! fija: los mínimos y el cronograma son de 2026.

use caudal_core::dates::{lima_date, lima_noon, parse_date, Period};
use caudal_core::models::{Movement, MovementKind};
use caudal_core::money::Cents;
use caudal_core::services::movements::{self, Filter, NewMovement};
use caudal_core::services::rhe::{self, DraftStatus};
use caudal_core::services::taxes::{self, PaymentSource, TaxPayment};
use caudal_core::services::receivables;
use caudal_core::Db;
use caudal_e2e::App;

const NOW: (&str, &str) = ("CAUDAL_E2E_NOW", "2026-12-10T15:00:00Z");
const RUC: &str = "10123456783";

/// Una fila como queda al copiar la consulta de SUNAT.
fn receipt(day: &str, number: &str, state: &str, client: &str, gross: &str, withheld: &str, net: &str) -> String {
    let (doc, id) = if client.ends_with("LLC") { ("SIN DOCUMENTO", "-") } else { ("RUC", "20111111111") };
    format!("{day}\tRH\t{number}\t{state}\t{doc}\t{id}\t{client}\tA\tNO\tSOLES\t{gross}\t{withheld}\t0.00\t0.00\t0.00\t0.00\t{net}\t0.00")
}

/// Octubre (vencido) y noviembre (por vencer), con uno anulado.
fn two_months() -> String {
    [
        receipt("12/11/2026", "E001-21", "REVERTIDO", "CLIENTE S.A.C.", "500.00", "0.00", "500.00"),
        receipt("05/11/2026", "E001-20", "NO ANULADO", "NUBE EJEMPLO LLC", "8,412.76", "0.00", "8,412.76"),
        receipt("01/11/2026", "E001-19", "NO ANULADO", "CLIENTE S.A.C.", "2,801.50", "224.12", "2,577.38"),
        receipt("10/10/2026", "E001-18", "NO ANULADO", "ESTUDIO NORTE S.A.C.", "9,000.00", "0.00", "9,000.00"),
    ]
    .join("\n")
}

fn paste(app: &mut App, text: &str) {
    app.click("Traer de SUNAT").fill("Lo que copiaste de SUNAT", text).click("Importar");
}

/// La app con los recibos de `two_months` y el RUC, ya en Impuestos.
fn with_receipts(env: &[(&str, &str)]) -> App {
    let mut app = App::open_with(|db| taxes::set_ruc(db, RUC).unwrap(), &[&[NOW], env].concat());
    app.go("impuestos");
    paste(&mut app, &two_months());
    app.see("4 recibos nuevos.").click("Cerrar").see("Mes por mes");
    app
}

fn all(db: &Db) -> Vec<Movement> {
    movements::list(db, &Filter::default()).unwrap()
}

fn paid(db: &Db, month: u32) -> Option<TaxPayment> {
    taxes::summary(db, 2026).unwrap().months[month as usize - 1].paid.clone()
}

#[test]
fn pega_sus_recibos_y_ve_cuanto_y_cuando_paga() {
    let mut app = App::open_with(
        |db| {
            // El pago del cliente del exterior ya había llegado por correo.
            let mut m = NewMovement::income(Cents(841_276));
            m.occurred_at = Some(lima_noon(parse_date("2026-11-10").unwrap()));
            m.counterparty = Some("ABONO DEL EXTERIOR".into());
            movements::create(db, m).unwrap();
        },
        &[NOW],
    );
    app.go("impuestos").see("No hay recibos de 2026 en Caudal").see("Caudal nunca te pide tu Clave SOL").dont_see("Mes por mes");

    app.click("Traer mis recibos").click("Abrir SOL");
    assert!(app.opened().starts_with("https://e-menu.sunat.gob.pe/"));
    app.fill("Lo que copiaste de SUNAT", "hola").click("Importar").see("No ");
    assert!(rhe::list(&app.db(), None).unwrap().is_empty());
    app.fill("Lo que copiaste de SUNAT", &two_months()).click("Importar");
    app.see("4 recibos nuevos.").see("1 se unió a un ingreso que ya tenías.");
    app.see("1 quedó en Por cobrar: aún no vemos su pago.").see("1 es antiguo y no tiene su ingreso: dinos abajo si ya te lo pagaron.");
    // Repetir no duplica.
    app.fill("Lo que copiaste de SUNAT", &two_months()).click("Importar").see("4 recibos que ya estaban.").click("Cerrar");

    // De uno de octubre no se supone nada: lo dice la persona.
    assert_eq!(all(&app.db()).len(), 1);
    app.see("1 recibo antiguo no tiene su ingreso").see("E001-18 · ESTUDIO NORTE S.A.C.");
    app.click("Todavía me los deben").see("1 recibo pasó a Por cobrar").dont_see("1 recibo antiguo");
    app.click("Deshacer").see("1 recibo antiguo no tiene su ingreso");
    app.check("Recibo E001-18", false).check("Recibo E001-18", true).click("Ya me los pagaron");
    app.see("1 ingreso registrado con la fecha de su recibo").dont_see("1 recibo antiguo");

    app.see("Por noviembre te toca pagar S/ 673.02").see("8 % de S/ 11,214.26 cobrados = S/ 897.14, menos S/ 224.12 de retenciones.");
    app.see("Falta tu RUC").dont_see("figura sin pagar");
    app.fill("Tu RUC", "123").click("Guardar RUC").see("El RUC tiene 11 dígitos");
    app.fill("Tu RUC", RUC).click("Guardar RUC").see("vence el 21 dic").see("RUC 10123456783");
    app.see("Octubre figura sin pagar: S/ 720.00, venció el 18 nov.");
    app.see("llevas S/ 20,214.26 cobrados y S/ 224.12 retenidos. Te tocaba pagar a cuenta S/ 1,393.02 y figuran S/ 0.00 pagados");
    app.see("S/ 2,801.50 no tienen un pago registrado");
    app.see("2 recibos · 1 anulado").see("Revertido: no cuenta");
    app.click("Declarar y pagar en SOL");
    assert!(app.opened().starts_with("https://e-menu.sunat.gob.pe/"));

    let db = app.db();
    assert_eq!(taxes::ruc(&db).unwrap().as_deref(), Some(RUC));
    assert_eq!((rhe::list(&db, None).unwrap().len(), all(&db).len()), (4, 2));
    assert_eq!(receivables::list(&db).unwrap()[0].total, Cents(257_738));

    // Cada recibo lleva a su dinero.
    app.click("Ver en Movimientos el ingreso de E001-18").see("ESTUDIO NORTE S.A.C.").dont_see("ABONO DEL EXTERIOR");
    app.go("impuestos").click("Ver en Por cobrar E001-19").see("CLIENTE S.A.C.").dont_see("Mes por mes");
}

#[test]
fn marca_corrige_y_deshace_un_pago() {
    let mut app = with_receipts(&[]);
    app.click("Ya pagué octubre").see("Marcar pago de octubre");
    assert_eq!(app.value("Monto pagado"), "720.00");
    app.fill("Monto pagado", "nada").click("Guardar pago").see("Revisa el monto");
    app.fill("Monto pagado", "720").fill("Fecha de pago", "2026-12-31").click("Guardar pago").see("no puede ser futura");
    assert_eq!(paid(&app.db(), 10), None);
    app.fill("Fecha de pago", "2026-11-18").click("Guardar pago");
    app.see("Pago de octubre marcado").dont_see("Octubre figura sin pagar").see("S/ 720.00 el 18 nov · marcado por ti");
    app.click("Deshacer").see("Octubre figura sin pagar");
    assert_eq!(paid(&app.db(), 10), None);

    app.click("¿Ya pagaste octubre?").click("Guardar pago").click("Corregir el pago de octubre").see("Corregir pago de octubre");
    app.fill("Monto pagado", "700.50").click("Guardar pago").see("S/ 700.50 el 10 dic · marcado por ti");
    app.see("Pagaste S/ 19.50 menos que el estimado").see("figuran S/ 700.50 pagados");
    let saved = paid(&app.db(), 10).unwrap();
    assert_eq!((saved.amount, saved.source), (Cents(70_050), PaymentSource::Manual));
    app.click("Corregir el pago de octubre").click("Quitar: no lo pagué").see("Octubre figura sin pagar");

    // Pagar noviembre no da por pagado octubre.
    app.click("Ya lo pagué").see("Marcar pago de noviembre").click("Guardar pago");
    app.see("S/ 673.02 el 10 dic · marcado por ti").see("Por octubre te toca pagar S/ 720.00 · venció el 18 nov");
    app.click("Ya lo pagué").see("Marcar pago de octubre").click("Guardar pago");

    // El titular también lo deshace.
    app.see("Noviembre pagado el 10 dic · S/ 673.02");
    app.click("Deshacer: aún no lo pagué").see("Por noviembre te toca pagar");
    assert_eq!(paid(&app.db(), 11), None);
}

#[test]
fn trae_los_pagos_de_un_archivo_guardado() {
    let files = tempfile::tempdir().unwrap();
    let page = "<table><tr><th>Per\u{ed}odo</th><th>Formulario</th><th>Nro. Orden</th><th>Fecha de pago</th><th>Tributo</th><th>Importe pagado</th></tr>
        <tr><td>2026-10</td><td>0616</td><td>1000001</td><td>18/11/2026</td><td>3041</td><td>700.00</td></tr></table>";
    // Como la guarda el navegador: en Latin-1.
    std::fs::write(files.path().join("pagos.html"), page.chars().map(|c| c as u8).collect::<Vec<_>>()).unwrap();
    let mut app = with_receipts(&[("CAUDAL_E2E_PICK", files.path().to_str().unwrap())]);
    app.click("Traer de SUNAT").click("Pagos hechos").see("la consulta de tus declaraciones y pagos").click("Elegir archivo");
    app.see("1 pago leído: octubre 2026.").click("Cerrar");
    app.see("S/ 700.00 el 18 nov · verificado en SUNAT").see("Pagaste S/ 20.00 menos que el estimado");
    // Lo que dice SUNAT no se corrige a mano.
    assert_eq!(app.js("return e2e.has('Corregir el pago de octubre')"), false);
    let saved = paid(&app.db(), 10).unwrap();
    assert_eq!((saved.source, saved.reference.as_deref()), (PaymentSource::Sunat, Some("1000001")));
}

#[test]
fn la_suspension_se_agrega_y_se_quita_con_confirmacion() {
    let mut app = with_receipts(&[]);
    app.click("Agregar la fecha de suspensión").click("Guardar").see("Elige la fecha de tu constancia, en 2026");
    app.fill("Fecha de tu constancia", "2026-11-01").click("Guardar").see("Suspensión de 4ta (Form. 1609) desde el 1 nov");
    app.see("Suspendido (Form. 1609)").see("Por octubre te toca pagar");
    assert_eq!(taxes::suspension(&app.db(), 2026).unwrap(), parse_date("2026-11-01"));

    app.click("Quitar suspensión").see("¿Quitar la suspensión?").click("Cancelar").see("desde el 1 nov");
    app.click("Quitar suspensión").click("Quitar").see("¿Pediste la suspensión de 4ta (Form. 1609) para 2026?");
    app.see("Por noviembre te toca pagar");
    assert_eq!(taxes::suspension(&app.db(), 2026).unwrap(), None);
}

#[test]
fn crea_un_recibo_copia_sus_datos_y_lo_marca_emitido() {
    let mut app = App::open_with(|_| {}, &[NOW]);
    app.go("impuestos").click("+ Nuevo recibo").click("Guardar").see("Ingresa un monto válido");
    app.fill("Honorarios", "2,801.50");
    app.see("Retención 8 %: S/ 224.12. Se registra el ingreso por S/ 2,577.38, lo que te depositan.");
    app.click("Guardar").see("Escribe el nombre o la razón social del cliente");
    app.fill("Nombre o razón social", "CLIENTE S.A.C.").click("Guardar").see("Escribe el concepto del recibo");
    app.fill("Concepto del recibo", "DESARROLLO DE SOFTWARE").fill("Número de RUC", "2011").click("Guardar");
    app.see("Documento del cliente inválido");
    assert!(all(&app.db()).is_empty());
    app.fill("Número de RUC", "20111111111").click("Sueldo").click("Guardar").see("Recibo listo para emitir");

    let db = app.db();
    let income = &all(&db)[0];
    assert_eq!((income.kind, income.amount, lima_date(income.occurred_at)), (MovementKind::Income, Cents(257_738), parse_date("2026-12-10").unwrap()));
    let category = income.category_id.clone();
    assert!(category.is_some());

    app.click("Copiar Monto de los honorarios");
    assert_eq!(app.copied(), "2801.50");
    app.click("Copiar todo");
    let copied = app.copied();
    assert!(copied.starts_with("RUC del cliente: 20111111111\nNombre o razón social: CLIENTE S.A.C."), "{copied}");
    app.click("Abrir SOL");
    assert!(app.opened().starts_with("https://e-menu.sunat.gob.pe/"));
    app.fill("Número del recibo", "22").click("Marcar como emitido").see("Número de recibo inválido (ej. E001-22)");
    app.click("Después").see("Por emitir").see("Un recibo que registraste y todavía no existe en SUNAT.");

    app.click("Emitir el recibo de CLIENTE S.A.C.").fill("Número del recibo", "e001-22").click("Marcar como emitido");
    app.see("Recibo E001-22 marcado como emitido.").dont_see("Por emitir");
    let db = app.db();
    assert_eq!(rhe::drafts(&db, Some(DraftStatus::Emitted)).unwrap()[0].serie_numero.as_deref(), Some("E001-22"));
    assert_eq!(all(&db)[0].note.as_deref(), Some("Recibo por honorarios E001-22 · DESARROLLO DE SOFTWARE"));

    // Al traerlo de SUNAT toma ese ingreso, y el cliente queda para el próximo.
    paste(&mut app, &receipt("10/12/2026", "E001-22", "NO ANULADO", "CLIENTE S.A.C.", "2,801.50", "224.12", "2,577.38"));
    app.see("1 se unió a un ingreso que ya tenías.").click("Cerrar");
    assert_eq!(all(&app.db()).len(), 1);

    // Con ese cliente ya no se vuelve a pedir su documento ni la categoría.
    app.click("+ Nuevo recibo").dont_see("Número de RUC");
    assert_eq!(app.value("Cliente"), "20111111111");
    app.fill("Honorarios", "500").see("Retención 8 %: S/ 40.00.").fill("Concepto del recibo", "SOPORTE").click("Guardar").see("Recibo listo");
    let db = app.db();
    let made = all(&db).into_iter().find(|m| m.amount == Cents(46_000)).unwrap();
    assert_eq!((made.counterparty.as_deref(), made.category_id), (Some("CLIENTE S.A.C."), category));
}

#[test]
fn un_recibo_sin_pagar_queda_por_cobrar_y_se_descarta_con_confirmacion() {
    let mut app = App::open_with(|_| {}, &[NOW]);
    app.go("impuestos").click("+ Nuevo recibo").click("Todavía no").fill("Honorarios", "1000");
    app.choose("Documento del cliente", "Sin documento (cliente del exterior)").dont_see("Te retiene el 8 %");
    app.see("Sin retención. Te deben S/ 1,000.00.").fill("¿Cuándo te pagan?", "2027-01-15");
    app.fill("Nombre o razón social", "NUBE EJEMPLO LLC").fill("Concepto del recibo", "SOPORTE").click("Guardar");
    app.see("Guardamos lo que te deben").click("Después");
    let db = app.db();
    let owed = &receivables::list(&db).unwrap()[0];
    assert_eq!((owed.total, owed.next_due_on), (Cents(100_000), parse_date("2027-01-15")));
    assert!(all(&db).is_empty());

    app.click("Descartar el recibo de NUBE EJEMPLO LLC").see("¿Descartar este recibo?").click("Cancelar").see("SOPORTE");
    app.click("Descartar el recibo de NUBE EJEMPLO LLC").click("Descartar").see("Recibo descartado.").dont_see("SOPORTE");
    let db = app.db();
    assert!(rhe::drafts(&db, Some(DraftStatus::Pending)).unwrap().is_empty());
    assert_eq!(receivables::list(&db).unwrap().len(), 1);
}

#[test]
fn sin_los_datos_del_anio_lo_dice_y_no_estima() {
    let mut app = App::open_with(|_| {}, &[("CAUDAL_E2E_NOW", "2027-03-05T15:00:00Z")]);
    app.go("impuestos").see("Falta la UIT de 2027");
    paste(&mut app, &receipt("10/02/2027", "E001-30", "NO ANULADO", "CLIENTE S.A.C.", "9,000.00", "0.00", "9,000.00"));
    app.see("1 recibo nuevo.").click("Cerrar").see("Todavía no tenemos el mínimo de 2027 para calcular febrero").see("Sin mínimo del año");
    // Tampoco afirma que no hay nada que pagar.
    app.see("cobras más del mínimo del año").see("En el año llevas S/ 9,000.00 cobrados y S/ 0.00 retenidos.");
    app.click("Cronogramas de SUNAT");
    assert!(app.opened().contains("sunat.gob.pe/orientacion/cronogramas"));
    let m = &taxes::summary(&app.db(), 2027).unwrap().months[1];
    assert_eq!((m.period, m.gross_pen, m.due_pen), (Period { year: 2027, month: 2 }, Cents(900_000), Cents::ZERO));
    // Con la UIT del año ya se puede: mínimo S/ 4,083, así que toca el 8 %, y vence por días hábiles.
    app.fill("Valor de la UIT de 2027", "5,600").click("Guardar UIT").dont_see("Falta la UIT").see("S/ 720.00");
    app.see("lo calculamos con la UIT de ese año");
    taxes::set_ruc(&app.db(), "10123456780").unwrap();
    assert_eq!(taxes::summary(&app.db(), 2027).unwrap().months[1].due_date, parse_date("2027-03-15"));
    // Los años cerrados sí se consultan.
    app.click("2026").see("No hay recibos de 2026 en Caudal").dont_see("Falta la UIT");
}

#[test]
fn un_anio_cerrado_se_resume_solo_si_se_puede_calcular() {
    let mut app = App::open_with(|_| {}, &[NOW]);
    app.go("impuestos");
    let old = |year: i32, n: &str| receipt(&format!("10/02/{year}"), n, "NO ANULADO", "CLIENTE S.A.C.", "9,000.00", "0.00", "9,000.00");
    paste(&mut app, &[old(2025, "E001-9"), old(2024, "E001-3")].join("\n"));
    app.see("2 recibos nuevos.").click("Cerrar").click("2025").see("En 2025 te tocaba pagar a cuenta S/ 720.00").see("En Caudal figuran S/ 0.00 pagados");
    app.see("En 2025 sumaste S/ 9,000.00 cobrados y S/ 0.00 retenidos. Te tocaba pagar a cuenta S/ 720.00 y figuran S/ 0.00 pagados.");
    app.click("2024").see("En 2024 te tocaba pagar a cuenta S/ 720.00").see("con la UIT de ese año");
}
