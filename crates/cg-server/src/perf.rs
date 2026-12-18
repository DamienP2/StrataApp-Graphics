//! What the channels do: each clock (late ticks, skipped ones), each
//! picture (render times) and its outputs (send times, drops), counted in
//! atomics by the engine.

use std::collections::{BTreeMap, VecDeque};
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

/// The last times measured (5 s at 50 frames a second), for their median
/// and 99th percentile.
#[derive(Default)]
pub struct Window(Mutex<VecDeque<u32>>);

const WINDOW: usize = 256;

impl Window {
    pub fn push(&self, took: Duration) {
        let mut w = lock(&self.0);
        if w.len() == WINDOW {
            w.pop_front();
        }
        w.push_back(took.as_micros().min(u32::MAX as u128) as u32);
    }

    /// (p50, p99) in µs; None before the first.
    pub fn percentiles(&self) -> Option<(u64, u64)> {
        let mut v: Vec<u32> = lock(&self.0).iter().copied().collect();
        if v.is_empty() {
            return None;
        }
        v.sort_unstable();
        let at = |q: f64| u64::from(v[((v.len() - 1) as f64 * q).round() as usize]);
        Some((at(0.5), at(0.99)))
    }
}

/// One picture of a channel (main or rendition) rendered for its outputs.
pub struct PictureStats {
    /// One frame of the channel.
    period: Duration,
    rendered: AtomicU64,
    render_us: AtomicU64,
    render_max_us: AtomicU64,
    /// Frames that took longer than a period to render.
    late: AtomicU64,
    times: Window,
    /// Frames that never went out (their render thread never answered).
    passed: AtomicU64,
    /// Grains left to the previous picture: the frame of the line was not
    /// rendered in time (the frames after it went on in turn, none passed).
    slipped: AtomicU64,
    /// Frames asked for and not sent yet, at the last tick.
    queue: AtomicU64,
    /// Times a render thread in real time was put back at the service's
    /// priority (at work too long without a wait).
    demoted: AtomicU64,
    /// The live source under the graphics: its pictures repeated and
    /// passed by the frame-sync so far.
    live_repeats: AtomicU64,
    live_drops: AtomicU64,
    outputs: Mutex<Vec<Arc<SinkStats>>>,
}

impl PictureStats {
    pub fn rendered(&self, took: Duration) {
        let us = took.as_micros() as u64;
        self.rendered.fetch_add(1, Ordering::Relaxed);
        self.render_us.fetch_add(us, Ordering::Relaxed);
        self.render_max_us.fetch_max(us, Ordering::Relaxed);
        if took > self.period {
            self.late.fetch_add(1, Ordering::Relaxed);
        }
        self.times.push(took);
    }
    pub fn passed(&self) {
        self.passed.fetch_add(1, Ordering::Relaxed);
    }
    pub fn slipped(&self, grains: u64) {
        if grains > 0 {
            self.slipped.fetch_add(grains, Ordering::Relaxed);
        }
    }
    pub fn set_queue(&self, frames: u64) {
        self.queue.store(frames, Ordering::Relaxed);
    }
    pub fn demoted(&self) {
        self.demoted.fetch_add(1, Ordering::Relaxed);
    }
    pub fn set_live(&self, repeats: u64, drops: u64) {
        self.live_repeats.store(repeats, Ordering::Relaxed);
        self.live_drops.store(drops, Ordering::Relaxed);
    }
    pub fn output(&self, id: &str) -> Arc<SinkStats> {
        let s = Arc::new(SinkStats {
            id: id.into(),
            sent: AtomicU64::new(0),
            dropped: AtomicU64::new(0),
            filled: AtomicU64::new(0),
            late: Window::default(),
            busy_us: AtomicU64::new(0),
            pid: AtomicU32::new(0),
            work_us: AtomicU64::new(0),
        });
        lock(&self.outputs).push(s.clone());
        s
    }
    /// Forgets the outputs closed (removed, or opened again).
    pub fn forget_outputs(&self, gone: impl Fn(&str) -> bool) {
        lock(&self.outputs).retain(|o| !gone(&o.id));
    }
}

