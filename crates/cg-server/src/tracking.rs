//! Camera tracking received over the network: OpenTrackIO (SMPTE RIS
//! OSVP), as the Sony FR7 sends it, in multicast or unicast, and FreeD
//! (type D1, `crate::freed`), as the BRC-AM7 and the FR7 send it.
//!
//! A packet is a 16-byte header, then a segment of the payload: "OTrk",
//! a reserved byte, the encoding (1 JSON, 2 CBOR), a sequence number (u16),
//! the segment's offset in the payload (u32), the last-segment bit and the
//! segment's length (u16), and the Fletcher-16 of the first 14 bytes and
//! the segment; big-endian. A camera sends to 239.135.1.<source number>,
//! port 55555, by default.
//!
//! One thread listens on each port a tracking input (an input of kind
//! `tracking`) uses, and passes each packet to the cameras it is for (by
//! protocol, source or camera number, and address when set). While the
//! Tracking page looks for tracking systems, the default ports are listened
//! on too (and the first OpenTrackIO groups joined): what is heard there is
//! listed (`Tracking::discover`). A camera's samples are kept for two seconds, stamped on a steady clock
//! locked to their arrivals (the network delivers them unevenly). A frame
//! takes where the camera looked `delay` + `mixer` video frames before the
//! frame is shown, to meet the video it is keyed over: between the two
//! samples around that time, or on from the last at the same pace for a few
//! samples, then held.
//!
//! The delay at the mixer (`InputConfig::mixer`) is what the mixer was set
//! to: applied as it is, whatever finds the people and however long it
//! takes. What the camera needs (`Tracking::need`) is only shown, and said
//! when the delay set is shorter. A camera that stops sending, is switched
//! off or started again keeps its graphics where they were last seen
//! (`Inner::frozen`): they never jump.

use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, SocketAddrV4, UdpSocket};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use cg_core::tracking::{mix, CameraSample, Distortion};
use serde_json::Value as Json;

use crate::freed;
use crate::inputs::{InputConfig, InputKind, InputStatus, Protocol};

/// The port OpenTrackIO sends to by default.
pub const PORT: u16 = 55555;
const HEADER: usize = 16;
/// Samples kept for the delay.
const KEPT: Duration = Duration::from_secs(2);

/// Samples sent to the clients by camera (they interpolate between them).
const SENT: usize = 6;
/// How far past the last sample a camera goes on at the same pace, in samples.
const AHEAD: f64 = 3.0;

/// A sample for the clients: when it is to be shown (server clock, ms since
/// 1970, its delay added) and where the camera looked.
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize)]
pub struct Timed {
    pub t: f64,
    #[serde(flatten)]
    pub s: CameraSample,
}

/// The cameras' last samples, by tracking input, oldest first.
pub type Shown = Arc<BTreeMap<String, Vec<Timed>>>;

/// `t` on the steady clock.
fn instant_of(t: SystemTime) -> Instant {
    let (now, wall) = (Instant::now(), SystemTime::now());
    match t.duration_since(wall) {
        Ok(d) => now + d,
        Err(e) => now.checked_sub(e.duration()).unwrap_or(now),
    }
}

/// `t` on the wall clock, ms since 1970.
fn wall_ms(t: Instant) -> f64 {
    let (now, wall) = (Instant::now(), SystemTime::now());
    let w = if t >= now {
        wall + (t - now)
    } else {
        wall - (now - t)
    };
    w.duration_since(std::time::UNIX_EPOCH)
        .map_or(0.0, |d| d.as_secs_f64() * 1000.0)
}

/// Stamps samples on a steady clock: one period after the last, drawn
/// slowly towards when they arrive (a lost sample skips a period; a long
/// gap starts again from the arrival).
#[derive(Default)]
struct Steady {
    last: Option<Instant>,
}

impl Steady {
    fn stamp(&mut self, arrived: Instant, period: f64) -> Instant {
        let at = match self.last {
            None => arrived,
            Some(last) => {
                let predicted = last + Duration::from_secs_f64(period);
                let err = if arrived >= predicted {
                    (arrived - predicted).as_secs_f64()
                } else {
                    -(predicted - arrived).as_secs_f64()
                };
                let lost = (err / period).round().max(0.0);
                if lost > 4.0 || err < -4.0 * period {
                    arrived
                } else {
                    let err = err - lost * period;
                    let at = predicted + Duration::from_secs_f64(lost * period);
                    if err >= 0.0 {
                        at + Duration::from_secs_f64(err * 0.1)
                    } else {
                        at - Duration::from_secs_f64(-err * 0.1)
                    }
                }
            }
        };
        self.last = Some(at);
        at
    }
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

/// The tracking inputs that run, and the ports listened on.
pub struct Tracking {
    inner: Arc<Inner>,
}

/// What the listening threads share with the server.
struct Inner {
    running: Mutex<HashMap<String, Receiver>>,
    /// One thread a port: every camera sending to it, every system heard there.
    listeners: Mutex<HashMap<u16, Listener>>,
    shown: tokio::sync::watch::Sender<Shown>,
    /// The tracking systems heard: their protocol, address, port and number.
    heard: Mutex<HashMap<(Protocol, Ipv4Addr, u16, u8), Heard>>,
    /// Looked for until then (the Tracking page is open).
    discover_until: Mutex<Option<Instant>>,
    /// The network card of the Tracking role (multicast joined on it).
    iface: Mutex<Option<Ipv4Addr>>,
    /// Where each camera no longer received (off, started again) was last
    /// seen: its graphics stay there.
    frozen: Mutex<HashMap<String, CameraSample>>,
}

struct Listener {
    stop: Arc<AtomicBool>,
    iface: Option<Ipv4Addr>,
}

impl Default for Tracking {
    fn default() -> Self {
        Self {
            inner: Arc::new(Inner {
                running: Default::default(),
                listeners: Default::default(),
                shown: tokio::sync::watch::channel(Shown::default()).0,
                heard: Default::default(),
                discover_until: Default::default(),
                iface: Default::default(),
                frozen: Default::default(),
            }),
        }
    }
}

struct Receiver {
    config: InputConfig,
    cam: Arc<Cam>,
}

/// One camera: what was received from it.
struct Cam {
    id: String,
    /// Its settings (what it is told apart by, its optics, its delays;
    /// the optics and delays changed while it runs).
    config: Mutex<InputConfig>,
    /// How far ahead of their time the channels draw its graphics, µs (the
    /// most seen): its samples must be there by then, not guessed.
    lead: AtomicU64,
    /// A video frame of the channels showing it, µs (0: none yet, a sample's).
    frame: AtomicU64,
    /// The time between two samples as they come, s (the middle of the last ones).
    seen: Mutex<Option<f64>>,
    samples: Mutex<VecDeque<(Instant, CameraSample)>>,
    /// How the samples come: stamped evenly, their gaps.
    pace: Mutex<Pace>,
    /// Samples a second, as the camera says.
    rate: Mutex<Option<f64>>,
    received: AtomicU64,
    message: Mutex<String>,
    /// The sensor's width, sent from time to time (the static block).
    sensor: Mutex<f64>,
    /// FreeD: the zoom as the lens counts it (the calibration).
    raw_zoom: Mutex<Option<u32>>,
}

/// The arrivals of a camera's samples.
#[derive(Default)]
struct Pace {
    steady: Steady,
    came: Option<Instant>,
    gaps: VecDeque<f64>,
    /// Samples that did not come: the periods skipped by gaps under a second.
    missed: u64,
}

impl Pace {
    /// A sample came `now`, one every `period` s expected: the middle of
    /// the last gaps, once enough came.
    fn came(&mut self, now: Instant, period: f64) -> Option<f64> {
        let mut seen = None;
        if let Some(c) = self.came {
            let gap = (now - c).as_secs_f64();
            if period > 0.0 && gap < 1.0 {
                self.missed += ((gap / period).round() as u64).saturating_sub(1);
            }
            if (0.004..0.25).contains(&gap) {
                self.gaps.push_back(gap);
                if self.gaps.len() > 64 {
                    self.gaps.pop_front();
                }
                if self.gaps.len() >= 10 {
                    let mut g: Vec<f64> = self.gaps.iter().copied().collect();
                    g.sort_by(f64::total_cmp);
                    seen = Some(g[g.len() / 2]);
                }
            }
        }
        self.came = Some(now);
        seen
    }
}

impl Cam {
    fn new(c: &InputConfig) -> Self {
        Self {
            id: c.id.clone(),
            config: Mutex::new(c.clone()),
            lead: AtomicU64::new(0),
            frame: AtomicU64::new(0),
            seen: Mutex::new(None),
            samples: Default::default(),
            pace: Default::default(),
            rate: Default::default(),
            received: AtomicU64::new(0),
            message: Mutex::new("Waiting for the camera…".into()),
            sensor: Mutex::new(0.0),
            raw_zoom: Mutex::new(None),
        }
    }

