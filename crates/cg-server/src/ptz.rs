//! A head driven by hand (the Cameras page): turned at a speed while its
//! joystick is held, zoomed likewise, sent home; where it looks read back.
//! One thread a camera while its page asks, gone a while after.
//!
//! How it is reached: VISCA over IP (`crate::visca`) first; when that does
//! not answer, the camera's web commands with its account (HTTP/CGI,
//! `crate::sonycgi`). With an account, it is checked on the web commands
//! too. How it goes is told as it is measured: connected (and by which
//! way), the account refused, unreachable, or no answer, with the last
//! error.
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
//!   changes.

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
use crate::sonycgi::{self, Cgi, Dialect};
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

/// Where a head is driven, and with which account.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    pub address: String,
    /// VISCA over IP.
    pub port: u16,
    pub model: Model,
    /// The web commands.
    pub http: u16,
    pub user: String,
    pub password: String,
}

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
    /// `connected`, `refused` (the account), `unreachable` (nothing at that
    /// address, or nothing listening), `silent` (no answer).
    pub state: &'static str,
    /// The last error, short (connected: what does not work, e.g. the
    /// other way).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// How it is driven: `visca`, `http`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub via: Option<&'static str>,
    /// The head's model, as it says.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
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

/// Why a head is not driven.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Fail {
    /// Nothing at that address, or nothing listening.
    Unreachable(String),
    /// The account refused (or one asked for).
    Refused(String),
    /// No answer.
    Silent(String),
    /// A command not taken: still connected.
    Command(String),
}

impl Fail {
    fn state(&self) -> &'static str {
        match self {
            Self::Unreachable(_) => "unreachable",
            Self::Refused(_) => "refused",
            Self::Silent(_) => "silent",
            Self::Command(_) => "connected",
        }
    }

    fn text(&self) -> String {
        match self {
            Self::Unreachable(e) | Self::Refused(e) | Self::Silent(e) | Self::Command(e) => {
                e.clone()
            }
        }
    }
}

impl From<visca::Error> for Fail {
    fn from(e: visca::Error) -> Self {
        match e {
            visca::Error::Silent => Self::Silent("no VISCA answer".into()),
            visca::Error::Io(x) => Self::Unreachable(x),
            visca::Error::Refused(_)
            | visca::Error::Unknown(_)
            | visca::Error::NotDriven
            | visca::Error::Control(_) => Self::Command(format!("VISCA: {e}")),
        }
    }
}

impl From<sonycgi::Error> for Fail {
    fn from(e: sonycgi::Error) -> Self {
        match e {
            sonycgi::Error::Unreachable(x) => Self::Unreachable(format!("HTTP: {x}")),
            sonycgi::Error::Refused => Self::Refused("account refused".into()),
            other => Self::Command(other.to_string()),
        }
    }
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

/// What drives a head (VISCA over IP, the web commands; a fake one in the
/// tests): speeds −1 to 1.
pub trait Drive {
    fn pan_tilt(&mut self, pan: f64, tilt: f64) -> Result<(), Fail>;
    fn zoom(&mut self, zoom: f64) -> Result<(), Fail>;
    fn home(&mut self) -> Result<(), Fail>;
    /// Pan and tilt (degrees), zoom (0 to 1); none when it cannot say.
    fn position(&mut self) -> Result<Option<(f64, f64, f64)>, Fail>;
    /// Its model, as it says.
    fn name(&self) -> String;
    /// `visca`, `http`.
    fn via(&self) -> &'static str;
    /// What does not work, connected all the same (the other way).
    fn note(&self) -> Option<String> {
        None
    }
}

fn zoom_of(z: u16) -> f64 {
    f64::from(z.min(visca::ZOOM_TELE)) / f64::from(visca::ZOOM_TELE)
}

/// A head over VISCA over IP.
struct ViscaHead {
    c: visca::Client,
    note: Option<String>,
    /// Its inquiries go unanswered: where it looks not read, RESET asked
    /// now and then to know it is there.
    pinged: Instant,
}

/// A blind head asked if it is there this often.
const PING: Duration = Duration::from_secs(3);

impl Drive for ViscaHead {
    fn pan_tilt(&mut self, pan: f64, tilt: f64) -> Result<(), Fail> {
        Ok(self.c.command(&visca::pan_tilt_drive(pan, tilt))?)
    }
    fn zoom(&mut self, zoom: f64) -> Result<(), Fail> {
        Ok(self.c.command(&visca::zoom_variable(zoom))?)
    }
    fn home(&mut self) -> Result<(), Fail> {
        Ok(self.c.command(&visca::HOME)?)
    }
    fn position(&mut self) -> Result<Option<(f64, f64, f64)>, Fail> {
        if self.c.mute {
            if self.pinged.elapsed() >= PING {
                self.pinged = Instant::now();
                self.c.ping()?;
            }
            return Ok(None);
        }
        let p = self.c.position()?;
        Ok(Some((p.pan, p.tilt, zoom_of(p.zoom))))
    }
    fn name(&self) -> String {
        self.c.model.name().to_string()
    }
    fn via(&self) -> &'static str {
        "visca"
    }
    fn note(&self) -> Option<String> {
        let visca = [
            self.c.note(),
            self.c.mute.then_some("inquiries not answered"),
        ];
        let visca: Vec<&str> = visca.into_iter().flatten().collect();
        let visca = (!visca.is_empty()).then(|| format!("VISCA: {}", visca.join(", ")));
        let all: Vec<String> = [visca, self.note.clone()].into_iter().flatten().collect();
        (!all.is_empty()).then(|| all.join(" · "))
    }
}

