//! The empty set swept by the head itself (`crate::visca`): from where it
//! looks, over a grid of directions around it, at two or three zooms (the
//! widest, then tighter up to `Ask::zoom` times), one view of the empty set
//! taken at each when the picture is still (`crate::people_plate`); then
//! back where it was.
//!
//! Safety (any of these: stopped, and back to where it was):
//!
//! - nothing is driven unless the camera's VISCA control is on;
//! - not started, and stopped, while a channel has a graphic following it
//!   in its layers (taken, on air or going out): [`busy`];
//! - not started without tracking (no sample for `Timing::lost`), stopped
//!   when it stops coming or when it stays put while the head turns
//!   (`Fail::Froze`);
//! - stopped when the head answers no more, refuses a command, does not
//!   reach where it was sent, or is found elsewhere than where it was sent
//!   (`MOVED` degrees: someone else drives it);
//! - moderate speeds (about 10°/s), `Timing::most` at most in all;
//! - a short log of what it did.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

use axum::extract::{Path as UrlPath, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::{Deserialize, Serialize};

use cg_core::tracking::{CameraSample, FOCAL_MM, SENSOR_MM};

use crate::auth::CurrentUser;
use crate::inputs::{InputKind, Visca};
use crate::state::{AppState, Shared};
use crate::visca::{self, Limits, Ptz, ZOOM_TELE};

/// Found this far from where it was sent: someone else drives it, degrees.
pub const MOVED: f64 = 0.5;
/// There, degrees (and zoom steps).
const THERE: f64 = 0.05;
const ZOOM_THERE: i32 = 32;
/// Two views of a row or a column share this much.
const OVERLAP: f64 = 0.3;
/// A zoom that changes the focal length less than this did not zoom.
const ZOOMED: f64 = 1.15;
/// Lines of the log kept.
const LOG: usize = 40;

/// What is swept: the pan and the tilt each way from where it looks
/// (degrees), the tightest zoom (times the widest).
#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
pub struct Ask {
    pub pan: f64,
    pub tilt: f64,
    pub zoom: f64,
}

impl Ask {
    pub fn clamped(self) -> Self {
        Self {
            pan: self.pan.clamp(0.0, 170.0),
            tilt: self.tilt.clamp(0.0, 60.0),
            zoom: self.zoom.clamp(1.0, 10.0),
        }
    }

    /// The zooms, times the widest: one, two up to twice, else three.
    pub fn ratios(&self) -> Vec<f64> {
        let z = self.zoom.max(1.0);
        if z < 1.05 {
            vec![1.0]
        } else if z <= 2.0 {
            vec![1.0, z]
        } else {
            vec![1.0, z.sqrt(), z]
        }
    }
}

/// Why it stopped.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fail {
    Off,
    NoAddress,
    OnAir,
    NoTracking,
    Froze,
    Silent,
    Refused,
    Unknown,
    NotThere,
    Moved,
    NoPicture,
    TooLong,
    Stopped,
}

impl Fail {
    /// What the page shows (translated there).
    pub fn text(self) -> &'static str {
        match self {
            Self::Off => "VISCA control is off",
            Self::NoAddress => "No address",
            Self::OnAir => "On air",
            Self::NoTracking => "No tracking",
            Self::Froze => "Tracking froze",
            Self::Silent => "The head does not answer",
            Self::Refused => "The head refused",
            Self::Unknown => "Unknown head",
            Self::NotThere => "The head did not get there",
            Self::Moved => "The head was moved",
            Self::NoPicture => "No picture",
            Self::TooLong => "Too long",
            Self::Stopped => "Stopped",
        }
    }
}

impl From<visca::Error> for Fail {
    fn from(e: visca::Error) -> Self {
        match e {
            visca::Error::Refused(_) | visca::Error::Control(_) => Self::Refused,
            visca::Error::Unknown(_) => Self::Unknown,
            visca::Error::Silent | visca::Error::Io(_) => Self::Silent,
            visca::Error::NotDriven => Self::Off,
        }
    }
}

/// The head, as the sweep drives it.
pub trait Head {
    fn position(&mut self) -> Result<Ptz, Fail>;
    /// Sent there (not waited for).
    fn go(&mut self, pan: f64, tilt: f64) -> Result<(), Fail>;
    fn zoom(&mut self, z: u16) -> Result<(), Fail>;
    /// Where it can look, standing as it does at `tilt`.
    fn limits(&self, tilt: f64) -> Limits;
}

impl Head for visca::Client {
    fn position(&mut self) -> Result<Ptz, Fail> {
        visca::Client::position(self).map_err(Fail::from)
    }
    fn go(&mut self, pan: f64, tilt: f64) -> Result<(), Fail> {
        visca::Client::go(self, pan, tilt).map_err(Fail::from)
    }
    fn zoom(&mut self, z: u16) -> Result<(), Fail> {
        visca::Client::zoom(self, z).map_err(Fail::from)
    }
    fn limits(&self, tilt: f64) -> Limits {
        self.model.limits(tilt)
    }
}

/// What the sweep sees: the tracking, the pictures, the channels.
pub trait Eyes {
    /// The newest sample of the tracking, and when it came.
    fn sample(&self) -> Option<(Instant, CameraSample)>;
    /// A view of the empty set taken from one of the next pictures: whether
    /// it was kept (not when what it sees is known), Err when none came.
    fn snap(&self, wait: Duration) -> Result<bool, ()>;
    /// A channel has a graphic following it ([`busy`]).
    fn on_air(&self) -> bool;
}