    fn say(&self, m: impl Into<String>) {
        *lock(&self.message) = m.into();
    }

    fn live(&self) -> bool {
        lock(&self.samples)
            .back()
            .is_some_and(|(t, _)| t.elapsed() < Duration::from_secs(2))
    }

    /// Seconds between two samples: as the camera says, unless they come at
    /// another pace (then as they come; 50 a second before any came).
    fn period(&self) -> f64 {
        let said = lock(&self.rate).filter(|r| *r > 0.0).map(|r| 1.0 / r);
        let seen = *lock(&self.seen);
        match (said, seen) {
            (Some(p), Some(q)) if (p - q).abs() > p * 0.1 => q,
            (Some(p), _) => p,
            (None, Some(q)) => q,
            (None, None) => 1.0 / 50.0,
        }
    }

    /// Video frames its samples are held to meet its picture as it comes in.
    fn delay(&self) -> u32 {
        lock(&self.config).delay
    }

    /// Video frames its picture is delayed at the mixer, as set there.
    fn mixer(&self) -> u32 {
        lock(&self.config).mixer.unwrap_or(0)
    }

    /// Seconds a video frame lasts: the channels' (a sample's before any showed it).
    fn frame(&self) -> f64 {
        match self.frame.load(Ordering::Relaxed) {
            0 => self.period(),
            us => us as f64 / 1e6,
        }
    }

    /// Video frames at the mixer the graphics drawn ahead of their time need
    /// to find its samples there, not guessed (a quarter of a frame to spare).
    fn ahead(&self) -> u32 {
        let lead = self.lead.load(Ordering::Relaxed) as f64 / 1e6;
        if lead <= 0.0 {
            return 0;
        }
        ((lead / self.frame() + 0.25).ceil() as u32).saturating_sub(self.delay())
    }

    /// The delay, as a duration: its own and the mixer's, in video frames.
    fn late(&self) -> Duration {
        Duration::from_secs_f64((self.delay() + self.mixer()) as f64 * self.frame())
    }

    /// Where the camera looked `delay` frames before `t`: between the two
    /// samples around then, on from the last at the same pace a little
    /// while, the oldest kept before them all.
    fn at(&self, t: Instant) -> Option<CameraSample> {
        self.around(t.checked_sub(self.late())?)
    }

    /// Where the camera looked when the picture coming at `t` was taken
    /// (its samples are held `delay` frames of `frame` s to meet it).
    fn filmed(&self, t: Instant, frame: f64) -> Option<CameraSample> {
        let held = Duration::from_secs_f64(self.delay() as f64 * frame);
        self.around(t.checked_sub(held)?)
    }

    /// Where the camera looked at `due`.
    fn around(&self, due: Instant) -> Option<CameraSample> {
        let samples = lock(&self.samples);
        let after = samples.iter().position(|(at, _)| *at > due);
        let (a, b) = match after {
            Some(0) => return samples.front().map(|(_, s)| *s),
            Some(i) => (samples[i - 1], samples[i]),
            None if samples.len() >= 2 => (samples[samples.len() - 2], samples[samples.len() - 1]),
            None => return samples.back().map(|(_, s)| *s),
        };
        let span = (b.0 - a.0).as_secs_f64();
        if span <= 0.0 {
            return Some(b.1);
        }
        let k = if due >= a.0 {
            (due - a.0).as_secs_f64() / span
        } else {
            0.0
        };
        Some(mix(&a.1, &b.1, k.min(1.0 + AHEAD * self.period() / span)))
    }

    /// The last samples for the clients.
    fn sent(&self) -> Vec<Timed> {
        let late = self.late();
        let samples = lock(&self.samples);
        samples
            .iter()
            .skip(samples.len().saturating_sub(SENT))
            .map(|(at, s)| Timed {
                t: wall_ms(*at + late),
                s: *s,
            })
            .collect()
    }

    /// A sample received: kept, stamped evenly, sent to the clients.
    fn take(
        &self,
        mut s: CameraSample,
        rate: Option<f64>,
        shown: &tokio::sync::watch::Sender<Shown>,
    ) {
        // The input's settings: a sensor mode the camera does not say, the
        // optical centre when it does not send it.
        let (sensor, pupil) = {
            let c = lock(&self.config);
            (c.sensor, c.pupil)
        };
        if sensor > 0.0 {
            s.sensor = sensor;
        }
        if !s.pupil_sent {
            s.pupil = pupil;
        }
        if let Some(r) = rate {
            *lock(&self.rate) = Some(r);
        }
        let now = Instant::now();
        let at = {
            let period = self.period();
            let mut pace = lock(&self.pace);
            if let Some(seen) = pace.came(now, period) {
                *lock(&self.seen) = Some(seen);
            }
            pace.steady.stamp(now, self.period())
        };
        {
            let mut kept = lock(&self.samples);
            kept.push_back((at, s));
            while kept
                .front()
                .is_some_and(|(t, _)| now.saturating_duration_since(*t) > KEPT)
            {
                kept.pop_front();
            }
        }
        if self.received.fetch_add(1, Ordering::Relaxed) == 0 {
            self.say("Receiving");
        }
        // To the clients: each sample, with the ones before it.
        let sent = self.sent();
        shown.send_modify(|m| {
            Arc::make_mut(m).insert(self.id.clone(), sent);
        });
    }

    /// An OpenTrackIO sample.
    fn take_otrk(&self, v: &Json, shown: &tokio::sync::watch::Sender<Shown>) {
        if let Some(w) = sensor_of(v) {
            *lock(&self.sensor) = w;
        }
        let Some(mut s) = sample_of(v) else {
            return;
        };
        if s.sensor == 0.0 {
            s.sensor = *lock(&self.sensor);
        }
        s.sensor_sent = s.sensor > 0.0;
        self.take(s, rate_of(v), shown);
    }

    /// A FreeD message.
    fn take_freed(&self, d: &freed::D1, shown: &tokio::sync::watch::Sender<Shown>) {
        *lock(&self.raw_zoom) = Some(d.zoom);
        let zoom = lock(&self.config).zoom;
        let mut s = freed::sample(d, &zoom);
        s.sensor = freed::SENSOR_MM;
        self.take(s, None, shown);
    }
}

/// The port a tracking input listens on.
fn port_of(c: &InputConfig) -> u16 {
    if c.port == 0 {
        c.protocol.port()
    } else {
        c.port
    }
}

/// The same reception: what is received, how (its picture and how its
/// people are cut out are `crate::people`'s; its delays and optics are
/// changed while it runs, its samples kept).
fn same_reception(a: &InputConfig, b: &InputConfig) -> bool {
    let plain = |c: &InputConfig| InputConfig {
        name: String::new(),
        image: String::new(),
        cut: Default::default(),
        visca: Default::default(),
        delay: 0,
        mixer: None,
        sensor: 0.0,
        pupil: 0.0,
        zoom: Default::default(),
        ..c.clone()
    };
    plain(a) == plain(b)
}

/// The ports listened on while tracking systems are looked for.
const DISCOVER_PORTS: [u16; 2] = [PORT, freed::PORT];
/// The OpenTrackIO groups joined while they are looked for (source numbers 1 to this).
const DISCOVER_GROUPS: u8 = 8;
/// Groups a socket joins at most (Linux's `igmp_max_memberships`).
const MOST_GROUPS: usize = 20;
/// Looked for this long after the page last asked.
const DISCOVERING: Duration = Duration::from_secs(30);
/// A system not heard for this long is forgotten.
const FORGOTTEN: Duration = Duration::from_secs(30);

/// A tracking system heard on the network.
struct Heard {
    name: Option<String>,
    last: Instant,
    /// Seconds between two of its samples (smoothed; 0 before two came).
    period: f64,
}

/// `GET /api/tracking/discover`: a tracking system heard on the network.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Found {
    pub id: String,
    pub protocol: Protocol,
    /// The address it sends from.
    pub address: String,
    pub port: u16,
    /// OpenTrackIO's source number, FreeD's camera number.
    pub source: u8,
    /// Its name, when it says it (OpenTrackIO's static block).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Samples a second.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hz: Option<f64>,
    /// Heard in the last two seconds.
    pub live: bool,
}

