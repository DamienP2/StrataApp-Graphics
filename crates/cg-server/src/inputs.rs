//! Live video inputs, shown by the Video widget: sources of Strata Core
//! (SDI, ST 2110, NDI, streams, patterns…), read in MXL as the Core writes
//! them.
//!
//! Each picture is given a time to be shown, `buffer` frames after it came
//! and at least one frame after the previous one: the renderers, drawing at
//! their own pace, get an even motion. The previews
//! (`/api/inputs/<id>/live.mjpeg`) send the newest picture as JPEG.
//! Inputs keep running across engine restarts; saving the settings only
//! restarts the ones that changed.

use std::collections::{BTreeMap, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use tiny_skia::{IntSize, Pixmap};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum InputKind {
    /// A source of Strata Core (`core_source`), read in MXL.
    #[default]
    Core,
    /// Camera tracking (OpenTrackIO), no picture: see `crate::tracking`.
    Tracking,
    /// A kind of input this version no longer has (streams, NDI, SDI now
    /// come through the Core): kept in the settings, not started.
    #[serde(other)]
    Other,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InputConfig {
    #[serde(default)]
    pub id: String,
    /// Off: kept in the settings, not started.
    #[serde(default = "cg_output::on")]
    pub enabled: bool,
    pub name: String,
    #[serde(default)]
    pub kind: InputKind,
    /// The source of the Core (its key in `/api/sources`).
    #[serde(default)]
    pub core_source: String,
    /// Tracking: `udp://<address>:<port>` it listens on.
    #[serde(default)]
    pub url: String,
    /// Streams are decoded at this size (the picture fitted inside) and rate.
    #[serde(default = "default_width")]
    pub width: u32,
    #[serde(default = "default_height")]
    pub height: u32,
    #[serde(default = "default_fps")]
    pub fps: u32,
    /// Tracking: the port it listens on (0: the port of `url`).
    #[serde(default)]
    pub port: u16,
    /// Smoothing, in frames of delay (0: shown as soon as they come).
    #[serde(default = "default_buffer")]
    pub buffer: u32,
    /// Tracking: joins the group 239.135.1.<source> (else unicast, on `port`).
    #[serde(default = "cg_output::on")]
    pub multicast: bool,
    /// Tracking: the camera's source number (its samples only).
    #[serde(default = "default_source")]
    pub source: u8,
    /// Tracking: video frames the samples are held, to meet the video.
    #[serde(default)]
    pub delay: u32,
    /// Tracking: the sensor's width, mm (0: as the camera sends it, else full frame).
    #[serde(default)]
    pub sensor: f64,
    /// Tracking: how far ahead of the pan and tilt axes the optical centre
    /// is, m, when the camera does not send it.
    #[serde(default)]
    pub pupil: f64,
    /// Tracking: the video input bringing the camera's picture, where the
    /// people the layers pass behind are found ("" = none, see `crate::people`).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub image: String,
    /// Tracking: how the people are cut out of `image`.
    #[serde(default, skip_serializing_if = "Cut::is_default")]
    pub cut: Cut,
    /// Tracking: what the camera sends.
    #[serde(default, skip_serializing_if = "Protocol::is_default")]
    pub protocol: Protocol,
    /// Tracking: the address it sends from ("" = any): two cameras with
    /// the same number on the same port are told apart by it.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub from: String,
    /// Tracking, FreeD: the zoom as the lens counts it, as a focal length.
    #[serde(default, skip_serializing_if = "Zoom::is_default")]
    pub zoom: Zoom,
    /// Tracking: video frames the camera's picture is delayed at the mixer,
    /// as set there: applied as it is to its tracking and its people (none:
    /// older settings, set once from what was applied, `crate::cameras`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mixer: Option<u32>,
    /// Tracking: its head driven over VISCA over IP (the sweep of the empty set).
    #[serde(default, skip_serializing_if = "Visca::is_default")]
    pub visca: Visca,
}

/// A head driven over VISCA over IP (`crate::visca`, `crate::sweep`,
/// `crate::ptz`): nothing is driven unless `on`. `model` is the camera's
/// type (the Cameras page), a head that cannot be driven included.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Visca {
    pub on: bool,
    /// Its address ("" = the one its tracking comes from, `InputConfig::from`).
    pub address: String,
    pub port: u16,
    pub model: crate::visca::Model,
    /// The port of its web commands (HTTP/CGI, `crate::sonycgi`).
    pub http: u16,
    /// The camera's account, for its web commands (HTTP/CGI, Digest or
    /// Basic): its connection checked with it, and its head driven by them
    /// when VISCA over IP does not answer.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub user: String,
    /// Never sent back to the pages: [`HIDDEN`] when set (`ServerConfig::hide_secrets`).
    #[serde(skip_serializing_if = "String::is_empty")]
    pub password: String,
    /// The sweep: degrees each way in pan and tilt, the tightest zoom (times the widest).
    pub pan: f64,
    pub tilt: f64,
    pub zoom: f64,
}

impl Default for Visca {
    fn default() -> Self {
        Self {
            on: false,
            address: String::new(),
            port: crate::visca::PORT,
            model: crate::visca::Model::Auto,
            http: 80,
            user: String::new(),
            password: String::new(),
            pan: 45.0,
            tilt: 15.0,
            zoom: 3.0,
        }
    }
}

impl Visca {
    fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

/// A secret as the pages see it once set: never read back; sent back
/// as it is, the one saved is kept.
pub const HIDDEN: &str = "••••";

/// What a tracked camera sends (`crate::tracking`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Protocol {
    /// SMPTE RIS OSVP (the FR7 from firmware 4.00).
    #[default]
    OpenTrackIO,
    /// FreeD type D1 (the BRC-AM7, the FR7), `crate::freed`.
    FreeD,
}

impl Protocol {
    fn is_default(&self) -> bool {
        *self == Self::default()
    }

    /// The port listened on when the input says none.
    pub fn port(self) -> u16 {
        match self {
            Self::OpenTrackIO => crate::tracking::PORT,
            Self::FreeD => crate::freed::PORT,
        }
    }
}

/// A FreeD camera's zoom calibration: the raw zoom at the widest and at
/// the longest, and the focal lengths there (mm). Between: in proportion
/// (`crate::freed::focal`). By default the BRC-AM7's lens (20×).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Zoom {
    pub wide: u32,
    pub tele: u32,
    pub wide_mm: f64,
    pub tele_mm: f64,
}

