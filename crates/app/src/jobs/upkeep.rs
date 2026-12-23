//! Lo que se mantiene al día solo, al abrir la app y cada hora.

use crate::alerts;
use caudal_core::services::movements::{self, Filter};
use caudal_core::services::{fx, proposals, recurring, taxes};
use caudal_core::Db;
use caudal_net::fx::Sunat;
use std::path::{Path, PathBuf};

const COPIES: usize = 7;
/// Un servicio gratuito de terceros: pocas consultas por vez.
const RATES_PER_ROUND: usize = 30;
const BETWEEN_RATES: std::time::Duration = std::time::Duration::from_millis(400);

pub fn backups_dir(data_dir: &Path) -> PathBuf {
    data_dir.join(caudal_core::db::BACKUPS)
}

/// Las copias que guardó la app, de la más nueva a la más antigua.
pub fn backups(data_dir: &Path) -> Vec<PathBuf> {
    let entries = std::fs::read_dir(backups_dir(data_dir)).into_iter().flatten().flatten();
    let mut list: Vec<_> = entries
        .filter(|e| e.path().extension().is_some_and(|x| x == "db"))
        .filter_map(|e| Some((e.metadata().ok()?.modified().ok()?, e.path())))
        .collect();
    list.sort_unstable();
    list.into_iter().rev().map(|(_, path)| path).collect()
}

/// Una copia por día; se conservan las últimas.
fn daily_backup(db: &Db, data_dir: &Path) -> caudal_core::Result<()> {
    let path = backups_dir(data_dir).join(format!("caudal-{}.db", db.today()));
    if !path.exists() {
        std::fs::create_dir_all(backups_dir(data_dir))?;
        db.backup_to(&path)?;
        // Una base sin movimientos no desplaza a las copias que sí tienen.
        if movements::count(db, &Filter::default())? == 0 {
            return Ok(());
        }
        for old in backups(data_dir).into_iter().skip(COPIES) {
            std::fs::remove_file(old)?;
        }
    }
    Ok(())
}

/// Tasas de los movimientos en dólares que no la tienen. Sin internet, otro día.
async fn exchange_rates(db: &Db) -> caudal_core::Result<()> {
    // Las pruebas no salen a internet.
    if cfg!(feature = "e2e") {
        return Ok(());
    }
    let sunat = Sunat::default();
    for (i, date) in fx::missing_dates(db)?.into_iter().take(RATES_PER_ROUND).enumerate() {
        if i > 0 {
            tokio::time::sleep(BETWEEN_RATES).await;
        }
        match sunat.rate(date).await {
            // Bajo la fecha pedida: en feriados responde con la última publicada.
            Ok(Some(rate)) => fx::save(db, date, rate.buy, rate.sell)?,
            Ok(None) => {}
            Err(_) => break,
        }
    }
    fx::fill(db).map(drop)
}

/// Los pagos a cuenta que están por vencer. Cada aviso sale una sola vez.
fn tax_reminders(db: &Db) -> caudal_core::Result<()> {
    for reminder in taxes::pending_reminders(db)? {
        if alerts::send(&reminder.title(), &reminder.body()) {
            taxes::mark_reminded(db, &reminder)?;
        }
    }
    Ok(())
}

pub async fn round(db: Db, data_dir: PathBuf) -> Result<(), String> {
    // Cada una por su cuenta: sin espacio para la copia, lo demás sigue al día.
    let results = [
        daily_backup(&db, &data_dir),
        recurring::materialize_all(&db).map(drop),
        proposals::close_documents(&db),
        tax_reminders(&db),
        exchange_rates(&db).await,
    ];
    // Lo que falle queda anotado en Ajustes: con el USB guardado, avisar cada hora sería ruido.
    let _ = super::backup::run_outside(&db, &data_dir, false);
    results.into_iter().find_map(Result::err).map_or(Ok(()), |e| Err(e.to_string()))
}