impl Inner {
    fn discovering(&self) -> bool {
        lock(&self.discover_until).is_some_and(|t| Instant::now() < t)
    }

    /// A thread listens on `port`.
    fn needs(&self, port: u16) -> bool {
        (self.discovering() && DISCOVER_PORTS.contains(&port))
            || lock(&self.running)
                .values()
                .any(|r| port_of(&r.config) == port)
    }

    /// The OpenTrackIO groups joined on `port`: the cameras' (multicast),
    /// then those looked in.
    fn groups(&self, port: u16) -> BTreeSet<u8> {
        let mut out: BTreeSet<u8> = lock(&self.running)
            .values()
            .map(|r| &r.config)
            .filter(|c| {
                c.protocol == Protocol::OpenTrackIO
                    && c.multicast
                    && c.source > 0
                    && port_of(c) == port
            })
            .map(|c| c.source)
            .collect();
        if port == PORT && self.discovering() {
            for n in 1..=DISCOVER_GROUPS {
                if out.len() >= MOST_GROUPS {
                    break;
                }
                out.insert(n);
            }
        }
        out.into_iter().take(MOST_GROUPS).collect()
    }

    /// Something to say to the cameras listening on `port`.
    fn say_on(&self, port: u16, m: &str) {
        for r in lock(&self.running).values() {
            if port_of(&r.config) == port {
                r.cam.say(m);
            }
        }
    }

    /// The cameras the packet of `from` is for.
    fn cams_for(
        &self,
        protocol: Protocol,
        port: u16,
        from: Ipv4Addr,
        source: Option<u8>,
    ) -> Vec<Arc<Cam>> {
        lock(&self.running)
            .values()
            .filter(|r| {
                let c = &r.config;
                c.protocol == protocol
                    && port_of(c) == port
                    && (c.from.is_empty() || c.from.parse::<Ipv4Addr>().is_ok_and(|a| a == from))
                    && source.is_none_or(|n| n == c.source)
            })
            .map(|r| r.cam.clone())
            .collect()
    }

    fn hear(&self, key: (Protocol, Ipv4Addr, u16, u8), name: Option<String>) {
        let now = Instant::now();
        let mut heard = lock(&self.heard);
        if heard.len() > 256 && !heard.contains_key(&key) {
            heard.retain(|_, h| h.last.elapsed() < FORGOTTEN);
        }
        let h = heard.entry(key).or_insert(Heard {
            name: None,
            last: now,
            period: 0.0,
        });
        let gap = (now - h.last).as_secs_f64();
        if (0.004..0.25).contains(&gap) {
            h.period = if h.period > 0.0 {
                h.period * 0.9 + gap * 0.1
            } else {
                gap
            };
        }
        h.last = now;
        // Its name comes with the static block, from time to time.
        if name.is_some() {
            h.name = name;
        }
    }

    /// A packet received on `port` from `from`.
    fn packet(
        &self,
        port: u16,
        from: SocketAddr,
        p: &[u8],
        parts: &mut HashMap<SocketAddr, Segments>,
    ) {
        let IpAddr::V4(ip) = from.ip() else {
            return;
        };
        if let Some(d) = freed::decode(p) {
            self.hear((Protocol::FreeD, ip, port, d.camera), None);
            for cam in self.cams_for(Protocol::FreeD, port, ip, Some(d.camera)) {
                cam.take_freed(&d, &self.shown);
            }
            return;
        }
        // Each sender's segments apart.
        if parts.len() > 64 && !parts.contains_key(&from) {
            parts.clear();
        }
        let Some((encoding, payload)) = parts.entry(from).or_default().push(p) else {
            return;
        };
        let value = match encoding {
            1 => serde_json::from_slice(&payload).map_err(|e| e.to_string()),
            2 => cbor(&payload),
            e => Err(format!("unknown encoding {e}")),
        };
        let v = match value {
            Ok(v) => v,
            Err(e) => {
                for cam in self.cams_for(Protocol::OpenTrackIO, port, ip, None) {
                    cam.say(format!("Unreadable sample: {e}"));
                }
                return;
            }
        };
        // Another camera in the same group or on the same port: not this one's.
        let source = v
            .get("sourceNumber")
            .and_then(Json::as_u64)
            .and_then(|n| u8::try_from(n).ok());
        self.hear(
            (Protocol::OpenTrackIO, ip, port, source.unwrap_or(0)),
            name_of(&v),
        );
        for cam in self.cams_for(Protocol::OpenTrackIO, port, ip, source) {
            cam.take_otrk(&v, &self.shown);
        }
    }
}

/// The thread listening on `port`, while a camera or the discovery needs it.
fn listen(inner: Arc<Inner>, port: u16, iface: Option<Ipv4Addr>, stop: Arc<AtomicBool>) {
    let sock = match open(port) {
        Ok(s) => s,
        Err(e) => {
            inner.say_on(port, &format!("Cannot listen: {e}"));
            stop.store(true, Ordering::Relaxed);
            return;
        }
    };
    let on = iface.unwrap_or(Ipv4Addr::UNSPECIFIED);
    let mut joined: BTreeSet<u8> = BTreeSet::new();
    let mut parts: HashMap<SocketAddr, Segments> = HashMap::new();
    let mut checked: Option<Instant> = None;
    let mut buf = vec![0u8; 65_536];
    while !stop.load(Ordering::Relaxed) {
        if checked.is_none_or(|t| t.elapsed() > Duration::from_millis(250)) {
            checked = Some(Instant::now());
            {
                // Decided with the listeners held: a camera added meanwhile finds this thread gone.
                let _held = lock(&inner.listeners);
                if !inner.needs(port) {
                    stop.store(true, Ordering::Relaxed);
                    break;
                }
            }
            let wanted = inner.groups(port);
            for g in joined.difference(&wanted).copied().collect::<Vec<_>>() {
                let _ = sock.leave_multicast_v4(&group(g), &on);
                joined.remove(&g);
            }
            for g in wanted.difference(&joined).copied().collect::<Vec<_>>() {
                match sock.join_multicast_v4(&group(g), &on) {
                    Ok(()) => {
                        joined.insert(g);
                    }
                    Err(e) => tracing::debug!("tracking: cannot join {}: {e}", group(g)),
                }
            }
        }
        match sock.recv_from(&mut buf) {
            Ok((n, from)) => inner.packet(port, from, &buf[..n], &mut parts),
            Err(e)
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) => {}
            Err(e) => {
                inner.say_on(port, &format!("Cannot receive: {e}"));
                std::thread::sleep(Duration::from_secs(1));
            }
        }
    }
}

impl Tracking {
    /// Runs the tracking inputs: new and changed ones start, removed ones stop.
    /// `iface`: the network card of the Tracking role (multicast joined on it).
    pub fn apply(&self, inputs: &[InputConfig], iface: Option<Ipv4Addr>) {
        *lock(&self.inner.iface) = iface;
        let configs: Vec<&InputConfig> = inputs
            .iter()
            .filter(|c| c.enabled && c.kind == InputKind::Tracking && !c.id.is_empty())
            .collect();
        // The cameras still set (off ones too): theirs stay where they were last seen.
        let set: BTreeSet<&str> = inputs
            .iter()
            .filter(|c| c.kind == InputKind::Tracking)
            .map(|c| c.id.as_str())
            .collect();
        {
            let mut running = lock(&self.inner.running);
            let mut frozen = lock(&self.inner.frozen);
            let now = Instant::now();
            running.retain(|id, r| {
                match configs
                    .iter()
                    .find(|c| &c.id == id && same_reception(c, &r.config))
                {
                    Some(c) => {
                        // Its delays and optics from now on, its samples kept.
                        r.config = (*c).clone();
                        *lock(&r.cam.config) = (*c).clone();
                        true
                    }
                    None => {
                        if let Some(s) = r.cam.at(now) {
                            frozen.insert(id.clone(), s);
                        }
                        false
                    }
                }
            });
            frozen.retain(|id, _| set.contains(id.as_str()));
            for c in configs {
                running.entry(c.id.clone()).or_insert_with(|| Receiver {
                    config: c.clone(),
                    cam: Arc::new(Cam::new(c)),
                });
            }
            // The cameras no longer set are no longer shown (an off one: its last samples, still).
            self.inner.shown.send_if_modified(|m| {
                let before = m.len();
                Arc::make_mut(m).retain(|id, _| set.contains(id.as_str()));
                m.len() != before
            });
        }
        self.listen();
    }

