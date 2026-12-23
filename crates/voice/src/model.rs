//! El modelo que transcribe: se baja una sola vez, si la persona quiere.

use crate::Failure;
use sha2::{Digest, Sha256};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Duration;

const FILE: &str = "ggml-small-q5_1.bin";
const URL: &str = "https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-small-q5_1.bin";
const SHA256: &str = "ae85e4a935d7a567bd102fe55afc16bb595bdb618e11b2fc7591bc08120411bb";
pub const MODEL_BYTES: u64 = 190_085_487;

fn folder(data_dir: &Path) -> PathBuf {
    data_dir.join("voz")
}

/// Dónde está, si ya se bajó. El nombre definitivo solo lo tiene uno completo y comprobado.
pub fn installed(data_dir: &Path) -> Option<PathBuf> {
    Some(folder(data_dir).join(FILE)).filter(|p| p.is_file())
}

pub fn remove(data_dir: &Path) -> std::io::Result<()> {
    match std::fs::remove_file(folder(data_dir).join(FILE)) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

/// Lo baja y comprueba que sea exactamente el esperado. `progress` va de 0 a 1.
/// Si se cancela, no queda nada a medias.
pub async fn download(data_dir: &Path, progress: impl FnMut(f32)) -> Result<PathBuf, Failure> {
    #[cfg(feature = "e2e")]
    if let Ok(given) = std::env::var("CAUDAL_E2E_MODELO") {
        let (url, hash) = given.split_once('#').expect("dirección#huella");
        return fetch(url, hash, data_dir, progress).await;
    }
    fetch(URL, SHA256, data_dir, progress).await
}

async fn fetch(url: &str, hash: &str, data_dir: &Path, mut progress: impl FnMut(f32)) -> Result<PathBuf, Failure> {
    let offline = |e: reqwest::Error| {
        if e.is_connect() || e.is_timeout() {
            return Failure::Other("No hay conexión a internet para bajar el modelo.".into());
        }
        Failure::Other(format!("No se pudo bajar el modelo: {}", e.without_url()))
    };
    std::fs::create_dir_all(folder(data_dir))?;
    // Sin límite total: con internet lento tarda. Sí se corta si deja de llegar algo.
    let client = reqwest::Client::builder().connect_timeout(Duration::from_secs(15)).read_timeout(Duration::from_secs(60));
    let mut answer = client.build().map_err(offline)?.get(url).send().await.map_err(offline)?.error_for_status().map_err(offline)?;
    let total = answer.content_length().unwrap_or(MODEL_BYTES).max(1);
    // Al soltarlo sin guardar, se borra solo.
    let mut file = Partial::create(folder(data_dir).join(format!("{FILE}.parcial")))?;
    let (mut seen, mut digest) = (0, Sha256::new());
    while let Some(bytes) = answer.chunk().await.map_err(offline)? {
        file.write(&bytes)?;
        digest.update(&bytes);
        seen += bytes.len() as u64;
        progress((seen as f64 / total as f64).min(1.0) as f32);
    }
    let found: String = digest.finalize().iter().map(|b| format!("{b:02x}")).collect();
    if found != hash {
        return Err(Failure::BadDownload);
    }
    let path = folder(data_dir).join(FILE);
    file.keep(&path)?;
    Ok(path)
}

struct Partial {
    file: Option<std::fs::File>,
    path: PathBuf,
}

impl Partial {
    fn create(path: PathBuf) -> std::io::Result<Self> {
        Ok(Self { file: Some(std::fs::File::create(&path)?), path })
    }
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<()> {
        self.file.as_mut().map_or(Ok(()), |f| f.write_all(bytes))
    }
    fn keep(mut self, to: &Path) -> std::io::Result<()> {
        if let Some(file) = self.file.take() {
            file.sync_all()?;
        }
        std::fs::rename(&self.path, to)
    }
}

impl Drop for Partial {
    fn drop(&mut self) {
        self.file = None;
        let _ = std::fs::remove_file(&self.path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wiremock::{matchers::any, Mock, MockServer, ResponseTemplate};

    #[tokio::test]
    async fn solo_se_queda_con_el_modelo_esperado() {
        let server = MockServer::start().await;
        Mock::given(any()).respond_with(ResponseTemplate::new(200).set_body_string("modelo")).mount(&server).await;
        let dir = tempfile::tempdir().unwrap();
        let left = || std::fs::read_dir(dir.path().join("voz")).unwrap().count();
        let other = "00".repeat(32);
        assert_eq!(fetch(&server.uri(), &other, dir.path(), |_| {}).await, Err(Failure::BadDownload));
        assert_eq!((installed(dir.path()), left()), (None, 0));

        let hash: String = Sha256::digest(b"modelo").iter().map(|b| format!("{b:02x}")).collect();
        let mut last = 0.0;
        let path = fetch(&server.uri(), &hash, dir.path(), |p| last = p).await.unwrap();
        assert_eq!((installed(dir.path()), left(), last), (Some(path), 1, 1.0));
        remove(dir.path()).unwrap();
        remove(dir.path()).unwrap();
        assert_eq!(installed(dir.path()), None);
        assert!(fetch("http://127.0.0.1:1/", &hash, dir.path(), |_| {}).await.unwrap_err().to_string().contains("conexión"));
    }
}
