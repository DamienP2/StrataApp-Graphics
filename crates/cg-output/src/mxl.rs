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

/// The pictures of a channel as the lines its grains carry, in v210 (fill
/// and key): every line of a picture, or, interlaced, the lines of one
/// field of it (a grain is a field: even the top one, odd the bottom).
pub(crate) struct Fields {
    width: usize,
    stride: usize,
    interlaced: bool,
    /// Interlaced: each field's lines mixed with the lines around them
    /// (`colorspace::field_lines_filtered`), against interline twitter.
    filter: bool,
    /// The last frame converted (one per field in interlaced), and its v210
    /// (fill, key): only the rows that changed are converted again
    /// (graphics are mostly still).
    last: [Option<Arc<Frame>>; 2],
    v210: [(Vec<u8>, Vec<u8>); 2],
    /// Filtered: the lines each field's v210 was made from, and those
    /// being made.
    lines: [Vec<u8>; 2],
    making: Vec<u8>,
    /// The last picture given, whichever its field.
    latest: Option<Arc<Frame>>,
    /// Threads converting a picture.
    threads: usize,
}

impl Fields {
    pub(crate) fn new(size: (u32, u32), interlaced: bool, filter: bool) -> Fields {
        let stride = strata_mxl::v210_stride(size.0);
        let lines = if interlaced { size.1 / 2 } else { size.1 } as usize;
        let buffers = || (vec![0; stride * lines], vec![0; stride * lines]);
        let threads = std::thread::available_parallelism()
            .map_or(1, |n| n.get() / 2)
            .clamp(1, 4);
        Fields {
            width: size.0 as usize,
            stride,
            interlaced,
            filter: interlaced && filter,
            last: [None, None],
            v210: [
                buffers(),
                if interlaced {
                    buffers()
                } else {
                    Default::default()
                },
            ],
            lines: Default::default(),
            making: Vec::new(),
            latest: None,
            threads,
        }
    }

    /// The rows of `frame` a grain carries (all, or those of `field`) in
    /// v210: fill, key.
    pub(crate) fn convert(&mut self, frame: &Arc<Frame>, field: usize) -> (&[u8], &[u8]) {
        let slot = if self.interlaced { field % 2 } else { 0 };
        self.latest = Some(frame.clone());
        let old = self.last[slot].as_ref();
        // The same picture again (nothing moved): its v210 is ready.
        if old.is_some_and(|o| Arc::ptr_eq(o, frame)) {
            return (&self.v210[slot].0, &self.v210[slot].1);
        }
        let same_size = old.is_some_and(|o| (o.width, o.height) == (frame.width, frame.height));
        let row = self.width * 4;
        let (fill, key) = &mut self.v210[slot];
        if self.filter {
            // The field's lines, mixed with those around them; against
            // the ones this field's v210 was made from.
            crate::colorspace::field_lines_filtered(&frame.data, row, slot, &mut self.making);
            let old = same_size.then_some(self.lines[slot].as_slice());
            crate::colorspace::grain_v210_fill_key(
                &self.making,
                old,
                row,
                (0, 1),
                fill,
                key,
                self.stride,
                self.threads,
            );
            std::mem::swap(&mut self.making, &mut self.lines[slot]);
        } else {
            let old = old.filter(|_| same_size).map(|o| o.data.as_slice());
            let rows = if self.interlaced { (slot, 2) } else { (0, 1) };
            crate::colorspace::grain_v210_fill_key(
                &frame.data,
                old,
                row,
                rows,
                fill,
                key,
                self.stride,
                self.threads,
            );
        }
        self.last[slot] = Some(frame.clone());
        (&self.v210[slot].0, &self.v210[slot].1)
    }

