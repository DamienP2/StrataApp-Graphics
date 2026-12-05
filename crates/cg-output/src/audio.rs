//! Sound: the sounds a Logic plays, mixed per channel and written with its
//! pictures (MXL, see `cg-server`).
//!
//! - Sounds are decoded once to 48 kHz stereo (see [`decode`]) and shared.
//! - Each output has its [`Mixer`]: the sounds playing on it, mixed when the
//!   output asks for samples (each with its volume and its fade).

use std::path::Path;
use std::sync::{Arc, Mutex};

use crate::OutputError;

/// Samples per second, everywhere.
pub const RATE: u32 = 48_000;
/// Stereo.
pub const CHANNELS: usize = 2;

/// A sound decoded: interleaved stereo samples at [`RATE`].
#[derive(Debug, Default)]
pub struct Pcm {
    pub samples: Vec<f32>,
}

impl Pcm {
    pub fn frames(&self) -> usize {
        self.samples.len() / CHANNELS
    }
}

/// The sound of a file is mono (ffmpeg tells it reading the file).
fn is_mono(path: &Path) -> bool {
    let Ok(out) = crate::ffmpeg::command()
        .args(["-loglevel", "info", "-i"])
        .arg(path)
        .output()
    else {
        return false;
    };
    String::from_utf8_lossy(&out.stderr)
        .lines()
        .find(|l| l.contains("Audio:"))
        .is_some_and(mono_stream)
}

/// An ffmpeg stream line of one channel ("…, 44100 Hz, mono, …").
fn mono_stream(line: &str) -> bool {
    line.split(',')
        .any(|p| matches!(p.trim(), "mono" | "1 channels"))
}

/// Decodes an audio (or video) file to 48 kHz stereo with ffmpeg. A mono
/// sound plays at its level on both channels (ffmpeg would lower it by 3 dB).
pub fn decode(path: &Path) -> Result<Pcm, OutputError> {
    let stereo = if is_mono(path) {
        "pan=stereo|c0=c0|c1=c0"
    } else {
        "anull"
    };
    let out = crate::ffmpeg::command()
        .arg("-i")
        .arg(path)
        .args([
            "-vn", "-af", stereo, "-ac", "2", "-ar", "48000", "-f", "f32le", "-",
        ])
        .output()
        .map_err(|e| OutputError::Message(format!("ffmpeg: {e}")))?;
    if !out.status.success() {
        return Err(OutputError::Message(crate::ffmpeg::tail(
            &String::from_utf8_lossy(&out.stderr),
        )));
    }
    let samples = out
        .stdout
        .as_chunks::<4>()
        .0
        .iter()
        .map(|b| f32::from_le_bytes(*b))
        .collect();
    Ok(Pcm { samples })
}

/// dB → gain.
pub fn gain_of(db: f64) -> f32 {
    if db <= -90.0 {
        0.0
    } else {
        10f64.powf(db / 20.0) as f32
    }
}

/// A sound playing on an output.
struct Voice {
    /// What it plays (the sound's address): what « Stop a sound » names.
    key: String,
    pcm: Arc<Pcm>,
    /// Next frame.
    pos: usize,
    gain: f32,
    looped: bool,
    /// Fade: the level now, where it goes, and by how much a frame.
    level: f32,
    target: f32,
    step: f32,
    /// Gone once silent.
    stopping: bool,
}

impl Voice {
    fn fade(&mut self, to: f32, seconds: f64) {
        self.target = to;
        let frames = (seconds.max(0.0) * RATE as f64).round();
        if frames < 1.0 {
            self.level = to;
            self.step = 0.0;
        } else {
            self.step = ((to - self.level).abs() as f64 / frames) as f32;
        }
    }

    fn done(&self) -> bool {
        (self.stopping && self.level <= 0.0) || (!self.looped && self.pos >= self.pcm.frames())
    }
}

/// The sounds playing on one output, mixed when it asks for samples.
#[derive(Default)]
pub struct Mixer {
    voices: Mutex<Vec<Voice>>,
}

impl Mixer {
    /// Plays a sound (over what already plays), `fade_in` seconds to its volume.
    pub fn play(&self, key: &str, pcm: Arc<Pcm>, gain_db: f64, looped: bool, fade_in: f64) {
        if pcm.frames() == 0 {
            return;
        }
        let mut v = Voice {
            key: key.to_string(),
            pcm,
            pos: 0,
            gain: gain_of(gain_db),
            looped,
            level: 0.0,
            target: 1.0,
            step: 0.0,
            stopping: false,
        };
        v.fade(1.0, fade_in);
        self.lock().push(v);
    }

