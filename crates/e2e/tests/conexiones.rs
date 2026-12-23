//! Por dónde entran los movimientos: agente, archivos y correo.

use caudal_core::dates::{lima_noon, parse_date};
use caudal_core::models::ExclusionReason;
use caudal_core::money::Cents;
use caudal_core::services::documents::{self, DocumentStatus};
use caudal_core::services::movements::{self, Filter, NewMovement};
use caudal_core::services::{mailboxes, proposals, rules};
use caudal_core::Db;
use caudal_e2e::mail::{answer_consent, FakeGmail, EMAIL};
use caudal_e2e::{demo, demo_documents, pdf, App};
use std::path::Path;

const FAKE: &str = env!("CARGO_BIN_EXE_agente-falso");
const BCP: &str = "BCP Notificaciones <notificaciones@notificacionesbcp.com.pe>";
const PURCHASE: &str = "Realizaste un consumo con tu Tarjeta de Débito BCP - Servicio de Notificaciones BCP";
const PURCHASE_BODY: &str = include_str!("../../core/tests/fixtures/bcp-debito-antiguo-email.txt");

/// Estado de ahorros inventado, tal como lo ordena el banco.
const STATEMENT: &str = "\
                                                    ESTADO DE CUENTA
                                                 AHORRO SUELDO SOLES
                                                          100-1234567890
                   DEL 31 DE DICIEMBRE DEL 2025 AL 30 DE ENERO DEL 2026
Torres Condor Ana
Fecha                      Concepto      Ingresos    Gastos      Saldo Contable
EMPEZASTE ENERO CON                                                 100.00
05/01/2026   TRANSF WEB/APP               +14.00                      114.00
05/01/2026   Panaderia Sol                           -50.00          64.00
06/01/2026   Ferreteria Luna                         -60.00           4.00
SALDO CONTABLE AL 30/01              +14.00    -110.00       4.00
Conoce los beneficios de tu Cuenta Sueldo en Interbank APP.";

fn total(db: &Db) -> usize {
    movements::count(db, &Filter::default()).unwrap()
}
fn named(db: &Db, name: &str) -> Vec<caudal_core::models::Movement> {
    movements::list(db, &Filter { query: Some(name.into()), ..Default::default() }).unwrap()
}

#[test]
fn el_agente_propone_y_la_persona_decide() {
    let mut app = App::open_with(|db| { demo_documents(db); }, &[("CAUDAL_CLAUDE", FAKE)]);
    app.go("conexiones").see("Solo por hoy: 40 % de descuento");
    app.click("Leer Recibo de tu viaje").see("Total cobrado: S/ 23.50").click("Cerrar");
    app.click("Interpretar 3 documentos").see("Por aprobar (2)").see("Claude Code: Lo dice el documento");
    app.dont_see("Solo por hoy").dont_see("9999");
    assert_eq!(total(&app.db()), 0, "nada entra sin aprobarse");

    // Se corrige una y queda guardada ya corregida.
    app.click("Corregir Confirmación de tu pedido 1042");
    app.fill("Monto", "cero").click("Guardar y aprobar").see("Escribe un monto mayor que cero");
    app.fill("Monto", "119.90").fill("Comercio", "Tienda Los Andes").click("Guardar y aprobar").see("Movimiento agregado");
    app.see("Por aprobar (1)").click("Rechazar Recibo de tu viaje").dont_see("Por aprobar");

    let db = app.db();
    let saved = named(&db, "Tienda Los Andes");
    assert_eq!((saved.len(), total(&db)), (1, 1));
    assert_eq!(saved[0].amount.to_string(), "119.90");
    assert_eq!(documents::count(&db, DocumentStatus::NeedsAgent).unwrap(), 0);
}

#[test]
fn aprobar_todo_de_una_vez() {
    let mut app = App::open_with(|db| { demo_documents(db); }, &[("CAUDAL_CLAUDE", FAKE)]);
    app.go("conexiones").click("Interpretar 3 documentos").click("Aprobar las 2").see("2 propuestas aprobadas");
    assert_eq!(total(&app.db()), 2);
}

