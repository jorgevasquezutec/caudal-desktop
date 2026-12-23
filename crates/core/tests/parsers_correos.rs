//! Correos de punta a punta: del cuerpo tal como llega al buzón a lo que se entendió.
//! Los fixtures conservan el HTML de cada banco con datos inventados.

use caudal_core::dates::{from_iso, to_iso};
use caudal_core::models::MovementKind::{self, Expense, Income};
use caudal_core::money::{Cents, Currency};
use caudal_core::parsers::*;

const BCP: &str = "BCP Notificaciones <notificaciones@notificacionesbcp.com.pe>";
const INTERBANK: &str = "Interbank Servicio al Cliente <servicioalcliente@netinterbank.com.pe>";
const BBVA: &str = "BBVA <procesos@bbva.com.pe>";
const CMR: &str = "\"Banco Falabella\" <notificaciones@pe.notificaciones.bancofalabella.com>";
const FALABELLA_PROMO: &str = "Banco Falabella <info@pe.bancofalabella.com>";
const DINERS: &str = "Avisos <avisos@dinersenlinea.pe>";
const SCOTIABANK: &str = "Desde Scotiabank te informa <avisos@scotiabank.com.pe>";
const IO: &str = "iO Notificaciones <notificaciones@io.pe>";
const ACMS: &str = "Tesorería de Prueba <noreply@acmsnet.org>";

const IO_SUBJECT: &str = "Tarjeta iO - Envío de Estado de Cuenta";
const SCOTIABANK_SUBJECT: &str = "Tu Estado de Cuenta - Tarjeta de Crédito Scotiabank";
const PLIN_BBVA: &str = "Constancia de operación transferencia PLIN con QR";
const CONSUMO_BCP: &str = "Realizaste un consumo con tu Tarjeta de Débito BCP - Servicio de Notificaciones BCP";

fn fixture(name: &str) -> String {
    let path = format!("{}/tests/fixtures/{name}", env!("CARGO_MANIFEST_DIR"));
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path}: {e}"))
}

/// Un sistema de mentira: el PDF "contiene" el texto dado.
struct Fake {
    text: Result<String, String>,
    secret: Option<&'static str>,
}
impl ParserDeps for Fake {
    fn pdf_layout(&self, pdf: &[u8], password: Option<&str>) -> Result<String, String> {
        assert_eq!((pdf, password), (&b"pdf"[..], self.secret));
        self.text.clone()
    }
    fn pdf_raw_first_page(&self, pdf: &[u8]) -> Result<String, String> {
        assert_eq!(pdf, b"pdf");
        self.text.clone()
    }
    fn statement_secret(&self, provider: &str) -> Option<String> {
        assert!(["io", "scotiabank"].contains(&provider));
        self.secret.map(str::to_owned)
    }
}
fn pdf_with(text: &str) -> Fake {
    Fake { text: Ok(text.to_owned()), secret: Some("00000000") }
}
fn no_pdf() -> Fake {
    Fake { text: Err("no se debía abrir ningún PDF".into()), secret: None }
}

fn mail(from: &str, subject: &str, body: &str) -> RawEmail {
    RawEmail { from: from.into(), subject: subject.into(), body: body.into(), ..Default::default() }
}
fn with_pdf(from: &str, subject: &str) -> RawEmail {
    let pdf = Attachment { filename: "EECC.PDF".into(), content_type: "application/octet-stream".into(), data: b"pdf".to_vec() };
    RawEmail { attachments: vec![pdf], ..mail(from, subject, "<p>estado de cuenta</p>") }
}
fn interpret(email: &RawEmail) -> Outcome {
    interpret_email(email, &[], &no_pdf())
}
fn movement(email: &RawEmail) -> ParsedMovement {
    match interpret(email) {
        Outcome::Movements { mut movements, .. } if movements.len() == 1 => movements.remove(0),
        other => panic!("{}: se esperaba un movimiento y hubo {other:?}", email.subject),
    }
}
fn ignored_by(from: &str, subject: &str) -> Option<String> {
    match interpret(&with_pdf(from, subject)) {
        Outcome::Ignored { matched_by } => Some(matched_by),
        _ => None,
    }
}

/// Lo que se espera de un correo: parser, tipo, monto, moneda, con quién, cuándo y banco.
type Expected<'a> = (&'a str, MovementKind, &'a str, Currency, &'a str, &'a str, &'a str);

