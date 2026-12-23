//! Lectores de correos, estados de cuenta y recibos.
//!
//! Todo aquí es determinista y sin efectos: recibe texto o bytes y devuelve lo
//! que entendió. Guardar es trabajo de `services::ingest`.

mod account_statements;
pub mod bank_table;
mod bbva;
mod bcp;
mod card_statements;
mod cmr;
mod diners;
mod email_text;
mod ignore_rules;
mod interbank;
mod pdf;
mod receipts;
pub mod spanish_dates;

pub use account_statements::parse_account_statement;
pub use card_statements::parse_card_statement;
pub use email_text::email_text;
pub use pdf::SystemDeps;

use crate::dates::Period;
use crate::models::MovementKind;
use crate::money::{Cents, Currency};
use chrono::{DateTime, NaiveDate, Utc};
use serde::{Deserialize, Serialize};

/// Expresión regular que se compila una sola vez, escrita donde se usa.
macro_rules! re {
    ($pattern:expr) => {{
        static RE: std::sync::LazyLock<regex::Regex> =
            std::sync::LazyLock::new(|| regex::Regex::new($pattern).expect("expresión regular válida"));
        &*RE
    }};
}
use re;

/// Un correo ya decodificado, venga de Gmail, de Outlook o de un archivo .eml.
#[derive(Debug, Clone, Default)]
pub struct RawEmail {
    /// Cabecera `From` completa: "BCP <notificaciones@notificacionesbcp.com.pe>".
    pub from: String,
    pub subject: String,
    /// Cuerpo HTML; si el correo no trae HTML, el texto plano.
    pub body: String,
    /// Cuándo llegó al buzón. Solo se usa cuando el cuerpo no trae fecha propia.
    pub received_at: Option<DateTime<Utc>>,
    pub attachments: Vec<Attachment>,
    /// El buzón no pudo comprobar que lo mandó quien dice `from`: puede ser falso.
    pub unproven_sender: bool,
}

#[derive(Debug, Clone)]
pub struct Attachment {
    pub filename: String,
    pub content_type: String,
    pub data: Vec<u8>,
}

/// Un movimiento leído de un correo o de un estado de cuenta.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ParsedMovement {
    pub kind: MovementKind,
    pub amount: Cents,
    pub currency: Currency,
    pub counterparty: Option<String>,
    pub occurred_at: DateTime<Utc>,
    pub provider: String,
}

/// Los consumos de un estado de tarjeta.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CardContent {
    pub movements: Vec<ParsedMovement>,
    /// Lo que trae y no se pudo leer: hay que decírselo a la persona.
    pub notice: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReceiptLine {
    pub concept: String,
    pub amount: Cents,
}

/// Recibo de donación o pago. Nunca crea un movimiento: el dinero ya llega por
/// la notificación del banco.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedReceipt {
    pub issuer: String,
    pub receipt_number: String,
    pub received_on: NaiveDate,
    pub currency: Currency,
    pub total: Cents,
    pub lines: Vec<ReceiptLine>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AccountBank {
    Bcp,
    Interbank,
    /// De otro banco solo se lee su tabla.
    Other(String),
}

impl AccountBank {
    pub fn new(name: &str) -> Self {
        match crate::text::fold(name).as_str() {
            "bcp" => Self::Bcp,
            "interbank" => Self::Interbank,
            _ => Self::Other(name.trim().to_owned()),
        }
    }
    pub fn name(&self) -> &str {
        match self {
            Self::Bcp => "BCP",
            Self::Interbank => "Interbank",
            Self::Other(name) => name,
        }
    }
}

impl Serialize for AccountBank {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(self.name())
    }
}

/// Una línea de un estado de cuenta de ahorros. Positivo = abono.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatementLine {
    pub date: NaiveDate,
    pub description: String,
    pub amount: Cents,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccountStatement {
    pub bank: AccountBank,
    pub account: String,
    pub currency: Currency,
    pub period_start: NaiveDate,
    pub period_end: NaiveDate,
    /// Lo que había antes de la primera línea y después de la última. Una tabla
    /// puede no decirlo.
    pub balance: Option<(Cents, Cents)>,
    pub lines: Vec<StatementLine>,
    /// Viene de una tabla que la persona exportó: no es un mes cerrado, y dos
    /// pueden traer los mismos días.
    pub table: bool,
    /// La cuenta de Caudal que eligió la persona.
    pub account_id: Option<String>,
}

impl AccountStatement {
    pub fn period(&self) -> Period {
        Period::of_date(self.period_end)
    }
}

