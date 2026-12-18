//! The outputs fed by the software renderer: the picture of each channel
//! written in MXL, sent on by the Core.
//!
//! The HTML5 output does not go through here: it is a browser page driven by
//! the server over WebSocket (see `cg-server`), rendering the same scene with
//! the web engine, which is what OBS / vMix / CasparCG browser sources expect.

pub mod audio;
pub mod colorspace;
pub mod ffmpeg;
pub mod mov;
pub mod mxl;

use std::sync::Arc;
use std::time::SystemTime;

use cg_render::Frame;

#[derive(Debug, thiserror::Error)]
pub enum OutputError {
    #[error("i/o error: {0}")]
    Io(#[from] std::io::Error),
    #[error("output not supported: {0}")]
    Unsupported(String),
    #[error("{0}")]
    Message(String),
    #[error("frame dropped (sender busy)")]
    Dropped,
    #[error("output closed")]
    Closed,
}

/// Outputs are on unless switched off (serde default).
pub fn on() -> bool {
    true
}

/// Anything that consumes rendered frames at the channel frame rate.
pub trait OutputSink: Send {
    fn name(&self) -> &str;
    /// One frame per tick of the channel clock; `at` is that tick (the same
    /// frame comes again, with a later `at`, when the next one is late).
    fn push(&mut self, frame: &Arc<Frame>, at: SystemTime) -> Result<(), OutputError>;
    /// The process doing the work, when it is another one (ffmpeg), for its load.
    fn process(&self) -> Option<u32> {
        None
    }
    /// Time its own threads have worked so far (not counting waits), for
    /// outputs that send from threads of their own.
    fn work_time(&self) -> Option<std::time::Duration> {
        None
    }
    /// Instants given the previous picture again so far (a frame missing
    /// between two: the stream keeps its pace).
    fn filled(&self) -> u64 {
        0
    }
    /// How many of its instants (grains) after its own the last frame was
    /// written: 0 on time, 1 or 2 late and still in its place; None for
    /// outputs that do not place their frames.
    fn offset(&self) -> Option<i64> {
        None
    }
}
