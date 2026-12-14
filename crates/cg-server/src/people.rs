//! The people a tracked camera sees, so that the layers anchored behind them
//! (`Track::behind`) are cut where they are.
//!
//! A tracking input given the video input bringing its picture (`image`)
//! has two threads finding the people in each picture: MediaPipe's selfie
//! segmenter (assets/models, Apache 2.0) run at 256 × 144 on the graphics
//! card or the processor (`crate::people_net`), its edges then laid on those
//! of the picture (guided filter at 480 × 270), steadied where they only
//! flicker, then worked as the camera's `Cut` says (contour, edge). It works while a
//! channel following that camera plays a project with a graphic behind the
//! people (on air or not: its pace measured, its people there when it is
//! taken), or while its preview is looked at.
//!
//! What passes in front can also be chosen with a brush (`Foreground::Chosen`):
//! the strokes stay on the set as the camera moves (each is re-projected
//! from the camera it was painted with to the one of the picture). A person
//! touched is kept, and followed from picture to picture once out of the
//! paint; the rest of the paint is an object, its edges laid on the picture's.
//!
//! The camera can also find them otherwise (`Cut::method`), on the graphics
//! card only, with a model fetched the first time (`crate::people_models`),
//! at the size of its picture: a finer model (`Method::Fine`), or the picture
//! compared with the empty set taken beforehand (`Method::Plate`,
//! `crate::people_plate`), the built-in model where the set is not known.
//! Without the graphics card, the model or (for the set) the tracking, the
//! built-in model finds them.
//!
//! The mixer keys Strata's fill and key over the camera as before; finding
//! the people takes time, so it delays the camera by the frames it is set
//! to (`InputConfig::mixer`), and each frame shown at T is cut by the people
//! of the camera's picture of that many frames before T, whatever finds
//! them: nobody cut out (`Method::None`) is no people at the same delay. The
//! camera's tracking is late as much (the anchored graphics stay on the
//! delayed picture). The frames it needs (`Status::need`) are measured and
//! only shown. People no longer found (the picture lost, the cut out
//! failing): the last ones stand in for `HELD`, then the layers behind them
//! do as each says (`Layer::uncut`).

use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use axum::extract::{Path as UrlPath, Query, State};
use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::{Deserialize, Serialize};
use tiny_skia::{IntSize, Pixmap};

use cg_core::tracking::{follow, CameraSample, People as Found};

use crate::auth::{CurrentUser, MaybeUser};
use crate::inputs::{Cut, Foreground, InputConfig, InputKind, Inputs, Method, Stroke};
use crate::people_models::{self as models, Fetch};
use crate::people_net::{Device, Engine, Fine, FineKind, Processor};
use crate::people_plate::{Plate, PH, PW};
use crate::state::Shared;
use crate::tracking::Tracking;

const MODEL: &[u8] = include_bytes!("../../../assets/models/people.onnx");
/// The model's picture.
const IN_W: usize = 256;
const IN_H: usize = 144;
/// The people found: their edges laid on the picture at this size.
const W: usize = 480;
const H: usize = 270;
/// Pictures of people kept (the frames take the one of their time).
const KEPT: usize = 16;
/// How long the last people found stand in once no newer come.
const HELD: Duration = Duration::from_millis(500);

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

/// How the finding of the people goes, for the Camera tracking page.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Status {
    /// Finding them now.
    pub running: bool,
    /// Milliseconds a picture takes (the middle of the last ones).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ms: Option<f64>,
    /// Frames needed at the mixer (the picture coming in, its people
    /// found, the frames drawn ahead), as measured: shown only.
    pub need: u32,
    /// What finds them.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub device: Option<Device>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub message: String,
    /// What the strokes chose (`Foreground::Chosen`).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub items: Vec<Item>,
    /// What finds them now (the built-in model while the one asked for cannot).
    pub method: Method,
    /// Why not the one asked for.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub fallback: String,
    /// The model asked for, while it is fetched or could not be.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fetch: Option<Fetch>,
    /// The empty set (`Method::Plate`, or while it is taken).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plate: Option<PlateStatus>,
}

/// The empty set of a camera, for the page.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PlateStatus {
    /// Its views kept.
    pub views: usize,
    /// Taken now.
    pub capturing: bool,
    /// How much of what the camera sees now it covers (0 to 1).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub coverage: Option<f32>,
}

/// A person or an object chosen with the brush, and the strokes that chose it
/// (their places in `Cut::strokes`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Item {
    pub kind: Kind,
    pub strokes: Vec<usize>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Person,
    Object,
}

/// The people of a frame, as a camera's are found.
#[derive(Debug, Clone)]
pub enum Seen {
    Found(Arc<Found>),
    /// Nobody is cut out (`Method::None`): the layers behind them drawn whole.
    Nobody,
    /// They cannot be found now (`HELD` without new ones).
    Lost,
}

/// The cameras whose people are found.
#[derive(Default)]
pub struct People {
    cams: Mutex<HashMap<String, Arc<Cam>>>,
    /// The cameras with a picture, off ones too (theirs lost while off).
    set: Mutex<BTreeSet<String>>,
    /// The server's data (models fetched, the empty sets).
    data: PathBuf,
}

struct Cam {
    /// The video input bringing its picture.
    image: String,
    stop: AtomicBool,
    /// Last asked for (a graphic behind the people, the preview).
    asked: Mutex<Option<Instant>>,
    /// The people found, by when their picture came.
    found: Mutex<VecDeque<(Instant, Arc<Found>)>>,
    /// Milliseconds the last pictures took.
    took: Mutex<VecDeque<f64>>,
    /// Seconds between two pictures of the camera.
    period: Mutex<f64>,
    /// How far ahead of their time frames are drawn, s (the most seen).
    lead: Mutex<f64>,
    /// Frames the mixer delays the camera by, as set there (`InputConfig::mixer`).
    mixer: AtomicU32,
    /// Frames needed, as measured (the most seen for the method): shown only.
    need: AtomicU32,
    message: Mutex<String>,
    /// How they are cut out (changed while running).
    cut: Mutex<Cut>,
    /// What finds them (once started).
    device: Mutex<Option<Device>>,
    /// The newest picture found, as cut: its number, the picture, its people.
    last: Mutex<Option<Shot>>,
    /// What the strokes chose in the newest picture.
    items: Mutex<Vec<Item>>,
    /// The empty set (`Method::Plate`).
    plate: Mutex<Plate>,
    /// Its views are being taken.
    capturing: AtomicBool,
    /// One view asked for (the sweep by the head, `crate::sweep`).
    snap: Mutex<Snap>,
    /// Where the camera looked for its newest picture.
    sample: Mutex<Option<CameraSample>>,
    /// How much of that the empty set covers.
    coverage: Mutex<Option<f32>>,
    /// What finds them now, and why not the one asked for.
    using: Mutex<(Method, String)>,
}

/// One view of the empty set asked for: from a picture that comes after
/// `after`, once `skip` more came (the camera still); whether it was kept.
#[derive(Default)]
struct Snap {
    after: Option<Instant>,
    skip: u32,
    kept: Option<bool>,
}

/// A picture with its people, for the page.
#[derive(Clone)]
struct Shot {
    n: u64,
    picture: Arc<Vec<[f32; 3]>>,
    /// At the picture's size (`W` × `H`).
    found: Arc<Found>,
}

impl Cam {
    fn new(image: &str, cut: Cut, plate: Plate) -> Self {
        Self {
            image: image.to_string(),
            stop: AtomicBool::new(false),
            asked: Mutex::new(None),
            found: Mutex::new(VecDeque::new()),
            took: Mutex::new(VecDeque::new()),
            period: Mutex::new(1.0 / 50.0),
            lead: Mutex::new(0.0),
            mixer: AtomicU32::new(0),
            need: AtomicU32::new(0),
            message: Mutex::new(String::new()),
            cut: Mutex::new(cut),
            device: Mutex::new(None),
            last: Mutex::new(None),
            items: Mutex::new(Vec::new()),
            plate: Mutex::new(plate),
            capturing: AtomicBool::new(false),
            snap: Mutex::new(Snap::default()),
            sample: Mutex::new(None),
            coverage: Mutex::new(None),
            using: Mutex::new((Method::Auto, String::new())),
        }
    }

    fn say(&self, m: impl Into<String>) {
        *lock(&self.message) = m.into();
    }

    /// How they are cut out from now on (another method: what it needs
    /// measured again; the delay stays as set).
    fn set_cut(&self, cut: Cut) {
        let mut was = lock(&self.cut);
        if was.method != cut.method {
            self.need.store(0, Ordering::Relaxed);
            lock(&self.took).clear();
        }
        *was = cut;
    }

    fn ask(&self) {
        *lock(&self.asked) = Some(Instant::now());
    }

    fn wanted(&self) -> bool {
        lock(&self.asked).is_some_and(|t| t.elapsed() < Duration::from_secs(3))
    }

    /// Milliseconds a picture takes: the middle of the last ones, and nine
    /// in ten of them (once enough came: the first ones are slower).
    fn took(&self) -> Option<(f64, f64)> {
        let took = lock(&self.took);
        if took.len() < 20 {
            return None;
        }
        let mut t: Vec<f64> = took.iter().copied().collect();
        t.sort_by(f64::total_cmp);
        Some((t[t.len() / 2], t[(t.len() * 9 / 10).min(t.len() - 1)]))
    }

    /// The frames needed: the picture coming in (one frame), found, then
    /// drawn as far ahead as the outputs draw.
    fn update_need(&self) {
        let period = *lock(&self.period);
        // Before any was measured: as long as the method takes, about.
        let guess = guess(lock(&self.cut).method);
        let took = self.took().map_or(period * guess, |(_, slow)| slow / 1000.0);
        let lead = *lock(&self.lead);
        let need = 1 + ((lead + took) / period).ceil().max(1.0) as u32;
        self.need.fetch_max(need, Ordering::Relaxed);
    }

    /// Frames needed at the mixer (none when nobody is cut out).
    fn need(&self) -> u32 {
        if lock(&self.cut).method == Method::None {
            return 0;
        }
        if self.need.load(Ordering::Relaxed) == 0 {
            self.update_need();
        }
        self.need.load(Ordering::Relaxed)
    }

    /// The people of the picture taken as many frames before a frame shown
    /// at `at` as the mixer delays the camera by (whatever finds them).
    fn for_frame(&self, at: Instant) -> Seen {
        let (method, shift) = {
            let c = lock(&self.cut);
            // The shift asked for: later pictures (+) or earlier ones (−).
            (c.method, c.shift.clamp(-3, 3))
        };
        if method == Method::None {
            return Seen::Nobody;
        }
        let period = *lock(&self.period);
        let frames = (self.mixer.load(Ordering::Relaxed).max(1) as i32 - 1 - shift).max(0);
        let back = Duration::from_secs_f64(period * frames as f64);
        // Its picture came a frame after it was taken.
        let Some(want) = at.checked_sub(back) else {
            return Seen::Lost;
        };
        let found = lock(&self.found);
        let Some(newest) = found.back() else {
            return Seen::Lost;
        };
        // Nothing new for a while: the picture or the cut out stopped.
        if newest.0 + HELD < want {
            return Seen::Lost;
        }
        let half = Duration::from_secs_f64(period / 2.0);
        found
            .iter()
            .rev()
            .find(|(t, _)| *t <= want + half)
            .or(found.front())
            .map_or(Seen::Lost, |(_, f)| Seen::Found(f.clone()))
    }

    /// Wanted, cut out, and nothing found for a while (the picture or the cut out stopped).
    fn lost(&self) -> bool {
        self.wanted()
            && lock(&self.cut).method != Method::None
            && !lock(&self.found)
                .back()
                .is_some_and(|(t, _)| t.elapsed() < HELD + Duration::from_millis(500))
    }
}

/// Frames a picture takes to be cut out by `method`, about (before it is measured).
pub fn guess(method: Method) -> f64 {
    match method {
        Method::None => 0.0,
        Method::Auto => 0.8,
        Method::Fine => 1.5,
        Method::Plate => 2.0,
    }
}

/// The instant a time of the wall clock falls at.
fn instant_of(t: SystemTime) -> Instant {
    let (now, wall) = (Instant::now(), SystemTime::now());
    match t.duration_since(wall) {
        Ok(ahead) => now + ahead,
        Err(e) => now.checked_sub(e.duration()).unwrap_or(now),
    }
}

impl People {
    pub fn new(data: PathBuf) -> Self {
        Self {
            cams: Mutex::default(),
            set: Mutex::default(),
            data,
        }
    }

    /// Where a camera's empty set is kept.
    fn plate_dir(&self, id: &str) -> PathBuf {
        let safe: String = id
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' })
            .collect();
        self.data.join("people").join(safe).join("plate")
    }

