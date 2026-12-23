mod common;

use base64::prelude::{Engine, BASE64_STANDARD, BASE64_URL_SAFE_NO_PAD};
use caudal_core::dates::{from_iso, to_iso};
use caudal_net::{Endpoints, Error, MailApp, Mailbox, MessageList, Provider};
use common::*;
use serde_json::{json, Value};
use wiremock::matchers::{header, method, path, query_param, query_param_is_missing};
use wiremock::{Mock, MockServer, ResponseTemplate};

const SENDERS: [&str; 2] = ["notificacionesbcp.com.pe", "io.pe"];

async fn get(server: &MockServer, at: &str, body: Value) {
    Mock::given(method("GET")).and(path(at)).respond_with(ok(body)).mount(server).await;
}

fn ids(list: &[&str]) -> MessageList {
    MessageList { ids: list.iter().map(|s| (*s).to_owned()).collect(), truncated: false }
}

// --- Gmail ---

#[tokio::test]
async fn gmail_recorre_todas_las_paginas() {
    let (server, mailbox) = mailbox(Provider::Gmail).await;
    Mock::given(path("/me/messages"))
        .and(query_param_is_missing("pageToken"))
        .respond_with(ok(json!({"messages": [{"id": "m1"}, {"id": "m2"}], "nextPageToken": "page-2"})))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(path("/me/messages"))
        .and(query_param("pageToken", "page-2"))
        .respond_with(ok(json!({"messages": [{"id": "m3"}]})))
        .expect(1)
        .mount(&server)
        .await;
    assert_eq!(mailbox.list(&SENDERS, None).await.unwrap(), ids(&["m1", "m2", "m3"]));
    assert_eq!(requests(&server, "/token").await.len(), 1, "un solo acceso para toda la sesión");
}

#[tokio::test]
async fn gmail_incluye_spam_y_consulta_solo_a_los_remitentes() {
    let (server, mailbox) = mailbox(Provider::Gmail).await;
    get(&server, "/me/messages", json!({"resultSizeEstimate": 0})).await;
    assert_eq!(mailbox.list(&SENDERS, None).await.unwrap(), ids(&[]));
    let url = &requests(&server, "/me/messages").await[0].url;
    assert_eq!(param(url, "includeSpamTrash").as_deref(), Some("true"));
    assert_eq!(param(url, "q").as_deref(), Some("from:notificacionesbcp.com.pe OR from:io.pe"));
}

#[tokio::test]
async fn gmail_pide_solo_lo_nuevo_en_segundos() {
    let (server, mailbox) = mailbox(Provider::Gmail).await;
    get(&server, "/me/messages", json!({"messages": []})).await;
    mailbox.list(&SENDERS, chrono::DateTime::from_timestamp(1_750_000_000, 0)).await.unwrap();
    let url = &requests(&server, "/me/messages").await[0].url;
    let expected = "(from:notificacionesbcp.com.pe OR from:io.pe) after:1750000000";
    assert_eq!(param(url, "q").as_deref(), Some(expected));
}

#[tokio::test]
async fn sin_remitentes_no_se_lee_el_buzon_completo() {
    for provider in [Provider::Gmail, Provider::Outlook] {
        let (server, mailbox) = mailbox(provider).await;
        assert_eq!(mailbox.list(&[] as &[&str], None).await.unwrap(), ids(&[]));
        assert!(server.received_requests().await.unwrap().is_empty());
    }
}

#[tokio::test]
async fn gmail_se_detiene_en_el_tope_y_lo_avisa() {
    let (server, mailbox) = mailbox(Provider::Gmail).await;
    get(&server, "/me/messages", json!({"messages": [{"id": "x"}], "nextPageToken": "otra"})).await;
    let list = mailbox.list(&SENDERS, None).await.unwrap();
    assert!(list.truncated);
    assert_eq!(requests(&server, "/me/messages").await.len(), 400);
}

