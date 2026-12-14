//! A head driven by hand (the Cameras page): turned at a speed while its
//! joystick is held, zoomed likewise, sent home; where it looks read back.
//! VISCA over IP (`crate::visca`), on the camera's saved settings: one
//! thread a camera while its page asks, gone a while after.
//!
//! Safety:
//!
//! - nothing is driven unless the camera's VISCA control is on and its type
//!   is a head (`Model::drivable`);
//! - never during a sweep of the empty set (`crate::sweep`), which takes the
//!   head from here;
//! - a speed lasts [`HOLD`] unless asked again: a page that goes away (the
//!   network, the browser) leaves the head stopped;
//! - a command at most every [`STEP`], and only when the speed asked
//!   changes (its VISCA bytes).

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::extract::{Path as UrlPath, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::{Deserialize, Serialize};

use crate::auth::CurrentUser;
use crate::inputs::{InputConfig, InputKind};
use crate::state::Shared;
use crate::visca::{self, Model};

/// A speed asked lasts this long unless asked again.
pub const HOLD: Duration = Duration::from_millis(700);
/// Commands at most this often.
pub const STEP: Duration = Duration::from_millis(60);
/// Where it looks, read this often.
const READ: Duration = Duration::from_millis(300);
/// The thread ends this long after the page last asked.
const IDLE: Duration = Duration::from_secs(15);
/// Connected again after a failure this long after.
const RETRY: Duration = Duration::from_secs(2);

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

/// Where a head is driven: its address, its port, its model.
type Target = (String, u16, Model);

/// What the page asked: speeds −1 to 1 (pan to the right, tilt up, zoom
/// tele), until when, home.
#[derive(Debug, Clone, Copy, Default)]
struct Want {
    pan: f64,
    tilt: f64,
    zoom: f64,
    until: Option<Instant>,
    home: bool,
}

impl Want {
    /// The speeds now (none once `until` is past).
    fn now(&self) -> (f64, f64, f64) {
        match self.until {
            Some(u) if Instant::now() < u => (self.pan, self.tilt, self.zoom),
            _ => (0.0, 0.0, 0.0),
        }
    }
}

/// How the head goes, for the page.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HeadState {
    /// `off` (not driven: its VISCA control off, not a head), `connecting`,
    /// `connected`, `failed`.
    pub state: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// The head's model, as it says.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<&'static str>,
    /// Degrees.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pan: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tilt: Option<f64>,
    /// 0 (widest) to 1 (tele, optical).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub zoom: Option<f64>,
    /// Commands sent to drive it.
    pub sent: u64,
}

/// One head driven.
struct Head {
    target: Target,
    want: Mutex<Want>,
    state: Mutex<HeadState>,
    asked: Mutex<Instant>,
    stop: AtomicBool,
    sent: AtomicU64,
}

impl Head {
    fn new(target: Target) -> Self {
        Self {
            target,
            want: Mutex::default(),
            state: Mutex::new(HeadState {
                state: "connecting",
                ..Default::default()
            }),
            asked: Mutex::new(Instant::now()),
            stop: AtomicBool::new(false),
            sent: AtomicU64::new(0),
        }
    }

    fn set(&self, f: impl FnOnce(&mut HeadState)) {
        f(&mut lock(&self.state));
    }

    fn status(&self) -> HeadState {
        HeadState {
            sent: self.sent.load(Ordering::Relaxed),
            ..lock(&self.state).clone()
        }
    }
}

/// What is sent to a head (VISCA over IP; a fake one in the tests).
pub trait Drive {
    fn command(&mut self, payload: &[u8]) -> Result<(), visca::Error>;
    fn position(&mut self) -> Result<visca::Ptz, visca::Error>;
    fn model(&self) -> Model;
}

impl Drive for visca::Client {
    fn command(&mut self, payload: &[u8]) -> Result<(), visca::Error> {
        visca::Client::command(self, payload)
    }
    fn position(&mut self) -> Result<visca::Ptz, visca::Error> {
        visca::Client::position(self)
    }
    fn model(&self) -> Model {
        self.model
    }
}