/// A head over its web commands.
struct CgiHead {
    cgi: Cgi,
    name: String,
    model: Model,
    /// The driving commands it takes, once known.
    dialect: Option<Dialect>,
    /// Where it looks cannot be asked (not answered as known).
    blind: bool,
    note: Option<String>,
}

impl CgiHead {
    /// The command of `uri` in the camera's dialect (tried in turn until one is taken).
    fn drive(&mut self, uri: impl Fn(Dialect) -> String) -> Result<(), Fail> {
        if let Some(d) = self.dialect {
            self.cgi.get(&uri(d))?;
            return Ok(());
        }
        let mut last = sonycgi::Error::NotTaken;
        for d in [Dialect::Move, Dialect::Continuous] {
            match self.cgi.get(&uri(d)) {
                Ok(_) => {
                    self.dialect = Some(d);
                    return Ok(());
                }
                Err(sonycgi::Error::Status(s)) => last = sonycgi::Error::Status(s),
                Err(e) => return Err(e.into()),
            }
        }
        Err(last.into())
    }
}

impl Drive for CgiHead {
    fn pan_tilt(&mut self, pan: f64, tilt: f64) -> Result<(), Fail> {
        self.drive(|d| sonycgi::pan_tilt_uri(d, pan, tilt))
    }
    fn zoom(&mut self, zoom: f64) -> Result<(), Fail> {
        self.drive(|d| sonycgi::zoom_uri(d, zoom))
    }
    fn home(&mut self) -> Result<(), Fail> {
        self.cgi.get(sonycgi::HOME)?;
        Ok(())
    }
    fn position(&mut self) -> Result<Option<(f64, f64, f64)>, Fail> {
        if self.blind {
            return Ok(None);
        }
        match self.cgi.get("/command/inquiry.cgi?inq=ptzf") {
            Ok(body) => match sonycgi::ptzf(&body) {
                Some((p, t, z)) => Ok(Some((
                    self.model.degrees(p),
                    self.model.degrees(t),
                    zoom_of(z.min(0xFFFF) as u16),
                ))),
                None => {
                    self.blind = true;
                    Ok(None)
                }
            },
            Err(sonycgi::Error::Status(_)) => {
                self.blind = true;
                Ok(None)
            }
            Err(e) => Err(e.into()),
        }
    }
    fn name(&self) -> String {
        self.name.clone()
    }
    fn via(&self) -> &'static str {
        "http"
    }
    fn note(&self) -> Option<String> {
        self.note.clone()
    }
}

/// The model of the name a camera gives on the web.
fn model_named(name: &str, set: Model) -> Model {
    let n = name.to_ascii_uppercase();
    if set != Model::Auto {
        set
    } else if n.contains("AM7") {
        Model::Am7
    } else if n.contains("FR7") {
        Model::Fr7
    } else {
        Model::Auto
    }
}

