//! Elegir y guardar archivos con los diálogos del sistema.

use crate::ui::state::App;
use std::path::PathBuf;

/// Pregunta dónde guardar y escribe. Avisa el resultado.
pub async fn save(app: App, name: &str, bytes: Vec<u8>) {
    let Some(path) = save_path(name).await else { return };
    match std::fs::write(&path, bytes) {
        Ok(()) => app.notify(format!("Guardado en {}", path.display())),
        Err(e) => app.error(format!("No se pudo guardar: {e}")),
    }
}

/// Dónde guardar; `None` si se cancela.
pub async fn save_path(name: &str) -> Option<PathBuf> {
    // Los diálogos del sistema no se pueden manejar desde una prueba.
    #[cfg(feature = "e2e")]
    if let Some(dir) = std::env::var_os("CAUDAL_E2E_SAVE_DIR") {
        return Some(PathBuf::from(dir).join(name));
    }
    let file = rfd::AsyncFileDialog::new().set_file_name(name).save_file().await?;
    Some(file.path().to_owned())
}

/// Uno o varios archivos con esas extensiones; vacío si se cancela.
pub async fn pick(kind: &str, extensions: &[&str]) -> Vec<PathBuf> {
    #[cfg(feature = "e2e")]
    if let Some(files) = std::env::var_os("CAUDAL_E2E_PICK") {
        return std::fs::read_dir(files)
            .into_iter()
            .flatten()
            .filter_map(|e| Some(e.ok()?.path()))
            .filter(|p| p.extension().is_some_and(|e| extensions.iter().any(|x| e.eq_ignore_ascii_case(x))))
            .collect();
    }
    rfd::AsyncFileDialog::new()
        .add_filter(kind, extensions)
        .pick_files()
        .await
        .unwrap_or_default()
        .iter()
        .map(|f| f.path().to_owned())
        .collect()
}

/// Una carpeta; `None` si se cancela.
pub async fn pick_folder() -> Option<PathBuf> {
    #[cfg(feature = "e2e")]
    if let Some(dir) = std::env::var_os("CAUDAL_E2E_FOLDER") {
        return Some(dir.into());
    }
    Some(rfd::AsyncFileDialog::new().pick_folder().await?.path().to_owned())
}

/// Copia al portapapeles y avisa.
pub fn copy(app: App, text: &str) {
    // Las pruebas no pisan lo que la persona tenga copiado.
    #[cfg(feature = "e2e")]
    let result = std::fs::write(app.data_dir().join("portapapeles.txt"), text).map_err(|e| e.to_string());
    #[cfg(not(feature = "e2e"))]
    let result = arboard::Clipboard::new().and_then(|mut c| c.set_text(text)).map_err(|e| e.to_string());
    match result {
        Ok(()) => app.notify("Copiado"),
        Err(e) => app.error(format!("No se pudo copiar: {e}")),
    }
}
