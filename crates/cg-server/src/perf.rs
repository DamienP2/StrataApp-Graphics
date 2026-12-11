//! What the channels do: each clock (late ticks, skipped ones), each
//! picture (render times) and its outputs (send times, drops), counted in
//! atomics by the engine.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

/// One picture of a channel (main or rendition) rendered for its outputs.
pub struct PictureStats {
    rendered: AtomicU64,
    render_us: AtomicU64,
    render_max_us: AtomicU64,
    /// Ticks that sent the previous frame again (the next one was not ready).
    repeated: AtomicU64,
    outputs: Mutex<Vec<Arc<SinkStats>>>,
}

impl PictureStats {
    pub fn rendered(&self, took: Duration) {
        let us = took.as_micros() as u64;
        self.rendered.fetch_add(1, Ordering::Relaxed);
        self.render_us.fetch_add(us, Ordering::Relaxed);
        self.render_max_us.fetch_max(us, Ordering::Relaxed);
    }
    pub fn repeated(&self) {
        self.repeated.fetch_add(1, Ordering::Relaxed);
    }
    pub fn output(&self, id: &str) -> Arc<SinkStats> {
        let s = Arc::new(SinkStats {
            id: id.into(),
            sent: AtomicU64::new(0),
            dropped: AtomicU64::new(0),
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
    /// Ticks that sent a frame again (the next one was not ready), every picture.
    pub repeated: u64,
    /// Frames its outputs did not take (behind, or refused).
    pub dropped: u64,
    /// The latest a tick of its clock came, µs.
    pub late_max_us: u64,
    /// Ticks its clock skipped to catch up.
    pub skipped: u64,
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

    pub fn picture(&self, channel: &str, id: &str) -> Arc<PictureStats> {
        let s = Arc::new(PictureStats {
            rendered: AtomicU64::new(0),
            render_us: AtomicU64::new(0),
            render_max_us: AtomicU64::new(0),
            repeated: AtomicU64::new(0),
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
            c.repeated += p.repeated.load(Ordering::Relaxed);
            for o in lock(&p.outputs).iter() {
                c.dropped += o.dropped.load(Ordering::Relaxed);
            }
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
