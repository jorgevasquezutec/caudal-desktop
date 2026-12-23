//! Archivos que la persona elige o suelta: PDF, correos .eml, fotos y tablas.

use super::parser_deps;
use caudal_core::money::Currency;
use caudal_core::parsers::bank_table::{Columns, Reading, Table};
use caudal_core::parsers::{AccountBank, AccountStatement, ParserDeps};
use caudal_core::services::accounts;
use caudal_core::services::documents::{self, DocumentStatus, FileContent};
use caudal_core::services::statement_import::{self, Separate, Summary};
use caudal_core::Db;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

pub const EXTENSIONS: [&str; 9] = ["pdf", "eml", "png", "jpg", "jpeg", "webp", "gif", "csv", "txt"];

/// Un estado de ahorros leído, por confirmar.
#[derive(Debug, Clone, PartialEq)]
pub struct Found {
    pub statement: AccountStatement,
    pub summary: Summary,
    /// Las líneas que, según la persona, no son el movimiento que se les parece.
    pub separate: Separate,
}

/// La cuenta de la que es una tabla.
#[derive(Debug, Clone, PartialEq)]
pub enum Target {
    Unknown,
    /// Una nueva, de este banco.
    New(String),
    Known(String),
}

/// Lo que la persona ya dijo de los archivos con esas mismas columnas.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct Remembered {
    columns: Columns,
    account: Option<String>,
}
const REMEMBERED: &str = "bank_tables";

/// La tabla que exportó un banco, con lo que la persona dice de ella.
#[derive(Debug, Clone, PartialEq)]
pub struct Sheet {
    pub table: Table,
    pub columns: Columns,
    pub target: Target,
    pub currency: Currency,
    pub reading: Result<Reading, String>,
    /// Lo que agregaría; `Err` = falta decir algo.
    pub found: Result<Found, String>,
}

impl Sheet {
    fn new(db: &Db, table: Table) -> Option<Self> {
        let guess = table.guess()?;
        let known = db.setting::<BTreeMap<String, Remembered>>(REMEMBERED).ok().flatten().unwrap_or_default();
        let known = known.get(&table.signature()).cloned();
        let all = accounts::list(db).unwrap_or_default();
        let account = known.as_ref().and_then(|k| all.iter().find(|a| Some(&a.id) == k.account.as_ref()));
        let mut sheet = Self {
            currency: account.and_then(|a| a.currency).or_else(|| table.currency()).unwrap_or(Currency::Pen),
            target: account.map_or(Target::Unknown, |a| Target::Known(a.id.clone())),
            columns: known.map_or(guess, |k| k.columns),
            table,
            reading: Err(String::new()),
            found: Err(String::new()),
        };
        sheet.refresh(db);
        Some(sheet)
    }

    /// Vuelve a leer la tabla después de cambiar algo.
    pub fn refresh(&mut self, db: &Db) {
        self.reading = self.table.lines(&self.columns);
        self.found = self.read(db);
    }

    fn read(&self, db: &Db) -> Result<Found, String> {
        let reading = self.reading.as_ref().map_err(Clone::clone)?;
        let text = |e: caudal_core::Error| e.to_string();
        let (bank, number, account_id) = match &self.target {
            Target::Unknown => return Err("Elige de qué cuenta es para ver qué falta".into()),
            Target::New(bank) if bank.trim().is_empty() => return Err("Escribe de qué banco es la cuenta".into()),
            Target::New(bank) => (bank.trim().to_owned(), String::new(), None),
            Target::Known(id) => {
                let a = accounts::get(db, id).map_err(text)?;
                (a.provider.unwrap_or(a.name), a.number.unwrap_or_default(), Some(a.id))
            }
        };
        let days = || reading.lines.iter().map(|l| l.date);
        let (Some(period_start), Some(period_end)) = (days().min(), days().max()) else {
            return Err("No tiene ninguna operación con monto".into());
        };
        if period_end > db.today() {
            return Err("Tiene fechas que todavía no llegan: revisa la columna de la fecha".into());
        }
        let statement = AccountStatement {
            bank: AccountBank::new(&bank),
            account: number,
            currency: self.currency,
            period_start,
            period_end,
            balance: reading.balance,
            lines: reading.lines.clone(),
            table: true,
            account_id,
        };
        let separate = Separate::new();
        let summary = statement_import::preview(db, &statement, &separate).map_err(text)?;
        Ok(Found { statement, summary, separate })
    }

