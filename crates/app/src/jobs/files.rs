//! Archivos que la persona elige o suelta: PDF, correos .eml, fotos y tablas.

use super::parser_deps;
use caudal_core::parsers::{AccountStatement, ParserDeps};
use caudal_core::services::documents::{self, DocumentStatus, FileContent};
use caudal_core::services::statement_import::{self, Separate, Summary};
use caudal_core::Db;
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

#[derive(Debug, Clone, PartialEq)]
pub enum Outcome {
    /// Estado de ahorros: se muestra qué agregaría y se confirma.
    Statement(Box<Found>),
    /// Se entendió y ya creó estos movimientos.
    Imported(usize),
    /// Ya se había leído antes.
    Repeated,
    /// Espera al agente.
    Waiting,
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
        "csv" | "txt" => ("text/plain", FileContent::Text(String::from_utf8_lossy(&bytes).into_owned())),
        _ => return Err("Caudal lee PDF, correos .eml, fotos (PNG, JPG, WEBP, GIF), CSV y TXT".into()),
    };
    if matches!(&content, FileContent::Text(t) if t.trim().is_empty() && !content_type.starts_with("image/")) {
        return Err("No tiene texto. Si es un escaneo, súbelo como foto".into());
    }
    outcome(documents::ingest_file(db, data_dir, name, content_type, &bytes, content).map_err(text)?)
}

fn outcome(done: documents::Ingested) -> Result<Outcome, String> {
    Ok(match done.status {
        DocumentStatus::NeedsAgent => Outcome::Waiting,
        DocumentStatus::Done if done.created > 0 => Outcome::Imported(done.created),
        DocumentStatus::Failed => return Err("Se reconoció, pero no se pudo leer. Míralo en Por interpretar".into()),
        _ => Outcome::Repeated,
    })
}

/// Agrega lo que falta de los estados de ahorros que la persona ya revisó, en
/// orden: cada uno se vuelve a cruzar con lo que dejó el anterior.
pub fn import_statements(
    db: &Db,
    data_dir: &Path,
    list: Vec<(PathBuf, Found)>,
) -> Vec<Result<Added, String>> {
    list.into_iter().map(|(path, found)| import_statement(db, data_dir, &path, found)).collect()
}

fn import_statement(db: &Db, data_dir: &Path, path: &Path, found: Found) -> Result<Added, String> {
    let Found { statement, separate, .. } = found;
    let bytes = std::fs::read(path).map_err(|e| format!("No se pudo abrir: {e}"))?;
    let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
    let excluded = statement_import::preview(db, &statement, &separate).map_err(|e| e.to_string())?.created_excluded;
    documents::ingest_file(db, data_dir, &name, "application/pdf", &bytes, FileContent::Account(statement, separate))
        .map(|done| Added { total: done.created, excluded })
        .map_err(|e| e.to_string())
}
