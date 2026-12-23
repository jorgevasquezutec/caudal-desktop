//! La copia completa: cuando la persona la pide y, si eligió una carpeta fuera de
//! esta computadora (un USB, Drive, Dropbox), una al día.

use caudal_core::services::backup::{self, Contents, EXTENSION};
use caudal_core::services::movements::{self, Filter};
use caudal_core::Db;
use caudal_net::secrets::Secrets;
use chrono::NaiveDate;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

const KEY: &str = "copias";
/// Marca de que hay clave: el llavero solo se consulta al copiar o al restaurar.
pub const HAS_KEY: &str = "backup.has_key";
const FOLDER: &str = "backup.folder";
const LAST: &str = "backup.last";
const TROUBLE: &str = "backup.trouble";
const COPIES: usize = 7;
/// Un USB no está puesto todos los días: se avisa recién cuando ya pasó una semana.
const LATE_DAYS: i64 = 7;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Last {
    pub on: NaiveDate,
    pub files: usize,
    /// Comprobantes que la base menciona y ya no estaban.
    pub missing: usize,
}

/// Cómo va la copia fuera de esta computadora.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Outside {
    pub folder: PathBuf,
    pub last: Option<Last>,
    pub trouble: Option<String>,
}

pub fn outside(db: &Db) -> caudal_core::Result<Option<Outside>> {
    let Some(folder) = db.setting::<PathBuf>(FOLDER)? else { return Ok(None) };
    Ok(Some(Outside { folder, last: db.setting(LAST)?, trouble: db.setting(TROUBLE)? }))
}

/// Desde cuándo no se copia, si ya es para avisar.
pub fn late(db: &Db) -> caudal_core::Result<Option<Option<NaiveDate>>> {
    let Some(o) = outside(db)? else { return Ok(None) };
    let last = o.last.map(|l| l.on);
    let late = last.map_or(o.trouble.is_some(), |on| (db.today() - on).num_days() >= LATE_DAYS);
    Ok(late.then_some(last))
}

/// `None` deja de copiar ahí; las copias que ya están se quedan.
pub fn set_folder(db: &Db, folder: Option<&Path>) -> caudal_core::Result<()> {
    db.tx(|| {
        for key in [LAST, TROUBLE] {
            db.delete_setting(key)?;
        }
        match folder {
            Some(f) => db.set_setting(FOLDER, &f),
            None => db.delete_setting(FOLDER),
        }
    })
}

pub fn has_key(db: &Db) -> caudal_core::Result<bool> {
    Ok(db.setting(HAS_KEY)?.unwrap_or_default())
}

pub fn saved_key() -> Option<String> {
    Secrets::from_env().get(KEY).ok().flatten()
}

/// Con la marca puesta y sin la clave no se copia: saldría abierta sin que nadie lo note.
fn key(db: &Db) -> Result<Option<String>, String> {
    if !has_key(db).map_err(|e| e.to_string())? {
        return Ok(None);
    }
    let missing = || "No encuentro en tu llavero la clave de las copias. Escríbela otra vez en Ajustes".to_owned();
    Secrets::from_env().get(KEY).map_err(|e| e.to_string())?.ok_or_else(missing).map(Some)
}

/// Vacía la quita.
pub fn set_key(db: &Db, value: &str) -> Result<(), String> {
    let secrets = Secrets::from_env();
    if value.is_empty() {
        secrets.delete(KEY).map_err(|e| e.to_string())?;
    } else if value.chars().count() < backup::MIN_KEY {
        return Err(format!("Usa al menos {} caracteres. Varias palabras sueltas son fáciles de recordar.", backup::MIN_KEY));
    } else {
        secrets.set(KEY, value).map_err(|e| e.to_string())?;
    }
    db.set_setting(HAS_KEY, &!value.is_empty()).map_err(|e| e.to_string())
}

pub fn file_name(on: NaiveDate) -> String {
    format!("caudal-{on}.{EXTENSION}")
}

/// Guarda una copia donde diga la persona.
pub fn save(db: &Db, data_dir: &Path, out: &Path) -> Result<Contents, String> {
    backup::create(db, data_dir, out, key(db)?.as_deref()).map_err(|e| e.to_string())
}

/// Las copias diarias de esa carpeta, de la más nueva a la más antigua. Solo las que
/// tienen exactamente nuestro nombre: lo demás es de la persona.
fn daily(folder: &Path) -> Vec<PathBuf> {
    let ours = |name: &str| {
        let day = name.strip_prefix("caudal-").and_then(|n| n.strip_suffix(&format!(".{EXTENSION}")));
        day.is_some_and(|d| NaiveDate::parse_from_str(d, "%Y-%m-%d").is_ok_and(|on| file_name(on) == name))
    };
    let mut names: Vec<String> = std::fs::read_dir(folder)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|n| ours(n))
        .collect();
    names.sort_unstable();
    names.into_iter().rev().map(|n| folder.join(n)).collect()
}