/// The head of `t`, reached: VISCA over IP, else the web commands (with
/// its account); with an account, checked on the web too.
pub fn connect(t: &Target) -> Result<Box<dyn Drive + Send>, Fail> {
    let account = !t.user.trim().is_empty();
    let mut cgi = Cgi::new(&t.address, t.http, t.user.trim(), &t.password);
    match visca::Client::open(&t.address, t.port, t.model, false) {
        Ok(c) => {
            let note = if account {
                match cgi.model() {
                    Err(sonycgi::Error::Refused) => Some("HTTP: account refused".to_string()),
                    Err(sonycgi::Error::Unreachable(e)) => Some(format!("HTTP: {e}")),
                    _ => None,
                }
            } else {
                None
            };
            Ok(Box::new(ViscaHead {
                c,
                note,
                pinged: Instant::now(),
            }))
        }
        Err(ve) => {
            let visca = Fail::from(ve);
            match cgi.model() {
                Ok(name) => {
                    let model = model_named(&name, t.model);
                    Ok(Box::new(CgiHead {
                        cgi,
                        name: if name.is_empty() {
                            model.name().to_string()
                        } else {
                            name
                        },
                        model,
                        dialect: None,
                        blind: false,
                        note: Some(format!("VISCA: {}", visca.text())),
                    }))
                }
                Err(sonycgi::Error::Refused) => Err(Fail::Refused(if account {
                    "account refused".into()
                } else {
                    "an account is asked".into()
                })),
                // Something answers on the web: the VISCA error.
                Err(sonycgi::Error::Status(_)) | Err(sonycgi::Error::NotTaken) => Err(visca),
                // Neither way: unreachable, both said.
                Err(sonycgi::Error::Unreachable(e)) => {
                    Err(Fail::Unreachable(format!("{}, HTTP: {e}", visca.text())))
                }
            }
        }
    }
}