impl Default for Zoom {
    fn default() -> Self {
        Self {
            wide: 0,
            tele: 16384,
            wide_mm: 9.3,
            tele_mm: 186.0,
        }
    }
}

impl Zoom {
    fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

/// How a tracked camera's people are cut out (see `crate::people`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Cut {
    /// What finds the people.
    pub method: Method,
    /// The graphics card or the processor.
    pub processor: crate::people_net::Processor,
    /// The edge moved out (+) or in (−), points of a 1920-wide picture (−10 to 10).
    pub contour: f32,
    /// The edge's softness, 0 (sharp) to 100; 40 as found.
    pub edge: f32,
    /// How much a still edge is steadied with the pictures before, 0 to 100.
    pub steady: f32,
    /// The people of a picture this many frames after (+) or before (−) the
    /// one the frame shows, when the mixer's delay is not exactly met (−3 to 3).
    pub shift: i32,
}

/// What finds a tracked camera's people (`crate::people`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Method {
    /// The model chosen in the Core (Réglages › Système › IA, `crate::people_ai`),
    /// on the graphics card; the one built in (MediaPipe) while it cannot.
    /// Older settings (`auto`, `none`, `fine`) are read as this.
    #[default]
    #[serde(alias = "auto", alias = "none", alias = "fine")]
    Ai,
    /// The picture compared with the empty set (`people_models::PLATE`, `people_plate`).
    Plate,
}

impl Default for Cut {
    fn default() -> Self {
        Self {
            method: Method::Ai,
            processor: Default::default(),
            contour: 0.0,
            edge: 40.0,
            steady: 60.0,
            shift: 0,
        }
    }
}

impl Cut {
    fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

fn default_source() -> u8 {
    1
}

fn default_buffer() -> u32 {
    2
}
fn default_width() -> u32 {
    1920
}
fn default_height() -> u32 {
    1080
}
fn default_fps() -> u32 {
    25
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InputStatus {
    pub id: String,
    /// A picture came in the last two seconds.
    pub live: bool,
    pub message: String,
    pub width: u32,
    pub height: u32,
    /// Pictures received since the input started.
    pub frames: u64,
    /// Pictures a second of the source (streams: as detected; an
    /// interlaced source counts its fields).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fps: Option<f64>,
    /// The source is interlaced (its fields come as pictures of their own).
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub interlaced: bool,
    /// A tracked camera with a picture: the people found in it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub people: Option<crate::people::Status>,
    /// A tracked camera: video frames its picture is delayed at the mixer
    /// (as set, `InputConfig::mixer`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mixer_delay: Option<u32>,
    /// A tracked camera: video frames it needs there (its graphics drawn
    /// ahead of their time, its people found), shown only.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mixer_need: Option<u32>,
    /// A tracked camera the channels follow: what goes wrong (`crate::camwatch`).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub alerts: Vec<crate::camwatch::Cause>,
    /// A tracked camera: the channels with graphics on air following it.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub on_air: Vec<String>,
    /// A tracked camera: the projects that follow it (their tracking on,
    /// published or waiting for Publish; signed in only).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub used_by: Vec<String>,
    /// A tracked camera: what finds its people, as set (`Cut::method`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cut: Option<Method>,
    /// A tracked camera: milliseconds since its last sample came.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub age_ms: Option<u64>,
    /// A tracked camera: samples that did not come (gaps in their pace).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub missed: Option<u64>,
    /// A FreeD camera: its zoom as the lens counts it (the calibration).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub raw_zoom: Option<u32>,
}

/// Pictures of the source kept at most, beyond those a consumer looks back
/// for ([`Ring::back`]): what the frame-sync needs to choose from
/// (`strata_mxl::sync`: its latency, its slack, a margin).
const RING: usize = 8;

/// The last pictures of a source, each with the grain of its flow it
/// starts at (its instant on the clock of MXL): what is keyed under the
/// graphics, or shown by a Video widget, is taken by its instant, never by
/// when it happened to be converted.
#[derive(Default)]
struct Ring {
    /// Oldest first: (first grain, picture).
    frames: VecDeque<(u64, Arc<Pixmap>)>,
    /// Grains a second of the flow (fields, interlaced), and grains a picture.
    rate: (u64, u64),
    step: u64,
    /// The clock of MXL (TAI) minus the system's (UTC), ns.
    drift: i128,
    /// Pictures a consumer looks back for, beyond `RING` (a camera delayed at the mixer).
    back: usize,
}

impl Ring {
    /// Keeps the picture starting at grain `first`; the ones it pushes out.
    fn push(&mut self, first: u64, pm: Arc<Pixmap>) -> Vec<Arc<Pixmap>> {
        let mut gone = Vec::new();
        // Not after the last one (the flow made again, the time set back): from here.
        if self.frames.back().is_some_and(|(l, _)| first <= *l) {
            gone.extend(self.frames.drain(..).map(|f| f.1));
        }
        self.frames.push_back((first, pm));
        while self.frames.len() > RING + self.back {
            gone.extend(self.frames.pop_front().map(|f| f.1));
        }
        gone
    }

    fn get(&self, first: u64) -> Option<Arc<Pixmap>> {
        self.frames
            .iter()
            .rev()
            .find(|f| f.0 == first)
            .map(|f| f.1.clone())
    }

    /// The picture starting at grain `first`, as a reader of the flow sees it.
    fn avail(&self, first: u64) -> strata_mxl::sync::Avail {
        use strata_mxl::sync::Avail;
        match (self.frames.front(), self.frames.back()) {
            (Some((old, _)), Some((new, _))) => {
                if first > *new {
                    Avail::NotYet
                } else if first < *old {
                    Avail::TooOld
                } else if self.frames.iter().any(|f| f.0 == first) {
                    Avail::Ready
                } else {
                    Avail::Missing
                }
            }
            _ => Avail::NotYet,
        }
    }

    /// The grain of the flow at the instant `utc_ns` of the system clock.
    fn grain_at(&self, utc_ns: i128) -> u64 {
        strata_mxl::grain_at((utc_ns + self.drift).max(0) as u64, self.rate, false)
    }

    /// What a frame-sync sees of the source at the instant `utc_ns`.
    fn window(&self, utc_ns: i128) -> Option<strata_mxl::sync::Window> {
        let (old, new) = (self.frames.front()?.0, self.frames.back()?.0);
        let step = self.step.max(1);
        Some(strata_mxl::sync::Window {
            now: self.grain_at(utc_ns),
            head: new + step - 1,
            oldest: Some(old),
            step,
            rate: self.rate.0 as f64 / (self.rate.1.max(1) * step) as f64,
        })
    }

    /// The picture on show `frames` pictures before the instant `utc_ns`
    /// (the one before it while that one is missing; none that old kept:
    /// the oldest). For those who draw frames out of turn (the render
    /// threads): the same picture for the same instant, whoever asks.
    fn at(&self, utc_ns: i128, frames: u64) -> Option<Arc<Pixmap>> {
        let step = self.step.max(1);
        let wanted = (self.grain_at(utc_ns) / step).saturating_sub(frames) * step;
        self.frames
            .iter()
            .rev()
            .find(|f| f.0 <= wanted)
            .or(self.frames.front())
            .map(|f| f.1.clone())
    }
}

/// Pictures behind the one of the instant a Video widget shows: the
/// latency of the Core's frame-sync (a source may write two pictures
/// late), and those the input's settings add (`InputConfig::buffer`, one
/// at least: the time to convert it).
fn widget_back(buffer: u32) -> u64 {
    strata_mxl::sync::LATENCY + u64::from(buffer.clamp(1, 10))
}

fn utc_ns(t: std::time::SystemTime) -> i128 {
    t.duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos() as i128)
}

/// One running input.
struct Live {
    config: InputConfig,
    /// The newest picture (previews, status).
    picture: RwLock<Option<Arc<Pixmap>>>,
    /// Its last pictures, by the grain they start at.
    ring: Mutex<Ring>,
    /// Picture buffers done with, used again.
    pool: Mutex<Vec<Vec<u8>>>,
    received: AtomicU64,
    /// Pictures of the source not read: the reading fell behind and caught
    /// up at once, or the writer passed them.
    dropped: AtomicU64,
    last_at: Mutex<Option<std::time::Instant>>,
    message: Mutex<String>,
    stop: AtomicBool,
    /// Pictures a second of the source, once known.
    rate: Mutex<Option<f64>>,
    interlaced: AtomicBool,
    /// When its picture was last asked for (`ms_now`, 0: never), and when the
    /// Core was last told that it is read (`Inputs::keep_awake`).
    asked: AtomicU64,
    told: AtomicU64,
}

/// A source whose picture was asked for in the last 20 s is read.
const READ_MS: u64 = 20_000;
/// The Core is told so this often (it keeps a source for 30 s after).
const TELL_MS: u64 = 8_000;

/// Milliseconds on a clock of the process, never 0.
fn ms_now() -> u64 {
    static T: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    T.get_or_init(Instant::now).elapsed().as_millis() as u64 + 1
}

impl Live {
    /// Its picture is asked for: under the graphics, in a Video widget, in a
    /// preview, to cut the people out.
    fn ask(&self) {
        self.asked.store(ms_now(), Ordering::Relaxed);
    }
    fn say(&self, m: impl Into<String>) {
        *self.message.lock().unwrap_or_else(|p| p.into_inner()) = m.into();
    }
    /// A picture of the source, starting at grain `first` of its flow
    /// (`rate` grains a second, `step` a picture; `drift`: the clock of
    /// MXL minus the system's, ns).
    fn put(&self, pm: Pixmap, first: u64, rate: (u64, u64), step: u64, drift: i128) {
        let pm = Arc::new(pm);
        *self.picture.write().unwrap_or_else(|p| p.into_inner()) = Some(pm.clone());
        self.received.fetch_add(1, Ordering::Relaxed);
        *self.last_at.lock().unwrap_or_else(|p| p.into_inner()) = Some(Instant::now());
        let gone = {
            let mut r = self.ring.lock().unwrap_or_else(|p| p.into_inner());
            // Another rate: the grains before count another way.
            if (r.rate, r.step) != (rate, step) {
                r.frames.clear();
            }
            (r.rate, r.step) = (rate, step);
            // Kept unless it moves (the clocks are steered: a tick then
            // always falls on the same grain).
            if (r.drift - drift).abs() > 1_000_000 {
                r.drift = drift;
            }
            r.push(first, pm)
        };
        for old in gone {
            self.recycle(old);
        }
    }