#[test]
fn propone_categorias_y_una_regla() {
    let mut app = App::open_with(demo, &[("CAUDAL_CLAUDE", FAKE)]);
    app.go("conexiones").click("Proponer");
    app.see("LIBRERIA EL FARO → Entretenimiento").see("«libreria» → Entretenimiento").click("Aprobar las 2");
    app.see("2 propuestas aprobadas");
    let db = app.db();
    assert!(named(&db, "LIBRERIA")[0].category_id.is_some());
    assert_eq!(rules::list(&db).unwrap().len(), 1);
}

#[test]
fn sin_agente_se_puede_leer_descartar_y_no_volver_a_ver() {
    let mut app = App::open(|db| { demo_documents(db); });
    app.go("conexiones").see("hace falta un agente");
    app.click("Descartar Recibo de tu viaje").dont_see("Recibo de tu viaje").click("Deshacer").see("Recibo de tu viaje");
    app.click("No volver a mostrar correos como Solo por hoy");
    app.fill("El asunto contiene", "por").click("No mostrar más").see("al menos 4 letras");
    app.fill("El asunto contiene", "solo por hoy").click("No mostrar más").see("se quitó 1 correo");
    app.dont_see("40 % de descuento").see("De tienda.example, con «solo por hoy»");
    app.click("Volver a mostrar «solo por hoy»").dont_see("Correos que no se muestran");
}

fn files(list: &[(&str, &[u8])]) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    for (name, bytes) in list {
        std::fs::write(dir.path().join(name), bytes).unwrap();
    }
    dir
}
fn open_with_files(dir: &Path, extra: &[(&str, &str)]) -> App {
    let mut env = vec![("CAUDAL_E2E_PICK", dir.to_str().unwrap())];
    env.extend(extra);
    let mut app = App::open_with(|_| (), &env);
    app.go("conexiones");
    app
}

#[test]
fn un_estado_de_ahorros_se_revisa_antes_de_agregarlo() {
    let dir = files(&[("enero.pdf", &pdf::with_text(STATEMENT))]);
    let mut app = open_with_files(dir.path(), &[]);
    app.click("Elegir archivos").see("Interbank 100-1234567890").see("Faltan 3: S/ 110.00 en gastos y S/ 0.00 en ingresos");
    app.see("1 se agrega sin contabilizar");
    assert_eq!(total(&app.db()), 0);
    app.click("Ver lo que falta").see("Panaderia Sol").click("Agregar a Caudal").see("Se agregaron 3 movimientos");
    assert_eq!(named(&app.db(), "Ferreteria")[0].amount.to_string(), "60.00");
    // La segunda vez no duplica.
    app.click("Elegir archivos").see("Todo lo de este estado ya está en Caudal");
    assert_eq!(total(&app.db()), 3);
    // La cuenta se crea sola, con el saldo que imprime el banco.
    app.go("cuentas").see("Interbank ··7890").see("de tu estado de cuenta").dont_see("por explicar");
}

#[test]
fn lo_que_coincide_solo_en_el_monto_se_puede_separar() {
    let dir = files(&[("enero.pdf", &pdf::with_text(STATEMENT))]);
    let mut app = open_with_files(dir.path(), &[]);
    app.click("Elegir archivos").see("Faltan 3");
    let noted = NewMovement {
        counterparty: Some("TAXI AL CENTRO".into()),
        occurred_at: Some(lima_noon(parse_date("2026-01-06").unwrap())),
        ..NewMovement::expense(Cents(6_000))
    };
    movements::create(&app.db(), noted).unwrap();

    app.click("Elegir archivos").see("1 coincide en monto y fecha, pero con otro nombre").see("En Caudal:").see("TAXI AL CENTRO");
    app.see("S/ 60.00").see("Faltan 2").check("«Ferreteria Luna» es otro pago", true).see("Faltan 3").click("Agregar a Caudal");
    app.see("Se agregaron 3 movimientos");
    assert_eq!(total(&app.db()), 4);
}

