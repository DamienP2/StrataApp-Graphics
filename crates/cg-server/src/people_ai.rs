//! The model cutting the people out, chosen in the Core (Réglages › Système
//! › IA, need `people.matte` of strata-app.toml; docs/APPLIS.md of the Core,
//! « L'IA : modèles et services »): read at launch from the runtime (`ai`),
//! then given by the Core at each change (`POST /strata/ai`, taken at once,
//! no restart); tried on a picture when asked (`POST /strata/ai/test`);
//! what is loaded told back (`POST /api/ai/loaded`).
//!
//! Each camera cutting with the AI runs it on a thread of its own
//! (`Matte`): a picture given whenever the last is done, the camera's other
//! pictures following the newest mask (`crate::people_motion`). Without a
//! graphics card, a model ready, or while it loads, the built-in model cuts
//! them (`crate::people`).

use std::collections::{BTreeMap, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

use axum::Json;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tiny_skia::Pixmap;

use crate::people_matte::Matter;
use crate::people_motion::Luma;
use crate::people_net::Place;

/// The need of strata-app.toml.
pub const NEED: &str = "people.matte";

/// Why the built-in model cuts the people (the page translates them).
pub const NO_MODEL: &str = "No AI model chosen in the Core";
pub const NO_GPU: &str = "No graphics card for the AI";
pub const LOADING: &str = "Loading the AI model";
pub const LATE: &str = "The AI model is late";
pub const MAXINE: &str = "NVIDIA Maxine is not supported yet";
pub const SAM_NEEDS_DETECTOR: &str =
    "SAM 2.1 needs the people detector of MODNet: download MODNet in the Core";

/// The model chosen for a need, as the Core gives it.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Choice {
    pub need: String,
    pub model: String,
    pub name: String,
    pub runtime: String,
    pub ready: bool,
    pub why: Option<String>,
    pub dir: String,
    pub files: BTreeMap<String, String>,
    pub gpu: Option<Gpu>,
    pub key: Option<String>,
    pub evaluation: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Gpu {
    pub pci: String,
    pub index: Option<i32>,
    pub name: String,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

/// The choice now, and how many times it changed.
fn chosen() -> &'static Mutex<(u64, Option<Choice>)> {
    static C: Mutex<(u64, Option<Choice>)> = Mutex::new((0, None));
    &C
}

pub fn current() -> (u64, Option<Choice>) {
    lock(chosen()).clone()
}

/// The Core's choice from now on (the cameras take it at their next picture).
pub fn set(c: Option<Choice>) {
    let mut now = lock(chosen());
    if now.1 != c {
        if let Some(c) = &c {
            tracing::info!("people: the Core chose {} (ready: {})", c.model, c.ready);
        }
        now.0 += 1;
        now.1 = c;
    }
}

/// From the runtime of the Core (`ai`), read at launch and every 10 s.
pub fn set_from_runtime(rt: &Value) {
    if let Some(v) = rt.get("ai").and_then(|a| a.get(NEED)) {
        set(serde_json::from_value(v.clone())
            .ok()
            .filter(|c: &Choice| !c.model.is_empty()));
    }
}

/// The models of the AI run on the processor where there is no graphics
/// card (to try them on a machine without one; not for the air).
fn cpu_ok() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var("STRATA_PEOPLE_AI_CPU").is_ok_and(|v| v == "1"))
}

/// Where the model chosen runs, or why it cannot.
pub fn usable(c: Option<&Choice>) -> Result<Place, String> {
    let c = c.ok_or(NO_MODEL)?;
    if c.model == "maxine-aigs" {
        return Err(MAXINE.into());
    }
    if !matches!(c.model.as_str(), "modnet-yolox" | "sam2.1-tiny") {
        return Err(format!("{} is not supported", c.model));
    }
    if !c.ready {
        return Err(c
            .why
            .clone()
            .unwrap_or_else(|| "The model is not ready".into()));
    }
    let gpu = c.gpu.as_ref().and_then(|g| g.index);
    if gpu.is_none() && !cpu_ok() {
        return Err(NO_GPU.into());
    }
    Ok(Place {
        gpu,
        ..Place::default()
    })
}

/// Where TensorRT keeps its engines (`<data>/ai-engines`).
static CACHE: OnceLock<PathBuf> = OnceLock::new();

