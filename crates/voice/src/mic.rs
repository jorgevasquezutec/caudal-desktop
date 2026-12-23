//! El micrófono de la computadora.

use crate::{Failure, RATE};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{ErrorKind, FromSample, Sample, SampleFormat, SizedSample};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

/// Nadie dicta un pago durante más tiempo; evita grabar sin querer.
pub const MAX_SECONDS: u32 = 120;
/// Menos que esto es un clic sin querer.
const MIN_SECONDS: f32 = 0.4;
/// Por debajo de este volumen solo hay ruido de fondo.
const QUIET: f32 = 0.003;
/// La voz sube y baja; un ventilador no. Con ruido parejo, Whisper inventa frases.
const SPEECH_VARIES: f32 = 1.5;

/// Lo que va entrando por el micrófono.
struct Sound {
    samples: Mutex<Vec<f32>>,
    limit: usize,
    level: AtomicU32,
}

impl Sound {
    fn push<T: Sample>(&self, data: &[T])
    where
        f32: FromSample<T>,
    {
        let mut samples = self.samples.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let start = samples.len();
        let room = self.limit.saturating_sub(start);
        samples.extend(data.iter().take(room).map(|s| f32::from_sample(*s)));
        self.level.store(volume(&samples[start..]).to_bits(), Ordering::Relaxed);
    }
}

/// Una grabación en marcha. Al soltarla se apaga el micrófono y se olvida.
pub struct Recording {
    stop: Sender<()>,
    thread: Option<JoinHandle<()>>,
    sound: Arc<Sound>,
    channels: u16,
    rate: u32,
}

impl Recording {
    /// Enciende el micrófono. Bloquea hasta saber si funciona.
    pub fn start() -> Result<Self, Failure> {
        #[cfg(feature = "e2e")]
        if let Some(path) = std::env::var_os("CAUDAL_E2E_AUDIO") {
            return Self::from_file(path.as_ref());
        }
        let (stop, stopped) = mpsc::channel();
        let (ready, started) = mpsc::channel();
        // En una Mac, lo que graba no puede cambiar de hilo: nace y muere en este.
        let thread = std::thread::spawn(move || listen(&ready, &stopped));
        let (sound, channels, rate) = started.recv().map_err(|_| Failure::NoMicrophone)??;
        Ok(Self { stop, thread: Some(thread), sound, channels, rate })
    }

    #[cfg(feature = "e2e")]
    fn from_file(path: &std::path::Path) -> Result<Self, Failure> {
        let samples = crate::wav::read(path)?;
        let level = AtomicU32::new(volume(&samples).to_bits());
        let sound = Arc::new(Sound { limit: samples.len(), samples: Mutex::new(samples), level });
        Ok(Self { stop: mpsc::channel().0, thread: None, sound, channels: 1, rate: RATE })
    }

    /// Qué tan fuerte se oye ahora mismo, de 0 a 1.
    pub fn level(&self) -> f32 {
        // El habla normal ronda 0.1: se estira para que se note en pantalla.
        (f32::from_bits(self.sound.level.load(Ordering::Relaxed)) * 6.0).min(1.0)
    }

    /// Apaga el micrófono y entrega lo grabado, en un canal a 16 kHz.
    pub fn finish(mut self) -> Result<Vec<f32>, Failure> {
        self.close();
        let samples = std::mem::take(&mut *self.sound.samples.lock().unwrap_or_else(std::sync::PoisonError::into_inner));
        if samples.iter().all(|s| *s == 0.0) {
            // Sin permiso, macOS no da error: entrega ceros.
            return Err(Failure::NoPermission);
        }
        let audio = to_mono_16k(&samples, self.channels, self.rate);
        if (audio.len() as f32) < MIN_SECONDS * RATE as f32 || !has_speech(&audio) {
            return Err(Failure::NothingHeard);
        }
        Ok(audio)
    }