#[track_caller]
fn check(email: &RawEmail, (parser, kind, amount, currency, who, when, provider): Expected) {
    let expected = Outcome::Movements {
        matched_by: parser.into(),
        movements: vec![ParsedMovement {
            kind,
            amount: Cents::parse(amount).unwrap(),
            currency,
            counterparty: Some(who.into()),
            occurred_at: from_iso(when).unwrap(),
            provider: provider.into(),
        }],
        notice: None,
    };
    assert_eq!(interpret(email), expected);
}

// BCP ---------------------------------------------------------------------------

#[test]
fn bcp_consumo_con_tarjeta() {
    check(
        &mail(BCP, CONSUMO_BCP, &fixture("bcp-debito-email.txt")),
        ("bcp-debito", Expense, "8.70", Currency::Pen, "PLIN-Ana Torres", "2026-07-14T04:41:00.000Z", "BCP"),
    );
}

#[test]
fn bcp_consumo_en_el_diseno_antiguo() {
    check(
        &mail(BCP, CONSUMO_BCP, &fixture("bcp-debito-antiguo-email.txt")),
        ("bcp-debito", Expense, "7.00", Currency::Pen, "TIENDA TEST", "2023-11-17T16:48:00.000Z", "BCP"),
    );
}

#[test]
fn bcp_retiro_en_cajero_y_en_agente() {
    check(
        &mail(
            BCP,
            "Realizaste un retiro en un cajero automático BCP - Servicio de Notificaciones BCP",
            &fixture("bcp-retiro-email.txt"),
        ),
        ("bcp-retiro", Expense, "70.00", Currency::Pen, "Retiro en cajero BCP", "2026-06-14T19:16:00.000Z", "BCP"),
    );
    // Monto bajo "Monto retirado" y hora de 24 con PM ("15:14 PM").
    check(
        &mail(
            BCP,
            "Realizaste un retiro en un Agente BCP - Servicio de Notificaciones BCP",
            &fixture("bcp-retiro-agente-email.txt"),
        ),
        ("bcp-retiro", Expense, "30.00", Currency::Pen, "Retiro en agente BCP", "2026-08-07T20:14:00.000Z", "BCP"),
    );
}

#[test]
fn bcp_un_codigo_de_retiro_no_es_un_retiro() {
    let email = mail(
        BCP,
        "Envío Automático - Constancia de Código Retiro Sin Tarjeta - Banca Móvil BCP",
        "<html><body>Tu código de retiro sin tarjeta es: 0000</body></html>",
    );
    assert_eq!(interpret(&email), Outcome::Unknown);
}

#[test]
fn bcp_devolucion_es_un_ingreso() {
    check(
        &mail(
            BCP,
            "Realizamos una devolución de una operación a tu Tarjeta de Débito BCP - Servicio de Notificaciones BCP",
            &fixture("bcp-devolucion-email.txt"),
        ),
        ("bcp-devolucion", Income, "3.15", Currency::Pen, "GOOGLE *TEMPORARY HOLD", "2025-11-14T11:42:00.000Z", "BCP"),
    );
}

#[test]
fn bcp_deposito_en_cajero() {
    check(
        &mail(
            BCP,
            "Recibiste un depósito en tu cuenta a través de un cajero automático BCP - Servicio de Notificaciones BCP",
            &fixture("bcp-deposito-email.txt"),
        ),
        ("bcp-deposito", Income, "120.00", Currency::Pen, "Depósito en cajero BCP", "2024-11-18T23:59:00.000Z", "BCP"),
    );
}

#[test]
fn bcp_transferencia_a_terceros_y_entre_cuentas_propias() {
    let body = fixture("bcp-transferencia-terceros-email.txt");
    check(
        &mail(BCP, "Constancia de Transferencia a Terceros BCP - Servicio de Notificaciones BCP", &body),
        ("bcp-transferencia", Expense, "90.00", Currency::Pen, "Colegio Santa Test S.", "2026-09-14T18:00:00.000Z", "BCP"),
    );
    let own = mail(BCP, "Constancia de Transferencia Entre mis Cuentas BCP - Servicio de Notificaciones BCP", &body);
    assert_eq!(movement(&own).counterparty.as_deref(), Some("Transferencia entre mis cuentas BCP"));
}