fn copy_outside(db: &Db, data_dir: &Path, folder: &Path) -> Result<Last, String> {
    if !folder.is_dir() {
        return Err(format!("No encuentro la carpeta {}. Si es un USB, conéctalo.", folder.display()));
    }
    let on = db.today();
    let made = save(db, data_dir, &folder.join(file_name(on)))?;
    // Una base sin movimientos no desplaza a las copias que sí tienen.
    if made.movements > 0 {
        for old in daily(folder).into_iter().skip(COPIES) {
            let _ = std::fs::remove_file(old);
        }
    }
    Ok(Last { on, files: made.files.unwrap_or_default(), missing: made.missing })
}

/// La copia del día, si toca; con `now`, aunque ya esté hecha. Lo que falle queda
/// anotado para mostrarlo en Ajustes.
pub fn run_outside(db: &Db, data_dir: &Path, now: bool) -> Result<(), String> {
    let text = |e: caudal_core::Error| e.to_string();
    let Some(o) = outside(db).map_err(text)? else { return Ok(()) };
    let done = o.last.is_some_and(|l| l.on == db.today()) && o.trouble.is_none();
    if !now && (done || movements::count(db, &Filter::default()).map_err(text)? == 0) {
        return Ok(());
    }
    match copy_outside(db, data_dir, &o.folder) {
        Ok(last) => db.set_setting(LAST, &last).and_then(|()| db.delete_setting(TROUBLE)).map_err(text),
        Err(e) => {
            db.set_setting(TROUBLE, &e).map_err(text)?;
            Err(e)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use caudal_core::dates::from_iso;
    use caudal_core::money::Cents;
    use caudal_core::services::movements::NewMovement;

    #[test]
    fn una_al_dia_y_quedan_las_ultimas() {
        let (home, away) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let db = Db::open(&home.path().join("caudal.db")).unwrap().with_clock(|| from_iso("2026-07-20T15:00:00Z").unwrap());
        run_outside(&db, home.path(), false).unwrap();
        assert_eq!(late(&db).unwrap(), None, "sin carpeta no hay nada que avisar");
        movements::create(&db, NewMovement::expense(Cents(100))).unwrap();
        for day in 1..=9 {
            std::fs::write(away.path().join(format!("caudal-2026-07-0{day}.caudal")), "x").unwrap();
        }
        for theirs in ["caudal-notas.caudal", "caudal-2026-7-1.caudal", "foto.jpg"] {
            std::fs::write(away.path().join(theirs), "x").unwrap();
        }
        set_folder(&db, Some(away.path())).unwrap();
        run_outside(&db, home.path(), false).unwrap();
        let names: Vec<_> = daily(away.path()).iter().map(|p| p.file_name().unwrap().to_string_lossy().into_owned()).collect();
        assert_eq!((names.len(), names[0].as_str(), names[6].as_str()), (7, "caudal-2026-07-20.caudal", "caudal-2026-07-04.caudal"));
        assert_eq!(std::fs::read_dir(away.path()).unwrap().count(), 10, "lo ajeno no se toca");
        assert_eq!(outside(&db).unwrap().unwrap().last.unwrap().on, db.today());

        // El mismo día no se repite sola.
        std::fs::remove_file(away.path().join(&names[0])).unwrap();
        run_outside(&db, home.path(), false).unwrap();
        assert!(!away.path().join(&names[0]).exists());
        run_outside(&db, home.path(), true).unwrap();
        assert!(away.path().join(&names[0]).exists());
    }

    #[test]
    fn si_la_carpeta_no_esta_lo_anota_y_avisa_a_la_semana() {
        let home = tempfile::tempdir().unwrap();
        let path = home.path().join("caudal.db");
        let db = Db::open(&path).unwrap().with_clock(|| from_iso("2026-07-20T15:00:00Z").unwrap());
        movements::create(&db, NewMovement::expense(Cents(100))).unwrap();
        let away = home.path().join("usb");
        std::fs::create_dir(&away).unwrap();
        set_folder(&db, Some(&away)).unwrap();
        run_outside(&db, home.path(), false).unwrap();
        std::fs::remove_dir_all(&away).unwrap();
        let days = |s: &'static str| {
            let db = Db::open(&path).unwrap();
            match s {
                "22" => db.with_clock(|| from_iso("2026-07-22T15:00:00Z").unwrap()),
                _ => db.with_clock(|| from_iso("2026-07-27T15:00:00Z").unwrap()),
            }
        };
        let soon = days("22");
        assert!(run_outside(&soon, home.path(), false).unwrap_err().contains("USB"));
        assert!(outside(&soon).unwrap().unwrap().trouble.is_some());
        assert_eq!(late(&soon).unwrap(), None);
        assert_eq!(late(&days("27")).unwrap(), Some(Some(db.today())));
    }
}
