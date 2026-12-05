//! The picture of a channel written in MXL for the Core: its fill
//! (Y'CbCr 4:2:2 10-bit, shaped), its key (alpha as luma) and its sound
//! (stereo, 48 kHz), each a flow of the server's MXL domain. The Core sends
//! them on to its destinations (SDI, ST 2110, NDI, streams).

use std::sync::Arc;
use std::time::SystemTime;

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
    /// The last frame converted (one per field in interlaced), and its v210:
    /// only the rows that changed are converted again (graphics are mostly
    /// still).
    last: [Option<Arc<Frame>>; 2],
    /// Interlaced: the field the next picture gives (each rendered picture
    /// is one field, the channel counting fields).
    field: usize,
    fill_v210: Vec<u8>,
    key_v210: Vec<u8>,
    /// Where the sound written so far ends (48 kHz samples).
    audio_end: Option<u64>,
    pcm: Vec<f32>,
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
            field: 0,
            fill_v210: vec![0; stride * lines],
            key_v210: vec![0; stride * lines],
            audio_end: None,
            pcm: Vec::new(),
        })
    }

    /// The rows of `frame` this grain carries (all, or one field's) in v210.
    fn convert(&mut self, frame: &Arc<Frame>, field: usize) {
        let row = self.width * 4;
        let slot = if self.interlaced { field } else { 0 };
        let changed = crate::changed_rows(frame, self.last[slot].as_deref());
        let (first, step) = if self.interlaced { (field, 2) } else { (0, 1) };
        for (line, y) in (first..self.height).step_by(step).enumerate() {
            if changed
                .as_ref()
                .is_some_and(|c| !c.get(y).copied().unwrap_or(true))
            {
                continue;
            }
            let Some(src) = frame.data.get(y * row..(y + 1) * row) else {
                continue;
            };
            let at = line * self.stride..(line + 1) * self.stride;
            crate::colorspace::pack_line_v210(src, &mut self.fill_v210[at.clone()], false);
            crate::colorspace::pack_line_v210(src, &mut self.key_v210[at], true);
        }
        self.last[slot] = Some(frame.clone());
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

    fn push(&mut self, frame: &Arc<Frame>, _at: SystemTime) -> Result<(), OutputError> {
        if frame.width as usize != self.width || frame.height as usize != self.height {
            return Err(OutputError::Message(format!(
                "picture {}x{} for a flow of {}x{}",
                frame.width, frame.height, self.width, self.height
            )));
        }
        let field = self.field;
        self.convert(frame, field);
        let second = self.interlaced && field == 1;
        self.fill
            .write_grain_v210_at(&self.fill_v210, self.stride, second, None)
            .map_err(OutputError::Message)?;
        // The key on the same grain as its fill: a keyer takes them together.
        let at = self.fill.last_index();
        self.key
            .write_grain_v210_at(&self.key_v210, self.stride, second, at)
            .map_err(OutputError::Message)?;
        if self.interlaced {
            self.field = 1 - field;
        }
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
}