/// Lo que un parser necesita del mundo exterior; inyectable en las pruebas.
pub trait ParserDeps {
    /// Texto de un PDF con la disposición original (`pdftotext -layout`).
    fn pdf_layout(&self, pdf: &[u8], password: Option<&str>) -> Result<String, String>;
    /// Texto crudo de la primera página (`pdftotext -raw -f 1 -l 1`).
    fn pdf_raw_first_page(&self, pdf: &[u8]) -> Result<String, String>;
    /// Clave guardada para abrir los estados de cuenta de un banco.
    fn statement_secret(&self, provider: &str) -> Option<String>;
}

/// Qué se entendió de un correo.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// `notice`: lo que el documento trae y no se pudo leer.
    Movements { matched_by: String, movements: Vec<ParsedMovement>, notice: Option<String> },
    Receipt { matched_by: String, receipt: ParsedReceipt },
    /// Reconocido y deliberadamente no es un movimiento (compra rechazada, aviso de seguridad).
    Ignored { matched_by: String },
    /// Un parser lo reconoció pero no pudo leerlo.
    Failed { matched_by: String, reason: String },
    /// Nadie lo reconoce: lo puede interpretar el agente del usuario.
    Unknown,
}

/// Regla del usuario para descartar correos que no son movimientos.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserIgnoreRule {
    pub from_domain: String,
    pub subject_contains: String,
    /// Con qué nombre aparece en `Outcome::Ignored`.
    pub name: String,
}

struct EmailParser {
    name: &'static str,
    /// Dominio del remitente. La búsqueda en el buzón se arma con estos, así que un
    /// parser registrado siempre recibe sus correos.
    domain: &'static str,
    matches: fn(&RawEmail) -> bool,
    parse: fn(&RawEmail) -> Option<ParsedMovement>,
}

/// En orden de prioridad: gana el primero que reconoce el correo.
static EMAIL_PARSERS: [EmailParser; 15] = [
    bcp::DEBITO,
    bcp::RETIRO,
    bcp::DEVOLUCION,
    bcp::DEPOSITO,
    bcp::TRANSFERENCIA,
    bcp::YAPEO_RECEPCION,
    interbank::PLIN,
    interbank::PLIN_TC,
    interbank::TRANSFERENCIA,
    interbank::CONSUMO,
    cmr::CONSUMO,
    interbank::CONSTANCIA_PAGO,
    interbank::PAGO_SUNAT,
    bbva::PLIN,
    diners::TRANSACCION,
];

/// Interpreta un correo: recibos, reglas de ignorar, parsers y estados de cuenta, en ese orden.
pub fn interpret_email(email: &RawEmail, ignore: &[UserIgnoreRule], deps: &dyn ParserDeps) -> Outcome {
    let failed = |name: &str, reason: String| Outcome::Failed { matched_by: name.into(), reason };

    // Parecerse a un aviso del banco no basta: ni se registra ni se abren sus adjuntos.
    if email.unproven_sender {
        let ignored = ignore_rules::ignored_by(email, ignore);
        return ignored.map_or(Outcome::Unknown, |matched_by| Outcome::Ignored { matched_by });
    }
    if receipts::matches(email) {
        return match receipts::read(email, deps) {
            Ok(receipt) => Outcome::Receipt { matched_by: receipts::NAME.into(), receipt },
            Err(reason) => failed(receipts::NAME, reason),
        };
    }
    if let Some(matched_by) = ignore_rules::ignored_by(email, ignore) {
        return Outcome::Ignored { matched_by };
    }
    let parser = EMAIL_PARSERS.iter().find(|p| is_from(email, p.domain) && (p.matches)(email));
    if let Some((parser, movement)) = parser.and_then(|p| Some((p, (p.parse)(email)?))) {
        let matched_by = parser.name.into();
        // Verificar una tarjeta genera un "consumo" de S/ 0.00: no mueve dinero.
        return if movement.amount.is_positive() {
            Outcome::Movements { matched_by, movements: vec![movement], notice: None }
        } else {
            Outcome::Ignored { matched_by }
        };
    }
    if let Some(statement) = card_statements::CARD_STATEMENTS.iter().find(|s| s.matches(email)) {
        return match statement.read(email, deps) {
            Ok(card) => {
                Outcome::Movements { matched_by: statement.name.into(), movements: card.movements, notice: card.notice }
            }
            Err(reason) => failed(statement.name, reason),
        };
    }
    match parser {
        Some(p) => failed(p.name, "No se encontró el monto, la fecha o el destino en el correo".into()),
        None => Outcome::Unknown,
    }
}

