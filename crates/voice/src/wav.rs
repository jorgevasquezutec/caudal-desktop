//! WAV de 16 bits: lo justo para pasarle audio a otro programa y para las pruebas.

use crate::{mic, Failure, RATE};
use std::path::Path;

pub fn write(path: &Path, audio: &[f32]) -> std::io::Result<()> {
    let size = audio.len() as u32 * 2;
    let mut out = Vec::with_capacity(44 + audio.len() * 2);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + size).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    // PCM, un canal.
    out.extend_from_slice(&[1, 0, 1, 0]);
    out.extend_from_slice(&RATE.to_le_bytes());
    out.extend_from_slice(&(RATE * 2).to_le_bytes());
    out.extend_from_slice(&[2, 0, 16, 0]);
    out.extend_from_slice(b"data");
    out.extend_from_slice(&size.to_le_bytes());
    for s in audio {
        out.extend_from_slice(&((s.clamp(-1.0, 1.0) * f32::from(i16::MAX)) as i16).to_le_bytes());
    }
    std::fs::write(path, out)
}

/// El audio de un WAV de 16 bits, ya en un canal a 16 kHz.
pub fn read(path: &Path) -> Result<Vec<f32>, Failure> {
    let bytes = std::fs::read(path)?;
    let bad = || Failure::Other("No es un WAV de 16 bits".into());
    let (mut format, mut at) = (None, 12);
    while let Some(head) = bytes.get(at..at + 8) {
        let size = u32::from_le_bytes([head[4], head[5], head[6], head[7]]) as usize;
        let body = &bytes[at + 8..(at + 8 + size).min(bytes.len())];
        match &head[..4] {
            b"fmt " if body.len() >= 16 && body[14] == 16 => {
                format = Some((u16::from_le_bytes([body[2], body[3]]), u32::from_le_bytes([body[4], body[5], body[6], body[7]])));
            }
            b"data" => {
                let (channels, rate) = format.ok_or_else(bad)?;
                let samples = body.chunks_exact(2).map(|b| f32::from(i16::from_le_bytes([b[0], b[1]])) / f32::from(i16::MAX));
                return Ok(mic::to_mono_16k(&samples.collect::<Vec<_>>(), channels, rate));
            }
            _ => {}
        }
        at += 8 + size + size % 2;
    }
    Err(bad())
}
