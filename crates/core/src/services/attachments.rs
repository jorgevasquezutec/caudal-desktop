//! Comprobantes adjuntos a un movimiento: la foto o el PDF que lo sustenta.
//!
//! El archivo vive en `<datos>/attachments/` con un nombre generado aquí; el
//! nombre original solo se muestra. Borrar un movimiento borra las filas de sus
//! adjuntos en la base, y `sweep` aparta los archivos que quedaron sueltos: si el
//! borrado se deshace, o se restaura una copia, vuelven a su sitio.

use crate::db::new_id;
use crate::error::{Error, Result};
use crate::models::instant_column;
use crate::services::movements;
use crate::Db;
use chrono::{DateTime, Utc};
use rusqlite::{params, OptionalExtension, Row};
use serde::Serialize;
use std::collections::HashSet;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

pub const MAX_BYTES: usize = 10 * 1024 * 1024;
const FOLDER: &str = "attachments";
/// Dentro de la anterior: lo que ya no es de ningún movimiento, por si vuelve.
const TRASH: &str = "sueltos";
const TRASH_DAYS: u64 = 30;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Attachment {
    pub id: String,
    pub movement_id: String,
    /// Nombre original, solo para mostrar.
    pub filename: String,
    pub content_type: String,
    pub size_bytes: i64,
    pub created_at: DateTime<Utc>,
}

fn from_row(r: &Row<'_>) -> rusqlite::Result<Attachment> {
    Ok(Attachment {
        id: r.get("id")?,
        movement_id: r.get("movement_id")?,
        filename: r.get("filename")?,
        content_type: r.get("content_type")?,
        size_bytes: r.get("size_bytes")?,
        created_at: instant_column(r, "created_at")?,
    })
}

/// Tipo y extensión según los primeros bytes: ni el nombre ni la extensión del
/// archivo prueban lo que trae dentro.
fn detect(data: &[u8]) -> Option<(&'static str, &'static str)> {
    if data.starts_with(&[0xFF, 0xD8, 0xFF]) {
        Some(("image/jpeg", "jpg"))
    } else if data.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some(("image/png", "png"))
    } else if data.starts_with(b"RIFF") && data.get(8..12) == Some(b"WEBP") {
        Some(("image/webp", "webp"))
    } else if is_heic(data) {
        Some(("image/heic", "heic"))
    } else if data[..data.len().min(1024)].windows(5).any(|w| w == b"%PDF-") {
        // Algunos bancos dejan unos bytes antes de la cabecera, y los lectores lo aceptan.
        Some(("application/pdf", "pdf"))
    } else {
        None
    }
}

/// HEIC empieza con una caja `ftyp` que lista sus formatos compatibles.
fn is_heic(data: &[u8]) -> bool {
    if data.get(4..8) != Some(b"ftyp") {
        return false;
    }
    let size = u32::from_be_bytes([data[0], data[1], data[2], data[3]]) as usize;
    let (words, _) = data[..data.len().min(size)].as_chunks::<4>();
    words.iter().skip(2).any(|b| matches!(b, b"heic" | b"heix" | b"heim" | b"heis" | b"hevc" | b"hevx"))
}

/// Deja un nombre que se puede mostrar y proponer al exportar.
fn safe_filename(raw: &str) -> String {
    let base = raw.rsplit(['/', '\\']).next().unwrap_or_default();
    let clean: String = base.chars().filter(|c| !c.is_control() && !matches!(c, '"' | '\'')).collect();
    let short: String = clean.trim().trim_start_matches('.').trim().chars().take(120).collect();
    if short.is_empty() { "comprobante".into() } else { short }
}

