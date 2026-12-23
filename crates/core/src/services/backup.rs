//! Copia completa: la base y los archivos que menciona, en un solo archivo `.caudal`.
//!
//! Por dentro es un ZIP corriente con `caudal.db`, los comprobantes, las fotos por
//! leer y `copia.json`, que lista la huella de cada uno. Con clave, ese ZIP va
//! cifrado con age, así que también se abre sin Caudal: `age -d copia.caudal > copia.zip`.
//! Toda copia se vuelve a leer entera antes de darla por buena.

use crate::db::is_database;
use crate::error::{Error, Result};
use crate::Db;
use age::secrecy::SecretString;
use chrono::{DateTime, Utc};
use rusqlite::{Connection, OpenFlags};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::HashSet;
use std::fs::{self, File};
use std::io::{BufReader, Read, Seek, Write};
use std::path::{Component, Path, PathBuf};
use tempfile::TempDir;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipArchive, ZipWriter};

pub const EXTENSION: &str = "caudal";
pub const MIN_KEY: usize = 8;
const FORMAT: u32 = 1;
const DATABASE: &str = "caudal.db";
const MANIFEST: &str = "copia.json";
const FOLDERS: [&str; 2] = ["attachments", "documentos"];
const LOCKED: &[u8] = b"age-encryption.org/v1";
const MAX_MANIFEST: u64 = 64 * 1024 * 1024;
/// Lo que cuesta probar cada clave: 2^18 toma cerca de un segundo y 256 MB. Fijo, para
/// que una copia hecha en una máquina rápida se abra en una lenta.
const WORK: u8 = if cfg!(debug_assertions) { 10 } else { 18 };
const MAX_WORK: u8 = 20;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Entry {
    path: String,
    size: u64,
    sha256: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Manifest {
    format: u32,
    created_at: DateTime<Utc>,
    app_version: String,
    movements: usize,
    files: Vec<Entry>,
    /// La base los menciona, pero ya no estaban en la carpeta.
    missing: Vec<String>,
}

/// Qué trae una copia ya comprobada.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Contents {
    pub created_at: Option<DateTime<Utc>>,
    pub movements: usize,
    /// Comprobantes y fotos. `None` en las copias que solo traen la base.
    pub files: Option<usize>,
    pub missing: usize,
}

fn broken() -> Error {
    Error::invalid("Ese archivo no es una copia de Caudal o está dañado")
}
fn wrong_key() -> Error {
    Error::invalid("Esa clave no abre la copia")
}
fn zip_error(e: zip::result::ZipError) -> Error {
    match e {
        zip::result::ZipError::Io(e) => e.into(),
        _ => broken(),
    }
}

fn count_movements(conn: &Connection) -> Result<usize> {
    Ok(conn.query_row("select count(*) from movements", [], |r| r.get::<_, i64>(0))? as usize)
}

fn hex(hash: impl AsRef<[u8]>) -> String {
    hash.as_ref().iter().map(|b| format!("{b:02x}")).collect()
}

/// Copia de uno a otro y devuelve cuántos bytes pasaron y su huella.
fn copy_hashed(from: &mut impl Read, to: &mut impl Write) -> std::io::Result<(u64, String)> {
    let (mut hash, mut size, mut buffer) = (Sha256::new(), 0, vec![0; 64 * 1024]);
    loop {
        let n = from.read(&mut buffer)?;
        if n == 0 {
            return Ok((size, hex(hash.finalize())));
        }
        hash.update(&buffer[..n]);
        to.write_all(&buffer[..n])?;
        size += n as u64;
    }
}

/// Solo `carpeta/archivo` de las nuestras: una copia ajena no escribe en otro lado.
fn is_ours(path: &str) -> bool {
    let Some((folder, name)) = path.split_once('/') else { return false };
    let plain = matches!(Path::new(name).components().collect::<Vec<_>>()[..], [Component::Normal(_)]);
    FOLDERS.contains(&folder) && plain && !name.contains(['/', '\\', ':']) && !name.starts_with('.')
}

