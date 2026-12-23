//! Conexión a SQLite. La app y el servidor MCP abren el mismo archivo a la vez:
//! WAL permite leer mientras el otro escribe y `busy_timeout` espera el turno.

use crate::dates;
use crate::error::{Error, Result};
use crate::text;
use chrono::{DateTime, NaiveDate, Utc};
use rusqlite::functions::FunctionFlags;
use rusqlite::{Connection, OptionalExtension};
use serde::{de::DeserializeOwned, Serialize};
use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::sync::Arc;

type Clock = Arc<dyn Fn() -> DateTime<Utc> + Send + Sync>;

/// Cada migración corre una sola vez, en orden. Nunca se edita una publicada:
/// se agrega otra al final.
const MIGRATIONS: &[&str] = &[
    include_str!("schema.sql"),
    include_str!("002_chat.sql"),
    include_str!("003_mail.sql"),
    include_str!("004_accounts.sql"),
    include_str!("005_budget.sql"),
];

/// Carpeta de las copias, junto a la base.
pub const BACKUPS: &str = "respaldos";

const DEFAULT_CATEGORIES: &[(&str, &str)] = &[
    ("Comida", "expense"),
    ("Transporte", "expense"),
    ("Servicios", "expense"),
    ("Entretenimiento", "expense"),
    ("Salud", "expense"),
    ("Otros", "expense"),
    ("Sueldo", "income"),
    ("Otros", "income"),
];

pub struct Db {
    pub conn: Connection,
    clock: Clock,
    depth: Cell<u32>,
}

/// `caudal.db` → `caudal.db-wal`.
fn beside(base: &Path, end: &str) -> PathBuf {
    let mut name = base.as_os_str().to_owned();
    name.push(end);
    name.into()
}

/// La base son tres archivos: el principal y los dos con que SQLite trabaja.
const PARTS: [&str; 3] = ["", "-wal", "-shm"];

fn rename_database(from: &Path, to: &Path) -> std::io::Result<()> {
    for end in PARTS {
        match std::fs::rename(beside(from, end), beside(to, end)) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e),
            _ => {}
        }
    }
    Ok(())
}

/// ¿Hubo datos aquí y ya no están? SQLite trata un archivo de 0 bytes como una base nueva.
fn is_lost(path: &Path) -> bool {
    let filled = |p: &Path| std::fs::metadata(p).is_ok_and(|m| m.len() > 0);
    let backups = path.with_file_name(BACKUPS);
    !filled(path)
        && !filled(&beside(path, "-wal"))
        && std::fs::read_dir(backups).into_iter().flatten().flatten().any(|e| {
            let copy = e.path();
            copy.extension().is_some_and(|x| x == "db") && filled(&copy)
        })
}

impl Db {
    pub fn open(path: &Path) -> Result<Self> {
        if is_lost(path) {
            return Err(Error::Lost);
        }
        Self::open_or_create(path)
    }