/// How long things take (shorter in the tests).
#[derive(Debug, Clone, Copy)]
pub struct Timing {
    /// Between two looks.
    pub poll: Duration,
    /// Still for this long (the tracking within `still` degrees).
    pub still_for: Duration,
    pub still: f64,
    /// Still within this long, else the tracking is not.
    pub settle: Duration,
    /// No sample for this long: the tracking is lost.
    pub lost: Duration,
    /// A picture within this long.
    pub picture: Duration,
    /// Degrees a second the head turns at least, about (how long a move may take).
    pub speed: f64,
    /// Longer than this: stopped.
    pub most: Duration,
}

impl Default for Timing {
    fn default() -> Self {
        Self {
            poll: Duration::from_millis(100),
            still_for: Duration::from_millis(400),
            still: 0.05,
            settle: Duration::from_secs(6),
            lost: Duration::from_secs(1),
            picture: Duration::from_secs(4),
            speed: 3.0,
            most: Duration::from_secs(15 * 60),
        }
    }
}

/// Where a sweep is, for the page.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Phase {
    Running,
    Returning,
    Done,
    Stopped,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Line {
    /// Seconds since it started.
    pub at: f64,
    pub what: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pan: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tilt: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub zoom: Option<u16>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Status {
    pub phase: Phase,
    /// Directions looked at, of `total` (as planned so far).
    pub done: usize,
    pub total: usize,
    /// Views kept.
    pub kept: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<&'static str>,
    pub log: Vec<Line>,
}

/// A sweep under way (or the last one).
pub struct Job {
    status: Mutex<Status>,
    stop: AtomicBool,
    started: Instant,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

impl Default for Job {
    fn default() -> Self {
        Self {
            status: Mutex::new(Status {
                phase: Phase::Running,
                done: 0,
                total: 0,
                kept: 0,
                error: None,
                log: Vec::new(),
            }),
            stop: AtomicBool::new(false),
            started: Instant::now(),
        }
    }
}

impl Job {
    pub fn status(&self) -> Status {
        lock(&self.status).clone()
    }

    pub fn stop(&self) {
        self.stop.store(true, Ordering::Relaxed);
    }

    fn log(&self, what: &'static str, at: Option<Ptz>) {
        let line = Line {
            at: (self.started.elapsed().as_secs_f64() * 10.0).round() / 10.0,
            what,
            pan: at.map(|p| (p.pan * 10.0).round() / 10.0),
            tilt: at.map(|p| (p.tilt * 10.0).round() / 10.0),
            zoom: at.map(|p| p.zoom),
        };
        tracing::info!(
            what,
            pan = line.pan,
            tilt = line.tilt,
            zoom = line.zoom,
            "sweep"
        );
        let mut s = lock(&self.status);
        s.log.push(line);
        if s.log.len() > LOG {
            s.log.remove(0);
        }
    }

    fn set(&self, f: impl FnOnce(&mut Status)) {
        f(&mut lock(&self.status));
    }

    /// Refused before anything was driven.
    fn refuse(&self, why: Fail) {
        self.log(why.text(), None);
        self.set(|s| {
            s.phase = Phase::Failed;
            s.error = Some(why.text());
        });
    }

    fn running(&self) -> bool {
        matches!(lock(&self.status).phase, Phase::Running | Phase::Returning)
    }
}

/// The angles a picture covers across and down, degrees (16:9).
pub fn view(focal: f64, sensor: f64) -> (f64, f64) {
    let f = if focal > 0.0 { focal } else { FOCAL_MM };
    let s = if sensor > 0.0 { sensor } else { SENSOR_MM };
    let across = 2.0 * (s / 2.0 / f).atan().to_degrees();
    let down = 2.0 * (s * 9.0 / 16.0 / 2.0 / f).atan().to_degrees();
    (across, down)
}

/// Where the views of width `w` go to cover `lo` to `hi`, sharing `OVERLAP`.
fn spread(lo: f64, hi: f64, w: f64) -> Vec<f64> {
    if hi - lo <= w {
        return vec![(lo + hi) / 2.0];
    }
    let n = ((hi - lo - w) / (w * (1.0 - OVERLAP)) - 1e-9).ceil() as usize + 1;
    (0..n)
        .map(|i| lo + w / 2.0 + i as f64 * (hi - lo - w) / (n - 1) as f64)
        .collect()
}

/// The directions (pan, tilt) that cover `half` degrees each way around
/// `center` with pictures `angle` wide and high, within `lim`: rows from
/// the top, each the other way from the one before (the shortest moves),
/// further apart in pan where the camera looks up or down.
pub fn grid(
    center: (f64, f64),
    half: (f64, f64),
    angle: (f64, f64),
    lim: &Limits,
) -> Vec<(f64, f64)> {
    let inside = |c: f64, h: f64, (lo, hi): (f64, f64)| ((c - h).max(lo), (c + h).min(hi));
    let (t0, t1) = inside(center.1, half.1, lim.tilt);
    let (p0, p1) = inside(center.0, half.0, lim.pan);
    let mut out = Vec::new();
    let mut rows = spread(t0, t1, angle.1);
    rows.reverse();
    for (k, tilt) in rows.into_iter().enumerate() {
        let w = (angle.0 / tilt.to_radians().cos().abs().max(0.3)).min(180.0);
        let mut cols = spread(p0, p1, w);
        if k % 2 == 1 {
            cols.reverse();
        }
        out.extend(cols.into_iter().map(|p| (p, tilt)));
    }
    out
}

/// The zoom that gives `focal`, from the (zoom, focal) known: between the
/// two around it, else on from the nearest, each step zooming by the same
/// ratio (20 times over the optical range when nothing else is known).
pub fn zoom_for(focal: f64, known: &[(u16, f64)]) -> u16 {
    let ln = |f: f64| f.max(0.1).ln();
    let mut k: Vec<(f64, f64)> = known.iter().map(|(z, f)| (f64::from(*z), ln(*f))).collect();
    k.sort_by(|a, b| a.0.total_cmp(&b.0));
    k.dedup_by(|a, b| a.0 == b.0);
    let want = ln(focal);
    let default = 20f64.ln() / f64::from(ZOOM_TELE);
    let z = match k.as_slice() {
        [] => 0.0,
        [(z, f)] => z + (want - f) / default,
        _ => {
            // The two around it (or the two at that end).
            let i = k
                .iter()
                .position(|(_, f)| *f >= want)
                .unwrap_or(k.len() - 1)
                .clamp(1, k.len() - 1);
            let ((za, fa), (zb, fb)) = (k[i - 1], k[i]);
            let slope = if (fb - fa).abs() > 1e-6 && zb > za {
                (fb - fa) / (zb - za)
            } else {
                default
            };
            za + (want - fa) / slope
        }
    };
    z.round().clamp(0.0, f64::from(ZOOM_TELE)) as u16
}

/// Which channels are on air for the sweep: one with a graphic following
/// `camera` in its layers (taken, held or going out; by channel, the
/// cameras its graphics follow).
pub fn busy<'a>(
    channels: impl IntoIterator<Item = &'a std::collections::BTreeSet<String>>,
    camera: &str,
) -> bool {
    channels.into_iter().any(|c| c.contains(camera))
}

/// Degrees between two directions (pan around the circle).
fn apart(a: (f64, f64), b: (f64, f64)) -> f64 {
    let dp = (a.0 - b.0 + 540.0).rem_euclid(360.0) - 180.0;
    dp.abs().max((a.1 - b.1).abs())
}

/// The sweep, until done or one of the reasons to stop.
struct Sweep<'a> {
    head: &'a mut dyn Head,
    eyes: &'a dyn Eyes,
    job: &'a Job,
    t: Timing,
    /// Where it was last sent (where it must be found).
    sent: Ptz,
}