pub fn set_data(data: &std::path::Path) {
    let _ = CACHE.set(data.join("ai-engines"));
}

/// The seconds of the server, for the people followed.
pub fn seconds() -> f64 {
    static T0: OnceLock<Instant> = OnceLock::new();
    T0.get_or_init(Instant::now).elapsed().as_secs_f64()
}

// ---------- What is loaded, told to the Core ----------

/// The models loaded by the cameras (how many of each), the newest last,
/// and what the Core was last told.
#[derive(Default)]
struct Loaded {
    models: Vec<(String, Option<String>)>,
    told: Option<Option<String>>,
}

fn loaded() -> &'static Mutex<Loaded> {
    static L: OnceLock<Mutex<Loaded>> = OnceLock::new();
    L.get_or_init(Default::default)
}

/// Says to the Core what is loaded now (`model: null`: nothing), when it changed.
fn tell(l: &mut Loaded) {
    let now = l.models.last().cloned();
    let model = now.as_ref().map(|(m, _)| m.clone());
    if l.told.as_ref() == Some(&model) {
        return;
    }
    l.told = Some(model.clone());
    let mut body = json!({ "need": NEED, "model": model });
    if let Some(pci) = now.and_then(|(_, p)| p) {
        body["gpu"] = json!(pci);
    }
    let _ = std::thread::Builder::new()
        .name("cg-ai-loaded".into())
        .spawn(move || post_loaded(crate::core::core(), &body));
}

/// `POST /api/ai/loaded` (the Core knows the plugin by `X-Strata-App`).
fn post_loaded(core: &crate::core::Core, body: &Value) {
    if let Err(e) = core.post("/api/ai/loaded", body) {
        tracing::debug!("people: {e}");
    }
}

fn add_loaded(model: &str, pci: Option<String>) {
    let mut l = lock(loaded());
    l.models.push((model.to_string(), pci));
    tell(&mut l);
}

fn remove_loaded(model: &str) {
    let mut l = lock(loaded());
    if let Some(i) = l.models.iter().rposition(|(m, _)| m == model) {
        l.models.remove(i);
    }
    tell(&mut l);
}

// ---------- A camera's AI, on its thread ----------

/// How the model of a camera goes.
#[derive(Debug, Clone, PartialEq)]
pub enum State {
    Loading,
    Ready { provider: String },
    Failed(String),
}

/// A mask the model gave, of the picture `luma`.
pub struct Done {
    pub alpha: Vec<f32>,
    pub w: usize,
    pub h: usize,
    pub luma: Luma,
}

struct Job {
    pic: Arc<Pixmap>,
    luma: Luma,
    t: f64,
}

#[derive(Default)]
struct Shared {
    state: Mutex<Option<State>>,
    job: Mutex<Option<Job>>,
    wake: Condvar,
    done: Mutex<Option<Done>>,
    busy: AtomicBool,
    stop: AtomicBool,
    /// Seconds between two pictures of the camera.
    period: Mutex<f64>,
    took: Mutex<VecDeque<f64>>,
}

/// The model chosen, running for one camera.
pub struct Matte {
    /// The choice it was made for (`current().0`).
    pub chosen: u64,
    pub model: String,
    shared: Arc<Shared>,
}

impl Matte {
    /// Starts loading the model `c` (the camera `name`'s); `place` from `usable`.
    pub fn start(chosen: u64, c: &Choice, place: Place, name: &str) -> Self {
        let shared = Arc::new(Shared::default());
        *lock(&shared.state) = Some(State::Loading);
        let (sh, c2) = (shared.clone(), c.clone());
        let spawned = std::thread::Builder::new()
            .name(format!("cg-ai-{name}"))
            .spawn(move || {
                crate::rt::lower(10);
                work(&sh, &c2, &place)
            });
        if let Err(e) = spawned {
            *lock(&shared.state) = Some(State::Failed(e.to_string()));
        }
        Self {
            chosen,
            model: c.model.clone(),
            shared,
        }
    }

    pub fn state(&self) -> State {
        lock(&self.shared.state).clone().unwrap_or(State::Loading)
    }

    /// Gives it the camera's picture when the last is done (else nothing).
    pub fn offer(&self, pic: &Arc<Pixmap>, luma: &Luma, period: f64) {
        *lock(&self.shared.period) = period;
        if self.shared.busy.swap(true, Ordering::AcqRel) {
            return;
        }
        *lock(&self.shared.job) = Some(Job {
            pic: pic.clone(),
            luma: luma.clone(),
            t: seconds(),
        });
        self.shared.wake.notify_one();
    }