    fn open_or_create(path: &Path) -> Result<Self> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let conn = Connection::open(path)?;
        copy_before_migrating(&conn, path)?;
        Self::init(conn)
    }

    fn set_aside(path: &Path) -> Result<PathBuf> {
        let aside = path.with_file_name(format!("caudal-apartada-{}.db", Utc::now().timestamp()));
        rename_database(path, &aside)?;
        Ok(aside)
    }

    /// La base de `path` no abre: la aparta, sin borrarla, y pone `copy` en su lugar.
    /// Si la copia tampoco sirve, deja todo como estaba.
    pub fn recover(path: &Path, copy: &Path) -> Result<Self> {
        let aside = Self::set_aside(path)?;
        let restored = Self::open_or_create(path).and_then(|mut db| db.restore_from(copy).map(|()| db));
        if restored.is_err() {
            for end in PARTS {
                let _ = std::fs::remove_file(beside(path, end));
            }
            rename_database(&aside, path)?;
        }
        restored
    }

    /// Una base nueva aunque haya copias, porque la persona lo pidió.
    pub fn start_over(path: &Path) -> Result<Self> {
        Self::set_aside(path)?;
        Self::open_or_create(path)
    }

    pub fn in_memory() -> Result<Self> {
        Self::init(Connection::open_in_memory()?)
    }

    fn init(conn: Connection) -> Result<Self> {
        conn.busy_timeout(std::time::Duration::from_secs(10))?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "synchronous", "NORMAL")?;
        conn.pragma_update(None, "foreign_keys", "ON")?;
        // fold(texto): minúsculas sin tildes, para buscar "credito" y hallar "Crédito".
        conn.create_scalar_function(
            "fold",
            1,
            FunctionFlags::SQLITE_UTF8 | FunctionFlags::SQLITE_DETERMINISTIC,
            |ctx| Ok(ctx.get::<Option<String>>(0)?.map(|s| text::fold(&s))),
        )?;
        let db = Self { conn, clock: Arc::new(Utc::now), depth: Cell::new(0) };
        db.migrate()?;
        Ok(db)
    }

    fn migrate(&self) -> Result<()> {
        // "immediate" toma el candado de escritura antes de leer la versión: si
        // la app y el MCP abren una base nueva a la vez, solo uno la crea.
        self.conn.execute_batch("begin immediate")?;
        let run = || -> Result<()> {
            let version = version(&self.conn)?;
            if version > MIGRATIONS.len() as i64 {
                return Err(Error::Newer);
            }
            for (i, sql) in MIGRATIONS.iter().enumerate().skip(version as usize) {
                self.conn.execute_batch(sql)?;
                if i == 0 {
                    self.seed_categories()?;
                }
                self.conn.pragma_update(None, "user_version", i as i64 + 1)?;
            }
            Ok(())
        };
        match run() {
            Ok(()) => Ok(self.conn.execute_batch("commit")?),
            Err(e) => {
                let _ = self.conn.execute_batch("rollback");
                Err(e)
            }
        }
    }

    fn seed_categories(&self) -> Result<()> {
        for (name, kind) in DEFAULT_CATEGORIES {
            self.conn.execute(
                "insert into categories (id, name, kind, is_default, created_at) values (?1, ?2, ?3, 1, ?4)",
                (new_id(), name, kind, self.now_iso()),
            )?;
        }
        Ok(())
    }

    /// Fija la hora: solo para pruebas.
    pub fn with_clock(mut self, clock: impl Fn() -> DateTime<Utc> + Send + Sync + 'static) -> Self {
        self.clock = Arc::new(clock);
        self
    }
    pub fn now(&self) -> DateTime<Utc> {
        (self.clock)()
    }
    pub fn now_iso(&self) -> String {
        dates::to_iso(self.now())
    }
    /// Hoy en Lima.
    pub fn today(&self) -> NaiveDate {
        dates::lima_date(self.now())
    }

    /// Todo o nada. Se puede anidar: solo la llamada externa confirma.
    pub fn tx<T>(&self, f: impl FnOnce() -> Result<T>) -> Result<T> {
        let depth = self.depth.get();
        let (begin, commit, rollback) = if depth == 0 {
            ("begin immediate".to_owned(), "commit".to_owned(), "rollback".to_owned())
        } else {
            (
                format!("savepoint s{depth}"),
                format!("release s{depth}"),
                format!("rollback to s{depth}; release s{depth}"),
            )
        };
        self.conn.execute_batch(&begin)?;
        self.depth.set(depth + 1);
        let result = f();
        self.depth.set(depth);
        match result {
            Ok(v) => {
                self.conn.execute_batch(&commit)?;
                Ok(v)
            }
            Err(e) => {
                let _ = self.conn.execute_batch(&rollback);
                Err(e)
            }
        }
    }

    /// Cambia cuando OTRA conexión escribe (el agente por MCP, por ejemplo).
    pub fn data_version(&self) -> Result<i64> {
        Ok(self.conn.query_row("pragma data_version", [], |r| r.get(0))?)
    }

    /// Copia completa y consistente en `path`, aunque otro proceso esté escribiendo.
    pub fn backup_to(&self, path: &Path) -> Result<()> {
        // Primero aparte: un corte a mitad no deja una copia rota con el nombre bueno.
        let partial = path.with_extension("parcial");
        let _ = std::fs::remove_file(&partial);
        self.conn.execute("vacuum into ?1", [partial.to_string_lossy()])?;
        Ok(std::fs::rename(partial, path)?)
    }

    /// ¿Es una base de Caudal, sana y que esta versión entiende?
    pub fn check_copy(path: &Path) -> Result<()> {
        use rusqlite::{Connection, OpenFlags};
        let not_caudal = || crate::Error::invalid("Ese archivo no es una copia de Caudal o está dañado");
        let copy = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        let check = |sql: &str| copy.query_row(sql, [], |r| r.get::<_, String>(0));
        let tables = "select count(*) || '' from sqlite_schema where name in ('movements', 'categories', 'settings')";
        if check("pragma quick_check").ok().as_deref() != Some("ok") || check(tables).ok().as_deref() != Some("3") {
            return Err(not_caudal());
        }
        let version: i64 = copy.query_row("pragma user_version", [], |r| r.get(0))?;
        if version > MIGRATIONS.len() as i64 {
            return Err(crate::Error::invalid("Esa copia es de una versión más nueva de Caudal: actualiza la app"));
        }
        Ok(())
    }

    /// Reemplaza todo por el contenido de una copia. Si la copia no es de Caudal
    /// o está dañada, no toca nada.
    pub fn restore_from(&mut self, path: &Path) -> Result<()> {
        Self::check_copy(path)?;
        self.conn.restore("main", path, None::<fn(rusqlite::backup::Progress)>)?;
        self.migrate()
    }

    pub fn setting<T: DeserializeOwned>(&self, key: &str) -> Result<Option<T>> {
        let raw: Option<String> =
            self.conn.query_row("select value from settings where key = ?1", [key], |r| r.get(0)).optional()?;
        Ok(raw.map(|s| serde_json::from_str(&s)).transpose()?)
    }
    pub fn set_setting<T: Serialize>(&self, key: &str, value: &T) -> Result<()> {
        self.conn.execute(
            "insert into settings (key, value) values (?1, ?2) on conflict (key) do update set value = excluded.value",
            (key, serde_json::to_string(value)?),
        )?;
        Ok(())
    }
    pub fn delete_setting(&self, key: &str) -> Result<()> {
        self.conn.execute("delete from settings where key = ?1", [key])?;
        Ok(())
    }
}

