//! Playout: one clock thread per channel ticks at the channel frame rate,
//! advances the timelines, notifies clients and feeds the channel's outputs.
//!
//! Smoothness comes from four things:
//! - the clock aims at absolute deadlines (start + n × period), sleeping most
//!   of the way and spinning the last fraction of a millisecond, so it
//!   neither drifts nor bunches frames up;
//! - the pictures are rendered ahead, in a line ([`Line`]): a few frames
//!   (`QUEUE_MS`) while something moves, `render_ahead` while nothing does.
//!   The state moves on one frame each time one is asked for, and one is
//!   asked for only while the line has room: a frame that takes long empties
//!   the line instead of being lost, and when the line is empty the output
//!   keeps its picture one grain more and the frames go on in turn, none
//!   passed (a slip: what moves never steps twice at once);
//! - each frame goes out in a grain of its own in MXL, at the grain's
//!   instant, up to `LATE` grains late;
//! - each output sends from its own thread, the frames in turn: a slow one
//!   holds back neither the renderer nor the other outputs. Frames are
//!   shared, never copied.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Condvar, Mutex};
use std::time::{Duration, Instant, SystemTime};

use cg_core::playout::Phase;
use cg_core::{ChannelState, Project};
use cg_output::mxl::{Flows, MxlOutput};
use cg_output::{OutputError, OutputSink};
use cg_render::slate::Slate;
use cg_render::{Frame, FrameCache, OutputFormat, Renderer};

use crate::config::ChannelConfig;
use crate::perf::{ClockStats, PictureStats, SinkStats};
use crate::state::{ChannelRt, OutputStatus, Shared};

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

/// A started output.
struct Opened {
    id: String,
    /// Its settings (an output whose settings change is opened again).
    key: String,
    sink: Box<dyn OutputSink>,
}

/// An output's settings, to compare (the same: it stays as it is).
fn key_of(o: &impl serde::Serialize) -> String {
    serde_json::to_string(o).unwrap_or_default()
}

/// The flows of a picture in MXL (`graphics/<channel>/<picture>`): what
/// the destinations of the Core are sent.
pub fn flows_of(channel: &str, picture: &str) -> Flows {
    Flows::of(&format!("{}/{channel}/{picture}", crate::core::app_id()))
}

/// The id of a picture's MXL writer among its outputs.
const MXL: &str = "mxl";

/// Opens what a picture's settings ask: its flows in MXL as soon as one
/// destination of the Core is on (the Core sends them on; the HTML5 pages
/// need nothing here).
fn open_outputs(
    cfg: &ChannelConfig,
    picture: &str,
    outputs: &crate::config::OutputsConfig,
    size: (u32, u32),
    status: &OutputStatus,
) -> Vec<Opened> {
    if !outputs.core.iter().any(|o| o.enabled) {
        for o in &outputs.core {
            status.set(&cfg.id, &o.id, true, "Off");
        }
        return Vec::new();
    }
    let flows = flows_of(&cfg.id, picture);
    let label = if picture == "main" {
        format!("Graphics · {}", cfg.name)
    } else {
        let name = cfg
            .renditions
            .iter()
            .find(|r| r.id == picture)
            .map_or(picture, |r| r.name.as_str());
        format!("Graphics · {} · {name}", cfg.name)
    };
    // The sounds of the Logics go with the main picture.
    let mixer = (picture == "main").then(|| crate::sound::mixer(&cfg.id));
    let opened = match crate::core::mxl() {
        Some(mxl) => MxlOutput::open(
            &mxl,
            &flows,
            &label,
            size,
            (cfg.frame_rate.num, cfg.frame_rate.den),
            cfg.interlaced,
            field_filter(cfg, picture),
            mixer,
        ),
        None => Err(OutputError::Message(
            "MXL is not available on this server".into(),
        )),
    };
    match opened {
        Ok(sink) => {
            for o in &outputs.core {
                status.set(
                    &cfg.id,
                    &o.id,
                    o.enabled,
                    if o.enabled { "Running" } else { "Off" },
                );
            }
            vec![Opened {
                id: MXL.into(),
                key: key_of(&(
                    size,
                    cfg.frame_rate,
                    cfg.interlaced,
                    field_filter(cfg, picture),
                )),
                sink: Box::new(sink),
            }]
        }
        Err(e) => {
            tracing::error!(
                channel = cfg.name,
                picture,
                "cannot write the picture in MXL: {e}"
            );
            for o in &outputs.core {
                status.set_detailed(&cfg.id, &o.id, false, short(&e), e.to_string());
            }
            Vec::new()
        }
    }
}

/// Whether the fields of a picture are filtered against interline twitter
/// (`ChannelConfig::field_filter`): never those keyed over a live source —
/// the filter would mix the two fields of the camera, which are of two
/// instants.
fn field_filter(cfg: &ChannelConfig, picture: &str) -> bool {
    let keyed = cfg.background.is_some() && !cfg.graphics_only.iter().any(|p| p == picture);
    cfg.interlaced && cfg.field_filter && !keyed
}

/// An error as the outputs page shows it (details stay in the log).
fn short(e: &OutputError) -> String {
    match e {
        OutputError::Unsupported(m) => m.split(" (").next().unwrap_or(m).to_string(),
        e => e.to_string(),
    }
}

/// Starts every channel. The tasks end by themselves once the cycle closes
/// (`state.closing`), after their outputs have stopped.
pub fn start(state: &Shared) -> Vec<tokio::task::JoinHandle<()>> {
    crate::webimages::install(state.assets_dir());
    state
        .channels
        .values()
        .map(|ch| tokio::spawn(run_channel(state.clone(), ch.clone())))
        .collect()
}

/// The project is `None` when nothing is loaded: outputs keep sending black.
/// (tick, project, state, when the frame is shown: Unix ms — widgets that
/// move by the clock, a ticker, a timer, are drawn at that instant, not when
/// the frame happens to be rendered).
type RenderJob = (u64, Option<Arc<Project>>, ChannelState, f64);

// ---------------------------------------------------------------- outputs --

/// A frame and the tick it is for.
type Timed = (Arc<Frame>, SystemTime);

/// Frames an output's thread may be behind by: each goes out at its own
/// instant, late (as many as come at once after a late one, `LATE` + 1, and
/// one being written); beyond, the oldest goes.
const QUEUED: usize = 4;

/// The next frames for one output's thread, in turn.
#[derive(Default)]
struct Mailbox {
    /// The frames and their ticks; closed.
    slot: Mutex<(VecDeque<Timed>, bool)>,
    ready: Condvar,
}

struct OutputThread {
    id: String,
    key: String,
    mailbox: Arc<Mailbox>,
    stats: Arc<SinkStats>,
    thread: std::thread::JoinHandle<()>,
}

impl OutputThread {
    fn start(o: Opened, stats: Arc<SinkStats>, status: Arc<OutputStatus>, channel: String) -> Self {
        let (id, key) = (o.id.clone(), o.key.clone());
        let mailbox = Arc::new(Mailbox::default());
        let thread = std::thread::Builder::new()
            .name(format!("cg-out-{}", o.id))
            .spawn({
                let (mailbox, stats) = (mailbox.clone(), stats.clone());
                move || output_loop(o, &mailbox, &stats, &status, &channel)
            })
            .expect("spawn output thread");
        Self {
            id,
            key,
            mailbox,
            stats,
            thread,
        }
    }

    fn send(&self, frame: Arc<Frame>, at: SystemTime) {
        let mut slot = lock(&self.mailbox.slot);
        slot.0.push_back((frame, at));
        // Too far behind: the oldest is not written.
        if slot.0.len() > QUEUED {
            slot.0.pop_front();
            self.stats.dropped();
        }
        self.mailbox.ready.notify_one();
    }

    /// Stops the thread once its frame is out; the output closes with it.
    fn close(self) {
        lock(&self.mailbox.slot).1 = true;
        self.mailbox.ready.notify_one();
        let _ = self.thread.join();
    }
}

fn output_loop(
    o: Opened,
    mailbox: &Mailbox,
    stats: &SinkStats,
    status: &OutputStatus,
    channel: &str,
) {
    crate::rt::prioritize(crate::rt::Work::Output);
    let Opened { id, mut sink, .. } = o;
    let mut failing = false;
    let mut looked = Instant::now() - Duration::from_secs(5);
    loop {
        let (frame, at) = {
            let mut slot = lock(&mailbox.slot);
            loop {
                if let Some(f) = slot.0.pop_front() {
                    break f;
                }
                if slot.1 {
                    return;
                }
                slot = mailbox.ready.wait(slot).unwrap_or_else(|p| p.into_inner());
            }
        };
        let t = Instant::now();
        let r = sink.push(&frame, at);
        stats.sent(t.elapsed(), r.is_ok());
        if r.is_ok() {
            stats.out_late(SystemTime::now().duration_since(at).unwrap_or_default());
            stats.set_filled(sink.filled());
            if let Some(grains) = sink.offset() {
                stats.set_offset(grains);
            }
        }
        match r {
            Ok(()) | Err(OutputError::Dropped) => {
                if failing {
                    failing = false;
                    status.set(channel, &id, true, "Running");
                }
            }
            Err(e) => {
                // Report a failure once, not every frame.
                if !failing {
                    tracing::warn!(output = sink.name(), "{e}");
                    status.set_detailed(channel, &id, false, short(&e), e.to_string());
                    failing = true;
                }
            }
        }
        if looked.elapsed() >= Duration::from_secs(1) {
            looked = Instant::now();
            stats.set_process(sink.process());
            if let Some(w) = sink.work_time() {
                stats.set_work(w);
            }
        }
    }
}

// --------------------------------------------------------------- pictures --

/// How far ahead the frames are rendered while something moves on air, ms
/// (a whole number of frames of the channel, [`queue_frames`]): what a
/// frame may take over its period before the output misses one. It is also
/// how long after a command its first frame goes out while something moves
/// (while nothing does: `render_ahead` frames, as before).
const QUEUE_MS: f64 = 100.0;

/// The frames of `QUEUE_MS` at a channel's rate: 5 at 50 frames a second,
/// 6 at 59.94, 3 at 25 and 30 (never fewer: 120 ms at 25).
fn queue_frames(period: Duration) -> u64 {
    let ms = period.as_secs_f64() * 1000.0;
    if ms <= 0.0 {
        return 5;
    }
    ((QUEUE_MS / ms).round() as u64).clamp(3, 8)
}

/// Grains a frame may be written late in, its own instant kept (the Core
/// reads its sources three frames behind now: two late are not repeated).
const LATE: u64 = 2;