    /// What a grain left empty is given (its frame did not come): the last
    /// picture again — interlaced, the lines of `field` of that picture, so
    /// that the two fields are of the same instant (a still). Never this
    /// field's own last lines: they are of the picture before (two fields
    /// earlier), and showing them after a newer field steps back in time.
    /// None before the first picture.
    pub(crate) fn hold(&mut self, field: usize) -> Option<(&[u8], &[u8])> {
        let latest = self.latest.clone()?;
        Some(self.convert(&latest, field))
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
    /// Its pictures as the lines of its grains.
    fields: Fields,
    /// MXL's clock (TAI) minus the system's (UTC), in ns: where a tick of
    /// the channel falls on the grains. Kept unless it moves by more than
    /// `DRIFT_NS` (a tick then always lands on the same grain).
    drift: Option<i128>,
    /// Where the sound written so far ends (48 kHz samples).
    audio_end: Option<u64>,
    pcm: Vec<f32>,
    /// Grains given the previous picture again (`holes`).
    filled: u64,
    /// Grains between the last frame's own and the grain of now when it was written.
    offset: Option<i64>,
}

impl MxlOutput {
    /// Creates the three flows (`label`: how the Core names the source).
    /// Interlaced, `rate` counts fields: each picture pushed is one field
    /// (`filter`: its lines mixed with those around them, against
    /// interline twitter).
    #[allow(clippy::too_many_arguments)]
    pub fn open(
        mxl: &strata_mxl::Mxl,
        flows: &Flows,
        label: &str,
        size: (u32, u32),
        rate: (u32, u32),
        interlaced: bool,
        filter: bool,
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
            fields: Fields::new(size, interlaced, filter),
            drift: None,
            audio_end: None,
            pcm: Vec::new(),
            filled: 0,
            offset: None,
        })
    }

    /// The grain of the tick `at`: the instant of that tick on MXL's clock,
    /// counted as MXL counts its grains, wherever the write ends. A frame
    /// written late keeps its own grain (the Core reads its sources some
    /// way behind now); never one before the last written, nor ahead of now.
    fn index_of(&mut self, at: SystemTime) -> Option<u64> {
        const NS: i128 = 1_000_000_000;
        let ns = |t: SystemTime| {
            t.duration_since(UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos() as i128)
        };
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

    fn offset(&self) -> Option<i64> {
        self.offset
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
        self.offset = Some(self.fill.now_index() as i64 - index as i64);
        // Empty grains before it: the last picture again (interlaced: its
        // lines of that field, see `Fields::hold`).
        for g in holes(self.fill.last_index(), index, self.fill.now_index()) {
            let slot = if self.interlaced { (g % 2) as usize } else { 0 };
            let Some((fill, key)) = self.fields.hold(slot) else {
                continue;
            };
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
        let field = if self.interlaced {
            (index % 2) as usize
        } else {
            0
        };
        let second = field == 1;
        let (fill, key) = self.fields.convert(frame, field);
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
            (
                "graphics/main/main",
                "graphics/main/main/key",
                "graphics/main/main/audio"
            )
        );
    }

    #[test]
    fn each_tick_has_its_own_grain() {
        let p = 20_000_000i128;
        let at = |k: i128| k * p;
        // On time, late (written two grains on), and just before its instant.
        assert_eq!(grain_of(at(100), (50, 1), 100, Some(99)), Some(100));
        assert_eq!(grain_of(at(101), (50, 1), 103, Some(100)), Some(101));
        assert_eq!(
            grain_of(at(102) - 5_000, (50, 1), 103, Some(101)),
            Some(102)
        );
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

    /// A picture with the rows in `lit` white and opaque.
    fn picture(w: u32, h: u32, lit: impl Fn(u32) -> bool) -> Arc<Frame> {
        let mut f = Frame::blank(w, h);
        for y in (0..h).filter(|y| lit(*y)) {
            f.data[(y * w * 4) as usize..((y + 1) * w * 4) as usize].fill(255);
        }
        Arc::new(f)
    }

    /// What a field of a picture is in v210 (fill and key together).
    fn v210_of(frame: &Arc<Frame>, field: usize, filter: bool) -> Vec<u8> {
        let mut f = Fields::new((frame.width, frame.height), true, filter);
        let (fill, key) = f.convert(frame, field);
        [fill, key].concat()
    }

    /// A field whose picture did not come is given the last picture's
    /// lines of that field (the two fields of one instant: a still), never
    /// its own lines of two fields ago (a step back in time).
    #[test]
    fn a_missing_field_holds_the_last_picture() {
        // Something going down: A (top field), then B (bottom field); the
        // next top field is missing.
        let a = picture(96, 16, |y| (2..6).contains(&y));
        let b = picture(96, 16, |y| (6..10).contains(&y));
        let mut f = Fields::new((96, 16), true, false);
        assert!(f.hold(0).is_none());
        f.convert(&a, 0);
        f.convert(&b, 1);
        let held: Vec<u8> = {
            let (fill, key) = f.hold(0).unwrap();
            [fill, key].concat()
        };
        assert_eq!(held, v210_of(&b, 0, false));
        assert_ne!(held, v210_of(&a, 0, false));
        // The same field once more (two missing): still B.
        let again: Vec<u8> = {
            let (fill, key) = f.hold(1).unwrap();
            [fill, key].concat()
        };
        assert_eq!(again, v210_of(&b, 1, false));
        // Then the pictures go on: only what changed is converted again,
        // and it is the field of the new picture.
        let c = picture(96, 16, |y| (10..14).contains(&y));
        let (fill, key) = f.convert(&c, 0);
        assert_eq!([fill, key].concat(), v210_of(&c, 0, false));
        // Progressive: the whole last picture.
        let mut p = Fields::new((96, 16), false, false);
        let whole: Vec<u8> = {
            let (fill, key) = p.convert(&a, 0);
            [fill, key].concat()
        };
        let (fill, key) = p.hold(0).unwrap();
        assert_eq!([fill, key].concat(), whole);
    }

    /// A detail one line high is on one field only (it blinks); with the
    /// filter it is on both, and the key with it. What is not a detail (a
    /// flat picture) is left as it is.
    #[test]
    fn the_field_filter_shares_a_line_between_the_fields() {
        let blank = picture(96, 16, |_| false);
        let hairline = picture(96, 16, |y| y == 7);
        // Line 7 is of the bottom field: nothing of it on the top one…
        assert_eq!(v210_of(&hairline, 0, false), v210_of(&blank, 0, false));
        assert_ne!(v210_of(&hairline, 1, false), v210_of(&blank, 1, false));
        // … filtered, on both.
        assert_ne!(v210_of(&hairline, 0, true), v210_of(&blank, 0, true));
        assert_ne!(v210_of(&hairline, 1, true), v210_of(&blank, 1, true));
        // A box of several lines keeps its inside; a flat picture is the same.
        let flat = picture(96, 16, |_| true);
        assert_eq!(v210_of(&flat, 0, true), v210_of(&flat, 0, false));
        assert_eq!(v210_of(&blank, 1, true), v210_of(&blank, 1, false));
        // The lines mixed 1-2-1: a quarter above and below, half on its own.
        let mut out = Vec::new();
        crate::colorspace::field_lines_filtered(&hairline.data, 96 * 4, 0, &mut out);
        assert_eq!(out.len(), 96 * 4 * 8);
        // Top field lines 6 and 8 (the 4th and 5th of the field) see line 7 at a quarter.
        assert_eq!(
            (out[3 * 96 * 4], out[4 * 96 * 4], out[2 * 96 * 4]),
            (64, 64, 0)
        );
        crate::colorspace::field_lines_filtered(&hairline.data, 96 * 4, 1, &mut out);
        assert_eq!(out[3 * 96 * 4], 128);
        // Kept from frame to frame: the rows that did not change are not converted again.
        let mut f = Fields::new((96, 16), true, true);
        f.convert(&hairline, 0);
        let moved = picture(96, 16, |y| y == 9);
        let (fill, key) = f.convert(&moved, 0);
        assert_eq!([fill, key].concat(), v210_of(&moved, 0, true));
    }
}