#[test]
fn bcp_yape_recibido_se_reconoce_por_el_cuerpo() {
    check(
        &mail(
            BCP,
            "Constancia de =?UTF-8?B?cmVjZXBjacOzbg==?= de Yapeo a celular BCP",
            &fixture("bcp-yapeo-recepcion-email.txt"),
        ),
        ("bcp-yapeo-recepcion", Income, "33.25", Currency::Pen, "Condor Paucar Rosa Elena", "2026-01-28T13:10:00.000Z", "BCP"),
    );
}

// Interbank ---------------------------------------------------------------------

#[test]
fn interbank_plin_en_sus_tres_disenos_y_con_tarjeta() {
    for (subject, file, parser, amount, who, when) in [
        ("Constancia de Pago Plin", "interbank-plin-email.txt", "interbank-plin", "26.00", "Ana Torres", "2026-07-18T00:58:00.000Z"),
        // "S/" y el número en líneas separadas.
        ("Constancia de Pago Plin", "interbank-plin-actual-email.txt", "interbank-plin", "4.60", "Rosa  Paucar Huerta", "2026-05-17T00:52:00.000Z"),
        // Un teléfono debajo del nombre.
        ("Constancia de Pago en Plin", "interbank-plin-en-plin-email.txt", "interbank-plin", "8.00", "ROSA PAUCAR HUERTA", "2022-12-31T02:57:00.000Z"),
        // Monto sin decimales.
        ("Constancia de Pago Plin TC", "interbank-plin-tc-email.txt", "interbank-plin-tc", "15.00", "ROSA PAUCAR", "2026-11-28T14:27:00.000Z"),
    ] {
        check(
            &mail(INTERBANK, subject, &fixture(file)),
            (parser, Expense, amount, Currency::Pen, who, when, "Interbank"),
        );
    }
}

#[test]
fn interbank_transferencia_entre_cuentas_propias() {
    check(
        &mail(INTERBANK, "Constancia de transferencia", &fixture("interbank-transferencia-propia-email.txt")),
        (
            "interbank-transferencia",
            Expense,
            "1400.00",
            Currency::Pen,
            "Transferencia entre mis cuentas Interbank (Ahorro Sueldo)",
            "2026-11-28T12:58:00.000Z",
            "Interbank",
        ),
    );
}

#[test]
fn interbank_transferencia_antigua_sin_fecha_usa_la_del_buzon() {
    let mut email =
        mail(INTERBANK, "Constancia de transferencia", &fixture("interbank-transferencia-propia-antigua-email.txt"));
    assert!(matches!(interpret(&email), Outcome::Failed { matched_by, .. } if matched_by == "interbank-transferencia"));

    email.received_at = from_iso("2024-03-10T15:00:00.000Z");
    let m = movement(&email);
    assert_eq!(m.amount, Cents(13_000));
    assert_eq!(m.counterparty.as_deref(), Some("Transferencia entre mis cuentas Interbank (Ahorro Sueldo)"));
    assert_eq!(to_iso(m.occurred_at), "2024-03-10T15:00:00.000Z");
}

#[test]
fn interbank_transferencia_a_terceros() {
    check(
        &mail(INTERBANK, "Constancia de transferencia", &fixture("interbank-transferencia-terceros-email.txt")),
        (
            "interbank-transferencia",
            Expense,
            "145.00",
            Currency::Usd,
            "PAUCAR ROS*** ELE*** MAR***",
            "2026-10-13T22:43:00.000Z",
            "Interbank",
        ),
    );
}

#[test]
fn interbank_transferencia_a_otro_banco_suma_la_comision_y_quita_el_cci() {
    let mut email = mail(INTERBANK, "Constancia de transferencia", &fixture("interbank-transferencia-cci-email.txt"));
    email.received_at = from_iso("2025-02-01T10:00:00.000Z");
    let m = movement(&email);
    assert_eq!((m.amount, m.counterparty.as_deref()), (Cents(82_350), Some("Rosa Elena Paucar Huerta")));
}

#[test]
fn interbank_consumo_con_cualquier_tarjeta() {
    for product in ["Visa Platinum", "Visa Clásica", "Visa Débito Clásica"] {
        check(
            &mail(
                INTERBANK,
                &format!("Ana, realizaste un consumo con tu Tarjeta Interbank {product}"),
                &fixture("interbank-consumo-tarjeta-email.txt"),
            ),
            ("interbank-consumo-tarjeta", Expense, "38.00", Currency::Pen, "Cine de Prueba", "2026-11-23T23:00:00.000Z", "Interbank"),
        );
    }
}