#[test]
fn varios_estados_se_ordenan_y_se_agregan_de_una_vez() {
    let february = STATEMENT
        .replace("DEL 31 DE DICIEMBRE DEL 2025 AL 30 DE ENERO DEL 2026", "DEL 31 DE ENERO DEL 2026 AL 27 DE FEBRERO DEL 2026")
        .replace("EMPEZASTE ENERO", "EMPEZASTE FEBRERO")
        .replace("/01/2026", "/02/2026")
        .replace("AL 30/01", "AL 27/02")
        .replace("Ferreteria Luna", "Libreria Marte  ");
    // Por nombre, febrero va antes que enero.
    let dir = files(&[("a.pdf", &pdf::with_text(&february)), ("b.pdf", &pdf::with_text(STATEMENT)), ("c.pdf", b"no soy un pdf")]);
    let mut app = open_with_files(dir.path(), &[]);
    app.click("Elegir archivos").see("Interbank · Enero 2026").see("Interbank · Febrero 2026").see("No se pudo leer el PDF");
    let page = app.text();
    assert!(page.find("Enero 2026") < page.find("Febrero 2026"), "del más antiguo al más nuevo");
    assert_eq!(total(&app.db()), 0, "nada entra sin confirmarse");

    app.click("Agregar a Caudal").see("Listo: 4 movimientos agregados y 2 fuera de los totales").dont_see("Agregar a Caudal");
    app.see("Interbank · Enero 2026");
    assert_eq!(total(&app.db()), 6);
    app.click("Por revisar").see("Libreria Marte").see("Ferreteria Luna");
}

#[test]
fn correos_fotos_y_archivos_que_no_sirven() {
    let eml = format!("From: {BCP}\r\nSubject: {}\r\nMIME-Version: 1.0\r\nContent-Type: text/html; charset=utf-8\r\nContent-Transfer-Encoding: 8bit\r\n\r\n{PURCHASE_BODY}", "=?utf-8?Q?Realizaste_un_consumo_con_tu_Tarjeta_de_D=C3=A9bito_BCP_-_Servicio_de_Notificaciones_BCP?=");
    let dir = files(&[("consumo.eml", eml.as_bytes()), ("recibo.png", b"\x89PNG de mentira"), ("vacio.pdf", b""), ("roto.pdf", b"no soy un pdf")]);
    let mut app = open_with_files(dir.path(), &[]);
    app.click("Elegir archivos").see("Se agregó 1 movimiento").see("Quedó para tu agente").see("El archivo está vacío");
    let db = app.db();
    assert_eq!(total(&db), 1);
    assert_eq!(named(&db, "TIENDA TEST")[0].amount.to_string(), "7.00");
    assert_eq!(documents::list(&db, None, 10).unwrap().len(), 2, "los ilegibles no dejan rastro");
    app.click("Leer recibo.png").see("Es una imagen").click("Abrir el original");
    assert!(app.opened().ends_with(".png"));
}

#[test]
fn la_clave_de_los_pdf_va_al_llavero_y_no_a_la_base() {
    let locked = include_bytes!("../../core/tests/fixtures/encrypted-sample.pdf");
    let dir = files(&[("cerrado.pdf", locked)]);
    let mut app = open_with_files(dir.path(), &[]);
    app.click("Elegir archivos").see("clave");
    app.fill("Clave de tus estados de cuenta en PDF", "12345678").click("Guardar clave").see("Clave de los PDF guardada");
    app.click("Elegir archivos").see("Quedó para tu agente");
    let raw = std::fs::read(app.data_dir().join("caudal.db")).unwrap();
    assert!(!raw.windows(8).any(|w| w == b"12345678"));
    app.click("Borrar la clave").see("Clave borrada").click("Elegir archivos").see("clave");
}