/// ¿El archivo es una base de SQLite?
pub fn is_database(path: &Path) -> Result<bool> {
    use std::io::Read;
    let mut head = vec![];
    std::fs::File::open(path)?.take(16).read_to_end(&mut head)?;
    Ok(head == b"SQLite format 3\0")
}

fn version(conn: &Connection) -> Result<i64> {
    Ok(conn.query_row("pragma user_version", [], |r| r.get(0))?)
}

/// Antes de cambiar la forma de una base que ya se usa, se guarda tal como está.
fn copy_before_migrating(conn: &Connection, path: &Path) -> Result<()> {
    let version = version(conn)?;
    if version == 0 || version >= MIGRATIONS.len() as i64 {
        return Ok(());
    }
    let dir = path.parent().unwrap_or(Path::new("")).join(BACKUPS);
    let copy = dir.join(format!("caudal-antes-de-actualizar-{version}.db"));
    if !copy.exists() {
        std::fs::create_dir_all(&dir)?;
        conn.execute("vacuum into ?1", [copy.to_string_lossy()])?;
    }
    Ok(())
}

pub fn new_id() -> String {
    uuid::Uuid::new_v4().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn una_base_vacia_o_que_falta_no_pasa_por_nueva_si_hay_copias() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("caudal.db");
        let copy = dir.path().join(BACKUPS).join("caudal-2026-07-01.db");
        std::fs::create_dir_all(copy.parent().unwrap()).unwrap();
        let db = Db::open(&path).unwrap();
        db.set_setting("a", &1).unwrap();
        db.backup_to(&copy).unwrap();
        drop(db);
        for end in PARTS {
            let _ = std::fs::remove_file(beside(&path, end));
        }
        assert!(matches!(Db::open(&path), Err(Error::Lost)), "falta");
        std::fs::write(&path, "").unwrap();
        assert!(matches!(Db::open(&path), Err(Error::Lost)), "0 bytes");
        assert_eq!(Db::recover(&path, &copy).unwrap().setting("a").unwrap(), Some(1));
        assert_eq!(Db::open(&path).unwrap().setting("a").unwrap(), Some(1));

        std::fs::write(&path, "").unwrap();
        for end in ["-wal", "-shm"] {
            let _ = std::fs::remove_file(beside(&path, end));
        }
        assert_eq!(Db::start_over(&path).unwrap().setting::<i32>("a").unwrap(), None);
        assert!(Db::open(&path).is_ok(), "ya no se vuelve a preguntar");
    }

    #[test]
    fn respalda_y_restaura_todo() {
        let dir = tempfile::tempdir().unwrap();
        let mut db = Db::open(&dir.path().join("caudal.db")).unwrap();
        db.set_setting("a", &1).unwrap();
        let copy = dir.path().join("copia.db");
        db.backup_to(&copy).unwrap();
        db.backup_to(&copy).unwrap();
        db.set_setting("a", &2).unwrap();
        // Una segunda conexión (el agente) sigue funcionando después.
        let other = Db::open(&dir.path().join("caudal.db")).unwrap();
        db.restore_from(&copy).unwrap();
        assert_eq!((db.setting("a").unwrap(), other.setting("a").unwrap()), (Some(1), Some(1)));

        let bad = dir.path().join("mala.db");
        std::fs::write(&bad, "no es una base").unwrap();
        assert!(db.restore_from(&bad).is_err());
        Connection::open(bad.with_extension("vacia")).unwrap().execute_batch("create table x (y)").unwrap();
        assert!(db.restore_from(&bad.with_extension("vacia")).is_err());
        assert_eq!(db.setting("a").unwrap(), Some(1), "un intento fallido no toca nada");
    }

    #[test]
    fn si_la_base_se_dano_se_aparta_y_entra_una_copia() {
        let dir = tempfile::tempdir().unwrap();
        let (path, copy) = (dir.path().join("caudal.db"), dir.path().join("copia.db"));
        let db = Db::open(&path).unwrap();
        db.set_setting("a", &1).unwrap();
        db.backup_to(&copy).unwrap();
        drop(db);
        let garbage = "basura ".repeat(2_000);
        std::fs::write(&path, &garbage).unwrap();
        assert!(Db::open(&path).is_err());

        let bad = dir.path().join("mala.db");
        std::fs::write(&bad, "nada").unwrap();
        assert!(Db::recover(&path, &bad).is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), garbage, "no se pierde ni lo dañado");

        assert_eq!(Db::recover(&path, &copy).unwrap().setting("a").unwrap(), Some(1));
        assert_eq!(Db::open(&path).unwrap().setting("a").unwrap(), Some(1));
        let aside = std::fs::read_dir(dir.path()).unwrap().flatten().find(|e| e.file_name().to_string_lossy().contains("apartada"));
        assert_eq!(std::fs::read_to_string(aside.unwrap().path()).unwrap(), garbage);
    }

    #[test]
    fn al_actualizar_guarda_una_copia_y_no_abre_lo_mas_nuevo() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("caudal.db");
        let old = Connection::open(&path).unwrap();
        old.execute_batch(MIGRATIONS[0]).unwrap();
        old.execute("insert into settings values ('a', '1')", []).unwrap();
        old.pragma_update(None, "user_version", 1).unwrap();
        drop(old);
        let db = Db::open(&path).unwrap();
        assert_eq!(db.setting("a").unwrap(), Some(1));
        let copy = Connection::open(dir.path().join(BACKUPS).join("caudal-antes-de-actualizar-1.db")).unwrap();
        assert_eq!(version(&copy).unwrap(), 1);

        db.conn.pragma_update(None, "user_version", 99).unwrap();
        drop(db);
        assert!(Db::open(&path).err().unwrap().to_string().contains("más nueva"));
    }

    #[test]
    fn crea_el_esquema_una_sola_vez() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sub/caudal.db");
        let count = |db: &Db| -> i64 { db.conn.query_row("select count(*) from categories", [], |r| r.get(0)).unwrap() };
        assert_eq!(count(&Db::open(&path).unwrap()), 8);
        assert_eq!(count(&Db::open(&path).unwrap()), 8);
    }

    #[test]
    fn una_transaccion_anidada_que_falla_no_arrastra_a_la_externa() {
        let db = Db::in_memory().unwrap();
        db.tx(|| {
            db.set_setting("a", &1)?;
            let inner: Result<()> = db.tx(|| {
                db.set_setting("b", &2)?;
                Err(Error::invalid("no"))
            });
            assert!(inner.is_err());
            Ok(())
        })
        .unwrap();
        assert_eq!(db.setting::<i32>("a").unwrap(), Some(1));
        assert_eq!(db.setting::<i32>("b").unwrap(), None);
    }

    #[test]
    fn otra_conexion_que_escribe_cambia_la_version() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("caudal.db");
        let app = Db::open(&path).unwrap();
        let mcp = Db::open(&path).unwrap();
        let before = app.data_version().unwrap();
        mcp.set_setting("x", &true).unwrap();
        assert_ne!(app.data_version().unwrap(), before);
        assert_eq!(app.setting::<bool>("x").unwrap(), Some(true));
    }

    #[test]
    fn busca_sin_tildes() {
        let db = Db::in_memory().unwrap();
        let hit: bool =
            db.conn.query_row("select fold('Crédito ÑU') like '%credito nu%'", [], |r| r.get(0)).unwrap();
        assert!(hit);
    }
}
