//! El programa `whisper` de OpenAI, si la persona ya lo tenía. Se usa solo con un
//! modelo que ya descargó: si no, bajaría uno por su cuenta y sin preguntar.

use crate::{wav, whisper, Failure};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

/// De mejor a peor para dictar: el más grande tarda demasiado sin tarjeta gráfica.
const MODELS: [&str; 5] = ["turbo", "small", "medium", "base", "tiny"];
const LIMIT: Duration = Duration::from_secs(180);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Program {
    path: PathBuf,
    pub model: String,
}

fn downloaded(cache: &Path) -> Option<&'static str> {
    MODELS.into_iter().find(|m| {
        let file = if *m == "turbo" { "large-v3-turbo" } else { m };
        cache.join(format!("{file}.pt")).is_file()
    })
}

fn cache() -> Option<PathBuf> {
    let base = std::env::var_os("XDG_CACHE_HOME").map(PathBuf::from).filter(|p| p.is_absolute());
    Some(base.or_else(|| Some(std::env::home_dir()?.join(".cache")))?.join("whisper"))
}

impl Program {
    pub fn find() -> Option<Self> {
        let path = caudal_agents::program("whisper")?;
        #[cfg(feature = "e2e")]
        if std::env::var_os("CAUDAL_WHISPER").is_some() {
            return Some(Self { path, model: "prueba".into() });
        }
        Some(Self { path, model: downloaded(&cache()?)?.into() })
    }

    /// Le pasa el audio en un archivo, que se borra al terminar.
    pub async fn write(&self, audio: &[f32], hint: &str, data_dir: &Path) -> Result<String, Failure> {
        let dir = Folder::create(data_dir.join("voz").join("dictado"))?;
        let sound = dir.0.join("audio.wav");
        wav::write(&sound, audio)?;
        let mut c = caudal_agents::prepare(&self.path);
        c.arg(&sound).args(["--model", &self.model, "--language", "es", "--task", "transcribe", "--fp16", "False"]);
        c.args(["--verbose", "False", "--output_format", "txt", "--initial_prompt", hint, "--output_dir"]).arg(&dir.0);
        c.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::piped()).kill_on_drop(true);
        let slow = |_| Failure::Other("Tu whisper tardó demasiado.".into());
        let output = tokio::time::timeout(LIMIT, c.output()).await.map_err(slow)??;
        let text = std::fs::read_to_string(dir.0.join("audio.txt"));
        if !output.status.success() || text.is_err() {
            let said = String::from_utf8_lossy(&output.stderr);
            let last = said.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("no dijo por qué");
            return Err(Failure::Other(format!("Tu whisper no pudo: {}", last.chars().take(200).collect::<String>())));
        }
        whisper::clean(&text?, hint).ok_or(Failure::NothingHeard)
    }
}

/// Lo dictado que quedó en el disco si la app se cerró de golpe mientras se escribía.
pub fn sweep(data_dir: &Path) {
    let _ = std::fs::remove_dir_all(data_dir.join("voz").join("dictado"));
}

struct Folder(PathBuf);
impl Folder {
    fn create(path: PathBuf) -> std::io::Result<Self> {
        std::fs::create_dir_all(&path)?;
        Ok(Self(path))
    }
}
impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn fake(dir: &Path, body: &str) -> Program {
        let path = dir.join("whisper");
        std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        Program { path, model: "small".into() }
    }

    #[tokio::test]
    async fn usa_el_programa_instalado_y_no_deja_el_audio() {
        let dir = tempfile::tempdir().unwrap();
        let good = fake(dir.path(), r#"case "$*" in *"--model small"*"--language es"*) ;; *) exit 9;; esac; cp "$1" /dev/null || exit 8; echo " Pagué 20 soles. " > "$(dirname "$1")/audio.txt""#);
        assert_eq!(good.write(&[0.1; 1600], "Yape", dir.path()).await.unwrap(), "Pagué 20 soles.");
        assert!(!dir.path().join("voz/dictado").exists());
        let bad = fake(dir.path(), "echo 'falta ffmpeg' >&2; exit 1");
        assert_eq!(bad.write(&[0.1; 1600], "", dir.path()).await, Err(Failure::Other("Tu whisper no pudo: falta ffmpeg".into())));
    }

    #[test]
    fn solo_cuenta_un_modelo_ya_descargado() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(downloaded(dir.path()), None);
        std::fs::write(dir.path().join("base.pt"), "").unwrap();
        std::fs::write(dir.path().join("small.pt"), "").unwrap();
        assert_eq!(downloaded(dir.path()), Some("small"));
    }
}