    /// Finds the people of the tracking inputs that have a picture: new
    /// and changed ones start, the others stop.
    pub fn apply(&self, configs: &[InputConfig], inputs: &Arc<Inputs>, tracking: &Arc<Tracking>) {
        *lock(&self.set) = configs
            .iter()
            .filter(|c| c.kind == InputKind::Tracking && !c.image.is_empty())
            .map(|c| c.id.clone())
            .collect();
        let wanted: BTreeMap<&str, (&str, &Cut, u32)> = configs
            .iter()
            .filter(|c| c.enabled && c.kind == InputKind::Tracking && !c.image.is_empty())
            .map(|c| (c.id.as_str(), (c.image.as_str(), &c.cut, c.mixer.unwrap_or(0))))
            .collect();
        let mut cams = lock(&self.cams);
        cams.retain(|id, cam| {
            let keep = wanted
                .get(id.as_str())
                .filter(|(image, _, _)| *image == cam.image);
            match keep {
                Some((_, cut, mixer)) => {
                    cam.set_cut((*cut).clone());
                    cam.mixer.store(*mixer, Ordering::Relaxed);
                }
                None => cam.stop.store(true, Ordering::Relaxed),
            }
            keep.is_some()
        });
        for (id, (image, cut, mixer)) in wanted {
            if cams.contains_key(id) {
                continue;
            }
            let cam = Arc::new(Cam::new(image, cut.clone(), Plate::load(self.plate_dir(id))));
            cam.mixer.store(mixer, Ordering::Relaxed);
            let (c, inputs, tracking, name, data) = (
                cam.clone(),
                inputs.clone(),
                tracking.clone(),
                id.to_string(),
                self.data.clone(),
            );
            let spawned = std::thread::Builder::new()
                .name(format!("cg-people-{id}"))
                .spawn(move || run(c, inputs, tracking, name, data));
            if let Err(e) = spawned {
                cam.say(format!("cannot start: {e}"));
            }
            cams.insert(id.to_string(), cam);
        }
    }

    /// The people the cameras of a project's graphics behind the people
    /// see, for a frame shown at `shown`, and the cameras whose people
    /// cannot be found now (their picture lost, their cut out failing, off).
    pub fn for_project(
        &self,
        p: &cg_core::Project,
        shown: SystemTime,
    ) -> (BTreeMap<String, Arc<Found>>, BTreeSet<String>) {
        let cams = lock(&self.cams);
        let set = lock(&self.set);
        let mut out = BTreeMap::new();
        let mut lost = BTreeSet::new();
        if set.is_empty() {
            return (out, lost);
        }
        let lead = shown
            .duration_since(SystemTime::now())
            .map_or(0.0, |d| d.as_secs_f64());
        let at = instant_of(shown);
        // The project's camera (its tracking off: none, no cut out).
        let Some(id) = p.camera() else {
            return (out, lost);
        };
        let cam = cams.get(id);
        if let Some(cam) = cam {
            let mut l = lock(&cam.lead);
            if lead > *l {
                *l = lead;
                drop(l);
                cam.update_need();
            }
        }
        // Behind the people, fixed to the set or not: the picture alone is enough.
        let behind = p.templates.iter().any(|t| t.layers.iter().any(|l| l.is_behind()));
        if !behind {
            return (out, lost);
        }
        match cam {
            Some(cam) => {
                cam.ask();
                match cam.for_frame(at) {
                    Seen::Found(f) => {
                        out.insert(id.to_string(), f);
                    }
                    // The camera cuts nobody out: as the project says without them.
                    Seen::Nobody => {
                        lost.insert(id.to_string());
                    }
                    Seen::Lost => {
                        lost.insert(id.to_string());
                    }
                }
            }
            // Its picture set, the camera off.
            None if set.contains(id) => {
                lost.insert(id.to_string());
            }
            None => {}
        }
        (out, lost)
    }

    /// Frames camera `id` needs at the mixer for its people (0: none cut out).
    pub fn need(&self, id: &str) -> Option<u32> {
        Some(lock(&self.cams).get(id)?.need())
    }

    /// Camera `id`'s people should be found and are not (`None`: not found at all).
    pub fn lost(&self, id: &str) -> Option<bool> {
        Some(lock(&self.cams).get(id)?.lost())
    }

    pub fn status(&self, id: &str) -> Option<Status> {
        let c = lock(&self.cams).get(id)?.clone();
        let message = lock(&c.message).clone();
        let device = lock(&c.device).clone();
        let cut = lock(&c.cut).clone();
        let items = if cut.foreground == Foreground::Chosen {
            lock(&c.items).clone()
        } else {
            Vec::new()
        };
        let (method, fallback) = lock(&c.using).clone();
        let fetch = match cut.method {
            Method::None | Method::Auto => None,
            Method::Fine => models::status(&models::FINE),
            Method::Plate => models::status(&models::PLATE),
        }
        .filter(|f| *f != Fetch::Ready);
        let capturing = c.capturing.load(Ordering::Relaxed);
        let plate = (cut.method == Method::Plate || capturing).then(|| PlateStatus {
            views: lock(&c.plate).len(),
            capturing,
            coverage: *lock(&c.coverage),
        });
        Some(Status {
            items,
            method,
            fallback,
            fetch,
            plate,
            running: c.wanted(),
            ms: c.took().map(|(mid, _)| (mid * 10.0).round() / 10.0),
            need: c.need(),
            device,
            message,
        })
    }

    /// The camera's newest picture (`View::Image`), or the newest one
    /// found with its people (shown, or over a band as a graphic behind
    /// them would be), and the number of that picture.
    pub fn preview(&self, id: &str, inputs: &Inputs, view: View) -> Option<(u64, Pixmap)> {
        let cam = lock(&self.cams).get(id)?.clone();
        // Nobody cut out: the picture as it is.
        let view = match view {
            View::Cut | View::Result if lock(&cam.cut).method == Method::None => View::Image,
            View::People if lock(&cam.cut).method == Method::None => return None,
            v => v,
        };
        if view != View::Image {
            cam.ask();
        }
        let (n, rgb, found) = match view {
            View::Image => {
                let (n, pic, _) = inputs.latest_at(&cam.image)?;
                (n, Arc::new(shrink(&pic, W, H)), None)
            }
            View::Plate => {
                // The empty set as the camera sees it now, dark where it is not known.
                let (n, _, _) = inputs.latest_at(&cam.image)?;
                let sample = (*lock(&cam.sample))?;
                let (rgb, known) = lock(&cam.plate).render(&sample, W, H);
                let shown = rgb
                    .iter()
                    .zip(&known)
                    .enumerate()
                    .map(|(i, (p, k))| {
                        let off = if (i % W / 12 + i / W / 12).is_multiple_of(2) { 0.16 } else { 0.1 };
                        p.map(|c| c * k + off * (1.0 - k))
                    })
                    .collect();
                (n, Arc::new(shown), None)
            }
            _ => {
                let shot = lock(&cam.last).clone()?;
                (shot.n, shot.picture, Some(shot.found))
            }
        };
        let mut data = Vec::with_capacity(W * H * 4);
        let byte = |v: f32| (v * 255.0).round().clamp(0.0, 255.0) as u8;
        for (i, p) in rgb.iter().enumerate() {
            let m = found.as_ref().map_or(1.0, |f| f.data[i] as f32 / 255.0);
            let px = match view {
                View::Image | View::Plate => *p,
                View::People => {
                    // Premultiplied, as a pixmap holds it.
                    data.extend_from_slice(&[byte(p[0] * m), byte(p[1] * m), byte(p[2] * m), byte(m)]);
                    continue;
                }
                View::Cut => {
                    // The people as they are, the rest darker and tinted.
                    let k = 0.28 + 0.72 * m;
                    let tint = (1.0 - k) * 0.25;
                    [p[0] * k + 0.35 * tint, p[1] * k, p[2] * k + 0.63 * tint]
                }
                View::Result => {
                    let band = band(i % W, i / W).map_or(*p, |b| {
                        let a = b[3];
                        [
                            p[0] * (1.0 - a) + b[0] * a,
                            p[1] * (1.0 - a) + b[1] * a,
                            p[2] * (1.0 - a) + b[2] * a,
                        ]
                    });
                    [
                        p[0] * m + band[0] * (1.0 - m),
                        p[1] * m + band[1] * (1.0 - m),
                        p[2] * m + band[2] * (1.0 - m),
                    ]
                }
            };
            data.extend_from_slice(&[byte(px[0]), byte(px[1]), byte(px[2]), 255]);
        }
        Some((
            n,
            Pixmap::from_vec(data, IntSize::from_wh(W as u32, H as u32)?)?,
        ))
    }

    /// Camera `id`'s newest picture and the people found in it (`W` × `H`;
    /// none found while it cuts nobody out), its number: for a graphic drawn
    /// over it as on air (`keyed`).
    pub fn shot(&self, id: &str, inputs: &Inputs) -> Option<Still> {
        let cam = lock(&self.cams).get(id)?.clone();
        if lock(&cam.cut).method == Method::None {
            let (n, pic, _) = inputs.latest_at(&cam.image)?;
            return Some(Still {
                n,
                picture: Arc::new(shrink(&pic, W, H)),
                found: None,
            });
        }
        cam.ask();
        let last = lock(&cam.last).clone()?;
        Some(Still {
            n: last.n,
            picture: last.picture,
            found: Some(last.found),
        })
    }

    /// The number of the picture `view` would show of camera `id` now (none:
    /// no picture); asking keeps its people found.
    pub fn frame_number(&self, id: &str, inputs: &Inputs, view: View) -> Option<u64> {
        let cam = lock(&self.cams).get(id)?.clone();
        let none = lock(&cam.cut).method == Method::None;
        match view {
            View::Image | View::Plate => inputs.latest_at(&cam.image).map(|(n, _, _)| n),
            View::Cut | View::Result if none => inputs.latest_at(&cam.image).map(|(n, _, _)| n),
            View::People if none => None,
            _ => {
                cam.ask();
                lock(&cam.last).as_ref().map(|s| s.n)
            }
        }
    }

    /// Settings tried on a running camera, before they are saved.
    pub fn try_cut(&self, id: &str, cut: Cut) -> bool {
        let Some(cam) = lock(&self.cams).get(id).cloned() else {
            return false;
        };
        cam.set_cut(cut);
        true
    }

    /// Starts or stops taking the camera's empty set, or forgets it; false
    /// when its people are not found.
    pub fn plate(&self, id: &str, act: PlateAct) -> bool {
        let Some(cam) = lock(&self.cams).get(id).cloned() else {
            return false;
        };
        match act {
            PlateAct::Start => {
                cam.ask();
                cam.capturing.store(true, Ordering::Relaxed);
            }
            PlateAct::Stop => cam.capturing.store(false, Ordering::Relaxed),
            PlateAct::Clear => {
                cam.capturing.store(false, Ordering::Relaxed);
                lock(&cam.plate).clear();
                *lock(&cam.coverage) = None;
            }
        }
        true
    }

    /// Whether camera `id`'s people are found (it has a picture).
    pub fn has(&self, id: &str) -> bool {
        lock(&self.cams).contains_key(id)
    }

    /// One view of the empty set from the picture `frames` pictures from
    /// now: whether it was kept (not when what it sees is known); Err when
    /// none came within `wait`.
    pub fn snap(&self, id: &str, frames: u32, wait: Duration) -> Result<bool, ()> {
        let cam = lock(&self.cams).get(id).cloned().ok_or(())?;
        *lock(&cam.snap) = Snap {
            after: Some(Instant::now()),
            skip: frames,
            kept: None,
        };
        let until = Instant::now() + wait;
        while Instant::now() < until {
            cam.ask();
            if let Some(k) = lock(&cam.snap).kept {
                *lock(&cam.snap) = Snap::default();
                return Ok(k);
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        *lock(&cam.snap) = Snap::default();
        Err(())
    }

    /// The camera's empty set as a grid of the directions swept, whether it
    /// is being taken, its views, how much of the view now it covers.
    pub fn plate_cover(&self, id: &str) -> Option<PlateCover> {
        let cam = lock(&self.cams).get(id).cloned()?;
        let now = *lock(&cam.sample);
        let (cover, views) = {
            let plate = lock(&cam.plate);
            (plate.cover(now.as_ref()), plate.len())
        };
        let coverage = *lock(&cam.coverage);
        Some(PlateCover {
            cover,
            capturing: cam.capturing.load(Ordering::Relaxed),
            views,
            coverage,
            sweep: None,
        })
    }

    /// Stops every camera (the server stops).
    pub fn stop(&self) {
        for c in lock(&self.cams).values() {
            c.stop.store(true, Ordering::Relaxed);
        }
    }
}

impl Drop for People {
    fn drop(&mut self) {
        self.stop();
    }
}

/// What the preview shows.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum View {
    /// The camera's picture.
    Image,
    /// The people found, the rest darker.
    #[default]
    Cut,
    /// The people over a band, as over a graphic behind them.
    Result,
    /// The empty set as the camera sees it now (`Method::Plate`).
    Plate,
    /// The people alone, the rest transparent (PNG: the Designer's set).
    People,
}

/// What is done with a camera's empty set.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PlateAct {
    Start,
    Stop,
    Clear,
}

/// A lower third band in the bottom left of the picture (RGBA), where a
/// graphic behind the people would be.
fn band(x: usize, y: usize) -> Option<[f32; 4]> {
    let (u, v) = (x as f32 / W as f32, y as f32 / H as f32);
    if !(0.03..0.63).contains(&u) || !(0.69..0.88).contains(&v) {
        return None;
    }
    if v < 0.70 {
        return Some([1.0, 0.42, 0.1, 1.0]);
    }
    // Two lines of "text".
    let line = |top: f32, bottom: f32, right: f32| {
        (top..bottom).contains(&v) && (0.06..right).contains(&u)
    };
    if line(0.735, 0.79, 0.42) || line(0.815, 0.845, 0.3) {
        return Some([0.92, 0.94, 1.0, 1.0]);
    }
    Some([0.06, 0.09, 0.25, 0.92])
}

/// A picture on its way: made smaller, the people found roughly.
struct Rough {
    /// When the camera's picture came, when its finding started.
    came: Instant,
    started: Instant,
    picture: Vec<[f32; 3]>,
    people: Vec<f32>,
    /// Where the camera looked when it was taken.
    camera: Option<CameraSample>,
    /// Found by a model fetched on demand, at the picture's size.
    fine: Option<Finer>,
}

