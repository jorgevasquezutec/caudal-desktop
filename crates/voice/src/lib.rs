//! Hablarle a Caudal: graba el micrófono y convierte lo dicho en texto aquí mismo.
//! El audio no se envía a ninguna parte ni se guarda.

mod mic;
mod model;
mod program;
mod wav;
mod whisper;

pub use mic::{Recording, MAX_SECONDS};
pub use model::{download, installed, remove, MODEL_BYTES};
pub use program::{sweep, Program};
pub use wav::read as read_wav;
pub use whisper::{silence_logs, Whisper};

use std::fmt;
use std::path::{Path, PathBuf};

/// Lo que esperan todos los modelos de Whisper: un canal a 16 kHz.
pub const RATE: u32 = 16_000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Failure {
    NoMicrophone,
    /// El sistema no dejó usarlo, o entregó silencio absoluto.
    NoPermission,
    NothingHeard,
    /// El modelo que se bajó no es el que se esperaba.
    BadDownload,
    Other(String),
}

impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::NoMicrophone => "No encontré ningún micrófono.",
            Self::NoPermission if cfg!(target_os = "macos") => {
                "No llega sonido del micrófono. Dale permiso a Caudal en Ajustes del Sistema → Privacidad y seguridad → Micrófono."
            }
            Self::NoPermission => "No llega sonido del micrófono. Revisa que esté encendido y que Caudal tenga permiso para usarlo.",
            Self::NothingHeard => "No te escuché. Prueba otra vez, un poco más cerca del micrófono.",
            Self::BadDownload => "La descarga llegó incompleta o cambiada, y no se usó. Prueba otra vez.",
            Self::Other(e) => e,
        })
    }
}
impl std::error::Error for Failure {}

impl From<std::io::Error> for Failure {
    fn from(e: std::io::Error) -> Self {
        Self::Other(e.to_string())
    }
}

/// Una frase como las que se dicen aquí, para `write`. Los montos son raros a
/// propósito: con ruido, el modelo puede repetirla y así se reconoce.
pub const HINT: &str = "Gasté S/ 37.15 en Tambo con Yape y 1730 soles en Uber con Plin. Me depositaron 2940 soles al BCP.";

/// Con qué se va a escribir lo que diga la persona.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Engine {
    /// El modelo que bajó Caudal.
    Own(PathBuf),
    /// El programa `whisper` que la persona ya tenía, con un modelo ya descargado.
    Installed(Program),
}

/// Lo que hay para usar, sin descargar nada. Primero el propio: es más rápido.
pub fn engine(data_dir: &Path) -> Option<Engine> {
    installed(data_dir).map(Engine::Own).or_else(|| Program::find().map(Engine::Installed))
}