/// The thread of a head: connected, driven as asked, read back.
fn run(head: Arc<Head>, connect: impl Fn(&Target) -> Result<Box<dyn Drive + Send>, visca::Error>) {
    let mut client: Option<Box<dyn Drive + Send>> = None;
    let mut tried: Option<Instant> = None;
    // The last bytes sent (none: not known, sent again).
    let (mut moving, mut zooming): (Option<Vec<u8>>, Option<Vec<u8>>) = (None, None);
    let mut read = Instant::now() - READ;
    loop {
        let idle = lock(&head.asked).elapsed() > IDLE;
        if head.stop.load(Ordering::Relaxed) || idle {
            // Left moving: stopped.
            if let Some(c) = client.as_mut() {
                let still = visca::pan_tilt_drive(0.0, 0.0);
                if moving.as_ref().is_some_and(|m| *m != still) {
                    let _ = c.command(&still);
                }
                let still = visca::zoom_variable(0.0);
                if zooming.as_ref().is_some_and(|z| *z != still) {
                    let _ = c.command(&still);
                }
            }
            break;
        }
        let Some(c) = client.as_mut() else {
            if tried.is_none_or(|t| t.elapsed() > RETRY) {
                tried = Some(Instant::now());
                head.set(|s| {
                    s.state = if s.state == "failed" {
                        "failed"
                    } else {
                        "connecting"
                    }
                });
                match connect(&head.target) {
                    Ok(c) => {
                        let model = c.model().name();
                        head.set(|s| {
                            (s.state, s.error, s.model) = ("connected", None, Some(model));
                        });
                        client = Some(c);
                        (moving, zooming) = (None, None);
                    }
                    Err(e) => head.set(|s| (s.state, s.error) = ("failed", Some(e.to_string()))),
                }
            }
            std::thread::sleep(STEP);
            continue;
        };
        let want = {
            let mut w = lock(&head.want);
            let home = std::mem::take(&mut w.home);
            (w.now(), home)
        };
        let ((pan, tilt, zoom), home) = want;
        let mut done: Result<(), visca::Error> = Ok(());
        let pt = visca::pan_tilt_drive(pan, tilt);
        if home {
            done = c.command(&visca::HOME);
            head.sent.fetch_add(1, Ordering::Relaxed);
            // On its way home: not stopped until driven again.
            moving = Some(visca::pan_tilt_drive(0.0, 0.0));
        }
        if done.is_ok() && moving.as_ref() != Some(&pt) {
            done = c.command(&pt);
            head.sent.fetch_add(1, Ordering::Relaxed);
            moving = Some(pt);
        }
        let z = visca::zoom_variable(zoom);
        if done.is_ok() && zooming.as_ref() != Some(&z) {
            done = c.command(&z);
            head.sent.fetch_add(1, Ordering::Relaxed);
            zooming = Some(z);
        }
        if done.is_ok() && read.elapsed() >= READ {
            read = Instant::now();
            match c.position() {
                Ok(p) => head.set(|s| {
                    s.state = "connected";
                    s.error = None;
                    s.pan = Some(p.pan);
                    s.tilt = Some(p.tilt);
                    s.zoom =
                        Some(f64::from(p.zoom.min(visca::ZOOM_TELE)) / f64::from(visca::ZOOM_TELE));
                }),
                Err(e) => done = Err(e),
            }
        }
        if let Err(e) = done {
            // Refused: said, still connected; silent: connected again.
            let silent = !matches!(e, visca::Error::Refused(_));
            head.set(|s| {
                (s.state, s.error) = (
                    if silent { "failed" } else { "connected" },
                    Some(e.to_string()),
                )
            });
            if silent {
                client = None;
                tried = Some(Instant::now());
            }
            (moving, zooming) = (None, None);
        }
        std::thread::sleep(STEP);
    }
}

/// The heads driven by hand, by camera.
#[derive(Default)]
pub struct Heads {
    heads: Mutex<HashMap<String, Arc<Head>>>,
}

impl Heads {
    /// Camera `id`'s head on `target`, its thread started (again, when its
    /// settings changed); none while it cannot start.
    fn head(&self, id: &str, target: Target) -> Option<Arc<Head>> {
        self.head_with(id, target, |t| {
            visca::Client::connect(&t.0, t.1, t.2).map(|c| Box::new(c) as Box<dyn Drive + Send>)
        })
    }

    fn head_with(
        &self,
        id: &str,
        target: Target,
        connect: impl Fn(&Target) -> Result<Box<dyn Drive + Send>, visca::Error> + Send + 'static,
    ) -> Option<Arc<Head>> {
        let mut heads = lock(&self.heads);
        if let Some(h) = heads.get(id) {
            if h.target == target
                && !h.stop.load(Ordering::Relaxed)
                && lock(&h.asked).elapsed() < IDLE
            {
                *lock(&h.asked) = Instant::now();
                return Some(h.clone());
            }
            h.stop.store(true, Ordering::Relaxed);
        }
        let h = Arc::new(Head::new(target));
        let run_h = h.clone();
        std::thread::Builder::new()
            .name(format!("cg-ptz-{id}"))
            .spawn(move || run(run_h, connect))
            .ok()?;
        heads.insert(id.to_string(), h.clone());
        Some(h)
    }

    /// Camera `id`'s head no longer driven by hand (a sweep takes it, its
    /// settings changed): stopped, its thread ends.
    pub fn release(&self, id: &str) {
        if let Some(h) = lock(&self.heads).remove(id) {
            h.stop.store(true, Ordering::Relaxed);
        }
    }