    /// The threads of the ports needed started (again when the card changed), the others stopped.
    fn listen(&self) {
        let iface = *lock(&self.inner.iface);
        let mut listeners = lock(&self.inner.listeners);
        let mut ports: BTreeSet<u16> = lock(&self.inner.running)
            .values()
            .map(|r| port_of(&r.config))
            .collect();
        if self.inner.discovering() {
            ports.extend(DISCOVER_PORTS);
        }
        listeners.retain(|port, l| {
            let keep = !l.stop.load(Ordering::Relaxed) && l.iface == iface && ports.contains(port);
            if !keep {
                l.stop.store(true, Ordering::Relaxed);
            }
            keep
        });
        for port in ports {
            if listeners.contains_key(&port) {
                continue;
            }
            let stop = Arc::new(AtomicBool::new(false));
            let (inner, s) = (self.inner.clone(), stop.clone());
            let spawned = std::thread::Builder::new()
                .name(format!("cg-tracking-{port}"))
                .spawn(move || listen(inner, port, iface, s));
            if let Err(e) = spawned {
                self.inner.say_on(port, &format!("cannot start: {e}"));
                continue;
            }
            listeners.insert(port, Listener { stop, iface });
        }
    }

    /// The tracking systems heard on the network (OpenTrackIO, FreeD),
    /// looked for a while from now on.
    pub fn discover(&self) -> Vec<Found> {
        *lock(&self.inner.discover_until) = Some(Instant::now() + DISCOVERING);
        self.listen();
        let mut heard = lock(&self.inner.heard);
        heard.retain(|_, h| h.last.elapsed() < FORGOTTEN);
        let mut out: Vec<Found> = heard
            .iter()
            .map(|((protocol, ip, port, source), h)| Found {
                id: format!(
                    "{}:{ip}:{port}:{source}",
                    if *protocol == Protocol::FreeD {
                        "freed"
                    } else {
                        "otrk"
                    }
                ),
                protocol: *protocol,
                address: ip.to_string(),
                port: *port,
                source: *source,
                name: h.name.clone(),
                hz: (h.period > 0.0).then(|| (1.0 / h.period * 100.0).round() / 100.0),
                live: h.last.elapsed() < Duration::from_secs(2),
            })
            .collect();
        out.sort_by(|a, b| {
            (a.protocol as u8, &a.address, a.source).cmp(&(b.protocol as u8, &b.address, b.source))
        });
        out
    }

    /// Video frames camera `id` needs at the mixer for the graphics drawn
    /// ahead of their time (its people found take theirs, `crate::people`).
    pub fn ahead(&self, id: &str) -> Option<u32> {
        Some(lock(&self.inner.running).get(id)?.cam.ahead())
    }

    /// Where camera `id` looks for graphics shown now (late by its delay).
    #[cfg(test)]
    pub fn sample(&self, id: &str) -> Option<CameraSample> {
        lock(&self.inner.running).get(id)?.cam.at(Instant::now())
    }

    /// Where camera `id` looked when its picture coming at `t` was taken,
    /// its frames `frame` s long (none while it sends nothing).
    pub fn filmed(&self, id: &str, t: Instant, frame: f64) -> Option<CameraSample> {
        let cam = lock(&self.inner.running).get(id)?.cam.clone();
        cam.live().then(|| cam.filmed(t, frame)).flatten()
    }

    /// Camera `id`'s newest sample, and when it came (the sweep of the
    /// empty set: is it still, does it come).
    pub fn newest(&self, id: &str) -> Option<(Instant, CameraSample)> {
        let cam = lock(&self.inner.running).get(id)?.cam.clone();
        let s = lock(&cam.samples).back().copied();
        s
    }

    /// The camera a channel's graphics follow (the project's,
    /// `Project::camera`), for a frame shown at `shown` (its frames `frame`
    /// long). One no longer received, or not yet again: where it was last seen.
    pub fn for_project(
        &self,
        p: &cg_core::Project,
        shown: SystemTime,
        frame: Duration,
    ) -> BTreeMap<String, CameraSample> {
        let at = instant_of(shown);
        let lead = shown
            .duration_since(SystemTime::now())
            .map_or(0, |d| d.as_micros() as u64);
        let running = lock(&self.inner.running);
        let frozen = lock(&self.inner.frozen);
        let mut out = BTreeMap::new();
        // The cameras of its templates fixed to the set.
        let ids: std::collections::BTreeSet<&str> = p
            .templates
            .iter()
            .filter(|t| t.track.tracking)
            .filter_map(|t| t.track.camera.as_deref())
            .collect();
        for id in ids {
            let seen = running.get(id).and_then(|r| {
                r.cam.lead.fetch_max(lead, Ordering::Relaxed);
                r.cam
                    .frame
                    .store(frame.as_micros() as u64, Ordering::Relaxed);
                r.cam.at(at)
            });
            if let Some(s) = seen.or_else(|| frozen.get(id).copied()) {
                out.insert(id.to_string(), s);
            }
        }
        out
    }

    /// Every camera as it is shown, for the clients (the HTML5 outputs, the Designer).
    pub fn watch(&self) -> tokio::sync::watch::Receiver<Shown> {
        self.inner.shown.subscribe()
    }

    /// The running cameras' latest samples (late by their delay), by input.
    pub fn latest(&self) -> Vec<(String, CameraSample)> {
        lock(&self.inner.running)
            .iter()
            .filter(|(_, r)| r.cam.live())
            .filter_map(|(id, r)| r.cam.at(Instant::now()).map(|s| (id.clone(), s)))
            .collect()
    }

    pub fn status(&self) -> Vec<InputStatus> {
        lock(&self.inner.running)
            .values()
            .map(|r| {
                let (came, missed) = {
                    let pace = lock(&r.cam.pace);
                    (pace.came, pace.missed)
                };
                InputStatus {
                    id: r.cam.id.clone(),
                    live: r.cam.live(),
                    message: lock(&r.cam.message).clone(),
                    frames: r.cam.received.load(Ordering::Relaxed),
                    fps: r.cam.live().then(|| 1.0 / r.cam.period()),
                    mixer_delay: Some(r.cam.mixer()),
                    mixer_need: Some(r.cam.ahead()),
                    raw_zoom: *lock(&r.cam.raw_zoom),
                    age_ms: came.map(|t| t.elapsed().as_millis() as u64),
                    missed: Some(missed),
                    ..Default::default()
                }
            })
            .collect()
    }

    pub fn stop(&self) {
        for l in lock(&self.inner.listeners).values() {
            l.stop.store(true, Ordering::Relaxed);
        }
    }
}

impl Drop for Tracking {
    fn drop(&mut self) {
        self.stop();
    }
}

/// The multicast group of a source number.
pub fn group(source: u8) -> Ipv4Addr {
    Ipv4Addr::new(239, 135, 1, source)
}

fn open(port: u16) -> std::io::Result<UdpSocket> {
    use socket2::{Domain, Protocol, Socket, Type};
    let s = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP))?;
    // A thread started again on the port while the last one ends.
    s.set_reuse_address(true)?;
    #[cfg(unix)]
    s.set_reuse_port(true)?;
    s.bind(&SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, port).into())?;
    s.set_read_timeout(Some(Duration::from_millis(200)))?;
    Ok(s.into())
}

// ------------------------------------------------------------- packets --

/// The Fletcher-16 of OpenTrackIO (its sums modulo 256, as the reference code).
fn fletcher16(parts: &[&[u8]]) -> u16 {
    let (mut a, mut b) = (0u8, 0u8);
    for p in parts {
        for &x in *p {
            a = a.wrapping_add(x);
            b = b.wrapping_add(a);
        }
    }
    (u16::from(b) << 8) | u16::from(a)
}