#[tokio::test]
async fn gmail_trae_el_mensaje_con_su_pdf() {
    let (server, mailbox) = mailbox(Provider::Gmail).await;
    let b64 = |b: &[u8]| BASE64_URL_SAFE_NO_PAD.encode(b);
    let pdf = b"%PDF-1.7 \xfb\xff\xfe";
    get(&server, "/me/messages/m1", json!({
        "id": "m1",
        "internalDate": "1784041265000",
        "payload": {
            "mimeType": "multipart/mixed",
            "headers": [
                {"name": "FROM", "value": "BCP <notificaciones@notificacionesbcp.com.pe>"},
                {"name": "Subject", "value": "Estado de cuenta"},
            ],
            "parts": [
                {"mimeType": "multipart/alternative", "parts": [
                    {"mimeType": "text/plain", "body": {"data": b64(b"texto")}},
                    {"mimeType": "text/html", "headers": [{"name": "Content-Type", "value": "text/html; charset=ISO-8859-1"}],
                     "body": {"data": b64(b"<p>Operaci\xf3n</p>")}},
                ]},
                {"mimeType": "application/octet-stream", "filename": "EECC.PDF", "body": {"attachmentId": "adj-1", "size": 12}},
                {"mimeType": "application/pdf", "filename": "chico.pdf", "body": {"data": b64(b"%PDF-chico")}},
                {"mimeType": "image/png", "filename": "logo.png", "body": {"attachmentId": "adj-2"}},
            ],
        },
    }))
    .await;
    get(&server, "/me/messages/m1/attachments/adj-1", json!({"size": 12, "data": b64(pdf)})).await;

    let email = mailbox.message("m1").await.unwrap();
    assert_eq!(email.from, "BCP <notificaciones@notificacionesbcp.com.pe>");
    assert_eq!(email.subject, "Estado de cuenta");
    assert_eq!(email.body, "<p>Operación</p>");
    assert_eq!(to_iso(email.received_at.unwrap()), "2026-07-14T15:01:05.000Z");
    assert_eq!(email.attachments.len(), 2);
    assert_eq!(email.attachments[0].filename, "EECC.PDF");
    assert_eq!(email.attachments[0].data, pdf);
    assert_eq!(email.attachments[1].data, b"%PDF-chico");
}

#[tokio::test]
async fn avisa_si_el_buzon_no_pudo_comprobar_al_remitente() {
    let results = |verdict: &str| {
        json!([{"name": "Authentication-Results", "value": format!("mx.google.com; dmarc={verdict} header.from=io.pe")}])
    };
    for (verdict, unproven) in [("pass", false), ("fail", true)] {
        let (server, mailbox) = mailbox(Provider::Gmail).await;
        let mut headers = results(verdict);
        headers.as_array_mut().unwrap().push(json!({"name": "From", "value": "iO <notificaciones@io.pe>"}));
        get(&server, "/me/messages/m1", json!({"payload": {"mimeType": "text/html", "headers": headers}})).await;
        assert_eq!(mailbox.message("m1").await.unwrap().unproven_sender, unproven, "Gmail, {verdict}");

        let (server, mailbox) = common::mailbox(Provider::Outlook).await;
        let from = json!({"emailAddress": {"name": "iO", "address": "notificaciones@io.pe"}});
        get(&server, "/me/messages/m1", json!({"from": from, "internetMessageHeaders": results(verdict)})).await;
        assert_eq!(mailbox.message("m1").await.unwrap().unproven_sender, unproven, "Outlook, {verdict}");
        let url = &requests(&server, "/me/messages/m1").await[0].url;
        assert!(param(url, "$select").unwrap().contains("internetMessageHeaders"), "Graph solo las manda si se piden");
    }
}

#[tokio::test]
async fn un_mensaje_borrado_se_puede_saltar() {
    for provider in [Provider::Gmail, Provider::Outlook] {
        let (_server, mailbox) = mailbox(provider).await;
        assert!(matches!(mailbox.message("ya-no-esta").await, Err(Error::MessageGone)));
    }
}

// --- Errores comunes ---

