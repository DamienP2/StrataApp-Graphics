//! The picture of a channel written in MXL for the Core: its fill
//! (Y'CbCr 4:2:2 10-bit, shaped), its key (alpha as luma) and its sound
//! (stereo, 48 kHz), each a flow of the server's MXL domain. The Core sends
//! them on to its destinations (SDI, ST 2110, NDI, streams).

use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use cg_render::Frame;

use crate::audio::{Mixer, CHANNELS, RATE};
use crate::{OutputError, OutputSink};

/// The names of the flows (`strata_mxl::flow_id` of each).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Flows {
    pub fill: String,
    pub key: String,
    pub audio: String,
}

impl Flows {
    /// The flows of a picture: `<base>`, `<base>/key`, `<base>/audio`.
    pub fn of(base: &str) -> Flows {
        Flows {
            fill: base.to_string(),
            key: format!("{base}/key"),
            audio: format!("{base}/audio"),
        }
    }
}

/// How far ahead of now a grain may be written (MXL keeps 200 ms: the Core
/// reads some way behind now, a grain written further ahead would take the
/// place of one not read yet).
const AHEAD: u64 = 2;

/// How far MXL's clock may move against the system's before the ticks are
/// placed again (PTP or NTP steering them; a step of the system clock).
const DRIFT_NS: i128 = 1_000_000;

/// Grains left empty between two frames (a tick skipped, a frame not
/// written) filled with the previous picture, at most: the reader then
/// finds one on each grain, a repeat rather than a gap. None older than
/// `FILL_BACK` grains before now (it may have read past them already, and
/// MXL keeps 200 ms).
const FILL_MAX: u64 = 3;
const FILL_BACK: u64 = 4;

/// The empty grains before `index` to fill with the previous picture.
fn holes(last: Option<u64>, index: u64, now: u64) -> std::ops::Range<u64> {
    let Some(l) = last else {
        return 0..0;
    };
    let from = (l + 1)
        .max(now.saturating_sub(FILL_BACK))
        .max(index.saturating_sub(FILL_MAX));
    from..index.max(from)
}

/// The grain of the instant `t` (ns on MXL's clock), rounded as MXL rounds
/// its own (`now`: the grain of now; `last`: the last one written).
fn grain_of(t: i128, (num, den): (u64, u64), now: u64, last: Option<u64>) -> Option<u64> {
    const NS: i128 = 1_000_000_000;
    let (num, den) = (num.max(1) as i128, den.max(1) as i128);
    let index = ((t * num + den * NS / 2) / (den * NS)).max(0) as u64;
    let index = if index > now + AHEAD { now } else { index };
    match last {
        // Never before the last one written (MXL refuses it); never far
        // ahead of now either (the system clock went back): that tick is
        // not written.
        Some(l) if index <= l => (l < now + AHEAD).then_some(l + 1),
        _ => Some(index),
    }
}

pub struct MxlOutput {
    name: String,
    width: usize,
    height: usize,
    stride: usize,
    rate: (u32, u32),
    interlaced: bool,
    fill: strata_mxl::VideoWriter,
    key: strata_mxl::VideoWriter,
    audio: strata_mxl::AudioWriter,
    mixer: Option<Arc<Mixer>>,
    /// The last frame converted (one per field in interlaced), and its v210
    /// (fill, key): only the rows that changed are converted again
    /// (graphics are mostly still).
    last: [Option<Arc<Frame>>; 2],
    v210: [(Vec<u8>, Vec<u8>); 2],
    /// Threads converting a picture.
    threads: usize,
    /// MXL's clock (TAI) minus the system's (UTC), in ns: where a tick of
    /// the channel falls on the grains. Kept unless it moves by more than
    /// `DRIFT_NS` (a tick then always lands on the same grain).
    drift: Option<i128>,
    /// Where the sound written so far ends (48 kHz samples).
    audio_end: Option<u64>,
    pcm: Vec<f32>,
    /// Grains given the previous picture again (`holes`).
    filled: u64,
}

