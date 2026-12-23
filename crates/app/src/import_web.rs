//! `caudal importar-web`: trae las cuentas de la versión web.

use crate::paths;
use caudal_core::import_web;
use std::path::Path;
use std::process::Command;

/// Los respaldos comprimidos de PostgreSQL empiezan así.
const COMPRESSED: &[u8] = b"PGDMP";

fn read(path: &Path) -> Result<String, String> {
    let bytes = std::fs::read(path).map_err(|e| format!("No se pudo leer {}: {e}", path.display()))?;
    let bytes = if bytes.starts_with(COMPRESSED) {
        // Solo convierte el archivo a texto: no se conecta a ninguna base.
        let out = Command::new("pg_restore").args(["-f", "-", "--data-only"]).arg(path).output().map_err(|_| {
            "Este respaldo está comprimido y hace falta pg_restore, que viene con PostgreSQL, para leerlo".to_owned()
        })?;
        if !out.status.success() {
            return Err(format!("pg_restore no pudo leerlo: {}", String::from_utf8_lossy(&out.stderr).trim()));
        }
        out.stdout
    } else {
        bytes
    };
    String::from_utf8(bytes).map_err(|_| "El respaldo no está en UTF-8".into())
}

pub fn run(path: &str, email: Option<&str>) -> Result<(), String> {
    let dump = read(Path::new(path))?;
    let accounts = import_web::accounts(&dump).map_err(|e| e.to_string())?;
    let email = match (email, accounts.as_slice()) {
        (Some(email), _) => email,
        (None, [only]) => only,
        (None, _) => {
            return Err(format!(
                "El respaldo tiene {} cuentas. Elige la tuya con --correo tu@correo.com",
                accounts.len()
            ))
        }
    };
    let db = paths::open_database()?;
    let r = import_web::import(&db, &dump, email).map_err(|e| e.to_string())?;
    println!(
        "Listo: {} movimientos, {} categorías, {} reglas y {} correos ya leídos en {}",
        r.movements,
        r.categories,
        r.rules,
        r.emails,
        paths::data_dir().display()
    );
    if !r.mailboxes.is_empty() {
        println!("Falta volver a conectar en Ajustes: {}", r.mailboxes.join(", "));
    }
    if r.missing_attachments > 0 {
        println!("No se trajeron {} adjuntos: sus archivos no están en el respaldo", r.missing_attachments);
    }
    Ok(())
}