#[tokio::test]
async fn espera_ante_429_y_se_recupera() {
    let (server, mailbox) = mailbox(Provider::Gmail).await;
    let busy = ResponseTemplate::new(429).insert_header("Retry-After", "0");
    Mock::given(path("/me/messages")).respond_with(busy).up_to_n_times(1).mount(&server).await;
    // Gmail también avisa el exceso con un 403.
    let limit = json!({"error": {"code": 403, "errors": [{"reason": "rateLimitExceeded"}]}});
    Mock::given(path("/me/messages"))
        .respond_with(ResponseTemplate::new(403).set_body_json(limit))
        .up_to_n_times(1)
        .mount(&server)
        .await;
    get(&server, "/me/messages", json!({"messages": [{"id": "m1"}]})).await;
    assert_eq!(mailbox.list(&SENDERS, None).await.unwrap(), ids(&["m1"]));
    assert_eq!(requests(&server, "/me/messages").await.len(), 3);
}

#[tokio::test]
async fn deja_de_insistir_tras_varios_429_o_una_espera_larga() {
    let (server, mailbox) = mailbox(Provider::Outlook).await;
    Mock::given(path("/me/messages")).respond_with(ResponseTemplate::new(429)).mount(&server).await;
    assert!(matches!(mailbox.list(&SENDERS, None).await, Err(Error::Busy)));
    assert_eq!(requests(&server, "/me/messages").await.len(), 3);

    let (server, mailbox) = common::mailbox(Provider::Outlook).await;
    let long = ResponseTemplate::new(429).insert_header("Retry-After", "600");
    Mock::given(path("/me/messages")).respond_with(long).mount(&server).await;
    assert!(matches!(mailbox.list(&SENDERS, None).await, Err(Error::Busy)));
    assert_eq!(requests(&server, "/me/messages").await.len(), 1);
}

#[tokio::test]
async fn un_acceso_rechazado_se_renueva_una_sola_vez() {
    let (server, mailbox) = mailbox(Provider::Gmail).await;
    Mock::given(path("/me/profile")).respond_with(ResponseTemplate::new(401)).up_to_n_times(1).mount(&server).await;
    get(&server, "/me/profile", json!({"emailAddress": "ana@example.com"})).await;
    assert_eq!(mailbox.email().await.unwrap(), "ana@example.com");
    assert_eq!(requests(&server, "/token").await.len(), 2);

    let (server, mailbox) = common::mailbox(Provider::Gmail).await;
    Mock::given(path("/me/profile")).respond_with(ResponseTemplate::new(401)).mount(&server).await;
    assert!(matches!(mailbox.email().await, Err(Error::Reconnect { .. })));
    assert_eq!(requests(&server, "/me/profile").await.len(), 2);
}

#[tokio::test]
async fn un_permiso_revocado_detiene_la_sincronizacion() {
    let server = MockServer::start().await;
    token(&server, 400, json!({"error": "invalid_grant"})).await;
    let mailbox = Mailbox::new(app(Provider::Gmail, &server), "muerto").with_retry(FAST);
    assert!(matches!(mailbox.list(&SENDERS, None).await, Err(Error::Reconnect { .. })));
    assert!(requests(&server, "/me/messages").await.is_empty());
}

#[tokio::test]
async fn explica_como_arreglar_la_configuracion() {
    let cases = [
        (json!({"error": {"errors": [{"reason": "accessNotConfigured"}]}}), "API de Gmail no está activada"),
        (
            json!({"error": {"details": [{"@type": "x"}, {"reason": "SERVICE_DISABLED"}]}}),
            "API de Gmail no está activada",
        ),
        (json!({"error": {"errors": [{"reason": "domainPolicy"}]}}), "administrador"),
        (json!({"error": {"errors": [{"reason": "insufficientPermissions"}]}}), "permiso para leer"),
        (json!({"error": {"message": "dato privado de ana@example.com"}}), "respondió 403"),
    ];
    for (body, expected) in cases {
        let (server, mailbox) = mailbox(Provider::Gmail).await;
        Mock::given(path("/me/profile"))
            .respond_with(ResponseTemplate::new(403).set_body_json(body))
            .mount(&server)
            .await;
        let error = mailbox.email().await.unwrap_err();
        assert!(error.to_string().contains(expected), "{error}");
        assert!(!format!("{error:?}").contains("ana@example.com"));
    }
}

