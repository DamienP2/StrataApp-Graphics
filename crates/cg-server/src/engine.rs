//! Playout: one clock thread per channel ticks at the channel frame rate,
//! advances the timelines, notifies clients and feeds the channel's outputs.
//!
//! Smoothness comes from three things:
//! - the clock aims at absolute deadlines (start + n × period), sleeping most
//!   of the way and spinning the last fraction of a millisecond, so it
//!   neither drifts nor bunches frames up;
//! - each picture is rendered ticks ahead of when it is sent, and each frame
//!   goes out at its own instant (its grain in MXL): one rendered late is
//!   waited for a little and written late rather than replaced by the next,
//!   so what moves keeps an even pace; one that never comes leaves its
//!   instant to the output (the previous picture again);
//! - each output sends from its own thread, the frames in turn (a few kept
//!   while it is behind, each written at its own instant, late rather than
//!   lost): a slow one holds back neither the renderer nor the other
//!   outputs. Frames are shared, never copied.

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
    Flows::of(&format!(
        "{}/{channel}/{picture}",
        crate::core::app_id()
    ))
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
            mixer,
        ),
        None => Err(OutputError::Message(
            "MXL is not available on this server".into(),
        )),
    };
    match opened {
        Ok(sink) => {
            for o in &outputs.core {
                status.set(&cfg.id, &o.id, o.enabled, if o.enabled { "Running" } else { "Off" });
            }
            vec![Opened {
                id: MXL.into(),
                key: key_of(&(size, cfg.frame_rate, cfg.interlaced)),
                sink: Box::new(sink),
            }]
        }
        Err(e) => {
            tracing::error!(channel = cfg.name, picture, "cannot write the picture in MXL: {e}");
            for o in &outputs.core {
                status.set_detailed(&cfg.id, &o.id, false, short(&e), e.to_string());
            }
            Vec::new()
        }
    }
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
/// instant, late (MXL keeps 200 ms); beyond, the oldest goes.
const QUEUED: usize = 3;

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

/// Ticks a frame not rendered at its tick is waited for (it then goes out
/// late, at its own instant).
const WAIT: u64 = 2;

/// Frames finished by the render threads, by tick.
type Done = Arc<Mutex<std::collections::BTreeMap<u64, Arc<Frame>>>>;

/// One picture (main or a rendition) with outputs: its render threads, the
/// frames they finished, and its outputs. The frame of tick n is sent at tick
/// n + `ahead`: a frame that takes a little longer than one period to render
/// (a big picture loading, a busy moment) is still on time.
struct Picture {
    /// "main" or the rendition's id.
    id: String,
    /// The settings of its outputs (to tell what changed).
    settings: crate::config::OutputsConfig,
    jobs: mpsc::SyncSender<RenderJob>,
    done: Done,
    ahead: u64,
    /// The tick of the next frame to send.
    next: Option<u64>,
    /// Ticks whose frame was asked for and not sent yet.
    asked: std::collections::BTreeSet<u64>,
    /// One frame.
    period: Duration,
    stats: Arc<PictureStats>,
    outputs: Vec<OutputThread>,
    /// The live source under the graphics (it then holds the outputs).
    mixer: Option<Mixer>,
    renders: Vec<std::thread::JoinHandle<()>>,
    /// The output whose graphics it draws (0: the antenne).
    bus: u32,
}

impl Picture {
    /// Gives the outputs each frame rendered, in turn, at its own instant
    /// (its grain in MXL: grain N carries the picture of tick N). One not
    /// ready at its tick is waited for (`WAIT` ticks: the Core reads its
    /// sources some way behind now) and goes out late, at its instant; one
    /// that never comes (not asked for, the render threads busy; or too
    /// late) is passed, its instant left to the output (MXL: the previous
    /// picture again).
    fn dispatch(&mut self, tick: u64, at: SystemTime) {
        let Some(due) = tick.checked_sub(self.ahead) else {
            return;
        };
        let mut out = Vec::new();
        {
            let mut done = lock(&self.done);
            // Passed, then rendered after all: too late.
            if let Some(next) = self.next {
                done.retain(|n, _| *n >= next);
            }
            loop {
                // The tick after the last sent; at first, the first asked or rendered.
                let first = done.keys().next().copied().into_iter().chain(self.asked.first().copied()).min();
                let Some(k) = self.next.or(first) else {
                    break;
                };
                if k > due {
                    break;
                }
                if let Some(f) = done.remove(&k) {
                    self.asked.remove(&k);
                    out.push((k, f));
                    self.next = Some(k + 1);
                } else if self.asked.contains(&k) {
                    // Not rendered yet: waited for, then passed.
                    if due - k < WAIT {
                        break;
                    }
                    self.asked.remove(&k);
                    self.stats.passed();
                    self.next = Some(k + 1);
                } else {
                    // Never asked (the clock skipped it): the next one there is.
                    let later = done.keys().next().copied().into_iter().chain(self.asked.range(k..).next().copied()).min();
                    self.next = Some(later.unwrap_or(due + 1).clamp(k + 1, due + 1));
                }
            }
        }
        for (k, frame) in out {
            // Its own instant (the ticks are on a grid).
            let back = self.period * (due - k).min(u64::from(u32::MAX)) as u32;
            let at = at.checked_sub(back).unwrap_or(at);
            if let Some(m) = &self.mixer {
                m.send(frame.clone(), at);
            }
            for o in &self.outputs {
                o.send(frame.clone(), at);
            }
        }
    }

