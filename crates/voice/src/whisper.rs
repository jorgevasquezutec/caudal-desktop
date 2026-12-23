//! Whisper dentro de Caudal (whisper.cpp), con la tarjeta gráfica en las Mac.

use crate::Failure;
use std::path::Path;
use whisper_rs::{FullParams, SamplingStrategy, WhisperContext, WhisperContextParameters};

/// El modelo mira siempre 30 s (1500 pasos), aunque la frase dure 3. Mirar solo lo
/// que se dijo da el mismo texto en la tercera parte del tiempo; con menos de 512
/// pasos empieza a equivocarse.
const STEPS_PER_SECOND: f32 = 50.0;
const STEPS: std::ops::RangeInclusive<i32> = 512..=1500;

/// Por encima de esto, el propio modelo cree que nadie habló.
const NO_SPEECH: f32 = 0.6;

/// Sin esto, whisper.cpp escribe su diagnóstico en la terminal.
pub fn silence_logs() {
    whisper_rs::install_logging_hooks();
}

/// El modelo cargado en memoria. Se carga mientras la persona habla y se suelta al terminar.
pub struct Whisper(WhisperContext);

fn other(e: impl std::fmt::Display) -> Failure {
    Failure::Other(format!("No se pudo escribir lo que dijiste: {e}"))
}

impl Whisper {
    pub fn load(model: &Path) -> Result<Self, Failure> {
        silence_logs();
        WhisperContext::new_with_params(model, WhisperContextParameters::default()).map(Self).map_err(other)
    }

    /// `hint` es una frase parecida a lo que se espera: ayuda con los nombres propios.
    /// Una lista de palabras no sirve: con ruido, el modelo la repite tal cual.
    pub fn write(&self, audio: &[f32], hint: &str) -> Result<String, Failure> {
        let mut params = FullParams::new(SamplingStrategy::BeamSearch { beam_size: 5, patience: -1.0 });
        params.set_language(Some("es"));
        params.set_initial_prompt(hint);
        let steps = (audio.len() as f32 / crate::RATE as f32 * STEPS_PER_SECOND) as i32 + 64;
        params.set_audio_ctx(steps.clamp(*STEPS.start(), *STEPS.end()));
        params.set_no_context(true);
        params.set_suppress_nst(true);
        params.set_print_special(false);
        params.set_print_progress(false);
        params.set_print_realtime(false);
        params.set_print_timestamps(false);
        let threads = std::thread::available_parallelism().map_or(4, usize::from);
        params.set_n_threads(threads.clamp(1, 8) as i32);
        let mut state = self.0.create_state().map_err(other)?;
        state.full(params, audio).map_err(other)?;
        let mut text = String::new();
        for segment in state.as_iter().filter(|s| s.no_speech_probability() < NO_SPEECH) {
            text.push_str(&segment.to_str_lossy().map_err(other)?);
        }
        clean(&text).ok_or(Failure::NothingHeard)
    }
}

/// Quita lo que Whisper inventa cuando solo hay ruido: créditos de subtítulos y
/// acotaciones entre corchetes.
pub(crate) fn clean(text: &str) -> Option<String> {
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let lower = text.to_lowercase();
    let made_up = ["amara.org", "subtítulos", "gracias por ver", "suscríbete", "www."].iter().any(|s| lower.contains(s));
    let aside = text.starts_with(['[', '(', '*']) && text.ends_with([']', ')', '*']);
    (text.chars().any(char::is_alphanumeric) && !made_up && !aside).then_some(text)
}

#[cfg(test)]
mod tests {
    use super::clean;

    #[test]
    fn descarta_lo_que_whisper_inventa_con_el_ruido() {
        assert_eq!(clean("  Gasté 25 soles \n en taxi. ").as_deref(), Some("Gasté 25 soles en taxi."));
        for nothing in ["", " . ", "[Música]", "(aplausos)", "Subtítulos realizados por la comunidad de Amara.org", "¡Gracias por ver el video!", "¡Suscríbete!"] {
            assert_eq!(clean(nothing), None, "{nothing}");
        }
    }
}
