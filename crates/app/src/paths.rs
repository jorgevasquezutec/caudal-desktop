//! Dónde vive todo: una sola carpeta por persona, fácil de respaldar.

use caudal_core::Db;
use std::path::PathBuf;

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
pub fn open_database() -> Result<Db, String> {
    std::fs::create_dir_all(data_dir()).map_err(|e| e.to_string())?;
    let db = Db::open(&database()).map_err(|e| e.to_string())?;
    #[cfg(feature = "e2e")]
    let db = crate::e2e_bridge::fix_clock(db);
    Ok(db)
}
