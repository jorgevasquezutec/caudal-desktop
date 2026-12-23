//! Hablarle al asistente: del micrófono al chat. Lo dicho se escribe aquí mismo y
//! se envía como si se hubiera tecleado; la persona lo ve en la conversación.

use super::Work;
use caudal_voice::{Engine, Failure, Recording, Whisper, HINT, MAX_SECONDS};
use dioxus::core::spawn_forever;
use dioxus::prelude::*;
use std::time::{Duration, Instant};
use tokio::task::{spawn_blocking, JoinError};

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Voice {
    Off,
    /// No hay con qué escribir lo dicho: se ofrece bajar el modelo.
    Missing,
    Starting,
    /// `level` va de 0 a 1.
    Listening { seconds: u32, level: f32 },
    Writing,
}

fn broken(e: JoinError) -> Failure {
    Failure::Other(e.to_string())
}

impl Work {
    pub fn talk(mut self) {
        if !matches!(*self.voice.peek(), Voice::Off | Voice::Missing) || self.thinking.peek().is_some() {
            return;
        }
        let Some(engine) = caudal_voice::engine(&self.app.data_dir()) else {
            self.voice.set(Voice::Missing);
            return;
        };
        self.said.set(false);
        self.voice.set(Voice::Starting);
        let task = spawn_forever(async move {
            let result = self.listen(engine).await;
            self.voice.set(Voice::Off);
            self.talking.set(None);
            match result {
                Ok(text) => self.ask(text),
                Err(e) => self.app.error(e.to_string()),
            }
        });
        self.talking.set(Some(task));
    }

    async fn listen(mut self, engine: Engine) -> Result<String, Failure> {
        let recording = spawn_blocking(Recording::start).await.map_err(broken)??;
        // El modelo se carga mientras la persona habla.
        let model = match &engine {
            Engine::Own(path) => {
                let path = path.clone();
                Some(spawn_blocking(move || Whisper::load(&path)))
            }
            Engine::Installed(_) => None,
        };
        let start = Instant::now();
        while !*self.said.peek() && start.elapsed().as_secs() < u64::from(MAX_SECONDS) {
            self.voice.set(Voice::Listening { seconds: start.elapsed().as_secs() as u32, level: recording.level() });
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        self.voice.set(Voice::Writing);
        let audio = spawn_blocking(move || recording.finish()).await.map_err(broken)??;
        match (engine, model) {
            (Engine::Installed(program), _) => program.write(&audio, HINT, &self.app.data_dir()).await,
            (Engine::Own(_), Some(model)) => {
                let model = model.await.map_err(broken)??;
                spawn_blocking(move || model.write(&audio, HINT)).await.map_err(broken)?
            }
            (Engine::Own(_), None) => unreachable!("el modelo propio siempre se carga"),
        }
    }

    /// Ya terminó de hablar.
    pub fn finish_talking(mut self) {
        self.said.set(true);
    }

    /// Apaga el micrófono y olvida lo dicho.
    pub fn stop_talking(mut self) {
        if let Some(task) = self.talking.take() {
            task.cancel();
        }
        self.voice.set(Voice::Off);
    }

    pub fn download_voice(mut self) {
        if self.voice_download.peek().is_some() {
            return;
        }
        if *self.voice.peek() == Voice::Missing {
            self.voice.set(Voice::Off);
        }
        self.voice_download.set(Some(0.0));
        let task = spawn_forever(async move {
            let dir = self.app.data_dir();
            let mut shown = 0;
            let result = caudal_voice::download(&dir, |done| {
                let percent = (done * 100.0) as u32;
                if std::mem::replace(&mut shown, percent) != percent {
                    self.voice_download.set(Some(done));
                }
            });
            let result = result.await;
            self.voice_download.set(None);
            self.downloading.set(None);
            match result {
                Ok(_) => self.app.notify("Listo: ya puedes hablarle a Caudal en Asistente IA."),
                Err(e) => self.app.error(e.to_string()),
            }
        });
        self.downloading.set(Some(task));
    }

    pub fn stop_download(mut self) {
        if let Some(task) = self.downloading.take() {
            task.cancel();
        }
        self.voice_download.set(None);
    }
}