    /// Stops a sound (all of them: `None`), fading out over `fade_out` seconds.
    pub fn stop(&self, key: Option<&str>, fade_out: f64) {
        let mut voices = self.lock();
        for v in voices.iter_mut() {
            if key.is_none_or(|k| k == v.key) {
                v.stopping = true;
                v.fade(0.0, fade_out);
            }
        }
        voices.retain(|v| !v.done());
    }

    /// The sounds playing (their address).
    pub fn playing(&self) -> Vec<String> {
        self.lock()
            .iter()
            .filter(|v| !v.stopping)
            .map(|v| v.key.clone())
            .collect()
    }

    /// Mixes the next frames into `out` (interleaved stereo, overwritten).
    pub fn fill(&self, out: &mut [f32]) {
        out.fill(0.0);
        let mut voices = self.lock();
        for v in voices.iter_mut() {
            let len = v.pcm.frames();
            for frame in out.as_chunks_mut::<CHANNELS>().0 {
                if v.pos >= len {
                    if v.looped {
                        v.pos = 0;
                    } else {
                        break;
                    }
                }
                if v.level != v.target {
                    v.level = if v.level < v.target {
                        (v.level + v.step).min(v.target)
                    } else {
                        (v.level - v.step).max(v.target)
                    };
                }
                let g = v.gain * v.level;
                let s = &v.pcm.samples[v.pos * CHANNELS..v.pos * CHANNELS + CHANNELS];
                frame[0] += s[0] * g;
                frame[1] += s[1] * g;
                v.pos += 1;
                if v.stopping && v.level <= 0.0 {
                    break;
                }
            }
        }
        voices.retain(|v| !v.done());
        drop(voices);
        for s in out.iter_mut() {
            *s = s.clamp(-1.0, 1.0);
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Vec<Voice>> {
        self.voices.lock().unwrap_or_else(|e| e.into_inner())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(frames: usize, v: f32) -> Arc<Pcm> {
        Arc::new(Pcm {
            samples: vec![v; frames * CHANNELS],
        })
    }

    #[test]
    fn sounds_are_mixed_at_their_volume() {
        let m = Mixer::default();
        m.play("a", tone(100, 0.25), 0.0, false, 0.0);
        m.play("b", tone(100, 0.5), -6.0206, false, 0.0);
        let mut out = vec![0.0; 10 * CHANNELS];
        m.fill(&mut out);
        assert!((out[0] - 0.5).abs() < 1e-3, "{}", out[0]);
        assert_eq!(m.playing().len(), 2);
    }

    #[test]
    fn a_sound_ends_or_loops() {
        let m = Mixer::default();
        m.play("once", tone(5, 0.1), 0.0, false, 0.0);
        m.play("loop", tone(5, 0.2), 0.0, true, 0.0);
        let mut out = vec![0.0; 12 * CHANNELS];
        m.fill(&mut out);
        assert_eq!(m.playing(), vec!["loop".to_string()]);
        assert!((out[11 * CHANNELS] - 0.2).abs() < 1e-6);
    }

    #[test]
    fn fades_in_and_out() {
        let m = Mixer::default();
        m.play("a", tone(48_000, 1.0), 0.0, true, 0.01);
        let mut out = vec![0.0; 240 * CHANNELS];
        m.fill(&mut out);
        // 480 frames to full volume: half way after 240.
        assert!(
            (out[239 * CHANNELS] - 0.5).abs() < 0.01,
            "{}",
            out[239 * CHANNELS]
        );
        m.stop(Some("a"), 0.001);
        let mut out = vec![0.0; 100 * CHANNELS];
        m.fill(&mut out);
        assert_eq!(out[99 * CHANNELS], 0.0);
        assert!(m.playing().is_empty());
        let mut out = vec![0.0; 10];
        m.fill(&mut out);
        assert!(m.voices.lock().unwrap().is_empty());
    }

    #[test]
    fn mono_files_are_found() {
        assert!(mono_stream(
            "  Stream #0:0: Audio: pcm_s16le ([1][0][0][0] / 0x0001), 44100 Hz, 1 channels, s16, 705 kb/s"
        ));
        assert!(mono_stream(
            "  Stream #0:0: Audio: mp3, 44100 Hz, mono, fltp, 128 kb/s"
        ));
        assert!(!mono_stream(
            "  Stream #0:0: Audio: aac (LC), 48000 Hz, stereo, fltp"
        ));
    }
}