    pub fn stop_all(&self) {
        for h in lock(&self.heads).drain().map(|(_, h)| h) {
            h.stop.store(true, Ordering::Relaxed);
        }
    }
}

/// Where camera `c`'s head is driven: none when it is not (its VISCA
/// control off, not a head, no address).
pub fn target(c: &InputConfig) -> Option<Target> {
    let v = &c.visca;
    let address = if v.address.trim().is_empty() {
        c.from.trim()
    } else {
        v.address.trim()
    };
    (v.on && v.model.drivable() && !address.is_empty()).then(|| {
        (
            address.to_string(),
            if v.port == 0 { visca::PORT } else { v.port },
            v.model,
        )
    })
}

/// What the page asks of a head.
#[derive(Debug, Default, Deserialize)]
pub struct Ask {
    /// Speeds, −1 to 1: pan to the right, tilt up, zoom tele.
    #[serde(default)]
    pan: f64,
    #[serde(default)]
    tilt: f64,
    #[serde(default)]
    zoom: f64,
    /// Back to its home position.
    #[serde(default)]
    home: bool,
}

/// The camera's saved settings, when it is a tracked camera.
fn camera(s: &crate::state::AppState, id: &str) -> Option<InputConfig> {
    s.config
        .load()
        .inputs
        .iter()
        .find(|i| i.id == id && i.kind == InputKind::Tracking)
        .cloned()
}

