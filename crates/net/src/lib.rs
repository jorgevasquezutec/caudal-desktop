//! Todo lo que Caudal habla con la red: conexión del correo, lectura de mensajes y tipo de cambio.
//!
//! No toca la base de datos: devuelve datos y quien llama los guarda. Cada persona usa su propia credencial OAuth
//! "de escritorio", así que no hay ningún servidor de Caudal en medio.

pub mod eml;
pub mod error;
pub mod fx;
pub mod mailbox;
pub mod oauth;
pub mod secrets;

mod decode;
mod http;

pub use error::{Error, Result};
pub use http::Retry;
pub use mailbox::{Mailbox, MessageList};
pub use oauth::{Endpoints, MailApp, Tokens};
pub use secrets::Secrets;

use serde::{Deserialize, Serialize};

/// Proveedor de correo, con los mismos textos que la columna `mailboxes.provider`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Provider {
    Gmail,
    Outlook,
}

impl Provider {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Gmail => "gmail",
            Self::Outlook => "outlook",
        }
    }
    pub fn name(self) -> &'static str {
        match self {
            Self::Gmail => "Gmail",
            Self::Outlook => "Outlook",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "gmail" => Some(Self::Gmail),
            "outlook" => Some(Self::Outlook),
            _ => None,
        }
    }
    /// Quién entrega el permiso, para los mensajes a la persona.
    pub fn company(self) -> &'static str {
        match self {
            Self::Gmail => "Google",
            Self::Outlook => "Microsoft",
        }
    }
}