/// Ticks the first frame of the line is waited for before it is passed (a
/// render thread that never answers must not hold the picture for good): 2 s.
fn give_up(period: Duration) -> u64 {
    (2.0 / period.as_secs_f64().max(0.001)).ceil() as u64
}

/// Slips remembered at most (given back when the picture is still).
const DEBT_MAX: u64 = 250;

/// The frames asked for and not sent yet, in turn: the pre-render queue of
/// a channel (every picture of the channel renders the same frames).
///
/// Frames are numbered as asked (one step of the state each). The clock
/// sends the first of the line at each tick, into the next free grain; a
/// frame not rendered at its tick is waited for: it goes into its own grain
/// up to `LATE` ticks late, and beyond, into the oldest grain still
/// writable, the grains before left to the previous picture (a slip). The
/// frames behind it follow in turn, one a grain: none is ever passed, so
/// what moves on air never jumps. Frames are asked for only while the line
/// has room ([`Line::room`]): the state never runs away from the picture.
#[derive(Debug, Default)]
struct Line {
    /// The first frame not sent yet, and the next one to ask for.
    first: u64,
    next: u64,
    /// The tick (grain) the last frame sent went into.
    grain: Option<u64>,
    /// The tick `first` became the first of the line.
    since: u64,
    /// Grains left empty not given back yet: the state is that many steps
    /// behind the clock. Given back while the picture is still (frames of
    /// the line, all the same, dropped: nobody sees it).
    debt: u64,
}

impl Line {
    /// Frames asked for and not sent yet.
    fn waiting(&self) -> u64 {
        self.next - self.first
    }

    /// Whether another frame may be asked for, the line `depth` deep.
    fn room(&self, depth: u64) -> bool {
        self.waiting() < depth
    }

    /// Asks for the next frame at tick `now`: its number, and the tick it
    /// goes out at when every frame before it is on time.
    fn ask(&mut self, now: u64) -> (u64, u64) {
        let planned = match self.grain {
            Some(g) => (g + 1 + self.waiting()).max(now + 1),
            None => now + 1 + self.waiting(),
        };
        if self.waiting() == 0 {
            self.since = now;
        }
        self.next += 1;
        (self.next - 1, planned)
    }

    /// The grain the first of the line takes at tick `now` (`None`: the
    /// grain of now is taken already).
    fn free_grain(&self, now: u64) -> Option<u64> {
        let g = match self.grain {
            Some(g) => (g + 1).max(now.saturating_sub(LATE)),
            None => now,
        };
        (g <= now).then_some(g)
    }

    /// Sends the first of the line at tick `now`: its number, its grain
    /// and the grains left empty before it.
    fn send(&mut self, now: u64) -> Option<(u64, u64, u64)> {
        if self.waiting() == 0 {
            return None;
        }
        let g = self.free_grain(now)?;
        let empty = self.grain.map_or(0, |l| g - (l + 1));
        self.debt = (self.debt + empty).min(DEBT_MAX);
        self.grain = Some(g);
        self.first += 1;
        self.since = now;
        Some((self.first - 1, g, empty))
    }

    /// Drops the first of the line unsent (never rendered, or the same
    /// picture as the one on air); its number.
    fn drop_first(&mut self, now: u64) -> Option<u64> {
        if self.waiting() == 0 {
            return None;
        }
        self.first += 1;
        self.since = now;
        Some(self.first - 1)
    }

    /// Ticks the first of the line has been the first.
    fn waited(&self, now: u64) -> u64 {
        now.saturating_sub(self.since)
    }

    /// How deep the line is kept. `still` (the frames waiting are all the
    /// picture on air): `ahead` frames, as few as a frame needs to render,
    /// one more while a slip is to give back. `follows` (the graphics
    /// follow a camera, known no further ahead): `ahead`. Else `moving`.
    fn depth(&self, still: bool, follows: bool, ahead: u64, moving: u64) -> u64 {
        if follows {
            ahead
        } else if still {
            ahead + u64::from(self.debt > 0)
        } else {
            moving.max(ahead)
        }
    }

    /// The picture is still and, a frame just sent, the line holds more
    /// than the `ahead` - 1 frames it keeps then: the slips to give back
    /// now, as many frames dropped from the line (the rest of the surplus
    /// goes by itself, no frame asked for meanwhile).
    fn give_back(&mut self, ahead: u64) -> u64 {
        let keep = ahead.saturating_sub(1);
        let n = self.waiting().saturating_sub(keep).min(self.debt);
        self.debt -= n;
        n
    }
}

/// Frames finished by the render threads, by number.
type Done = Arc<Mutex<std::collections::BTreeMap<u64, Arc<Frame>>>>;

/// One picture (main or a rendition) with outputs: its render threads, the
/// frames they finished, and its outputs.
struct Picture {
    /// "main" or the rendition's id.
    id: String,
    /// Its channel.
    channel: String,
    /// The settings of its outputs (to tell what changed).
    settings: crate::config::OutputsConfig,
    jobs: mpsc::SyncSender<RenderJob>,
    done: Done,
    /// Frames rendered ahead while nothing moves (its render threads).
    ahead: u64,
    /// Frames asked for and not sent yet.
    asked: std::collections::BTreeSet<u64>,
    /// The last frame sent.
    sent: Option<Arc<Frame>>,
    stats: Arc<PictureStats>,
    outputs: Vec<OutputThread>,
    /// The live source under the graphics (it then holds the outputs).
    mixer: Option<Mixer>,
    renders: Vec<std::thread::JoinHandle<()>>,
    /// Its render threads, watched while in real time.
    watches: Vec<Arc<crate::rt::Watch>>,
    /// The output whose graphics it draws (0: the antenne).
    bus: u32,
}

impl Picture {
    /// From the clock, each tick: a render thread (or the keying) in real
    /// time at work too long without a wait goes back to the service's
    /// priority (`rt::Watch`): frames heavier than the machine draws at
    /// the channel's rate must not starve the rest of the server.
    fn guard(&self) {
        let mixer = self.mixer.as_ref().map(|m| &m.watch);
        for w in self.watches.iter().chain(mixer) {
            if w.check(crate::rt::BUSY_LIMIT) {
                self.stats.demoted();
            }
        }
    }

    /// Whether frame `seq` is rendered (or was never asked of this picture:
    /// one opened since).
    fn has(&self, seq: u64) -> bool {
        !self.asked.contains(&seq) || lock(&self.done).contains_key(&seq)
    }

    /// Whether every frame it waits for is rendered and is the picture on
    /// air (nothing moves).
    fn still(&self) -> bool {
        let done = lock(&self.done);
        self.asked.iter().all(|n| {
            done.get(n)
                .zip(self.sent.as_ref())
                .is_some_and(|(f, s)| Arc::ptr_eq(f, s))
        })
    }

    /// Frame `seq` taken from the line, if it has it.
    fn take(&mut self, seq: u64) -> Option<Arc<Frame>> {
        self.asked.remove(&seq);
        let mut done = lock(&self.done);
        // Passed, then rendered after all: gone.
        done.retain(|n, _| *n >= seq);
        done.remove(&seq)
    }

    /// Gives frame `seq` to the outputs for the instant `at` (the instant
    /// of its grain, wherever now is).
    fn send(&mut self, seq: u64, at: SystemTime) {
        let Some(frame) = self.take(seq) else {
            return;
        };
        if let Some(m) = &self.mixer {
            if !m.send(frame.clone(), at) {
                self.stats.passed();
            }
        }
        for o in &self.outputs {
            o.send(frame.clone(), at);
        }
        self.sent = Some(frame);
    }

    /// Asks for a frame (the line never asks for more than the job queue holds).
    fn request(&mut self, job: RenderJob) {
        let n = job.0;
        match self.jobs.try_send(job) {
            Ok(()) => {
                self.asked.insert(n);
            }
            Err(_) => self.stats.passed(),
        }
    }

    fn close(self) {
        drop(self.jobs);
        for r in self.renders {
            let _ = r.join();
        }
        crate::warm::forget(&self.channel, &self.id);
        if let Some(m) = self.mixer {
            m.close();
        }
        for o in self.outputs {
            o.close();
        }
    }
}

/// Sends, at tick `now` (the instant `at`), the frames of the line that are
/// due and rendered by every picture, each into its grain; then, while
/// nothing moves, gives back the slips. Whether nothing moves.
fn dispatch(
    line: &mut Line,
    pictures: &mut [Picture],
    now: u64,
    at: SystemTime,
    period: Duration,
) -> bool {
    loop {
        if line.waiting() == 0 || line.free_grain(now).is_none() {
            break;
        }
        if !pictures.iter().all(|p| p.has(line.first)) {
            // Never coming (a render thread gone): passed.
            if line.waited(now) > give_up(period) + line.waiting() {
                if let Some(seq) = line.drop_first(now) {
                    for p in pictures.iter_mut() {
                        p.take(seq);
                        p.stats.passed();
                    }
                }
                continue;
            }
            break;
        }
        let Some((seq, grain, empty)) = line.send(now) else {
            break;
        };
        // The instant of its grain (the ticks are on a grid).
        let back = period * (now - grain).min(u64::from(u32::MAX)) as u32;
        let at = at.checked_sub(back).unwrap_or(at);
        for p in pictures.iter_mut() {
            p.stats.slipped(empty);
            p.send(seq, at);
        }
    }
    let still = pictures.iter().all(|p| p.still());
    if still {
        let ahead = pictures.iter().map(|p| p.ahead).max().unwrap_or(1);
        for _ in 0..line.give_back(ahead) {
            if let Some(seq) = line.drop_first(now) {
                for p in pictures.iter_mut() {
                    p.take(seq);
                }
            }
        }
    }
    for p in pictures.iter() {
        p.stats.set_queue(line.waiting());
    }
    still
}

/// Keys a picture's graphics over a live source as each frame goes out, on
/// a thread of its own (the clock never waits): the video is not delayed by
/// the frames rendered ahead, only by the frame-sync of its source (three
/// pictures behind the frame's instant: `Inputs::synced`), and by the delay
/// its camera has at the mixer (`held`). The source's picture is chosen by
/// the instant of the frame (its grain), never by when it is keyed: one more
/// picture of the source at each frame, both fields of an interlaced frame
/// from the same one.
struct Mixer {
    frames: mpsc::SyncSender<(Arc<Frame>, SystemTime)>,
    /// How long the source is held, µs (its camera's delay at the mixer).
    held: Arc<AtomicU64>,
    /// Its thread, watched while in real time.
    watch: Arc<crate::rt::Watch>,
    thread: std::thread::JoinHandle<()>,
}