    /// Asks for a frame; skipped when the render threads are that far behind.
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
        if let Some(m) = self.mixer {
            m.close();
        }
        for o in self.outputs {
            o.close();
        }
    }
}

/// The pictures of a live source as they came, to key the graphics over
/// the one of a while ago: its camera is delayed as much as at
/// the mixer (`InputConfig::mixer`), its graphics being those of then.
#[derive(Default)]
struct DelayLine {
    kept: VecDeque<(Instant, Arc<tiny_skia::Pixmap>)>,
}

impl DelayLine {
    /// The source's newest picture, `now`.
    fn push(&mut self, now: Instant, pic: Arc<tiny_skia::Pixmap>) {
        if self.kept.back().is_some_and(|(_, p)| Arc::ptr_eq(p, &pic)) {
            return;
        }
        self.kept.push_back((now, pic));
    }

    /// The picture that was the newest `held` before `now` (the oldest
    /// while none is that old); the older ones dropped.
    fn at(&mut self, now: Instant, held: Duration) -> Option<Arc<tiny_skia::Pixmap>> {
        let due = now.checked_sub(held).unwrap_or(now);
        if let Some(i) = self.kept.iter().rposition(|(t, _)| *t <= due) {
            self.kept.drain(..i);
        }
        self.kept.front().map(|(_, p)| p.clone())
    }
}

/// Keys a picture's graphics over a live source as each frame goes out, on
/// a thread of its own (the clock never waits): the video is not delayed by
/// the frames rendered ahead, only by the keying, and by the delay its
/// camera has at the mixer (`held`).
struct Mixer {
    frames: mpsc::SyncSender<(Arc<Frame>, SystemTime)>,
    /// How long the source is held, µs (its camera's delay at the mixer).
    held: Arc<AtomicU64>,
    thread: std::thread::JoinHandle<()>,
}

