//! Conexión OAuth de aplicación instalada: PKCE (S256) y respuesta en un puerto local.
//!
//! Reglas de cada proveedor, revisadas en su documentación oficial (diciembre de 2026):
//! - Google: <https://developers.google.com/identity/protocols/oauth2/native-app>
//! - Microsoft: <https://learn.microsoft.com/entra/identity-platform/v2-oauth2-auth-code-flow> y
//!   <https://learn.microsoft.com/entra/identity-platform/reply-url>

use crate::http::{self, Reply};
use crate::{Error, Provider, Result, Retry};
use base64::prelude::{Engine, BASE64_URL_SAFE_NO_PAD};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::fmt;
use std::net::Ipv4Addr;
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinSet;
use url::Url;

/// Plazo razonable para iniciar sesión, pasar el segundo factor y aceptar.
pub const LOGIN_TIMEOUT: Duration = Duration::from_secs(5 * 60);

const HTTP_TIMEOUT: Duration = Duration::from_secs(30);
const GMAIL_SCOPE: &str = "https://www.googleapis.com/auth/gmail.readonly";
const OUTLOOK_SCOPE: &str =
    "offline_access https://graph.microsoft.com/Mail.Read https://graph.microsoft.com/User.Read";

/// Direcciones del proveedor. Solo se cambian en las pruebas, para apuntar a un servidor simulado.
#[derive(Debug, Clone)]
pub struct Endpoints {
    pub authorize: Url,
    pub token: Url,
    /// Raíz del buzón, la que contiene `messages`.
    pub api: Url,
}

impl Endpoints {
    pub fn of(provider: Provider) -> Self {
        let (authorize, token, api) = match provider {
            Provider::Gmail => (
                "https://accounts.google.com/o/oauth2/v2/auth",
                "https://oauth2.googleapis.com/token",
                "https://gmail.googleapis.com/gmail/v1/users/me",
            ),
            Provider::Outlook => (
                "https://login.microsoftonline.com/common/oauth2/v2.0/authorize",
                "https://login.microsoftonline.com/common/oauth2/v2.0/token",
                "https://graph.microsoft.com/v1.0/me",
            ),
        };
        let url = |s: &str| Url::parse(s).expect("dirección fija válida");
        Self { authorize: url(authorize), token: url(token), api: url(api) }
    }
}

/// La credencial que la persona creó en Google Cloud o en Azure.
#[derive(Clone)]
pub struct MailApp {
    pub(crate) provider: Provider,
    pub(crate) endpoints: Endpoints,
    pub(crate) http: reqwest::Client,
    client_id: String,
    client_secret: Option<String>,
}

impl fmt::Debug for MailApp {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MailApp").field("provider", &self.provider).finish_non_exhaustive()
    }
}

impl MailApp {
    /// Google entrega un secreto también a las apps de escritorio. No es confidencial de verdad (vive en el equipo
    /// de cada persona), pero su servidor lo puede exigir al canjear el código.
    pub fn gmail(client_id: &str, client_secret: Option<&str>) -> Result<Self> {
        Self::new(Provider::Gmail, client_id, client_secret)
    }

    /// Microsoft no admite secreto en apps de escritorio: es un cliente público.
    pub fn outlook(client_id: &str) -> Result<Self> {
        Self::new(Provider::Outlook, client_id, None)
    }

