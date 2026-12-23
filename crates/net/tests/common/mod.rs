#![allow(dead_code)]

use caudal_net::{Endpoints, MailApp, Mailbox, Provider, Retry};
use serde_json::{json, Value};
use std::time::Duration;
use url::Url;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, Request, ResponseTemplate};

pub const FAST: Retry = Retry { attempts: 3, base: Duration::from_millis(1), max_wait: Duration::from_secs(1) };

pub fn app(provider: Provider, server: &MockServer) -> MailApp {
    let app = match provider {
        Provider::Gmail => MailApp::gmail("id-de-prueba", Some("secreto-de-prueba")),
        Provider::Outlook => MailApp::outlook("id-de-prueba"),
    };
    let url = |p: &str| Url::parse(&format!("{}{p}", server.uri())).unwrap();
    app.unwrap().with_endpoints(Endpoints { authorize: url("/authorize"), token: url("/token"), api: url("/me") })
}

/// Buzón ya conectado contra un servidor simulado que renueva el acceso sin problemas.
pub async fn mailbox(provider: Provider) -> (MockServer, Mailbox) {
    let server = MockServer::start().await;
    token(&server, 200, json!({"access_token": "acceso", "expires_in": 3600})).await;
    let mailbox = Mailbox::new(app(provider, &server), "renovacion").with_retry(FAST);
    (server, mailbox)
}

pub async fn token(server: &MockServer, status: u16, body: Value) {
    Mock::given(method("POST"))
        .and(path("/token"))
        .respond_with(ResponseTemplate::new(status).set_body_json(body))
        .mount(server)
        .await;
}

pub fn ok(body: Value) -> ResponseTemplate {
    ResponseTemplate::new(200).set_body_json(body)
}

pub async fn requests(server: &MockServer, at: &str) -> Vec<Request> {
    server.received_requests().await.unwrap().into_iter().filter(|r| r.url.path() == at).collect()
}

pub fn param(url: &Url, name: &str) -> Option<String> {
    url.query_pairs().find(|(k, _)| k == name).map(|(_, v)| v.into_owned())
}

pub fn form(request: &Request) -> Vec<(String, String)> {
    url::form_urlencoded::parse(&request.body).into_owned().collect()
}

pub fn field(form: &[(String, String)], name: &str) -> Option<String> {
    form.iter().find(|(k, _)| k == name).map(|(_, v)| v.clone())
}
