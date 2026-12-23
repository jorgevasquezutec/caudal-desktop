//! Secretos en el llavero del sistema: Keychain en macOS, Credential Manager en Windows y Secret Service en Linux.
//!
//! Las llamadas bloquean, y el sistema puede detenerse a pedir la clave de la persona: desde código asíncrono hay que
//! usarlas dentro de `tokio::task::spawn_blocking`.

use crate::{Error, Result};
use sha2::{Digest, Sha256};
use std::fs;
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};

const SERVICE: &str = "Caudal";

/// Carpeta de secretos para las pruebas e2e. Ver `Secrets::from_env`.
pub const DIR_VAR: &str = "CAUDAL_SECRETS_DIR";

#[derive(Debug, Clone)]
pub struct Secrets(Store);

#[derive(Debug, Clone)]
enum Store {
    System,
    File(PathBuf),
}

impl Secrets {
    pub fn system() -> Self {
        Self(Store::System)
    }

    /// Archivos sin cifrar, legibles solo por su dueño (0600). Existe únicamente para que las pruebas e2e arranquen la
    /// app real sin leer ni escribir en el llavero de la persona. No es una alternativa para uso normal.
    pub fn file(dir: impl Into<PathBuf>) -> Self {
        Self(Store::File(dir.into()))
    }

    /// El llavero del sistema, salvo que `CAUDAL_SECRETS_DIR` indique una carpeta de pruebas.
    pub fn from_env() -> Self {
        match std::env::var_os(DIR_VAR).filter(|d| !d.is_empty()) {
            Some(dir) => Self::file(dir),
            None => Self::system(),
        }
    }

    pub fn get(&self, key: &str) -> Result<Option<String>> {
        let bytes = match &self.0 {
            Store::System => match entry(key)?.get_secret() {
                Err(keyring::Error::NoEntry) => return Ok(None),
                other => other.map_err(keyring_error)?,
            },
            Store::File(dir) => match fs::read(path(dir, key)) {
                Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
                other => other?,
            },
        };
        String::from_utf8(bytes)
            .map(Some)
            .map_err(|_| Error::Secrets("El dato guardado en el llavero está dañado.".into()))
    }

    pub fn set(&self, key: &str, value: &str) -> Result<()> {
        match &self.0 {
            // Como bytes y no como contraseña: Windows guarda las contraseñas en UTF-16 y admite 2560 bytes, y un
            // token de Microsoft no siempre cabe en la mitad.
            Store::System => entry(key)?.set_secret(value.as_bytes()).map_err(keyring_error),
            Store::File(dir) => Ok(write_private(dir, &path(dir, key), value)?),
        }
    }

    /// Borrar algo que no existe no es un error.
    pub fn delete(&self, key: &str) -> Result<()> {
        match &self.0 {
            Store::System => match entry(key)?.delete_credential() {
                Err(keyring::Error::NoEntry) => Ok(()),
                other => other.map_err(keyring_error),
            },
            Store::File(dir) => match fs::remove_file(path(dir, key)) {
                Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
                other => Ok(other?),
            },
        }
    }
}

fn entry(key: &str) -> Result<keyring::Entry> {
    keyring::Entry::new(SERVICE, key).map_err(keyring_error)
}

/// Se descarta el texto original porque algunas variantes llevan los bytes del secreto.
fn keyring_error(e: keyring::Error) -> Error {
    use keyring::Error as E;
    Error::Secrets(match e {
        E::NoStorageAccess(_) => "El llavero del sistema está bloqueado o negó el acceso a Caudal.".into(),
        E::NoDefaultStore => {
            "Este sistema no tiene un llavero disponible. En Linux hace falta GNOME Keyring, KWallet o similar.".into()
        }
        E::TooLong(_, max) => format!("El dato no cabe en el llavero del sistema (máximo {max} bytes)."),
        _ => "El llavero del sistema no pudo completar la operación.".into(),
    })
}

/// Las claves llevan correos: el nombre del archivo es su huella, que además no puede salirse de la carpeta.
fn path(dir: &Path, key: &str) -> PathBuf {
    let digest = Sha256::digest(key);
    dir.join(digest.iter().map(|b| format!("{b:02x}")).collect::<String>())
}

fn write_private(dir: &Path, path: &Path, value: &str) -> std::io::Result<()> {
    fs::create_dir_all(dir)?;
    let mut options = fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options.open(path)?.write_all(value.as_bytes())
}

#[cfg(test)]
mod tests {
    // Solo se prueba el almacén en archivos: los tests no deben tocar el llavero real, salvo el que se pide aparte.
    use super::*;

    /// `cargo test -p caudal-net llavero_real -- --ignored`
    #[test]
    #[ignore = "usa el llavero de quien la corre"]
    fn llavero_real() {
        let (secrets, key) = (Secrets::system(), format!("prueba:{}", std::process::id()));
        assert_eq!(secrets.get(&key).unwrap(), None);
        // Casi el máximo de Windows, que es el más estricto.
        let long = "ñ".repeat(1200);
        secrets.set(&key, "uno").unwrap();
        secrets.set(&key, &long).unwrap();
        let read = secrets.get(&key);
        secrets.delete(&key).unwrap();
        assert_eq!(read.unwrap().as_deref(), Some(long.as_str()));
        secrets.delete(&key).unwrap();
        assert_eq!(secrets.get(&key).unwrap(), None);
    }

    #[test]
    fn guarda_reemplaza_y_borra() {
        let dir = tempfile::tempdir().unwrap();
        let secrets = Secrets::file(dir.path().join("nueva"));
        assert_eq!(secrets.get("gmail:ana@example.com").unwrap(), None);
        secrets.set("gmail:ana@example.com", "un-token-largo").unwrap();
        secrets.set("gmail:ana@example.com", "otro").unwrap();
        secrets.set("../../fuera", "x").unwrap();
        assert_eq!(secrets.get("gmail:ana@example.com").unwrap().as_deref(), Some("otro"));
        assert_eq!(fs::read_dir(dir.path().join("nueva")).unwrap().count(), 2);
        secrets.delete("gmail:ana@example.com").unwrap();
        secrets.delete("gmail:ana@example.com").unwrap();
        assert_eq!(secrets.get("gmail:ana@example.com").unwrap(), None);
    }

    #[cfg(unix)]
    #[test]
    fn el_archivo_solo_lo_lee_su_duenio() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        Secrets::file(dir.path()).set("clave", "valor").unwrap();
        let mode = fs::metadata(path(dir.path(), "clave")).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }

    #[test]
    fn los_errores_del_llavero_no_muestran_el_secreto() {
        let e = keyring_error(keyring::Error::BadEncoding(b"secreto".to_vec()));
        assert!(!format!("{e} {e:?}").contains("115, 101"));
        assert!(keyring_error(keyring::Error::TooLong("secret".into(), 2560)).to_string().contains("2560"));
    }
}
