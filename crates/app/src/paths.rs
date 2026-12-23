//! Dónde vive todo: una sola carpeta por persona, fácil de respaldar.

use caudal_core::error::Error;
use caudal_core::services::backup;
use caudal_core::Db;
use std::path::{Path, PathBuf};

/// `CAUDAL_DATA_DIR` permite usar otra carpeta (un disco cifrado, una prueba).
pub fn data_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("CAUDAL_DATA_DIR").filter(|d| !d.is_empty()) {
        return dir.into();
    }
    dirs::data_dir().unwrap_or_else(|| PathBuf::from(".")).join("Caudal")
}

pub fn database() -> PathBuf {
    data_dir().join("caudal.db")
}

/// Abre la base; la primera vez también crea la carpeta.
pub fn try_open_database() -> Result<Db, Error> {
    std::fs::create_dir_all(data_dir())?;
    Db::open(&database()).map(ready)
}

pub fn open_database() -> Result<Db, String> {
    try_open_database().map_err(|e| e.to_string())
}

/// Empieza sin datos, porque la persona lo pidió. Las copias se quedan.
pub fn start_over() -> Result<Db, String> {
    Db::start_over(&database()).map(ready).map_err(|e| e.to_string())
}

/// Pone una copia en lugar de una base que no abre. La que no abre se aparta.
pub fn recover_database(copy: &Path, key: Option<&str>) -> Result<Db, String> {
    let dir = data_dir();
    let recovered = backup::unpack(&dir, copy, key).and_then(|c| c.recover(&database(), &dir));
    recovered.map(ready).map_err(|e| e.to_string())
}

fn ready(db: Db) -> Db {
    #[cfg(feature = "e2e")]
    let db = crate::e2e_bridge::fix_clock(db);
    db
}