impl Mixer {
    fn start(
        name: String,
        source: String,
        inputs: Arc<crate::inputs::Inputs>,
        outputs: Vec<OutputThread>,
    ) -> Self {
        let (frames, rx) = mpsc::sync_channel::<(Arc<Frame>, SystemTime)>(QUEUED);
        let held = Arc::new(AtomicU64::new(0));
        let hold = held.clone();
        let thread = std::thread::Builder::new()
            .name(name)
            .spawn(move || {
                crate::rt::prioritize(crate::rt::Work::Render);
                use cg_render::LiveInputs;
                // The last keyed frame, with the graphics and video it came from.
                let mut last: Option<(Arc<Frame>, Arc<tiny_skia::Pixmap>, Arc<Frame>)> = None;
                // A source of another size, fitted to the picture (once per source picture).
                let mut fitted: Option<(Arc<tiny_skia::Pixmap>, Arc<tiny_skia::Pixmap>)> = None;
                let mut line = DelayLine::default();
                while let Ok((frame, at)) = rx.recv() {
                    let now = Instant::now();
                    let video = match inputs.picture(&source) {
                        Some(p) => {
                            line.push(now, p);
                            line.at(now, Duration::from_micros(hold.load(Ordering::Relaxed)))
                        }
                        None => {
                            line = DelayLine::default();
                            None
                        }
                    };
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
        Self { frames, held, thread }
    }

    /// Hands over a frame to go out (dropped when the keying is behind:
    /// the outputs then repeat the last one).
    fn send(&self, frame: Arc<Frame>, at: SystemTime) {
        let _ = self.frames.try_send((frame, at));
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
) {
    crate::rt::prioritize(crate::rt::Work::Render);
    // Nothing loaded: the slate (or nothing), drawn once, the same frame every time.
    let mut idle: Option<Arc<Frame>> = None;
    loop {
        let job = lock(&rx).recv();
        let Ok((tick, project, channel, shown_ms)) = job else {
            return;
        };
        let t = Instant::now();
        let frame = match project {
            Some(p) => renderer.render_channel_cached(&p, &channel, out, &tz, shown_ms, &cache),
            None => idle
                .get_or_insert_with(|| {
                    Arc::new(match &slate {
                        Some(s) => renderer.render_idle(s, out),
                        None => Frame::blank(out.width, out.height),
                    })
                })
                .clone(),
        };
        stats.rendered(t.elapsed());
        let mut d = lock(&done);
        d.insert(tick, frame);
        // Never more than a few waiting (nothing sends them while stopping):
        // the frames ahead (4 at most) and one.
        while d.len() > 5 {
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
    let stats = state.perf.picture(&cfg.id, id, cfg.frame_rate.frame_duration());
    let outputs = opened
        .into_iter()
        .map(|o| {
            let s = stats.output(&o.id);
            OutputThread::start(o, s, state.output_status.clone(), cfg.id.clone())
        })
        .collect();
    // As many threads as frames ahead: each frame has a period per thread to render.
    let (jobs, rx) = mpsc::sync_channel::<RenderJob>(1);
    let rx = Arc::new(Mutex::new(rx));
    let done: Done = Default::default();
    let cache = Arc::new(FrameCache::new());
    let renders = (0..ahead)
        .map(|k| {
            std::thread::Builder::new()
                .name(format!("cg-render-{}-{id}-{k}", cfg.id))
                .spawn({
                    let assets = state.assets_dir();
                    let out = OutputFormat { width, height };
                    let tz = String::new();
                    let slate = cfg.slate_of(id);
                    let live = state.inputs.clone();
                    let (rx, done, stats) = (rx.clone(), done.clone(), stats.clone());
                    let cache = cache.clone();
                    let scope = format!("{}/{id}", cfg.id);
                    move || {
                        let mut r = Renderer::new(assets);
                        r.set_live(live);
                        // Its render threads share what widgets remember.
                        r.set_scope(scope);
                        render_loop(r, out, tz, slate, rx, done, stats, cache)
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
                Some(Mixer::start(name, source, state.inputs.clone(), outputs)),
            )
        }
        _ => (outputs, None),
    };
    Picture {
        id: id.to_string(),
        settings: settings.clone(),
        jobs,
        done,
        ahead: ahead as u64,
        next: None,
        asked: Default::default(),
        period: cfg.frame_rate.frame_duration(),
        stats,
        outputs,
        mixer,
        renders,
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
    size: (u32, u32),
    o: &crate::config::OutputsConfig,
) -> Vec<(String, String, bool)> {
    vec![(
        MXL.to_string(),
        key_of(&(size, cfg.frame_rate, cfg.interlaced)),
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
        let wanted = outputs_of(cfg, (width, height), settings);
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
                    open_outputs(&cfg, &picture, &settings, (width, height), &state.output_status)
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

/// Gives memory back to the system once the pictures are quiet (after a
/// busy scene was cleared, thumbnails were drawn…): the spare frame buffers,
/// and what the allocator keeps of freed memory (glibc keeps it otherwise).
pub async fn give_back_memory() {
    loop {
        tokio::time::sleep(Duration::from_secs(2)).await;
        if cg_render::pool::release_idle(Duration::from_secs(3)) {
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
    let mut hold = Held::default();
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
        for p in &mut pictures {
            p.dispatch(n, at);
        }
        let (project, snapshot) = rt.block_on(advance(state, ch, &mut saved_at, &mut behind));
        // Its picture under the graphics keyed here: delayed as at the
        // mixer (the operator's switches never change it).
        let held = keyed_frames(&state.config.load().inputs, ch.config.load().background.as_deref(), project.as_deref());
        for p in &pictures {
            if let Some(m) = &p.mixer {
                m.held.store((period * held).as_micros() as u64, Ordering::Relaxed);
            }
        }
        for p in &mut pictures {
            // Shown `ahead` ticks from now.
            let shown = at + period * p.ahead as u32;
            // Where the cameras its graphics follow look then (each its
            // template's, late by their delay), or looked when the operator
            // cut the tracking.
            let cameras = project
                .as_ref()
                .map(|pr| state.tracking.for_project(pr, shown, period))
                .unwrap_or_default();
            let cameras = hold.poses(snapshot.tracking_off, cameras);
            let shown_ms = shown
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0.0, |d| d.as_secs_f64() * 1000.0);
            // Its output's graphics only (the antenne's when none is sent elsewhere).
            let mut shown_state = if p.bus == 0 && !snapshot.routed() {
                snapshot.clone()
            } else {
                snapshot.bus(p.bus)
            };
            shown_state.cameras = cameras;
            // The people those cameras see then (graphics behind them), and
            // those that cannot be found now.
            (shown_state.people, shown_state.people_lost) = project
                .as_ref()
                .map(|pr| state.people.for_project(pr, shown))
                .unwrap_or_default();
            if let Some(pr) = project.as_ref().filter(|_| snapshot.cut_off) {
                cut_off(&mut shown_state, pr);
            }
            p.request((n, project.clone(), shown_state, shown_ms));
        }
    }
    for p in pictures {
        p.close();
    }
}

/// The channel's tracking cut by the operator: the poses of its cameras
/// when it was cut (a camera seen later: when first seen), kept until it is
/// back.
#[derive(Default)]
struct Held(Option<std::collections::BTreeMap<String, cg_core::tracking::CameraSample>>);

impl Held {
    /// The poses to draw with: `now`, or those kept while `off`.
    fn poses(
        &mut self,
        off: bool,
        now: std::collections::BTreeMap<String, cg_core::tracking::CameraSample>,
    ) -> std::collections::BTreeMap<String, cg_core::tracking::CameraSample> {
        if !off {
            self.0 = None;
            return now;
        }
        let kept = self.0.get_or_insert_with(Default::default);
        for (id, s) in now {
            kept.entry(id).or_insert(s);
        }
        kept.clone()
    }
}

/// The channel's cut out cut by the operator: nobody found with the
/// camera of its project, the layers behind them do as the project says
/// (`ProjectTracking::uncut`).
pub(crate) fn cut_off(st: &mut ChannelState, project: &cg_core::Project) {
    for c in crate::cameras::of_project(project) {
        st.people.remove(&c);
        st.people_lost.insert(c);
    }
}

/// Video frames camera `id` is delayed at the mixer, as set (`InputConfig::mixer`).
fn mixer_frames(inputs: &[crate::inputs::InputConfig], id: &str) -> u32 {
    inputs.iter().find(|i| i.id == id).and_then(|i| i.mixer).unwrap_or(0)
}

/// Video frames the live source keyed under the graphics (`background`)
/// is delayed: as at the mixer for the tracked camera whose picture it is,
/// else as the project's camera.
fn keyed_frames(inputs: &[crate::inputs::InputConfig], background: Option<&str>, project: Option<&cg_core::Project>) -> u32 {
    let tracked = || inputs.iter().filter(|i| i.kind == crate::inputs::InputKind::Tracking);
    if let Some(c) = background.and_then(|b| tracked().find(|i| !i.image.is_empty() && i.image == b)) {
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

    /// The picture keyed under the graphics is the camera's of as many
    /// frames ago as the mixer delays it (the graphics are of then).
    #[test]
    fn the_keyed_picture_is_delayed_as_at_the_mixer() {
        let t0 = Instant::now();
        let pics: Vec<Arc<tiny_skia::Pixmap>> = (0..10).map(|_| Arc::new(tiny_skia::Pixmap::new(1, 1).unwrap())).collect();
        let mut line = DelayLine::default();
        let frame = Duration::from_millis(20);
        let mut got = Vec::new();
        for (i, p) in pics.iter().enumerate() {
            let now = t0 + frame * i as u32;
            line.push(now, p.clone());
            // The same picture twice: kept once.
            line.push(now, p.clone());
            got.push(line.at(now, frame * 4).unwrap());
        }
        // Four frames late, the first held until then.
        for (i, g) in got.iter().enumerate() {
            assert!(Arc::ptr_eq(g, &pics[i.saturating_sub(4)]), "frame {i}");
        }
        // Only what is still to come out is kept.
        assert_eq!(line.kept.len(), 5);
        // No delay: the newest.
        assert!(Arc::ptr_eq(&line.at(t0 + frame * 9, Duration::ZERO).unwrap(), &pics[9]));
        // The delay of a camera, as set; none without one.
        let inputs: Vec<crate::inputs::InputConfig> = vec![serde_json::from_value(serde_json::json!({"id": "fr7", "name": "FR7", "kind": "tracking", "mixer": 5})).unwrap()];
        assert_eq!(mixer_frames(&inputs, "fr7"), 5);
        assert_eq!(mixer_frames(&inputs, "am7"), 0);
    }

    /// The operator's switches: the tracking cut holds the poses of when it
    /// was cut, the cut out cut leaves nobody found with the project's
    /// cameras; neither changes the delay at the mixer (the cameras' alone).
    #[test]
    fn the_switches_hold_the_pose_and_keep_the_delay() {
        use cg_core::tracking::CameraSample;
        let at = |pan: f64| {
            std::collections::BTreeMap::from([(
                "cam".to_string(),
                CameraSample { pan, ..Default::default() },
            )])
        };
        let mut hold = Held::default();
        assert_eq!(hold.poses(false, at(1.0)), at(1.0));
        // Cut at pan 2: held there while the camera turns.
        assert_eq!(hold.poses(true, at(2.0)), at(2.0));
        assert_eq!(hold.poses(true, at(5.0)), at(2.0));
        // Another camera on air meanwhile: held where it is first seen.
        let mut both = at(6.0);
        both.insert("cam2".into(), CameraSample { pan: 7.0, ..Default::default() });
        let mut want = at(2.0);
        want.insert("cam2".into(), CameraSample { pan: 7.0, ..Default::default() });
        assert_eq!(hold.poses(true, both), want);
        // Back on: the cameras as they move.
        assert_eq!(hold.poses(false, at(6.0)), at(6.0));
        assert_eq!(hold.poses(true, at(8.0)), at(8.0));
        let mut p = cg_core::sample::demo_project();
        p.tracking = cg_core::ProjectTracking { on: true, camera: Some("cam".into()), ..Default::default() };
        let mut st = ChannelState::default();
        st.people.insert("cam".into(), Default::default());
        cut_off(&mut st, &p);
        assert!(st.people.is_empty() && st.people_lost.contains("cam"));
        // The picture keyed: the delay of the camera it is the picture of, else the most of the project's.
        let inputs: Vec<crate::inputs::InputConfig> = vec![
            serde_json::from_value(serde_json::json!({"id": "cam", "name": "Cam", "kind": "tracking", "mixer": 4, "image": "sdi-1"})).unwrap(),
            serde_json::from_value(serde_json::json!({"id": "cam2", "name": "Cam 2", "kind": "tracking", "mixer": 6})).unwrap(),
        ];
        assert_eq!(keyed_frames(&inputs, Some("sdi-1"), None), 4);
        assert_eq!(keyed_frames(&inputs, Some("sdi-9"), Some(&p)), 4);
        p.tracking.camera = Some("cam2".into());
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
        assert_eq!(&got[got.len() - QUEUED..], &[8, 9, 10]);
        assert!(got.len() < 10 && got.windows(2).all(|w| w[0] < w[1]));
    }

    /// Frames rendered ahead go out in tick order, each at its own instant:
    /// one late is waited for and goes out late; one never asked for is
    /// passed (its instant left to the output).
    #[test]
    fn frames_go_out_in_order_at_their_own_instant() {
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
        let stats = perf.picture("c", "main", Duration::from_millis(20));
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
        let (jobs, _rx) = mpsc::sync_channel(1);
        let mut pic = Picture {
            id: "main".into(),
            settings: Default::default(),
            jobs,
            done: Default::default(),
            ahead: 2,
            next: None,
            asked: [1, 2, 4, 5, 6].into(),
            period: Duration::from_millis(20),
            stats,
            outputs: vec![out],
            mixer: None,
            renders: Vec::new(),
            bus: 0,
        };
        let base = SystemTime::UNIX_EPOCH + Duration::from_secs(1_800_000_000);
        let at = |tick: u64| base + Duration::from_millis(20 * tick);
        let frame = |t: u64| Arc::new(Frame::blank(t as u32, 1));
        // Ticks 1, 2 and 4 rendered; 3 never asked for; 5 late (rendered
        // after its tick, 7); 6 never comes.
        for t in [1u64, 2, 4] {
            lock(&pic.done).insert(t, frame(t));
        }
        for tick in 3..=10 {
            if tick == 8 {
                lock(&pic.done).insert(5, frame(5));
            }
            if tick == 9 {
                lock(&pic.done).insert(7, frame(7));
            }
            pic.dispatch(tick, at(tick));
            // A tick apart (the output's thread keeps up).
            std::thread::sleep(Duration::from_millis(10));
        }
        pic.close();
        let got = lock(&got).clone();
        let ticks: Vec<u64> = got.iter().map(|g| g.0).collect();
        assert_eq!(ticks, vec![1, 2, 4, 5, 7]);
        // Each at the instant of its tick (shown `ahead` ticks on), late or not.
        assert!(got.iter().all(|(n, t)| *t == at(n + 2)), "{got:?}");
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