    fn new(provider: Provider, client_id: &str, client_secret: Option<&str>) -> Result<Self> {
        let client_id = client_id.trim();
        if client_id.is_empty() {
            return Err(Error::Config(format!("Falta el ID de cliente de {} en Ajustes.", provider.company())));
        }
        Ok(Self {
            provider,
            endpoints: Endpoints::of(provider),
            http: http::client(HTTP_TIMEOUT)?,
            client_id: client_id.to_owned(),
            client_secret: client_secret.map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned),
        })
    }

    pub fn with_endpoints(mut self, endpoints: Endpoints) -> Self {
        self.endpoints = endpoints;
        self
    }

    pub fn provider(&self) -> Provider {
        self.provider
    }

    /// Google recomienda la IP literal. Microsoft solo ignora el puerto si la redirección registrada es
    /// `http://localhost`: con `127.0.0.1` y un puerto libre respondería AADSTS50011.
    fn redirect_uri(&self, port: u16) -> String {
        match self.provider {
            Provider::Gmail => format!("http://127.0.0.1:{port}"),
            Provider::Outlook => format!("http://localhost:{port}"),
        }
    }

    fn scope(&self) -> &'static str {
        match self.provider {
            Provider::Gmail => GMAIL_SCOPE,
            Provider::Outlook => OUTLOOK_SCOPE,
        }
    }

    fn authorize_url(&self, redirect_uri: &str, state: &str, verifier: &str) -> Url {
        let challenge = BASE64_URL_SAFE_NO_PAD.encode(Sha256::digest(verifier));
        let mut url = self.endpoints.authorize.clone();
        url.query_pairs_mut()
            .append_pair("client_id", &self.client_id)
            .append_pair("redirect_uri", redirect_uri)
            .append_pair("response_type", "code")
            .append_pair("scope", self.scope())
            .append_pair("state", state)
            .append_pair("code_challenge", &challenge)
            .append_pair("code_challenge_method", "S256")
            .extend_pairs(match self.provider {
                Provider::Gmail => [("access_type", "offline"), ("prompt", "consent")],
                // Sin `select_account`, Microsoft entraría sin preguntar con la sesión que ya esté abierta.
                Provider::Outlook => [("response_mode", "query"), ("prompt", "select_account")],
            });
        url
    }

    async fn request_token(&self, grant: &[(&str, &str)], retry: Retry) -> Result<TokenResponse> {
        let mut form = grant.to_vec();
        form.push(("client_id", &self.client_id));
        if let Some(secret) = &self.client_secret {
            form.push(("client_secret", secret));
        }
        if self.provider == Provider::Outlook {
            form.push(("scope", self.scope()));
        }
        let reply = http::send(self.http.post(self.endpoints.token.clone()).form(&form), retry).await?;
        if !reply.status.is_success() {
            return Err(token_error(self.provider, &reply));
        }
        reply.json("obtener el permiso")
    }

    /// Cambia el token de renovación por uno de acceso. Si el proveedor entrega otro de renovación, el resultado
    /// trae el nuevo.
    pub async fn refresh(&self, refresh_token: &str, retry: Retry) -> Result<Tokens> {
        let grant = [("grant_type", "refresh_token"), ("refresh_token", refresh_token)];
        let response = self.request_token(&grant, retry).await?;
        Tokens::from_response(response, Some(refresh_token)).ok_or(Error::BadResponse("obtener el permiso"))
    }
}

/// Permiso vigente sobre un buzón. Lo único que hay que guardar (en el llavero) es `refresh_token`.
#[derive(Clone)]
pub struct Tokens {
    pub refresh_token: String,
    pub(crate) access_token: String,
    pub(crate) expires_at: Instant,
}

impl fmt::Debug for Tokens {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Tokens").finish_non_exhaustive()
    }
}

#[derive(Deserialize)]
struct TokenResponse {
    access_token: String,
    refresh_token: Option<String>,
    expires_in: Option<u64>,
    scope: Option<String>,
}

impl Tokens {
    fn from_response(r: TokenResponse, previous: Option<&str>) -> Option<Self> {
        // Un minuto de margen para que no caduque a mitad de una consulta.
        let lifetime = Duration::from_secs(r.expires_in.unwrap_or(3600).min(86_400).saturating_sub(60));
        Some(Self {
            refresh_token: r.refresh_token.or_else(|| previous.map(str::to_owned))?,
            access_token: r.access_token,
            expires_at: Instant::now() + lifetime,
        })
    }
}