#[test]
fn lo_que_llega_se_interpreta_solo_si_la_persona_lo_pide() {
    let text = "Recibimos tu pago de S/ 45.00 por el taller.";
    let dir = files(&[("taller.txt", text.as_bytes())]);
    let mut app = open_with_files(dir.path(), &[("CAUDAL_CLAUDE", FAKE)]);
    app.click("Elegir archivos").see("Interpretar 1 documento");
    std::thread::sleep(std::time::Duration::from_millis(500));
    assert_eq!(proposals::count_pending(&app.db()).unwrap(), 0);

    let dir = files(&[("clase.txt", text.replace("taller", "curso").as_bytes())]);
    let mut app = open_with_files(dir.path(), &[("CAUDAL_CLAUDE", FAKE)]);
    app.go("ajustes").check("Interpretar automáticamente lo que llegue", true).go("conexiones");
    app.click("Elegir archivos").see("Por aprobar (1)").see("S/ 45.00");
}

#[test]
fn si_el_agente_elegido_no_esta_no_se_usa_otro() {
    let dir = files(&[("taller.txt", "Recibimos tu pago de S/ 45.00 por el taller.".as_bytes())]);
    let mut app = open_with_files(dir.path(), &[("CAUDAL_CLAUDE", FAKE)]);
    // Eligió un modelo de su computadora y que se interprete solo; ahora Ollama está cerrado.
    app.db().set_setting("agent.chosen", &"ollama:qwen3.5:9b").unwrap();
    app.db().set_setting("agent.auto", &true).unwrap();
    app.reopen();
    app.go("conexiones").click("Elegir archivos").see("Elegiste qwen3.5:9b · Ollama y ahora no responde");
    std::thread::sleep(std::time::Duration::from_millis(700));
    assert_eq!(proposals::count_pending(&app.db()).unwrap(), 0, "no se lo pasa a otro");
    app.go("asistente").see("Tu agente no está disponible").see("se envía a Anthropic");
    app.click("Usar Claude Code").see("Pregúntale a tus cuentas");
    app.go("conexiones").click("Interpretar 1 documento").see("Por aprobar (1)");
}

#[test]
fn conectar_gmail_sincronizar_reconectar_y_desconectar() {
    let gmail = FakeGmail::start();
    gmail.deliver("m1", BCP, PURCHASE, PURCHASE_BODY);
    gmail.deliver("m2", BCP, "Un aviso que nadie conoce", "<p>Recibimos tu pago de S/ 80.00</p>");
    let mut app = App::open_with(|_| (), &[("CAUDAL_E2E_MAIL", &gmail.url)]);

    // Sin credencial propia, primero lleva a ponerla.
    app.go("conexiones").click("Conectar Gmail").see("Primero pega aquí tu credencial de Google");
    app.fill("ID de cliente de Google", "123.apps.googleusercontent.com").fill("Secreto de cliente de Google", "secreto-google");
    app.click("Guardar credencial de Google").see("Credencial guardada");

    // Decir que no en el navegador no conecta nada.
    app.go("conexiones").click("Conectar Gmail").see("Termina de dar permiso a Google");
    answer_consent(&app.opened(), false);
    app.dont_see("Termina de dar permiso");
    assert!(mailboxes::list(&app.db()).unwrap().is_empty());

    app.click("Conectar Gmail");
    answer_consent(&app.opened(), true);
    app.see(EMAIL).see("Se agregó 1 movimiento").see("1 correo quedó para tu agente");
    assert_eq!(total(&app.db()), 1);
    let first = gmail.asked().iter().find(|a| a.starts_with("/api/me/messages?")).cloned().unwrap();
    assert!(first.contains("notificacionesbcp.com.pe"), "solo se piden correos de bancos: {first}");

    // Otra vez: nada repetido, y ya no baja los que conoce.
    let reads = |g: &FakeGmail| g.asked().iter().filter(|a| a.contains("/messages/")).count();
    assert_eq!(reads(&gmail), 2);
    app.click("Buscar correos nuevos").see("Todo al día");
    assert_eq!((total(&app.db()), reads(&gmail)), (1, 2));

    // Ni el permiso ni el secreto quedan en la base.
    let raw = std::fs::read(app.data_dir().join("caudal.db")).unwrap();
    for secret in ["renovacion", "secreto-google"] {
        assert!(!raw.windows(secret.len()).any(|w| w == secret.as_bytes()), "{secret}");
    }

    gmail.revoke(true);
    app.reopen();
    app.go("conexiones").see("Volver a conectar");
    gmail.revoke(false);
    app.click("Volver a conectar");
    answer_consent(&app.opened(), true);
    app.dont_see("Volver a conectar").see("Todo al día");

    app.click(&format!("Desconectar {EMAIL}")).see("¿Desconectar").click("Desconectar").dont_see(EMAIL);
    let db = app.db();
    assert!(mailboxes::list(&db).unwrap().is_empty());
    assert_eq!(total(&db), 1, "los movimientos se quedan");
}