impl Sweep<'_> {
    /// Anything that stops it now.
    fn check(&self) -> Result<(), Fail> {
        if self.job.stop.load(Ordering::Relaxed) {
            return Err(Fail::Stopped);
        }
        if self.job.started.elapsed() > self.t.most {
            return Err(Fail::TooLong);
        }
        if self.eyes.on_air() {
            return Err(Fail::OnAir);
        }
        match self.eyes.sample() {
            Some((at, _)) if at.elapsed() < self.t.lost => Ok(()),
            _ => Err(Fail::NoTracking),
        }
    }

    /// Where it is, and still where it was sent.
    fn here(&mut self) -> Result<Ptz, Fail> {
        let p = self.head.position()?;
        if apart((p.pan, p.tilt), (self.sent.pan, self.sent.tilt)) > MOVED {
            return Err(Fail::Moved);
        }
        Ok(p)
    }

    /// Sent to `to` and there (looked at until it stays there).
    fn move_to(&mut self, to: Ptz) -> Result<(), Fail> {
        let from = self.here()?;
        let far = apart((from.pan, from.tilt), (to.pan, to.tilt));
        if to.zoom != from.zoom {
            self.head.zoom(to.zoom)?;
        }
        if far > 0.0 {
            self.head.go(to.pan, to.tilt)?;
        }
        let until = Instant::now()
            + Duration::from_secs_f64(3.0 + far / self.t.speed)
            + Duration::from_secs(if to.zoom != from.zoom { 8 } else { 0 });
        let mut was: Option<Ptz> = None;
        loop {
            std::thread::sleep(self.t.poll);
            self.check()?;
            let p = self.head.position()?;
            let there = |p: &Ptz| {
                apart((p.pan, p.tilt), (to.pan, to.tilt)) <= THERE
                    && (i32::from(p.zoom) - i32::from(to.zoom)).abs() <= ZOOM_THERE
            };
            if there(&p) && was.as_ref().is_some_and(there) {
                break;
            }
            if Instant::now() > until {
                return Err(Fail::NotThere);
            }
            was = Some(p);
        }
        self.sent = to;
        Ok(())
    }

    /// Waits for the tracking to be still; where it says the camera looks.
    fn settle(&mut self) -> Result<CameraSample, Fail> {
        let until = Instant::now() + self.t.settle;
        let mut seen: Vec<(Instant, CameraSample)> = Vec::new();
        loop {
            self.check()?;
            self.here()?;
            let Some((at, s)) = self.eyes.sample() else {
                return Err(Fail::NoTracking);
            };
            if seen.last().is_none_or(|(t, _)| *t != at) {
                seen.push((at, s));
            }
            let first = seen.first().map(|f| f.0);
            seen.retain(|(t, _)| {
                at.saturating_duration_since(*t) <= self.t.still_for + self.t.poll
            });
            let moved = seen.iter().any(|(_, x)| {
                apart((x.pan, x.tilt), (s.pan, s.tilt)) > self.t.still
                    || (x.focal - s.focal).abs() > s.focal.abs() * 0.005
            });
            if !moved && first.is_some_and(|f| at.saturating_duration_since(f) >= self.t.still_for)
            {
                return Ok(s);
            }
            if moved {
                // Still from the newest on.
                seen.clear();
                seen.push((at, s));
            }
            if Instant::now() > until {
                return Err(Fail::Froze);
            }
            std::thread::sleep(self.t.poll);
        }
    }

    /// Turned to `to` and still there: where the tracking says it looks,
    /// which must have turned with the head (when it turned 2° or more).
    fn reach(&mut self, to: Ptz, before: &CameraSample) -> Result<CameraSample, Fail> {
        let from = self.sent;
        self.move_to(to)?;
        let s = self.settle()?;
        let turned = apart((from.pan, from.tilt), (to.pan, to.tilt));
        if turned >= 2.0 && apart((before.pan, before.tilt), (s.pan, s.tilt)) < turned * 0.3 {
            return Err(Fail::Froze);
        }
        Ok(s)
    }

    /// One direction: reached, a view taken.
    fn look(&mut self, to: Ptz, before: &CameraSample) -> Result<CameraSample, Fail> {
        let s = self.reach(to, before)?;
        let kept = self
            .eyes
            .snap(self.t.picture)
            .map_err(|_| Fail::NoPicture)?;
        self.job
            .log(if kept { "View kept" } else { "Already covered" }, Some(to));
        self.job.set(|st| {
            st.done += 1;
            st.kept += usize::from(kept);
        });
        Ok(s)
    }

    fn run(&mut self, ask: &Ask) -> Result<(), Fail> {
        let start = self.sent;
        let lim = self.head.limits(start.tilt);
        let center = (start.pan, start.tilt);
        let half = (ask.pan, ask.tilt);
        let ratios = ask.ratios();
        // The widest first: its focal length, the others' from it.
        self.check()?;
        self.move_to(Ptz { zoom: 0, ..start })?;
        let mut s = self.settle()?;
        let wide = if s.focal > 0.0 { s.focal } else { FOCAL_MM };
        let sensor = s.sensor;
        let plan = |f: f64| grid(center, half, view(f, sensor), &lim);
        let mut known = vec![(0u16, wide)];
        let estimate = |from: usize| {
            ratios[from..]
                .iter()
                .map(|r| plan(wide * r).len())
                .sum::<usize>()
        };
        self.job.set(|st| st.total = estimate(0));
        let mut focal = wide;
        for (k, r) in ratios.iter().enumerate() {
            let mut zoom = 0;
            if k > 0 {
                zoom = zoom_for(wide * r, &known);
                if zoom <= self.sent.zoom {
                    break;
                }
                let first = plan(wide * r)[0];
                s = self.reach(
                    Ptz {
                        pan: first.0,
                        tilt: first.1,
                        zoom,
                    },
                    &s,
                )?;
                // A lens that does not zoom: no tighter views.
                if s.focal < focal * ZOOMED {
                    self.job.log("Fixed zoom", Some(self.sent));
                    break;
                }
                focal = s.focal;
                known.push((zoom, focal));
            }
            self.job.log("Zoom", Some(self.sent));
            let spots = plan(focal);
            let done = self.job.status().done;
            self.job
                .set(|st| st.total = done + spots.len() + estimate(k + 1));
            for (pan, tilt) in spots {
                s = self.look(Ptz { pan, tilt, zoom }, &s)?;
            }
        }
        // Fewer zooms than planned (a lens that does not zoom): all done.
        self.job.set(|st| st.total = st.done);
        Ok(())
    }
}