/// Pide permiso en el navegador y espera la respuesta en un puerto local libre.
///
/// `open_browser` recibe la dirección que hay que abrir en el navegador del sistema (los proveedores rechazan las
/// vistas web incrustadas). Para cancelar basta con soltar el futuro: el puerto se cierra con él.
pub async fn authorize(
    app: &MailApp,
    timeout: Duration,
    open_browser: impl FnOnce(&Url) -> std::io::Result<()>,
) -> Result<Tokens> {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
    let redirect_uri = app.redirect_uri(listener.local_addr()?.port());
    let (state, verifier) = (random_token(), random_token());

    open_browser(&app.authorize_url(&redirect_uri, &state, &verifier)).map_err(Error::Browser)?;
    let code =
        tokio::time::timeout(timeout, wait_for_code(&listener, &state)).await.map_err(|_| Error::LoginTimeout)??;
    drop(listener);

    let grant = [
        ("grant_type", "authorization_code"),
        ("code", code.as_str()),
        ("code_verifier", verifier.as_str()),
        ("redirect_uri", redirect_uri.as_str()),
    ];
    // El código sirve una sola vez: no se reintenta.
    let response = app.request_token(&grant, Retry::NONE).await?;
    // Google deja aceptar sin conceder todo lo pedido; la respuesta dice qué se concedió.
    if app.provider == Provider::Gmail && response.scope.as_ref().is_some_and(|s| !s.contains(GMAIL_SCOPE)) {
        return Err(Error::MissingPermission(app.provider));
    }
    Tokens::from_response(response, None).ok_or(Error::BadResponse("obtener un permiso permanente"))
}

/// 256 bits al azar en 43 caracteres: cumple el mínimo de PKCE y sirve de `state`.
fn random_token() -> String {
    BASE64_URL_SAFE_NO_PAD.encode(rand::random::<[u8; 32]>())
}

async fn wait_for_code(listener: &TcpListener, state: &str) -> Result<String> {
    // Los navegadores abren conexiones de más que nunca envían nada: cada una se lee por separado.
    let mut requests = JoinSet::new();
    loop {
        tokio::select! {
            accepted = listener.accept() => {
                requests.spawn(read_target(accepted?.0));
            }
            Some(read) = requests.join_next() => {
                let Ok(Some((stream, target))) = read else { continue };
                let Some(answer) = read_answer(&target, state) else {
                    respond(stream, "404 Not Found", "Nada por aquí", "Esta dirección solo sirve para conectar el correo.").await;
                    continue;
                };
                match &answer {
                    Ok(_) => respond(stream, "200 OK", "Listo", "Ya puedes cerrar esta pestaña y volver a Caudal.").await,
                    Err(e) => {
                        let text = format!("{e} Ya puedes cerrar esta pestaña.");
                        respond(stream, "400 Bad Request", "No se conectó el correo", &text).await;
                    }
                }
                return answer;
            }
        }
    }
}

/// Lee la petición completa y devuelve la ruta de su primera línea (`GET /?code=... HTTP/1.1`).
async fn read_target(mut stream: TcpStream) -> Option<(TcpStream, String)> {
    const MAX_REQUEST: usize = 32 * 1024;
    let mut buffer = Vec::new();
    while !buffer.windows(4).any(|w| w == b"\r\n\r\n") {
        if buffer.len() > MAX_REQUEST || stream.read_buf(&mut buffer).await.ok()? == 0 {
            return None;
        }
    }
    let request = String::from_utf8_lossy(&buffer);
    let target = request.strip_prefix("GET ")?.split(' ').next()?.to_owned();
    Some((stream, target))
}

/// `None` si la petición no es la respuesta del proveedor (el ícono de la página, por ejemplo).
fn read_answer(target: &str, state: &str) -> Option<Result<String>> {
    let url = Url::parse("http://127.0.0.1").ok()?.join(target).ok()?;
    let param = |name: &str| url.query_pairs().find(|(k, _)| k == name).map(|(_, v)| v.into_owned());
    let (code, error) = (param("code"), param("error"));
    if url.path() != "/" || (code.is_none() && error.is_none()) {
        return None;
    }
    if param("state").as_deref() != Some(state) {
        return Some(Err(Error::StateMismatch));
    }
    Some(match (error.as_deref(), code) {
        (None, Some(code)) => Ok(code),
        (Some("access_denied"), _) => Err(Error::Denied),
        (error, _) => Err(Error::Config(format!(
            "El proveedor rechazó la conexión ({}). Revisa la credencial en Ajustes.",
            plain_code(error.unwrap_or_default())
        ))),
    })
}

/// Página final. Ignora los fallos: si la persona ya cerró la pestaña, la conexión sigue su curso.
async fn respond(mut stream: TcpStream, status: &str, title: &str, text: &str) {
    let page = format!(
        "<!doctype html><html lang=\"es\"><meta charset=\"utf-8\"><title>Caudal</title>\
         <style>body{{font:18px system-ui;max-width:32rem;margin:20vh auto;padding:0 1rem;color-scheme:light dark}}</style>\
         <h1>{title}</h1><p>{text}</p></html>"
    );
    let head = format!(
        "HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\n\
         Cache-Control: no-store\r\nReferrer-Policy: no-referrer\r\nConnection: close\r\n\r\n",
        page.len()
    );
    let _ = stream.write_all((head + &page).as_bytes()).await;
    let _ = stream.shutdown().await;
}