impl Mixer {
    fn start(
        name: String,
        source: String,
        inputs: Arc<crate::inputs::Inputs>,
        outputs: Vec<OutputThread>,
        stats: Arc<PictureStats>,
    ) -> Self {
        let (frames, rx) = mpsc::sync_channel::<(Arc<Frame>, SystemTime)>(QUEUED);
        let held = Arc::new(AtomicU64::new(0));
        let hold = held.clone();
        let watch: Arc<crate::rt::Watch> = Default::default();
        let watched = watch.clone();
        let thread = std::thread::Builder::new()
            .name(name)
            .spawn(move || {
                watched.start();
                // The last keyed frame, with the graphics and video it came from.
                let mut last: Option<(Arc<Frame>, Arc<tiny_skia::Pixmap>, Arc<Frame>)> = None;
                // A source of another size, fitted to the picture (once per source picture).
                let mut fitted: Option<(Arc<tiny_skia::Pixmap>, Arc<tiny_skia::Pixmap>)> = None;
                // The source's pictures in turn, at the channel's frames.
                let mut sync = strata_mxl::FrameSync::new();
                loop {
                    let (next, waited) = match rx.try_recv() {
                        Ok(f) => (Ok(f), Duration::ZERO),
                        Err(mpsc::TryRecvError::Disconnected) => break,
                        Err(mpsc::TryRecvError::Empty) => {
                            watched.waiting();
                            let since = Instant::now();
                            let f = rx.recv();
                            (f, since.elapsed())
                        }
                    };
                    let Ok((frame, at)) = next else {
                        break;
                    };
                    watched.working(waited);
                    let held = Duration::from_micros(hold.load(Ordering::Relaxed));
                    let video = inputs.synced(&source, &mut sync, at, held);
                    let c = sync.counts();
                    stats.set_live(c.repeats, c.drops);
                    let video = video.map(|live| {
                        if (live.width(), live.height()) == (frame.width, frame.height) {
                            return live;
                        }
                        match &fitted {
                            Some((from, f)) if Arc::ptr_eq(from, &live) => f.clone(),
                            _ => {
                                let f = Arc::new(cg_render::fit_picture(
                                    &live,
                                    frame.width,
                                    frame.height,
                                ));
                                fitted = Some((live, f.clone()));
                                f
                            }
                        }
                    });
                    let out = match video {
                        Some(live) => match &last {
                            Some((g, v, keyed))
                                if Arc::ptr_eq(g, &frame) && Arc::ptr_eq(v, &live) =>
                            {
                                keyed.clone()
                            }
                            _ => {
                                let keyed = Arc::new(cg_render::over_live(&frame, &live));
                                last = Some((frame, live, keyed.clone()));
                                keyed
                            }
                        },
                        None => frame,
                    };
                    for o in &outputs {
                        o.send(out.clone(), at);
                    }
                }
                for o in outputs {
                    o.close();
                }
            })
            .expect("spawn mixer thread");
        Self {
            frames,
            held,
            watch,
            thread,
        }
    }

    /// Hands over a frame to go out; false when the keying is that far
    /// behind (the frame is not keyed: the outputs repeat the last one).
    fn send(&self, frame: Arc<Frame>, at: SystemTime) -> bool {
        self.frames.try_send((frame, at)).is_ok()
    }

    fn close(self) {
        drop(self.frames);
        let _ = self.thread.join();
    }
}

/// One render thread: takes the next job, renders it, files the frame under its tick.
/// `cache` is shared by the picture's render threads: a frame where nothing
/// moved is the same `Arc` again (the outputs then skip their conversion),
/// and only what moves is drawn over the kept picture of what does not.
#[allow(clippy::too_many_arguments)]
fn render_loop(
    mut renderer: Renderer,
    out: OutputFormat,
    tz: String,
    slate: Option<Slate>,
    rx: Arc<Mutex<mpsc::Receiver<RenderJob>>>,
    done: Done,
    stats: Arc<PictureStats>,
    cache: Arc<FrameCache>,
    // Nothing loaded: the slate (or nothing), drawn once, the same frame
    // every time, whichever thread (the line then knows nothing moves).
    idle: Arc<Mutex<Option<Arc<Frame>>>>,
    keep: usize,
    watch: Arc<crate::rt::Watch>,
) {
    // In real time when the Core allows, watched by the clock (`rt`).
    watch.start();
    loop {
        // A job at hand; else a wait for one, or for the thread that waits
        // for one already (said to the watch: its time at work starts again).
        let at_hand = match rx.try_lock() {
            Ok(rx) => match rx.try_recv() {
                Ok(job) => Some(job),
                Err(mpsc::TryRecvError::Disconnected) => return,
                Err(mpsc::TryRecvError::Empty) => None,
            },
            Err(_) => None,
        };
        let (job, waited) = match at_hand {
            Some(job) => (job, Duration::ZERO),
            None => {
                watch.waiting();
                let since = Instant::now();
                match lock(&rx).recv() {
                    Ok(job) => (job, since.elapsed()),
                    Err(_) => return,
                }
            }
        };
        let (tick, project, channel, shown_ms) = job;
        watch.working(waited);
        let t = Instant::now();
        let frame = match project {
            Some(p) => renderer.render_channel_cached(&p, &channel, out, &tz, shown_ms, &cache),
            None => lock(&idle)
                .get_or_insert_with(|| {
                    Arc::new(match &slate {
                        Some(s) => renderer.render_idle(s, out),
                        None => Frame::blank(out.width, out.height),
                    })
                })
                .clone(),
        };
        stats.rendered(t.elapsed());
        // The test pattern over it, with the frame's number in the line.
        let frame = if stats.test() {
            Arc::new(cg_render::pattern::over(&frame, tick))
        } else {
            frame
        };
        let mut d = lock(&done);
        d.insert(tick, frame);
        // Never more than the line holds (nothing sends them while stopping).
        while d.len() > keep {
            d.pop_first();
        }
    }
}

/// Opens a channel's outputs and starts the render threads of each picture that has some.
fn start_pictures(state: &Shared, cfg: &ChannelConfig) -> Vec<Picture> {
    let mut pictures = Vec::new();
    for (id, width, height, outputs) in cfg.pictures() {
        let opened = open_outputs(cfg, id, outputs, (width, height), &state.output_status);
        if opened.is_empty() {
            continue;
        }
        pictures.push(build_picture(state, cfg, id, outputs, opened));
    }
    pictures
}

/// A picture of the channel with the outputs opened for it: its render
/// threads started, its outputs fed.
fn build_picture(
    state: &Shared,
    cfg: &ChannelConfig,
    id: &str,
    settings: &crate::config::OutputsConfig,
    opened: Vec<Opened>,
) -> Picture {
    let ahead = cfg.render_ahead.clamp(1, 4);
    let (width, height) = cfg
        .pictures()
        .into_iter()
        .find(|p| p.0 == id)
        .map_or((cfg.width, cfg.height), |p| (p.1, p.2));
    let rendition = cfg.renditions.iter().find(|r| r.id == id);
    let bus = rendition.map_or(0, |r| r.bus);
    let stats = state
        .perf
        .picture(&cfg.id, id, cfg.frame_rate.frame_duration());
    let outputs = opened
        .into_iter()
        .map(|o| {
            let s = stats.output(&o.id);
            OutputThread::start(o, s, state.output_status.clone(), cfg.id.clone())
        })
        .collect();
    // As many threads as frames ahead while nothing moves; the jobs of the
    // whole line wait for them.
    let depth = queue_frames(cfg.frame_rate.frame_duration()).max(ahead as u64) as usize + 2;
    let (jobs, rx) = mpsc::sync_channel::<RenderJob>(depth);
    let rx = Arc::new(Mutex::new(rx));
    let done: Done = Default::default();
    let cache = Arc::new(FrameCache::new());
    let idle: Arc<Mutex<Option<Arc<Frame>>>> = Default::default();
    // The layers kept drawn: what one render thread drew the others lay,
    // and so does a take of what was drawn ahead of it (`crate::warm`).
    let sprites = cg_render::SharedSprites::new();
    // The channel's rate (fields a second, interlaced): the rolls set to
    // whole pixels a frame follow it.
    let rate = (cfg.frame_rate.as_f64(), cfg.interlaced);
    let lead_ms = cfg.frame_rate.frame_duration().as_secs_f64() * 1000.0 * ahead as f64;
    crate::warm::register(
        &cfg.id,
        id,
        sprites.clone(),
        OutputFormat { width, height },
        rate,
    );
    let watches: Vec<Arc<crate::rt::Watch>> = (0..ahead).map(|_| Default::default()).collect();
    let renders = (0..ahead)
        .map(|k| {
            let watch = watches[k as usize].clone();
            std::thread::Builder::new()
                .name(format!("cg-render-{}-{id}-{k}", cfg.id))
                .spawn({
                    let assets = state.assets_dir();
                    let out = OutputFormat { width, height };
                    let tz = String::new();
                    let slate = cfg.slate_of(id);
                    let live = state.inputs.clone();
                    let (rx, done, stats) = (rx.clone(), done.clone(), stats.clone());
                    let (cache, idle, sprites) = (cache.clone(), idle.clone(), sprites.clone());
                    let scope = format!("{}/{id}", cfg.id);
                    move || {
                        let mut r = Renderer::new(assets);
                        r.share_sprites(&sprites);
                        r.set_rate(rate.0, rate.1);
                        // A Video widget shows its input as it was when the
                        // frame is drawn: the frames ahead before its instant.
                        r.set_live_lead(lead_ms);
                        r.set_live(live);
                        // Its render threads share what widgets remember.
                        r.set_scope(scope);
                        render_loop(
                            r, out, tz, slate, rx, done, stats, cache, idle, depth, watch,
                        )
                    }
                })
                .expect("spawn render thread")
        })
        .collect();
    // A picture fed through the channel's source gets the live video
    // under its graphics as each frame goes out.
    let (outputs, mixer) = match cfg.background.clone() {
        Some(source) if !cfg.graphics_only.iter().any(|p| p == id) => {
            let name = format!("cg-mix-{}-{id}", cfg.id);
            (
                Vec::new(),
                Some(Mixer::start(
                    name,
                    source,
                    state.inputs.clone(),
                    outputs,
                    stats.clone(),
                )),
            )
        }
        _ => (outputs, None),
    };
    Picture {
        id: id.to_string(),
        channel: cfg.id.clone(),
        settings: settings.clone(),
        jobs,
        done,
        ahead: ahead as u64,
        asked: Default::default(),
        sent: None,
        stats,
        outputs,
        mixer,
        renders,
        watches,
        bus,
    }
}

// ------------------------------------------------------------ reconfigure --