/// Sweeps from where the head looks, then back there: the job's status
/// says how it went.
pub fn run(head: &mut dyn Head, eyes: &dyn Eyes, ask: &Ask, t: Timing, job: &Job) {
    let start = match head.position() {
        Ok(p) => p,
        Err(e) => return job.refuse(e),
    };
    job.log("Start", Some(start));
    let mut sw = Sweep {
        head,
        eyes,
        job,
        t,
        sent: start,
    };
    let result = sw.run(ask);
    if let Err(why) = result {
        if why != Fail::Stopped {
            job.log(why.text(), None);
        }
    }
    // Back where it was, whatever happened (from where it is now).
    job.set(|s| s.phase = Phase::Returning);
    job.log("Back to start", Some(start));
    let back = (|| -> Result<(), Fail> {
        let now = sw.head.position()?;
        sw.head.zoom(start.zoom)?;
        sw.head.go(start.pan, start.tilt)?;
        let far = apart((now.pan, now.tilt), (start.pan, start.tilt));
        let until = Instant::now() + Duration::from_secs_f64(11.0 + far / sw.t.speed);
        let there = |p: &Ptz| {
            apart((p.pan, p.tilt), (start.pan, start.tilt)) <= THERE
                && (i32::from(p.zoom) - i32::from(start.zoom)).abs() <= ZOOM_THERE
        };
        let mut was = false;
        loop {
            std::thread::sleep(sw.t.poll);
            let p = sw.head.position()?;
            if there(&p) && was {
                return Ok(());
            }
            was = there(&p);
            if Instant::now() > until {
                return Err(Fail::NotThere);
            }
        }
    })();
    if let Err(e) = back {
        job.log(e.text(), None);
    }
    let error = match (result, back) {
        (Err(Fail::Stopped), b) | (Ok(()), b) => b.err(),
        (Err(e), _) => Some(e),
    };
    let stopped = matches!(result, Err(Fail::Stopped));
    job.log(
        if error.is_some() {
            "Failed"
        } else if stopped {
            "Stopped"
        } else {
            "Done"
        },
        None,
    );
    job.set(|s| {
        s.error = error.map(Fail::text);
        s.phase = match (error, stopped) {
            (Some(_), _) => Phase::Failed,
            (None, true) => Phase::Stopped,
            (None, false) => Phase::Done,
        };
    });
}