#[derive(Deserialize, Default)]
struct TokenFailure {
    #[serde(default)]
    error: String,
    #[serde(default)]
    error_description: String,
}

/// Separa "hay que volver a conectar" de una credencial mal puesta y de un fallo pasajero.
fn token_error(provider: Provider, reply: &Reply) -> Error {
    let TokenFailure { error, error_description } = serde_json::from_slice(&reply.body).unwrap_or_default();
    let aadsts = microsoft_code(&error_description);
    if needs_reconnect(&error, aadsts.as_deref()) {
        return Error::Reconnect { provider, code: aadsts.unwrap_or_else(|| plain_code(&error)) };
    }
    if reply.status == 429 {
        return Error::Busy;
    }
    let config = |m: &str| Error::Config(m.to_owned());
    match (error.as_str(), aadsts.as_deref()) {
        (_, Some("AADSTS7000218")) => config(
            "Azure trata tu app como web. En Autenticación, registra http://localhost en la plataforma \
             \"Aplicaciones móviles y de escritorio\".",
        ),
        ("invalid_request", _) if error_description.contains("client_secret") => {
            config("Google pide también el secreto del cliente. Cópialo en Ajustes junto al ID.")
        }
        ("invalid_client" | "unauthorized_client" | "deleted_client", _) => {
            config("La credencial no es válida. Revisa en Ajustes el ID de cliente y, si es de Google, el secreto.")
        }
        _ => Error::Server { action: "obtener el permiso", status: reply.status.as_u16() },
    }
}

/// Códigos de Microsoft que significan que el permiso murió: 70008 y 700082 caducó, 50173 cambió la contraseña,
/// 70000 permiso inválido, 65001 falta el consentimiento, 50076 y 50079 piden segundo factor, 50078 otra sesión.
fn needs_reconnect(error: &str, aadsts: Option<&str>) -> bool {
    const CODES: [&str; 8] = [
        "AADSTS70008",
        "AADSTS700082",
        "AADSTS50173",
        "AADSTS70000",
        "AADSTS65001",
        "AADSTS50076",
        "AADSTS50078",
        "AADSTS50079",
    ];
    matches!(error, "invalid_grant" | "interaction_required" | "consent_required")
        || aadsts.is_some_and(|c| CODES.contains(&c))
}

/// Primer código `AADSTS<número>` de la descripción. El resto del texto se descarta: puede llevar datos de la cuenta.
fn microsoft_code(description: &str) -> Option<String> {
    let rest = &description[description.find("AADSTS")? + "AADSTS".len()..];
    let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
    (!digits.is_empty()).then(|| format!("AADSTS{digits}"))
}

