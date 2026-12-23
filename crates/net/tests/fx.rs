use caudal_core::dates::parse_date;
use caudal_core::money::FxRate;
use caudal_net::fx::{Sunat, SunatRate};
use caudal_net::{Error, Retry};
use serde_json::{json, Value};
use std::time::Duration;
use wiremock::matchers::{header, method, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn source(server: &MockServer) -> Sunat {
    Sunat {
        url: format!("{}/v1/tipo-cambio-sunat", server.uri()).parse().unwrap(),
        retry: Retry { attempts: 3, base: Duration::from_millis(1), max_wait: Duration::from_secs(1) },
        ..Sunat::default()
    }
}

async fn responding(response: ResponseTemplate) -> (MockServer, Sunat) {
    let server = MockServer::start().await;
    Mock::given(method("GET")).respond_with(response).mount(&server).await;
    let sunat = source(&server);
    (server, sunat)
}

async fn rate(body: Value) -> Result<Option<SunatRate>, Error> {
    let (_server, sunat) = responding(ResponseTemplate::new(200).set_body_json(body)).await;
    sunat.rate(parse_date("2026-07-20").unwrap()).await
}

fn expected(date: &str, buy: &str, sell: &str) -> Option<SunatRate> {
    Some(SunatRate {
        date: parse_date(date).unwrap(),
        buy: FxRate::parse(buy).unwrap(),
        sell: FxRate::parse(sell).unwrap(),
    })
}

#[tokio::test]
async fn devuelve_compra_y_venta_de_la_fecha() {
    // Forma real de la respuesta: los montos llegan como números.
    let body = json!({"origen": "SUNAT", "compra": 3.402, "venta": 3.408, "moneda": "USD", "fecha": "2026-07-20"});
    assert_eq!(rate(body).await.unwrap(), expected("2026-07-20", "3.4020", "3.4080"));
    let text = json!({"compra": "3.7000", "venta": "3.7550", "fecha": "2026-07-17"});
    assert_eq!(rate(text).await.unwrap(), expected("2026-07-17", "3.7", "3.755"));
    let undated = json!({"compra": 3.7, "venta": 3.75});
    assert_eq!(rate(undated).await.unwrap(), expected("2026-07-20", "3.7", "3.75"));
}

#[tokio::test]
async fn pide_la_fecha_y_manda_el_token_si_lo_hay() {
    let server = MockServer::start().await;
    Mock::given(query_param("fecha", "2026-07-20"))
        .and(header("authorization", "Bearer mi-token"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"compra": 3.7, "venta": 3.75})))
        .expect(1)
        .mount(&server)
        .await;
    let sunat = Sunat { token: Some("mi-token".into()), ..source(&server) };
    assert!(sunat.rate(parse_date("2026-07-20").unwrap()).await.unwrap().is_some());
    assert!(!format!("{sunat:?}").contains("mi-token"));
}

#[tokio::test]
async fn sin_dato_para_esa_fecha_no_es_un_error() {
    let not_found = ResponseTemplate::new(404).set_body_json(json!({"message": "Not found"}));
    let (_server, sunat) = responding(not_found).await;
    assert_eq!(sunat.rate(parse_date("2030-01-01").unwrap()).await.unwrap(), None);
}

#[tokio::test]
async fn corta_si_el_servicio_no_responde_a_tiempo() {
    let (server, sunat) = responding(ResponseTemplate::new(200).set_delay(Duration::from_secs(5))).await;
    let sunat = Sunat { timeout: Duration::from_millis(100), ..sunat };
    let started = std::time::Instant::now();
    let result = sunat.rate(parse_date("2026-07-20").unwrap()).await;
    assert!(matches!(result, Err(Error::Timeout)), "{result:?}");
    assert!(started.elapsed() < Duration::from_secs(2));
    assert_eq!(server.received_requests().await.unwrap().len(), 1, "un tiempo agotado no se reintenta");
}

#[tokio::test]
async fn reintenta_el_limite_de_consultas_y_luego_se_rinde() {
    let server = MockServer::start().await;
    Mock::given(method("GET")).respond_with(ResponseTemplate::new(429)).up_to_n_times(1).mount(&server).await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"compra": 3.7, "venta": 3.75})))
        .mount(&server)
        .await;
    assert!(source(&server).rate(parse_date("2026-07-20").unwrap()).await.unwrap().is_some());

    let (_server, sunat) = responding(ResponseTemplate::new(429)).await;
    assert!(matches!(sunat.rate(parse_date("2026-07-20").unwrap()).await, Err(Error::Busy)));
    let (_server, sunat) = responding(ResponseTemplate::new(503)).await;
    assert!(matches!(sunat.rate(parse_date("2026-07-20").unwrap()).await, Err(Error::Server { status: 503, .. })));
}

#[tokio::test]
async fn rechaza_tasas_que_no_son_un_numero_positivo() {
    for bad in [
        json!({"compra": 0, "venta": 3.75}),
        json!({"compra": 3.7, "venta": "-3.75"}),
        json!({"compra": 3.7}),
        json!({"compra": "n/d", "venta": "n/d"}),
        json!([]),
    ] {
        assert!(matches!(rate(bad.clone()).await, Err(Error::BadResponse(_))), "{bad}");
    }
}