    /// The mask it gave since last asked.
    pub fn take(&self) -> Option<Done> {
        lock(&self.shared.done).take()
    }

    /// Milliseconds a picture takes (the middle of the last ones).
    pub fn ms(&self) -> Option<f64> {
        let took = lock(&self.shared.took);
        let mut t: Vec<f64> = took.iter().copied().collect();
        t.sort_by(f64::total_cmp);
        t.get(t.len() / 2).copied()
    }
}

impl Drop for Matte {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::Relaxed);
        self.shared.wake.notify_all();
    }
}

/// The thread: the model loaded (and run once at each size), then each picture given.
fn work(sh: &Shared, c: &Choice, place: &Place) {
    let loaded = Matter::load(c, place, CACHE.get().map(|p| p.as_path()))
        .and_then(|mut m| m.warm().map(|_| m));
    let mut m = match loaded {
        Ok(m) => m,
        Err(e) => {
            tracing::warn!("people: {}: {e}", c.model);
            *lock(&sh.state) = Some(State::Failed(e));
            return;
        }
    };
    tracing::info!("people: {} on {}", c.model, m.provider);
    *lock(&sh.state) = Some(State::Ready {
        provider: m.provider.clone(),
    });
    let pci = place.gpu.and(c.gpu.as_ref().map(|g| g.pci.clone()));
    add_loaded(&c.model, pci);
    while !sh.stop.load(Ordering::Relaxed) {
        let job = {
            let mut j = lock(&sh.job);
            while j.is_none() && !sh.stop.load(Ordering::Relaxed) {
                j = sh
                    .wake
                    .wait_timeout(j, Duration::from_millis(200))
                    .map_or_else(|p| p.into_inner().0, |r| r.0);
            }
            j.take()
        };
        let Some(job) = job else {
            break;
        };
        m.period = *lock(&sh.period);
        let t0 = Instant::now();
        let r = m.run(&job.pic, job.t);
        let ms = t0.elapsed().as_secs_f64() * 1000.0;
        match r {
            Ok((alpha, w, h)) => {
                *lock(&sh.done) = Some(Done {
                    alpha,
                    w,
                    h,
                    luma: job.luma,
                });
                let mut took = lock(&sh.took);
                took.push_back(ms);
                while took.len() > 50 {
                    took.pop_front();
                }
            }
            Err(e) => {
                tracing::warn!("people: {}: {e}", c.model);
                *lock(&sh.state) = Some(State::Failed(e));
                sh.busy.store(false, Ordering::Release);
                break;
            }
        }
        sh.busy.store(false, Ordering::Release);
    }
    drop(m);
    remove_loaded(&c.model);
}

// ---------- The Core's calls ----------

/// `POST /strata/ai`: the model chosen changed (taken by the cameras at their next picture).
pub async fn notify(Json(v): Json<Value>) -> Json<Value> {
    let c: Option<Choice> = serde_json::from_value(v)
        .ok()
        .filter(|c: &Choice| !c.model.is_empty());
    if c.as_ref()
        .is_none_or(|c| c.need.is_empty() || c.need == NEED)
    {
        set(c);
    }
    Json(json!({ "ok": true }))
}

/// The picture a model is tried on: the astronaut of the tests, at 1920 × 1080.
fn test_picture() -> Option<Pixmap> {
    let img = image::load_from_memory(include_bytes!("../tests/fixtures/people.jpg")).ok()?;
    let img = img
        .resize_exact(1920, 1080, image::imageops::FilterType::Triangle)
        .to_rgba8();
    Pixmap::from_vec(img.into_raw(), tiny_skia::IntSize::from_wh(1920, 1080)?)
}

/// The model `c` loaded apart and run on the test picture: milliseconds a picture.
pub fn try_model(c: &Choice) -> Result<f64, String> {
    let place = usable(Some(c))?;
    let mut m = Matter::load(c, &place, CACHE.get().map(|p| p.as_path()))?;
    m.warm()?;
    let pic = test_picture().ok_or("no test picture")?;
    let mut t = Vec::new();
    for i in 0..12 {
        let t0 = Instant::now();
        m.run(&pic, i as f64 / 25.0)?;
        t.push(t0.elapsed().as_secs_f64() * 1000.0);
    }
    // The first ones are slower.
    let mut t = t.split_off(2);
    t.sort_by(f64::total_cmp);
    Ok((t[t.len() / 2] * 10.0).round() / 10.0)
}