fn starts_with(path: &Path, magic: &[u8]) -> Result<bool> {
    let mut head = vec![];
    File::open(path)?.take(magic.len() as u64).read_to_end(&mut head)?;
    Ok(head == magic)
}

/// ¿Hace falta una clave para abrirla?
pub fn is_locked(path: &Path) -> Result<bool> {
    starts_with(path, LOCKED)
}

// Guardar -------------------------------------------------------------------------------

/// Guarda todo en `out` y lo vuelve a leer para comprobarlo. Si algo falla, no queda
/// ningún archivo a medias con ese nombre, y uno anterior no se toca.
pub fn create(db: &Db, data_dir: &Path, out: &Path, key: Option<&str>) -> Result<Contents> {
    if key.is_some_and(|k| k.chars().count() < MIN_KEY) {
        return Err(Error::invalid(format!("La clave necesita al menos {MIN_KEY} caracteres")));
    }
    // En la carpeta de datos y no en la temporal del sistema: es información privada.
    let work = tempfile::Builder::new().prefix("copia-").tempdir_in(data_dir)?;
    let base = work.path().join(DATABASE);
    db.backup_to(&base)?;
    let packed = work.path().join("copia.zip");
    pack(&base, data_dir, &packed, db.now())?;
    let mut partial = out.as_os_str().to_owned();
    partial.push(".parcial");
    let partial = PathBuf::from(partial);
    let done = seal(&packed, &partial, key)
        .and_then(|()| read(&partial, key, None))
        .and_then(|contents| Ok(fs::rename(&partial, out).map(|()| contents)?));
    if done.is_err() {
        let _ = fs::remove_file(&partial);
    }
    done
}