pub fn add(db: &Db, data_dir: &Path, movement_id: &str, filename: &str, data: &[u8]) -> Result<Attachment> {
    if data.is_empty() {
        return Err(Error::invalid("El archivo está vacío"));
    }
    if data.len() > MAX_BYTES {
        return Err(Error::invalid("El archivo supera los 10 MB"));
    }
    let (content_type, extension) =
        detect(data).ok_or_else(|| Error::invalid("Solo se aceptan imágenes (JPEG, PNG, WebP, HEIC) o PDF"))?;
    let id = new_id();
    let path = format!("{FOLDER}/{id}.{extension}");
    let file = data_dir.join(&path);
    let saved = db.tx(|| {
        movements::get(db, movement_id)?;
        fs::create_dir_all(data_dir.join(FOLDER))?;
        let mut out = File::create_new(&file)?;
        out.write_all(data)?;
        out.sync_all()?;
        db.conn.execute(
            "insert into attachments (id, movement_id, filename, content_type, size_bytes, path, created_at)
             values (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![id, movement_id, safe_filename(filename), content_type, data.len() as i64, path, db.now_iso()],
        )?;
        Ok(find(db, &id)?.0)
    });
    if saved.is_err() {
        let _ = fs::remove_file(&file);
    }
    saved
}

/// Igual que `add`, leyendo el archivo que eligió el usuario.
pub fn add_file(db: &Db, data_dir: &Path, movement_id: &str, source: &Path) -> Result<Attachment> {
    let mut data = vec![];
    // Un byte más que el máximo basta para saber que se pasó, sin leerlo entero.
    File::open(source)?.take(MAX_BYTES as u64 + 1).read_to_end(&mut data)?;
    let name = source.file_name().unwrap_or_default().to_string_lossy();
    add(db, data_dir, movement_id, &name, &data)
}

pub fn list(db: &Db, movement_id: &str) -> Result<Vec<Attachment>> {
    let mut st =
        db.conn.prepare_cached("select * from attachments where movement_id = ?1 order by created_at, rowid")?;
    let rows = st.query_map([movement_id], from_row)?.collect::<rusqlite::Result<_>>()?;
    Ok(rows)
}

fn find(db: &Db, id: &str) -> Result<(Attachment, String)> {
    let found = db.conn.query_row("select * from attachments where id = ?1", [id], |r| {
        Ok((from_row(r)?, r.get("path")?))
    });
    found.optional()?.ok_or_else(|| Error::not_found("El comprobante ya no existe"))
}

/// Dónde está el archivo, para abrirlo con el visor del sistema.
pub fn path(db: &Db, data_dir: &Path, id: &str) -> Result<PathBuf> {
    let file = data_dir.join(find(db, id)?.1);
    if !file.is_file() {
        if let Some(name) = file.file_name() {
            let _ = fs::rename(data_dir.join(FOLDER).join(TRASH).join(name), &file);
        }
    }
    if !file.is_file() {
        return Err(Error::not_found("El comprobante ya no está disponible"));
    }
    Ok(file)
}

pub fn read(db: &Db, data_dir: &Path, id: &str) -> Result<Vec<u8>> {
    Ok(fs::read(path(db, data_dir, id)?)?)
}

pub fn delete(db: &Db, data_dir: &Path, id: &str) -> Result<()> {
    let (_, path) = find(db, id)?;
    db.conn.execute("delete from attachments where id = ?1", [id])?;
    // Si no se pudo borrar ahora, `sweep` lo intenta después.
    let _ = fs::remove_file(data_dir.join(path));
    Ok(())
}

/// Aparta los archivos que ya no son de ningún adjunto y devuelve cuántos; los que
/// llevan un mes apartados se borran. Hay que llamarla después de borrar
/// movimientos y al abrir la app.
pub fn sweep(db: &Db, data_dir: &Path) -> Result<usize> {
    let folder = data_dir.join(FOLDER);
    if !folder.is_dir() {
        return Ok(0);
    }
    let trash = folder.join(TRASH);
    fs::create_dir_all(&trash)?;
    let old = std::time::Duration::from_secs(TRASH_DAYS * 24 * 60 * 60);
    // Dentro de una transacción: así no ve a medias un adjunto que otro proceso
    // (el servidor MCP) está guardando.
    db.tx(|| {
        let mut st = db.conn.prepare("select path from attachments")?;
        let kept = st.query_map([], |r| r.get(0))?.collect::<rusqlite::Result<HashSet<String>>>()?;
        for entry in fs::read_dir(&trash)?.flatten() {
            let name = entry.file_name();
            // Se deshizo el borrado: vuelve a su sitio antes de que se cumpla el mes.
            if kept.contains(&format!("{FOLDER}/{}", name.to_string_lossy())) {
                fs::rename(entry.path(), folder.join(&name))?;
                continue;
            }
            let age = entry.metadata().and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok());
            if age.is_some_and(|a| a > old) {
                let _ = fs::remove_file(entry.path());
            }
        }
        let mut removed = 0;
        for entry in fs::read_dir(&folder)? {
            let file = entry?.path();
            let name = file.file_name().unwrap_or_default().to_string_lossy().into_owned();
            // Solo archivos con nombre generado aquí: lo demás no es nuestro.
            let ours = file.file_stem().and_then(|s| s.to_str()).is_some_and(|s| uuid::Uuid::try_parse(s).is_ok());
            if ours && !kept.contains(&format!("{FOLDER}/{name}")) && fs::rename(&file, trash.join(&name)).is_ok() {
                // El mes se cuenta desde hoy, no desde que se tomó la foto.
                let _ = File::options().write(true).open(trash.join(&name)).and_then(|f| f.set_modified(std::time::SystemTime::now()));
                removed += 1;
            }
        }
        Ok(removed)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::money::Cents;
    use crate::services::movements::NewMovement;
    use tempfile::TempDir;

    const JPEG: &[u8] = b"\xFF\xD8\xFF\xE0 foto";
    const PDF: &[u8] = b"%PDF-1.4";

    fn setup() -> (Db, TempDir, String) {
        let db = Db::in_memory().unwrap();
        let movement = movements::create(&db, NewMovement::expense(Cents(10_000))).unwrap().id;
        (db, tempfile::tempdir().unwrap(), movement)
    }
    fn files(dir: &TempDir) -> Vec<String> {
        let Ok(entries) = fs::read_dir(dir.path().join(FOLDER)) else { return vec![] };
        entries.map(|e| e.unwrap().file_name().into_string().unwrap()).filter(|name| name != TRASH).collect()
    }

    #[test]
    fn guarda_el_archivo_y_sus_datos() {
        let (db, dir, m) = setup();
        let a = add(&db, dir.path(), &m, "boleta.jpg", JPEG).unwrap();
        assert_eq!((a.movement_id.as_str(), a.filename.as_str()), (m.as_str(), "boleta.jpg"));
        assert_eq!((a.content_type.as_str(), a.size_bytes), ("image/jpeg", JPEG.len() as i64));
        assert_eq!(read(&db, dir.path(), &a.id).unwrap(), JPEG);
        assert_eq!(files(&dir), [format!("{}.jpg", a.id)]);
        add(&db, dir.path(), &m, "dos.pdf", PDF).unwrap();
        let names: Vec<_> = list(&db, &m).unwrap().into_iter().map(|a| a.filename).collect();
        assert_eq!(names, ["boleta.jpg", "dos.pdf"]);
    }

    #[test]
    fn reconoce_el_tipo_por_el_contenido() {
        let kind = |data: &[u8]| detect(data).map(|d| d.0);
        assert_eq!(kind(b"\x89PNG\r\n\x1a\n...."), Some("image/png"));
        assert_eq!(kind(b"RIFF\x00\x00\x00\x00WEBPVP8 "), Some("image/webp"));
        assert_eq!(kind(b"\0\0\0\x18ftypheic\0\0\0\0mif1heic"), Some("image/heic"));
        assert_eq!(kind(b"\0\0\0\x18ftypmif1\0\0\0\0mif1heic...."), Some("image/heic"));
        assert_eq!(kind(b"\n\n%PDF-1.7"), Some("application/pdf"));
        for other in [&b"MZ\x90"[..], b"<svg xmlns=", b"RIFF\0\0\0\0WAVE", b"\0\0\0\x18ftypisom\0\0\0\0isommp42", b"\0\0\0\0ftyp", b"x"] {
            assert_eq!(kind(other), None);
        }
    }

    #[test]
    fn rechaza_lo_que_no_es_un_comprobante() {
        let (db, dir, m) = setup();
        let fails = |name: &str, data: &[u8]| add(&db, dir.path(), &m, name, data).unwrap_err().to_string();
        assert!(fails("boleta.jpg", b"MZ programa").contains("Solo se aceptan"), "la extensión no engaña");
        assert_eq!(fails("x.jpg", b""), "El archivo está vacío");
        let mut big = JPEG.to_vec();
        big.resize(MAX_BYTES, 0);
        assert!(add(&db, dir.path(), &m, "justo.jpg", &big).is_ok());
        big.push(0);
        assert_eq!(fails("x.jpg", &big), "El archivo supera los 10 MB");
        assert_eq!(files(&dir).len(), 1);
    }

    #[test]
    fn el_nombre_original_nunca_toca_el_disco() {
        let (db, dir, m) = setup();
        let a = add(&db, dir.path(), &m, "../../etc/passwd", PDF).unwrap();
        assert_eq!(a.filename, "passwd");
        assert_eq!(files(&dir), [format!("{}.pdf", a.id)]);
        assert_eq!(safe_filename(r"C:\fotos\mi 'boleta' ñ.png"), "mi boleta ñ.png");
        assert_eq!(safe_filename("a\r\nb\".pdf"), "ab.pdf");
        for empty in ["", "..", "carpeta/", " . "] {
            assert_eq!(safe_filename(empty), "comprobante");
        }
        assert_eq!(safe_filename(&"ñ".repeat(200)).chars().count(), 120);
    }

    #[test]
    fn si_falla_la_base_no_queda_el_archivo() {
        let (db, dir, m) = setup();
        assert!(matches!(add(&db, dir.path(), "no-existe", "a.jpg", JPEG), Err(Error::NotFound(_))));
        db.conn
            .execute_batch("create trigger falla before insert on attachments begin select raise(abort, 'x'); end")
            .unwrap();
        assert!(add(&db, dir.path(), &m, "a.jpg", JPEG).is_err());
        assert!(files(&dir).is_empty());
        assert!(list(&db, &m).unwrap().is_empty());
    }

    #[test]
    fn borrar_el_adjunto_borra_su_archivo() {
        let (db, dir, m) = setup();
        let a = add(&db, dir.path(), &m, "a.jpg", JPEG).unwrap();
        delete(&db, dir.path(), &a.id).unwrap();
        assert!(files(&dir).is_empty() && list(&db, &m).unwrap().is_empty());
        assert!(matches!(delete(&db, dir.path(), &a.id), Err(Error::NotFound(_))));
        assert!(matches!(read(&db, dir.path(), &a.id), Err(Error::NotFound(_))));
    }

    #[test]
    fn avisa_si_el_archivo_ya_no_esta() {
        let (db, dir, m) = setup();
        let a = add(&db, dir.path(), &m, "a.jpg", JPEG).unwrap();
        fs::remove_file(path(&db, dir.path(), &a.id).unwrap()).unwrap();
        assert_eq!(read(&db, dir.path(), &a.id).unwrap_err().to_string(), "El comprobante ya no está disponible");
        delete(&db, dir.path(), &a.id).unwrap();
    }

    #[test]
    fn sweep_limpia_los_de_movimientos_borrados_y_nada_mas() {
        let (db, dir, m) = setup();
        assert_eq!(sweep(&db, dir.path()).unwrap(), 0, "sin carpeta no hay nada que limpiar");
        let other = movements::create(&db, NewMovement::expense(Cents(100))).unwrap().id;
        let kept = add(&db, dir.path(), &other, "queda.pdf", PDF).unwrap();
        add(&db, dir.path(), &m, "a.jpg", JPEG).unwrap();
        fs::write(dir.path().join(FOLDER).join("ajeno.txt"), "x").unwrap();
        movements::delete(&db, &m).unwrap();
        assert_eq!(sweep(&db, dir.path()).unwrap(), 1);
        let mut left = files(&dir);
        left.sort_by_key(|f| f == "ajeno.txt");
        assert_eq!(left, [format!("{}.pdf", kept.id), "ajeno.txt".into()]);
    }

    #[test]
    fn adjunta_el_archivo_que_elige_el_usuario() {
        let (db, dir, m) = setup();
        let source = dir.path().join("Factura ñ.pdf");
        fs::write(&source, PDF).unwrap();
        assert_eq!(add_file(&db, dir.path(), &m, &source).unwrap().filename, "Factura ñ.pdf");
        assert!(add_file(&db, dir.path(), &m, &dir.path().join("no.pdf")).is_err());
    }

    #[test]
    fn si_el_movimiento_vuelve_su_comprobante_tambien() {
        let (db, dir, m) = setup();
        let a = add(&db, dir.path(), &m, "a.jpg", JPEG).unwrap();
        let copy = dir.path().join("copia.db");
        db.backup_to(&copy).unwrap();
        movements::delete(&db, &m).unwrap();
        assert_eq!(sweep(&db, dir.path()).unwrap(), 1);
        assert!(files(&dir).is_empty());
        let file = dir.path().join(FOLDER).join(TRASH).join(format!("{}.jpg", a.id));
        let long_ago = std::time::SystemTime::now() - std::time::Duration::from_secs(40 * 24 * 60 * 60);
        let age = || File::options().write(true).open(&file).unwrap().set_modified(long_ago).unwrap();
        let mut db = db;
        db.restore_from(&copy).unwrap();
        // Aunque nadie lo haya abierto en todo el mes, no se pierde.
        age();
        assert_eq!((sweep(&db, dir.path()).unwrap(), files(&dir).len()), (0, 1));
        assert_eq!(read(&db, dir.path(), &a.id).unwrap(), JPEG);
        assert_eq!(files(&dir).len(), 1);
        // Pasado el mes, sí se borra.
        movements::delete(&db, &m).unwrap();
        sweep(&db, dir.path()).unwrap();
        age();
        sweep(&db, dir.path()).unwrap();
        assert!(!file.exists());
    }
}