/// A payload put together from its segments.
#[derive(Default)]
struct Segments {
    payload: Vec<u8>,
}

impl Segments {
    /// Takes a packet; the encoding and the payload once its last segment came.
    fn push(&mut self, p: &[u8]) -> Option<(u8, Vec<u8>)> {
        if p.len() < HEADER || &p[..4] != b"OTrk" {
            return None;
        }
        let offset = u32::from_be_bytes([p[8], p[9], p[10], p[11]]) as usize;
        let lw = u16::from_be_bytes([p[12], p[13]]);
        let last = lw & 0x8000 != 0;
        let len = usize::from(lw & 0x7fff);
        let seg = p.get(HEADER..HEADER + len)?;
        if fletcher16(&[&p[..14], seg]) != u16::from_be_bytes([p[14], p[15]]) {
            return None;
        }
        if offset == 0 {
            self.payload.clear();
        } else if offset != self.payload.len() {
            // A segment lost: this payload is.
            self.payload.clear();
            return None;
        }
        self.payload.extend_from_slice(seg);
        last.then(|| (p[5], std::mem::take(&mut self.payload)))
    }
}

// ---------------------------------------------------------------- CBOR --

/// A CBOR payload as JSON (what OpenTrackIO samples use: maps, arrays,
/// texts, numbers, booleans).
pub fn cbor(b: &[u8]) -> Result<Json, String> {
    let mut at = 0;
    let v = item(b, &mut at, 0)?;
    Ok(v)
}

fn take<'a>(b: &'a [u8], at: &mut usize, n: usize) -> Result<&'a [u8], String> {
    let s = b.get(*at..*at + n).ok_or("truncated")?;
    *at += n;
    Ok(s)
}

/// The argument of a head (`None`: indefinite length).
fn argument(b: &[u8], at: &mut usize, info: u8) -> Result<Option<u64>, String> {
    Ok(Some(match info {
        0..=23 => u64::from(info),
        24 => u64::from(take(b, at, 1)?[0]),
        25 => u64::from(u16::from_be_bytes(
            take(b, at, 2)?.try_into().unwrap_or_default(),
        )),
        26 => u64::from(u32::from_be_bytes(
            take(b, at, 4)?.try_into().unwrap_or_default(),
        )),
        27 => u64::from_be_bytes(take(b, at, 8)?.try_into().unwrap_or_default()),
        31 => return Ok(None),
        _ => return Err("bad length".into()),
    }))
}

fn half(h: u16) -> f64 {
    let exp = (h >> 10) & 0x1f;
    let mant = f64::from(h & 0x3ff);
    let v = match exp {
        0 => mant * 2f64.powi(-24),
        31 => {
            if mant == 0.0 {
                f64::INFINITY
            } else {
                f64::NAN
            }
        }
        e => (1.0 + mant / 1024.0) * 2f64.powi(i32::from(e) - 15),
    };
    if h & 0x8000 != 0 {
        -v
    } else {
        v
    }
}

fn item(b: &[u8], at: &mut usize, depth: u32) -> Result<Json, String> {
    if depth > 64 {
        return Err("too deep".into());
    }
    let head = take(b, at, 1)?[0];
    let (major, info) = (head >> 5, head & 0x1f);
    let num = |v: f64| serde_json::Number::from_f64(v).map_or(Json::Null, Json::Number);
    match major {
        0 => Ok(Json::from(argument(b, at, info)?.ok_or("bad integer")?)),
        1 => {
            let n = argument(b, at, info)?.ok_or("bad integer")?;
            Ok(i64::try_from(n).map_or_else(|_| num(-1.0 - n as f64), |n| Json::from(-1 - n)))
        }
        2 | 3 => {
            let mut bytes = Vec::new();
            match argument(b, at, info)? {
                Some(n) => bytes.extend_from_slice(take(b, at, n as usize)?),
                // Chunks up to a break.
                None => loop {
                    if b.get(*at) == Some(&0xff) {
                        *at += 1;
                        break;
                    }
                    let h = take(b, at, 1)?[0];
                    let n = argument(b, at, h & 0x1f)?.ok_or("bad chunk")?;
                    bytes.extend_from_slice(take(b, at, n as usize)?);
                },
            }
            Ok(Json::String(String::from_utf8_lossy(&bytes).into_owned()))
        }
        4 => {
            let mut a = Vec::new();
            match argument(b, at, info)? {
                Some(n) => {
                    for _ in 0..n {
                        a.push(item(b, at, depth + 1)?);
                    }
                }
                None => loop {
                    if b.get(*at) == Some(&0xff) {
                        *at += 1;
                        break;
                    }
                    a.push(item(b, at, depth + 1)?);
                },
            }
            Ok(Json::Array(a))
        }
        5 => {
            let mut m = serde_json::Map::new();
            let mut pair = |at: &mut usize| -> Result<(), String> {
                let k = match item(b, at, depth + 1)? {
                    Json::String(s) => s,
                    other => other.to_string(),
                };
                m.insert(k, item(b, at, depth + 1)?);
                Ok(())
            };
            match argument(b, at, info)? {
                Some(n) => {
                    for _ in 0..n {
                        pair(at)?;
                    }
                }
                None => loop {
                    if b.get(*at) == Some(&0xff) {
                        *at += 1;
                        break;
                    }
                    pair(at)?;
                },
            }
            Ok(Json::Object(m))
        }
        // A tag: its item.
        6 => {
            argument(b, at, info)?;
            item(b, at, depth + 1)
        }
        _ => match info {
            20 => Ok(Json::Bool(false)),
            21 => Ok(Json::Bool(true)),
            22 | 23 => Ok(Json::Null),
            25 => Ok(num(half(u16::from_be_bytes(
                take(b, at, 2)?.try_into().unwrap_or_default(),
            )))),
            26 => Ok(num(f64::from(f32::from_be_bytes(
                take(b, at, 4)?.try_into().unwrap_or_default(),
            )))),
            27 => Ok(num(f64::from_be_bytes(
                take(b, at, 8)?.try_into().unwrap_or_default(),
            ))),
            _ => Err("unknown simple value".into()),
        },
    }
}

// ------------------------------------------------------------- samples --

fn f(v: &Json, path: &[&str]) -> Option<f64> {
    path.iter().try_fold(v, |v, k| v.get(k))?.as_f64()
}

/// The camera's pose and lens in a sample: the transform named like the
/// camera ("Camera"), else the last one.
fn sample_of(v: &Json) -> Option<CameraSample> {
    let transforms = v.get("transforms")?.as_array()?;
    let t = transforms
        .iter()
        .rev()
        .find(|t| {
            t.get("id")
                .and_then(Json::as_str)
                .is_some_and(|id| id.to_ascii_lowercase().contains("camera"))
        })
        .or(transforms.last())?;
    let r = |k: &str| f(t, &["rotation", k]).unwrap_or(0.0);
    let p = |k: &str| f(t, &["translation", k]).unwrap_or(0.0);
    let lens = |k: &str| f(v, &["lens", k]).unwrap_or(0.0);
    t.get("rotation")?;
    let pupil = f(v, &["lens", "entrancePupilOffset"]);
    Some(CameraSample {
        pan: r("pan"),
        tilt: r("tilt"),
        roll: r("roll"),
        focal: lens("pinholeFocalLength"),
        sensor: sensor_of(v).unwrap_or(0.0),
        focus: lens("focusDistance"),
        iris: lens("fStop"),
        x: p("x"),
        y: p("y"),
        z: p("z"),
        distortion: distortion_of(v),
        pupil: pupil.unwrap_or(0.0),
        pupil_sent: pupil.is_some(),
        sensor_sent: false,
    })
}

/// The lens distortion of a sample (OpenTrackIO's `lens.distortion`: one
/// Brown-Conrady model, or a list of them, the first kept). Its model says
/// which way it goes ("D-U" when it says none).
fn distortion_of(v: &Json) -> Option<Distortion> {
    let d = v.get("lens")?.get("distortion")?;
    let d = d.as_array().map_or(Some(d), |l| l.first())?;
    let at = |key: &str, i: usize| {
        d.get(key)
            .and_then(Json::as_array)
            .and_then(|a| a.get(i))
            .and_then(Json::as_f64)
            .unwrap_or(0.0)
    };
    let out = Distortion {
        k1: at("radial", 0),
        k2: at("radial", 1),
        k3: at("radial", 2),
        p1: at("tangential", 0),
        p2: at("tangential", 1),
        to_undistorted: !d
            .get("model")
            .and_then(Json::as_str)
            .is_some_and(|m| m.to_ascii_uppercase().contains("U-D")),
    };
    (out != Distortion {
        to_undistorted: out.to_undistorted,
        ..Default::default()
    })
    .then_some(out)
}