#[tokio::test]
async fn sin_conexion_no_muestra_la_direccion() {
    let mut endpoints = Endpoints::of(Provider::Gmail);
    endpoints.token = "http://127.0.0.1:1/token?clave=privada".parse().unwrap();
    let error = Mailbox::new(MailApp::gmail("id", None).unwrap().with_endpoints(endpoints), "r")
        .with_retry(FAST)
        .email()
        .await
        .unwrap_err();
    assert!(matches!(error, Error::Offline));
    assert!(!format!("{error} {error:?}").contains("privada"));
}

// --- Outlook ---

#[tokio::test]
async fn outlook_filtra_lo_anterior_y_pide_ids_estables() {
    let (server, mailbox) = mailbox(Provider::Outlook).await;
    Mock::given(path("/me/messages"))
        .and(header("Prefer", "IdType=\"ImmutableId\""))
        .and(header("Authorization", "Bearer acceso"))
        .respond_with(ok(json!({"value": [
            {"id": "new", "receivedDateTime": "2026-07-20T00:00:00Z"},
            {"id": "old", "receivedDateTime": "2020-01-01T00:00:00Z"},
        ]})))
        .mount(&server)
        .await;
    let after = from_iso("2026-07-01T00:00:00Z");
    assert_eq!(mailbox.list(&SENDERS, after).await.unwrap(), ids(&["new"]));
    let url = &requests(&server, "/me/messages").await[0].url;
    assert_eq!(param(url, "$search").as_deref(), Some("\"from:notificacionesbcp.com.pe OR from:io.pe\""));
}

#[tokio::test]
async fn outlook_sigue_las_paginas_hasta_pasar_la_fecha() {
    let (server, mailbox) = mailbox(Provider::Outlook).await;
    let page = |ids: &[(&str, &str)], next: &str| {
        let value: Vec<_> = ids.iter().map(|(id, at)| json!({"id": id, "receivedDateTime": at})).collect();
        ok(json!({"value": value, "@odata.nextLink": format!("{}/{next}", server.uri())}))
    };
    let first = page(&[("a", "2026-07-20T00:00:00Z")], "p2");
    // Cuatro días antes de la fecha pedida: pudo llegar tarde, así que se sigue mirando.
    let second = page(&[("b", "2026-07-10T00:00:00Z"), ("c", "2026-07-06T00:00:00Z")], "p3");
    let third = page(&[("d", "2026-05-01T00:00:00Z")], "p4");
    Mock::given(path("/me/messages")).respond_with(first).mount(&server).await;
    Mock::given(path("/p2")).respond_with(second).mount(&server).await;
    Mock::given(path("/p3")).respond_with(third).mount(&server).await;
    let list = mailbox.list(&SENDERS, from_iso("2026-07-10T00:00:00Z")).await.unwrap();
    assert_eq!(list, ids(&["a", "b"]));
    assert!(requests(&server, "/p4").await.is_empty());
}

#[tokio::test]
async fn outlook_pasa_el_tope_de_mil_resultados_por_busqueda() {
    let (server, mailbox) = mailbox(Provider::Outlook).await;
    let items = |range: std::ops::Range<usize>, day: &str| -> Vec<Value> {
        range.map(|i| json!({"id": format!("m{i}"), "receivedDateTime": format!("{day}T12:00:00Z")})).collect()
    };
    Mock::given(path("/me/messages"))
        .and(query_param("$search", "\"(from:notificacionesbcp.com.pe OR from:io.pe) AND received<=2026-03-02\""))
        .respond_with(ok(json!({"value": items(990..1010, "2026-02-01")})))
        .expect(1)
        .mount(&server)
        .await;
    get(&server, "/me/messages", json!({"value": items(0..1000, "2026-03-01")})).await;
    let list = mailbox.list(&SENDERS, None).await.unwrap();
    assert_eq!(list.ids.len(), 1010, "sin repetidos");
    assert!(!list.truncated);
}