/// One output (MXL flows, HTML5).
pub struct SinkStats {
    pub id: String,
    sent: AtomicU64,
    dropped: AtomicU64,
    /// Instants it gave the previous picture again (one missing between two).
    filled: AtomicU64,
    /// How long after the instant of its frame each was out.
    late: Window,
    busy_us: AtomicU64,
    /// Its ffmpeg (0: none).
    pid: AtomicU32,
    /// µs its own threads worked (outputs that send from threads of their own).
    work_us: AtomicU64,
}

impl SinkStats {
    /// A frame handed to the output (`ok`: taken, else dropped by it).
    pub fn sent(&self, took: Duration, ok: bool) {
        if ok {
            self.sent.fetch_add(1, Ordering::Relaxed);
        } else {
            self.dropped();
        }
        self.busy_us
            .fetch_add(took.as_micros() as u64, Ordering::Relaxed);
    }
    pub fn dropped(&self) {
        self.dropped.fetch_add(1, Ordering::Relaxed);
    }
    /// Out `late` after the instant of its frame.
    pub fn out_late(&self, late: Duration) {
        self.late.push(late);
    }
    /// The instants the output filled with the previous picture so far.
    pub fn set_filled(&self, n: u64) {
        self.filled.store(n, Ordering::Relaxed);
    }
    pub fn set_work(&self, total: Duration) {
        self.work_us
            .store(total.as_micros() as u64, Ordering::Relaxed);
    }
    pub fn set_process(&self, pid: Option<u32>) {
        self.pid.store(pid.unwrap_or(0), Ordering::Relaxed);
    }
}

/// A channel clock: how late its ticks come, how many it skipped.
#[derive(Default)]
pub struct ClockStats {
    late_max_us: AtomicU64,
    skipped: AtomicU64,
}

impl ClockStats {
    pub fn ticked(&self, late: Duration) {
        self.late_max_us
            .fetch_max(late.as_micros() as u64, Ordering::Relaxed);
    }
    pub fn skipped(&self, n: u64) {
        self.skipped.fetch_add(n, Ordering::Relaxed);
    }
}

/// What a channel counted since it started.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Counts {
    /// Instants its outputs gave the previous frame again (theirs did not
    /// come), every picture.
    pub repeated: u64,
    /// Frames its outputs did not take (behind, or refused).
    pub dropped: u64,
    /// The latest a tick of its clock came, µs.
    pub late_max_us: u64,
    /// Ticks its clock skipped to catch up.
    pub skipped: u64,
    /// Main picture: frames rendered, those that took longer than a
    /// period, ticks whose frame never went out; render time (p50, p99, µs)
    /// over the last frames.
    pub rendered: u64,
    pub rendered_late: u64,
    pub passed: u64,
    /// Main picture: grains left to the previous picture by a frame not
    /// rendered in time; frames rendered ahead at the last tick.
    pub slipped: u64,
    pub queue: u64,
    /// Main picture: times a render thread left real time (overloaded).
    pub demoted: u64,
    /// Main picture keyed over a live source: its pictures repeated and passed.
    pub live_repeats: u64,
    pub live_drops: u64,
    pub render_us: Option<(u64, u64)>,
    /// Main picture's outputs: frames written, instants given the
    /// previous picture again, how long after its instant each frame was
    /// out (p50, p99, µs, over the last ones).
    pub sent: u64,
    pub filled: u64,
    pub out_late_us: Option<(u64, u64)>,
}

/// Pictures rendered at a look, when, and the rate measured then.
type Looked = (u64, Instant, Option<f64>);

