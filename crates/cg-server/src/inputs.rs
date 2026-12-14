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
    /// What passes in front of the graphics: every person, or what was painted.
    pub foreground: Foreground,
    /// What was painted (`Foreground::Chosen`), in order.
    pub strokes: Vec<Stroke>,
}

/// What finds a tracked camera's people (`crate::people`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Method {
    /// Nobody is cut out: the graphics behind the people are drawn whole.
    None,
    /// The model built in (MediaPipe), on the graphics card or the processor.
    #[default]
    Auto,
    /// A finer model, fetched on demand, on the graphics card (`people_models::FINE`).
    Fine,
    /// The picture compared with the empty set (`people_models::PLATE`, `people_plate`).
    Plate,
}

/// What a tracked camera's graphics behind the people are cut by.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Foreground {
    /// Every person found.
    #[default]
    All,
    /// The people and the objects painted.
    Chosen,
}

/// A stroke of the brush (or of the eraser) on the camera's picture.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Stroke {
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub erase: bool,
    /// Its width, a fraction of the picture's.
    pub size: f32,
    /// 0 to 1 from the picture's top left corner.
    pub points: Vec<[f32; 2]>,
    /// The camera when it was painted: it stays on the set as the camera moves.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub anchor: Option<cg_core::tracking::Track>,
}

