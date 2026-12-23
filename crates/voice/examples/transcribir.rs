//! Mide un modelo con archivos WAV:
//! `cargo run -p caudal-voice --example transcribir -- modelo.bin a.wav b.wav`

use std::time::Instant;

fn main() {
    let mut args = std::env::args().skip(1);
    let model = args.next().expect("falta el modelo");
    let start = Instant::now();
    let whisper = caudal_voice::Whisper::load(model.as_ref()).expect("modelo");
    println!("cargar: {:.2} s", start.elapsed().as_secs_f32());
    for path in args {
        let audio = caudal_voice::read_wav(path.as_ref()).expect("audio");
        let start = Instant::now();
        let text = whisper.write(&audio, caudal_voice::HINT).unwrap_or_else(|e| format!("({e})"));
        println!("{path}\t{:.2} s\t{:.1} s de audio\t{text}", start.elapsed().as_secs_f32(), audio.len() as f32 / 16_000.0);
    }
}
