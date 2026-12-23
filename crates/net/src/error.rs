//! Errores de red. `Display` es el texto que ve la persona; ni él ni `Debug` llevan nunca tokens, secretos,
//! direcciones URL ni contenido de correos.

use crate::Provider;
use std::fmt;

#[derive(Debug)]
pub enum Error {
    /// El permiso caducó o fue revocado. Es terminal: no hay que reintentar, sino pedir que vuelva a conectar.
    /// `code` es el código del proveedor ("invalid_grant", "AADSTS70008"), útil para soporte.
    Reconnect {
        provider: Provider,
        code: String,
    },
    /// La persona rechazó el permiso en el navegador.
    Denied,
    /// Aceptó, pero sin marcar la lectura del correo.
    MissingPermission(Provider),
    /// Nadie respondió en el navegador dentro del plazo.
    LoginTimeout,
    /// La respuesta del navegador no lleva el `state` de este intento.
    StateMismatch,
    /// La credencial o el proyecto están mal configurados; el mensaje dice qué corregir.
    Config(String),
    Browser(std::io::Error),
    /// Sin conexión, DNS caído o conexión cortada.
    Offline,
    /// El servidor no respondió a tiempo.
    Timeout,
    /// Límite de uso alcanzado, incluso después de reintentar.
    Busy,
    /// El mensaje ya no está en el buzón: se puede saltar y seguir.
    MessageGone,
    /// Otra respuesta de error del servidor.
    Server {
        action: &'static str,
        status: u16,
    },
    /// La respuesta llegó, pero no tiene la forma esperada.
    BadResponse(&'static str),
    /// El archivo que dio la persona no se puede leer como correo.
    BadFile(&'static str),
    Secrets(String),
    Io(std::io::Error),
}

pub type Result<T, E = Error> = std::result::Result<T, E>;

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Reconnect { provider, code } => write!(
                f,
                "{} ya no acepta el permiso guardado. Vuelve a conectar tu correo ({code}).",
                provider.company()
            ),
            Self::Denied => f.write_str("No se conectó el correo porque se rechazó el permiso en el navegador."),
            Self::MissingPermission(p) => write!(
                f,
                "{} no dio permiso para leer el correo. Vuelve a conectar y acepta el permiso de lectura.",
                p.company()
            ),
            Self::LoginTimeout => {
                f.write_str("Se acabó el tiempo para aceptar el permiso en el navegador. Vuelve a intentarlo.")
            }
            Self::StateMismatch => f.write_str(
                "La respuesta del navegador no corresponde a este intento de conexión. Vuelve a intentarlo.",
            ),
            Self::Config(m) | Self::Secrets(m) => f.write_str(m),
            Self::Browser(e) => write!(f, "No se pudo abrir el navegador: {e}"),
            Self::Offline => f.write_str("No hay conexión con el servidor. Revisa tu internet."),
            Self::Timeout => f.write_str("El servidor tardó demasiado en responder. Inténtalo más tarde."),
            Self::Busy => {
                f.write_str("El servicio pide esperar porque hubo demasiadas consultas. Inténtalo más tarde.")
            }
            Self::MessageGone => f.write_str("Ese correo ya no está en el buzón."),
            Self::Server { action, status } => write!(f, "No se pudo {action}: el servidor respondió {status}."),
            Self::BadResponse(action) => write!(f, "No se pudo {action}: la respuesta no tiene el formato esperado."),
            Self::BadFile(m) => f.write_str(m),
            Self::Io(e) => write!(f, "Error de archivo o de red local: {e}"),
        }
    }
}

impl std::error::Error for Error {}

impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        Self::Io(e)
    }
}

/// Los errores de `reqwest` incluyen la URL en su texto: aquí solo se conserva la causa.
impl From<reqwest::Error> for Error {
    fn from(e: reqwest::Error) -> Self {
        // Hay redes que no rechazan la conexión: solo no contestan. Eso también es no tener conexión.
        if e.is_timeout() && !e.is_connect() {
            Self::Timeout
        } else {
            Self::Offline
        }
    }
}