impl Default for Cut {
    fn default() -> Self {
        Self {
            method: Method::Auto,
            processor: Default::default(),
            contour: 0.0,
            edge: 40.0,
            steady: 60.0,
            shift: 0,
            foreground: Foreground::All,
            strokes: Vec::new(),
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

/// Pictures waiting for their time, and the one on show.
#[derive(Default)]
struct Paced {
    queue: VecDeque<(Instant, Arc<Pixmap>)>,
    shown: Option<Arc<Pixmap>>,
    last_due: Option<Instant>,
}

/// One running input.
struct Live {
    config: InputConfig,
    /// The newest picture (previews, status).
    picture: RwLock<Option<Arc<Pixmap>>>,
    paced: Mutex<Paced>,
    /// Picture buffers done with, used again.
    pool: Mutex<Vec<Vec<u8>>>,
    received: AtomicU64,
    /// Thrown away: too many waiting.
    dropped: AtomicU64,
    last_at: Mutex<Option<std::time::Instant>>,
    message: Mutex<String>,
    stop: AtomicBool,
    /// Pictures a second of the source, once known.
    rate: Mutex<Option<f64>>,
    interlaced: AtomicBool,
}

impl Live {
    fn say(&self, m: impl Into<String>) {
        *self.message.lock().unwrap_or_else(|p| p.into_inner()) = m.into();
    }
    fn period(&self) -> Duration {
        let fps = (*self.rate.lock().unwrap_or_else(|p| p.into_inner()))
            .unwrap_or(self.config.fps as f64)
            .clamp(1.0, 120.0);
        Duration::from_secs_f64(1.0 / fps)
    }

    fn put(&self, pm: Pixmap) {
        let now = Instant::now();
        let pm = Arc::new(pm);
        *self.picture.write().unwrap_or_else(|p| p.into_inner()) = Some(pm.clone());
        self.received.fetch_add(1, Ordering::Relaxed);
        *self.last_at.lock().unwrap_or_else(|p| p.into_inner()) = Some(now);
        let (period, frames) = (self.period(), self.config.buffer.min(10));
        let delay = period * frames;
        let mut p = self.paced.lock().unwrap_or_else(|p| p.into_inner());
        // Time goes on even when nothing draws this input.
        self.advance(&mut p, now);
        let mut due = now + delay;
        if frames > 0 {
            // At least a frame after the previous one: bursts spread out.
            if let Some(next) = p.last_due.map(|d| d + period) {
                due = due.max(next);
            }
            // Further and further behind (a sender faster than its rate):
            // start again from now.
            if due > now + delay + period * 3 {
                due = now + delay;
                let n = p.queue.len() as u64;
                p.queue.clear();
                self.dropped.fetch_add(n, Ordering::Relaxed);
            }
        }
        p.last_due = Some(due);
        p.queue.push_back((due, pm));
        while p.queue.len() > frames as usize + 3 {
            if let Some((_, old)) = p.queue.pop_front() {
                self.recycle(old);
            }
            self.dropped.fetch_add(1, Ordering::Relaxed);
        }
    }

    /// The picture to show now.
    fn current(&self) -> Option<Arc<Pixmap>> {
        let mut p = self.paced.lock().unwrap_or_else(|p| p.into_inner());
        self.advance(&mut p, Instant::now());
        p.shown.clone()
    }

    /// Shows the pictures whose time has come.
    fn advance(&self, p: &mut Paced, now: Instant) {
        while p.queue.front().is_some_and(|(due, _)| *due <= now) {
            let Some((_, pm)) = p.queue.pop_front() else {
                break;
            };
            if let Some(old) = p.shown.replace(pm) {
                self.recycle(old);
            }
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
                paced: Mutex::new(Paced::default()),
                pool: Mutex::new(Vec::new()),
                received: AtomicU64::new(0),
                dropped: AtomicU64::new(0),
                last_at: Mutex::new(None),
                message: Mutex::new("Starting…".into()),
                stop: AtomicBool::new(false),
                rate: Mutex::new(None),
                interlaced: AtomicBool::new(false),
            });
            let l = live.clone();
            let spawned = std::thread::Builder::new()
                .name(format!("cg-input-{}", c.id))
                .spawn(move || match l.config.kind {
                    InputKind::Core => run_core(&l),
                    _ => l.say("Not available: choose a source of the Core"),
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
    fn picture(&self, id: &str) -> Option<Arc<Pixmap>> {
        let live = self
            .live
            .read()
            .unwrap_or_else(|p| p.into_inner())
            .get(id)?
            .clone();
        live.current()
    }
}

impl Inputs {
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
            let pending = p.pending.as_ref().and_then(|d| d.tracking.as_ref()).filter(|t| t.on).and_then(|t| t.camera.as_deref());
            let cams: std::collections::BTreeSet<&str> = p.camera().into_iter().chain(pending).collect();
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
                image: if c.kind == InputKind::Tracking { c.image.clone() } else { String::new() },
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
    let jpeg = tokio::task::spawn_blocking(move || cg_render::jpeg(&pic, width, 75))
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
                        Some(p) => {
                            tokio::task::spawn_blocking(move || cg_render::jpeg(&p, width, 78))
                                .await
                                .ok()
                                .flatten()
                        }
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

/// A source of the Core: its video flow read in MXL, the newest picture
/// taken as soon as the Core writes it (in RGBA, opaque). Followed again
/// when the Core writes it anew (another format, a restart).
fn run_core(l: &Live) {
    let key = l.config.core_source.trim().to_string();
    if key.is_empty() {
        l.say("Choose a source of the Core");
        return;
    }
    let mut follow: Option<strata_mxl::Follow> = None;
    let mut last_head = None;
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
                            last_head = None;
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
        let head = reader.head();
        let period = Duration::from_secs_f64(
            video.rate.1.max(1) as f64 / video.rate.0.max(1) as f64,
        );
        if head.is_none() || head == last_head {
            std::thread::sleep((period / 4).max(Duration::from_millis(2)));
            continue;
        }
        if !reader.latest_into(Duration::from_secs(1), &mut v210) {
            std::thread::sleep(period / 2);
            continue;
        }
        last_head = head;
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
            Some(video.rate.0 as f64 / video.rate.1.max(1) as f64);
        l.interlaced.store(video.interlaced, Ordering::Relaxed);
        l.say("");
        l.put(pm);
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
            paced: Mutex::new(Paced::default()),
            pool: Mutex::new(Vec::new()),
            received: AtomicU64::new(0),
            dropped: AtomicU64::new(0),
            last_at: Mutex::new(None),
            message: Mutex::new(String::new()),
            stop: AtomicBool::new(false),
            rate: Mutex::new(None),
            interlaced: AtomicBool::new(false),
        }
    }

    fn pic(w: u32) -> Pixmap {
        Pixmap::new(w, 1).unwrap()
    }

    /// Three pictures arriving at once come out one frame apart, after the buffer.
    #[test]
    fn a_burst_is_spread_out() {
        let l = live(10, 2); // 100 ms frames, 200 ms buffer
        let start = Instant::now();
        for w in 1..=3 {
            l.put(pic(w));
        }
        assert!(l.current().is_none());
        // Watched every few ms: each picture shows in turn, the first after the buffer.
        // (A loaded test machine may wake late; the order and the buffer still hold.)
        let mut seen: Vec<(u32, Duration)> = Vec::new();
        while start.elapsed() < Duration::from_millis(700) {
            if let Some(w) = l.current().map(|p| p.width()) {
                if seen.last().map(|s| s.0) != Some(w) {
                    seen.push((w, start.elapsed()));
                }
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        assert_eq!(
            seen.iter().map(|s| s.0).collect::<Vec<_>>(),
            vec![1, 2, 3],
            "{seen:?}"
        );
        assert!(seen[0].1 >= Duration::from_millis(190), "{seen:?}");
        // Nothing new: the last one stays.
        assert_eq!(l.current().unwrap().width(), 3);
        assert_eq!(l.dropped.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn no_buffer_shows_at_once_and_too_many_are_dropped() {
        let l = live(25, 0);
        l.put(pic(1));
        assert_eq!(l.current().unwrap().width(), 1);
        let l = live(25, 1);
        for w in 1..=8 {
            l.put(pic(w));
        }
        // At most buffer + 3 wait.
        assert_eq!(l.dropped.load(Ordering::Relaxed), 4);
    }

    /// Pictures at their rate, nothing drawing them: none is thrown away.
    #[test]
    fn an_input_nobody_shows_drops_nothing() {
        let l = live(50, 2);
        for w in 1..=12 {
            l.put(pic(w));
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(l.dropped.load(Ordering::Relaxed), 0);
    }
}
