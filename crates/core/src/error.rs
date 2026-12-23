//! Errores. Los mensajes de `Invalid` y `NotFound` se muestran tal cual al usuario.

#[derive(Debug)]
pub enum Error {
    /// Un dato que el usuario (o su agente) mandó mal.
    Invalid(String),
    NotFound(String),
    /// La base falta o quedó vacía, pero hay copias. Crear otra parecería que nunca hubo datos.
    Lost,
    /// La base la escribió una versión de Caudal posterior a esta.
    Newer,
    Db(rusqlite::Error),
    Io(std::io::Error),
    Json(serde_json::Error),
}

pub type Result<T, E = Error> = std::result::Result<T, E>;

/// Por qué no se pudo abrir la base, para ofrecer el remedio que toca.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cause {
    /// Falta o quedó vacía, y hay copias.
    Lost,
    /// Otro programa la tiene ocupada.
    Busy,
    /// Los datos están bien, pero ahora no se puede llegar a ellos.
    Unavailable,
    Damaged,
}

impl Error {
    pub fn cause(&self) -> Cause {
        use rusqlite::ErrorCode::{CannotOpen, DatabaseBusy, DatabaseLocked, DiskFull, PermissionDenied, ReadOnly};
        match self {
            Self::Lost => Cause::Lost,
            Self::Newer | Self::Io(_) => Cause::Unavailable,
            Self::Db(e) => match e.sqlite_error_code() {
                Some(DatabaseBusy | DatabaseLocked) => Cause::Busy,
                Some(CannotOpen | DiskFull | PermissionDenied | ReadOnly) => Cause::Unavailable,
                _ => Cause::Damaged,
            },
            _ => Cause::Damaged,
        }
    }
    pub fn invalid(msg: impl Into<String>) -> Self {
        Self::Invalid(msg.into())
    }
    pub fn not_found(msg: impl Into<String>) -> Self {
        Self::NotFound(msg.into())
    }
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Invalid(m) | Self::NotFound(m) => f.write_str(m),
            Self::Lost => f.write_str(
                "El archivo de tus datos falta o quedó vacío, pero hay copias. Abre Caudal para volver a una de ellas.",
            ),
            Self::Newer => {
                f.write_str("Tus datos son de una versión más nueva de Caudal. Actualiza la app para abrirlos.")
            }
            Self::Db(e) => write!(f, "Error de base de datos: {e}"),
            Self::Io(e) => write!(f, "Error de archivo: {e}"),
            Self::Json(e) => write!(f, "Dato con formato inválido: {e}"),
        }
    }
}

impl std::error::Error for Error {}

impl From<rusqlite::Error> for Error {
    fn from(e: rusqlite::Error) -> Self {
        Self::Db(e)
    }
}
impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        Self::Io(e)
    }
}
impl From<serde_json::Error> for Error {
    fn from(e: serde_json::Error) -> Self {
        Self::Json(e)
    }
}