#[test]
fn cancelar_la_conexion_libera_la_pantalla() {
    let gmail = FakeGmail::start();
    let mut app = App::open_with(|db| db.set_setting("mail.gmail.client_id", &"123").unwrap(), &[("CAUDAL_E2E_MAIL", &gmail.url)]);
    app.go("conexiones").click("Conectar Gmail").see("Termina de dar permiso");
    app.opened();
    app.click("Cancelar").dont_see("Termina de dar permiso").see("Conectar Outlook");
}

#[test]
fn pagos_de_tarjeta_y_pases_propios_entran_sin_contarse() {
    let text = STATEMENT.replace("Ferreteria Luna  ", "PAGO TARJETA VISA");
    let dir = files(&[("enero.pdf", &pdf::with_text(&text))]);
    let mut app = open_with_files(dir.path(), &[]);
    app.click("Elegir archivos").see("Faltan 3").click("Agregar a Caudal").see("Se agregaron 3 movimientos");
    let excluded = movements::list(&app.db(), &Filter { excluded: Some(true), ..Default::default() }).unwrap();
    let mut reasons: Vec<_> = excluded.iter().map(|m| (m.counterparty.as_deref().unwrap(), m.excluded_reason.unwrap())).collect();
    reasons.sort_unstable();
    assert_eq!(reasons, [("PAGO TARJETA VISA", ExclusionReason::CardPayment), ("TRANSF WEB/APP", ExclusionReason::OwnTransfer)]);
}

fn with_gmail(gmail: &FakeGmail, extra: &[(&str, &str)]) -> App {
    let mut env = vec![("CAUDAL_E2E_MAIL", gmail.url.as_str())];
    env.extend(extra);
    let mut app = App::open_with(|db| db.set_setting("mail.gmail.client_id", &"123").unwrap(), &env);
    app.go("conexiones").click("Conectar Gmail");
    answer_consent(&app.opened(), true);
    app.see(EMAIL);
    app
}

#[test]
fn un_correo_que_se_hace_pasar_por_el_banco_no_entra_solo() {
    let gmail = FakeGmail::start();
    gmail.deliver_forged("f1", BCP, PURCHASE, &format!("<p>Hiciste un pago de S/ 7.00 hoy</p>{PURCHASE_BODY}"));
    gmail.deliver("m1", BCP, "Pago de tu taller", "<p>Recibimos tu pago de S/ 80.00</p>");
    gmail.deliver("m2", BCP, "Pago de tu curso", "<p>Recibimos tu pago de S/ 60.00</p>");
    let mut app = with_gmail(&gmail, &[("CAUDAL_CLAUDE", FAKE)]);
    app.see("3 correos quedaron para tu agente").see("puede ser falso");
    assert_eq!(total(&app.db()), 0);

    // Aunque el agente lo proponga, el aviso sigue ahí y no entra con «Aprobar las…».
    app.click("Interpretar 3 documentos").see("Por aprobar (3)").see("puede ser falso");
    app.click("Aprobar las 2").see("2 propuestas aprobadas").see("Por aprobar (1)").see("puede ser falso");
    assert_eq!(total(&app.db()), 2);
}