/// The sweeps of the cameras (one at a time a camera).
#[derive(Default)]
pub struct Sweeps {
    jobs: Mutex<HashMap<String, Arc<Job>>>,
}

impl Sweeps {
    pub fn status(&self, id: &str) -> Option<Status> {
        lock(&self.jobs).get(id).map(|j| j.status())
    }

    /// A sweep of camera `id` runs (its head is the sweep's).
    pub fn running(&self, id: &str) -> bool {
        lock(&self.jobs).get(id).is_some_and(|j| j.running())
    }

    /// A new sweep of camera `id` (none while one runs).
    fn begin(&self, id: &str) -> Option<Arc<Job>> {
        let mut jobs = lock(&self.jobs);
        if jobs.get(id).is_some_and(|j| j.running()) {
            return None;
        }
        let j = Arc::new(Job::default());
        jobs.insert(id.to_string(), j.clone());
        Some(j)
    }

    pub fn stop(&self, id: &str) -> bool {
        match lock(&self.jobs).get(id) {
            Some(j) => {
                j.stop();
                true
            }
            None => false,
        }
    }

    pub fn stop_all(&self) {
        for j in lock(&self.jobs).values() {
            j.stop();
        }
    }
}

/// What the server sees of a camera.
struct Live {
    id: String,
    state: Weak<AppState>,
    tracking: Arc<crate::tracking::Tracking>,
    people: Arc<crate::people::People>,
}

/// Graphics following `camera` on a channel (the rule: [`busy`]).
pub fn on_air(s: &AppState, camera: &str) -> bool {
    let channels: Vec<_> = s
        .channels
        .values()
        .map(|c| c.cameras_on_air(&c.state.blocking_read()))
        .collect();
    busy(&channels, camera)
}