/// The thread of a head: connected, driven as asked, read back.
fn run(head: Arc<Head>, connect: impl Fn(&Target) -> Result<Box<dyn Drive + Send>, Fail>) {
    let mut client: Option<Box<dyn Drive + Send>> = None;
    let mut tried: Option<Instant> = None;
    // The last speeds sent (as VISCA would say them; none: not known, sent again).
    let (mut moving, mut zooming): (Option<Vec<u8>>, Option<Vec<u8>>) = (None, None);
    let mut read = Instant::now() - READ;
    let still_pt = visca::pan_tilt_drive(0.0, 0.0);
    let still_z = visca::zoom_variable(0.0);
    loop {
        let idle = lock(&head.asked).elapsed() > IDLE;
        if head.stop.load(Ordering::Relaxed) || idle {
            // Left moving: stopped.
            if let Some(c) = client.as_mut() {
                if moving.as_ref().is_some_and(|m| *m != still_pt) {
                    let _ = c.pan_tilt(0.0, 0.0);
                }
                if zooming.as_ref().is_some_and(|z| *z != still_z) {
                    let _ = c.zoom(0.0);
                }
            }
            break;
        }
        let Some(c) = client.as_mut() else {
            if tried.is_none_or(|t| t.elapsed() > RETRY) {
                tried = Some(Instant::now());
                match connect(&head.target) {
                    Ok(c) => {
                        let (name, via, note) = (c.name(), c.via(), c.note());
                        head.set(|s| {
                            (s.state, s.error, s.via, s.model) =
                                ("connected", note, Some(via), Some(name));
                        });
                        client = Some(c);
                        (moving, zooming) = (None, None);
                        read = Instant::now() - READ;
                    }
                    Err(e) => head.set(|s| {
                        (s.state, s.error, s.via) = (e.state(), Some(e.text()), None);
                        (s.pan, s.tilt, s.zoom) = (None, None, None);
                    }),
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
        let mut done: Result<(), Fail> = Ok(());
        let pt = visca::pan_tilt_drive(pan, tilt);
        if home {
            done = c.home();
            head.sent.fetch_add(1, Ordering::Relaxed);
            // On its way home: not stopped until driven again.
            moving = Some(still_pt.clone());
        }
        if done.is_ok() && moving.as_ref() != Some(&pt) {
            done = c.pan_tilt(pan, tilt);
            head.sent.fetch_add(1, Ordering::Relaxed);
            moving = Some(pt);
        }
        let z = visca::zoom_variable(zoom);
        if done.is_ok() && zooming.as_ref() != Some(&z) {
            done = c.zoom(zoom);
            head.sent.fetch_add(1, Ordering::Relaxed);
            zooming = Some(z);
        }
        if done.is_ok() && read.elapsed() >= READ {
            read = Instant::now();
            match c.position() {
                Ok(p) => {
                    let note = c.note();
                    head.set(|s| {
                        s.state = "connected";
                        s.error = note;
                        (s.pan, s.tilt, s.zoom) = (p.map(|x| x.0), p.map(|x| x.1), p.map(|x| x.2));
                    })
                }
                Err(e) => done = Err(e),
            }
        }
        if let Err(e) = done {
            // A command not taken: said, still connected; else connected again.
            let lost = !matches!(e, Fail::Command(_));
            head.set(|s| (s.state, s.error) = (e.state(), Some(e.text())));
            if lost {
                client = None;
                tried = Some(Instant::now());
                head.set(|s| s.via = None);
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
        self.head_with(id, target, connect)
    }

    fn head_with(
        &self,
        id: &str,
        target: Target,
        connect: impl Fn(&Target) -> Result<Box<dyn Drive + Send>, Fail> + Send + 'static,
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
    (v.on && v.model.drivable() && !address.is_empty()).then(|| Target {
        address: address.to_string(),
        port: if v.port == 0 { visca::PORT } else { v.port },
        model: v.model,
        http: if v.http == 0 { 80 } else { v.http },
        user: v.user.clone(),
        password: v.password.clone(),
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
    if !me.has(crate::rights::CAMERAS) {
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
    if !me.has(crate::rights::CAMERAS) {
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
        fn pan_tilt(&mut self, pan: f64, tilt: f64) -> Result<(), Fail> {
            lock(&self.0).sent.push(visca::pan_tilt_drive(pan, tilt));
            Ok(())
        }
        fn zoom(&mut self, zoom: f64) -> Result<(), Fail> {
            lock(&self.0).sent.push(visca::zoom_variable(zoom));
            Ok(())
        }
        fn home(&mut self) -> Result<(), Fail> {
            lock(&self.0).sent.push(visca::HOME.to_vec());
            Ok(())
        }
        fn position(&mut self) -> Result<Option<(f64, f64, f64)>, Fail> {
            Ok(Some((12.5, -3.0, zoom_of(0x2000))))
        }
        fn name(&self) -> String {
            "BRC-AM7".into()
        }
        fn via(&self) -> &'static str {
            "visca"
        }
    }

    fn at(address: &str, port: u16, model: Model) -> Target {
        Target {
            address: address.into(),
            port,
            model,
            http: 80,
            user: String::new(),
            password: String::new(),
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
        let target = at("10.0.0.1", visca::PORT, Model::Am7);
        let s2 = seen.clone();
        let h = heads
            .head_with("am7", target.clone(), move |_| {
                Ok(Box::new(Fake(s2.clone())) as Box<dyn Drive + Send>)
            })
            .unwrap();
        wait(|| h.status().state == "connected" && h.status().pan.is_some());
        let st = h.status();
        assert_eq!(
            (st.model.as_deref(), st.via, st.pan, st.tilt, st.zoom),
            (
                Some("BRC-AM7"),
                Some("visca"),
                Some(12.5),
                Some(-3.0),
                Some(0.5)
            )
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
            Some(at("10.0.0.9", visca::PORT, Model::Auto))
        );
        assert_eq!(
            target(&cam(
                serde_json::json!({"on": true, "address": "10.0.0.1", "port": 1259, "model": "fr7"}),
                ""
            )),
            Some(at("10.0.0.1", 1259, Model::Fr7))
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

    /// A real connection: VISCA over IP answered, or the web commands with
    /// the account; refused, unreachable, silent said as they are.
    #[test]
    fn the_connection_is_told_as_it_is() {
        let free_udp = || {
            std::net::UdpSocket::bind("127.0.0.1:0")
                .unwrap()
                .local_addr()
                .unwrap()
                .port()
        };
        let free_tcp = || {
            std::net::TcpListener::bind("127.0.0.1:0")
                .unwrap()
                .local_addr()
                .unwrap()
                .port()
        };
        let (web, seen) = crate::sonycgi::tests::camera("admin", "secret");
        let with = |port: u16, http: u16, password: &str| Target {
            http,
            user: "admin".into(),
            password: password.into(),
            ..at("127.0.0.1", port, Model::Auto)
        };
        // VISCA over IP answers: driven by it, the account checked on the web.
        let head = visca::fake::Fake::start(Model::Am7, 0.0, 0.0, 0.0);
        let mut c = connect(&with(head.addr.port(), web, "secret")).unwrap();
        // The port 52381 of this machine may be taken (by another run).
        let port = visca::hub(false)
            .unwrap()
            .note()
            .map(|n| format!("VISCA: {n}"));
        assert_eq!(
            (c.via(), c.name().as_str(), c.note()),
            ("visca", "BRC-AM7", port.clone())
        );
        c.pan_tilt(1.0, 0.0).unwrap();
        c.home().unwrap();
        assert_eq!(
            head.head().drives,
            vec![visca::pan_tilt_drive(1.0, 0.0), visca::HOME.to_vec()]
        );
        let c = connect(&with(head.addr.port(), web, "wrong")).unwrap();
        let refused = [port, Some("HTTP: account refused".into())];
        let refused: Vec<String> = refused.into_iter().flatten().collect();
        assert_eq!(c.note(), Some(refused.join(" · ")));
        // VISCA silent: the web commands, with the account.
        head.head().deaf = true;
        let mut c = connect(&with(head.addr.port(), web, "secret")).unwrap();
        assert_eq!((c.via(), c.name().as_str()), ("http", "BRC-AM7"));
        assert_eq!(c.note().as_deref(), Some("VISCA: no VISCA answer"));
        c.pan_tilt(-0.5, 0.5).unwrap();
        c.zoom(0.0).unwrap();
        c.home().unwrap();
        let p = c.position().unwrap().unwrap();
        assert!(
            (p.0 - 10.937).abs() < 1e-3 && (p.1 + 30.0).abs() < 1e-9 && (p.2 - 0.5).abs() < 1e-9,
            "{p:?}"
        );
        let asked = seen.lock().unwrap().clone();
        assert!(
            asked.contains(&"/command/ptzf.cgi?Move=up-left,12".to_string()),
            "{asked:?}"
        );
        assert!(asked.contains(&"/command/ptzf.cgi?Move=stop,zoom".to_string()));
        assert!(asked.contains(&sonycgi::HOME.to_string()));
        // The account refused; none given.
        let refused =
            |e: Result<Box<dyn Drive + Send>, Fail>| e.err().map(|f| (f.state(), f.text()));
        assert_eq!(
            refused(connect(&with(head.addr.port(), web, "wrong"))),
            Some(("refused", "account refused".into()))
        );
        assert_eq!(
            refused(connect(&Target {
                user: String::new(),
                ..with(head.addr.port(), web, "")
            })),
            Some(("refused", "an account is asked".into()))
        );
        // Nothing there.
        let gone = refused(connect(&with(free_udp(), free_tcp(), "secret"))).unwrap();
        assert_eq!(gone.0, "unreachable", "{gone:?}");
    }

    /// The FR7: answers from a port of its own, to port 52381 (the port of
    /// the shared socket); refuses sequence number 0 after RESET.
    #[test]
    fn a_head_answering_as_the_fr7_is_driven() {
        let hub = visca::hub(false).unwrap();
        let fr7 = |ip: &str| {
            let f = visca::fake::Fake::start_on(ip, Model::Fr7, 10.0, 0.0, 0.0);
            f.head().answer_to = Some(hub.port());
            f.head().strict_seq = true;
            f
        };
        let f = fr7("127.0.0.6");
        let mut c = connect(&at("127.0.0.6", f.addr.port(), Model::Auto)).unwrap();
        assert_eq!((c.via(), c.name().as_str()), ("visca", "ILME-FR7"));
        assert_eq!(
            c.note().as_deref(),
            hub.note().map(|n| format!("VISCA: {n}")).as_deref()
        );
        let p = c.position().unwrap().unwrap();
        assert!((p.0 - 10.0).abs() < 0.01, "{p:?}");
        c.pan_tilt(-1.0, 0.0).unwrap();
        assert_eq!(f.head().drives, vec![visca::pan_tilt_drive(-1.0, 0.0)]);
        // Its inquiries unanswered: driven, where it looks not read.
        let f = fr7("127.0.0.7");
        f.head().mute_inquiries = true;
        let mut c = connect(&at("127.0.0.7", f.addr.port(), Model::Auto)).unwrap();
        assert_eq!(c.via(), "visca");
        assert!(
            c.note().unwrap().contains("inquiries not answered"),
            "{:?}",
            c.note()
        );
        assert_eq!(c.position().unwrap(), None);
        c.zoom(0.5).unwrap();
        assert_eq!(f.head().drives, vec![visca::zoom_variable(0.5)]);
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
