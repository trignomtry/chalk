//! Text to speech for Call Chalk: Kokoro-82M on ONNX Runtime via `loqui-kokoro`, with
//! misaki's English G2P from `loqui-g2p` (no eSpeak, so nothing GPL is linked).

use std::path::Path;

use loqui_g2p::OovFallback;
use loqui_kokoro::{Blend, Device, Kokoro, KokoroModel, SAMPLE_RATE};

pub struct Tts {
    kokoro: Kokoro,
    voice: Blend,
}

impl Tts {
    pub fn load(model: &Path, voices_dir: &Path, voice: &str) -> Result<Self, String> {
        let threads = std::thread::available_parallelism().map(|n| n.get().min(6)).unwrap_or(4);
        let model = KokoroModel::load(model, Device::Cpu, Some(threads)).map_err(|e| format!("could not load Kokoro: {e}"))?;
        let kokoro = Kokoro::new(model, voices_dir.to_path_buf(), OovFallback::Neural);
        let voice = Blend::parse(voice, |_| None).map_err(|e| format!("bad voice {voice}: {e}"))?;
        let tts = Self { kokoro, voice };
        // The first run builds the G2P lexicons and warms ONNX Runtime: do it now, not on
        // Chalk's first sentence.
        tts.samples("Hi.")?;
        Ok(tts)
    }

    /// 24 kHz mono samples for `text`.
    pub fn samples(&self, text: &str) -> Result<Vec<f32>, String> {
        self.kokoro.speak(text, &self.voice, 1.0).map_err(|e| format!("Kokoro failed: {e}"))
    }

    /// `text` as a 16-bit mono WAV file, ready for the WebView's `decodeAudioData`.
    pub fn wav(&self, text: &str) -> Result<Vec<u8>, String> {
        Ok(wav_bytes(&self.samples(text)?, SAMPLE_RATE))
    }
}

pub fn wav_bytes(samples: &[f32], rate: u32) -> Vec<u8> {
    let data_len = (samples.len() * 2) as u32;
    let mut out = Vec::with_capacity(44 + data_len as usize);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + data_len).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&16u32.to_le_bytes()); // fmt chunk size
    out.extend_from_slice(&1u16.to_le_bytes()); // PCM
    out.extend_from_slice(&1u16.to_le_bytes()); // mono
    out.extend_from_slice(&rate.to_le_bytes());
    out.extend_from_slice(&(rate * 2).to_le_bytes()); // byte rate
    out.extend_from_slice(&2u16.to_le_bytes()); // block align
    out.extend_from_slice(&16u16.to_le_bytes()); // bits per sample
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_len.to_le_bytes());
    for &s in samples {
        let v = (s.clamp(-1.0, 1.0) * 32767.0).round() as i16;
        out.extend_from_slice(&v.to_le_bytes());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wav_header_describes_the_samples() {
        let wav = wav_bytes(&[0.0, 1.0, -1.0, 2.0], 24_000);
        assert_eq!(&wav[0..4], b"RIFF");
        assert_eq!(&wav[8..16], b"WAVEfmt ");
        assert_eq!(u32::from_le_bytes(wav[24..28].try_into().unwrap()), 24_000);
        assert_eq!(u32::from_le_bytes(wav[40..44].try_into().unwrap()), 8);
        assert_eq!(wav.len(), 44 + 8);
        assert_eq!(i16::from_le_bytes([wav[46], wav[47]]), 32767);
        assert_eq!(i16::from_le_bytes([wav[50], wav[51]]), 32767, "clipped");
    }
}