/// Outputs opened off the clock for a picture of the channel: added to it
/// (or, `whole`, the picture made again with them).
struct Opening {
    picture: String,
    settings: crate::config::OutputsConfig,
    opened: Vec<Opened>,
    whole: bool,
}

/// What a picture's settings open, by id: its MXL writer when one
/// destination of the Core is on (reopened only when the picture's format
/// changes: the destinations follow without a cut).
fn outputs_of(
    cfg: &ChannelConfig,
    picture: &str,
    size: (u32, u32),
    o: &crate::config::OutputsConfig,
) -> Vec<(String, String, bool)> {
    vec![(
        MXL.to_string(),
        key_of(&(
            size,
            cfg.frame_rate,
            cfg.interlaced,
            field_filter(cfg, picture),
        )),
        o.core.iter().any(|x| x.enabled),
    )]
}

/// The channel's outputs changed while it runs (`crate::reconfig`): the
/// outputs whose settings did not change go on, untouched; the others are
/// closed, and the new ones opened off the clock (`opening`), then fed from
/// the tick they are ready. A picture keyed over a live source is made
/// again whole (its mixer holds its outputs).
fn reconfigure(
    state: &Shared,
    cfg: &Arc<ChannelConfig>,
    pictures: &mut [Picture],
    opening: &mpsc::Sender<Opening>,
) {
    for (id, width, height, settings) in cfg.pictures() {
        let at = pictures.iter().position(|p| p.id == id);
        if at.is_some_and(|i| pictures[i].settings == *settings) {
            continue;
        }
        let wanted = outputs_of(cfg, id, (width, height), settings);
        let (whole, ids): (bool, Vec<String>) = match at {
            Some(i) if pictures[i].mixer.is_none() => {
                let p = &mut pictures[i];
                // Gone or changed: closed (off the clock).
                let (keep, gone): (Vec<_>, Vec<_>) =
                    std::mem::take(&mut p.outputs).into_iter().partition(|o| {
                        wanted
                            .iter()
                            .any(|(id, key, on)| *on && *id == o.id && *key == o.key)
                    });
                p.outputs = keep;
                p.stats.forget_outputs(|id| gone.iter().any(|o| o.id == id));
                for o in gone {
                    if !wanted.iter().any(|(id, _, _)| *id == o.id) {
                        state.output_status.remove(&cfg.id, &o.id);
                    }
                    std::thread::spawn(move || o.close());
                }
                p.settings = settings.clone();
                let open: Vec<String> = wanted
                    .iter()
                    .filter(|(id, _, _)| !p.outputs.iter().any(|o| o.id == *id))
                    .map(|(id, _, _)| id.clone())
                    .collect();
                (false, open)
            }
            // Keyed over a source, or without outputs so far: made whole.
            _ => (true, wanted.iter().map(|(id, _, _)| id.clone()).collect()),
        };
        if ids.is_empty() {
            continue;
        }
        let name = cfg.name.clone();
        let (cfg, tx, state) = (cfg.clone(), opening.clone(), state.clone());
        let (picture, settings) = (id.to_string(), settings.clone());
        // Opening can take a moment (ffmpeg, NDI): the clock goes on meanwhile.
        let spawned = std::thread::Builder::new()
            .name(format!("cg-open-{}", cfg.id))
            .spawn(move || {
                let (width, height) = cfg
                    .pictures()
                    .into_iter()
                    .find(|p| p.0 == picture)
                    .map_or((cfg.width, cfg.height), |p| (p.1, p.2));
                let opened = if ids.is_empty() {
                    Vec::new()
                } else {
                    open_outputs(
                        &cfg,
                        &picture,
                        &settings,
                        (width, height),
                        &state.output_status,
                    )
                };
                let _ = tx.send(Opening {
                    picture,
                    settings,
                    opened,
                    whole,
                });
            });
        if let Err(e) = spawned {
            tracing::error!(channel = name, "cannot open the outputs: {e}");
        }
    }
}

/// Outputs opened off the clock, put to work.
fn take_opened(
    state: &Shared,
    cfg: &ChannelConfig,
    pictures: &mut Vec<Picture>,
    opening: &mpsc::Receiver<Opening>,
) {
    while let Ok(o) = opening.try_recv() {
        let at = pictures.iter().position(|p| p.id == o.picture);
        match at {
            Some(i) if !o.whole => {
                let p = &mut pictures[i];
                for x in o.opened {
                    let s = p.stats.output(&x.id);
                    p.outputs.push(OutputThread::start(
                        x,
                        s,
                        state.output_status.clone(),
                        cfg.id.clone(),
                    ));
                }
            }
            _ => {
                if o.opened.is_empty() {
                    continue;
                }
                let new = build_picture(state, cfg, &o.picture, &o.settings, o.opened);
                match at {
                    Some(i) => {
                        let old = std::mem::replace(&mut pictures[i], new);
                        std::thread::spawn(move || old.close());
                    }
                    None => pictures.push(new),
                }
            }
        }
    }
}

// ----------------------------------------------------------------- memory --

/// How long the pictures are quiet before memory goes back to the system:
/// a moment while no channel has a project loaded; minutes while one has
/// (the next take then draws on memory at hand: buffers given back would
/// come again page by page, in the middle of its first frames).
const QUIET: Duration = Duration::from_secs(3);
const QUIET_LOADED: Duration = Duration::from_secs(300);

/// Gives memory back to the system once the pictures are quiet (after a
/// busy scene was cleared, thumbnails were drawn…): the spare frame buffers,
/// and what the allocator keeps of freed memory (glibc keeps it otherwise).
pub async fn give_back_memory(state: Shared) {
    loop {
        tokio::time::sleep(Duration::from_secs(2)).await;
        let loaded = state.channels.values().any(|ch| ch.loaded.get().is_some());
        if cg_render::pool::release_idle(if loaded { QUIET_LOADED } else { QUIET }) {
            #[cfg(all(target_os = "linux", target_env = "gnu"))]
            let _ = tokio::task::spawn_blocking(|| {
                // SAFETY: malloc_trim only returns free pages of the heap.
                unsafe { libc::malloc_trim(0) }
            })
            .await;
        }
    }
}

// ------------------------------------------------------------------ clock --

/// Sets the flag when dropped (the channel task was cancelled).
struct StopOnDrop(Arc<AtomicBool>);

impl Drop for StopOnDrop {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

async fn run_channel(state: Shared, ch: Arc<ChannelRt>) {
    let id = ch.config.load().id.clone();
    state.output_status.reset(&id);
    state.perf.reset_channel(&id);
    let stop = Arc::new(AtomicBool::new(false));
    let _guard = StopOnDrop(stop.clone());
    let (done_tx, mut done) = tokio::sync::oneshot::channel::<()>();
    let handle = tokio::runtime::Handle::current();
    let spawned = std::thread::Builder::new()
        .name(format!("cg-clock-{id}"))
        .spawn({
            let (state, ch, stop) = (state.clone(), ch.clone(), stop.clone());
            move || {
                // Opening outputs can take a moment (ffmpeg, NDI runtime).
                let pictures = start_pictures(&state, &ch.config.load());
                let stats = state.perf.clock(&ch.config.load().id);
                clock(&handle, &state, &ch, pictures, &stop, &stats);
                let _ = done_tx.send(());
            }
        });
    if let Err(e) = spawned {
        tracing::error!(
            channel = ch.config.load().name,
            "cannot start the channel clock: {e}"
        );
        return;
    }
    let mut closing = state.closing.subscribe();
    tokio::select! {
        _ = closing.wait_for(|c| *c) => {}
        _ = &mut done => return,
    }
    // Ends the clock, then waits for the outputs to close (an SRT port, an
    // NDI name: the next engine cycle may open the same ones).
    stop.store(true, Ordering::Relaxed);
    let _ = done.await;
}

/// Waits for `due`: sleeps most of the way, then spins the rest (sleeping
/// alone can wake up a millisecond or more late).
fn wait_until(due: Instant) {
    let spin = if cfg!(windows) {
        Duration::from_micros(1500)
    } else {
        Duration::from_micros(300)
    };
    loop {
        let now = Instant::now();
        if now >= due {
            return;
        }
        let left = due - now;
        if left > spin {
            std::thread::sleep(left - spin);
        } else {
            // A pure spin: yielding here hands the core to any busy process,
            // and on a loaded machine the clock then wakes a whole time slice late.
            std::hint::spin_loop();
        }
    }
}

fn clock(
    rt: &tokio::runtime::Handle,
    state: &Shared,
    ch: &Arc<ChannelRt>,
    mut pictures: Vec<Picture>,
    stop: &AtomicBool,
    stats: &ClockStats,
) {
    crate::rt::prioritize(crate::rt::Work::Clock);
    let rate = ch.config.load().frame_rate;
    let period = rate.frame_duration();
    // The frame grid of the server's TAI time (PTP sets it when the Core
    // follows a grandmaster, NTP otherwise): the instants MXL counts grains
    // on, those of every flow of the server.
    let mut pace = Grid::new(rate, TAI_OFFSET);
    let mut n: u64 = 0;
    let mut saved_at = Instant::now();
    let mut behind = Behind::default();
    // The frames asked for and not sent yet, and whether the graphics follow a camera.
    let mut line = Line::default();
    let mut follows = false;
    // The project whose graphics were drawn ahead.
    let mut warmed: Option<Arc<Project>> = None;
    // The templates of the project that show a live input.
    let mut live: Option<(Arc<Project>, std::collections::BTreeSet<String>)> = None;
    let (opened_tx, opened_rx) = mpsc::channel::<Opening>();
    while !stop.load(Ordering::Relaxed) {
        n += 1;
        // Its outputs changed: done between two ticks, the others untouched.
        if let Some(cfg) = lock(&ch.next).take() {
            reconfigure(state, &cfg, &mut pictures, &opened_tx);
        }
        take_opened(state, &ch.config.load(), &mut pictures, &opened_rx);
        let tick = pace.next();
        stats.ticked(tick.late);
        if tick.skipped > 0 {
            stats.skipped(tick.skipped);
            n += tick.skipped;
        }
        let at = tick.at;
        for p in &pictures {
            p.guard();
        }
        let still = dispatch(&mut line, &mut pictures, n, at, period);
        // Graphics following a camera are drawn for where it looks when
        // they are shown: not known further ahead than its delay at the
        // mixer, set for `render_ahead` frames.
        let ahead = pictures.iter().map(|p| p.ahead).max().unwrap_or(1);
        let depth = line.depth(still, follows, ahead, queue_frames(period));
        // One step of the state a frame, as many frames as the line has
        // room for (one a tick as a rule; several after a long frame, or
        // when something starts moving).
        let mut asked = 0;
        while line.room(depth) && asked < depth {
            asked += 1;
            let (seq, planned) = line.ask(n);
            let (project, snapshot) = rt.block_on(advance(state, ch, &mut saved_at, &mut behind));
            // Another project (or this one saved): its pictures decoded and
            // its graphics drawn ahead of their take, off this thread.
            if let Some(p) = project
                .as_ref()
                .filter(|p| !warmed.as_ref().is_some_and(|w| Arc::ptr_eq(w, p)))
            {
                crate::warm::project(state, &ch.config.load().id, p);
                warmed = Some(p.clone());
            }
            // Its picture under the graphics keyed here: delayed as at the
            // mixer (the operator's switches never change it).
            let held = keyed_frames(
                &state.config.load().inputs,
                ch.config.load().background.as_deref(),
                project.as_deref(),
            );
            for p in &pictures {
                if let Some(m) = &p.mixer {
                    m.held
                        .store((period * held).as_micros() as u64, Ordering::Relaxed);
                }
            }
            // When it is shown: the instant of its grain.
            let shown = at + period * (planned - n).min(u64::from(u32::MAX)) as u32;
            let shown_ms = shown
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0.0, |d| d.as_secs_f64() * 1000.0);
            // Where the cameras its graphics follow look then (each its
            // template's, late by their delay), and the people they see
            // (graphics behind them).
            let cameras = project
                .as_ref()
                .map(|pr| state.tracking.for_project(pr, shown, period))
                .unwrap_or_default();
            let people = project
                .as_ref()
                .map(|pr| state.people.for_project(pr, shown))
                .unwrap_or_default();
            // A live input shown by a graphic on air is, like a camera,
            // not known further ahead: its picture is the one of the
            // frame's instant, `render_ahead` frames from now.
            if let Some(p) = project
                .as_ref()
                .filter(|p| !live.as_ref().is_some_and(|(of, _)| Arc::ptr_eq(of, p)))
            {
                live = Some((p.clone(), live_templates(p)));
            }
            let shows_live = live.as_ref().is_some_and(|(_, ids)| {
                !ids.is_empty()
                    && snapshot
                        .layers
                        .values()
                        .any(|it| ids.contains(&it.template_id))
            });
            follows = !cameras.is_empty() || !people.is_empty() || shows_live;
            for p in &mut pictures {
                // Its output's graphics only (the antenne's when none is sent elsewhere).
                let mut shown_state = if p.bus == 0 && !snapshot.routed() {
                    snapshot.clone()
                } else {
                    snapshot.bus(p.bus)
                };
                shown_state.cameras = cameras.clone();
                shown_state.people = people.clone();
                p.request((seq, project.clone(), shown_state, shown_ms));
            }
        }
    }
    for p in pictures {
        p.close();
    }
}