fn pack(base: &Path, data_dir: &Path, out: &Path, now: DateTime<Utc>) -> Result<()> {
    let conn = Connection::open_with_flags(base, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let mut st = conn.prepare("select path from attachments union select path from documents where path is not null")?;
    let paths = st.query_map([], |r| r.get(0))?.collect::<rusqlite::Result<Vec<String>>>()?;
    let mut manifest = Manifest {
        format: FORMAT,
        created_at: now,
        app_version: env!("CARGO_PKG_VERSION").into(),
        movements: count_movements(&conn)?,
        files: vec![],
        missing: vec![],
    };
    let mut zip = ZipWriter::new(File::create_new(out)?);
    let mut add = |zip: &mut ZipWriter<File>, name: &str, source: &Path, method| -> Result<()> {
        let mut file = File::open(source)?;
        let large = file.metadata()?.len() >= u64::from(u32::MAX) / 2;
        zip.start_file(name, SimpleFileOptions::default().compression_method(method).large_file(large)).map_err(zip_error)?;
        let (size, sha256) = copy_hashed(&mut file, zip)?;
        manifest.files.push(Entry { path: name.into(), size, sha256 });
        Ok(())
    };
    add(&mut zip, DATABASE, base, CompressionMethod::Deflated)?;
    let mut missing = vec![];
    for path in paths {
        let source = data_dir.join(&path);
        if is_ours(&path) && source.is_file() {
            // Las fotos y los PDF ya vienen comprimidos.
            add(&mut zip, &path, &source, CompressionMethod::Stored)?;
        } else {
            missing.push(path);
        }
    }
    manifest.missing = missing;
    zip.start_file(MANIFEST, SimpleFileOptions::default()).map_err(zip_error)?;
    zip.write_all(&serde_json::to_vec_pretty(&manifest)?)?;
    zip.finish().map_err(zip_error)?;
    Ok(())
}

/// Lleva el ZIP a su destino, cifrado si hay clave.
fn seal(packed: &Path, out: &Path, key: Option<&str>) -> Result<()> {
    let mut from = File::open(packed)?;
    let mut file = File::create(out)?;
    match key {
        None => drop(std::io::copy(&mut from, &mut file)?),
        Some(key) => {
            let mut recipient = age::scrypt::Recipient::new(SecretString::from(key.to_owned()));
            recipient.set_work_factor(WORK);
            let sealed = age::Encryptor::with_recipients(std::iter::once(&recipient as _));
            let mut writer = sealed.map_err(|e| Error::invalid(e.to_string()))?.wrap_output(&mut file)?;
            std::io::copy(&mut from, &mut writer)?;
            writer.finish()?;
        }
    }
    Ok(file.sync_all()?)
}

// Leer ----------------------------------------------------------------------------------

trait Source: Read + Seek {}
impl<T: Read + Seek> Source for T {}

fn open(path: &Path, key: Option<&str>) -> Result<Box<dyn Source>> {
    if !is_locked(path)? {
        return Ok(Box::new(BufReader::new(File::open(path)?)));
    }
    let mut identity = age::scrypt::Identity::new(SecretString::from(key.ok_or_else(wrong_key)?.to_owned()));
    identity.set_max_work_factor(MAX_WORK);
    let file = age::Decryptor::new(File::open(path)?).map_err(|_| broken())?;
    let reader = file.decrypt(std::iter::once(&identity as _)).map_err(|e| match e {
        age::DecryptError::DecryptionFailed | age::DecryptError::KeyDecryptionFailed | age::DecryptError::NoMatchingKeys => wrong_key(),
        _ => broken(),
    })?;
    Ok(Box::new(reader))
}

/// Lee la copia entera y compara cada huella; con `to`, además la deja ahí.
fn read(path: &Path, key: Option<&str>, to: Option<&Path>) -> Result<Contents> {
    let mut zip = ZipArchive::new(open(path, key)?).map_err(zip_error)?;
    let mut text = vec![];
    zip.by_name(MANIFEST).map_err(zip_error)?.take(MAX_MANIFEST).read_to_end(&mut text)?;
    let head: serde_json::Value = serde_json::from_slice(&text).map_err(|_| broken())?;
    if head["format"].as_u64().is_some_and(|f| f > u64::from(FORMAT)) {
        return Err(Error::invalid("Esa copia es de una versión más nueva de Caudal: actualiza la app"));
    }
    let manifest: Manifest = serde_json::from_value(head).map_err(|_| broken())?;
    let mut seen = HashSet::new();
    let sound = manifest.files.iter().all(|e| (e.path == DATABASE || is_ours(&e.path)) && seen.insert(&e.path));
    if !sound || !seen.contains(&DATABASE.to_owned()) {
        return Err(broken());
    }
    for e in &manifest.files {
        // Uno más basta para saber que miente sobre su tamaño, sin leerlo todo.
        let mut entry = zip.by_name(&e.path).map_err(zip_error)?.take(e.size.saturating_add(1));
        let found = match to {
            None => copy_hashed(&mut entry, &mut std::io::sink())?,
            Some(dir) => {
                let target = dir.join(&e.path);
                fs::create_dir_all(target.parent().unwrap_or(dir))?;
                copy_hashed(&mut entry, &mut File::create_new(target)?)?
            }
        };
        if found != (e.size, e.sha256.clone()) {
            return Err(broken());
        }
    }
    Ok(Contents {
        created_at: Some(manifest.created_at),
        movements: manifest.movements,
        files: Some(manifest.files.len() - 1),
        missing: manifest.missing.len(),
    })
}

/// Una copia comprobada y abierta en una carpeta aparte, lista para usarse. Al
/// soltarla, esa carpeta se borra.
#[derive(Debug)]
pub struct Unpacked {
    pub contents: Contents,
    base: PathBuf,
    folder: Option<TempDir>,
}

/// Abre una copia completa, o una antigua que solo trae la base. No toca los datos.
pub fn unpack(data_dir: &Path, path: &Path, key: Option<&str>) -> Result<Unpacked> {
    if is_database(path)? {
        Db::check_copy(path)?;
        let conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        let movements = count_movements(&conn)?;
        let created_at = fs::metadata(path)?.modified().ok().map(Into::into);
        let contents = Contents { created_at, movements, files: None, missing: 0 };
        return Ok(Unpacked { contents, base: path.to_owned(), folder: None });
    }
    fs::create_dir_all(data_dir)?;
    let folder = tempfile::Builder::new().prefix("restaurar-").tempdir_in(data_dir)?;
    let contents = read(path, key, Some(folder.path()))?;
    let base = folder.path().join(DATABASE);
    Db::check_copy(&base)?;
    Ok(Unpacked { contents, base, folder: Some(folder) })
}

impl Unpacked {
    /// Reemplaza los datos por los de la copia.
    pub fn restore(&self, db: &mut Db, data_dir: &Path) -> Result<()> {
        self.place_files(data_dir)?;
        db.restore_from(&self.base)
    }

    /// Igual, cuando la base de `database` no abre: esa se aparta sin borrarla.
    pub fn recover(&self, database: &Path, data_dir: &Path) -> Result<Db> {
        self.place_files(data_dir)?;
        Db::recover(database, &self.base)
    }

    /// Primero los archivos: si la base falla después, solo sobran, y se apartan solos.
    fn place_files(&self, data_dir: &Path) -> Result<()> {
        let Some(from) = &self.folder else { return Ok(()) };
        for name in FOLDERS {
            let source = from.path().join(name);
            if !source.is_dir() {
                continue;
            }
            fs::create_dir_all(data_dir.join(name))?;
            for file in fs::read_dir(source)? {
                let file = file?;
                fs::copy(file.path(), data_dir.join(name).join(file.file_name()))?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::money::Cents;
    use crate::services::attachments;
    use crate::services::movements::{self, Filter, NewMovement};

    const PDF: &[u8] = b"%PDF-1.4\n%%EOF\n";

    /// Dos movimientos, uno con comprobante.
    fn home() -> (TempDir, Db, String) {
        let dir = tempfile::tempdir().unwrap();
        let db = Db::open(&dir.path().join(DATABASE)).unwrap();
        let m = movements::create(&db, NewMovement::expense(Cents(1_000))).unwrap();
        movements::create(&db, NewMovement::expense(Cents(2_000))).unwrap();
        let a = attachments::add(&db, dir.path(), &m.id, "boleta.pdf", PDF).unwrap();
        (dir, db, a.id)
    }
    fn message<T>(r: Result<T>) -> String {
        r.err().expect("debía fallar").to_string()
    }

    #[test]
    fn se_restaura_en_otra_computadora_con_sus_comprobantes() {
        let (dir, db, id) = home();
        let out = tempfile::tempdir().unwrap();
        for (name, key) in [("a.caudal", None), ("b.caudal", Some("caballo batería grapa"))] {
            let path = out.path().join(name);
            let made = create(&db, dir.path(), &path, key).unwrap();
            assert_eq!((made.movements, made.files, made.missing), (2, Some(1), 0));
            assert_eq!(is_locked(&path).unwrap(), key.is_some());

            let other = tempfile::tempdir().unwrap();
            let mut new = Db::open(&other.path().join(DATABASE)).unwrap();
            let unpacked = unpack(other.path(), &path, key).unwrap();
            assert_eq!(movements::count(&new, &Filter::default()).unwrap(), 0, "abrirla no cambia nada");
            unpacked.restore(&mut new, other.path()).unwrap();
            drop(unpacked);
            assert_eq!(movements::count(&new, &Filter::default()).unwrap(), 2);
            assert_eq!(attachments::read(&new, other.path(), &id).unwrap(), PDF);
            let left: Vec<_> = fs::read_dir(other.path()).unwrap().flatten().map(|e| e.file_name()).collect();
            assert!(!left.iter().any(|n| n.to_string_lossy().starts_with("restaurar-")), "{left:?}");
        }
        // Ni rastros a medias en el destino ni en la carpeta de datos.
        assert_eq!(fs::read_dir(out.path()).unwrap().count(), 2);
        assert!(!fs::read_dir(dir.path()).unwrap().flatten().any(|e| e.file_name().to_string_lossy().starts_with("copia-")));
    }

    #[test]
    fn con_otra_clave_o_sin_ella_no_abre() {
        let (dir, db, _) = home();
        let path = dir.path().join("x.caudal");
        assert!(message(create(&db, dir.path(), &path, Some("corta"))).contains("al menos 8"));
        assert!(!path.exists());
        create(&db, dir.path(), &path, Some("una clave larga")).unwrap();
        let raw = fs::read(&path).unwrap();
        assert!(!raw.windows(6).any(|w| w == b"SQLite" || w == b"boleta" || w == b"caudal"), "nada se lee sin la clave");
        assert_eq!(message(unpack(dir.path(), &path, None)), wrong_key().to_string());
        assert_eq!(message(unpack(dir.path(), &path, Some("otra clave larga"))), wrong_key().to_string());
    }

    #[test]
    fn una_copia_danada_o_cortada_no_se_usa() {
        let (dir, db, _) = home();
        for key in [None, Some("una clave larga")] {
            let path = dir.path().join("x.caudal");
            create(&db, dir.path(), &path, key).unwrap();
            let good = fs::read(&path).unwrap();
            // En los datos del comprobante, no en un hueco del formato.
            let at = if key.is_none() { good.windows(4).position(|w| w == b"%PDF").unwrap() } else { good.len() / 2 };
            let mut bad = good.clone();
            bad[at] ^= 1;
            for data in [&bad[..], &good[..good.len() / 2], b"cualquier cosa"] {
                fs::write(&path, data).unwrap();
                assert!(unpack(dir.path(), &path, key).is_err());
            }
        }
    }

    #[test]
    fn no_escribe_fuera_de_sus_carpetas() {
        for bad in ["../x", "attachments/../x", "attachments/a/b", "/etc/x", "otra/x", "attachments/", "attachments/.x", "x", "attachments/c:x", "attachments/..\\x"] {
            assert!(!is_ours(bad), "{bad}");
        }
        assert!(is_ours("attachments/0b1c.pdf") && is_ours("documentos/a.jpg"));

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("mala.caudal");
        let mut zip = ZipWriter::new(File::create(&path).unwrap());
        let entry = |p: &str| Entry { path: p.into(), size: 1, sha256: hex(Sha256::digest(b"x")) };
        let manifest = Manifest {
            format: 1,
            created_at: Utc::now(),
            app_version: String::new(),
            movements: 0,
            files: vec![entry(DATABASE), entry("../fuera.txt")],
            missing: vec![],
        };
        for (name, data) in [(DATABASE, b"x".to_vec()), ("../fuera.txt", b"x".to_vec()), (MANIFEST, serde_json::to_vec(&manifest).unwrap())] {
            zip.start_file(name, SimpleFileOptions::default()).unwrap();
            zip.write_all(&data).unwrap();
        }
        zip.finish().unwrap();
        let home = dir.path().join("datos");
        assert!(unpack(&home, &path, None).is_err());
        assert!(!dir.path().join("fuera.txt").exists());
    }

    #[test]
    fn si_falta_un_archivo_la_copia_se_hace_y_lo_dice() {
        let (dir, db, id) = home();
        fs::remove_file(attachments::path(&db, dir.path(), &id).unwrap()).unwrap();
        let made = create(&db, dir.path(), &dir.path().join("x.caudal"), None).unwrap();
        assert_eq!((made.movements, made.files, made.missing), (2, Some(0), 1));
    }

    #[test]
    fn las_copias_de_antes_y_una_base_que_no_abre() {
        let (dir, db, id) = home();
        let old = dir.path().join("vieja.db");
        db.backup_to(&old).unwrap();
        let unpacked = unpack(dir.path(), &old, None).unwrap();
        assert_eq!((unpacked.contents.movements, unpacked.contents.files), (2, None));

        let path = dir.path().join("x.caudal");
        create(&db, dir.path(), &path, None).unwrap();
        let other = tempfile::tempdir().unwrap();
        let database = other.path().join(DATABASE);
        fs::write(&database, "basura ".repeat(5_000)).unwrap();
        let back = unpack(other.path(), &path, None).unwrap().recover(&database, other.path()).unwrap();
        assert_eq!(movements::count(&back, &Filter::default()).unwrap(), 2);
        assert_eq!(attachments::read(&back, other.path(), &id).unwrap(), PDF);
    }
}