/// Deja solo lo que puede tener un código de OAuth, para no mostrar texto ajeno.
fn plain_code(code: &str) -> String {
    code.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '_').take(60).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn failure(status: u16, body: &str) -> Error {
        let status = reqwest::StatusCode::from_u16(status).unwrap();
        token_error(Provider::Outlook, &Reply { status, body: body.into() })
    }

    fn query(url: &Url) -> HashMap<String, String> {
        url.query_pairs().into_owned().collect()
    }

    #[test]
    fn la_url_de_google_pide_acceso_permanente_de_solo_lectura() {
        let app = MailApp::gmail(" id-de-prueba ", Some("secreto")).unwrap();
        let url = app.authorize_url("http://127.0.0.1:9004", "un-state", "verificador");
        let q = query(&url);
        assert_eq!(url.host_str(), Some("accounts.google.com"));
        assert_eq!(q["client_id"], "id-de-prueba");
        assert_eq!(q["access_type"], "offline");
        assert_eq!(q["prompt"], "consent");
        assert_eq!(q["scope"], "https://www.googleapis.com/auth/gmail.readonly");
        assert_eq!(q["state"], "un-state");
        assert_eq!(q["redirect_uri"], "http://127.0.0.1:9004");
        assert!(!url.as_str().contains("secreto"));
    }

    #[test]
    fn la_url_de_microsoft_usa_common_y_localhost() {
        let app = MailApp::outlook("id").unwrap();
        let url = app.authorize_url(&app.redirect_uri(5000), "s", "v");
        let q = query(&url);
        assert_eq!(url.path(), "/common/oauth2/v2.0/authorize");
        assert_eq!(q["redirect_uri"], "http://localhost:5000");
        for scope in ["offline_access", "Mail.Read", "User.Read"] {
            assert!(q["scope"].contains(scope), "{scope}");
        }
    }

    #[test]
    fn el_reto_pkce_coincide_con_el_ejemplo_del_rfc_7636() {
        let app = MailApp::gmail("id", None).unwrap();
        let url = app.authorize_url("http://127.0.0.1:1", "s", "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk");
        assert_eq!(query(&url)["code_challenge"], "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM");
        assert_eq!(query(&url)["code_challenge_method"], "S256");
        assert_eq!(random_token().len(), 43);
        assert_ne!(random_token(), random_token());
    }

    #[test]
    fn sin_id_de_cliente_no_se_intenta_nada() {
        assert!(matches!(MailApp::gmail("  ", None), Err(Error::Config(m)) if m.contains("Google")));
    }

    #[test]
    fn reconoce_un_permiso_muerto() {
        let reconnect = |body: &str| match failure(400, body) {
            Error::Reconnect { code, .. } => code,
            other => panic!("{other:?}"),
        };
        assert_eq!(
            reconnect(r#"{"error":"invalid_grant","error_description":"Token has been expired"}"#),
            "invalid_grant"
        );
        assert_eq!(
            reconnect(r#"{"error":"invalid_grant","error_description":"AADSTS70008: expired for ana@example.com"}"#),
            "AADSTS70008"
        );
        assert_eq!(reconnect(r#"{"error":"otro","error_description":"AADSTS50173: revoked"}"#), "AADSTS50173");
        assert_eq!(reconnect(r#"{"error":"interaction_required"}"#), "interaction_required");
    }

    #[test]
    fn una_credencial_mala_o_un_fallo_pasajero_no_piden_reconectar() {
        assert!(matches!(failure(401, r#"{"error":"invalid_client"}"#), Error::Config(_)));
        // 7000218 empieza igual que 70000, que sí pide reconectar.
        let web = r#"{"error":"invalid_client","error_description":"AADSTS7000218: The request body must contain"}"#;
        assert!(matches!(failure(401, web), Error::Config(m) if m.contains("localhost")));
        let secret = r#"{"error":"invalid_request","error_description":"client_secret is missing."}"#;
        assert!(matches!(failure(400, secret), Error::Config(m) if m.contains("secreto")));
        assert!(matches!(failure(503, "busy"), Error::Server { status: 503, .. }));
        assert!(matches!(failure(429, ""), Error::Busy));
    }

    #[test]
    fn distingue_la_respuesta_de_otras_visitas() {
        assert!(read_answer("/favicon.ico", "s").is_none());
        assert!(read_answer("/", "s").is_none());
        assert!(read_answer("/otra?code=x&state=s", "s").is_none());
        assert_eq!(read_answer("/?state=s&code=a%2Fb&scope=x", "s").unwrap().unwrap(), "a/b");
        assert!(matches!(read_answer("/?code=x", "s"), Some(Err(Error::StateMismatch))));
        assert!(matches!(read_answer("/?error=access_denied&state=s", "s"), Some(Err(Error::Denied))));
        assert!(matches!(read_answer("/?error=access_denied&state=otro", "s"), Some(Err(Error::StateMismatch))));
        let raro = read_answer("/?error=%3Cscript%3E&state=s", "s").unwrap().unwrap_err();
        assert!(!raro.to_string().contains('<'));
    }

    #[test]
    fn debug_no_muestra_secretos() {
        let app = MailApp::gmail("mi-id", Some("mi-secreto")).unwrap();
        let tokens = Tokens { refresh_token: "rt".into(), access_token: "at".into(), expires_at: Instant::now() };
        let text = format!("{app:?} {tokens:?}");
        for hidden in ["mi-id", "mi-secreto", "\"rt\"", "\"at\""] {
            assert!(!text.contains(hidden), "{text}");
        }
    }
}