/// The templates of a project with a layer showing a live input (a Video widget).
fn live_templates(p: &Project) -> std::collections::BTreeSet<String> {
    p.templates
        .iter()
        .filter(|t| {
            t.layers.iter().any(|l| matches!(&l.kind, cg_core::LayerKind::Image { x, .. } if !x.input.trim().is_empty()))
        })
        .map(|t| t.id.clone())
        .collect()
}

/// Video frames camera `id` is delayed at the mixer, as set (`InputConfig::mixer`).
fn mixer_frames(inputs: &[crate::inputs::InputConfig], id: &str) -> u32 {
    inputs
        .iter()
        .find(|i| i.id == id)
        .and_then(|i| i.mixer)
        .unwrap_or(0)
}

/// Video frames the live source keyed under the graphics (`background`)
/// is delayed: as at the mixer for the tracked camera whose picture it is,
/// else as the project's camera.
fn keyed_frames(
    inputs: &[crate::inputs::InputConfig],
    background: Option<&str>,
    project: Option<&cg_core::Project>,
) -> u32 {
    let tracked = || {
        inputs
            .iter()
            .filter(|i| i.kind == crate::inputs::InputKind::Tracking)
    };
    if let Some(c) =
        background.and_then(|b| tracked().find(|i| !i.image.is_empty() && i.image == b))
    {
        return c.mixer.unwrap_or(0);
    }
    project
        .map(crate::cameras::of_project)
        .unwrap_or_default()
        .iter()
        .map(|c| mixer_frames(inputs, c))
        .max()
        .unwrap_or(0)
}

/// A tick of the clock: when its frame is shown, how late it came, how
/// many frames were skipped to catch up.
struct Tick {
    at: SystemTime,
    late: Duration,
    skipped: u64,
}

/// TAI − UTC (37 s since 2017).
const TAI_OFFSET: u32 = 37;

/// SMPTE ST 2059-1 alignment: frame k starts k frame periods after the PTP
/// epoch (1970-01-01 TAI), so every device locked to the same grandmaster
/// shows its frames at the same instants. Steady-clock instants are mapped
/// to TAI again every second (phc2sys slews the system clock, and may step it).
struct Grid {
    num: u128,
    den: u128,
    /// TAI − UTC.
    tai: Duration,
    period: Duration,
    anchor: Instant,
    anchor_tai: Duration,
    /// The next frame.
    k: u64,
}

const NS: u128 = 1_000_000_000;

impl Grid {
    fn new(rate: cg_core::FrameRate, tai_offset: u32) -> Self {
        let mut g = Grid {
            num: rate.num.max(1) as u128,
            den: rate.den.max(1) as u128,
            tai: Duration::from_secs(tai_offset.into()),
            period: rate.frame_duration(),
            anchor: Instant::now(),
            anchor_tai: Duration::ZERO,
            k: 0,
        };
        g.reanchor();
        g.k = g.index_at(g.anchor_tai) + 1;
        g
    }

    fn reanchor(&mut self) {
        self.anchor = Instant::now();
        let utc = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap_or_default();
        self.anchor_tai = utc + self.tai;
    }

    fn now_tai(&self) -> Duration {
        self.anchor_tai + self.anchor.elapsed()
    }

    /// TAI time frame k starts.
    fn time_of(&self, k: u64) -> Duration {
        let ns = k as u128 * self.den * NS / self.num;
        Duration::new((ns / NS) as u64, (ns % NS) as u32)
    }

    /// The frame showing at TAI time t.
    fn index_at(&self, t: Duration) -> u64 {
        (t.as_nanos() * self.num / (self.den * NS)) as u64
    }

    /// When frame k starts, on the steady clock.
    fn due(&self, k: u64) -> Instant {
        let t = self.time_of(k);
        if t >= self.anchor_tai {
            self.anchor + (t - self.anchor_tai)
        } else {
            self.anchor
                .checked_sub(self.anchor_tai - t)
                .unwrap_or(self.anchor)
        }
    }

    fn next(&mut self) -> Tick {
        if self.anchor.elapsed() >= Duration::from_secs(1) {
            self.reanchor();
        }
        // The system clock went back: start again from the frame of now.
        if self.due(self.k) > Instant::now() + self.period * 2 {
            self.k = self.index_at(self.now_tai()) + 1;
        }
        let due = self.due(self.k);
        wait_until(due);
        let late = Instant::now().saturating_duration_since(due);
        let mut skipped = 0;
        if late > self.period * 2 {
            let now = self.index_at(self.now_tai());
            skipped = now.saturating_sub(self.k);
            self.k = now;
        }
        let at = SystemTime::UNIX_EPOCH + self.time_of(self.k).saturating_sub(self.tai);
        self.k += 1;
        Tick { at, late, skipped }
    }
}

/// Writes a step the engine took by itself to the as-run log.
fn log_auto(
    state: &Shared,
    ch: &ChannelRt,
    p: &Project,
    action: &str,
    layer: u32,
    template_id: &str,
    rundown_id: Option<&str>,
) {
    let label = rundown_id
        .and_then(|id| p.rundown.iter().find(|r| r.id == id))
        .map(|r| r.name.clone())
        .or_else(|| p.template(template_id).map(|t| t.name.clone()))
        .unwrap_or_default();
    let zone = p
        .zones
        .iter()
        .find(|z| z.layer == layer)
        .map(|z| z.id.clone())
        .unwrap_or_default();
    crate::asrun::record(
        state,
        crate::asrun::Entry {
            at: crate::state::now_ms(),
            channel_id: ch.config.load().id.clone(),
            channel_name: ch.config.load().name.clone(),
            project_id: p.id.clone(),
            project_name: p.name.clone(),
            action: action.into(),
            label,
            zone,
            actor: crate::antenna::Actor::auto(match action {
                "auto-next" => "auto next",
                _ => "marker",
            }),
            values: Default::default(),
            detail: String::new(),
        },
    );
}

/// What the clock moves on without the channel's state, while the API holds
/// it (a command, a status read): the clock never waits for it.
#[derive(Default)]
pub(crate) struct Behind {
    /// Frames the state is behind the clock.
    frames: f64,
    /// The state at its last tick.
    last: Option<ChannelState>,
}