/// The people found by a model fetched on demand (`Method::Fine`, `Plate`).
struct Finer {
    w: usize,
    h: usize,
    alpha: Vec<f32>,
    /// How known the empty set is at each point (`Method::Plate`): the
    /// built-in model's people where it is not.
    known: Option<Vec<f32>>,
}

/// The model fetched on demand a camera runs, and why it could not.
#[derive(Default)]
struct FineState {
    net: Option<(Method, Fine)>,
    /// It could not be made: tried again a while after.
    failed: Option<(Method, String, Instant)>,
    /// Pictures since the coverage of the empty set was last measured.
    since: u32,
    /// The size `Method::Fine` takes (`FINE_SIZES`): smaller while it is
    /// slower than the camera.
    step: usize,
    /// Milliseconds its last pictures took.
    took: VecDeque<f64>,
}

/// The largest picture the empty set's model is given.
const FINE_MAX_W: usize = 1920;
/// The sizes `Method::Fine` finds the people at (multiples of 32), the
/// largest first.
const FINE_SIZES: [(usize, usize); 3] = [(960, 544), (768, 448), (512, 288)];

/// One camera's threads, while its people are wanted: one finds them
/// roughly in each new picture (and finely, when asked), the other lays
/// their edges on the picture's meanwhile (two pictures at a time: 50 a
/// second on a processor).
fn run(cam: Arc<Cam>, inputs: Arc<Inputs>, tracking: Arc<Tracking>, id: String, data: PathBuf) {
    let (send, edges) = std::sync::mpsc::sync_channel::<Rough>(1);
    let c = cam.clone();
    let spawned = std::thread::Builder::new()
        .name("cg-people-edges".into())
        .spawn(move || refine_all(&c, edges));
    if let Err(e) = spawned {
        return cam.say(format!("cannot start: {e}"));
    }
    let mut last = None;
    let mut came: Option<Instant> = None;
    // The model, on what the camera asks for (made again when that changes).
    let mut engine: Option<(Processor, Engine)> = None;
    let mut fine = FineState::default();
    while !cam.stop.load(Ordering::Relaxed) {
        if !cam.wanted() || lock(&cam.cut).method == Method::None {
            if lock(&cam.cut).method == Method::None {
                *lock(&cam.using) = (Method::None, String::new());
            }
            std::thread::sleep(Duration::from_millis(50));
            continue;
        }
        let asked = lock(&cam.cut).processor;
        if engine.as_ref().is_none_or(|(p, _)| *p != asked) {
            engine = None;
            match Engine::new(MODEL, IN_W, IN_H, asked) {
                Ok(e) => {
                    *lock(&cam.device) = Some(e.device.clone());
                    // The first pictures on another device are not its pace.
                    lock(&cam.took).clear();
                    engine = Some((asked, e));
                }
                Err(e) => {
                    cam.say(e);
                    std::thread::sleep(Duration::from_millis(500));
                    continue;
                }
            }
        }
        let Some((_, net)) = engine.as_mut() else {
            continue;
        };
        let Some((n, pic, at)) = inputs.latest_at(&cam.image) else {
            cam.say("No picture");
            std::thread::sleep(Duration::from_millis(100));
            continue;
        };
        if Some(n) == last {
            std::thread::sleep(Duration::from_millis(2));
            continue;
        }
        last = Some(n);
        // The camera's pace, from when its pictures come.
        if let Some(c) = came.filter(|c| at > *c) {
            let d = (at - c).as_secs_f64();
            if (0.005..0.2).contains(&d) {
                let mut p = lock(&cam.period);
                *p = *p * 0.95 + d * 0.05;
            }
        }
        came = Some(at);
        let started = Instant::now();
        let picture = shrink(&pic, W, H);
        let camera = tracking.filmed(&id, at, *lock(&cam.period));
        *lock(&cam.sample) = camera;
        plate_views(&cam, &pic, at, camera.as_ref(), &mut fine);
        match rough(net, &picture) {
            Ok(people) => {
                let finer = finely(&cam, &data, &mut fine, &pic, &picture, camera.as_ref());
                let r = Rough {
                    came: at,
                    started,
                    picture,
                    people,
                    camera,
                    fine: finer,
                };
                if send.send(r).is_err() {
                    break;
                }
            }
            Err(e) => {
                cam.say(format!("{e}"));
                std::thread::sleep(Duration::from_millis(200));
            }
        }
    }
}

/// The empty set: the picture kept as a view while it is taken (or the
/// one asked for, `People::snap`), and how much of what the camera sees it
/// covers (every tenth picture).
fn plate_views(cam: &Cam, pic: &Pixmap, at: Instant, camera: Option<&CameraSample>, st: &mut FineState) {
    let capturing = cam.capturing.load(Ordering::Relaxed);
    // The view asked for: this picture?
    let snap = {
        let mut sn = lock(&cam.snap);
        match sn.after {
            Some(after) if at > after && sn.kept.is_none() && camera.is_some() => {
                if sn.skip > 0 {
                    sn.skip -= 1;
                    false
                } else {
                    true
                }
            }
            _ => false,
        }
    };
    if !capturing && !snap && lock(&cam.cut).method != Method::Plate {
        return;
    }
    let Some(sample) = camera else {
        *lock(&cam.coverage) = None;
        return;
    };
    if capturing || snap {
        let kept = lock(&cam.plate).offer(&shrink(pic, PW, PH), sample);
        if snap {
            lock(&cam.snap).kept = Some(kept);
        }
    }
    st.since += 1;
    if capturing || st.since >= 10 || lock(&cam.coverage).is_none() {
        st.since = 0;
        let c = lock(&cam.plate).coverage(sample);
        *lock(&cam.coverage) = Some(c);
    }
}

