//! Flujo completo contra un proveedor simulado. "Abrir el navegador" es visitar la dirección de retorno.

mod common;

use caudal_net::oauth::{authorize, LOGIN_TIMEOUT};
use caudal_net::{Error, Mailbox, Provider, Retry};
use common::*;
use serde_json::json;
use std::sync::mpsc;
use std::time::Duration;
use tokio::io::AsyncWriteExt;
use tokio::net::TcpStream;
use url::Url;
use wiremock::matchers::{header, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

/// Vuelve a la app como lo haría el navegador. `localhost` se cambia por la IP para no depender del sistema.
fn return_url(authorize_url: &Url, params: &[(&str, &str)]) -> Url {
    let mut back = Url::parse(&param(authorize_url, "redirect_uri").unwrap()).unwrap();
    back.set_host(Some("127.0.0.1")).unwrap();
    back.query_pairs_mut().extend_pairs(params);
    back
}

/// Navegador de prueba: responde con esos parámetros y deja la página final en el canal.
fn browser(
    params: Vec<(&'static str, String)>,
) -> (impl FnOnce(&Url) -> std::io::Result<()>, mpsc::Receiver<(u16, String)>) {
    let (tx, rx) = mpsc::channel();
    let open = move |url: &Url| {
        let state = param(url, "state").unwrap();
        let params: Vec<(&str, &str)> =
            params.iter().map(|(k, v)| (*k, if v == "{state}" { state.as_str() } else { v.as_str() })).collect();
        let back = return_url(url, &params);
        tokio::spawn(async move {
            let page = reqwest::get(back).await.unwrap();
            let _ = tx.send((page.status().as_u16(), page.text().await.unwrap()));
        });
        Ok(())
    };
    (open, rx)
}

fn accepts() -> Vec<(&'static str, String)> {
    vec![("state", "{state}".into()), ("code", "codigo/1".into())]
}

async fn page(rx: mpsc::Receiver<(u16, String)>) -> (u16, String) {
    tokio::task::spawn_blocking(move || rx.recv_timeout(Duration::from_secs(5)).unwrap()).await.unwrap()
}

#[tokio::test]
async fn conecta_gmail_de_principio_a_fin() {
    let server = MockServer::start().await;
    token(
        &server,
        200,
        json!({
            "access_token": "acceso", "refresh_token": "renovacion", "expires_in": 3599,
            "scope": "https://www.googleapis.com/auth/gmail.readonly", "token_type": "Bearer",
        }),
    )
    .await;
    Mock::given(method("GET"))
        .and(path("/me/profile"))
        .and(header("authorization", "Bearer acceso"))
        .respond_with(ok(json!({"emailAddress": "ana@example.com", "messagesTotal": 3})))
        .mount(&server)
        .await;

    let app = app(Provider::Gmail, &server);
    let (open, shown) = browser(accepts());
    let mut challenge = String::new();
    let mut redirect = String::new();
    let tokens = authorize(&app, LOGIN_TIMEOUT, |url: &Url| {
        challenge = param(url, "code_challenge").unwrap();
        redirect = param(url, "redirect_uri").unwrap();
        open(url)
    })
    .await
    .unwrap();
    assert_eq!(tokens.refresh_token, "renovacion");

    let (status, html) = page(shown).await;
    assert_eq!(status, 200);
    assert!(html.contains("Ya puedes cerrar esta pestaña"));
    assert!(!html.contains("codigo"));

    let exchange = form(&requests(&server, "/token").await[0]);
    assert_eq!(field(&exchange, "grant_type").as_deref(), Some("authorization_code"));
    assert_eq!(field(&exchange, "code").as_deref(), Some("codigo/1"));
    assert_eq!(field(&exchange, "client_secret").as_deref(), Some("secreto-de-prueba"));
    assert_eq!(field(&exchange, "redirect_uri"), Some(redirect));
    assert_eq!(field(&exchange, "code_verifier").map(|v| s256(&v)), Some(challenge));

    // El acceso recién obtenido se usa sin renovar.
    let mailbox = Mailbox::from_tokens(app, tokens);
    assert_eq!(mailbox.email().await.unwrap(), "ana@example.com");
    assert_eq!(requests(&server, "/token").await.len(), 1);
}

fn s256(verifier: &str) -> String {
    use base64::prelude::{Engine, BASE64_URL_SAFE_NO_PAD};
    use sha2::{Digest, Sha256};
    BASE64_URL_SAFE_NO_PAD.encode(Sha256::digest(verifier))
}

#[tokio::test]
async fn conecta_outlook_de_principio_a_fin_sin_secreto() {
    let server = MockServer::start().await;
    token(&server, 200, json!({"access_token": "acceso", "refresh_token": "renovacion", "expires_in": 3599})).await;
    Mock::given(method("GET"))
        .and(path("/me"))
        .and(header("authorization", "Bearer acceso"))
        .respond_with(ok(json!({"mail": null, "userPrincipalName": "ana@outlook.example"})))
        .mount(&server)
        .await;

    let app = app(Provider::Outlook, &server);
    let (open, shown) = browser(accepts());
    let mut redirect = String::new();
    let tokens = authorize(&app, LOGIN_TIMEOUT, |url: &Url| {
        redirect = param(url, "redirect_uri").unwrap();
        open(url)
    })
    .await
    .unwrap();

    assert!(redirect.starts_with("http://localhost:"), "{redirect}");
    assert_eq!(page(shown).await.0, 200);
    let exchange = form(&requests(&server, "/token").await[0]);
    assert_eq!(field(&exchange, "client_secret"), None);
    assert_eq!(field(&exchange, "redirect_uri"), Some(redirect));
    assert!(field(&exchange, "scope").unwrap().contains("Mail.Read"));
    assert_eq!(Mailbox::from_tokens(app, tokens).email().await.unwrap(), "ana@outlook.example");
}

#[tokio::test]
async fn un_state_incorrecto_no_canjea_nada() {
    let server = MockServer::start().await;
    let (open, shown) = browser(vec![("state", "falso".into()), ("code", "robado".into())]);
    let result = authorize(&app(Provider::Gmail, &server), LOGIN_TIMEOUT, open).await;
    assert!(matches!(result, Err(Error::StateMismatch)));
    assert_eq!(page(shown).await.0, 400);
    assert!(requests(&server, "/token").await.is_empty());
}

#[tokio::test]
async fn la_persona_rechaza_el_permiso() {
    let server = MockServer::start().await;
    let (open, shown) = browser(vec![("error", "access_denied".into()), ("state", "{state}".into())]);
    let result = authorize(&app(Provider::Outlook, &server), LOGIN_TIMEOUT, open).await;
    assert!(matches!(result, Err(Error::Denied)));
    let (status, html) = page(shown).await;
    assert_eq!(status, 400);
    assert!(html.contains("rechazó el permiso"));
    assert!(requests(&server, "/token").await.is_empty());
}

#[tokio::test]
async fn acepta_sin_dar_lectura_del_correo() {
    let server = MockServer::start().await;
    token(&server, 200, json!({"access_token": "a", "refresh_token": "r", "scope": "openid"})).await;
    let (open, _shown) = browser(accepts());
    let result = authorize(&app(Provider::Gmail, &server), LOGIN_TIMEOUT, open).await;
    assert!(matches!(result, Err(Error::MissingPermission(Provider::Gmail))));
}

#[tokio::test]
async fn sin_token_de_renovacion_no_queda_conectado() {
    let server = MockServer::start().await;
    token(&server, 200, json!({"access_token": "a", "expires_in": 3599})).await;
    let (open, _shown) = browser(accepts());
    let result = authorize(&app(Provider::Gmail, &server), LOGIN_TIMEOUT, open).await;
    assert!(matches!(result, Err(Error::BadResponse(_))));
}

#[tokio::test]
async fn ignora_el_icono_y_las_conexiones_mudas() {
    let server = MockServer::start().await;
    token(&server, 200, json!({"access_token": "a", "refresh_token": "r"})).await;
    let app = app(Provider::Gmail, &server);
    let tokens = authorize(&app, LOGIN_TIMEOUT, |url: &Url| {
        let icon = return_url(url, &[]).join("/favicon.ico").unwrap();
        let back = return_url(url, &[("state", &param(url, "state").unwrap()), ("code", "c")]);
        tokio::spawn(async move {
            // Conexión anticipada del navegador que se queda abierta sin pedir nada.
            let _idle = TcpStream::connect(("127.0.0.1", back.port().unwrap())).await.unwrap();
            assert_eq!(reqwest::get(icon).await.unwrap().status(), 404);
            // La petición puede llegar partida en varios paquetes.
            let mut slow = TcpStream::connect(("127.0.0.1", back.port().unwrap())).await.unwrap();
            let request = format!("GET {}?{} HTTP/1.1\r\nHost: x\r\n\r\n", back.path(), back.query().unwrap());
            for piece in request.as_bytes().chunks(20) {
                slow.write_all(piece).await.unwrap();
                slow.flush().await.unwrap();
                tokio::time::sleep(Duration::from_millis(2)).await;
            }
            tokio::time::sleep(Duration::from_secs(5)).await;
        });
        Ok(())
    })
    .await
    .unwrap();
    assert_eq!(tokens.refresh_token, "r");
}

#[tokio::test]
async fn se_acaba_el_tiempo() {
    let server = MockServer::start().await;
    let result = authorize(&app(Provider::Gmail, &server), Duration::from_millis(50), |_: &Url| Ok(())).await;
    assert!(matches!(result, Err(Error::LoginTimeout)));
}

#[tokio::test]
async fn cancelar_suelta_el_puerto() {
    let server = MockServer::start().await;
    let app = app(Provider::Gmail, &server);
    let mut port = 0;
    tokio::select! {
        _ = authorize(&app, LOGIN_TIMEOUT, |url: &Url| { port = return_url(url, &[]).port().unwrap(); Ok(()) }) => panic!("nadie respondió"),
        () = tokio::time::sleep(Duration::from_millis(50)) => {}
    }
    assert!(TcpStream::connect(("127.0.0.1", port)).await.is_err());
}

#[tokio::test]
async fn avisa_si_no_se_pudo_abrir_el_navegador() {
    let server = MockServer::start().await;
    let failed = |_: &Url| Err(std::io::Error::other("sin navegador"));
    let result = authorize(&app(Provider::Gmail, &server), LOGIN_TIMEOUT, failed).await;
    assert!(matches!(result, Err(Error::Browser(_))));
}

#[tokio::test]
async fn renueva_y_conserva_o_reemplaza_el_token() {
    let server = MockServer::start().await;
    token(&server, 200, json!({"access_token": "nuevo", "expires_in": 3599})).await;
    let tokens = app(Provider::Gmail, &server).refresh("guardado", Retry::default()).await.unwrap();
    assert_eq!(tokens.refresh_token, "guardado");
    let sent = form(&requests(&server, "/token").await[0]);
    assert_eq!(field(&sent, "grant_type").as_deref(), Some("refresh_token"));
    assert_eq!(field(&sent, "refresh_token").as_deref(), Some("guardado"));

    let server = MockServer::start().await;
    token(&server, 200, json!({"access_token": "nuevo", "refresh_token": "rotado"})).await;
    let tokens = app(Provider::Outlook, &server).refresh("guardado", Retry::default()).await.unwrap();
    assert_eq!(tokens.refresh_token, "rotado");
}

#[tokio::test]
async fn invalid_grant_pide_volver_a_conectar_sin_reintentar() {
    let server = MockServer::start().await;
    token(&server, 400, json!({"error": "invalid_grant", "error_description": "Token has been expired or revoked."}))
        .await;
    let error = app(Provider::Gmail, &server).refresh("token-muerto", FAST).await.unwrap_err();
    assert!(matches!(&error, Error::Reconnect { provider: Provider::Gmail, code } if code == "invalid_grant"));
    assert!(error.to_string().contains("Vuelve a conectar"));
    assert!(!format!("{error:?}").contains("token-muerto"));
    assert_eq!(requests(&server, "/token").await.len(), 1);
}

#[tokio::test]
async fn un_fallo_pasajero_al_renovar_se_reintenta() {
    let server = MockServer::start().await;
    Mock::given(path("/token")).respond_with(ResponseTemplate::new(503)).up_to_n_times(2).mount(&server).await;
    token(&server, 200, json!({"access_token": "nuevo"})).await;
    assert!(app(Provider::Outlook, &server).refresh("r", FAST).await.is_ok());

    let server = MockServer::start().await;
    token(&server, 503, json!({})).await;
    let error = app(Provider::Outlook, &server).refresh("r", FAST).await.unwrap_err();
    assert!(matches!(error, Error::Server { status: 503, .. }));
}