/// One tick of the channel: timelines, automatic steps, clients told.
pub(crate) async fn advance(
    state: &Shared,
    ch: &ChannelRt,
    saved_at: &mut Instant,
    behind: &mut Behind,
) -> (Option<Arc<Project>>, ChannelState) {
    let channel_fps = ch.config.load().frame_rate.as_f64().max(1.0);
    // Without waiting on the library (a project being saved).
    let project = ch.loaded.get();
    let pid = project.as_ref().map(|p| p.id.clone());
    // Timelines are authored in project frames: re-time them for the
    // channel rate (a 25p project plays at the right speed on 50p).
    let step = project
        .as_ref()
        .map(|p| p.frame_rate.as_f64() / channel_fps)
        .unwrap_or(1.0);
    let sim = crate::sim::is_sim(&ch.config.load().id);
    if !sim {
        crate::sound::loaded_on(state, &ch.config.load().id, project.as_ref());
    }
    let (changed, snapshot) = {
        let mut st = match (ch.state.try_write(), &behind.last) {
            (Ok(st), _) => st,
            // Held elsewhere: the picture is the last state moved on by the
            // frames since; the state catches up at the next tick it is free.
            (Err(_), Some(last)) => {
                behind.frames += step;
                let mut shown = last.clone();
                shown.tick(behind.frames);
                return (project, shown);
            }
            (Err(_), None) => ch.state.write().await,
        };
        let mut changed = st.tick(step + std::mem::take(&mut behind.frames));
        if let Some(p) = &project {
            let before: Vec<_> = st
                .layers
                .iter()
                .map(|(l, it)| {
                    (
                        *l,
                        it.phase,
                        it.frame,
                        it.template_id.clone(),
                        it.rundown_id.clone(),
                    )
                })
                .collect();
            if st.auto_resume(p) {
                changed = true;
                // What the engine did by itself, in the as-run log.
                for (layer, phase, frame, template_id, rundown_id) in &before {
                    let now = st.layers.get(layer);
                    let action = match (phase, now.map(|it| it.phase)) {
                        (Phase::Holding, None | Some(Phase::Out | Phase::OutHold)) => "auto-out",
                        (Phase::Holding, Some(Phase::Playing))
                        | (Phase::OutHold, Some(Phase::Out)) => "auto-continue",
                        (Phase::OutHold, None) => "auto-continue",
                        _ => continue,
                    };
                    if now.is_some_and(|it| {
                        it.template_id != *template_id || it.frame < *frame - 1e-6
                    }) {
                        continue;
                    }
                    log_auto(
                        state,
                        ch,
                        p,
                        action,
                        *layer,
                        template_id,
                        rundown_id.as_deref(),
                    );
                }
            }
            // Auto next between the graphics of a playlist.
            if let Some(taken) = st.auto_next_taken(p) {
                for id in &taken {
                    if let Some((layer, it)) = st
                        .layers
                        .iter()
                        .find(|(_, it)| it.rundown_id.as_deref() == Some(id))
                    {
                        log_auto(state, ch, p, "auto-next", *layer, &it.template_id, Some(id));
                    }
                }
                let store = state.data.store();
                crate::state::bind_state(p, &mut st, &store, None, None, false);
                // Items reading their sources "on take" read them now.
                for id in &taken {
                    crate::state::bind_state(p, &mut st, &store, None, Some(id), false);
                }
                changed = true;
            }
            // Countdowns at zero firing their trigger.
            for name in st.zero_triggers(p, "") {
                crate::asrun::record(
                    state,
                    crate::asrun::Entry {
                        at: crate::state::now_ms(),
                        channel_id: ch.config.load().id.clone(),
                        channel_name: ch.config.load().name.clone(),
                        project_id: p.id.clone(),
                        project_name: p.name.clone(),
                        action: "trigger".into(),
                        label: name.clone(),
                        zone: String::new(),
                        actor: crate::antenna::Actor::auto("countdown"),
                        values: Default::default(),
                        detail: String::new(),
                    },
                );
                let _ = st.apply(p, cg_core::playout::Command::Trigger { name });
                changed = true;
            }
            // Pauses and on-air points waiting for an event that happened.
            let fired = {
                let mut fired = st.event_resumes(p, "");
                // The project's Logic, and the playlists a Logic resumes or stops (on their outputs).
                let buses = |pl: &str| crate::state::list_buses(&ch.config.load(), p, pl);
                fired.extend(st.run_project(p, &buses));
                fired
            };
            // Sounds the Logics asked for.
            let sounds = std::mem::take(&mut st.sounds.0);
            if !sim {
                crate::sound::run(state, &ch.config.load().id, p, sounds);
            }
            // Graphics a Logic took: their data read as for a take (data sets, sources;
            // the rows read « on take » read now).
            if !fired.is_empty() {
                let taken = std::mem::take(&mut st.run.0.taken);
                let store = state.data.store();
                crate::state::bind_state(p, &mut st, &store, None, None, false);
                for id in &taken {
                    crate::state::bind_state(p, &mut st, &store, None, Some(id), false);
                }
            }
            for name in fired {
                crate::asrun::record(
                    state,
                    crate::asrun::Entry {
                        at: crate::state::now_ms(),
                        channel_id: ch.config.load().id.clone(),
                        channel_name: ch.config.load().name.clone(),
                        project_id: p.id.clone(),
                        project_name: p.name.clone(),
                        action: "event".into(),
                        label: name,
                        zone: String::new(),
                        actor: crate::antenna::Actor::auto("event"),
                        values: Default::default(),
                        detail: String::new(),
                    },
                );
                changed = true;
            }
            // Rows going on by themselves, values set by hand for a time:
            // the data is read again for them.
            let rows = st.auto_rows(p);
            let freed = st.expire_manual(crate::state::now_ms().max(0) as u64);
            if rows || freed {
                crate::state::bind_state(p, &mut st, &state.data.store(), None, None, false);
                changed = true;
            }
        }
        (changed, st.clone())
    };
    behind.last = Some(snapshot.clone());
    if changed {
        // The state just made, without locking it again.
        state.publish_channel(ch, snapshot.clone());
    }
    // What is on air, on disk at most once a second (a restart puts it back).
    if !sim
        && saved_at.elapsed() >= Duration::from_secs(1)
        && ch.dirty.swap(false, Ordering::Relaxed)
    {
        *saved_at = Instant::now();
        let (dir, id, snap) = (
            state.data_dir.clone(),
            ch.config.load().id.clone(),
            snapshot.clone(),
        );
        tokio::task::spawn_blocking(move || crate::state::save_on_air(&dir, &id, pid, snap));
    }
    (project, snapshot)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The delay of a camera at the mixer, as set; none without one.
    #[test]
    fn the_keyed_picture_is_delayed_as_at_the_mixer() {
        let inputs: Vec<crate::inputs::InputConfig> = vec![serde_json::from_value(
            serde_json::json!({"id": "fr7", "name": "FR7", "kind": "tracking", "mixer": 5}),
        )
        .unwrap()];
        assert_eq!(mixer_frames(&inputs, "fr7"), 5);
        assert_eq!(mixer_frames(&inputs, "am7"), 0);
    }

    /// The fields of a picture keyed over a live source are never filtered.
    #[test]
    fn a_keyed_picture_keeps_its_fields_apart() {
        let mut cfg: ChannelConfig = serde_json::from_str(
            r#"{"id":"c","name":"C","width":1920,"height":1080,"frameRate":{"num":50,"den":1},"interlaced":true,
            "renditions":[{"id":"clean","name":"Clean","width":1920,"height":1080}]}"#,
        )
        .unwrap();
        assert!(field_filter(&cfg, "main"));
        cfg.background = Some("cam".into());
        cfg.graphics_only = vec!["clean".into()];
        assert!(!field_filter(&cfg, "main") && field_filter(&cfg, "clean"));
        cfg.field_filter = false;
        assert!(!field_filter(&cfg, "clean"));
        cfg.field_filter = true;
        cfg.interlaced = false;
        assert!(!field_filter(&cfg, "clean"));
    }

    #[test]
    fn the_picture_keyed_is_delayed_as_its_camera() {
        let mut p = cg_core::sample::demo_project();
        p.templates[0].track.camera = Some("cam".into());
        p.templates[0].track.tracking = true;
        // The picture keyed: the delay of the camera it is the picture of, else the most of the project's.
        let inputs: Vec<crate::inputs::InputConfig> = vec![
            serde_json::from_value(serde_json::json!({"id": "cam", "name": "Cam", "kind": "tracking", "mixer": 4, "image": "sdi-1"})).unwrap(),
            serde_json::from_value(serde_json::json!({"id": "cam2", "name": "Cam 2", "kind": "tracking", "mixer": 6})).unwrap(),
        ];
        assert_eq!(keyed_frames(&inputs, Some("sdi-1"), None), 4);
        assert_eq!(keyed_frames(&inputs, Some("sdi-9"), Some(&p)), 4);
        p.templates[0].track.camera = Some("cam2".into());
        assert_eq!(keyed_frames(&inputs, None, Some(&p)), 6);
        assert_eq!(keyed_frames(&inputs, Some("sdi-1"), Some(&p)), 4);
        assert_eq!(keyed_frames(&inputs, None, None), 0);
    }

    struct Slow(Arc<Mutex<Vec<u64>>>);

    impl OutputSink for Slow {
        fn name(&self) -> &str {
            "slow"
        }
        fn push(&mut self, f: &Arc<Frame>, _: SystemTime) -> Result<(), OutputError> {
            std::thread::sleep(Duration::from_millis(30));
            lock(&self.0).push(f.width as u64);
            Ok(())
        }
    }

    /// A slow output gets the frames in turn, the latest few, and never
    /// holds back the sender.
    #[test]
    fn a_slow_output_takes_the_latest_frames_in_turn() {
        let got = Arc::new(Mutex::new(Vec::new()));
        let perf = crate::perf::Perf::default();
        let pic = perf.picture("c", "main", Duration::from_millis(20));
        let stats = pic.output("o");
        let o = OutputThread::start(
            Opened {
                id: "o".into(),
                key: String::new(),
                sink: Box::new(Slow(got.clone())),
            },
            stats,
            Arc::new(OutputStatus::default()),
            "c".into(),
        );
        // Sending never waits for the slow sink (the sleeps between are not counted).
        let mut sending = Duration::ZERO;
        for w in 1..=10 {
            let t = Instant::now();
            o.send(Arc::new(Frame::blank(w, 1)), SystemTime::now());
            sending += t.elapsed();
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(sending < Duration::from_millis(100), "{sending:?}");
        o.close();
        let got = lock(&got).clone();
        // The first, then in turn those still waiting each time it was free
        // (the oldest gone beyond `QUEUED`); the last ones always.
        assert_eq!(got.first(), Some(&1));
        let last: Vec<u64> = (11 - QUEUED as u64..=10).collect();
        assert_eq!(&got[got.len() - QUEUED..], &last[..]);
        assert!(got.len() < 10 && got.windows(2).all(|w| w[0] < w[1]));
    }

    /// The line as the clock runs it, without render threads: `ready(seq)`
    /// says at which tick a frame asked for at tick `asked` is rendered.
    /// What went out: (frame, grain) in turn; the state steps at each tick.
    fn run_line(
        ticks: u64,
        ahead: u64,
        moving: u64,
        still: impl Fn(u64) -> bool,
        ready: impl Fn(u64, u64) -> u64,
    ) -> (Vec<(u64, u64)>, Vec<u64>, Line) {
        let mut line = Line::default();
        let mut ready_at = std::collections::BTreeMap::new();
        let (mut out, mut steps) = (Vec::new(), Vec::new());
        for n in 1..=ticks {
            while line.waiting() > 0 && line.free_grain(n).is_some() && ready_at[&line.first] <= n {
                let (seq, grain, _) = line.send(n).unwrap();
                out.push((seq, grain));
            }
            let quiet = (line.first..line.next).all(|k| still(k) && ready_at[&k] <= n);
            if quiet {
                for _ in 0..line.give_back(ahead) {
                    line.drop_first(n);
                }
            }
            let depth = line.depth(quiet, false, ahead, moving);
            while line.room(depth) {
                let (seq, _) = line.ask(n);
                ready_at.insert(seq, ready(seq, n));
            }
            steps.push(line.next);
        }
        (out, steps, line)
    }

    /// On time, the frames go out one a tick, each `depth` ticks after it
    /// was asked for, and the line stays `depth` deep.
    #[test]
    fn the_line_keeps_its_depth() {
        let (out, steps, line) = run_line(50, 2, 5, |_| false, |_, asked| asked + 1);
        // One frame a grain, in turn, from the first tick a frame was ready.
        assert!(
            out.windows(2)
                .all(|w| w[1].0 == w[0].0 + 1 && w[1].1 == w[0].1 + 1),
            "{out:?}"
        );
        assert_eq!(line.waiting(), 5);
        assert_eq!(line.debt, 0);
        // One step of the state a tick once the line is full.
        assert!(
            steps.windows(2).skip(1).all(|w| w[1] == w[0] + 1),
            "{steps:?}"
        );
        // Asked for at tick n, out at n + 5 (frame 20 was asked at tick 17:
        // the first five at tick 1, then one a tick).
        assert!(out.contains(&(20, 22)), "{out:?}");
    }

    /// A frame that takes as long as the line is deep empties it and no
    /// more: no grain is missed, no frame passed.
    #[test]
    fn a_long_frame_empties_the_line_without_a_miss() {
        // Frame 30 takes 5 ticks (100 ms at 50 frames a second), the others one.
        let (out, _, line) = run_line(
            80,
            2,
            5,
            |_| false,
            |seq, asked| asked + if seq == 30 { 5 } else { 1 },
        );
        assert!(
            out.windows(2)
                .all(|w| w[1].0 == w[0].0 + 1 && w[1].1 == w[0].1 + 1),
            "{out:?}"
        );
        assert_eq!(line.debt, 0);
        // Seven ticks: its own grain still, written late (`LATE`).
        let (out, _, line) = run_line(
            80,
            2,
            5,
            |_| false,
            |seq, asked| asked + if seq == 30 { 7 } else { 1 },
        );
        assert!(
            out.windows(2)
                .all(|w| w[1].0 == w[0].0 + 1 && w[1].1 == w[0].1 + 1),
            "{out:?}"
        );
        assert_eq!(line.debt, 0);
    }

    /// A frame later than that slips: its grains are left to the previous
    /// picture, then every frame goes out in turn, one a grain — what
    /// moves never steps twice at once — and the line fills up again.
    #[test]
    fn a_late_frame_slips_and_none_is_passed() {
        let (out, steps, line) = run_line(
            100,
            2,
            5,
            |_| false,
            |seq, asked| asked + if seq == 30 { 10 } else { 1 },
        );
        // Every frame, in turn.
        assert!(out.windows(2).all(|w| w[1].0 == w[0].0 + 1), "{out:?}");
        // One a grain, but for the three grains frame 30 left empty.
        let gaps: Vec<(u64, u64)> = out
            .windows(2)
            .filter(|w| w[1].1 != w[0].1 + 1)
            .map(|w| (w[1].0, w[1].1 - w[0].1 - 1))
            .collect();
        assert_eq!(gaps, vec![(30, 3)]);
        assert_eq!(line.debt, 3);
        // The state waited for the picture (no step while the line was
        // full), then caught up: the line is as deep as before.
        assert!(steps.windows(2).any(|w| w[1] == w[0]));
        assert_eq!(line.waiting(), 5);
    }

    /// Rendering that cannot keep up (two periods a frame on one thread)
    /// plays slower, evenly: every frame in turn, none passed.
    #[test]
    fn rendering_too_slow_plays_every_frame() {
        let free = std::cell::Cell::new(0u64);
        let (out, _, _) = run_line(
            200,
            2,
            5,
            |_| false,
            |_, asked| {
                let done = free.get().max(asked) + 2;
                free.set(done);
                done
            },
        );
        assert!(
            out.windows(2)
                .all(|w| w[1].0 == w[0].0 + 1 && w[1].1 > w[0].1),
            "{out:?}"
        );
        assert!(out.len() >= 90, "{}", out.len());
    }

    /// While nothing moves the line is `ahead` deep (a command is on air
    /// as soon as before); it grows when something starts, and shrinks
    /// when it stops without the state losing a step. A slip is given back
    /// then.
    #[test]
    fn the_line_is_short_while_nothing_moves() {
        // Frames 40 to 99 move.
        let moves = |k: u64| (40..100).contains(&k);
        let (out, steps, line) = run_line(200, 2, 5, |k| !moves(k), |_, asked| asked + 1);
        assert!(
            out.windows(2)
                .all(|w| w[1].0 == w[0].0 + 1 && w[1].1 == w[0].1 + 1),
            "{out:?}"
        );
        assert_eq!(line.waiting(), 2);
        // The state made as many steps as the clock ticks, the frames ahead aside.
        assert_eq!(*steps.last().unwrap(), 200 + 2 - 1);
        // Still: asked at n, out at n + 2.
        assert!(out.contains(&(10, 12)), "{out:?}");
        // The first frame that moves goes out two ticks after it was asked
        // for too (a take is not delayed), the line growing behind it.
        assert!(out.contains(&(40, 42)), "{out:?}");
        // With a slip (frame 60, twelve ticks): given back once still.
        let (out, steps, line) = run_line(
            200,
            2,
            5,
            |k| !moves(k),
            |seq, asked| asked + if seq == 60 { 12 } else { 1 },
        );
        assert!(out.windows(2).all(|w| w[1].1 > w[0].1), "{out:?}");
        assert_eq!(line.debt, 0);
        assert_eq!(*steps.last().unwrap(), 200 + 2 - 1);
        // Only frames that did not move were dropped.
        let sent: std::collections::BTreeSet<u64> = out.iter().map(|o| o.0).collect();
        assert!((40..100).all(|k| sent.contains(&k)));
    }

    #[test]
    fn the_line_is_a_tenth_of_a_second() {
        let q = |num, den| queue_frames(cg_core::FrameRate::new(num, den).frame_duration());
        assert_eq!((q(50, 1), q(60000, 1001), q(60, 1)), (5, 6, 6));
        assert_eq!((q(25, 1), q(30000, 1001), q(24, 1)), (3, 3, 3));
        // Following a camera: never deeper than `render_ahead`.
        let line = Line::default();
        assert_eq!(line.depth(false, true, 2, 5), 2);
        assert_eq!(line.depth(false, false, 2, 5), 5);
        assert_eq!(line.depth(true, false, 2, 5), 2);
        assert_eq!(line.depth(false, false, 4, 3), 4);
    }

    /// The frames of the line go to the outputs in turn, each at the
    /// instant of its own grain; one rendered late goes out late in its
    /// grain, one later still leaves grains to the output (the previous
    /// picture) and the next ones follow, none passed.
    #[test]
    fn frames_go_out_in_turn_at_the_instant_of_their_grain() {
        let got = Arc::new(Mutex::new(Vec::new()));
        struct Record(Arc<Mutex<Vec<(u64, SystemTime)>>>);
        impl OutputSink for Record {
            fn name(&self) -> &str {
                "rec"
            }
            fn push(&mut self, f: &Arc<Frame>, at: SystemTime) -> Result<(), OutputError> {
                lock(&self.0).push((f.width as u64, at));
                Ok(())
            }
        }
        let perf = crate::perf::Perf::default();
        let period = Duration::from_millis(20);
        let stats = perf.picture("c", "main", period);
        let out = OutputThread::start(
            Opened {
                id: "o".into(),
                key: String::new(),
                sink: Box::new(Record(got.clone())),
            },
            stats.output("o"),
            Arc::new(OutputStatus::default()),
            "c".into(),
        );
        let (jobs, _rx) = mpsc::sync_channel(16);
        let mut pics = vec![Picture {
            id: "main".into(),
            channel: "c".into(),
            settings: Default::default(),
            jobs,
            done: Default::default(),
            ahead: 2,
            asked: Default::default(),
            sent: None,
            stats,
            outputs: vec![out],
            mixer: None,
            renders: Vec::new(),
            watches: Vec::new(),
            bus: 0,
        }];
        let base = SystemTime::UNIX_EPOCH + Duration::from_secs(1_800_000_000);
        let at = |tick: u64| base + Duration::from_millis(20 * tick);
        let frame = |t: u64| Arc::new(Frame::blank(t as u32, 1));
        // Frames 1 to 8 asked for at tick 1 (numbered from 0 by the line:
        // drawn `seq + 1` wide). Rendered: 1 and 2 on time; 3 one tick
        // late; 4 five ticks late; the others at once.
        let mut line = Line::default();
        for _ in 0..8 {
            let (seq, _) = line.ask(1);
            pics[0].request((seq, None, ChannelState::default(), 0.0));
        }
        let ready: [(u64, &[u64]); 5] = [
            (2, &[1, 2]),
            (5, &[3]),
            (6, &[5, 6, 7, 8]),
            (11, &[4]),
            (12, &[]),
        ];
        for tick in 2..=16 {
            for (t, frames) in ready {
                if t == tick {
                    for f in frames {
                        lock(&pics[0].done).insert(f - 1, frame(*f));
                    }
                }
            }
            dispatch(&mut line, &mut pics, tick, at(tick), period);
            // A tick apart (the output's thread keeps up).
            std::thread::sleep(Duration::from_millis(5));
        }
        for p in pics {
            p.close();
        }
        let got = lock(&got).clone();
        let grains: Vec<(u64, u64)> = got
            .iter()
            .map(|(n, t)| (*n, t.duration_since(base).unwrap().as_millis() as u64 / 20))
            .collect();
        // 1 and 2 at their ticks; 3 in its grain (4), written at tick 5;
        // 4, ready at tick 11, in the oldest grain still writable (9: the
        // grains 5 to 8 kept the picture of 3), then 5 to 8 a grain each.
        assert_eq!(
            grains,
            vec![
                (1, 2),
                (2, 3),
                (3, 4),
                (4, 9),
                (5, 10),
                (6, 11),
                (7, 12),
                (8, 13)
            ]
        );
        assert_eq!(line.debt, 4);
        assert_eq!(perf.counts("c").slipped, 4);
    }

    /// The clock, the line and real render threads together: a graphic
    /// taken on a running channel goes out a frame a grain, in turn, each
    /// at the instant of its grain; the grains missed (a busy test
    /// machine) are counted as slips, and no frame is lost for them.
    #[tokio::test(flavor = "multi_thread")]
    async fn the_engine_sends_a_frame_a_grain() {
        struct Record(Arc<Mutex<Vec<(usize, SystemTime)>>>);
        impl OutputSink for Record {
            fn name(&self) -> &str {
                "rec"
            }
            fn push(&mut self, f: &Arc<Frame>, at: SystemTime) -> Result<(), OutputError> {
                lock(&self.0).push((Arc::as_ptr(f) as usize, at));
                Ok(())
            }
        }
        let dir = std::env::temp_dir().join(format!("engine-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();
        let s = crate::state::test_state(&dir, |c| {
            // Small: the test build renders slowly.
            c.channels[0].width = 320;
            c.channels[0].height = 180;
            c.channels[0].frame_rate = cg_core::FrameRate::new(50, 1);
        });
        let id = s.channels.keys().next().unwrap().clone();
        let ch = s.channel(&id).unwrap().clone();
        let pid = s.summaries().await[0].id.clone();
        s.load_project(&id, Some(pid)).await.unwrap();
        let cfg = ch.config.load_full();
        let got = Arc::new(Mutex::new(Vec::new()));
        let opened = vec![Opened {
            id: "o".into(),
            key: String::new(),
            sink: Box::new(Record(got.clone())),
        }];
        let pictures = vec![build_picture(&s, &cfg, "main", &cfg.outputs, opened)];
        let stop = Arc::new(AtomicBool::new(false));
        let clock_thread = std::thread::spawn({
            let (s, ch, stop, rt) = (
                s.clone(),
                ch.clone(),
                stop.clone(),
                tokio::runtime::Handle::current(),
            );
            move || {
                let stats = s.perf.clock(&ch.config.load().id);
                clock(&rt, &s, &ch, pictures, &stop, &stats)
            }
        });
        // Nothing on air, then a graphic taken (its animation runs).
        tokio::time::sleep(Duration::from_millis(400)).await;
        let still = lock(&got).len();
        ch.state
            .write()
            .await
            .apply(
                &ch.loaded.get().unwrap(),
                cg_core::Command::take("lower-third", "lower-third"),
            )
            .ok();
        tokio::time::sleep(Duration::from_millis(900)).await;
        stop.store(true, Ordering::Relaxed);
        clock_thread.join().unwrap();
        let got = lock(&got).clone();
        let period = Duration::from_millis(20);
        // Each at the instant of a grain, later than the one before.
        let grains: Vec<u128> = got
            .iter()
            .map(|(_, t)| {
                t.duration_since(SystemTime::UNIX_EPOCH).unwrap().as_nanos() + 37_000_000_000
            })
            .inspect(|ns| assert_eq!(ns % period.as_nanos(), 0))
            .map(|ns| ns / period.as_nanos())
            .collect();
        assert!(grains.windows(2).all(|w| w[1] > w[0]), "{grains:?}");
        assert!(
            still >= 5 && got.len() >= still + 10,
            "{still} then {}",
            got.len()
        );
        // The grains left empty are the slips counted, nothing else.
        let empty: u128 = grains.windows(2).map(|w| w[1] - w[0] - 1).sum();
        let counts = s.perf.counts(&id);
        assert_eq!(empty as u64, counts.slipped, "{grains:?}");
        assert_eq!(counts.passed, 0);
        // Still, the same picture again and again (once the first frames,
        // drawn by the render threads at the same time, are out); taken, new ones.
        let pictures = |r: std::ops::Range<usize>| {
            got[r]
                .iter()
                .map(|g| g.0)
                .collect::<std::collections::BTreeSet<_>>()
                .len()
        };
        assert_eq!(pictures(still - 3..still), 1);
        assert!(pictures(0..still) <= 4);
        assert!(pictures(still..got.len()) > 5);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The test pattern over a channel's frames: on the output, the number
    /// goes up by one at each frame — every frame once, in turn — and the
    /// bar moves by the same step each time, whatever the test machine
    /// makes of the pace (a grain missed is a slip, counted: the number
    /// holds, it never jumps).
    #[tokio::test(flavor = "multi_thread")]
    async fn the_test_pattern_counts_every_frame() {
        struct Record(Arc<Mutex<Vec<(u64, u32, SystemTime)>>>);
        impl OutputSink for Record {
            fn name(&self) -> &str {
                "rec"
            }
            fn push(&mut self, f: &Arc<Frame>, at: SystemTime) -> Result<(), OutputError> {
                let l = cg_render::pattern::Layout::of(f.width, f.height);
                // Patterned frames only: the band is opaque.
                if f.data[3] == 255 {
                    let y = l.bar_y[0] + l.bar_h / 2;
                    let x = (0..f.width)
                        .find(|x| f.data[((y * f.width + x) * 4) as usize] > 200)
                        .unwrap_or(u32::MAX);
                    lock(&self.0).push((cg_render::pattern::read_number(f), x, at));
                }
                Ok(())
            }
        }
        let dir =
            std::env::temp_dir().join(format!("engine-pattern-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();
        let s = crate::state::test_state(&dir, |c| {
            c.channels[0].width = 480;
            c.channels[0].height = 270;
            c.channels[0].frame_rate = cg_core::FrameRate::new(50, 1);
        });
        let id = s.channels.keys().next().unwrap().clone();
        let ch = s.channel(&id).unwrap().clone();
        let pid = s.summaries().await[0].id.clone();
        s.load_project(&id, Some(pid)).await.unwrap();
        let cfg = ch.config.load_full();
        let got = Arc::new(Mutex::new(Vec::new()));
        let opened = vec![Opened {
            id: "o".into(),
            key: String::new(),
            sink: Box::new(Record(got.clone())),
        }];
        let pictures = vec![build_picture(&s, &cfg, "main", &cfg.outputs, opened)];
        assert!(s.perf.set_test(&id, true));
        let stop = Arc::new(AtomicBool::new(false));
        let clock_thread = std::thread::spawn({
            let (s, ch, stop, rt) = (
                s.clone(),
                ch.clone(),
                stop.clone(),
                tokio::runtime::Handle::current(),
            );
            move || {
                let stats = s.perf.clock(&ch.config.load().id);
                clock(&rt, &s, &ch, pictures, &stop, &stats)
            }
        });
        // A ticker and a graphic taken under it meanwhile.
        ch.state
            .write()
            .await
            .apply(
                &ch.loaded.get().unwrap(),
                cg_core::Command::take("ticker", "ticker"),
            )
            .ok();
        tokio::time::sleep(Duration::from_millis(500)).await;
        ch.state
            .write()
            .await
            .apply(
                &ch.loaded.get().unwrap(),
                cg_core::Command::take("lower-third", "lower-third"),
            )
            .ok();
        tokio::time::sleep(Duration::from_millis(700)).await;
        stop.store(true, Ordering::Relaxed);
        clock_thread.join().unwrap();
        let got = lock(&got).clone();
        assert!(got.len() > 20, "{} frames", got.len());
        // Every frame once, in turn.
        let numbers: Vec<u64> = got.iter().map(|g| g.0).collect();
        assert!(numbers.windows(2).all(|w| w[1] == w[0] + 1), "{numbers:?}");
        // The bar a step further each frame (round the picture).
        let step = cg_render::pattern::Layout::of(480, 270).step[0] as u32;
        assert!(
            got.windows(2).all(|w| w[1].1 == (w[0].1 + step) % 480),
            "{:?}",
            got.iter().map(|g| g.1).collect::<Vec<_>>()
        );
        // Each in a grain of its own, later than the one before; the
        // grains missed are the slips counted.
        let grains: Vec<u128> = got
            .iter()
            .map(|g| {
                (g.2.duration_since(SystemTime::UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
                    + 37_000_000_000)
                    / 20_000_000
            })
            .collect();
        assert!(grains.windows(2).all(|w| w[1] > w[0]), "{grains:?}");
        let empty: u128 = grains.windows(2).map(|w| w[1] - w[0] - 1).sum();
        let counts = s.perf.counts(&id);
        assert!(
            empty as u64 <= counts.slipped,
            "{empty} grains missed, {} slips counted",
            counts.slipped
        );
        assert!(counts.test_pattern && counts.render_hist.iter().sum::<u64>() >= got.len() as u64);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_clock_waits_precisely() {
        // Measured against a plain sleep to the same deadline, taken in turn:
        // a loaded test machine (a shared CI runner) delays both alike, so
        // this checks the wait itself, not how busy the machine is.
        let late = |wait: &dyn Fn(Instant)| {
            let due = Instant::now() + Duration::from_millis(5);
            wait(due);
            Instant::now() - due
        };
        let pairs: Vec<(Duration, Duration)> = (0..40)
            .map(|_| {
                (
                    late(&|d| wait_until(d)),
                    late(&|d| std::thread::sleep(d.saturating_duration_since(Instant::now()))),
                )
            })
            .collect();
        // Pair by pair, ours is not the later one as a rule: a wait that is
        // late every time (a whole time slice) loses nearly every pair, while
        // the noise of a busy runner falls on both sides alike.
        let lost = pairs
            .iter()
            .filter(|(ours, plain)| *ours > *plain + Duration::from_micros(500))
            .count();
        assert!(
            lost <= 30,
            "{lost} of 40 later than a plain sleep: {pairs:?}"
        );
    }

    #[test]
    fn the_ptp_grid_counts_frames_from_the_epoch() {
        let g = Grid::new(cg_core::FrameRate::new(60000, 1001), 37);
        // Frame k of 59.94 starts at k × 1001/60000 s.
        assert_eq!(g.time_of(60), Duration::from_nanos(1_001_000_000));
        assert_eq!(g.index_at(Duration::from_nanos(1_001_000_000)), 60);
        assert_eq!(g.index_at(Duration::from_nanos(1_000_999_999)), 59);
        // Today's frame numbers do not overflow.
        let now = Duration::from_secs(1_800_000_000);
        let k = g.index_at(now);
        assert!(g.time_of(k) <= now && now < g.time_of(k + 1));
    }

    #[test]
    fn ptp_ticks_fall_on_the_grid() {
        let mut g = Grid::new(cg_core::FrameRate::new(50, 1), 37);
        let tai = Duration::from_secs(37);
        let mut last = None;
        for _ in 0..5 {
            let t = g.next();
            let since = t.at.duration_since(SystemTime::UNIX_EPOCH).unwrap() + tai;
            // Whole multiples of 20 ms in TAI.
            assert_eq!(since.as_nanos() % 20_000_000, 0, "{since:?}");
            if let Some(l) = last {
                assert!(t.at > l);
            }
            last = Some(t.at);
            // Shown when the system clock says so (give or take a busy machine).
            let off = SystemTime::now()
                .duration_since(t.at)
                .unwrap_or_else(|e| e.duration());
            assert!(off < Duration::from_millis(40), "{off:?}");
        }
    }
}