/// `GET /api/inputs/<id>/head`: how its head goes (connected, where it
/// looks); asked every half second by the page, which keeps it connected.
pub async fn status(
    State(s): State<Shared>,
    CurrentUser(me): CurrentUser,
    UrlPath(id): UrlPath<String>,
) -> Response {
    if !me.is_admin() {
        return StatusCode::FORBIDDEN.into_response();
    }
    let Some(c) = camera(&s, &id) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let Some(target) = target(&c) else {
        s.ptz.release(&id);
        return Json(HeadState {
            state: "off",
            ..Default::default()
        })
        .into_response();
    };
    if s.sweeps.running(&id) {
        return Json(HeadState {
            state: "off",
            error: Some("sweep".into()),
            ..Default::default()
        })
        .into_response();
    }
    match s.ptz.head(&id, target) {
        Some(h) => Json(h.status()).into_response(),
        None => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}

/// `POST /api/inputs/<id>/head` `{"pan", "tilt", "zoom"}` (speeds, −1 to
/// 1, held [`HOLD`] unless asked again; all 0: stopped) or `{"home": true}`.
/// 409: not driven (its VISCA control off, not a head), or a sweep runs.
pub async fn drive(
    State(s): State<Shared>,
    CurrentUser(me): CurrentUser,
    UrlPath(id): UrlPath<String>,
    Json(ask): Json<Ask>,
) -> Response {
    if !me.is_admin() {
        return StatusCode::FORBIDDEN.into_response();
    }
    let Some(c) = camera(&s, &id) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let Some(target) = target(&c) else {
        return StatusCode::CONFLICT.into_response();
    };
    if s.sweeps.running(&id) {
        return StatusCode::CONFLICT.into_response();
    }
    let Some(h) = s.ptz.head(&id, target) else {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    };
    let clamp = |v: f64| {
        if v.is_finite() {
            v.clamp(-1.0, 1.0)
        } else {
            0.0
        }
    };
    let mut w = lock(&h.want);
    *w = Want {
        pan: clamp(ask.pan),
        tilt: clamp(ask.tilt),
        zoom: clamp(ask.zoom),
        until: Some(Instant::now() + HOLD),
        home: ask.home || w.home,
    };
    StatusCode::NO_CONTENT.into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What a head received.
    #[derive(Default)]
    struct Seen {
        sent: Vec<Vec<u8>>,
    }

    struct Fake(Arc<Mutex<Seen>>);

    impl Drive for Fake {
        fn command(&mut self, payload: &[u8]) -> Result<(), visca::Error> {
            lock(&self.0).sent.push(payload.to_vec());
            Ok(())
        }
        fn position(&mut self) -> Result<visca::Ptz, visca::Error> {
            Ok(visca::Ptz {
                pan: 12.5,
                tilt: -3.0,
                zoom: 0x2000,
            })
        }
        fn model(&self) -> Model {
            Model::Am7
        }
    }

    fn wait(until: impl Fn() -> bool) {
        let end = Instant::now() + Duration::from_secs(3);
        while !until() && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// The joystick turns the head while held, once a speed (not at each
    /// request), stops it when the page asks no more; home; read back.
    #[test]
    fn the_head_turns_while_held_and_stops_alone() {
        let seen = Arc::new(Mutex::new(Seen::default()));
        let heads = Heads::default();
        let target: Target = ("10.0.0.1".into(), visca::PORT, Model::Am7);
        let s2 = seen.clone();
        let h = heads
            .head_with("am7", target.clone(), move |_| {
                Ok(Box::new(Fake(s2.clone())) as Box<dyn Drive + Send>)
            })
            .unwrap();
        wait(|| h.status().state == "connected" && h.status().pan.is_some());
        let st = h.status();
        assert_eq!(
            (st.model, st.pan, st.tilt, st.zoom),
            (Some("BRC-AM7"), Some(12.5), Some(-3.0), Some(0.5))
        );
        // Held to the right and up, asked again and again: one command.
        for _ in 0..5 {
            *lock(&h.want) = Want {
                pan: 1.0,
                tilt: 0.5,
                zoom: 0.0,
                until: Some(Instant::now() + HOLD),
                home: false,
            };
            std::thread::sleep(Duration::from_millis(30));
        }
        let right = visca::pan_tilt_drive(1.0, 0.5);
        assert_eq!(
            right,
            vec![0x81, 0x01, 0x06, 0x01, 0x18, 0x0C, 0x02, 0x01, 0xFF]
        );
        wait(|| lock(&seen).sent.contains(&right));
        assert_eq!(lock(&seen).sent.iter().filter(|p| **p == right).count(), 1);
        // Not asked again: stopped by itself.
        let still = visca::pan_tilt_drive(0.0, 0.0);
        assert_eq!(
            still,
            vec![0x81, 0x01, 0x06, 0x01, 0x01, 0x01, 0x03, 0x03, 0xFF]
        );
        wait(|| lock(&seen).sent.last() == Some(&still));
        assert_eq!(lock(&seen).sent.last(), Some(&still));
        // Zoom tele, then home.
        *lock(&h.want) = Want {
            zoom: 1.0,
            until: Some(Instant::now() + HOLD),
            ..Default::default()
        };
        wait(|| {
            lock(&seen)
                .sent
                .contains(&vec![0x81, 0x01, 0x04, 0x07, 0x27, 0xFF])
        });
        lock(&h.want).home = true;
        wait(|| lock(&seen).sent.contains(&visca::HOME.to_vec()));
        // A command at most every step.
        assert!(h.status().sent >= 4);
        // Released: its thread ends, the zoom stopped.
        heads.release("am7");
        wait(|| lock(&seen).sent.last() == Some(&vec![0x81, 0x01, 0x04, 0x07, 0x00, 0xFF]));
        assert_eq!(
            lock(&seen).sent.last(),
            Some(&vec![0x81, 0x01, 0x04, 0x07, 0x00, 0xFF])
        );
    }

    /// Only a head with its VISCA control on, an address (its own or its
    /// tracking's) and a type that is driven.
    #[test]
    fn only_a_head_switched_on_is_driven() {
        let cam = |visca: serde_json::Value, from: &str| -> InputConfig {
            serde_json::from_value(serde_json::json!({"id": "c", "name": "C", "kind": "tracking", "from": from, "visca": visca})).unwrap()
        };
        assert_eq!(
            target(&cam(
                serde_json::json!({"on": false, "address": "10.0.0.1"}),
                ""
            )),
            None
        );
        assert_eq!(target(&cam(serde_json::json!({"on": true}), "")), None);
        assert_eq!(
            target(&cam(serde_json::json!({"on": true}), "10.0.0.9")),
            Some(("10.0.0.9".into(), visca::PORT, Model::Auto))
        );
        assert_eq!(
            target(&cam(
                serde_json::json!({"on": true, "address": "10.0.0.1", "port": 1259, "model": "fr7"}),
                ""
            )),
            Some(("10.0.0.1".into(), 1259, Model::Fr7))
        );
        assert_eq!(
            target(&cam(
                serde_json::json!({"on": true, "address": "10.0.0.1", "model": "fixed"}),
                ""
            )),
            None
        );
        assert_eq!(
            target(&cam(
                serde_json::json!({"on": true, "address": "10.0.0.1", "model": "other"}),
                ""
            )),
            None
        );
    }

    #[test]
    fn speeds_become_visca_drives() {
        assert_eq!(
            visca::pan_tilt_drive(-0.5, -1.0),
            vec![0x81, 0x01, 0x06, 0x01, 0x0C, 0x17, 0x01, 0x02, 0xFF]
        );
        assert_eq!(visca::pan_tilt_drive(f64::NAN, 0.0)[6..8], [0x03, 0x03]);
        assert_eq!(
            visca::zoom_variable(-0.3),
            vec![0x81, 0x01, 0x04, 0x07, 0x32, 0xFF]
        );
        assert_eq!(
            visca::zoom_variable(0.0),
            vec![0x81, 0x01, 0x04, 0x07, 0x00, 0xFF]
        );
    }
}