    /// Keeps the buffer of a picture nobody holds any more.
    fn recycle(&self, pm: Arc<Pixmap>) {
        if let Ok(pm) = Arc::try_unwrap(pm) {
            let mut pool = self.pool.lock().unwrap_or_else(|p| p.into_inner());
            if pool.len() < 4 {
                pool.push(pm.take());
            }
        }
    }

    /// A buffer for the next picture.
    fn buffer(&self, size: usize) -> Vec<u8> {
        let mut pool = self.pool.lock().unwrap_or_else(|p| p.into_inner());
        while let Some(b) = pool.pop() {
            if b.len() == size {
                return b;
            }
        }
        vec![0u8; size]
    }
    fn stopped(&self) -> bool {
        self.stop.load(Ordering::Relaxed)
    }
    /// Sleeps `d` unless stopped meanwhile (then false).
    fn pause(&self, d: Duration) -> bool {
        let until = std::time::Instant::now() + d;
        while std::time::Instant::now() < until {
            if self.stopped() {
                return false;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        !self.stopped()
    }
    fn halt(&self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

/// The live inputs of the server.
#[derive(Default)]
pub struct Inputs {
    live: RwLock<BTreeMap<String, Arc<Live>>>,
}

impl Inputs {
    /// Runs the configured inputs: new and changed ones start, removed ones stop.
    pub fn apply(&self, configs: &[InputConfig]) {
        let mut map = self.live.write().unwrap_or_else(|p| p.into_inner());
        // Switched off: stopped like removed ones. Tracking: no picture (crate::tracking).
        let configs: Vec<&InputConfig> = configs
            .iter()
            .filter(|c| c.enabled && c.kind != InputKind::Tracking)
            .collect();
        map.retain(|id, l| {
            let keep = configs.iter().any(|c| &c.id == id && **c == l.config);
            if !keep {
                l.halt();
            }
            keep
        });
        for c in configs {
            if map.contains_key(&c.id) || c.id.is_empty() {
                continue;
            }
            let live = Arc::new(Live {
                config: c.clone(),
                picture: RwLock::new(None),
                ring: Mutex::new(Ring::default()),
                pool: Mutex::new(Vec::new()),
                received: AtomicU64::new(0),
                dropped: AtomicU64::new(0),
                last_at: Mutex::new(None),
                message: Mutex::new("Starting…".into()),
                stop: AtomicBool::new(false),
                rate: Mutex::new(None),
                interlaced: AtomicBool::new(false),
                asked: AtomicU64::new(0),
                told: AtomicU64::new(0),
            });
            let l = live.clone();
            let spawned = std::thread::Builder::new()
                .name(format!("cg-input-{}", c.id))
                .spawn(move || {
                    // Below the frames of the graphics (their render threads).
                    crate::rt::lower(5);
                    match l.config.kind {
                        InputKind::Core => run_core(&l),
                        _ => l.say("Not available: choose a source of the Core"),
                    }
                });
            if let Err(e) = spawned {
                live.say(format!("cannot start: {e}"));
            }
            map.insert(c.id.clone(), live);
        }
    }

    pub fn status(&self) -> Vec<InputStatus> {
        let map = self.live.read().unwrap_or_else(|p| p.into_inner());
        map.values()
            .map(|l| {
                let pic = l.picture.read().unwrap_or_else(|p| p.into_inner()).clone();
                let fresh = l
                    .last_at
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .is_some_and(|t| t.elapsed() < Duration::from_secs(2));
                InputStatus {
                    id: l.config.id.clone(),
                    live: fresh,
                    message: l.message.lock().unwrap_or_else(|p| p.into_inner()).clone(),
                    width: pic.as_ref().map_or(0, |p| p.width()),
                    height: pic.as_ref().map_or(0, |p| p.height()),
                    frames: l.received.load(Ordering::Relaxed),
                    fps: *l.rate.lock().unwrap_or_else(|p| p.into_inner()),
                    interlaced: l.interlaced.load(Ordering::Relaxed),
                    people: None,
                    raw_zoom: None,
                    ..Default::default()
                }
            })
            .collect()
    }

    /// Pictures received so far (changes when a new one comes).
    pub fn received(&self, id: &str) -> Option<u64> {
        let map = self.live.read().unwrap_or_else(|p| p.into_inner());
        map.get(id).map(|l| l.received.load(Ordering::Relaxed))
    }

    /// The newest picture, its number and when it came.
    pub fn latest_at(&self, id: &str) -> Option<(u64, Arc<Pixmap>, Instant)> {
        let map = self.live.read().unwrap_or_else(|p| p.into_inner());
        let l = map.get(id)?;
        l.ask();
        let pic = l
            .picture
            .read()
            .unwrap_or_else(|p| p.into_inner())
            .clone()?;
        let at = (*l.last_at.lock().unwrap_or_else(|p| p.into_inner()))?;
        Some((l.received.load(Ordering::Relaxed), pic, at))
    }

    /// The newest picture and its number (previews: not delayed by the smoothing).
    pub fn latest(&self, id: &str) -> Option<(u64, Arc<Pixmap>)> {
        let map = self.live.read().unwrap_or_else(|p| p.into_inner());
        let l = map.get(id)?;
        l.ask();
        let pic = l
            .picture
            .read()
            .unwrap_or_else(|p| p.into_inner())
            .clone()?;
        Some((l.received.load(Ordering::Relaxed), pic))
    }

    pub fn exists(&self, id: &str) -> bool {
        self.live
            .read()
            .unwrap_or_else(|p| p.into_inner())
            .contains_key(id)
    }
}

impl cg_render::LiveInputs for Inputs {
    /// The newest picture (a preview, a thumbnail).
    fn picture(&self, id: &str) -> Option<Arc<Pixmap>> {
        self.latest(id).map(|l| l.1)
    }

    /// The picture a Video widget shows in the frame of the instant
    /// `at_ms`: the source's a fixed number of pictures before that instant
    /// ([`widget_back`]), by its grain in MXL — the next one at each frame
    /// of the channel, whenever and by whichever thread the frame is drawn.
    fn picture_at(&self, id: &str, at_ms: f64) -> Option<Arc<Pixmap>> {
        let live = self
            .live
            .read()
            .unwrap_or_else(|p| p.into_inner())
            .get(id)?
            .clone();
        live.ask();
        let r = live.ring.lock().unwrap_or_else(|p| p.into_inner());
        r.at((at_ms * 1e6) as i128, widget_back(live.config.buffer))
    }
}

impl Inputs {
    /// The picture of input `id` under the frame of the instant `at`, for
    /// an output that takes them in turn (the keying under the graphics):
    /// the Core's frame-sync over the source's last pictures — a fixed
    /// latency behind `at` less `held` (its camera's delay at the mixer),
    /// one more picture at each frame, one repeated or passed when the
    /// source and the channel are not at the same rate. `sync`: the
    /// output's (its counters say what was repeated or passed).
    pub fn synced(
        &self,
        id: &str,
        sync: &mut strata_mxl::FrameSync,
        at: std::time::SystemTime,
        held: Duration,
    ) -> Option<Arc<Pixmap>> {
        let live = self
            .live
            .read()
            .unwrap_or_else(|p| p.into_inner())
            .get(id)?
            .clone();
        live.ask();
        let mut r = live.ring.lock().unwrap_or_else(|p| p.into_inner());
        // Kept as far back as it is held.
        let period = r.rate.1.max(1) as f64 * r.step.max(1) as f64 / r.rate.0.max(1) as f64;
        r.back = ((held.as_secs_f64() / period.max(1e-3)).ceil() as usize).min(60);
        let Some(w) = r.window(utc_ns(at) - held.as_nanos() as i128) else {
            sync.reset();
            return None;
        };
        let pick = sync.decide(w, |i| r.avail(i))?;
        r.get(pick.first)
    }
}

impl Inputs {
    /// The sources of the Core whose picture is asked for, to be told to it
    /// at `now` (`ms_now`): those not told lately.
    fn to_tell(&self, now: u64) -> Vec<String> {
        let map = self.live.read().unwrap_or_else(|p| p.into_inner());
        map.values()
            .filter(|l| l.config.kind == InputKind::Core && !l.config.core_source.is_empty())
            .filter(|l| {
                let (asked, told) = (
                    l.asked.load(Ordering::Relaxed),
                    l.told.load(Ordering::Relaxed),
                );
                asked > 0
                    && now.saturating_sub(asked) < READ_MS
                    && (told == 0 || now.saturating_sub(told) >= TELL_MS)
            })
            .map(|l| {
                l.told.store(now, Ordering::Relaxed);
                l.config.core_source.clone()
            })
            .collect()
    }

    /// Tells the Core which of its sources are read. A source linked to
    /// nothing in its routing is in standby there (not received, its MXL flow
    /// not written) until a plugin that reads it asks for its state: reading
    /// its flow alone never wakes it. On a thread of its own: neither the
    /// pictures nor the outputs wait for the Core.
    pub fn keep_awake(self: &Arc<Self>) {
        let inputs = Arc::downgrade(self);
        let spawned = std::thread::Builder::new()
            .name("cg-inputs-awake".into())
            .spawn(move || {
                while let Some(inputs) = inputs.upgrade() {
                    let keys = inputs.to_tell(ms_now());
                    drop(inputs);
                    for key in keys {
                        if let Err(e) = crate::core::core().reading(&key) {
                            tracing::debug!("source {key}: {e}");
                        }
                    }
                    std::thread::sleep(Duration::from_millis(250));
                }
            });
        if let Err(e) = spawned {
            tracing::error!("the sources in standby are not woken: {e}");
        }
    }

    /// Stops every input (the server stops).
    pub fn stop(&self) {
        for l in self.live.read().unwrap_or_else(|p| p.into_inner()).values() {
            l.halt();
        }
    }
}

impl Drop for Inputs {
    fn drop(&mut self) {
        self.stop();
    }
}

// ------------------------------------------------------------------ API --

use axum::body::Body;
use axum::extract::{Path as UrlPath, Query, State};
use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;

use crate::api::{not_found, require, ApiResult};
use crate::auth::MaybeUser;
use crate::state::Shared;

/// An input as the Video widget and the Video streams page list it.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InputInfo {
    /// `id` comes with the status.
    pub name: String,
    pub kind: InputKind,
    /// A tracked camera: the video input of its picture (for the Operator,
    /// who cannot read the settings).
    #[serde(skip_serializing_if = "String::is_empty")]
    pub image: String,
    #[serde(flatten)]
    pub status: InputStatus,
}

/// `GET /api/inputs`: every input with how it is doing (public like the
/// HTML5 outputs when they are, since their Video layers need it).
pub async fn list(
    State(s): State<Shared>,
    MaybeUser(me): MaybeUser,
) -> ApiResult<Json<Vec<InputInfo>>> {
    require(me.is_some() || s.config.load().public_outputs)?;
    let mut status = s.inputs.status();
    status.extend(s.tracking.status());
    let mut alerts = crate::camwatch::all(&s);
    let on_air = crate::camwatch::on_air(&s).await;
    // The projects that follow each camera (by name).
    let mut used: std::collections::BTreeMap<String, Vec<String>> = Default::default();
    if me.is_some() {
        let lib = s.library.read().await;
        for p in lib.list() {
            let cams: std::collections::BTreeSet<&str> = p
                .templates
                .iter()
                .chain(p.drafts.iter())
                .filter_map(|t| t.track.camera())
                .collect();
            for c in cams {
                used.entry(c.to_string()).or_default().push(p.name.clone());
            }
        }
    }
    for st in &mut status {
        st.people = s.people.status(&st.id);
        // Needed at the mixer: for the graphics drawn ahead, for its people found.
        if let Some(p) = &st.people {
            st.mixer_need = Some(st.mixer_need.unwrap_or(0).max(p.need));
        }
        st.alerts = alerts.remove(&st.id).unwrap_or_default();
        st.on_air = on_air.get(&st.id).cloned().unwrap_or_default();
    }
    Ok(Json(
        s.config
            .load()
            .inputs
            .iter()
            .map(|c| InputInfo {
                name: c.name.clone(),
                kind: c.kind,
                image: if c.kind == InputKind::Tracking {
                    c.image.clone()
                } else {
                    String::new()
                },
                status: InputStatus {
                    used_by: used.get(&c.id).cloned().unwrap_or_default(),
                    cut: (c.kind == InputKind::Tracking).then_some(c.cut.method),
                    ..status
                        .iter()
                        .find(|x| x.id == c.id)
                        .cloned()
                        .unwrap_or_else(|| InputStatus {
                            id: c.id.clone(),
                            on_air: on_air.get(&c.id).cloned().unwrap_or_default(),
                            message: if c.enabled {
                                "Not started (save the settings)".into()
                            } else {
                                "Off".into()
                            },
                            ..Default::default()
                        })
                },
            })
            .collect(),
    ))
}

#[derive(Deserialize)]
pub struct PreviewQuery {
    /// Largest width of the pictures sent.
    #[serde(default)]
    w: Option<u32>,
}

#[derive(Deserialize)]
pub struct SnapshotQuery {
    #[serde(default)]
    w: Option<u32>,
    /// The number of the picture the page has: 204 while there is no newer one.
    #[serde(default)]
    after: Option<u64>,
}

/// `GET /api/inputs/<id>/snapshot.jpg?w=480&after=<n>`: the newest picture
/// as JPEG (`X-Frame`: its number), 204 when there is none or nothing newer.
/// The previews ask a few times a second: short requests, unlike a stream,
/// get through any proxy and never hold one of the browser's connections.
pub async fn snapshot(
    State(s): State<Shared>,
    MaybeUser(me): MaybeUser,
    UrlPath(id): UrlPath<String>,
    Query(q): Query<SnapshotQuery>,
) -> Response {
    if me.is_none() && !s.config.load().public_outputs {
        return (StatusCode::UNAUTHORIZED, "sign in").into_response();
    }
    if !s.inputs.exists(&id) {
        return not_found("input").into_response();
    }
    let none = |n: Option<u64>| {
        let mut r = (
            StatusCode::NO_CONTENT,
            [(header::CACHE_CONTROL, "no-store")],
        )
            .into_response();
        if let Some(n) = n.and_then(|n| n.to_string().parse().ok()) {
            r.headers_mut().insert("x-frame", n);
        }
        r
    };
    let Some((n, pic)) = s.inputs.latest(&id) else {
        return none(None);
    };
    if q.after == Some(n) {
        return none(Some(n));
    }
    let width = q.w.unwrap_or(480).clamp(64, 1920);
    let jpeg = tokio::task::spawn_blocking(move || {
        crate::rt::lowered(15, || cg_render::jpeg(&pic, width, 75))
    })
    .await
    .ok()
    .flatten();
    let Some(jpeg) = jpeg else {
        return none(None);
    };
    let mut r = (
        [
            (header::CONTENT_TYPE, "image/jpeg"),
            (header::CACHE_CONTROL, "no-store"),
        ],
        jpeg,
    )
        .into_response();
    if let Ok(v) = n.to_string().parse() {
        r.headers_mut().insert("x-frame", v);
    }
    r
}

/// `GET /api/inputs/<id>/live.mjpeg`: the input as Motion JPEG, for the
/// previews and the HTML5 outputs (public like them when they are).
pub async fn mjpeg(
    State(s): State<Shared>,
    MaybeUser(me): MaybeUser,
    UrlPath(id): UrlPath<String>,
    Query(q): Query<PreviewQuery>,
) -> Response {
    if me.is_none() && !s.config.load().public_outputs {
        return (StatusCode::UNAUTHORIZED, "sign in").into_response();
    }
    if !s.inputs.exists(&id) {
        return not_found("input").into_response();
    }
    let width = q.w.unwrap_or(1280).clamp(64, 3840);
    let hub = s.inputs.clone();
    let mut closing = s.closing.subscribe();
    let stream = futures_util::stream::unfold((hub, id, None::<u64>), move |(hub, id, last)| {
        let stop = *closing.borrow_and_update();
        async move {
            if stop {
                return None;
            }
            // The next picture (one at least every 2 s, so the page knows it is alive).
            let mut waited = 0;
            loop {
                let n = hub.received(&id)?;
                if Some(n) != last || waited >= 2000 {
                    // The newest picture: a preview is not delayed by the smoothing.
                    let pic = hub.latest(&id).map(|(_, p)| p);
                    let jpeg = match pic {
                        Some(p) => tokio::task::spawn_blocking(move || {
                            crate::rt::lowered(15, || cg_render::jpeg(&p, width, 78))
                        })
                        .await
                        .ok()
                        .flatten(),
                        None => None,
                    };
                    let Some(jpeg) = jpeg else {
                        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
                        waited += 200;
                        if waited >= 2000 {
                            waited = 0;
                        }
                        continue;
                    };
                    let mut part = format!(
                        "--frame\r\nContent-Type: image/jpeg\r\nContent-Length: {}\r\n\r\n",
                        jpeg.len()
                    )
                    .into_bytes();
                    part.extend_from_slice(&jpeg);
                    part.extend_from_slice(b"\r\n");
                    return Some((
                        Ok::<_, std::io::Error>(axum::body::Bytes::from(part)),
                        (hub, id, Some(n)),
                    ));
                }
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
                waited += 20;
            }
        }
    });
    (
        [
            (
                header::CONTENT_TYPE,
                "multipart/x-mixed-replace; boundary=frame",
            ),
            (header::CACHE_CONTROL, "no-store"),
        ],
        Body::from_stream(stream),
    )
        .into_response()
}

/// A source of the Core: its video flow read in MXL, each picture in turn
/// as soon as the Core has written it whole (in RGBA, opaque), kept with
/// the grain it starts at. Followed again when the Core writes it anew
/// (another format, a restart).
fn run_core(l: &Live) {
    let key = l.config.core_source.trim().to_string();
    if key.is_empty() {
        l.say("Choose a source of the Core");
        return;
    }
    let mut follow: Option<strata_mxl::Follow> = None;
    // The first grain of the next picture to read.
    let mut next: Option<u64> = None;
    let (mut v210, mut uyvy, mut rgba) = (Vec::new(), Vec::new(), Vec::new());
    let mut looked = None::<Instant>;
    while !l.stopped() {
        let Some(mxl) = crate::core::mxl() else {
            l.say("MXL is not available on this server");
            if !l.pause(Duration::from_secs(5)) {
                return;
            }
            continue;
        };
        // The flow of the source, looked up again now and then (the Core
        // may give it another one).
        if follow.is_none() || looked.is_none_or(|t| t.elapsed() > Duration::from_secs(10)) {
            looked = Some(Instant::now());
            match crate::core::core().source(&key) {
                Ok(src) => match src.video.as_deref() {
                    Some(flow) => {
                        let id = crate::core::flow_of(flow);
                        if follow.as_ref().is_none_or(|f| f.id() != id) {
                            follow = Some(strata_mxl::Follow::new(id));
                            next = None;
                        }
                    }
                    None => {
                        l.say("This source of the Core has no picture");
                        follow = None;
                    }
                },
                Err(e) => {
                    l.say(e);
                    follow = None;
                }
            }
        }
        let Some(f) = follow.as_mut() else {
            if !l.pause(Duration::from_secs(2)) {
                return;
            }
            continue;
        };
        let Some(reader) = f.reader(&mxl) else {
            l.say("Waiting for the source");
            std::thread::sleep(Duration::from_millis(200));
            continue;
        };
        let video = reader.video;
        let period =
            Duration::from_secs_f64(video.rate.1.max(1) as f64 / video.rate.0.max(1) as f64);
        let wait = (period / 4).max(Duration::from_millis(2));
        // Each picture once, in turn, by the grain it starts at (its two
        // fields together, interlaced): never "the newest" at whatever
        // moment this thread wakes.
        let step = 1 + u64::from(video.interlaced);
        let Some(first) = reader
            .head()
            .and_then(|head| next_to_read(next, head, step))
        else {
            std::thread::sleep(wait);
            continue;
        };
        // Fell behind: the pictures between are not read.
        if let Some(n) = next.filter(|n| first > *n) {
            l.dropped.fetch_add((first - n) / step, Ordering::Relaxed);
        }
        use strata_mxl::sync::Avail;
        match reader.avail(first) {
            Avail::Ready => {}
            // A grain the writer passed: the next one.
            Avail::Missing => {
                l.dropped.fetch_add(1, Ordering::Relaxed);
                next = Some(first + step);
                continue;
            }
            // Written over already: from the newest.
            Avail::TooOld => {
                next = None;
                continue;
            }
            Avail::NotYet => {
                std::thread::sleep(wait);
                continue;
            }
        }
        if !reader.grain_into(first, &mut v210) {
            next = Some(first + step);
            continue;
        }
        next = Some(first + step);
        let (w, h) = (video.width as usize, video.height as usize);
        let stride = strata_mxl::v210_stride(video.width);
        uyvy.resize(w * 2 * h, 0);
        for y in 0..h {
            if let (Some(src), Some(dst)) = (
                v210.get(y * stride..(y + 1) * stride),
                uyvy.get_mut(y * w * 2..(y + 1) * w * 2),
            ) {
                strata_mxl::v210_to_uyvy(src, dst, w);
            }
        }
        cg_output::colorspace::uyvy_to_rgba709_par(&uyvy, w, h, &mut rgba);
        let mut buf = l.buffer(w * h * 4);
        buf.copy_from_slice(&rgba[..w * h * 4]);
        let Some(pm) = IntSize::from_wh(video.width, video.height)
            .and_then(|size| Pixmap::from_vec(buf, size))
        else {
            continue;
        };
        *l.rate.lock().unwrap_or_else(|p| p.into_inner()) =
            Some(shown_rate(video.rate, video.interlaced));
        l.interlaced.store(video.interlaced, Ordering::Relaxed);
        l.say("");
        // Where the grains of MXL fall on the system clock.
        let drift = mxl.now_ns() as i128 - utc_ns(std::time::SystemTime::now());
        l.put(pm, first, reader.grain_rate(), step, drift);
    }
}

/// The rate of a source as the pages show it, and as the channels count
/// theirs: fields a second, interlaced (`rate`: frames, as MXL has it).
fn shown_rate(rate: (u32, u32), interlaced: bool) -> f64 {
    let frames = f64::from(rate.0) / f64::from(rate.1.max(1));
    if interlaced {
        frames * 2.0
    } else {
        frames
    }
}

/// The first grain of the picture to read next from a flow whose last
/// grain written is `head` (`step` grains a picture): the one after the
/// last read (`next`), in turn; the newest whole one at first, or when the
/// reading fell more than a few pictures behind (it catches up at once
/// rather than show old pictures). None: nothing new yet.
fn next_to_read(next: Option<u64>, head: u64, step: u64) -> Option<u64> {
    let step = step.max(1);
    // The newest picture whole.
    let top = (head + 1).checked_sub(step)? / step * step;
    match next {
        Some(n) if n > top => None,
        Some(n) if top - n <= 4 * step => Some(n),
        _ => Some(top),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn input(kind: InputKind, url: &str) -> InputConfig {
        InputConfig {
            id: "in-1".into(),
            name: "Cam".into(),
            kind,
            core_source: String::new(),
            url: url.into(),
            width: 1280,
            height: 720,
            fps: 25,
            buffer: 2,
            enabled: true,
            port: 0,
            multicast: true,
            source: 1,
            delay: 0,
            sensor: 0.0,
            pupil: 0.0,
            image: String::new(),
            cut: Cut::default(),
            protocol: Protocol::default(),
            from: String::new(),
            zoom: Zoom::default(),
            mixer: None,
            visca: Visca::default(),
        }
    }

    fn live(fps: u32, buffer: u32) -> Live {
        let mut config = input(InputKind::Core, "");
        (config.fps, config.buffer) = (fps, buffer);
        Live {
            config,
            picture: RwLock::new(None),
            ring: Mutex::new(Ring::default()),
            pool: Mutex::new(Vec::new()),
            received: AtomicU64::new(0),
            dropped: AtomicU64::new(0),
            last_at: Mutex::new(None),
            message: Mutex::new(String::new()),
            stop: AtomicBool::new(false),
            rate: Mutex::new(None),
            interlaced: AtomicBool::new(false),
            asked: AtomicU64::new(0),
            told: AtomicU64::new(0),
        }
    }

    fn pic(w: u32) -> Pixmap {
        Pixmap::new(w, 1).unwrap()
    }

    /// The clock of MXL against the system's, in the tests: TAI is 37 s ahead.
    const DRIFT: i128 = 37_000_000_000;

    /// The instant grain `g` of a 50 a second flow starts, on the system clock (ns).
    fn utc_of(g: u64) -> i128 {
        i128::from(g) * 20_000_000 - DRIFT
    }

    /// Pictures are read in turn, by the grain they start at: each once,
    /// the two fields of an interlaced one together; the newest whole one
    /// at first, or after falling far behind.
    #[test]
    fn pictures_are_read_in_turn_by_their_grain() {
        // Progressive: one grain a picture.
        assert_eq!(next_to_read(None, 100, 1), Some(100));
        assert_eq!(next_to_read(Some(101), 100, 1), None);
        assert_eq!(next_to_read(Some(101), 101, 1), Some(101));
        // Two written meanwhile: still in turn.
        assert_eq!(next_to_read(Some(101), 103, 1), Some(101));
        // Far behind: the newest.
        assert_eq!(next_to_read(Some(101), 120, 1), Some(120));
        // Interlaced: a picture is whole once its bottom field (odd grain)
        // is written; read from its top field (even), each once (the head
        // moving a field at a time does not make it read twice).
        assert_eq!(next_to_read(None, 100, 2), Some(98));
        assert_eq!(next_to_read(None, 101, 2), Some(100));
        assert_eq!(next_to_read(Some(102), 101, 2), None);
        assert_eq!(next_to_read(Some(102), 102, 2), None);
        assert_eq!(next_to_read(Some(102), 103, 2), Some(102));
        assert_eq!(next_to_read(None, 0, 2), None);
    }

    /// The picture a Video widget shows follows the instant of the frame,
    /// not when the frame is drawn: the same for the same instant, the next
    /// one a frame later, a fixed number of pictures behind.
    #[test]
    fn a_widget_shows_the_picture_of_its_instant() {
        let l = live(50, 2);
        for g in 1000..1008u64 {
            l.put(pic(g as u32), g, (50, 1), 1, DRIFT);
        }
        let r = l.ring.lock().unwrap();
        let back = widget_back(2);
        assert_eq!(back, 5);
        let shown = |g: u64, ns: i128| r.at(utc_of(g) + ns, back).map(|p| u64::from(p.width()));
        // Five pictures behind the instant, wherever in the frame's period.
        assert_eq!(shown(1010, 0), Some(1005));
        assert_eq!(shown(1010, 19_000_000), Some(1005));
        assert_eq!(shown(1011, 0), Some(1006));
        // Not there yet (the source late): the last one before it.
        assert_eq!(shown(1020, 0), Some(1007));
        // Older than what is kept: the oldest.
        assert_eq!(shown(1001, 0), Some(1000));
        // No smoothing set: one picture all the same (the time to convert it).
        assert_eq!(widget_back(0), 4);
    }

    /// Under the graphics, the source goes through the Core's frame-sync:
    /// at each frame of the channel the next picture of the source, three
    /// behind the instant; a hole of the source repeats the one before; a
    /// camera held at the mixer is that much older.
    #[test]
    fn the_keyed_source_is_frame_synced() {
        let hub = Inputs::default();
        let l = Arc::new(live(50, 2));
        hub.live.write().unwrap().insert("in-1".into(), l.clone());
        let at = |g: u64| std::time::UNIX_EPOCH + Duration::from_nanos(utc_of(g) as u64);
        let mut sync = strata_mxl::FrameSync::new();
        assert!(hub
            .synced("in-1", &mut sync, at(1000), Duration::ZERO)
            .is_none());
        // The source writes grain g a little after its instant; the
        // channel asks at each of its frames.
        let mut got = Vec::new();
        for g in 1000..1030u64 {
            // Grain 1012 never comes (a hole of the source).
            if g != 1012 {
                l.put(pic(g as u32), g, (50, 1), 1, DRIFT);
            }
            got.push(
                hub.synced("in-1", &mut sync, at(g), Duration::ZERO)
                    .map(|p| u64::from(p.width())),
            );
        }
        let shown: Vec<u64> = got.iter().flatten().copied().collect();
        // In turn, never back; three behind once running.
        assert!(shown.windows(2).all(|w| w[1] >= w[0]), "{shown:?}");
        assert_eq!(got[10], Some(1007));
        assert_eq!(got[20], Some(1017));
        // The hole: the picture before it once more, then on.
        assert_eq!(&got[14..17], &[Some(1011), Some(1011), Some(1013)]);
        assert_eq!(sync.counts().holes, 1);
        // Held four frames at the mixer: four pictures older, and kept that far back.
        let mut sync = strata_mxl::FrameSync::new();
        let held = Duration::from_millis(80);
        let mut got = Vec::new();
        for g in 1030..1050u64 {
            l.put(pic(g as u32), g, (50, 1), 1, DRIFT);
            got.push(
                hub.synced("in-1", &mut sync, at(g), held)
                    .map(|p| u64::from(p.width())),
            );
        }
        assert_eq!(got[15], Some(1045 - 3 - 4));
        assert_eq!(l.ring.lock().unwrap().back, 4);
    }

    /// A 1080i50 source has the format of a 1080i50 channel (50 fields).
    #[test]
    fn an_interlaced_source_counts_its_fields() {
        assert_eq!(shown_rate((25, 1), true), 50.0);
        assert_eq!(shown_rate((50, 1), false), 50.0);
        assert!((shown_rate((30000, 1001), true) - 59.94).abs() < 0.01);
    }

    /// The Core is told of the sources whose picture is asked for, again and
    /// again while it is, and of no other (they stay in standby).
    #[test]
    fn the_sources_read_are_told_to_the_core() {
        let hub = Inputs::default();
        for (id, kind) in [
            ("under", InputKind::Core),
            ("idle", InputKind::Core),
            ("cam", InputKind::Tracking),
        ] {
            let mut l = live(50, 2);
            (l.config.kind, l.config.core_source) = (kind, format!("pattern/{id}"));
            hub.live.write().unwrap().insert(id.into(), Arc::new(l));
        }
        let now = ms_now();
        assert!(hub.to_tell(now).is_empty());
        // Under the graphics, with no picture yet: asked for at each frame.
        let mut sync = strata_mxl::FrameSync::new();
        let at = std::time::SystemTime::now();
        assert!(hub.synced("under", &mut sync, at, Duration::ZERO).is_none());
        let now = ms_now();
        assert_eq!(hub.to_tell(now), ["pattern/under"]);
        assert!(hub.to_tell(now + 1000).is_empty(), "told a moment ago");
        assert_eq!(hub.to_tell(now + TELL_MS), ["pattern/under"]);
        // No longer asked for: left to sleep.
        assert!(hub.to_tell(now + READ_MS + TELL_MS).is_empty());
        // A preview, a Video widget.
        assert!(hub.latest("idle").is_none());
        assert!(hub.to_tell(ms_now()).contains(&"pattern/idle".to_string()));
    }

    /// An interlaced source in a channel that counts fields: both fields
    /// of a frame of the channel show the same picture of the source (its
    /// top field then its bottom one, in their order), the next picture at
    /// the next frame.
    #[test]
    fn both_fields_show_the_same_source_picture() {
        let hub = Inputs::default();
        let l = Arc::new(live(25, 2));
        hub.live.write().unwrap().insert("in-1".into(), l.clone());
        let at = |g: u64| std::time::UNIX_EPOCH + Duration::from_nanos(utc_of(g) as u64);
        let mut sync = strata_mxl::FrameSync::new();
        let mut got = Vec::new();
        // 1080i50: 50 grains (fields) a second, two a picture.
        for g in 2000..2040u64 {
            if g % 2 == 1 {
                // Whole once its bottom field is written.
                l.put(pic(g as u32 - 1), g - 1, (50, 1), 2, DRIFT);
            }
            got.push(
                hub.synced("in-1", &mut sync, at(g), Duration::ZERO)
                    .map(|p| u64::from(p.width())),
            );
        }
        // From a frame boundary on: pairs of the same picture, in turn.
        let pairs: Vec<(u64, u64)> = got[20..]
            .chunks(2)
            .map(|c| (c[0].unwrap(), c[1].unwrap()))
            .collect();
        assert!(
            pairs
                .iter()
                .all(|(top, bottom)| top == bottom && top % 2 == 0),
            "{pairs:?}"
        );
        assert!(pairs.windows(2).all(|w| w[1].0 == w[0].0 + 2), "{pairs:?}");
        // A source of another flow rate, or made again: its old pictures are forgotten.
        l.put(pic(7), 500, (50, 1), 2, DRIFT);
        assert_eq!(l.ring.lock().unwrap().frames.len(), 1);
    }
}