/// ¿Lo leyó el lector de un estado de cuenta de tarjeta?
pub fn is_card_statement(matched_by: &str) -> bool {
    card_statements::CARD_STATEMENTS.iter().any(|s| s.name == matched_by)
}

/// ¿Se pagó con tarjeta de crédito? `None` si el correo no lo dice: el aviso de
/// consumo de BCP e Interbank es el mismo para débito y crédito.
pub fn paid_by_card(matched_by: &str) -> Option<bool> {
    match matched_by {
        "cmr-consumo" | "diners-club" | "interbank-plin-tc" | "estado-de-tarjeta" => Some(true),
        "bcp-debito" | "bcp-devolucion" | "interbank-consumo-tarjeta" => None,
        name if is_card_statement(name) => Some(true),
        name if name.starts_with("bcp-") || name.starts_with("interbank-") || name.starts_with("bbva-") => Some(false),
        _ => None,
    }
}

/// Los recibos de donación que Caudal sabe leer. No interesan a todos: solo se
/// buscan si la persona agrega este remitente o ya tiene recibos guardados.
pub const DONATION_SENDER: &str = receipts::DOMAIN;

/// Dominios que vale la pena buscar en el buzón, sin repetir y en orden alfabético.
pub fn known_sender_domains() -> Vec<&'static str> {
    let mut domains: Vec<_> = EMAIL_PARSERS
        .iter()
        .map(|p| p.domain)
        .chain(card_statements::CARD_STATEMENTS.iter().map(|s| s.domain))
        .collect();
    domains.sort_unstable();
    domains.dedup();
    domains
}

/// Búsqueda de Gmail (`q=`): "from:a OR from:b".
pub fn gmail_query() -> String {
    known_sender_domains().iter().map(|d| format!("from:{d}")).collect::<Vec<_>>().join(" OR ")
}

/// Búsqueda de Microsoft Graph (`$search`, KQL): la misma, entre comillas.
pub fn graph_search() -> String {
    format!("\"{}\"", gmail_query())
}

/// Dominio de la dirección del remitente. No mira el nombre visible, que cualquiera
/// puede escribir como "notificacionesbcp.com.pe".
pub fn sender_domain(from: &str) -> String {
    let address = from.rsplit_once('<').map_or(from, |(_, address)| address);
    let domain = address.rsplit_once('@').map_or("", |(_, domain)| domain);
    domain.chars().take_while(|c| c.is_alphanumeric() || matches!(c, '.' | '-')).collect::<String>().to_lowercase()
}

/// El correo viene de ese dominio o de un subdominio suyo.
fn is_from(email: &RawEmail, domain: &str) -> bool {
    sender_domain(&email.from).strip_suffix(domain).is_some_and(|sub| sub.is_empty() || sub.ends_with('.'))
}

fn first_pdf(email: &RawEmail) -> Option<&Attachment> {
    email.attachments.iter().find(|a| {
        a.content_type.to_lowercase().starts_with("application/pdf") || a.filename.to_lowercase().ends_with(".pdf")
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn from(from: &str) -> RawEmail {
        RawEmail { from: from.into(), ..Default::default() }
    }

    #[test]
    fn el_remitente_se_compara_por_su_dominio_real() {
        assert!(is_from(&from("iO <hola@io.pe>"), "io.pe"));
        assert!(is_from(&from("news@Unete.IO.pe"), "io.pe"));
        assert!(is_from(&from("ana@bbva.com.pe (BBVA)"), "bbva.com.pe"));
        for other in [
            "Estudio <hola@estudio.pe>",
            "hola@io.pe.example.com",
            "\"BCP notificaciones@io.pe\" <x@example.com>",
            "io.pe",
            "",
            "@",
            "<",
        ] {
            assert!(!is_from(&from(other), "io.pe"), "{other}");
        }
    }

    #[test]
    fn todo_parser_registrado_es_alcanzable_desde_el_buzon() {
        let (gmail, graph) = (gmail_query(), graph_search());
        let statements = card_statements::CARD_STATEMENTS.iter().map(|s| s.domain);
        for domain in EMAIL_PARSERS.iter().map(|p| p.domain).chain(statements) {
            assert!(known_sender_domains().contains(&domain), "{domain}");
            assert!(gmail.contains(&format!("from:{domain}")) && graph.contains(&format!("from:{domain}")));
        }
    }
}