#[test]
fn interbank_consumo_en_io_es_el_pago_de_esa_tarjeta() {
    check(
        &mail(
            INTERBANK,
            "Ana, realizaste un consumo con tu Tarjeta Interbank Visa Débito Clásica",
            &fixture("interbank-consumo-tarjeta-usd-email.txt"),
        ),
        (
            "interbank-consumo-tarjeta",
            Expense,
            "135.00",
            Currency::Usd,
            "Pago Tarjeta iO (IO*ANA TORRES CONDOR)",
            "2026-06-30T23:45:00.000Z",
            "Interbank",
        ),
    );
}

#[test]
fn interbank_constancia_de_pago_en_todos_sus_disenos() {
    for (subject, file, amount, who, when) in [
        ("Constancia de pago", "interbank-constancia-pago-email.txt", "52.36", "Pago Tarjeta de crédito ****0000", "2026-07-19T16:00:00.000Z"),
        ("Constancia de pago", "interbank-constancia-pago-tarjeta-2line-email.txt", "127.43", "Pago Tarjeta de crédito ****0000", "2026-06-30T23:50:00.000Z"),
        ("Constancia de pago", "interbank-constancia-pago-tarjeta-pegada-email.txt", "486.27", "Pago Tarjeta de crédito ****0004", "2026-01-16T14:13:00.000Z"),
        ("Constancia de pago", "interbank-constancia-pago-comercio-email.txt", "1340.00", "TIENDA DE PRUEBA", "2026-07-03T22:54:00.000Z"),
        ("Constancia de Pago", "interbank-constancia-pago-actual-email.txt", "170.00", "IGLESIA TEST E", "2026-02-01T13:56:00.000Z"),
    ] {
        check(
            &mail(INTERBANK, subject, &fixture(file)),
            ("interbank-constancia-pago", Expense, amount, Currency::Pen, who, when, "Interbank"),
        );
    }
}

#[test]
fn interbank_pago_de_sunat() {
    let body = fixture("interbank-pago-sunat-email.txt");
    check(
        &mail(INTERBANK, "Pago de Sunat", &body),
        ("interbank-pago-sunat", Expense, "548.00", Currency::Pen, "Pago de Impuestos SUNAT", "2026-05-29T14:29:00.000Z", "Interbank"),
    );
    for broken in [body.replace("S/ 548.00", "sin monto"), body.replace("Fecha: 29 may 2026", "")] {
        assert!(matches!(interpret(&mail(INTERBANK, "Pago de Sunat", &broken)), Outcome::Failed { .. }));
    }
    assert_eq!(interpret(&mail(INTERBANK, "Pago de Sunat 2", &body)), Outcome::Unknown);
}

// BBVA, CMR y Diners --------------------------------------------------------------

#[test]
fn bbva_plin_con_y_sin_qr() {
    for subject in [PLIN_BBVA, "Constancia de operación transferencia PLIN"] {
        check(
            &mail(BBVA, subject, &fixture("bbva-plin-email.txt")),
            ("bbva-plin", Expense, "9.50", Currency::Pen, "Lucía Muñoz P", "2026-11-28T20:17:00.000Z", "BBVA"),
        );
    }
    let other = mail(BBVA, "Tu estado de cuenta ya está disponible", &fixture("bbva-plin-email.txt"));
    assert_eq!(interpret(&other), Outcome::Unknown);
}

#[test]
fn cmr_consumo() {
    check(
        &mail(CMR, "Notificación de Operaciones CMR", &fixture("cmr-consumo-email.txt")),
        ("cmr-consumo", Expense, "31.64", Currency::Pen, "E S Prueba Lima Pe", "2026-07-19T00:39:00.000Z", "CMR"),
    );
    let other = mail(CMR, "Tu estado de cuenta CMR ya está disponible", "<p>algo distinto</p>");
    assert_eq!(interpret(&other), Outcome::Unknown);
}