#[test]
fn al_agregar_un_remitente_se_leen_tambien_sus_correos_antiguos() {
    let gmail = FakeGmail::start();
    gmail.deliver_old("viejo", "Tienda <ventas@tienda.example>", "Tu pedido de marzo", "<p>Pagaste S/ 45.00</p>");
    let mut app = with_gmail(&gmail, &[]);
    app.see("Todo al día");
    app.go("ajustes").fill("También leer correos de", "tienda.example").click("Guardar remitentes");
    app.see("también lee sus correos antiguos").go("conexiones").click("Buscar correos nuevos").see("1 correo quedó para tu agente");
    app.see("Tu pedido de marzo").click("Buscar correos nuevos").see("Todo al día");
    let lists: Vec<_> = gmail.asked().into_iter().filter(|a| a.starts_with("/api/me/messages?")).collect();
    assert!(lists.last().unwrap().contains("after"), "ya leído, vuelve a pedir solo lo nuevo");
}

const TABLA: &str = "Cuenta;Ahorro Soles;;\n\nFecha;Descripción;Monto;Saldo\n\
    06/12/2026;BODEGA NORTE;-60.00;1,040.00\n05/12/2026;ABONO SUELDO;1,000.00;1,100.00\n";

#[test]
fn el_csv_de_un_banco_se_confirma_y_no_se_repite() {
    let now = ("CAUDAL_E2E_NOW", "2026-12-10T15:00:00Z");
    let dir = files(&[("movimientos.csv", TABLA.as_bytes())]);
    let mut app = open_with_files(dir.path(), &[now]);
    app.click("Elegir archivos").see("Así se leen las primeras").see("BODEGA NORTE").see("Elige de qué cuenta es").dont_see("Agregar a Caudal");
    app.choose("¿De qué cuenta es?", "Una cuenta nueva").see("Escribe de qué banco es").fill("Banco", "Banco Ejemplo");
    app.see("Faltan 2: S/ 60.00 en gastos y S/ 1,000.00 en ingresos.");
    // Una columna equivocada se dice, y se puede corregir.
    app.click("Columnas").choose("Monto", "Saldo").see("no cuadra con los montos").dont_see("Agregar a Caudal");
    app.choose("Monto", "Monto").see("Faltan 2").click("Agregar a Caudal").see("Se agregaron 2 movimientos");
    app.go("cuentas").see("Banco Ejemplo").see("S/ 1,040.00");

    // El siguiente trae un día repetido: ya sabe de qué cuenta es y agrega solo lo nuevo.
    let next = TABLA.replace("Saldo\n", "Saldo\n07/12/2026;LUZ;-40.00;1,000.00\n");
    std::fs::write(dir.path().join("movimientos.csv"), next).unwrap();
    app.go("conexiones").click("Elegir archivos").see("2 ya están en Caudal. Falta 1: S/ 40.00 en gastos");
    app.click("Agregar a Caudal").see("Se agregó 1 movimiento").go("cuentas").see("S/ 1,000.00");
    assert_eq!(movements::list(&app.db(), &Filter::default()).unwrap().len(), 3);
}

#[test]
fn una_tabla_tambien_la_puede_leer_el_agente() {
    let dir = files(&[("movimientos.csv", TABLA.as_bytes())]);
    let mut app = open_with_files(dir.path(), &[("CAUDAL_E2E_NOW", "2026-12-10T15:00:00Z")]);
    app.click("Elegir archivos").click("Mejor que lo lea mi agente").see("Quedó para tu agente");
    assert!(movements::list(&app.db(), &Filter::default()).unwrap().is_empty());
}