impl Eyes for Live {
    fn sample(&self) -> Option<(Instant, CameraSample)> {
        self.tracking.newest(&self.id)
    }
    fn snap(&self, wait: Duration) -> Result<bool, ()> {
        self.people.snap(&self.id, 3, wait)
    }
    fn on_air(&self) -> bool {
        // The server started again meanwhile: not known, so on air.
        self.state.upgrade().is_none_or(|s| on_air(&s, &self.id))
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum Act {
    Start,
    Stop,
}

#[derive(Deserialize)]
pub struct Body {
    act: Act,
    #[serde(default)]
    pan: Option<f64>,
    #[serde(default)]
    tilt: Option<f64>,
    #[serde(default)]
    zoom: Option<f64>,
}

/// `POST /api/inputs/<id>/sweep` `{"act": "start", "pan", "tilt", "zoom"}`
/// or `{"act": "stop"}`: the empty set swept by the head (how it goes:
/// `GET /api/inputs/<id>/plate`, `sweep`). 404: no such camera, or its
/// people are not found; 409: a sweep runs already.
pub async fn sweep(
    State(s): State<Shared>,
    CurrentUser(me): CurrentUser,
    UrlPath(id): UrlPath<String>,
    Json(body): Json<Body>,
) -> Response {
    if !me.has(crate::rights::CAMERAS) {
        return StatusCode::FORBIDDEN.into_response();
    }
    if let Act::Stop = body.act {
        return if s.sweeps.stop(&id) {
            StatusCode::NO_CONTENT
        } else {
            StatusCode::NOT_FOUND
        }
        .into_response();
    }
    let cfg = s.config.load();
    let Some(input) = cfg
        .inputs
        .iter()
        .find(|i| i.id == id && i.kind == InputKind::Tracking)
    else {
        return StatusCode::NOT_FOUND.into_response();
    };
    if !s.people.has(&id) {
        return StatusCode::NOT_FOUND.into_response();
    }
    let v: Visca = input.visca.clone();
    let address = if v.address.trim().is_empty() {
        input.from.clone()
    } else {
        v.address.trim().to_string()
    };
    let ask = Ask {
        pan: body.pan.unwrap_or(v.pan),
        tilt: body.tilt.unwrap_or(v.tilt),
        zoom: body.zoom.unwrap_or(v.zoom),
    }
    .clamped();
    let Some(job) = s.sweeps.begin(&id) else {
        return StatusCode::CONFLICT.into_response();
    };
    // Driven by hand no more: the sweep's.
    s.ptz.release(&id);
    let eyes = Live {
        id: id.clone(),
        state: Arc::downgrade(&s),
        tracking: s.tracking.clone(),
        people: s.people.clone(),
    };
    let t = Timing::default();
    let spawned = std::thread::Builder::new()
        .name(format!("cg-sweep-{id}"))
        .spawn(move || {
            // Refused before anything is driven.
            let why = if !v.on || !v.model.drivable() {
                Some(Fail::Off)
            } else if address.is_empty() {
                Some(Fail::NoAddress)
            } else if eyes.on_air() {
                Some(Fail::OnAir)
            } else if eyes.sample().is_none_or(|(at, _)| at.elapsed() > t.lost) {
                Some(Fail::NoTracking)
            } else {
                None
            };
            if let Some(why) = why {
                return job.refuse(why);
            }
            // The manual sweep stops: views are taken still only.
            eyes.people.plate(&eyes.id, crate::people::PlateAct::Stop);
            let port = if v.port == 0 { visca::PORT } else { v.port };
            match visca::Client::connect(&address, port, v.model) {
                Ok(mut head) => {
                    tracing::info!(
                        camera = eyes.id,
                        head = head.model.name(),
                        address,
                        "sweep of the empty set"
                    );
                    run(&mut head, &eyes, &ask, t, &job);
                }
                Err(e) => {
                    tracing::warn!(camera = eyes.id, address, "VISCA: {e}");
                    job.refuse(e.into());
                }
            }
        });
    if spawned.is_err() {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    }
    StatusCode::NO_CONTENT.into_response()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::freed;
    use crate::inputs::{InputConfig, Protocol};
    use crate::tracking::Tracking;
    use crate::visca::fake::{self, Fake};
    use crate::visca::{Client, Model};
    use std::net::UdpSocket;
    use std::sync::atomic::AtomicUsize;

    const LIM: Limits = Limits {
        pan: (-175.0, 175.0),
        tilt: (-30.0, 90.0),
    };

    #[test]
    fn the_grid_covers_the_set() {
        // 70° wide, 41° high: ±45° pan, ±15° tilt from (10, 0).
        let angle = view(9.3, 13.2);
        assert!((angle.0 - 70.7).abs() < 0.2, "{angle:?}");
        let g = grid((10.0, 0.0), (45.0, 15.0), angle, &LIM);
        // One row (higher than 30°), two columns.
        assert_eq!(g.len(), 2);
        assert!(g.iter().all(|(_, t)| *t == 0.0));
        // Three times tighter: rows from the top, each the other way.
        let a = view(27.9, 13.2);
        let g = grid((10.0, 0.0), (45.0, 15.0), a, &LIM);
        let rows: Vec<f64> = g.iter().map(|p| p.1).fold(Vec::new(), |mut v, t| {
            if v.last() != Some(&t) {
                v.push(t);
            }
            v
        });
        assert_eq!(rows.len(), 3);
        assert!(rows.windows(2).all(|w| w[0] > w[1]));
        let first: Vec<f64> = g.iter().filter(|p| p.1 == rows[0]).map(|p| p.0).collect();
        let second: Vec<f64> = g.iter().filter(|p| p.1 == rows[1]).map(|p| p.0).collect();
        assert!(first.windows(2).all(|w| w[0] < w[1]) && second.windows(2).all(|w| w[0] > w[1]));
        // Every direction of the area seen by a view.
        for p in (0..=90).map(|i| -35.0 + i as f64) {
            for t in (0..=30).map(|i| -15.0 + i as f64) {
                // Wider in pan where it looks up or down.
                assert!(
                    g.iter()
                        .any(
                            |(gp, gt)| (p - gp).abs() * gt.to_radians().cos() <= a.0 / 2.0 + 1e-9
                                && (t - gt).abs() <= a.1 / 2.0 + 1e-9
                        ),
                    "{p} {t}"
                );
            }
        }
        // The edges: within the head's limits.
        let g = grid((170.0, -25.0), (45.0, 15.0), a, &LIM);
        assert!(g.iter().all(|(p, t)| *p <= 175.0 && *t >= -30.0));
        assert!(g.iter().any(|(p, _)| *p > 160.0));
    }

    #[test]
    fn the_zooms_are_found_from_the_focal_lengths() {
        assert_eq!(
            Ask {
                pan: 45.0,
                tilt: 15.0,
                zoom: 1.0
            }
            .ratios(),
            vec![1.0]
        );
        assert_eq!(
            Ask {
                pan: 45.0,
                tilt: 15.0,
                zoom: 2.0
            }
            .ratios(),
            vec![1.0, 2.0]
        );
        assert_eq!(
            Ask {
                pan: 45.0,
                tilt: 15.0,
                zoom: 4.0
            }
            .ratios(),
            vec![1.0, 2.0, 4.0]
        );
        // 20 times over the range when only the widest is known.
        let z = zoom_for(9.3 * 20.0, &[(0, 9.3)]);
        assert_eq!(z, ZOOM_TELE);
        let half = zoom_for(9.3 * 20f64.sqrt(), &[(0, 9.3)]);
        assert!((i32::from(half) - 0x2000).abs() <= 1);
        // Between two known.
        assert_eq!(zoom_for(20.0, &[(0, 10.0), (0x1000, 40.0)]), 0x800);
        // Never past the optical range.
        assert_eq!(zoom_for(5000.0, &[(0, 10.0), (0x1000, 40.0)]), ZOOM_TELE);
        assert_eq!(zoom_for(1.0, &[(0, 10.0)]), 0);
    }

    #[test]
    fn a_camera_on_air_is_not_swept() {
        let set = |c: &[&str]| {
            c.iter()
                .map(|x| x.to_string())
                .collect::<std::collections::BTreeSet<_>>()
        };
        let ch = [set(&[]), set(&["cam-2", "cam-4"]), set(&[])];
        assert!(!busy(&ch, "cam-1"));
        assert!(busy(&ch, "cam-2") && busy(&ch, "cam-4"));
        assert!(!busy(&ch, "cam-3"));
    }

    /// The fake head's position sent as FreeD to a tracking input, as the
    /// camera does (`freeze`: the last one sent again; `silent`: nothing).
    struct Rig {
        head: Fake,
        tracking: Tracking,
        freeze: Arc<AtomicBool>,
        silent: Arc<AtomicBool>,
        stop: Arc<AtomicBool>,
        on_air: AtomicBool,
        snaps: AtomicUsize,
        /// At this view, the head is turned by hand.
        nudge_at: usize,
    }

    impl Drop for Rig {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::Relaxed);
        }
    }