    /// Para que el próximo archivo de ese banco ya venga listo.
    fn remember(&self, db: &Db) -> caudal_core::Result<()> {
        let account = match &self.target {
            Target::Known(id) => Some(id.clone()),
            Target::New(bank) => accounts::of_statement(db, bank, "", self.currency)?.map(|a| a.id),
            Target::Unknown => None,
        };
        let mut all = db.setting::<BTreeMap<String, Remembered>>(REMEMBERED)?.unwrap_or_default();
        all.insert(self.table.signature(), Remembered { columns: self.columns.clone(), account });
        db.set_setting(REMEMBERED, &all)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Outcome {
    /// La tabla de un banco: falta confirmar la cuenta y las columnas.
    Table(Box<Sheet>),
    /// Estado de ahorros: se muestra qué agregaría y se confirma.
    Statement(Box<Found>),
    /// Se entendió y ya creó estos movimientos.
    Imported(usize),
    /// Ya se había leído antes.
    Repeated,
    /// Espera al agente.
    Waiting,
}

impl Outcome {
    /// Lo que se agregaría si la persona confirma.
    pub fn found(&self) -> Option<&Found> {
        match self {
            Self::Statement(found) => Some(found),
            Self::Table(sheet) => sheet.found.as_ref().ok(),
            _ => None,
        }
    }
    pub fn found_mut(&mut self) -> Option<&mut Found> {
        match self {
            Self::Statement(found) => Some(found),
            Self::Table(sheet) => sheet.found.as_mut().ok(),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct FileResult {
    pub path: PathBuf,
    pub name: String,
    pub outcome: Result<Outcome, String>,
}

/// Lo que se agregó de un estado de ahorros.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Added {
    pub total: usize,
    /// De ellos, los que no cuentan: pagos de tarjeta y pases entre cuentas propias.
    pub excluded: usize,
}

/// Lee los archivos, uno por uno: el error de uno no detiene a los demás. Los
/// estados de ahorros quedan al final, del mes más antiguo al más nuevo.
pub fn read(db: &Db, data_dir: &Path, paths: Vec<PathBuf>) -> Vec<FileResult> {
    let deps = parser_deps();
    let mut results: Vec<_> = paths
        .into_iter()
        .map(|path| {
            let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
            let outcome = read_one(db, data_dir, &path, &name, &deps);
            FileResult { path, name, outcome }
        })
        .collect();
    results.sort_by_key(|r| match &r.outcome {
        Ok(Outcome::Statement(found)) => Some(found.statement.period_end),
        _ => None,
    });
    results
}

fn read_one(
    db: &Db,
    data_dir: &Path,
    path: &Path,
    name: &str,
    deps: &dyn ParserDeps,
) -> Result<Outcome, String> {
    let text = |e: caudal_core::Error| e.to_string();
    // Antes de cargarlo entero en memoria.
    let size = path.metadata().map_err(|e| format!("No se pudo abrir: {e}"))?.len();
    if size == 0 || size > documents::MAX_FILE_BYTES as u64 {
        return Err("El archivo está vacío o pesa más de 20 MB".into());
    }
    let bytes = std::fs::read(path).map_err(|e| format!("No se pudo abrir: {e}"))?;
    let extension = path.extension().unwrap_or_default().to_string_lossy().to_lowercase();
    if extension == "eml" {
        let mail = caudal_net::eml::read(&bytes).map_err(|e| e.to_string())?;
        let id = documents::file_id(&bytes);
        let known = documents::known_ids(db, std::slice::from_ref(&id)).map_err(text)?;
        if !known.is_empty() {
            return Ok(Outcome::Repeated);
        }
        return outcome(documents::ingest_email(db, &id, &mail, deps).map_err(text)?);
    }
    let (content_type, content) = match extension.as_str() {
        "pdf" => {
            let content = documents::read_pdf(&bytes, super::statement_secret().as_deref(), deps).map_err(text)?;
            if let FileContent::Account(statement, separate) = content {
                let summary = statement_import::preview(db, &statement, &separate).map_err(text)?;
                return Ok(Outcome::Statement(Box::new(Found { statement, summary, separate })));
            }
            ("application/pdf", content)
        }
        "png" => ("image/png", FileContent::Text(String::new())),
        "jpg" | "jpeg" => ("image/jpeg", FileContent::Text(String::new())),
        "webp" => ("image/webp", FileContent::Text(String::new())),
        "gif" => ("image/gif", FileContent::Text(String::new())),
        "csv" | "txt" => {
            if let Some(sheet) = Table::read(&bytes).and_then(|t| Sheet::new(db, t)) {
                return Ok(Outcome::Table(Box::new(sheet)));
            }
            plain(&bytes)
        }
        _ => return Err("Caudal lee PDF, correos .eml, fotos (PNG, JPG, WEBP, GIF), CSV y TXT".into()),
    };
    if matches!(&content, FileContent::Text(t) if t.trim().is_empty() && !content_type.starts_with("image/")) {
        return Err("No tiene texto. Si es un escaneo, súbelo como foto".into());
    }
    outcome(documents::ingest_file(db, data_dir, name, content_type, &bytes, content).map_err(text)?)
}

fn plain(bytes: &[u8]) -> (&'static str, FileContent) {
    ("text/plain", FileContent::Text(String::from_utf8_lossy(bytes).into_owned()))
}

/// La persona prefiere que esa tabla la lea su agente.
pub fn leave_to_agent(db: &Db, data_dir: &Path, path: &Path) -> Result<Outcome, String> {
    let bytes = std::fs::read(path).map_err(|e| format!("No se pudo abrir: {e}"))?;
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let (content_type, content) = plain(&bytes);
    outcome(documents::ingest_file(db, data_dir, &name, content_type, &bytes, content).map_err(|e| e.to_string())?)
}

fn outcome(done: documents::Ingested) -> Result<Outcome, String> {
    Ok(match done.status {
        DocumentStatus::NeedsAgent => Outcome::Waiting,
        DocumentStatus::Done if done.created > 0 => Outcome::Imported(done.created),
        DocumentStatus::Failed => return Err("Se reconoció, pero no se pudo leer. Míralo en Por interpretar".into()),
        _ => Outcome::Repeated,
    })
}

/// Agrega lo que falta de los estados y las tablas que la persona ya revisó, en
/// orden: cada uno se vuelve a cruzar con lo que dejó el anterior.
pub fn import_statements(
    db: &Db,
    data_dir: &Path,
    list: Vec<(PathBuf, Outcome)>,
) -> Vec<Result<Added, String>> {
    let one = |(path, outcome): (PathBuf, Outcome)| {
        let found = outcome.found().cloned().ok_or("Falta decir de qué cuenta es")?;
        let added = import_statement(db, data_dir, &path, found)?;
        if let Outcome::Table(sheet) = &outcome {
            sheet.remember(db).map_err(|e| e.to_string())?;
        }
        Ok(added)
    };
    list.into_iter().map(one).collect()
}

fn import_statement(db: &Db, data_dir: &Path, path: &Path, found: Found) -> Result<Added, String> {
    let Found { statement, separate, .. } = found;
    let bytes = std::fs::read(path).map_err(|e| format!("No se pudo abrir: {e}"))?;
    let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
    let excluded = statement_import::preview(db, &statement, &separate).map_err(|e| e.to_string())?.created_excluded;
    let content_type = if statement.table { "text/csv" } else { "application/pdf" };
    documents::ingest_file(db, data_dir, &name, content_type, &bytes, FileContent::Account(statement, separate))
        .map(|done| Added { total: done.created, excluded })
        .map_err(|e| e.to_string())
}
