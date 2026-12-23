//! Abrir un enlace o un archivo con el programa del sistema.

use std::ffi::OsStr;
use std::io;

pub fn open(target: impl AsRef<OsStr>) -> io::Result<()> {
    // Las pruebas no abren ventanas ajenas: anotan qué se habría abierto.
    #[cfg(feature = "e2e")]
    return std::fs::write(crate::paths::data_dir().join("abierto.txt"), target.as_ref().as_encoded_bytes());
    #[cfg(not(feature = "e2e"))]
    open::that_detached(target)
}