#[derive(Default)]
pub struct Perf {
    pictures: Mutex<BTreeMap<(String, String), Arc<PictureStats>>>,
    clocks: Mutex<BTreeMap<String, Arc<ClockStats>>>,
    /// Pictures rendered at the last look, by channel/picture (for `fps`).
    looked: Mutex<BTreeMap<(String, String), Looked>>,
}

impl Perf {
    /// A channel starts (again): its old counts go.
    pub fn reset_channel(&self, channel: &str) {
        lock(&self.pictures).retain(|(c, _), _| c != channel);
        lock(&self.clocks).remove(channel);
    }

    pub fn clock(&self, channel: &str) -> Arc<ClockStats> {
        lock(&self.clocks)
            .entry(channel.into())
            .or_default()
            .clone()
    }

    /// A picture of the channel, of frames `period` long.
    pub fn picture(&self, channel: &str, id: &str, period: Duration) -> Arc<PictureStats> {
        let s = Arc::new(PictureStats {
            period,
            rendered: AtomicU64::new(0),
            render_us: AtomicU64::new(0),
            render_max_us: AtomicU64::new(0),
            late: AtomicU64::new(0),
            times: Window::default(),
            passed: AtomicU64::new(0),
            slipped: AtomicU64::new(0),
            queue: AtomicU64::new(0),
            demoted: AtomicU64::new(0),
            live_repeats: AtomicU64::new(0),
            live_drops: AtomicU64::new(0),
            outputs: Mutex::new(Vec::new()),
        });
        lock(&self.pictures).insert((channel.into(), id.into()), s.clone());
        s
    }

    pub fn counts(&self, channel: &str) -> Counts {
        let mut c = Counts::default();
        for ((ch, _), p) in lock(&self.pictures).iter() {
            if ch != channel {
                continue;
            }
            for o in lock(&p.outputs).iter() {
                c.repeated += o.filled.load(Ordering::Relaxed);
                c.dropped += o.dropped.load(Ordering::Relaxed);
            }
        }
        if let Some(p) = lock(&self.pictures).get(&(channel.to_string(), "main".to_string())) {
            c.rendered = p.rendered.load(Ordering::Relaxed);
            c.rendered_late = p.late.load(Ordering::Relaxed);
            c.passed = p.passed.load(Ordering::Relaxed);
            c.slipped = p.slipped.load(Ordering::Relaxed);
            c.queue = p.queue.load(Ordering::Relaxed);
            c.demoted = p.demoted.load(Ordering::Relaxed);
            c.live_repeats = p.live_repeats.load(Ordering::Relaxed);
            c.live_drops = p.live_drops.load(Ordering::Relaxed);
            c.render_us = p.times.percentiles();
            let outs = lock(&p.outputs);
            c.sent = outs.iter().map(|o| o.sent.load(Ordering::Relaxed)).sum();
            c.filled = outs.iter().map(|o| o.filled.load(Ordering::Relaxed)).sum();
            // The latest of its outputs.
            c.out_late_us = outs
                .iter()
                .filter_map(|o| o.late.percentiles())
                .max_by_key(|p| p.1);
        }
        if let Some(k) = lock(&self.clocks).get(channel) {
            c.late_max_us = k.late_max_us.load(Ordering::Relaxed);
            c.skipped = k.skipped.load(Ordering::Relaxed);
        }
        c
    }

    /// Pictures rendered a second by a channel's picture, measured over a
    /// second at least between looks (None at the first look).
    pub fn fps(&self, channel: &str, id: &str) -> Option<f64> {
        let key = (channel.to_string(), id.to_string());
        let n = lock(&self.pictures)
            .get(&key)?
            .rendered
            .load(Ordering::Relaxed);
        let now = Instant::now();
        let mut looked = lock(&self.looked);
        let e = looked.entry(key).or_insert((n, now, None));
        let took = now.duration_since(e.1);
        if took >= Duration::from_secs(1) {
            e.2 = Some(n.saturating_sub(e.0) as f64 / took.as_secs_f64());
            e.0 = n;
            e.1 = now;
        }
        e.2
    }
}