/// `POST /strata/ai/test`: `{"ms": …}` or `{"error": …}` (within the minute the Core waits).
pub async fn test(Json(c): Json<Choice>) -> Json<Value> {
    let run = tokio::task::spawn_blocking(move || try_model(&c));
    let r = match tokio::time::timeout(Duration::from_secs(55), run).await {
        Ok(Ok(r)) => r,
        Ok(Err(e)) => Err(e.to_string()),
        Err(_) => Err("The model took too long to load".into()),
    };
    Json(match r {
        Ok(ms) => json!({ "ms": ms }),
        Err(e) => json!({ "error": e }),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn choice(model: &str) -> Choice {
        Choice {
            need: NEED.into(),
            model: model.into(),
            ready: true,
            gpu: Some(Gpu {
                pci: "0000:01:00.0".into(),
                index: Some(0),
                name: "RTX".into(),
            }),
            ..Choice::default()
        }
    }

    #[test]
    fn what_cannot_run_says_why() {
        assert_eq!(usable(None).unwrap_err(), NO_MODEL);
        assert_eq!(usable(Some(&choice("maxine-aigs"))).unwrap_err(), MAXINE);
        let not = Choice {
            ready: false,
            why: Some("the model is not downloaded".into()),
            ..choice("modnet-yolox")
        };
        assert_eq!(
            usable(Some(&not)).unwrap_err(),
            "the model is not downloaded"
        );
        let cpu = Choice {
            gpu: None,
            ..choice("modnet-yolox")
        };
        assert_eq!(usable(Some(&cpu)).unwrap_err(), NO_GPU);
        assert_eq!(usable(Some(&choice("sam2.1-tiny"))).unwrap().gpu, Some(0));
        assert!(usable(Some(&choice("whisper-small"))).is_err());
    }

    #[test]
    fn the_choice_of_the_runtime_and_of_the_core_is_taken() {
        let rt = json!({ "ai": { "people.matte": {
            "need": "people.matte", "model": "modnet-yolox", "name": "MODNet + détection", "runtime": "onnxruntime",
            "ready": true, "why": null, "dir": "/m/modnet-yolox",
            "files": { "modnet.onnx": "/m/modnet-yolox/modnet.onnx", "yolox_s.onnx": "/m/modnet-yolox/yolox_s.onnx" },
            "gpuMb": 600, "gpu": { "pci": "0000:01:00.0", "index": 0, "name": "NVIDIA RTX A4000" },
            "key": null, "evaluation": false
        } } });
        set_from_runtime(&rt);
        let (n, c) = current();
        let c = c.unwrap();
        assert_eq!(
            (c.model.as_str(), c.gpu.as_ref().unwrap().index),
            ("modnet-yolox", Some(0))
        );
        assert_eq!(c.files["modnet.onnx"], "/m/modnet-yolox/modnet.onnx");
        // The same again: nothing changed.
        set_from_runtime(&rt);
        assert_eq!(current().0, n);
        // The Core says another one: taken.
        let rt2 = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        let mut sam = rt["ai"]["people.matte"].clone();
        sam["model"] = json!("sam2.1-tiny");
        let answer = rt2.block_on(notify(Json(sam)));
        assert_eq!(answer.0, json!({ "ok": true }));
        assert_eq!(current().1.unwrap().model, "sam2.1-tiny");
        assert!(current().0 > n);
        // Another need's: not ours.
        let _ = rt2.block_on(notify(Json(
            json!({ "need": "speech", "model": "whisper-small", "ready": true }),
        )));
        assert_eq!(current().1.unwrap().model, "sam2.1-tiny");
    }

    #[test]
    fn a_model_that_cannot_run_is_tried_and_says_why() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .unwrap();
        let r = rt.block_on(test(Json(choice("maxine-aigs"))));
        assert_eq!(r.0, json!({ "error": MAXINE }));
        // Its files missing.
        let r = rt.block_on(test(Json(choice("modnet-yolox"))));
        assert!(r.0["error"].is_string(), "{}", r.0);
    }

    /// A Core on this machine answering `answers` in turn: the requests it got.
    fn fake_core(answers: Vec<Value>) -> (String, std::thread::JoinHandle<Vec<String>>) {
        use std::io::{Read, Write};
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", l.local_addr().unwrap());
        let h = std::thread::spawn(move || {
            let mut got = Vec::new();
            for a in answers {
                let (mut c, _) = l.accept().unwrap();
                let mut buf = vec![0u8; 65536];
                let mut req = Vec::new();
                // The head, then the body it announces.
                loop {
                    let n = c.read(&mut buf).unwrap();
                    req.extend_from_slice(&buf[..n]);
                    let text = String::from_utf8_lossy(&req).to_string();
                    if let Some(end) = text.find("\r\n\r\n") {
                        let len = text
                            .lines()
                            .find_map(|l| {
                                l.to_ascii_lowercase()
                                    .strip_prefix("content-length:")
                                    .map(|v| v.trim().parse::<usize>().unwrap())
                            })
                            .unwrap_or(0);
                        if req.len() >= end + 4 + len || n == 0 {
                            break;
                        }
                    }
                }
                got.push(String::from_utf8_lossy(&req).to_string());
                let body = a.to_string();
                let _ = write!(c, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
            }
            got
        });
        (url, h)
    }

    #[test]
    fn with_a_core_the_choice_is_read_and_what_is_loaded_told() {
        let rt = json!({ "ai": { "people.matte": { "need": "people.matte", "model": "modnet-yolox", "ready": false, "why": "the model is not downloaded" } } });
        let (url, h) = fake_core(vec![rt, json!({ "ok": true })]);
        let core = crate::core::Core::new(&url);
        // At launch: the runtime.
        let got = core.get("/api/apps/graphics/runtime").unwrap();
        let c: Choice = serde_json::from_value(got["ai"][NEED].clone()).unwrap();
        assert_eq!(usable(Some(&c)).unwrap_err(), "the model is not downloaded");
        // Loaded: told.
        post_loaded(
            &core,
            &json!({ "need": NEED, "model": "modnet-yolox", "gpu": "0000:01:00.0" }),
        );
        let reqs = h.join().unwrap();
        assert!(
            reqs[0].starts_with("GET /api/apps/graphics/runtime "),
            "{}",
            reqs[0]
        );
        let post = &reqs[1];
        assert!(post.starts_with("POST /api/ai/loaded "), "{post}");
        assert!(
            post.to_ascii_lowercase().contains("x-strata-app: graphics"),
            "{post}"
        );
        let body: Value =
            serde_json::from_str(&post[post.find("\r\n\r\n").unwrap() + 4..]).unwrap();
        assert_eq!(
            body,
            json!({ "need": "people.matte", "model": "modnet-yolox", "gpu": "0000:01:00.0" })
        );
    }

    #[test]
    fn the_core_is_told_what_is_loaded_once_each_change() {
        let mut l = Loaded::default();
        l.models
            .push(("modnet-yolox".into(), Some("0000:01:00.0".into())));
        tell(&mut l);
        assert_eq!(l.told, Some(Some("modnet-yolox".into())));
        // A second camera with the same: nothing new to say.
        l.models.push(("modnet-yolox".into(), None));
        tell(&mut l);
        l.models.clear();
        tell(&mut l);
        assert_eq!(l.told, Some(None));
    }

    /// A video of `STRATA_TEST_AI` (`frames/*.png`): MODNet given one picture
    /// in three, its mask two pictures late, carried to each picture
    /// (`people_motion`) or held, against MODNet on every picture. On the
    /// processor, with ONNX Runtime from `STRATA_ONNXRUNTIME`: skipped without them.
    #[test]
    fn between_two_masks_the_people_are_followed() {
        use crate::people_matte::{planar_of, Rect};
        use crate::people_motion::{Fresh, Temporal};
        let Some(dir) = std::env::var_os("STRATA_TEST_AI").map(PathBuf::from) else {
            return;
        };
        let d = dir.join("modnet-yolox");
        let frames = dir.join("frames");
        if !d.exists() || !frames.exists() {
            return;
        }
        let files = std::fs::read_dir(&d)
            .unwrap()
            .flatten()
            .map(|e| {
                (
                    e.file_name().to_string_lossy().into_owned(),
                    e.path().display().to_string(),
                )
            })
            .collect();
        let c = Choice {
            model: "modnet-yolox".into(),
            dir: d.display().to_string(),
            files,
            ready: true,
            ..Choice::default()
        };
        let mut every = Matter::load(&c, &Place::default(), None).unwrap();
        let mut some = Matter::load(&c, &Place::default(), None).unwrap();
        let mut list: Vec<PathBuf> = std::fs::read_dir(&frames)
            .unwrap()
            .flatten()
            .map(|e| e.path())
            .collect();
        list.sort();
        let (mut temporal, mut held) = (Temporal::default(), None::<Vec<f32>>);
        let mut waiting: VecDeque<(usize, Fresh)> = VecDeque::new();
        let (mut carried_iou, mut held_iou, mut n) = (0.0, 0.0, 0);
        let mut step_ms = Vec::new();
        let iou = |a: &[f32], b: &[f32]| {
            let i = a
                .iter()
                .zip(b)
                .filter(|(a, b)| **a > 0.5 && **b > 0.5)
                .count();
            let u = a
                .iter()
                .zip(b)
                .filter(|(a, b)| **a > 0.5 || **b > 0.5)
                .count();
            if u == 0 {
                1.0
            } else {
                i as f64 / u as f64
            }
        };
        for (i, f) in list.iter().take(30).enumerate() {
            let img = image::open(f).unwrap().to_rgba8();
            let (w, h) = img.dimensions();
            let pic = Pixmap::from_vec(img.into_raw(), tiny_skia::IntSize::from_wh(w, h).unwrap())
                .unwrap();
            let t = i as f64 / 10.0;
            let all = Rect {
                x0: 0.0,
                y0: 0.0,
                x1: w as f32,
                y1: h as f32,
            };
            let x = planar_of(&pic, &all, 480, 270, [0.0; 3], |p| p);
            let picture: Vec<[f32; 3]> = (0..480 * 270)
                .map(|k| [x[k], x[480 * 270 + k], x[2 * 480 * 270 + k]])
                .collect();
            let luma = Luma::of(i as u64, &picture, 480, 270);
            let (truth, tw, th) = every.run(&pic, t).unwrap();
            if let Some(out) = std::env::var_os("STRATA_TEST_OUT") {
                let g = image::GrayImage::from_raw(
                    tw as u32,
                    th as u32,
                    truth.iter().map(|v| (v * 255.0) as u8).collect(),
                )
                .unwrap();
                g.save(PathBuf::from(out).join(format!("v{i:03}.png")))
                    .unwrap();
            }
            if i % 3 == 0 {
                let (alpha, mw, mh) = some.run(&pic, t).unwrap();
                waiting.push_back((
                    i + 2,
                    Fresh {
                        alpha,
                        w: mw,
                        h: mh,
                        luma: luma.clone(),
                    },
                ));
            }
            let fresh = waiting
                .front()
                .filter(|(at, _)| *at <= i)
                .is_some()
                .then(|| waiting.pop_front().unwrap().1);
            if let Some(f) = &fresh {
                held = Some(f.alpha.clone());
            }
            let t0 = Instant::now();
            let out = temporal
                .step(&luma, fresh, 60.0)
                .map(|(m, _, _)| m.to_vec());
            step_ms.push(t0.elapsed().as_secs_f64() * 1000.0);
            if let (Some(out), Some(held), true) =
                (&out, &held, std::env::var_os("STRATA_TEST_OUT").is_some())
            {
                let cov = |m: &[f32]| m.iter().filter(|v| **v > 0.5).count();
                eprintln!(
                    "{i}: truth {} out {} held {} iou {:.3} {:.3} people {}",
                    cov(&truth),
                    cov(out),
                    cov(held),
                    iou(out, &truth),
                    iou(held, &truth),
                    every.tracker.tracks.len()
                );
            }
            if let (Some(out), Some(held)) = (out, &held) {
                carried_iou += iou(&out, &truth);
                held_iou += iou(held, &truth);
                n += 1;
            }
        }
        let (c, h) = (carried_iou / n as f64, held_iou / n as f64);
        step_ms.sort_by(f64::total_cmp);
        println!(
            "{n} pictures: carried {c:.3}, held {h:.3} (IoU with MODNet on each); a step {:.1} ms",
            step_ms[step_ms.len() / 2]
        );
        assert!(c > h, "carried {c}, held {h}");
    }
}
