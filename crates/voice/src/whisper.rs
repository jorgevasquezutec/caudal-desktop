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
        clean(&text, hint).ok_or(Failure::NothingHeard)
    }
}

/// Quita las frases que Whisper inventa cuando solo hay ruido (créditos de
/// subtítulos, acotaciones entre corchetes, la propia `hint`) y deja las demás.
pub(crate) fn clean(text: &str, hint: &str) -> Option<String> {
    let mut kept = String::new();
    let mut sentence = vec![];
    let mut words = text.split_whitespace().peekable();
    while let Some(word) = words.next() {
        sentence.push(word);
        if word.ends_with(['.', '!', '?', ']', ')']) || words.peek().is_none() {
            let said = std::mem::take(&mut sentence).join(" ");
            if !made_up(&said, hint) {
                kept.extend((!kept.is_empty()).then_some(' '));
                kept.push_str(&said);
            }
        }
    }
    kept.chars().any(char::is_alphanumeric).then_some(kept)
}

fn made_up(sentence: &str, hint: &str) -> bool {
    let words = |s: &str| -> Vec<String> {
        s.to_lowercase().split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(str::to_owned).collect()
    };
    let (lower, said) = (sentence.to_lowercase(), words(sentence));
    let credits = said.first().is_some_and(|w| w == "subtítulos")
        || ["amara.org", "gracias por ver", "suscríbete", "www."].iter().any(|s| lower.contains(s));
    let aside = sentence.starts_with(['[', '(', '*']) && sentence.ends_with([']', ')', '*']);
    let echo = said.len() >= 4 && words(hint).windows(said.len()).any(|w| w == said);
    credits || aside || echo
}

#[cfg(test)]
mod tests {
    use super::clean;
    use crate::HINT;

    #[test]
    fn descarta_lo_que_whisper_inventa_con_el_ruido() {
        assert_eq!(clean("  Gasté 25 soles \n en taxi. ", HINT).as_deref(), Some("Gasté 25 soles en taxi."));
        let echo = "Gasté S/ 37.15 en Tambo con Yape y 1730 soles en Uber con Plin.";
        for nothing in ["", " . ", "[Música]", "(aplausos)", "Subtítulos realizados por la comunidad de Amara.org", "¡Gracias por ver el video!", "¡Suscríbete!", echo, HINT] {
            assert_eq!(clean(nothing, HINT), None, "{nothing}");
        }
    }

    #[test]
    fn lo_inventado_al_final_no_se_lleva_lo_que_si_se_dijo() {
        for (heard, said) in [
            ("Gasté 80 soles en farmacia. Gracias por ver el video", "Gasté 80 soles en farmacia."),
            ("[Música] Pagué S/. 49.90 de luz. ¡Suscríbete!", "Pagué S/. 49.90 de luz."),
            ("Pagué 30 soles por los subtítulos de un video", "Pagué 30 soles por los subtítulos de un video"),
            ("Gasté 25 soles en Tambo con Yape.", "Gasté 25 soles en Tambo con Yape."),
        ] {
            assert_eq!(clean(heard, HINT).as_deref(), Some(said));
        }
    }
}