/// The width of the sensor's active area (mm), when the sample has its static block.
fn sensor_of(v: &Json) -> Option<f64> {
    let s = [
        "static",
        "camera",
        "activeSensorPhysicalDimensions",
        "width",
    ];
    f(v, &s).or_else(|| f(v, &s[1..])).filter(|w| *w > 0.0)
}

/// The name a sample's static block gives: the camera's label, else its
/// make and model, else the tracker's.
fn name_of(v: &Json) -> Option<String> {
    let st = v.get("static")?;
    let text = |path: &[&str]| {
        path.iter()
            .try_fold(st, |v, k| v.get(k))
            .and_then(Json::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
    };
    let pair = |who: &str| {
        let both: Vec<&str> = [text(&[who, "make"]), text(&[who, "model"])]
            .into_iter()
            .flatten()
            .collect();
        (!both.is_empty()).then(|| both.join(" "))
    };
    text(&["camera", "label"])
        .map(str::to_string)
        .or_else(|| pair("camera"))
        .or_else(|| pair("tracker"))
}

fn rate_of(v: &Json) -> Option<f64> {
    let num = f(v, &["timing", "sampleRate", "num"])?;
    let den = f(v, &["timing", "sampleRate", "denom"]).unwrap_or(1.0);
    (num > 0.0 && den > 0.0).then_some(num / den)
}

/// A camera's values as a data source shows them (B: the tracking as data).
pub fn as_data(s: &CameraSample) -> Json {
    let r = |v: f64, d: i32| {
        let k = 10f64.powi(d);
        (v * k).round() / k
    };
    serde_json::json!({
        "pan": r(s.pan, 2),
        "tilt": r(s.tilt, 2),
        "roll": r(s.roll, 2),
        "focal": r(s.focal, 1),
        "focus": r(s.focus, 2),
        "iris": r(s.iris, 1),
        "x": r(s.x, 3),
        "y": r(s.y, 3),
        "z": r(s.z, 3),
    })
}

/// The data source of a tracking input.
pub fn source_id(input: &str) -> String {
    format!("camera-{input}")
}

/// Puts the cameras' values in their data sources, five times a second
/// (one engine cycle).
pub async fn to_data(shared: crate::state::Shared) {
    loop {
        tokio::time::sleep(Duration::from_millis(200)).await;
        for (id, s) in shared.tracking.latest() {
            let source = source_id(&id);
            if shared.data.live(&source, as_data(&s)) {
                crate::datasources::updated(&shared, &source, true).await;
            }
        }
    }
}

/// `GET /api/tracking/discover`: the tracking systems heard on the network
/// (looked for 30 s from each call: the page asks again meanwhile).
pub async fn discover(
    axum::extract::State(s): axum::extract::State<crate::state::Shared>,
    crate::auth::CurrentUser(me): crate::auth::CurrentUser,
) -> Result<axum::Json<Vec<Found>>, axum::http::StatusCode> {
    if !me.has(crate::rights::CAMERAS) {
        return Err(axum::http::StatusCode::FORBIDDEN);
    }
    let t = s.tracking.clone();
    tokio::task::spawn_blocking(move || t.discover())
        .await
        .map(axum::Json)
        .map_err(|_| axum::http::StatusCode::INTERNAL_SERVER_ERROR)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::inputs::Method;

    /// An OpenTrackIO packet of one segment.
    fn packet(encoding: u8, payload: &[u8]) -> Vec<u8> {
        segment(encoding, 0, 0, payload, true)
    }

    fn segment(encoding: u8, seq: u16, offset: u32, payload: &[u8], last: bool) -> Vec<u8> {
        let mut p = b"OTrk".to_vec();
        p.push(0);
        p.push(encoding);
        p.extend_from_slice(&seq.to_be_bytes());
        p.extend_from_slice(&offset.to_be_bytes());
        p.extend_from_slice(&(u16::from(last) << 15 | payload.len() as u16).to_be_bytes());
        let sum = fletcher16(&[&p[..14], payload]);
        p.extend_from_slice(&sum.to_be_bytes());
        p.extend_from_slice(payload);
        p
    }

    const SAMPLE: &str = r#"{"protocol":{"name":"OpenTrackIO","version":[1,0,1]},"sourceNumber":1,
        "timing":{"sampleRate":{"num":50,"denom":1}},
        "lens":{"pinholeFocalLength":24.5,"focusDistance":4.2,"fStop":2.8},
        "transforms":[{"id":"Camera","translation":{"x":1.0,"y":2.0,"z":1.5},"rotation":{"pan":12.5,"tilt":-3.0,"roll":0.0}}],
        "static":{"camera":{"activeSensorPhysicalDimensions":{"width":35.6,"height":20.0}}}}"#;

    #[test]
    fn the_checksum_is_fletcher16() {
        // The reference sender's algorithm: sums modulo 256.
        assert_eq!(fletcher16(&[b"abcde"]), 0xC3EF);
        assert_eq!(fletcher16(&[b"ab", b"cde"]), 0xC3EF);
    }

    #[test]
    fn a_json_packet_gives_its_sample() {
        let mut parts = Segments::default();
        let (enc, payload) = parts.push(&packet(1, SAMPLE.as_bytes())).unwrap();
        assert_eq!(enc, 1);
        let v: Json = serde_json::from_slice(&payload).unwrap();
        let s = sample_of(&v).unwrap();
        assert_eq!((s.pan, s.tilt, s.focal, s.sensor), (12.5, -3.0, 24.5, 35.6));
        assert_eq!((s.focus, s.iris, s.z), (4.2, 2.8, 1.5));
        assert_eq!(rate_of(&v), Some(50.0));
        // No lens model sent.
        assert!(s.distortion.is_none() && !s.pupil_sent);
    }

    #[test]
    fn the_lens_model_is_read() {
        let v = serde_json::json!({
            "transforms": [{"id": "Camera", "rotation": {"pan": 0, "tilt": 0, "roll": 0}}],
            "lens": {"entrancePupilOffset": 0.118,
                     "distortion": [{"model": "Brown-Conrady U-D", "radial": [-0.05, 0.01], "tangential": [0.001, 0.0]}]}
        });
        let s = sample_of(&v).unwrap();
        assert!(s.pupil_sent && (s.pupil - 0.118).abs() < 1e-12);
        let d = s.distortion.unwrap();
        assert_eq!((d.k1, d.k2, d.k3, d.p1), (-0.05, 0.01, 0.0, 0.001));
        assert!(!d.to_undistorted);
        // One model, no direction said: distorted to undistorted.
        let v = serde_json::json!({
            "transforms": [{"rotation": {"pan": 0}}],
            "lens": {"distortion": {"radial": [0.02]}}
        });
        assert!(sample_of(&v).unwrap().distortion.unwrap().to_undistorted);
        // All zero: none.
        let v = serde_json::json!({
            "transforms": [{"rotation": {"pan": 0}}],
            "lens": {"distortion": [{"radial": [0, 0, 0]}]}
        });
        assert!(sample_of(&v).unwrap().distortion.is_none());
    }

    #[test]
    fn segments_make_one_payload_and_a_bad_one_is_dropped() {
        let b = SAMPLE.as_bytes();
        let mut parts = Segments::default();
        assert!(parts.push(&segment(1, 7, 0, &b[..100], false)).is_none());
        let (_, all) = parts.push(&segment(1, 8, 100, &b[100..], true)).unwrap();
        assert_eq!(all, b);
        // A corrupted packet, a missing segment: nothing.
        let mut bad = packet(1, b);
        let n = bad.len();
        bad[n - 3] ^= 1;
        assert!(parts.push(&bad).is_none());
        assert!(parts.push(&segment(1, 9, 100, &b[100..], true)).is_none());
        assert!(parts.push(b"OTrk").is_none());
    }

    #[test]
    fn cbor_reads_what_samples_hold() {
        // {"a": 1, "b": [-2, 1.5, true, null], "c": "été", "d": {"e": 0.5 (half)}}
        let b = [
            0xa4, 0x61, b'a', 0x01, 0x61, b'b', 0x84, 0x21, 0xfb, 0x3f, 0xf8, 0, 0, 0, 0, 0, 0,
            0xf5, 0xf6, 0x61, b'c', 0x64, 0x63, 0xc3, 0xa9, 0x74, 0x61, b'd', 0xa1, 0x61, b'e',
            0xf9, 0x38, 0x00,
        ];
        let v = cbor(&b[..b.len() - 3]).err();
        assert!(v.is_some(), "a truncated payload is an error");
        let mut b = b.to_vec();
        // "c": "été" is 0x65 + 5 bytes.
        b[21] = 0x65;
        b.splice(22..26, [0xc3, 0xa9, b't', 0xc3, 0xa9]);
        let v = cbor(&b).unwrap();
        assert_eq!(
            v,
            serde_json::json!({"a": 1, "b": [-2, 1.5, true, null], "c": "été", "d": {"e": 0.5}})
        );
        // Indefinite lengths.
        let v = cbor(&[0xbf, 0x61, b'x', 0x9f, 0x01, 0x02, 0xff, 0xff]).unwrap();
        assert_eq!(v, serde_json::json!({"x": [1, 2]}));
    }

    fn cam(delay: u32) -> Cam {
        let c = Cam::new(&InputConfig {
            id: "c".into(),
            delay,
            ..serde_json::from_str(r#"{"name":"c"}"#).unwrap()
        });
        *lock(&c.rate) = Some(50.0);
        c
    }

    fn pan(p: f64) -> CameraSample {
        CameraSample {
            pan: p,
            focal: 35.0,
            ..Default::default()
        }
    }

    #[test]
    fn uneven_arrivals_are_stamped_evenly() {
        let t0 = Instant::now();
        let mut steady = Steady::default();
        // 50 a second, each arriving up to 6 ms late, one lost.
        let jitter = [0, 6, 1, 5, 0, 3, 6, 2, 0, 4];
        let mut stamps = Vec::new();
        for (i, j) in (0..40u64).zip(jitter.iter().cycle()) {
            if i == 20 {
                continue;
            }
            let arrived = t0 + Duration::from_millis(i * 20 + j);
            stamps.push((i, steady.stamp(arrived, 0.02)));
        }
        // Once locked: one period apart (two over the lost one), within 1 ms.
        for w in stamps[10..].windows(2) {
            let ((i, a), (k, b)) = (w[0], w[1]);
            let gap = (b - a).as_secs_f64() * 1000.0;
            assert!(
                (gap - 20.0 * (k - i) as f64).abs() < 1.0,
                "{gap} ms between {i} and {k}"
            );
        }
    }

    #[test]
    fn a_frame_takes_the_camera_between_samples() {
        let c = cam(0);
        let t0 = Instant::now();
        lock(&c.samples).extend([(t0, pan(0.0)), (t0 + Duration::from_millis(20), pan(2.0))]);
        let at = |ms: u64| c.at(t0 + Duration::from_millis(ms)).unwrap().pan;
        assert!((at(10) - 1.0).abs() < 1e-9);
        // On at the same pace a little past the last sample, then held.
        assert!((at(30) - 3.0).abs() < 1e-9);
        assert!((at(500) - 8.0).abs() < 1e-9);
        // Before them all: the oldest.
        assert_eq!(c.at(t0).unwrap().pan, 0.0);
        // Late by its delay: two frames before.
        let late = cam(2);
        lock(&late.samples).extend([(t0, pan(0.0)), (t0 + Duration::from_millis(20), pan(2.0))]);
        assert!((late.at(t0 + Duration::from_millis(50)).unwrap().pan - 1.0).abs() < 1e-9);
    }

    #[test]
    fn graphics_drawn_ahead_need_their_samples() {
        // Drawn two frames ahead: three frames needed at the mixer (a quarter to spare).
        let c = cam(0);
        c.lead.store(40_000, Ordering::Relaxed);
        assert_eq!(c.ahead(), 3);
        // The camera's own delay counts.
        let d = cam(2);
        d.lead.store(40_000, Ordering::Relaxed);
        assert_eq!(d.ahead(), 1);
        // Nothing drawn ahead: nothing needed.
        assert_eq!(cam(0).ahead(), 0);
        // Needed, not applied: the delay is as set.
        assert_eq!((c.mixer(), c.late()), (0, Duration::ZERO));
    }

    #[test]
    fn the_pace_is_the_one_samples_come_at() {
        let c = cam(0);
        // Said 50, come at 59.94: as they come.
        *lock(&c.seen) = Some(1.0 / 59.94);
        assert!((c.period() - 1.0 / 59.94).abs() < 1e-9);
        // Said and come at 50: as said.
        *lock(&c.seen) = Some(0.0201);
        assert!((c.period() - 0.02).abs() < 1e-9);
        // Not said: as they come.
        *lock(&c.rate) = None;
        assert!((c.period() - 0.0201).abs() < 1e-9);
    }

    #[test]
    fn a_camera_is_received_and_delayed() {
        let port = {
            let s = UdpSocket::bind("127.0.0.1:0").unwrap();
            s.local_addr().unwrap().port()
        };
        let t = Tracking::default();
        let input = InputConfig {
            id: "fr7".into(),
            kind: InputKind::Tracking,
            port,
            multicast: false,
            source: 1,
            delay: 0,
            ..serde_json::from_str(r#"{"name":"FR7"}"#).unwrap()
        };
        t.apply(std::slice::from_ref(&input), None);
        let tx = UdpSocket::bind("127.0.0.1:0").unwrap();
        let mut rx = t.watch();
        let other = SAMPLE
            .replace("\"sourceNumber\":1", "\"sourceNumber\":2")
            .replace("12.5", "99.0");
        for _ in 0..50 {
            // Another camera on the port: not this one's.
            tx.send_to(&packet(1, other.as_bytes()), ("127.0.0.1", port))
                .unwrap();
            tx.send_to(&packet(1, SAMPLE.as_bytes()), ("127.0.0.1", port))
                .unwrap();
            std::thread::sleep(Duration::from_millis(20));
            // Received, and passed on to the clients.
            if t.sample("fr7").is_some() && rx.has_changed().unwrap_or(false) {
                break;
            }
        }
        let s = t.sample("fr7").expect("a sample");
        assert_eq!(s.pan, 12.5);
        assert!(t.status()[0].live);
        assert!(rx.has_changed().unwrap_or(false));
        assert_eq!(
            rx.borrow_and_update()
                .get("fr7")
                .and_then(|l| l.last())
                .map(|x| x.s.pan),
            Some(12.5)
        );
        // Removed: stopped, no longer shown.
        t.apply(&[], None);
        assert!(t.sample("fr7").is_none());
        assert!(t.watch().borrow().is_empty());
    }

    /// A free port on this machine.
    fn free_port() -> u16 {
        let s = UdpSocket::bind("127.0.0.1:0").unwrap();
        s.local_addr().unwrap().port()
    }

    #[test]
    fn a_freed_camera_is_received_by_its_number_and_address() {
        let port = free_port();
        let t = Tracking::default();
        let input = |id: &str, source: u8, from: &str| InputConfig {
            id: id.into(),
            kind: InputKind::Tracking,
            protocol: Protocol::FreeD,
            port,
            multicast: false,
            source,
            from: from.into(),
            ..serde_json::from_str(r#"{"name":"BRC"}"#).unwrap()
        };
        // Camera 1 from this machine; camera 1 from elsewhere (not this one's).
        t.apply(
            &[input("am7", 1, "127.0.0.1"), input("away", 1, "10.9.9.9")],
            None,
        );
        let tx = UdpSocket::bind("127.0.0.1:0").unwrap();
        let d = |camera: u8, pan: f64| freed::D1 {
            camera,
            pan,
            tilt: -4.0,
            roll: 0.0,
            x: 0.0,
            y: 0.0,
            z: 1.2,
            zoom: 0,
            focus: 0,
        };
        for _ in 0..100 {
            tx.send_to(&freed::encode(&d(2, 50.0)), ("127.0.0.1", port))
                .unwrap();
            tx.send_to(&freed::encode(&d(1, 20.0)), ("127.0.0.1", port))
                .unwrap();
            std::thread::sleep(Duration::from_millis(20));
            if t.sample("am7").is_some() {
                break;
            }
        }
        let s = t.sample("am7").expect("a sample");
        // FreeD pans the other way.
        assert_eq!((s.pan, s.tilt, s.z), (-20.0, -4.0, 1.2));
        assert!((s.focal - crate::inputs::Zoom::default().wide_mm).abs() < 1e-9);
        assert!(t.sample("away").is_none());
        let st = t.status();
        assert_eq!(
            st.iter().find(|x| x.id == "am7").and_then(|x| x.raw_zoom),
            Some(0)
        );
        t.apply(&[], None);
    }

    #[test]
    fn what_is_heard_is_listed() {
        let port = free_port();
        let t = Tracking::default();
        // A camera listening keeps the port open; the others heard there are listed.
        let input = InputConfig {
            id: "fr7".into(),
            kind: InputKind::Tracking,
            port,
            multicast: false,
            source: 1,
            ..serde_json::from_str(r#"{"name":"FR7"}"#).unwrap()
        };
        t.apply(std::slice::from_ref(&input), None);
        let tx = UdpSocket::bind("127.0.0.1:0").unwrap();
        let named = SAMPLE.replace(
            r#""static":{"camera":{"#,
            r#""static":{"camera":{"label":"Plateau A","#,
        );
        let freed2 = freed::encode(&freed::D1 {
            camera: 2,
            pan: 0.0,
            tilt: 0.0,
            roll: 0.0,
            x: 0.0,
            y: 0.0,
            z: 0.0,
            zoom: 0,
            focus: 0,
        });
        let mut found = Vec::new();
        for _ in 0..100 {
            tx.send_to(&packet(1, named.as_bytes()), ("127.0.0.1", port))
                .unwrap();
            tx.send_to(&freed2, ("127.0.0.1", port)).unwrap();
            std::thread::sleep(Duration::from_millis(20));
            found = t
                .discover()
                .into_iter()
                .filter(|f| f.port == port)
                .collect();
            if found.len() == 2 && found.iter().all(|f| f.hz.is_some()) {
                break;
            }
        }
        assert_eq!(found.len(), 2, "{found:?}");
        let o = found
            .iter()
            .find(|f| f.protocol == Protocol::OpenTrackIO)
            .unwrap();
        assert_eq!(
            (o.address.as_str(), o.source, o.name.as_deref()),
            ("127.0.0.1", 1, Some("Plateau A"))
        );
        assert!(o.live);
        let f = found
            .iter()
            .find(|f| f.protocol == Protocol::FreeD)
            .unwrap();
        assert_eq!((f.source, f.name.as_deref()), (2, None));
        assert_eq!(f.id, format!("freed:127.0.0.1:{port}:2"));
        t.apply(&[], None);
    }

    #[test]
    fn a_name_is_read_from_the_static_block() {
        let v = serde_json::json!({"static": {"camera": {"make": "Sony", "model": "ILME-FR7"}}});
        assert_eq!(name_of(&v).as_deref(), Some("Sony ILME-FR7"));
        let v = serde_json::json!({"static": {"camera": {"label": " A ", "make": "Sony"}}});
        assert_eq!(name_of(&v).as_deref(), Some("A"));
        let v =
            serde_json::json!({"static": {"tracker": {"make": "Mo-Sys", "model": "StarTracker"}}});
        assert_eq!(name_of(&v).as_deref(), Some("Mo-Sys StarTracker"));
        assert_eq!(
            name_of(&serde_json::json!({"static": {"camera": {"make": ""}}})),
            None
        );
        assert_eq!(name_of(&serde_json::json!({"sourceNumber": 1})), None);
    }

    #[test]
    fn the_mixer_delay_set_there_is_applied_in_video_frames() {
        let c = cam(1);
        lock(&c.config).mixer = Some(4);
        // Needing more: as set all the same.
        c.lead.store(200_000, Ordering::Relaxed);
        assert_eq!(c.mixer(), 4);
        assert_eq!(c.late(), Duration::from_millis(100));
        // Samples at 100 a second, video at 50: video frames.
        *lock(&c.rate) = Some(100.0);
        c.frame.store(20_000, Ordering::Relaxed);
        assert_eq!(c.late(), Duration::from_millis(100));
        assert_eq!(c.ahead(), 10);
    }

    /// A tracking input on a free port, with its picture, delays and cut out.
    fn input(port: u16, mixer: u32) -> InputConfig {
        InputConfig {
            id: "fr7".into(),
            kind: InputKind::Tracking,
            port,
            multicast: false,
            source: 1,
            delay: 1,
            mixer: Some(mixer),
            image: "sdi-1".into(),
            ..serde_json::from_str(r#"{"name":"FR7"}"#).unwrap()
        }
    }

    /// Samples given to camera `id` (as received, 20 ms apart, the last one now).
    fn give(t: &Tracking, id: &str, pans: &[f64]) {
        let cam = lock(&t.inner.running).get(id).unwrap().cam.clone();
        *lock(&cam.rate) = Some(50.0);
        let now = Instant::now();
        let mut kept = lock(&cam.samples);
        kept.clear();
        for (i, p) in pans.iter().enumerate() {
            kept.push_back((
                now - Duration::from_millis(20 * (pans.len() - 1 - i) as u64),
                pan(*p),
            ));
        }
    }

    fn late_of(t: &Tracking, id: &str) -> Duration {
        lock(&t.inner.running).get(id).unwrap().cam.late()
    }

    #[test]
    fn cutting_out_otherwise_or_not_at_all_keeps_the_delay_and_the_samples() {
        let t = Tracking::default();
        let mut c = input(free_port(), 4);
        t.apply(std::slice::from_ref(&c), None);
        give(&t, "fr7", &[1.0, 2.0, 3.0]);
        let before = late_of(&t, "fr7");
        assert_eq!(before, Duration::from_millis(100));
        for method in [Method::Plate, Method::Ai] {
            c.cut.method = method;
            t.apply(std::slice::from_ref(&c), None);
            assert_eq!(late_of(&t, "fr7"), before, "{method:?}");
            assert!(t.newest("fr7").is_some(), "samples kept ({method:?})");
        }
        // Its delays changed: applied, the samples kept (nothing jumps).
        c.mixer = Some(6);
        c.sensor = 24.9;
        t.apply(std::slice::from_ref(&c), None);
        assert_eq!(late_of(&t, "fr7"), Duration::from_millis(140));
        assert!(t.newest("fr7").is_some());
        t.apply(&[], None);
    }

    #[test]
    fn graphics_stay_where_a_camera_was_last_seen() {
        let mut p = cg_core::sample::demo_project();
        p.templates[0].track.camera = Some("fr7".into());
        p.templates[0].track.tracking = true;
        let frame = Duration::from_millis(20);
        let t = Tracking::default();
        let mut c = input(free_port(), 0);
        c.delay = 0;
        t.apply(std::slice::from_ref(&c), None);
        give(&t, "fr7", &[10.0, 12.0]);
        let shown = |t: &Tracking| {
            t.for_project(&p, SystemTime::now(), frame)
                .get("fr7")
                .map(|s| s.pan)
        };
        let seen = shown(&t).unwrap();
        // Where it is now (on from its last sample for the time the test took).
        assert!((seen - 12.0).abs() < 0.5, "{seen}");
        // It stops sending: on a few samples at the same pace, then held there.
        let cam = lock(&t.inner.running).get("fr7").unwrap().cam.clone();
        let later = cam.at(Instant::now() + Duration::from_secs(3)).unwrap().pan;
        assert!((later - 18.0).abs() < 1e-6, "{later}");
        // Switched off: where it was last seen, not where the layers were drawn.
        c.enabled = false;
        t.apply(std::slice::from_ref(&c), None);
        assert!((shown(&t).unwrap() - seen).abs() < 0.5);
        // On again (received anew): there until its samples come.
        c.enabled = true;
        t.apply(std::slice::from_ref(&c), None);
        assert!((shown(&t).unwrap() - seen).abs() < 0.5);
        give(&t, "fr7", &[30.0, 31.0]);
        assert!((shown(&t).unwrap() - 31.0).abs() < 0.5);
        // Removed from the settings: forgotten.
        t.apply(&[], None);
        assert!(shown(&t).is_none());
    }
}