#[tokio::test]
async fn outlook_avisa_si_no_puede_avanzar_mas() {
    let (server, mailbox) = mailbox(Provider::Outlook).await;
    let items: Vec<_> =
        (0..1000).map(|i| json!({"id": i.to_string(), "receivedDateTime": "2026-03-01T12:00:00Z"})).collect();
    get(&server, "/me/messages", json!({"value": items})).await;
    let list = mailbox.list(&SENDERS, None).await.unwrap();
    assert!(list.truncated);
    assert_eq!(list.ids.len(), 1000);
}

#[tokio::test]
async fn outlook_no_manda_el_token_a_otro_servidor() {
    let (server, mailbox) = mailbox(Provider::Outlook).await;
    let other = MockServer::start().await;
    get(&server, "/me/messages", json!({"value": [], "@odata.nextLink": format!("{}/robo", other.uri())})).await;
    assert!(matches!(mailbox.list(&SENDERS, None).await, Err(Error::BadResponse(_))));
    assert!(other.received_requests().await.unwrap().is_empty());
}

#[tokio::test]
async fn outlook_trae_el_mensaje_con_su_pdf() {
    let (server, mailbox) = mailbox(Provider::Outlook).await;
    get(&server, "/me/messages/msg1=", json!({
        "from": {"emailAddress": {"name": "iO", "address": "notificaciones@io.pe"}},
        "subject": "Consumo",
        "receivedDateTime": "2026-07-14T15:00:05Z",
        "body": {"contentType": "html", "content": "<p>hola</p>"},
        "attachments": [
            {"@odata.type": "#microsoft.graph.fileAttachment", "id": "a1", "name": "estado.pdf", "contentType": "application/octet-stream"},
            {"@odata.type": "#microsoft.graph.referenceAttachment", "id": "a2", "name": "nube.pdf", "contentType": null},
            {"@odata.type": "#microsoft.graph.fileAttachment", "id": "a3", "name": "logo.png", "contentType": "image/png"},
        ],
    }))
    .await;
    get(&server, "/me/messages/msg1=/attachments/a1", json!({"contentBytes": BASE64_STANDARD.encode(b"PDFDATA\xff")}))
        .await;

    let email = mailbox.message("msg1=").await.unwrap();
    assert_eq!(email.from, "iO <notificaciones@io.pe>");
    assert_eq!(email.subject, "Consumo");
    assert_eq!(email.body, "<p>hola</p>");
    assert_eq!(to_iso(email.received_at.unwrap()), "2026-07-14T15:00:05.000Z");
    assert_eq!(email.attachments.len(), 1);
    assert_eq!(email.attachments[0].filename, "estado.pdf");
    assert_eq!(email.attachments[0].data, b"PDFDATA\xff");
}

#[tokio::test]
async fn outlook_un_adjunto_sin_bytes_es_un_error() {
    let (server, mailbox) = mailbox(Provider::Outlook).await;
    get(
        &server,
        "/me/messages/m",
        json!({"attachments": [{"id": "a", "name": "x.pdf", "contentType": "application/pdf"}]}),
    )
    .await;
    get(&server, "/me/messages/m/attachments/a", json!({})).await;
    assert!(matches!(mailbox.message("m").await, Err(Error::BadResponse(_))));
}

#[tokio::test]
async fn outlook_entrega_el_token_rotado_para_guardarlo() {
    let server = MockServer::start().await;
    token(&server, 200, json!({"access_token": "acceso", "refresh_token": "rotado", "expires_in": 3599})).await;
    get(&server, "/me", json!({"mail": "ana@example.com", "userPrincipalName": "otra@example.com"})).await;
    let mailbox = Mailbox::new(app(Provider::Outlook, &server), "guardado");
    assert_eq!(mailbox.refresh_token().await, "guardado");
    assert_eq!(mailbox.email().await.unwrap(), "ana@example.com");
    assert_eq!(mailbox.refresh_token().await, "rotado");
}