#[test]
fn diners_consumo_en_soles_y_en_dolares() {
    let body = fixture("diners-consumo-email.txt");
    check(
        &mail(DINERS, "Estimado Socio:", &body),
        ("diners-club", Expense, "372.18", Currency::Pen, "LA TRATTORIA PRUEBA REST", "2026-11-29T22:33:50.000Z", "Diners"),
    );
    let usd = movement(&mail(DINERS, "Estimado Socio:", &body.replace("S/ 372.18", "$ 1,234.50")));
    assert_eq!((usd.amount, usd.currency), (Cents(123_450), Currency::Usd));
}

#[test]
fn diners_pago_de_la_tarjeta() {
    for (file, amount, currency) in
        [("diners-pago-pen-email.txt", "396.00", Currency::Pen), ("diners-pago-usd-email.txt", "3.47", Currency::Usd)]
    {
        check(
            &mail(DINERS, "Estimado Socio:", &fixture(file)),
            ("diners-club", Income, amount, currency, "Pago de tarjeta Diners", "2026-10-30T17:00:00.000Z", "Diners"),
        );
    }
}

#[test]
fn diners_no_registra_al_remitente_hermano_que_repite_los_pagos() {
    let body = fixture("diners-pago-pen-email.txt");
    for from in ["Diners <pagos@dinersclub.com.pe>", "Socios <socios@dinersclubperu.com.pe>"] {
        assert_eq!(interpret(&mail(from, "COMPROBANTE DE PAGO PROCESADO", &body)), Outcome::Unknown);
    }
}

// Lo que no es un movimiento --------------------------------------------------------

#[test]
fn un_correo_de_un_desconocido_queda_para_el_agente() {
    assert_eq!(interpret(&mail("Alguien <alguien@example.com>", "Hola", "<p>no es un banco</p>")), Outcome::Unknown);
    assert_eq!(interpret(&RawEmail::default()), Outcome::Unknown);
    let bcp = mail(BCP, "Tu estado de cuenta ya está disponible", "<p>algo distinto</p>");
    assert_eq!(interpret(&bcp), Outcome::Unknown);
}