    fn close(&mut self) {
        let _ = self.stop.send(());
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl Drop for Recording {
    fn drop(&mut self) {
        self.close();
    }
}

type Started = Result<(Arc<Sound>, u16, u32), Failure>;

fn listen(ready: &Sender<Started>, stopped: &Receiver<()>) {
    match open() {
        Ok((stream, sound, channels, rate)) => {
            let _ = ready.send(Ok((sound, channels, rate)));
            let _ = stopped.recv_timeout(Duration::from_secs(MAX_SECONDS.into()));
            drop(stream);
        }
        Err(e) => drop(ready.send(Err(e))),
    }
}

fn explain(e: &cpal::Error) -> Failure {
    match e.kind() {
        ErrorKind::PermissionDenied => Failure::NoPermission,
        ErrorKind::DeviceNotAvailable | ErrorKind::HostUnavailable => Failure::NoMicrophone,
        _ => Failure::Other(format!("El micrófono no respondió: {e}")),
    }
}

fn open() -> Result<(cpal::Stream, Arc<Sound>, u16, u32), Failure> {
    let device = cpal::default_host().default_input_device().ok_or(Failure::NoMicrophone)?;
    let config = device.default_input_config().map_err(|e| explain(&e))?;
    let (channels, rate) = (config.channels(), config.sample_rate());
    let limit = MAX_SECONDS as usize * rate as usize * usize::from(channels);
    let sound = Arc::new(Sound { samples: Mutex::default(), limit, level: AtomicU32::default() });
    let to = sound.clone();
    let stream = match config.sample_format() {
        SampleFormat::F32 => build::<f32>(&device, config.into(), to),
        SampleFormat::I16 => build::<i16>(&device, config.into(), to),
        SampleFormat::U16 => build::<u16>(&device, config.into(), to),
        SampleFormat::I32 => build::<i32>(&device, config.into(), to),
        SampleFormat::I8 => build::<i8>(&device, config.into(), to),
        SampleFormat::U8 => build::<u8>(&device, config.into(), to),
        other => return Err(Failure::Other(format!("Ese micrófono entrega un formato que Caudal no conoce ({other})"))),
    }?;
    stream.play().map_err(|e| explain(&e))?;
    Ok((stream, sound, channels, rate))
}

fn build<T: SizedSample>(device: &cpal::Device, config: cpal::StreamConfig, to: Arc<Sound>) -> Result<cpal::Stream, Failure>
where
    f32: FromSample<T>,
{
    // Si se corta a la mitad, queda lo que se alcanzó a grabar.
    device.build_input_stream(config, move |data: &[T], _: &_| to.push(data), |_| {}, None).map_err(|e| explain(&e))
}

fn volume(samples: &[f32]) -> f32 {
    (samples.iter().map(|s| s * s).sum::<f32>() / samples.len().max(1) as f32).sqrt()
}

/// Mira de a quintos de segundo: una frase corta entre silencios también cuenta.
fn has_speech(audio: &[f32]) -> bool {
    let volumes = || audio.as_chunks::<{ RATE as usize / 5 }>().0.iter().map(|c| volume(c));
    let (quietest, loudest) = (volumes().fold(f32::MAX, f32::min), volumes().fold(0.0, f32::max));
    loudest >= QUIET && loudest > quietest * SPEECH_VARIES
}

pub(crate) fn to_mono_16k(samples: &[f32], channels: u16, rate: u32) -> Vec<f32> {
    let channels = usize::from(channels.max(1));
    let mono: Vec<f32> = samples.chunks_exact(channels).map(|c| c.iter().sum::<f32>() / channels as f32).collect();
    if rate == RATE || mono.is_empty() {
        return mono;
    }
    let step = f64::from(rate) / f64::from(RATE);
    let count = (mono.len() as f64 / step) as usize;
    (0..count)
        .map(|i| {
            let from = i as f64 * step;
            if step > 1.0 {
                // El promedio de lo que cae en cada paso también quita los agudos que sobran.
                let (a, b) = (from as usize, ((from + step).ceil() as usize).min(mono.len()));
                return mono[a..b].iter().sum::<f32>() / (b - a) as f32;
            }
            let (a, between) = (from as usize, from.fract() as f32);
            let next = mono.get(a + 1).copied().unwrap_or(mono[a]);
            mono[a] + (next - mono[a]) * between
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(rate: u32, channels: u16) -> Vec<f32> {
        let frames = (0..rate).map(|i| (i as f32 / rate as f32 * 440.0 * std::f32::consts::TAU).sin() * 0.5);
        frames.flat_map(|s| std::iter::repeat_n(s, channels.into())).collect()
    }

    #[test]
    fn todo_llega_en_un_canal_a_16_khz() {
        for (rate, channels) in [(48_000, 2), (44_100, 1), (16_000, 1), (8_000, 1)] {
            let out = to_mono_16k(&tone(rate, channels), channels, rate);
            assert!((out.len() as i64 - 16_000).abs() <= 1, "{rate}: {}", out.len());
            // Sigue siendo el mismo tono, con el mismo volumen y la misma altura.
            assert!((volume(&out) - 0.3535).abs() < 0.01, "{rate}: {}", volume(&out));
            let crossings = out.windows(2).filter(|w| w[0] < 0.0 && w[1] >= 0.0).count();
            assert!((438..=441).contains(&crossings), "{rate}: {crossings}");
        }
        assert!(to_mono_16k(&[], 2, 48_000).is_empty());
    }

    #[test]
    fn el_wav_va_y_vuelve() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.wav");
        let audio = tone(16_000, 1);
        crate::wav::write(&path, &audio).unwrap();
        let back = crate::wav::read(&path).unwrap();
        assert!(back.len() == audio.len() && back.iter().zip(&audio).all(|(a, b)| (a - b).abs() < 0.001));
        std::fs::write(&path, "no es audio, es un texto cualquiera").unwrap();
        assert!(crate::wav::read(&path).is_err());
    }

    #[test]
    fn distingue_el_silencio_de_no_tener_permiso() {
        let done = |samples: Vec<f32>| {
            let sound = Arc::new(Sound { limit: 0, samples: Mutex::new(samples), level: AtomicU32::default() });
            Recording { stop: mpsc::channel().0, thread: None, sound, channels: 1, rate: RATE }.finish()
        };
        assert_eq!(done(vec![0.0; 16_000]), Err(Failure::NoPermission));
        assert_eq!(done(vec![0.0005; 16_000]), Err(Failure::NothingHeard));
        assert_eq!(done(tone(1_000, 1)), Err(Failure::NothingHeard), "un clic sin querer");
        assert_eq!(done(tone(16_000, 1)), Err(Failure::NothingHeard), "un zumbido parejo no es voz");
        let mut speech = tone(16_000, 1);
        speech[..8_000].iter_mut().for_each(|s| *s *= 0.2);
        assert_eq!(done(speech).unwrap().len(), 16_000);
    }
}