/// The people as the model fetched on demand finds them, when the camera
/// asks for one and it can (else why not, for the page).
fn finely(
    cam: &Cam,
    data: &std::path::Path,
    st: &mut FineState,
    pic: &Pixmap,
    picture: &[[f32; 3]],
    camera: Option<&CameraSample>,
) -> Option<Finer> {
    let method = lock(&cam.cut).method;
    let r = if matches!(method, Method::Auto | Method::None) {
        st.net = None;
        Err(String::new())
    } else {
        fine_find(cam, data, st, method, pic, picture, camera)
    };
    match r {
        Ok(f) => {
            *lock(&cam.using) = (method, String::new());
            Some(f)
        }
        Err(why) => {
            *lock(&cam.using) = (Method::Auto, why);
            None
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn fine_find(
    cam: &Cam,
    data: &std::path::Path,
    st: &mut FineState,
    method: Method,
    pic: &Pixmap,
    picture: &[[f32; 3]],
    camera: Option<&CameraSample>,
) -> Result<Finer, String> {
    let (model, kind) = match method {
        Method::Plate => (&models::PLATE, FineKind::Plate),
        _ => (&models::FINE, FineKind::Image),
    };
    // Before the model: the set must be known where the camera looks.
    ahead(method, camera.is_some(), lock(&cam.plate).len())?;
    let sample = match kind {
        FineKind::Plate => camera.copied(),
        FineKind::Image => None,
    };
    let file = models::get(data, model).map_err(fetch_why)?;
    if st.net.as_ref().is_none_or(|(m, _)| *m != method) {
        st.net = None;
        if let Some((m, why, when)) = &st.failed {
            if *m == method && when.elapsed() < Duration::from_secs(30) {
                return Err(why.clone());
            }
        }
        match Fine::new(&file, kind) {
            Ok(f) => {
                *lock(&cam.device) = Some(f.device.clone());
                lock(&cam.took).clear();
                st.failed = None;
                st.net = Some((method, f));
            }
            Err(e) => {
                st.failed = Some((method, e.clone(), Instant::now()));
                return Err(e);
            }
        }
    }
    let Some((_, net)) = st.net.as_mut() else {
        return Err(String::new());
    };
    let (pw, ph) = (pic.width() as usize, pic.height() as usize);
    let (w, h) = match kind {
        FineKind::Image => FINE_SIZES[st.step.min(FINE_SIZES.len() - 1)],
        // At most `FINE_MAX_W` across, an even size.
        FineKind::Plate if pw > FINE_MAX_W => (FINE_MAX_W, (ph * FINE_MAX_W / pw) & !1),
        FineKind::Plate => (pw & !1, ph & !1),
    };
    if w < 64 || h < 64 {
        return Err("The picture is too small".into());
    }
    let rgb = if (w, h) == (pw, ph) { exact(pic) } else { shrink(pic, w, h) };
    let (bgr, known) = match sample {
        Some(s) => {
            let (set, known) = lock(&cam.plate).render(&s, PW, PH);
            // Its light brought to the picture's, where nobody was before.
            let small = shrink_rgb(&set, PW, PH, W, H);
            let small_known = shrink_gray(&known, PW, PH, W, H);
            let before: Option<Vec<f32>> = lock(&cam.last)
                .as_ref()
                .map(|s| s.found.data.iter().map(|v| *v as f32 / 255.0).collect());
            let gains = crate::people_plate::light(picture, &small, &small_known, before.as_deref());
            let set: Vec<[f32; 3]> = set
                .iter()
                .map(|p| [0, 1, 2].map(|c| (p[c] * gains[c].0 + gains[c].1).clamp(0.0, 1.0)))
                .collect();
            let known = stretch(&known, PW, PH, w, h);
            if known.iter().all(|k| *k < 0.5) {
                return Err("The empty set is not known where the camera looks".into());
            }
            (Some(planar(&stretch_rgb(&set, PW, PH, w, h))), Some(known))
        }
        None => (None, None),
    };
    let t0 = Instant::now();
    let alpha = net.run(planar(&rgb), bgr, w, h).map_err(|e| e.to_string())?;
    // Slower than the camera: a smaller size from now on.
    if kind == FineKind::Image {
        st.took.push_back(t0.elapsed().as_secs_f64() * 1000.0);
        if st.took.len() >= 20 {
            let mut t: Vec<f64> = st.took.drain(..).collect();
            t.sort_by(f64::total_cmp);
            let period = *lock(&cam.period) * 1000.0;
            if t[t.len() / 2] > period * 0.8 && st.step + 1 < FINE_SIZES.len() {
                st.step += 1;
                tracing::info!("people: finer model at {:?} (slower than the camera)", FINE_SIZES[st.step]);
            }
        }
    }
    Ok(Finer { w, h, alpha, known })
}

/// Why the model asked for cannot be tried now (the built-in one finds the
/// people meanwhile, `Status::fallback`): the empty set wants the tracking
/// and views of it; the built-in one and none want nothing more.
fn ahead(method: Method, tracked: bool, views: usize) -> Result<(), String> {
    match method {
        Method::None | Method::Auto => Err(String::new()),
        Method::Fine => Ok(()),
        Method::Plate if !tracked => Err("No tracking".into()),
        Method::Plate if views == 0 => Err("No picture of the empty set".into()),
        Method::Plate => Ok(()),
    }
}

/// Why a model fetched on demand is not there.
fn fetch_why(f: Fetch) -> String {
    match f {
        Fetch::Failed { error } => error,
        _ => "The model is being fetched".to_string(),
    }
}

/// A picture at its size, RGB from 0 to 1.
fn exact(pic: &Pixmap) -> Vec<[f32; 3]> {
    pic.data()
        .as_chunks::<4>()
        .0
        .iter()
        .map(|p| [p[0] as f32 / 255.0, p[1] as f32 / 255.0, p[2] as f32 / 255.0])
        .collect()
}

/// RGB points, colour by colour (a model's input).
fn planar(rgb: &[[f32; 3]]) -> Vec<f32> {
    let n = rgb.len();
    let mut x = vec![0f32; 3 * n];
    for (i, p) in rgb.iter().enumerate() {
        x[i] = p[0];
        x[n + i] = p[1];
        x[2 * n + i] = p[2];
    }
    x
}

/// The second thread: each picture's people, their edges laid, kept for the frames.
fn refine_all(cam: &Cam, pictures: std::sync::mpsc::Receiver<Rough>) {
    let mut prev: Option<(Instant, Vec<f32>, Option<Vec<f32>>)> = None;
    let mut chosen = Chosen::default();
    for (n, r) in (1u64..).zip(pictures) {
        // Steadied with the picture before only when it came just before.
        let before = prev
            .as_ref()
            .filter(|(at, _, _)| r.came.saturating_duration_since(*at) < Duration::from_millis(200));
        let cut = lock(&cam.cut).clone();
        let out = refine(
            &r.picture,
            &r.people,
            r.fine.as_ref(),
            before.map(|(_, m, _)| m.as_slice()),
            before.and_then(|(_, _, f)| f.as_deref()),
            &cut,
            r.camera.as_ref(),
            &mut chosen,
        );
        prev = Some((r.came, out.mask, out.fine));
        *lock(&cam.items) = chosen.items.clone();
        let found = Arc::new(out.found);
        *lock(&cam.last) = Some(Shot {
            n,
            picture: Arc::new(r.picture),
            found: out.small.map_or_else(|| found.clone(), Arc::new),
        });
        let mut f = lock(&cam.found);
        f.push_back((r.came, found));
        while f.len() > KEPT {
            f.pop_front();
        }
        drop(f);
        let mut took = lock(&cam.took);
        took.push_back(r.started.elapsed().as_secs_f64() * 1000.0);
        while took.len() > 100 {
            took.pop_front();
        }
        drop(took);
        cam.update_need();
        cam.say("");
    }
}

/// The people of a picture (and how much of a person each point is, for
/// the next one).
#[cfg(test)]
fn find(net: &mut Engine, pic: &Pixmap, prev: Option<&[f32]>) -> anyhow::Result<(Found, Vec<f32>)> {
    let picture = shrink(pic, W, H);
    let people = rough(net, &picture)?;
    let out = refine(
        &picture,
        &people,
        None,
        prev,
        None,
        &Cut::default(),
        None,
        &mut Chosen::default(),
    );
    Ok((out.found, out.mask))
}

/// How much of a person each point of the model's picture is.
fn rough(net: &mut Engine, picture: &[[f32; 3]]) -> anyhow::Result<Vec<f32>> {
    // The model's picture: RGB from 0 to 1, colour by colour.
    let small = shrink_rgb(picture, W, H, IN_W, IN_H);
    let n = IN_W * IN_H;
    let people = net.run(planar(&small), IN_W, IN_H)?;
    if people.len() != n {
        anyhow::bail!("the model gave {} points", people.len());
    }
    Ok(people)
}

/// A picture's people, refined.
struct Refined {
    /// For the frames: at the picture's size (`W` × `H`), or the fine model's.
    found: Found,
    /// At the picture's size, for the page, when `found` is not.
    small: Option<Found>,
    /// Before it was worked, for the next picture: at `W` × `H`, and at the
    /// fine model's size.
    mask: Vec<f32>,
    fine: Option<Vec<f32>>,
}

/// Steadied: at 60, half the one before where they differ by less than 0.2
/// (where an edge moves, as found: no trail).
fn steady(mask: &mut [f32], prev: Option<&[f32]>, steady: f32) {
    let steady = steady.clamp(0.0, 100.0);
    if let Some(prev) = prev.filter(|p| p.len() == mask.len() && steady > 0.0) {
        let (near, k) = (steady / 300.0, (steady / 120.0).min(0.85));
        for (m, p) in mask.iter_mut().zip(prev) {
            if (*m - p).abs() < near {
                *m += (p - *m) * k;
            }
        }
    }
}

fn found_of(m: &[f32], w: usize, h: usize) -> Found {
    Found {
        width: w as u32,
        height: h as u32,
        data: m
            .iter()
            .map(|v| (v.clamp(0.0, 1.0) * 255.0).round() as u8)
            .collect(),
    }
}

/// The people's edges laid on those of the picture (or as the fine model
/// found them), steadied where they only flicker since `prev`, kept to what
/// was painted when it is chosen (`camera`: where the picture was taken
/// from), then worked as `cut` says. The masks before that are given back
/// for the next one.
#[allow(clippy::too_many_arguments)]
fn refine(
    picture: &[[f32; 3]],
    people: &[f32],
    fine: Option<&Finer>,
    prev: Option<&[f32]>,
    prev_fine: Option<&[f32]>,
    cut: &Cut,
    camera: Option<&CameraSample>,
    chosen: &mut Chosen,
) -> Refined {
    let guide: Vec<f32> = picture
        .iter()
        .map(|p| 0.299 * p[0] + 0.587 * p[1] + 0.114 * p[2])
        .collect();
    let rough = stretch(people, IN_W, IN_H, W, H);
    let built_in = guided(&guide, &rough, W, H, 4, 1e-3);
    // The fine model's, the built-in one's where the empty set is not known.
    let fine = fine.map(|f| {
        let mut a = f.alpha.clone();
        if let Some(known) = &f.known {
            let other = stretch(&built_in, W, H, f.w, f.h);
            for ((a, k), o) in a.iter_mut().zip(known).zip(&other) {
                *a = *a * k + o * (1.0 - k);
            }
        }
        (a, f.w, f.h)
    });
    let mut mask = match &fine {
        Some((a, w, h)) => shrink_gray(a, *w, *h, W, H),
        None => built_in,
    };
    steady(&mut mask, prev, cut.steady);
    let worked = match cut.foreground {
        Foreground::All => {
            *chosen = Chosen::default();
            work(&mask, cut, W, H)
        }
        Foreground::Chosen => work(&chosen.pick(&guide, &mask, &cut.strokes, camera), cut, W, H),
    };
    let small = found_of(&worked, W, H);
    match fine {
        // Every person: at the fine model's size.
        Some((mut a, w, h)) if cut.foreground == Foreground::All => {
            steady(&mut a, prev_fine, cut.steady);
            let found = found_of(&work(&a, cut, w, h), w, h);
            Refined {
                found,
                small: Some(small),
                mask,
                fine: Some(a),
            }
        }
        _ => Refined {
            found: small,
            small: None,
            mask,
            fine: None,
        },
    }
}

/// The mask (`w` × `h`) as the camera's settings say: its edge moved, made
/// sharper or softer.
fn work(mask: &[f32], cut: &Cut, w: usize, h: usize) -> Vec<f32> {
    let mut m: Vec<f32> = mask.iter().map(|v| v.clamp(0.0, 1.0)).collect();
    // Contour: points of a 1920-wide picture, at this size.
    let by = cut.contour.clamp(-10.0, 10.0) * w as f32 / 1920.0;
    if by.abs() > 0.01 {
        m = grown(&m, w, h, by);
    }
    let edge = cut.edge.clamp(0.0, 100.0);
    if edge < 40.0 {
        // Sharper: the half way point stays, the slope steepens.
        let s = 0.08 + 0.92 * edge / 40.0;
        for v in &mut m {
            *v = ((*v - 0.5) / s + 0.5).clamp(0.0, 1.0);
        }
    } else if edge > 40.0 {
        // Softer: as much of the picture whatever its size.
        let r = ((edge - 40.0) / 60.0 * 4.0 * w as f32 / W as f32).round() as usize;
        if r > 0 {
            m = boxed(&m, w, h, r);
        }
    }
    m
}

/// What the strokes chose, from picture to picture.
#[derive(Default)]
struct Chosen {
    /// Whether each stroke was painted on a person, by its print, as first seen.
    on_person: HashMap<u64, bool>,
    /// The people kept in the picture before, grown a little: which one each point is (0: none).
    people: Vec<u32>,
    /// The prints of the strokes that chose each of them.
    chose: Vec<BTreeSet<u64>>,
    /// For the page.
    items: Vec<Item>,
}

/// How far the people kept are looked for in the next picture, points.
const FOLLOWED: f32 = 6.0;
/// How far around a person kept their soft edge is kept, points.
const AROUND: f32 = 3.0;
/// No stroke there.
const NONE: u32 = u32::MAX;

impl Chosen {
    /// The mask kept to what the strokes chose (seen from `camera`): the
    /// people they touch or touched, the objects painted, their edges laid
    /// on those of the picture (`guide`).
    fn pick(
        &mut self,
        guide: &[f32],
        mask: &[f32],
        strokes: &[Stroke],
        camera: Option<&CameraSample>,
    ) -> Vec<f32> {
        let n = W * H;
        let prints: Vec<u64> = strokes.iter().map(print).collect();
        let covered: Vec<Vec<u32>> = strokes.iter().map(|s| raster(s, camera)).collect();
        let person: Vec<bool> = mask.iter().map(|v| *v > 0.5).collect();
        // What each stroke was painted on, as first seen.
        self.on_person.retain(|p, _| prints.contains(p));
        for ((s, p), c) in strokes.iter().zip(&prints).zip(&covered) {
            if !s.erase && !c.is_empty() && !self.on_person.contains_key(p) {
                let on = c.iter().filter(|i| person[**i as usize]).count();
                self.on_person.insert(*p, on * 2 >= c.len());
            }
        }
        let is_person: Vec<bool> = strokes
            .iter()
            .zip(&prints)
            .map(|(s, p)| !s.erase && self.on_person.get(p) == Some(&true))
            .collect();
        // The stroke seen at each point (none where erased).
        let mut top = vec![NONE; n];
        for (k, (s, c)) in strokes.iter().zip(&covered).enumerate() {
            let v = if s.erase { NONE } else { k as u32 };
            for i in c {
                top[*i as usize] = v;
            }
        }
        let mut seen = vec![0usize; strokes.len()];
        for k in top.iter().filter(|k| **k != NONE) {
            seen[*k as usize] += 1;
        }
        // Rubbed out entirely (out of the picture is not).
        let erased = |k: usize| !covered[k].is_empty() && seen[k] == 0;
        let painted: BTreeSet<u64> = (0..strokes.len())
            .filter(|k| is_person[*k] && !erased(*k))
            .map(|k| prints[k])
            .collect();

        // The people: those a stroke on a person touches, and those kept
        // before that they overlap.
        let (part, count) = parts(&person, W, H);
        let mut chose = vec![BTreeSet::<u64>::new(); count as usize + 1];
        let mut was = BTreeSet::new();
        for i in 0..n {
            let c = part[i] as usize;
            if c == 0 {
                continue;
            }
            let k = top[i];
            if k != NONE && is_person[k as usize] {
                chose[c].insert(prints[k as usize]);
            }
            if let Some(b) = self.people.get(i).filter(|b| **b != 0) {
                was.insert((c, *b as usize - 1));
            }
        }
        for (c, b) in was {
            if let Some(before) = self.chose.get(b) {
                chose[c].extend(before.intersection(&painted).copied());
            }
        }
        let mut kept = vec![0u32; count as usize + 1];
        let mut sets = Vec::new();
        for (c, set) in chose.into_iter().enumerate().skip(1) {
            if !set.is_empty() {
                sets.push(set);
                kept[c] = sets.len() as u32;
            }
        }
        let labels: Vec<f32> = part.iter().map(|c| kept[*c as usize] as f32).collect();
        let member: Vec<f32> = labels.iter().map(|l| l.min(1.0)).collect();
        let near = grown(&member, W, H, AROUND);
        let mut out: Vec<f32> = mask.iter().zip(&near).map(|(m, k)| m * k).collect();
        self.people = grown(&labels, W, H, FOLLOWED)
            .iter()
            .map(|l| l.round() as u32)
            .collect();

        // The objects: what is painted off the people, its edges laid on the picture's.
        let mut objects = vec![0f32; n];
        let mut any = false;
        for (i, o) in objects.iter_mut().enumerate() {
            let k = top[i];
            if k != NONE && !is_person[k as usize] && !person[i] {
                *o = 1.0;
                any = true;
            }
        }
        // The strokes of each person kept, and of each object found, go together.
        let mut together: Vec<Vec<usize>> = sets
            .iter()
            .map(|set| {
                (0..strokes.len())
                    .filter(|k| set.contains(&prints[*k]))
                    .collect()
            })
            .collect();
        if any {
            let laid = guided(guide, &objects, W, H, 16, 1e-3);
            for (o, v) in objects.iter_mut().zip(laid) {
                let s = ((v - 0.35) / 0.3).clamp(0.0, 1.0);
                *o = s * s * (3.0 - 2.0 * s);
            }
            for (o, v) in out.iter_mut().zip(&objects) {
                *o = o.max(*v);
            }
            let found: Vec<bool> = objects.iter().map(|v| *v > 0.5).collect();
            let (part, count) = parts(&found, W, H);
            let mut of = vec![Vec::new(); count as usize + 1];
            for (k, c) in covered.iter().enumerate() {
                if strokes[k].erase || is_person[k] {
                    continue;
                }
                let mut most: HashMap<u32, usize> = HashMap::new();
                for i in c.iter().filter(|i| top[**i as usize] == k as u32) {
                    *most.entry(part[*i as usize]).or_default() += 1;
                }
                let best = most
                    .into_iter()
                    .filter(|(p, _)| *p != 0)
                    .max_by_key(|(p, m)| (*m, std::cmp::Reverse(*p)));
                if let Some((p, _)) = best {
                    of[p as usize].push(k);
                }
            }
            together.extend(of.into_iter().filter(|ks| ks.len() > 1));
        }

        self.items = items(strokes, &covered, &is_person, &together, &erased);
        self.chose = sets;
        out
    }
}

/// What the page lists: the strokes that touch (of a kind), those `together`
/// (on the same person or object), each eraser with the paint it rubs out most.
fn items(
    strokes: &[Stroke],
    covered: &[Vec<u32>],
    is_person: &[bool],
    together: &[Vec<usize>],
    erased: &dyn Fn(usize) -> bool,
) -> Vec<Item> {
    let mut up: Vec<usize> = (0..strokes.len()).collect();
    fn root(up: &mut [usize], mut k: usize) -> usize {
        while up[k] != k {
            up[k] = up[up[k]];
            k = up[k];
        }
        k
    }
    fn join(up: &mut [usize], a: usize, b: usize) {
        let (a, b) = (root(up, a), root(up, b));
        up[a.max(b)] = a.min(b);
    }
    let n = W * H;
    let (mut first_person, mut first_object, mut last) =
        (vec![NONE; n], vec![NONE; n], vec![NONE; n]);
    for (k, (s, c)) in strokes.iter().zip(covered).enumerate() {
        if s.erase {
            let mut rubbed: HashMap<u32, usize> = HashMap::new();
            for i in c {
                let j = last[*i as usize];
                if j != NONE {
                    *rubbed.entry(j).or_default() += 1;
                }
            }
            if let Some((j, _)) = rubbed
                .into_iter()
                .max_by_key(|(j, m)| (*m, std::cmp::Reverse(*j)))
            {
                join(&mut up, k, j as usize);
            }
            continue;
        }
        let first = if is_person[k] {
            &mut first_person
        } else {
            &mut first_object
        };
        for i in c {
            let i = *i as usize;
            if first[i] == NONE {
                first[i] = k as u32;
            } else {
                join(&mut up, k, first[i] as usize);
            }
            last[i] = k as u32;
        }
    }
    for ks in together {
        for w in ks.windows(2) {
            join(&mut up, w[0], w[1]);
        }
    }
    let mut groups: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
    for k in 0..strokes.len() {
        let r = root(&mut up, k);
        groups.entry(r).or_default().push(k);
    }
    let mut out: Vec<Item> = groups
        .into_values()
        .filter(|g| g.iter().any(|k| !strokes[*k].erase && !erased(*k)))
        .map(|g| Item {
            kind: if g.iter().any(|k| is_person[*k]) {
                Kind::Person
            } else {
                Kind::Object
            },
            strokes: g,
        })
        .collect();
    out.sort_by_key(|i| (i.kind == Kind::Object, i.strokes[0]));
    out
}

/// A stroke's print: the same stroke has the same, wherever it is in the list.
fn print(s: &Stroke) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    s.erase.hash(&mut h);
    s.size.to_bits().hash(&mut h);
    for p in &s.points {
        p[0].to_bits().hash(&mut h);
        p[1].to_bits().hash(&mut h);
    }
    h.finish()
}

/// The points of the picture (`W` × `H`) a stroke covers, seen from
/// `camera` (where its anchor is seen now; as painted without either).
fn raster(s: &Stroke, camera: Option<&CameraSample>) -> Vec<u32> {
    let (w, h) = (W as f64, H as f64);
    let radius = s.size.max(0.0) as f64 * w / 2.0;
    let at: Vec<[f64; 3]> = s
        .points
        .iter()
        .filter_map(|p| {
            let (x, y) = (p[0] as f64 * w, p[1] as f64 * h);
            match (&s.anchor, camera) {
                (Some(a), Some(c)) => {
                    follow(a, c, w, h, x, y).map(|(dx, dy, k)| [x + dx, y + dy, radius * k])
                }
                _ => Some([x, y, radius]),
            }
        })
        .collect();
    let mut on = vec![false; W * H];
    let mut out = Vec::new();
    let mut segment = |a: [f64; 3], b: [f64; 3]| {
        let r = a[2].max(b[2]).max(0.5);
        let x0 = (a[0].min(b[0]) - r).floor().max(0.0) as usize;
        let y0 = (a[1].min(b[1]) - r).floor().max(0.0) as usize;
        let x1 = ((a[0].max(b[0]) + r).ceil().min(w - 1.0)).max(-1.0);
        let y1 = ((a[1].max(b[1]) + r).ceil().min(h - 1.0)).max(-1.0);
        if x1 < 0.0 || y1 < 0.0 {
            return;
        }
        let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
        let len = dx * dx + dy * dy;
        for y in y0..=y1 as usize {
            for x in x0..=x1 as usize {
                let (px, py) = (x as f64 + 0.5, y as f64 + 0.5);
                let t = if len > 0.0 {
                    (((px - a[0]) * dx + (py - a[1]) * dy) / len).clamp(0.0, 1.0)
                } else {
                    0.0
                };
                let (cx, cy) = (a[0] + dx * t, a[1] + dy * t);
                let rt = (a[2] + (b[2] - a[2]) * t).max(0.5);
                let i = y * W + x;
                if !on[i] && (px - cx).powi(2) + (py - cy).powi(2) <= rt * rt {
                    on[i] = true;
                    out.push(i as u32);
                }
            }
        }
    };
    match at.as_slice() {
        [] => {}
        [p] => segment(*p, *p),
        many => {
            for pair in many.windows(2) {
                segment(pair[0], pair[1]);
            }
        }
    }
    out
}

/// The parts of `on` that touch (four ways): which one each point is (0:
/// none), and how many there are.
fn parts(on: &[bool], w: usize, h: usize) -> (Vec<u32>, u32) {
    let mut label = vec![0u32; w * h];
    let mut n = 0;
    let mut stack = Vec::new();
    for i in 0..w * h {
        if !on[i] || label[i] != 0 {
            continue;
        }
        n += 1;
        label[i] = n;
        stack.push(i);
        while let Some(j) = stack.pop() {
            let (x, y) = (j % w, j / w);
            let near = [
                (x > 0).then(|| j - 1),
                (x + 1 < w).then(|| j + 1),
                (y > 0).then(|| j - w),
                (y + 1 < h).then(|| j + w),
            ];
            for k in near.into_iter().flatten() {
                if on[k] && label[k] == 0 {
                    label[k] = n;
                    stack.push(k);
                }
            }
        }
    }
    (label, n)
}

/// The mask grown (`by` > 0) or shrunk by `by` points: the largest (or
/// smallest) value around each point, between two whole sizes.
fn grown(m: &[f32], w: usize, h: usize, by: f32) -> Vec<f32> {
    let r = by.abs();
    let (lo, k) = (r.floor() as usize, r.fract());
    let pick = |a: f32, b: f32| if by > 0.0 { a.max(b) } else { a.min(b) };
    let around = |r: usize| -> Vec<f32> {
        if r == 0 {
            return m.to_vec();
        }
        let mut rows = vec![0f32; w * h];
        let mut line = Vec::new();
        for (src, out) in m.chunks_exact(w).zip(rows.chunks_exact_mut(w)) {
            spread(src, r, &pick, &mut line);
            out.copy_from_slice(&line);
        }
        let mut out = vec![0f32; w * h];
        let mut col = vec![0f32; h];
        for x in 0..w {
            for (y, c) in col.iter_mut().enumerate() {
                *c = rows[y * w + x];
            }
            spread(&col, r, &pick, &mut line);
            for (y, v) in line.iter().enumerate() {
                out[y * w + x] = *v;
            }
        }
        out
    };
    let a = around(lo);
    if k < 0.01 {
        return a;
    }
    let b = around(lo + 1);
    a.iter().zip(&b).map(|(a, b)| a + (b - a) * k).collect()
}

/// The largest (or smallest, as `pick` says) value within `r` of each point
/// of a line (fewer at its ends), in blocks of 2r + 1 (van Herk, Gil and
/// Werman: three comparisons a point whatever `r`).
fn spread(src: &[f32], r: usize, pick: &dyn Fn(f32, f32) -> f32, out: &mut Vec<f32>) {
    let n = src.len();
    let k = 2 * r + 1;
    // From the start of each block, and from its end.
    let mut ahead = src.to_vec();
    let mut back = src.to_vec();
    for i in 1..n {
        if i % k != 0 {
            ahead[i] = pick(ahead[i - 1], src[i]);
        }
    }
    for i in (0..n.saturating_sub(1)).rev() {
        if (i + 1) % k != 0 {
            back[i] = pick(back[i + 1], src[i]);
        }
    }
    out.clear();
    out.extend((0..n).map(|x| {
        let (a, b) = (x.saturating_sub(r), (x + r).min(n - 1));
        if a / k != b / k {
            pick(back[a], ahead[b])
        } else if a % k == 0 {
            ahead[b]
        } else if b % k == k - 1 {
            back[a]
        } else {
            src[a..=b].iter().copied().reduce(pick).unwrap_or(0.0)
        }
    }));
}

/// A picture made smaller (each point the average of those it covers), RGB from 0 to 1.
fn shrink(pic: &Pixmap, w: usize, h: usize) -> Vec<[f32; 3]> {
    let (sw, sh) = (pic.width() as usize, pic.height() as usize);
    let src = pic.data();
    let mut out = Vec::with_capacity(w * h);
    for y in 0..h {
        let (y0, y1) = (y * sh / h, ((y + 1) * sh / h).max(y * sh / h + 1).min(sh));
        for x in 0..w {
            let (x0, x1) = (x * sw / w, ((x + 1) * sw / w).max(x * sw / w + 1).min(sw));
            // Every other point of a large block is enough.
            let step = if y1 - y0 >= 4 && x1 - x0 >= 4 { 2 } else { 1 };
            let (mut sum, mut n) = ([0u32; 3], 0u32);
            for yy in (y0..y1).step_by(step) {
                let row = &src[(yy * sw + x0) * 4..(yy * sw + x1) * 4];
                for p in row.as_chunks::<4>().0.iter().step_by(step) {
                    sum[0] += p[0] as u32;
                    sum[1] += p[1] as u32;
                    sum[2] += p[2] as u32;
                    n += 1;
                }
            }
            let k = 1.0 / (255.0 * n.max(1) as f32);
            out.push([sum[0] as f32 * k, sum[1] as f32 * k, sum[2] as f32 * k]);
        }
    }
    out
}

/// The same, from a picture already made smaller.
fn shrink_rgb(src: &[[f32; 3]], sw: usize, sh: usize, w: usize, h: usize) -> Vec<[f32; 3]> {
    let mut out = Vec::with_capacity(w * h);
    for y in 0..h {
        let (y0, y1) = (y * sh / h, ((y + 1) * sh / h).max(y * sh / h + 1).min(sh));
        for x in 0..w {
            let (x0, x1) = (x * sw / w, ((x + 1) * sw / w).max(x * sw / w + 1).min(sw));
            let mut sum = [0f32; 3];
            for yy in y0..y1 {
                for p in &src[yy * sw + x0..yy * sw + x1] {
                    sum[0] += p[0];
                    sum[1] += p[1];
                    sum[2] += p[2];
                }
            }
            let k = 1.0 / ((y1 - y0) * (x1 - x0)) as f32;
            out.push([sum[0] * k, sum[1] * k, sum[2] * k]);
        }
    }
    out
}

/// Values made smaller (each point the average of those it covers).
fn shrink_gray(src: &[f32], sw: usize, sh: usize, w: usize, h: usize) -> Vec<f32> {
    let rgb: Vec<[f32; 3]> = src.iter().map(|v| [*v, 0.0, 0.0]).collect();
    shrink_rgb(&rgb, sw, sh, w, h).iter().map(|p| p[0]).collect()
}

/// Colours stretched to `w` × `h` (between the four points around).
fn stretch_rgb(src: &[[f32; 3]], sw: usize, sh: usize, w: usize, h: usize) -> Vec<[f32; 3]> {
    let ch: Vec<Vec<f32>> = (0..3)
        .map(|c| stretch(&src.iter().map(|p| p[c]).collect::<Vec<_>>(), sw, sh, w, h))
        .collect();
    (0..w * h).map(|i| [ch[0][i], ch[1][i], ch[2][i]]).collect()
}

/// Values stretched to `w` × `h` (between the four points around).
fn stretch(src: &[f32], sw: usize, sh: usize, w: usize, h: usize) -> Vec<f32> {
    // Each column: the two points it falls between, and how far.
    let cols: Vec<(usize, usize, f32)> = (0..w)
        .map(|x| {
            let fx = ((x as f32 + 0.5) * sw as f32 / w as f32 - 0.5).clamp(0.0, (sw - 1) as f32);
            let x0 = fx as usize;
            (x0, (x0 + 1).min(sw - 1), fx - x0 as f32)
        })
        .collect();
    let mut out = vec![0f32; w * h];
    let mut row = vec![0f32; sw];
    for (y, line) in out.chunks_exact_mut(w).enumerate() {
        let fy = ((y as f32 + 0.5) * sh as f32 / h as f32 - 0.5).clamp(0.0, (sh - 1) as f32);
        let y0 = fy as usize;
        let (ky, y1) = (fy - y0 as f32, (y0 + 1).min(sh - 1));
        let (a, b) = (&src[y0 * sw..(y0 + 1) * sw], &src[y1 * sw..(y1 + 1) * sw]);
        for ((r, a), b) in row.iter_mut().zip(a).zip(b) {
            *r = a + (b - a) * ky;
        }
        for (o, (x0, x1, kx)) in line.iter_mut().zip(&cols) {
            *o = row[*x0] + (row[*x1] - row[*x0]) * kx;
        }
    }
    out
}

/// The average of the points within `r` of each one (fewer at the borders):
/// sums sliding along the rows, then down the columns.
fn boxed(a: &[f32], w: usize, h: usize, r: usize) -> Vec<f32> {
    let mut rows = vec![0f32; w * h];
    for (src, out) in a.chunks_exact(w).zip(rows.chunks_exact_mut(w)) {
        let mut sum: f32 = src[..(r + 1).min(w)].iter().sum();
        for x in 0..w {
            out[x] = sum;
            if x + r + 1 < w {
                sum += src[x + r + 1];
            }
            if x >= r {
                sum -= src[x - r];
            }
        }
    }
    let span = |i: usize, n: usize| ((i + r + 1).min(n) - i.saturating_sub(r)) as f32;
    let across: Vec<f32> = (0..w).map(|x| 1.0 / span(x, w)).collect();
    let mut column = vec![0f32; w];
    for row in rows.chunks_exact(w).take(r + 1) {
        for (c, v) in column.iter_mut().zip(row) {
            *c += v;
        }
    }
    let mut out = vec![0f32; w * h];
    for y in 0..h {
        let down = 1.0 / span(y, h);
        for ((o, c), k) in out[y * w..(y + 1) * w].iter_mut().zip(&column).zip(&across) {
            *o = c * k * down;
        }
        if y + r + 1 < h {
            for (c, v) in column
                .iter_mut()
                .zip(&rows[(y + r + 1) * w..(y + r + 2) * w])
            {
                *c += v;
            }
        }
        if y >= r {
            for (c, v) in column.iter_mut().zip(&rows[(y - r) * w..(y - r + 1) * w]) {
                *c -= v;
            }
        }
    }
    out
}

/// He, Sun and Tang's guided filter: `p` smoothed, its edges following those of `guide`.
fn guided(guide: &[f32], p: &[f32], w: usize, h: usize, r: usize, eps: f32) -> Vec<f32> {
    let mul = |a: &[f32], b: &[f32]| a.iter().zip(b).map(|(a, b)| a * b).collect::<Vec<_>>();
    let mean_i = boxed(guide, w, h, r);
    let mean_p = boxed(p, w, h, r);
    let corr_ip = boxed(&mul(guide, p), w, h, r);
    let corr_ii = boxed(&mul(guide, guide), w, h, r);
    let mut a = Vec::with_capacity(w * h);
    let mut b = Vec::with_capacity(w * h);
    for i in 0..w * h {
        let var = corr_ii[i] - mean_i[i] * mean_i[i];
        let cov = corr_ip[i] - mean_i[i] * mean_p[i];
        let ai = cov / (var + eps);
        a.push(ai);
        b.push(mean_p[i] - ai * mean_i[i]);
    }
    let (ma, mb) = (boxed(&a, w, h, r), boxed(&b, w, h, r));
    (0..w * h).map(|i| ma[i] * guide[i] + mb[i]).collect()
}

/// `PUT /api/inputs/<id>/cut`: the camera's people cut out so from now on
/// (the settings keep them once saved), 404 when its people are not found.
pub async fn try_cut(
    State(s): State<Shared>,
    CurrentUser(me): CurrentUser,
    UrlPath(id): UrlPath<String>,
    Json(cut): Json<Cut>,
) -> StatusCode {
    if !me.is_admin() {
        return StatusCode::FORBIDDEN;
    }
    if s.people.try_cut(&id, cut) {
        StatusCode::NO_CONTENT
    } else {
        StatusCode::NOT_FOUND
    }
}

/// `POST /api/inputs/<id>/plate` `{"act": "start" | "stop" | "clear"}`: the
/// camera's empty set taken (swept with nobody in front) or forgotten, 404
/// when its people are not found.
pub async fn plate(
    State(s): State<Shared>,
    CurrentUser(me): CurrentUser,
    UrlPath(id): UrlPath<String>,
    Json(body): Json<PlateBody>,
) -> StatusCode {
    if !me.is_admin() {
        return StatusCode::FORBIDDEN;
    }
    let people = s.people.clone();
    match tokio::task::spawn_blocking(move || people.plate(&id, body.act)).await {
        Ok(true) => StatusCode::NO_CONTENT,
        _ => StatusCode::NOT_FOUND,
    }
}

/// `GET /api/inputs/<id>/plate`.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PlateCover {
    #[serde(flatten)]
    pub cover: crate::people_plate::Cover,
    pub capturing: bool,
    pub views: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub coverage: Option<f32>,
    /// The sweep by the head (`crate::sweep`), the last one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sweep: Option<crate::sweep::Status>,
}

/// `GET /api/inputs/<id>/plate`: the camera's empty set, cell by cell, and
/// the sweep by the head (404 when its people are not found).
pub async fn plate_cover(
    State(s): State<Shared>,
    CurrentUser(me): CurrentUser,
    UrlPath(id): UrlPath<String>,
) -> Response {
    if !me.is_admin() {
        return StatusCode::FORBIDDEN.into_response();
    }
    let people = s.people.clone();
    let sweep = s.sweeps.status(&id);
    match tokio::task::spawn_blocking(move || people.plate_cover(&id)).await {
        Ok(Some(c)) => Json(PlateCover { sweep, ..c }).into_response(),
        _ => StatusCode::NOT_FOUND.into_response(),
    }
}

#[derive(Deserialize)]
pub struct PlateBody {
    act: PlateAct,
}

#[derive(Deserialize)]
pub struct PreviewQuery {
    /// The number of the picture the page has: 204 while there is no newer one.
    #[serde(default)]
    after: Option<u64>,
    #[serde(default)]
    view: View,
    /// `Result`: a template of a project drawn over the picture instead of
    /// the band (`keyed`), as on air with this camera.
    #[serde(default)]
    project: Option<String>,
    #[serde(default)]
    template: Option<String>,
}

/// A camera's newest picture (`W` × `H`), its number, and the people found
/// in it: none while the camera cuts nobody out.
#[derive(Clone)]
pub struct Still {
    pub n: u64,
    pub picture: Arc<Vec<[f32; 3]>>,
    pub found: Option<Arc<Found>>,
}

/// How much larger than the picture (`W` × `H`) a graphic keyed over it is
/// drawn: its texts stay sharp.
const KEYED: usize = 2;

/// `graphics` (premultiplied RGBA, `KEYED` times `W` × `H`) over `picture`
/// (`W` × `H`, each point spread): the picture keyed as on air.
fn keyed(picture: &[[f32; 3]], graphics: &[u8]) -> Option<Pixmap> {
    let (w, h) = (W * KEYED, H * KEYED);
    if graphics.len() < w * h * 4 || picture.len() < W * H {
        return None;
    }
    let byte = |v: f32| (v * 255.0).round().clamp(0.0, 255.0) as u8;
    let mut data = Vec::with_capacity(w * h * 4);
    for (i, g) in graphics.as_chunks::<4>().0.iter().take(w * h).enumerate() {
        let p = picture[(i / w / KEYED) * W + (i % w) / KEYED];
        let a = g[3] as f32 / 255.0;
        for k in 0..3 {
            data.push(byte(p[k] * (1.0 - a) + g[k] as f32 / 255.0));
        }
        data.push(255);
    }
    Pixmap::from_vec(data, IntSize::from_wh(w as u32, h as u32)?)
}

/// Template `tid` of `project` on air with camera `id` (its tracking on,
/// that camera), drawn over the camera's picture: the layers behind the
/// people cut by those found in that very picture (none yet: over black).
/// A preview only: nothing is taken on air.
/// `own`: the stream's renderer (else the one of the page's previews).
fn keyed_preview(
    s: &crate::state::AppState,
    id: &str,
    project: cg_core::Project,
    tid: &str,
    own: Option<&Mutex<cg_render::Renderer>>,
) -> Option<(u64, Pixmap)> {
    let template = project.template(tid).or(project.draft(tid))?;
    let mut data = template.default_data();
    cg_core::datapath::bind_datasets(template, &mut data, &s.data.store());
    // No picture yet: the template alone, over black.
    let still = s.people.shot(id, &s.inputs).unwrap_or_else(|| Still {
        n: 0,
        picture: Arc::new(vec![[0.0; 3]; W * H]),
        found: None,
    });
    let sample = s.tracking.newest(id).map(|(_, x)| x);
    let mut r = own.unwrap_or(&s.renderer).lock().unwrap_or_else(|e| e.into_inner());
    let pm = keyed_frame(&mut r, project, tid, data, id, &still, sample)?;
    Some((still.n, pm))
}

/// Template `tid` of `project` (`data` in it) held on air with camera `id`
/// over `still`, the camera looking as `sample` says. Its layers behind the
/// people go behind those found, as on air; a template with none behind
/// them goes behind them whole (the cut out is what is looked at). Nobody
/// found (no picture, the camera cutting nobody out): as on air.
fn keyed_frame(
    r: &mut cg_render::Renderer,
    mut project: cg_core::Project,
    tid: &str,
    data: BTreeMap<String, String>,
    id: &str,
    still: &Still,
    sample: Option<CameraSample>,
) -> Option<Pixmap> {
    let mut template = project.template(tid).or(project.draft(tid))?.clone();
    if still.found.is_some() && !template.layers.iter().any(|l| l.is_behind()) {
        for l in template.layers.iter_mut().filter(|l| l.parent.is_none()) {
            l.behind = true;
        }
    }
    project.tracking.on = true;
    project.tracking.camera = Some(id.to_string());
    let frame = template.hold_frame();
    let layer = project
        .zones
        .iter()
        .find(|z| z.id == template.zone)
        .map_or(1, |z| z.layer);
    let item: cg_core::PlayoutItem = serde_json::from_value(serde_json::json!({
        "templateId": template.id,
        "data": data,
        "frame": frame,
        "target": frame,
        "phase": "holding",
    }))
    .ok()?;
    // The template drawn (a draft too) as the one of the project.
    project.templates.retain(|t| t.id != template.id);
    project.templates.push(template);
    let mut st = cg_core::ChannelState::default();
    st.layers.insert(layer, item);
    if let Some(sample) = sample {
        st.cameras.insert(id.to_string(), sample);
    }
    match &still.found {
        Some(f) => {
            st.people.insert(id.to_string(), f.clone());
        }
        // Nobody cut out: as the project says without them.
        None => {
            st.people_lost.insert(id.to_string());
        }
    }
    let out = cg_render::OutputFormat {
        width: (W * KEYED) as u32,
        height: (H * KEYED) as u32,
    };
    let graphics = r.render_channel(&project, &st, out, "");
    keyed(&still.picture, &graphics.data)
}

/// One picture of the preview of camera `id` (`project`: a template keyed
/// over it), encoded: its number, its bytes, their type.
fn preview_frame(
    s: &crate::state::AppState,
    id: &str,
    view: View,
    project: Option<(cg_core::Project, String)>,
    own: Option<&Mutex<cg_render::Renderer>>,
) -> Option<(u64, Vec<u8>, &'static str)> {
    let (n, pm) = match project {
        Some((p, tid)) => keyed_preview(s, id, p, &tid, own)?,
        None => s.people.preview(id, &s.inputs, view)?,
    };
    let body = if view == View::People {
        pm.encode_png().ok().map(|b| (b, "image/png"))
    } else {
        cg_render::jpeg(&pm, pm.width(), 78).map(|b| (b, "image/jpeg"))
    }?;
    Some((n, body.0, body.1))
}

/// `GET /api/inputs/<id>/people.mjpeg?view=…[&project=…&template=…]`: the
/// preview of `people.jpg` as Motion JPEG, each new picture as it comes
/// (as fast as the camera, or its people found).
pub async fn preview_stream(
    State(s): State<Shared>,
    MaybeUser(me): MaybeUser,
    UrlPath(id): UrlPath<String>,
    Query(q): Query<PreviewQuery>,
) -> Response {
    let Some(me) = me else {
        return (StatusCode::UNAUTHORIZED, "sign in").into_response();
    };
    let project = match (&q.project, &q.template) {
        (Some(pid), Some(tid)) => match crate::api::visible_project(&s, &me, pid).await {
            Ok(p) => Some(((*p).clone(), tid.clone())),
            Err(e) => return e.into_response(),
        },
        _ => None,
    };
    // A template is keyed over the result only; the people alone are a PNG.
    let view = if project.is_some() { View::Result } else { q.view };
    if view == View::People {
        return (StatusCode::BAD_REQUEST, "view=people: people.jpg").into_response();
    }
    let mut closing = s.closing.subscribe();
    // Its own renderer: drawn as fast as the camera without holding the
    // one of the other previews.
    let own = project
        .as_ref()
        .map(|_| Arc::new(Mutex::new(cg_render::Renderer::new(s.assets_dir()))));
    let state = (s, id, project, None::<u64>);
    let stream = futures_util::stream::unfold(state, move |(s, id, project, last)| {
        let own = own.clone();
        let stop = *closing.borrow_and_update();
        async move {
            if stop {
                return None;
            }
            loop {
                let n = s.people.frame_number(&id, &s.inputs, view);
                // A template without a picture yet: drawn once, over black.
                let n = n.or(project.as_ref().map(|_| 0));
                if n.is_some() && n != last {
                    let (st, cam, p, own) = (s.clone(), id.clone(), project.clone(), own.clone());
                    let got = tokio::task::spawn_blocking(move || preview_frame(&st, &cam, view, p, own.as_deref()))
                        .await
                        .ok()
                        .flatten();
                    if let Some((n, jpeg, kind)) = got {
                        let mut part = format!(
                            "--frame\r\nContent-Type: {kind}\r\nContent-Length: {}\r\n\r\n",
                            jpeg.len()
                        )
                        .into_bytes();
                        part.extend_from_slice(&jpeg);
                        part.extend_from_slice(b"\r\n");
                        return Some((
                            Ok::<_, std::io::Error>(axum::body::Bytes::from(part)),
                            (s, id, project, Some(n)),
                        ));
                    }
                }
                tokio::time::sleep(std::time::Duration::from_millis(15)).await;
            }
        }
    });
    (
        [
            (header::CONTENT_TYPE, "multipart/x-mixed-replace; boundary=frame"),
            (header::CACHE_CONTROL, "no-store"),
        ],
        axum::body::Body::from_stream(stream),
    )
        .into_response()
}

/// `GET /api/inputs/<id>/people.jpg?after=<n>`: the tracked camera's newest
/// picture with its people shown (`X-Frame`: its number), 204 when there is
/// none or nothing newer. Asking finds the people a few seconds.
pub async fn preview(
    State(s): State<Shared>,
    MaybeUser(me): MaybeUser,
    UrlPath(id): UrlPath<String>,
    Query(q): Query<PreviewQuery>,
) -> Response {
    let Some(me) = me else {
        return (StatusCode::UNAUTHORIZED, "sign in").into_response();
    };
    // A template over the picture: the project's (one this user sees).
    let project = match (q.view, &q.project, &q.template) {
        (View::Result, Some(pid), Some(tid)) => {
            match crate::api::visible_project(&s, &me, pid).await {
                Ok(p) => Some(((*p).clone(), tid.clone())),
                Err(e) => return e.into_response(),
            }
        }
        _ => None,
    };
    let st = s.clone();
    let shot = tokio::task::spawn_blocking(move || {
        // The picture the page has: not drawn again.
        if q.after.is_some() && st.people.frame_number(&id, &st.inputs, q.view) == q.after {
            return q.after.map(|n| (n, None));
        }
        let (n, bytes, kind) = preview_frame(&st, &id, q.view, project, None)?;
        if q.after == Some(n) {
            return Some((n, None));
        }
        Some((n, Some((bytes, kind))))
    })
    .await
    .ok()
    .flatten();
    let frame = |r: &mut Response, n: u64| {
        if let Ok(v) = n.to_string().parse() {
            r.headers_mut().insert("x-frame", v);
        }
    };
    match shot {
        Some((n, Some((bytes, kind)))) => {
            let mut r = (
                [
                    (header::CONTENT_TYPE, kind),
                    (header::CACHE_CONTROL, "no-store"),
                ],
                bytes,
            )
                .into_response();
            frame(&mut r, n);
            r
        }
        other => {
            let mut r = (
                StatusCode::NO_CONTENT,
                [(header::CACHE_CONTROL, "no-store")],
            )
                .into_response();
            if let Some((n, _)) = other {
                frame(&mut r, n);
            }
            r
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The astronaut of the public-domain NASA portrait (Eileen Collins),
    /// at the model's size.
    fn portrait() -> Pixmap {
        let img = image::load_from_memory(include_bytes!("../tests/fixtures/people.jpg"))
            .unwrap()
            .to_rgba8();
        let (w, h) = img.dimensions();
        Pixmap::from_vec(img.into_raw(), IntSize::from_wh(w, h).unwrap()).unwrap()
    }

    #[test]
    fn the_people_are_found_and_the_rest_is_not() {
        let mut net = Engine::new(MODEL, IN_W, IN_H, Processor::Cpu).expect("the model is read");
        let (found, _) = find(&mut net, &portrait(), None).unwrap();
        assert_eq!((found.width, found.height), (W as u32, H as u32));
        // Her face and her suit; the wall behind her.
        let at = |u: f64, v: f64| found.at(u, v);
        assert!(at(0.44, 0.38) > 200.0, "face: {}", at(0.44, 0.38));
        assert!(at(0.22, 0.92) > 200.0, "suit: {}", at(0.22, 0.92));
        assert!(at(0.68, 0.12) < 40.0, "wall: {}", at(0.68, 0.12));
    }

    #[test]
    fn the_guided_filter_keeps_a_flat_picture_flat() {
        let (w, h) = (20, 10);
        let guide = vec![0.5; w * h];
        let p: Vec<f32> = (0..w * h)
            .map(|i| if i % w < 10 { 1.0 } else { 0.0 })
            .collect();
        let q = guided(&guide, &p, w, h, 2, 1e-3);
        // Far from the edge: as it was.
        assert!((q[5 * w + 1] - 1.0).abs() < 1e-3);
        assert!(q[5 * w + 18].abs() < 1e-3);
    }

    #[test]
    fn the_box_average_counts_the_points_around() {
        let (w, h, r) = (13, 7, 3);
        let a: Vec<f32> = (0..w * h).map(|i| ((i * 37) % 11) as f32 / 10.0).collect();
        let fast = boxed(&a, w, h, r);
        for y in 0..h {
            for x in 0..w {
                let (mut sum, mut n) = (0.0, 0.0);
                for yy in y.saturating_sub(r)..(y + r + 1).min(h) {
                    for xx in x.saturating_sub(r)..(x + r + 1).min(w) {
                        sum += a[yy * w + xx];
                        n += 1.0;
                    }
                }
                assert!((fast[y * w + x] - sum / n).abs() < 1e-5, "({x}, {y})");
            }
        }
    }

    /// The people found in ten pictures, 20 ms apart from `t0` (each holds its number).
    fn ten_pictures(cam: &Cam, t0: Instant) {
        *lock(&cam.period) = 0.02;
        for i in 0..10u8 {
            let f = Found {
                width: 1,
                height: 1,
                data: vec![i],
            };
            lock(&cam.found).push_back((t0 + Duration::from_millis(20 * i as u64), Arc::new(f)));
        }
    }

    fn picture(s: Seen) -> Option<u8> {
        match s {
            Seen::Found(f) => Some(f.data[0]),
            _ => None,
        }
    }

    #[test]
    fn a_frame_takes_the_people_of_its_picture() {
        let cam = Cam::new("sdi-1", Cut::default(), Plate::default());
        cam.mixer.store(4, Ordering::Relaxed);
        let t0 = Instant::now();
        ten_pictures(&cam, t0);
        // Shown at picture 9's time: the picture of 4 frames before, come a frame later (6).
        assert_eq!(picture(cam.for_frame(t0 + Duration::from_millis(180))), Some(6));
        // The last ones stand in a little while, then they are lost.
        assert_eq!(picture(cam.for_frame(t0 + Duration::from_millis(180 + 400))), Some(9));
        assert!(matches!(cam.for_frame(t0 + Duration::from_secs(5)), Seen::Lost));
        // Nothing found yet: lost.
        let none = Cam::new("sdi-1", Cut::default(), Plate::default());
        assert!(matches!(none.for_frame(t0), Seen::Lost));
    }

    #[test]
    fn the_delay_set_is_kept_whatever_finds_the_people() {
        let cam = Cam::new("sdi-1", Cut::default(), Plate::default());
        cam.mixer.store(4, Ordering::Relaxed);
        let t0 = Instant::now();
        ten_pictures(&cam, t0);
        let at = t0 + Duration::from_millis(180);
        assert_eq!(picture(cam.for_frame(at)), Some(6));
        // Another method, measured again: the same picture (the mixer is set once).
        lock(&cam.took).extend([30.0; 20]);
        cam.update_need();
        for method in [Method::Fine, Method::Plate, Method::Auto] {
            cam.set_cut(Cut { method, ..Cut::default() });
            assert_eq!(picture(cam.for_frame(at)), Some(6), "{method:?}");
            assert_eq!(cam.mixer.load(Ordering::Relaxed), 4);
        }
        // Nobody cut out: no people, at the same delay (nothing to wait for).
        cam.set_cut(Cut { method: Method::None, ..Cut::default() });
        assert!(matches!(cam.for_frame(at), Seen::Nobody));
        assert_eq!(cam.need(), 0);
        cam.set_cut(Cut::default());
        assert_eq!(picture(cam.for_frame(at)), Some(6));
    }

    #[test]
    fn the_need_counts_the_picture_finding_and_drawing_ahead() {
        let cam = Cam::new("sdi-1", Cut::default(), Plate::default());
        *lock(&cam.period) = 0.02;
        // Drawn two frames ahead, 12 ms a picture: 1 + ceil((40 + 12) / 20) = 4.
        *lock(&cam.lead) = 0.04;
        lock(&cam.took).extend([12.0; 20]);
        cam.update_need();
        assert_eq!(cam.need(), 4);
        // Faster afterwards: the most seen.
        lock(&cam.took).clear();
        lock(&cam.took).extend([2.0; 20]);
        cam.update_need();
        assert_eq!(cam.need(), 4);
        // Shown only: the frames are taken as the mixer is set.
        assert_eq!(cam.mixer.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn an_off_camera_with_a_picture_has_its_people_lost() {
        let people = People::new(std::env::temp_dir());
        let mut p = cg_core::sample::demo_project();
        let mut t = cg_core::Template::blank("Band", "lower", 25.0);
        let mut l = p.templates[0].layers[0].clone();
        l.parent = None;
        l.behind = true;
        t.layers = vec![l];
        p.templates = vec![t];
        p.tracking = cg_core::ProjectTracking {
            on: true,
            camera: Some("am7".into()),
            ..Default::default()
        };
        *lock(&people.set) = ["am7".to_string()].into();
        let (found, lost) = people.for_project(&p, SystemTime::now());
        assert!(found.is_empty());
        assert!(lost.contains("am7"));
        // A camera with no picture: nothing to find, nothing lost.
        p.tracking.camera = Some("fr7".into());
        let (_, lost) = people.for_project(&p, SystemTime::now());
        assert!(lost.is_empty());
        // The camera cutting nobody out: nobody found (the layers behind the
        // people as the project says without them).
        p.tracking.camera = Some("am7".into());
        let cam = Arc::new(Cam::new("sdi-1", Cut { method: Method::None, ..Cut::default() }, Plate::default()));
        lock(&people.cams).insert("am7".into(), cam);
        let (found, lost) = people.for_project(&p, SystemTime::now());
        assert!(found.is_empty() && lost.contains("am7"));
        // Its tracking off: nothing asked (the layers behind the people as any layer).
        p.tracking.on = false;
        let (found, lost) = people.for_project(&p, SystemTime::now());
        assert!(found.is_empty() && lost.is_empty());
    }

    /// A camera cuts out as its own settings say; tried on its page, at once.
    #[test]
    fn a_camera_cuts_out_as_its_settings_say() {
        let people = People::new(std::env::temp_dir());
        let input: InputConfig = serde_json::from_value(serde_json::json!({
            "id": "am7", "name": "AM7", "kind": "tracking", "image": "sdi-1",
            "cut": {"method": "plate", "foreground": "chosen", "edge": 10.0}
        }))
        .unwrap();
        let cam = Arc::new(Cam::new("sdi-1", input.cut.clone(), Plate::default()));
        lock(&people.cams).insert("am7".into(), cam.clone());
        assert_eq!(lock(&cam.cut).method, Method::Plate);
        assert!(people.try_cut("am7", Cut { method: Method::Fine, edge: 55.0, ..input.cut.clone() }));
        let cut = lock(&cam.cut).clone();
        assert_eq!((cut.method, cut.edge, cut.foreground), (Method::Fine, 55.0, Foreground::Chosen));
        assert!(!people.try_cut("fr7", Cut::default()));
    }

    /// A graphic over the picture: whole where it is opaque, the picture
    /// where it is clear, mixed in between (premultiplied).
    #[test]
    fn a_graphic_is_keyed_over_the_picture() {
        let mut picture = vec![[0.2f32, 0.4, 0.6]; W * H];
        // The picture's second point: the third and fourth of the graphic's.
        picture[1] = [1.0, 1.0, 1.0];
        let mut graphics = vec![0u8; W * H * KEYED * KEYED * 4];
        graphics[..4].copy_from_slice(&[255, 0, 0, 255]);
        graphics[4..8].copy_from_slice(&[0, 0, 128, 128]);
        let pm = keyed(&picture, &graphics).unwrap();
        assert_eq!((pm.width() as usize, pm.height() as usize), (W * KEYED, H * KEYED));
        let d = pm.data();
        assert_eq!(&d[..4], &[255, 0, 0, 255]);
        assert_eq!(&d[4..8], &[25, 51, 204, 255]);
        assert_eq!(&d[8..16], &[255, 255, 255, 255, 255, 255, 255, 255]);
        assert_eq!(&d[16..20], &[51, 102, 153, 255]);
        // The next line of the graphic: still the picture's first.
        let row = W * KEYED * 4;
        assert_eq!(&d[row + 16..row + 20], &[51, 102, 153, 255]);
        assert!(keyed(&picture, &graphics[..8]).is_none());
    }

    /// A project with template `tag` of these layers.
    fn tagged(layers: serde_json::Value) -> cg_core::Project {
        let t: cg_core::Template = serde_json::from_value(serde_json::json!({
            "id": "tag", "name": "Tag", "duration": 10.0, "zone": "", "fields": [],
            "markers": [], "layers": layers
        }))
        .unwrap();
        let mut p = cg_core::sample::demo_project();
        p.templates.push(t);
        p
    }

    /// The colour at `(x, y)` of the preview (`KEYED` times `W` × `H`).
    fn at(pm: &Pixmap, x: usize, y: usize) -> [u8; 3] {
        let i = (y * pm.width() as usize + x) * 4;
        let d = pm.data();
        [d[i], d[i + 1], d[i + 2]]
    }

    #[test]
    fn the_people_pass_in_front_of_the_graphic_keyed() {
        let dir = std::env::temp_dir().join(format!("keyed-{}", std::process::id()));
        let mut r = cg_render::Renderer::new(&dir);
        // Someone on the left half of the picture.
        let mut mask = vec![0u8; W * H];
        for row in mask.chunks_mut(W) {
            row[..W / 2].fill(255);
        }
        let still = Still {
            n: 7,
            picture: Arc::new(vec![[0.5, 0.5, 0.5]; W * H]),
            found: Some(Arc::new(Found {
                width: W as u32,
                height: H as u32,
                data: mask,
            })),
        };
        let red = serde_json::json!({"id": "back", "name": "Back", "type": "rect",
            "props": {"x": 0.0, "y": 0.0, "width": 1920.0, "height": 1080.0, "fill": [1.0, 0.0, 0.0, 1.0]}});
        let near = |c: [u8; 3], want: [u8; 3]| c.iter().zip(want).all(|(a, b)| a.abs_diff(b) < 12);
        let (w, h) = (W * KEYED, H * KEYED);
        // None of its layers behind the people: all of it goes behind them.
        let p = tagged(serde_json::json!([red.clone()]));
        let pm = keyed_frame(&mut r, p, "tag", BTreeMap::new(), "cam", &still, None).unwrap();
        assert!(near(at(&pm, w / 4, h / 2), [128, 128, 128]), "{:?}", at(&pm, w / 4, h / 2));
        assert!(near(at(&pm, w * 3 / 4, h / 2), [255, 0, 0]), "{:?}", at(&pm, w * 3 / 4, h / 2));
        // Nobody found: drawn as it is, not hidden.
        let none = Still { found: None, ..still.clone() };
        let p = tagged(serde_json::json!([red.clone()]));
        let pm = keyed_frame(&mut r, p, "tag", BTreeMap::new(), "cam", &none, None).unwrap();
        assert!(near(at(&pm, w / 4, h / 2), [255, 0, 0]), "{:?}", at(&pm, w / 4, h / 2));
        // One behind them, one in front: as on air.
        let mut back = red;
        back["behind"] = serde_json::json!(true);
        let front = serde_json::json!({"id": "front", "name": "Front", "type": "rect",
            "props": {"x": 0.0, "y": 0.0, "width": 480.0, "height": 1080.0, "fill": [0.0, 1.0, 0.0, 1.0]}});
        let p = tagged(serde_json::json!([back, front]));
        let pm = keyed_frame(&mut r, p, "tag", BTreeMap::new(), "cam", &still, None).unwrap();
        assert!(near(at(&pm, w / 16, h / 2), [0, 255, 0]), "{:?}", at(&pm, w / 16, h / 2));
        assert!(near(at(&pm, w * 3 / 8, h / 2), [128, 128, 128]), "{:?}", at(&pm, w * 3 / 8, h / 2));
        assert!(near(at(&pm, w * 3 / 4, h / 2), [255, 0, 0]), "{:?}", at(&pm, w * 3 / 4, h / 2));
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn stroke(points: &[[f32; 2]], size: f32) -> Stroke {
        Stroke {
            erase: false,
            size,
            points: points.to_vec(),
            anchor: None,
        }
    }

    /// The middle of the points a stroke covers.
    fn middle(c: &[u32]) -> (f64, f64) {
        let n = c.len() as f64;
        let x = c
            .iter()
            .map(|i| (*i as usize % W) as f64 + 0.5)
            .sum::<f64>()
            / n;
        let y = c
            .iter()
            .map(|i| (*i as usize / W) as f64 + 0.5)
            .sum::<f64>()
            / n;
        (x, y)
    }

    /// People where `boxes` are (x0, y0, x1, y1 in points), the rest none.
    fn people_in(boxes: &[(usize, usize, usize, usize)]) -> Vec<f32> {
        let mut m = vec![0f32; W * H];
        for &(x0, y0, x1, y1) in boxes {
            for y in y0..y1 {
                m[y * W + x0..y * W + x1].fill(1.0);
            }
        }
        m
    }

    #[test]
    fn a_stroke_stays_on_the_set_as_the_camera_pans() {
        use cg_core::tracking::{Track, SENSOR_MM};
        let anchor = Track {
            pan: 0.0,
            tilt: 0.0,
            roll: 0.0,
            focal: 35.0,
            sensor: SENSOR_MM,
            zoom: true,
            distance: 0.0,
            distortion: None,
            behind: false,
            camera: None,
        };
        let s = Stroke {
            anchor: Some(anchor),
            ..stroke(&[[0.5, 0.5]], 0.04)
        };
        // As painted: a disc of 0.04 × 480 = 19 points across, in the middle.
        let here = raster(&s, None);
        let (x, y) = middle(&here);
        assert!(
            (x - 240.0).abs() < 0.5 && (y - 135.0).abs() < 0.5,
            "{x}, {y}"
        );
        assert!((here.len() as f64 - std::f64::consts::PI * 9.6 * 9.6).abs() < 20.0);
        // The camera turned 5° to its left: the set, and the stroke, go right.
        let cam = CameraSample {
            pan: 5.0,
            focal: 35.0,
            sensor: SENSOR_MM,
            ..Default::default()
        };
        let (x, y) = middle(&raster(&s, Some(&cam)));
        let want = 240.0 + 35.0 / SENSOR_MM * 480.0 * 5f64.to_radians().tan();
        assert!(
            (x - want).abs() < 0.5 && (y - 135.0).abs() < 0.5,
            "{x} for {want}"
        );
        // Painted without a camera: it stays where it was painted.
        let (x, _) = middle(&raster(&stroke(&[[0.5, 0.5]], 0.04), Some(&cam)));
        assert!((x - 240.0).abs() < 0.5);
    }

    #[test]
    fn a_person_touched_is_kept_and_followed() {
        let guide = vec![0.5; W * H];
        // Painted on the first one only.
        let strokes = [stroke(&[[125.0 / 480.0, 0.5], [127.0 / 480.0, 0.55]], 0.03)];
        let mut chosen = Chosen::default();
        let mut out = Vec::new();
        // She walks right, out of the paint; the other stays.
        for step in 0..40 {
            let x = 100 + 4 * step;
            let mask = people_in(&[(x, 60, x + 50, 270), (380, 60, 430, 270)]);
            out = chosen.pick(&guide, &mask, &strokes, None);
            assert!(out[150 * W + x + 25] > 0.99, "picture {step}");
            assert!(out[150 * W + 405] < 0.01, "picture {step}");
            assert_eq!(
                chosen.items,
                [Item {
                    kind: Kind::Person,
                    strokes: vec![0]
                }]
            );
        }
        // Where she stood is not an object.
        assert!(out[140 * W + 125] < 0.01);
        // Rubbed out: nobody.
        let mut rubbed = strokes.to_vec();
        rubbed.push(Stroke {
            erase: true,
            ..stroke(&[[126.0 / 480.0, 0.52]], 0.1)
        });
        let mask = people_in(&[(256, 60, 306, 270)]);
        let out = chosen.pick(&guide, &mask, &rubbed, None);
        assert!(out[150 * W + 280] < 0.01);
        assert!(chosen.items.is_empty());
    }

    #[test]
    fn a_rough_stroke_finds_the_edges_of_its_object() {
        // A light box (200..280 × 100..200) on a dark set; nobody.
        let guide: Vec<f32> = (0..W * H)
            .map(|i| {
                let (x, y) = (i % W, i / W);
                if (200..280).contains(&x) && (100..200).contains(&y) {
                    0.8
                } else {
                    0.15
                }
            })
            .collect();
        // Painted over it roughly: 6 points over on the sides, rounded corners.
        let (u, v) = (|x: f32| x / W as f32, |y: f32| y / H as f32);
        let strokes: Vec<Stroke> = [110.0, 130.0, 150.0, 170.0, 190.0]
            .iter()
            .map(|y| stroke(&[[u(204.0), v(*y)], [u(276.0), v(*y)]], 20.0 / W as f32))
            .collect();
        let mut chosen = Chosen::default();
        let out = chosen.pick(&guide, &vec![0.0; W * H], &strokes, None);
        let at = |x: usize, y: usize| out[y * W + x];
        assert!(at(240, 150) > 0.99);
        // Its edges, not the paint's.
        assert!(at(196, 150) < 0.1, "{}", at(196, 150));
        assert!(at(201, 150) > 0.9, "{}", at(201, 150));
        assert!(at(283, 150) < 0.1, "{}", at(283, 150));
        assert!(at(278, 150) > 0.9, "{}", at(278, 150));
        assert!(at(201, 101) > 0.5, "corner: {}", at(201, 101));
        assert!(at(240, 205) < 0.1, "{}", at(240, 205));
        assert_eq!(chosen.items.len(), 1);
        assert_eq!(chosen.items[0].kind, Kind::Object);
        assert_eq!(chosen.items[0].strokes, [0, 1, 2, 3, 4]);
    }

    #[test]
    fn by_default_everyone_is_cut() {
        // The zones of before are forgotten.
        let old: Cut = serde_json::from_str(
            r#"{"contour":0,"zonesOn":true,"zones":[{"x":0.1,"y":0,"w":0.3,"h":1}]}"#,
        )
        .unwrap();
        assert_eq!(old, Cut::default());
        assert_eq!(Cut::default().foreground, Foreground::All);
        // Strokes kept but everyone chosen: both people cut, as painted or not.
        let picture = vec![[0.5f32; 3]; W * H];
        let people = vec![0f32; IN_W * IN_H];
        let cut = Cut {
            strokes: vec![stroke(&[[0.25, 0.5]], 0.03)],
            ..Cut::default()
        };
        let found = refine(&picture, &people, None, None, None, &cut, None, &mut Chosen::default()).found;
        let plain = refine(&picture, &people, None, None, None, &Cut::default(), None, &mut Chosen::default()).found;
        assert_eq!(found, plain);
        let mask = people_in(&[(100, 60, 150, 270), (380, 60, 430, 270)]);
        assert_eq!(work(&mask, &cut, W, H), work(&mask, &Cut::default(), W, H));
        // Chosen: only the one painted.
        let mut chosen = Chosen::default();
        let out = chosen.pick(&vec![0.5; W * H], &mask, &cut.strokes, None);
        assert!(out[150 * W + 125] > 0.99 && out[150 * W + 405] < 0.01);
    }

    #[test]
    fn the_spread_takes_the_largest_value_around() {
        let src: Vec<f32> = (0..37).map(|i| ((i * 29) % 17) as f32).collect();
        let mut out = Vec::new();
        for r in [1, 2, 3, 5, 40] {
            spread(&src, r, &f32::max, &mut out);
            for x in 0..src.len() {
                let slow = src[x.saturating_sub(r)..(x + r + 1).min(src.len())]
                    .iter()
                    .copied()
                    .fold(f32::MIN, f32::max);
                assert_eq!(out[x], slow, "r {r}, x {x}");
            }
            spread(&src, r, &f32::min, &mut out);
            for x in 0..src.len() {
                let slow = src[x.saturating_sub(r)..(x + r + 1).min(src.len())]
                    .iter()
                    .copied()
                    .fold(f32::MAX, f32::min);
                assert_eq!(out[x], slow, "r {r}, x {x}");
            }
        }
    }

    #[test]
    fn the_fine_model_gives_the_frames_its_size_and_the_page_the_picture_s() {
        let picture = vec![[0.5f32; 3]; W * H];
        let people = vec![0f32; IN_W * IN_H];
        let (w, h) = (1920, 1080);
        // Someone on the left half, known everywhere but the right quarter.
        let alpha: Vec<f32> = (0..w * h).map(|i| if i % w < w / 2 { 1.0 } else { 0.0 }).collect();
        let known: Vec<f32> = (0..w * h).map(|i| if i % w < w * 3 / 4 { 1.0 } else { 0.0 }).collect();
        let fine = Finer { w, h, alpha, known: Some(known) };
        let out = refine(&picture, &people, Some(&fine), None, None, &Cut::default(), None, &mut Chosen::default());
        assert_eq!((out.found.width, out.found.height), (1920, 1080));
        let small = out.small.unwrap();
        assert_eq!((small.width, small.height), (W as u32, H as u32));
        assert!(out.found.at(0.25, 0.5) > 250.0);
        assert!(out.found.at(0.6, 0.5) < 5.0);
        // Not known: the built-in model's (nobody in this grey picture).
        assert!(out.found.at(0.9, 0.5) < 5.0);
        // Chosen: at the picture's size.
        let cut = Cut {
            foreground: Foreground::Chosen,
            ..Cut::default()
        };
        let out = refine(&picture, &people, Some(&fine), None, None, &cut, None, &mut Chosen::default());
        assert_eq!((out.found.width, out.found.height), (W as u32, H as u32));
    }

    #[test]
    fn a_contour_grows_the_mask_at_any_size() {
        let (w, h) = (1920, 1080);
        let m: Vec<f32> = (0..w * h).map(|i| if i % w < 960 { 1.0 } else { 0.0 }).collect();
        let cut = Cut {
            contour: 4.0,
            ..Cut::default()
        };
        let g = work(&m, &cut, w, h);
        assert_eq!(g[500 * w + 963], 1.0);
        assert_eq!(g[500 * w + 965], 0.0);
    }

    #[test]
    fn the_method_is_kept_with_the_settings() {
        let cut: Cut = serde_json::from_str(r#"{"method":"plate"}"#).unwrap();
        assert_eq!(cut.method, Method::Plate);
        assert_eq!(Cut::default().method, Method::Auto);
    }

    #[test]
    fn what_cannot_run_falls_back_on_the_built_in_model() {
        // The built-in one and none: nothing more to try.
        assert_eq!(ahead(Method::Auto, true, 3), Err(String::new()));
        assert_eq!(ahead(Method::None, true, 3), Err(String::new()));
        // The finer one: tried (its model, then the graphics card, say why not).
        assert_eq!(ahead(Method::Fine, false, 0), Ok(()));
        // The empty set: the tracking, then views of it.
        assert_eq!(ahead(Method::Plate, false, 3), Err("No tracking".into()));
        assert_eq!(ahead(Method::Plate, true, 0), Err("No picture of the empty set".into()));
        assert_eq!(ahead(Method::Plate, true, 1), Ok(()));
        // The model on its way, or not fetched.
        assert_eq!(fetch_why(Fetch::Coming { done: 0.5 }), "The model is being fetched");
        assert_eq!(fetch_why(Fetch::Failed { error: "HTTP 404".into() }), "HTTP 404");
        // What finds them then: the built-in model, the reason kept for the page.
        let cam = Cam::new("pic", Cut { method: Method::Plate, ..Cut::default() }, Plate::default());
        let pic = Pixmap::new(64, 36).unwrap();
        let small = shrink(&pic, W, H);
        let r = finely(&cam, std::path::Path::new("/nonexistent"), &mut FineState::default(), &pic, &small, None);
        assert!(r.is_none());
        assert_eq!(*lock(&cam.using), (Method::Auto, "No tracking".to_string()));
    }

    #[test]
    fn another_method_measures_its_need_again() {
        let cam = Cam::new("pic", Cut::default(), Plate::default());
        *lock(&cam.period) = 0.02;
        cam.update_need();
        let auto = cam.need();
        cam.set_cut(Cut { method: Method::Plate, ..Cut::default() });
        // Taken longer by the empty set's model, before it is measured.
        assert!(cam.need() > auto, "{} {auto}", cam.need());
        // The same method: kept.
        let plate = cam.need();
        cam.set_cut(Cut { method: Method::Plate, edge: 10.0, ..Cut::default() });
        assert_eq!(cam.need(), plate);
    }
}