impl MxlOutput {
    /// Creates the three flows (`label`: how the Core names the source).
    /// Interlaced, `rate` counts fields: each picture pushed is one field.
    pub fn open(
        mxl: &strata_mxl::Mxl,
        flows: &Flows,
        label: &str,
        size: (u32, u32),
        rate: (u32, u32),
        interlaced: bool,
        mixer: Option<Arc<Mixer>>,
    ) -> Result<MxlOutput, OutputError> {
        // MXL counts frames (its grains are the fields).
        let frames = if interlaced {
            (rate.0, rate.1.max(1) * 2)
        } else {
            (rate.0, rate.1.max(1))
        };
        let video = strata_mxl::Video {
            width: size.0,
            height: size.1,
            rate: frames,
            interlaced,
        };
        let m = |e: String| OutputError::Message(e);
        let fill = mxl
            .video_writer(strata_mxl::flow_id(&flows.fill), label, &video)
            .map_err(m)?;
        let key = mxl
            .video_writer(
                strata_mxl::flow_id(&flows.key),
                &format!("{label} (key)"),
                &video,
            )
            .map_err(m)?;
        let audio = mxl
            .audio_writer(strata_mxl::flow_id(&flows.audio), label, CHANNELS as u32)
            .map_err(m)?;
        let stride = strata_mxl::v210_stride(size.0);
        let lines = if interlaced { size.1 / 2 } else { size.1 } as usize;
        let buffers = || (vec![0; stride * lines], vec![0; stride * lines]);
        let threads = std::thread::available_parallelism().map_or(1, |n| n.get() / 2).clamp(1, 4);
        Ok(MxlOutput {
            name: label.to_string(),
            width: size.0 as usize,
            height: size.1 as usize,
            stride,
            rate: frames,
            interlaced,
            fill,
            key,
            audio,
            mixer,
            last: [None, None],
            v210: [buffers(), if interlaced { buffers() } else { Default::default() }],
            threads,
            drift: None,
            audio_end: None,
            pcm: Vec::new(),
            filled: 0,
        })
    }

    /// The rows of `frame` this grain carries (all, or one field's) in v210.
    fn convert(&mut self, frame: &Arc<Frame>, field: usize) {
        let slot = if self.interlaced { field } else { 0 };
        let old = self.last[slot].as_ref();
        // The same picture again (nothing moved): its v210 is ready.
        if old.is_some_and(|o| Arc::ptr_eq(o, frame)) {
            return;
        }
        let old = old
            .filter(|o| (o.width, o.height) == (frame.width, frame.height))
            .map(|o| o.data.as_slice());
        let (fill, key) = &mut self.v210[slot];
        let rows = if self.interlaced { (field, 2) } else { (0, 1) };
        crate::colorspace::grain_v210_fill_key(
            &frame.data,
            old,
            self.width * 4,
            rows,
            fill,
            key,
            self.stride,
            self.threads,
        );
        self.last[slot] = Some(frame.clone());
    }

    /// The grain of the tick `at`: the instant of that tick on MXL's clock,
    /// counted as MXL counts its grains, wherever the write ends. A frame
    /// written late keeps its own grain (the Core reads its sources some
    /// way behind now); never one before the last written, nor ahead of now.
    fn index_of(&mut self, at: SystemTime) -> Option<u64> {
        const NS: i128 = 1_000_000_000;
        let ns = |t: SystemTime| t.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_nanos() as i128);
        let drift = self.fill.tai_ticks(NS as u32) as i128 - ns(SystemTime::now());
        if self.drift.is_none_or(|d| (d - drift).abs() > DRIFT_NS) {
            self.drift = Some(drift);
        }
        grain_of(
            ns(at) + self.drift.unwrap_or(drift),
            self.fill.grain_rate(),
            self.fill.now_index(),
            self.fill.last_index(),
        )
    }

    /// The sound of the frame just written: from where the last ended (or
    /// the frame's own instant after a gap) to the next frame's.
    fn sound(&mut self) -> Result<(), OutputError> {
        let Some(start) = self.fill.last_frame_audio_index() else {
            return Ok(());
        };
        let per_frame = (RATE as u64 * self.rate.1.max(1) as u64) / self.rate.0.max(1) as u64;
        let end = start + per_frame;
        let from = match self.audio_end {
            Some(e) if e + per_frame * 2 > start && e < end => e,
            _ => start,
        };
        let n = (end - from) as usize;
        self.pcm.clear();
        self.pcm.resize(n * CHANNELS, 0.0);
        if let Some(m) = &self.mixer {
            m.fill(&mut self.pcm);
        }
        self.audio
            .write_at(from, &self.pcm)
            .map_err(OutputError::Message)?;
        self.audio_end = Some(end);
        Ok(())
    }
}