    fn rig(model: Model) -> Rig {
        let head = Fake::start(model, 10.0, 0.0, 0.0);
        let port = UdpSocket::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let tracking = Tracking::default();
        tracking.apply(
            &[InputConfig {
                id: "cam".into(),
                kind: InputKind::Tracking,
                protocol: Protocol::FreeD,
                port,
                multicast: false,
                source: 1,
                ..serde_json::from_str(r#"{"name":"BRC"}"#).unwrap()
            }],
            None,
        );
        let (freeze, silent, stop) = (
            Arc::new(AtomicBool::new(false)),
            Arc::new(AtomicBool::new(false)),
            Arc::new(AtomicBool::new(false)),
        );
        let (h, fz, si, st) = (
            head.head.clone(),
            freeze.clone(),
            silent.clone(),
            stop.clone(),
        );
        std::thread::spawn(move || {
            let tx = UdpSocket::bind("127.0.0.1:0").unwrap();
            let mut last = None;
            while !st.load(Ordering::Relaxed) {
                let now = {
                    let h = fake::lock(&h);
                    freed::D1 {
                        camera: 1,
                        pan: -h.pan,
                        tilt: h.tilt,
                        roll: 0.0,
                        x: 0.0,
                        y: 0.0,
                        z: 1.2,
                        zoom: h.zoom.round() as u32,
                        focus: 0,
                    }
                };
                let d = if fz.load(Ordering::Relaxed) {
                    *last.get_or_insert(now)
                } else {
                    now
                };
                last = Some(d);
                if !si.load(Ordering::Relaxed) {
                    let _ = tx.send_to(&freed::encode(&d), ("127.0.0.1", port));
                }
                std::thread::sleep(Duration::from_millis(5));
            }
        });
        Rig {
            head,
            tracking,
            freeze,
            silent,
            stop,
            on_air: AtomicBool::new(false),
            snaps: AtomicUsize::new(0),
            nudge_at: usize::MAX,
        }
    }

    impl Eyes for Rig {
        fn sample(&self) -> Option<(Instant, CameraSample)> {
            self.tracking.newest("cam")
        }
        fn snap(&self, _: Duration) -> Result<bool, ()> {
            let n = self.snaps.fetch_add(1, Ordering::Relaxed) + 1;
            if n == self.nudge_at {
                self.head.head().pan += 5.0;
            }
            Ok(!n.is_multiple_of(3))
        }
        fn on_air(&self) -> bool {
            self.on_air.load(Ordering::Relaxed)
        }
    }

    fn quick() -> Timing {
        Timing {
            poll: Duration::from_millis(10),
            still_for: Duration::from_millis(40),
            still: 0.03,
            settle: Duration::from_millis(1500),
            lost: Duration::from_millis(300),
            picture: Duration::from_millis(100),
            speed: 100.0,
            most: Duration::from_secs(30),
        }
    }

    const ASK: Ask = Ask {
        pan: 30.0,
        tilt: 10.0,
        zoom: 3.0,
    };

    /// Runs a sweep (`during`: done to the rig meanwhile); the status, and
    /// whether the head is back where it was.
    fn sweep_with(r: &Rig, t: Timing, during: impl FnOnce(&Rig, &Job) + Send) -> Status {
        // Tracking first.
        let until = Instant::now() + Duration::from_secs(2);
        while r.sample().is_none() {
            assert!(Instant::now() < until, "no tracking");
            std::thread::sleep(Duration::from_millis(5));
        }
        let mut head = Client::connect("127.0.0.1", r.head.addr.port(), Model::Auto).unwrap();
        let job = Job::default();
        std::thread::scope(|s| {
            s.spawn(|| during(r, &job));
            run(&mut head, r, &ASK, t, &job);
        });
        job.status()
    }

    /// Waits for `n` views (false: the sweep ended before).
    fn snapped(r: &Rig, job: &Job, n: usize) -> bool {
        while r.snaps.load(Ordering::Relaxed) < n {
            if !job.running() {
                return false;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        true
    }

    /// Back where it was (or stopping there).
    fn back(r: &Rig) -> bool {
        let until = Instant::now() + Duration::from_millis(500);
        loop {
            {
                let h = r.head.head();
                if (h.pan - 10.0).abs() < 0.01 && h.tilt.abs() < 0.01 && h.zoom == 0.0 {
                    return true;
                }
            }
            if Instant::now() > until {
                return false;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn the_head_sweeps_the_set_and_comes_back() {
        let r = rig(Model::Am7);
        let st = sweep_with(&r, quick(), |_, _| {});
        assert_eq!(st.phase, Phase::Done, "{:?}", st.log);
        assert!(st.error.is_none());
        // Three zooms, each wider grid than the one before.
        let zooms = r.head.head().zooms.clone();
        assert!(
            zooms.contains(&0) && zooms.iter().any(|z| *z > 0x1000),
            "{zooms:?}"
        );
        assert_eq!(st.done, st.total);
        assert!(st.done >= 6, "{}", st.done);
        assert_eq!(r.snaps.load(Ordering::Relaxed), st.done);
        assert_eq!(st.kept, st.done - st.done / 3);
        // Within ±30° pan and ±10° tilt around where it was (and the views' half).
        let moves = r.head.head().moves.clone();
        assert!(
            moves
                .iter()
                .all(|(p, t)| (p - 10.0).abs() <= 30.0 && t.abs() <= 10.0),
            "{moves:?}"
        );
        assert!(back(&r));
        assert_eq!(st.log.first().map(|l| l.what), Some("Start"));
        assert_eq!(st.log.last().map(|l| l.what), Some("Done"));
    }

    #[test]
    fn a_fr7_is_swept_in_its_own_steps() {
        let r = rig(Model::Fr7);
        let st = sweep_with(&r, quick(), |_, _| {});
        assert_eq!(st.phase, Phase::Done, "{:?}", st.log);
        assert!(back(&r));
    }

    #[test]
    fn stopped_at_any_time_it_comes_back() {
        let r = rig(Model::Am7);
        let st = sweep_with(&r, quick(), |r, job| {
            if snapped(r, job, 2) {
                job.stop();
            }
        });
        assert_eq!(st.phase, Phase::Stopped, "{:?}", st.log);
        assert!(st.done < st.total);
        assert!(back(&r));
    }

    #[test]
    fn a_graphic_on_air_stops_it() {
        let r = rig(Model::Am7);
        let st = sweep_with(&r, quick(), |r, job| {
            if !snapped(r, job, 1) {
                return;
            }
            r.on_air.store(true, Ordering::Relaxed);
        });
        assert_eq!((st.phase, st.error), (Phase::Failed, Some("On air")));
        assert!(back(&r));
    }

    #[test]
    fn a_frozen_tracking_stops_it() {
        let r = rig(Model::Am7);
        let st = sweep_with(&r, quick(), |r, job| {
            if !snapped(r, job, 1) {
                return;
            }
            r.freeze.store(true, Ordering::Relaxed);
        });
        assert_eq!(
            (st.phase, st.error),
            (Phase::Failed, Some("Tracking froze")),
            "{:?}",
            st.log
        );
        assert!(back(&r));
    }

    #[test]
    fn a_tracking_lost_stops_it() {
        let r = rig(Model::Am7);
        let st = sweep_with(&r, quick(), |r, job| {
            if !snapped(r, job, 1) {
                return;
            }
            r.silent.store(true, Ordering::Relaxed);
        });
        assert_eq!(
            (st.phase, st.error),
            (Phase::Failed, Some("No tracking")),
            "{:?}",
            st.log
        );
        assert!(back(&r));
    }

    #[test]
    fn a_head_moved_by_someone_else_stops_it() {
        let mut r = rig(Model::Am7);
        r.nudge_at = 2;
        let st = sweep_with(&r, quick(), |_, _| {});
        assert_eq!(
            (st.phase, st.error),
            (Phase::Failed, Some("The head was moved")),
            "{:?}",
            st.log
        );
        assert_eq!(st.done, 2);
        assert!(back(&r));
    }

    #[test]
    fn a_refused_command_stops_it() {
        let r = rig(Model::Am7);
        let st = sweep_with(&r, quick(), |r, job| {
            if !snapped(r, job, 1) {
                return;
            }
            r.head.head().refuse = true;
        });
        assert_eq!(
            (st.phase, st.error),
            (Phase::Failed, Some("The head refused")),
            "{:?}",
            st.log
        );
        // It could not come back either: said.
        assert!(
            st.log
                .iter()
                .filter(|l| l.what == "The head refused")
                .count()
                >= 2
        );
    }

    #[test]
    fn too_long_stops_it() {
        let r = rig(Model::Am7);
        let st = sweep_with(
            &r,
            Timing {
                most: Duration::from_millis(300),
                ..quick()
            },
            |_, _| {},
        );
        assert_eq!(
            (st.phase, st.error),
            (Phase::Failed, Some("Too long")),
            "{:?}",
            st.log
        );
        assert!(back(&r));
    }
}