#[test]
fn un_correo_reconocido_pero_ilegible_dice_que_parser_fallo() {
    let email = mail(DINERS, "Estimado Socio:", "<p>Notificación de Transacción</p><p>Hola</p>");
    match interpret(&email) {
        Outcome::Failed { matched_by, reason } => {
            assert_eq!(matched_by, "diners-club");
            assert!(!reason.is_empty());
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn un_consumo_de_cero_no_mueve_dinero() {
    let email = mail(BCP, CONSUMO_BCP, &fixture("bcp-debito-antiguo-email.txt").replace("S/ 7.00", "S/ 0.00"));
    assert_eq!(interpret(&email), Outcome::Ignored { matched_by: "bcp-debito".into() });
}

#[test]
fn el_nombre_visible_no_hace_pasar_a_nadie_por_un_banco() {
    let body = fixture("bcp-debito-email.txt");
    let fake = mail("\"notificaciones@notificacionesbcp.com.pe\" <x@example.com>", CONSUMO_BCP, &body);
    assert_eq!(interpret(&fake), Outcome::Unknown);
}

#[test]
fn ignora_avisos_y_publicidad() {
    let cases: &[(&str, &str, &[&str])] = &[
        ("bcp-compra-rechazada", BCP, &["Tu compra fue rechazada - Servicio de Notificaciones BCP"]),
        (
            "bcp-aviso-no-movimiento",
            BCP,
            &[
                "Constancia de Activación de Token Digital - Servicio de Notificaciones BCP",
                "ENVIO AUTOMATICO - CONSTANCIA DE ENVIO DE OTP APPLE PAY",
                "Constancia de afiliación a Pagos Móviles - BCP",
                "¡Le damos la bienvenida a su billetera digital! - Servicio de Notificaciones BCP",
            ],
        ),
        (
            "scotiabank-marketing",
            SCOTIABANK,
            &[
                "Manten tus datos actualizados",
                "Haz crecer tu dinero hoy con seguridad y confianza💰",
                "💸Abre hoy tu primera Cuenta Digital y gana S/50",
                "🎉 ¡Felicidades! tienes un préstamo preaprobado esperándote",
                "¡Gana más con tasa hasta 4.30% en Depósito a Plazo!💰",
                "¡Rumbo al Mundial FIFA 2026!",
                "Promoción en Grifos⛽con tu Tarjeta de Crédito Scotiabank",
                "¡Felicidades! tu cashback de S/200 ya está listo 💸",
            ],
        ),
        (
            "interbank-aviso-no-movimiento",
            INTERBANK,
            &[
                "💚 Ana, tu tarjeta ha sido apagada.",
                "💚 Ana, tu tarjeta ha sido prendida.",
                "ANA te damos la bienvenida a Apple Pay",
                "Constancia de Cambio de Contraseña",
                "Constancia de Bloqueo de Acceso a Canales Digitales",
                "Constancia de Creación de Usuario Digital",
                "Constancia de actualización de correo",
                "Constancia de afiliación a datos biométricos",
                "Constancia de apertura de Cuenta Millonaria",
                "Solicitud de retiro sin tarjeta",
            ],
        ),
        ("falabella-promo", FALABELLA_PROMO, &["Información sobre tu App y Banca Internet 📲"]),
        (
            "falabella-aviso-no-movimiento",
            CMR,
            &[
                "Token movil creado",
                "Comprobante de cambio clave pin",
                "Correo Automático - Ampliación de línea - Banco Falabella",
                "Correo Automático - Activación de Token Móvil - Banco Falabella",
                "Aviso de pago de tarjeta de crédito - Banco Falabella",
                "Emision de tarjeta",
                "Comprobante de Emboce de tarjeta",
                "Correo Automático - Bloqueo de tarjeta",
                "Cambio en la configuración de tu tarjeta",
                "Comprobante de datos personales",
            ],
        ),
        (
            "io-aviso-y-promo",
            IO,
            &[
                "Tarjeta iO - Felicidades, pagaste tu Tarjeta iO usando cashback",
                "Pagaste con éxito tu Tarjeta iO.",
                "No pudimos realizar el pago de tu Tarjeta iO.",
                "Ana, ¡Gana S/100 por referido! 🤩",
                "🔴Live para ganar más cashback",
            ],
        ),
        ("io-aviso-y-promo", "iO <news@unete.io.pe>", &["Novedades de julio 👀"]),
        ("io-aviso-y-promo", "iO <no-reply@seguridad.io.pe>", &["Código único para verificación de compra"]),
        (
            "bbva-aviso-no-movimiento",
            BBVA,
            &[
                "Te has afiliado con éxito a Plin en BBVA",
                "BBVA - Constancia Activación Reconocimiento Facial",
                "BBVA - Constancia Activación Token Digital",
                "¡Bienvenido(a) ANA TORRES (00000000)!",
                "Cambio de banco en Plin BBVA",
            ],
        ),
    ];
    for (rule, from, subjects) in cases {
        for subject in *subjects {
            assert_eq!(ignored_by(from, subject).as_deref(), Some(*rule), "{subject}");
        }
    }
}

#[test]
fn las_reglas_no_se_tragan_movimientos_ni_estados_de_cuenta() {
    for (from, subject) in [
        (BCP, CONSUMO_BCP),
        (BCP, "Constancia de Transferencia a Terceros BCP - Servicio de Notificaciones BCP"),
        (SCOTIABANK, "Constancia de transferencia"),
        (SCOTIABANK, "Realizaste un consumo con tu Tarjeta Scotiabank"),
        (SCOTIABANK, SCOTIABANK_SUBJECT),
        (SCOTIABANK, "Estado de cuenta: tu oferta de préstamo del mes"),
        (INTERBANK, "Constancia de transferencia"),
        (INTERBANK, "Constancia de Pago Plin"),
        (INTERBANK, "Constancia de Pago Plin TC"),
        (INTERBANK, "Constancia de Pago en Plin"),
        (INTERBANK, "Constancia de pago"),
        (INTERBANK, "Ana, realizaste un consumo con tu Tarjeta Interbank Visa Platinum"),
        (FALABELLA_PROMO, "Notificación de Operaciones CMR"),
        (CMR, "Notificación de Operaciones CMR"),
        (IO, IO_SUBJECT),
        (BBVA, PLIN_BBVA),
    ] {
        assert_eq!(ignored_by(from, subject), None, "{subject}");
    }
}

#[test]
fn las_reglas_del_usuario_corren_despues_de_las_fijas_y_antes_de_los_parsers() {
    let rule = |from_domain: &str, subject_contains: &str| UserIgnoreRule {
        from_domain: from_domain.into(),
        subject_contains: subject_contains.into(),
        name: "mi-regla".into(),
    };
    let outcome = |email: &RawEmail, rules: &[UserIgnoreRule]| interpret_email(email, rules, &no_pdf());
    let mine = Outcome::Ignored { matched_by: "mi-regla".into() };

    let consumo = mail(BCP, CONSUMO_BCP, &fixture("bcp-debito-email.txt"));
    assert_eq!(outcome(&consumo, &[rule("otro.com", "x"), rule("NotificacionesBCP.com.pe", "tarjeta de DÉBITO")]), mine);
    assert!(matches!(outcome(&consumo, &[rule("notificacionesbcp.com.pe", "sorteo")]), Outcome::Movements { .. }));
    let promo = mail(SCOTIABANK, "Gana un viaje", "");
    assert_eq!(
        outcome(&promo, &[rule("scotiabank.com.pe", "viaje")]),
        Outcome::Ignored { matched_by: "scotiabank-marketing".into() }
    );
    assert_eq!(outcome(&mail("Tienda <a@example.com>", "Ofertas", ""), &[rule("example.com", "oferta")]), mine);
}

// Estados de cuenta y recibos en PDF --------------------------------------------------

#[test]
fn estado_de_cuenta_de_io_y_de_scotiabank_por_correo() {
    for (from, subject, file, parser, provider, count) in [
        (IO, IO_SUBJECT, "io-estado-cuenta.txt", "io-estado-cuenta", "iO", 2),
        (SCOTIABANK, SCOTIABANK_SUBJECT, "scotiabank-estado-cuenta.txt", "scotiabank-estado-cuenta", "Scotiabank", 4),
    ] {
        match interpret_email(&with_pdf(from, subject), &[], &pdf_with(&fixture(file))) {
            Outcome::Movements { matched_by, movements, notice: None } => {
                assert_eq!((matched_by.as_str(), movements.len()), (parser, count));
                assert!(movements.iter().all(|m| m.provider == provider && m.kind == Expense));
                assert!(!movements.iter().any(|m| m.counterparty.as_deref().unwrap_or("").contains("PAGO")));
            }
            other => panic!("{other:?}"),
        }
    }
}

#[test]
fn un_estado_de_cuenta_que_no_se_puede_abrir_queda_como_fallido() {
    let reason = |email: &RawEmail, deps: &Fake| match interpret_email(email, &[], deps) {
        Outcome::Failed { matched_by, reason } if matched_by.ends_with("-estado-cuenta") => reason,
        other => panic!("{other:?}"),
    };
    for (from, subject) in [(IO, IO_SUBJECT), (SCOTIABANK, SCOTIABANK_SUBJECT)] {
        let email = with_pdf(from, subject);
        assert!(reason(&email, &no_pdf()).contains("DNI"));
        let wrong = Fake { text: Err("Contraseña incorrecta".into()), secret: Some("00000000") };
        assert_eq!(reason(&email, &wrong), "Contraseña incorrecta");
        assert!(!reason(&email, &pdf_with("nada que leer")).is_empty());
    }
}

#[test]
fn un_estado_de_cuenta_sin_pdf_no_lo_toma_el_parser() {
    assert_eq!(interpret(&mail(IO, IO_SUBJECT, "")), Outcome::Unknown);
    assert_eq!(interpret(&mail(SCOTIABANK, SCOTIABANK_SUBJECT, "")), Outcome::Unknown);
}

#[test]
fn recibo_de_donacion() {
    let subject = "Recibo de la Iglesia Adventista del Séptimo Día";
    let text = fixture("acms-recibo-page1.txt");
    match interpret_email(&with_pdf(ACMS, subject), &[], &pdf_with(&text)) {
        Outcome::Receipt { matched_by, receipt } => {
            assert_eq!(matched_by, "acms-recibo-iglesia");
            assert_eq!((receipt.receipt_number.as_str(), receipt.total), ("APC100-1234", Cents(2_000)));
        }
        other => panic!("{other:?}"),
    }
    assert!(matches!(
        interpret(&mail(ACMS, subject, "")),
        Outcome::Failed { matched_by, reason } if matched_by == "acms-recibo-iglesia" && reason.contains("PDF")
    ));
    assert_eq!(interpret(&with_pdf(ACMS, "Boletín")), Outcome::Unknown);
}

#[test]
fn los_recibos_van_antes_que_las_reglas_del_usuario() {
    let rule = UserIgnoreRule { from_domain: "acmsnet.org".into(), subject_contains: "recibo".into(), name: "x".into() };
    let outcome =
        interpret_email(&with_pdf(ACMS, "Recibo"), &[rule], &pdf_with(&fixture("acms-recibo-page1.txt")));
    assert!(matches!(outcome, Outcome::Receipt { .. }));
}

#[test]
fn el_estado_protegido_se_lee_con_el_pdftotext_de_verdad() {
    let mut email = with_pdf(IO, IO_SUBJECT);
    let path = format!("{}/tests/fixtures/encrypted-sample.pdf", env!("CARGO_MANIFEST_DIR"));
    email.attachments[0].data = std::fs::read(path).unwrap();
    // El PDF de muestra no es un estado de cuenta: basta con que se abra y se diga por qué no sirve.
    match interpret_email(&email, &[], &SystemDeps::new(|_: &str| Some("12345678".to_owned()))) {
        Outcome::Failed { reason, .. } => {
            assert!(reason.contains("ciclo de facturación") || reason.contains("pdftotext"), "{reason}");
            assert!(!reason.contains("12345678"));
        }
        other => panic!("{other:?}"),
    }
}

// Buzones y texto legible ---------------------------------------------------------------

#[test]
fn busca_solo_a_los_remitentes_conocidos() {
    let domains = known_sender_domains();
    assert_eq!(
        domains,
        [
            "bancofalabella.com",
            "bbva.com.pe",
            "dinersenlinea.pe",
            "io.pe",
            "netinterbank.com.pe",
            "notificacionesbcp.com.pe",
            "scotiabank.com.pe",
        ]
    );
    assert!(gmail_query().starts_with("from:bancofalabella.com OR from:bbva.com.pe OR "));
    assert!(!domains.contains(&caudal_core::parsers::DONATION_SENDER), "no a todos les interesa");
    assert_eq!(gmail_query().matches(" OR ").count(), domains.len() - 1);
    assert_eq!(graph_search(), format!("\"{}\"", gmail_query()));
}

#[test]
fn el_texto_para_mostrar_no_arrastra_estilos() {
    let text = email_text(&fixture("bbva-plin-email.txt"));
    assert!(text.starts_with("Hola, ANA\nPlineaste S/ 9.50 a Lucía Muñoz P\n"), "{}", &text[..200.min(text.len())]);
    assert!(text.contains("Fecha y hora:\n28 de noviembre, 2026 15:17"));
    assert!(!text.contains("!important") && !text.contains("&nbsp;"));

    let text = email_text(&fixture("diners-consumo-email.txt"));
    assert!(text.contains("el comercio LA TRATTORIA PRUEBA REST LI\nPE por un importe de S/ 372.18."), "{text}");
}

/// Ningún cuerpo, por roto que venga, debe hacer caer la app.
#[test]
fn un_cuerpo_mutilado_nunca_provoca_un_panico() {
    let files = [
        (BCP, CONSUMO_BCP, "bcp-debito-email.txt"),
        (INTERBANK, "Constancia de transferencia", "interbank-transferencia-propia-email.txt"),
        (INTERBANK, "Constancia de pago", "interbank-constancia-pago-email.txt"),
        (INTERBANK, "Pago de Sunat", "interbank-pago-sunat-email.txt"),
        (CMR, "Notificación de Operaciones CMR", "cmr-consumo-email.txt"),
        (DINERS, "Estimado Socio:", "diners-consumo-email.txt"),
        (BBVA, PLIN_BBVA, "bbva-plin-email.txt"),
    ];
    for (from, subject, file) in files {
        let body = fixture(file);
        let step = (body.len() / 60).max(1);
        for cut in (0..body.len()).step_by(step).filter(|i| body.is_char_boundary(*i)) {
            interpret(&mail(from, subject, &body[..cut]));
            interpret(&mail(from, subject, &body[cut..]));
        }
        for (from_text, to_text) in [("1", "99999999999999999999"), ("S/", "S/ ñ💰"), (" ", "\u{a0}"), ("<", "<<"), (":", "")] {
            interpret(&mail(from, subject, &body.replace(from_text, to_text)));
        }
    }
}