impl OutputSink for MxlOutput {
    fn name(&self) -> &str {
        &self.name
    }

    fn filled(&self) -> u64 {
        self.filled
    }

    fn push(&mut self, frame: &Arc<Frame>, at: SystemTime) -> Result<(), OutputError> {
        if frame.width as usize != self.width || frame.height as usize != self.height {
            return Err(OutputError::Message(format!(
                "picture {}x{} for a flow of {}x{}",
                frame.width, frame.height, self.width, self.height
            )));
        }
        let Some(index) = self.index_of(at) else {
            return Err(OutputError::Dropped);
        };
        // Empty grains before it: the previous picture again (each field its own).
        for g in holes(self.fill.last_index(), index, self.fill.now_index()) {
            let slot = if self.interlaced { (g % 2) as usize } else { 0 };
            if self.last[slot].is_none() {
                continue;
            }
            let (fill, key) = &self.v210[slot];
            self.fill
                .write_grain_v210_index(fill, self.stride, g)
                .map_err(OutputError::Message)?;
            self.key
                .write_grain_v210_index(key, self.stride, g)
                .map_err(OutputError::Message)?;
            self.filled += 1;
            if !self.interlaced || slot == 1 {
                self.sound()?;
            }
        }
        // Interlaced, the grains are the fields: even the top one, odd the bottom.
        let field = if self.interlaced { (index % 2) as usize } else { 0 };
        self.convert(frame, field);
        let second = field == 1;
        let (fill, key) = &self.v210[field];
        self.fill
            .write_grain_v210_index(fill, self.stride, index)
            .map_err(OutputError::Message)?;
        // The key on the same grain as its fill: a keyer takes them together.
        self.key
            .write_grain_v210_index(key, self.stride, index)
            .map_err(OutputError::Message)?;
        // The sound once the frame is whole.
        if !self.interlaced || second {
            self.sound()?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flows_are_named_after_the_picture() {
        let f = Flows::of("graphics/main/main");
        assert_eq!(
            (f.fill.as_str(), f.key.as_str(), f.audio.as_str()),
            ("graphics/main/main", "graphics/main/main/key", "graphics/main/main/audio")
        );
    }

    #[test]
    fn each_tick_has_its_own_grain() {
        let p = 20_000_000i128;
        let at = |k: i128| k * p;
        // On time, late (written two grains on), and just before its instant.
        assert_eq!(grain_of(at(100), (50, 1), 100, Some(99)), Some(100));
        assert_eq!(grain_of(at(101), (50, 1), 103, Some(100)), Some(101));
        assert_eq!(grain_of(at(102) - 5_000, (50, 1), 103, Some(101)), Some(102));
        // A tick skipped leaves its grain empty.
        assert_eq!(grain_of(at(104), (50, 1), 104, Some(102)), Some(104));
        // 59.94: the ticks of the grid fall on consecutive grains.
        let q = |k: i128| k * 1_001_000_000_000 / 60_000;
        let g: Vec<_> = (0..6)
            .map(|k| grain_of(q(1_000_000 + k), (60_000, 1001), 1_000_010, None))
            .collect();
        assert!(g.windows(2).all(|w| w[1] == w[0].map(|i| i + 1)), "{g:?}");
    }

    #[test]
    fn empty_grains_are_filled_a_few_back() {
        // None after the one before, nor at the first.
        assert_eq!(holes(Some(99), 100, 100), 100..100);
        assert_eq!(holes(None, 100, 100), 0..0);
        // A tick skipped: its grain.
        assert_eq!(holes(Some(98), 100, 100), 99..100);
        // A long gap: the last few, none far before now.
        assert_eq!(holes(Some(80), 100, 100), 97..100);
        assert_eq!(holes(Some(80), 100, 110), 106..106);
    }

    #[test]
    fn never_back_nor_far_ahead() {
        let p = 20_000_000i128;
        // Ahead of now (a clock that moved): now.
        assert_eq!(grain_of(110 * p, (50, 1), 100, Some(90)), Some(100));
        // Not after the last one written: the next one, while not too far ahead.
        assert_eq!(grain_of(95 * p, (50, 1), 100, Some(100)), Some(101));
        assert_eq!(grain_of(95 * p, (50, 1), 100, Some(101)), Some(102));
        assert_eq!(grain_of(95 * p, (50, 1), 100, Some(102)), None);
    }
}
