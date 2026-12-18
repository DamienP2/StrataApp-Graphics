//! VISCA over IP: the Sony heads driven (BRC-AM7, ILME-FR7), for the sweep
//! of the empty set (`crate::sweep`) and by hand (`crate::ptz`). VISCA over
//! IP asks for no account (it is switched on in the camera's web page);
//! by hand, a head that does not answer it is driven by its web commands
//! with its account (`crate::sonycgi`).
//!
//! UDP, port 52381. A message is an 8-byte header, then the VISCA packet
//! (1 to 16 bytes): the payload type (0x0100 command, 0x0110 inquiry,
//! 0x0111 reply, 0x0200 control, 0x0201 control reply), the payload's
//! length (u16) and a sequence number (u32), big-endian. The camera answers
//! with the sequence number of the message it answers. A command is
//! acknowledged (`90 4z FF`, z: its socket), then completed (`90 5z FF`) or
//! refused (`90 6z ee FF`); an inquiry is answered at once (`90 50 … FF`).
//! The control message RESET (`01`) sets the sequence number back to 0.
//!
//! Sony, « BRC-AM7 VISCA Command List » (v2.0) and « ILME-FR7 VISCA command
//! list » (v3.00):
//!
//! - Pan-tiltDrive AbsolutePosition: `81 01 06 02 vv ww 0p 0p 0p 0p 0p 0t 0t 0t 0t 0t FF`
//!   (vv, ww: pan and tilt speed, 01 to 18 in « Normal » speed step);
//! - CAM_Zoom Direct: `81 01 04 47 0z 0z 0z 0z FF` (0000 wide to 4000
//!   tele, optical; up to 6000 with Clear Image Zoom);
//! - Pan-tiltDrive Up, Down, Left, Right…: `81 01 06 01 vv ww 0x 0y FF`
//!   (x: 01 left, 02 right, 03 stop; y: 01 up, 02 down, 03 stop), the
//!   head turning until told to stop; Home `81 01 06 04 FF`;
//! - CAM_Zoom Tele (Variable) `81 01 04 07 2p FF`, Wide `3p`, Stop `00`
//!   (p: 0 slow to 7 fast);
//! - Pan-tiltPosInq `81 09 06 12 FF` → `90 50 0p 0p 0p 0p 0p 0t 0t 0t 0t 0t FF`;
//! - CAM_ZoomPosInq `81 09 04 47 FF` → `90 50 0z 0z 0z 0z FF`;
//! - Speed step `81 09 06 45 FF` → `90 50 pp FF` (08 Normal, 18 Extended);
//! - CAM_VersionInq `81 09 00 02 FF` → `90 50 GG GG HH HH JJ JJ KK FF`
//!   (HHHH, the model: 051F BRC-AM7, 051E ILME-FR7).
//!
//! The heads are talked to from one socket, bound to port 52381 too: the
//! FR7 answers to that port of the sender whatever port it was sent from,
//! and from a port of its own; others answer from 52381 to the port it was
//! sent from. Either way the replies are handed to each head by the address
//! of the camera ([`Hub`]). Port 52381 taken here: another port, said.
//!
//! Positions are 20-bit two's complement numbers. The BRC-AM7 counts
//! thousandths of a degree (2AB98 = 175°, F8AD0 = −30°); the FR7 counts
//! 235.9 a degree (09CA7 = 170°, 0B3B0 = 195°, FE45B = −30°).

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, ToSocketAddrs, UdpSocket};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

/// The port of VISCA over IP.
pub const PORT: u16 = 52381;
/// The longest zoom, optical (Clear Image Zoom left out).
pub const ZOOM_TELE: u16 = 0x4000;

pub const COMMAND: u16 = 0x0100;
pub const INQUIRY: u16 = 0x0110;
pub const REPLY: u16 = 0x0111;
pub const CONTROL: u16 = 0x0200;
pub const CONTROL_REPLY: u16 = 0x0201;

/// A message: its payload type, its sequence number, the VISCA packet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Message {
    pub kind: u16,
    pub seq: u32,
    pub payload: Vec<u8>,
}

/// The message as sent.
pub fn encode(kind: u16, seq: u32, payload: &[u8]) -> Vec<u8> {
    let mut b = Vec::with_capacity(8 + payload.len());
    b.extend_from_slice(&kind.to_be_bytes());
    b.extend_from_slice(&(payload.len() as u16).to_be_bytes());
    b.extend_from_slice(&seq.to_be_bytes());
    b.extend_from_slice(payload);
    b
}

/// A message received (none when it is not one).
pub fn decode(b: &[u8]) -> Option<Message> {
    if b.len() < 9 {
        return None;
    }
    let kind = u16::from_be_bytes([b[0], b[1]]);
    let len = u16::from_be_bytes([b[2], b[3]]) as usize;
    // 1 to 16 bytes as Sony says, but Pan-tiltDrive AbsolutePosition takes 17.
    if !(1..=24).contains(&len) || b.len() < 8 + len {
        return None;
    }
    Some(Message {
        kind,
        seq: u32::from_be_bytes([b[4], b[5], b[6], b[7]]),
        payload: b[8..8 + len].to_vec(),
    })
}

/// What the camera says to a command or an inquiry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reply {
    /// Taken, in this socket.
    Ack(u8),
    /// Done (a command), or answered (an inquiry: what follows `90 50`).
    Done(u8, Vec<u8>),
    /// Refused: the socket, the error (01 length, 02 syntax, 03 buffer
    /// full, 04 cancelled, 05 no socket, 41 not executable).
    Error(u8, u8),
}

/// A VISCA reply (`90 4z FF`, `90 5z … FF`, `90 6z ee FF`).
pub fn reply(p: &[u8]) -> Option<Reply> {
    if p.len() < 3 || p[0] & 0xF0 != 0x90 || p[p.len() - 1] != 0xFF {
        return None;
    }
    let socket = p[1] & 0x0F;
    match p[1] & 0xF0 {
        0x40 => Some(Reply::Ack(socket)),
        0x50 => Some(Reply::Done(socket, p[2..p.len() - 1].to_vec())),
        0x60 if p.len() >= 4 => Some(Reply::Error(socket, p[2])),
        _ => None,
    }
}

/// `n` in `count` nibbles (`0x 0x …`), the high one first.
pub fn nibbles(n: u32, count: usize) -> Vec<u8> {
    (0..count)
        .rev()
        .map(|i| ((n >> (4 * i)) & 0x0F) as u8)
        .collect()
}

/// The number in nibbles (the low four bits of each byte).
pub fn from_nibbles(b: &[u8]) -> u32 {
    b.iter().fold(0, |a, x| a << 4 | u32::from(x & 0x0F))
}

/// A 20-bit two's complement number.
pub fn signed20(n: u32) -> i32 {
    ((n << 12) as i32) >> 12
}

/// The heads driven.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Model {
    /// As the camera says (CAM_VersionInq).
    #[default]
    Auto,
    /// Sony BRC-AM7.
    Am7,
    /// Sony ILME-FR7.
    Fr7,
    /// A camera on a head or a crane not driven here.
    Other,
    /// A fixed camera.
    Fixed,
}

/// Where a head can look, degrees.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Limits {
    pub pan: (f64, f64),
    pub tilt: (f64, f64),
}

impl Model {
    /// The model of a CAM_VersionInq's model code.
    pub fn of_code(code: u16) -> Option<Self> {
        match code {
            0x051F => Some(Self::Am7),
            0x051E => Some(Self::Fr7),
            _ => None,
        }
    }

    /// Steps of a position a degree.
    pub fn per_degree(self) -> f64 {
        match self {
            Self::Fr7 => 235.9,
            _ => 1000.0,
        }
    }

    /// Degrees in the head's steps (20 bits), toward 0 as Sony's tables
    /// count them (FR7: 195° = 0B3B0, 15° = 00DD2).
    pub fn steps(self, deg: f64) -> u32 {
        let v = deg * self.per_degree();
        ((v + v.signum() * 1e-6).trunc() as i32 as u32) & 0xF_FFFF
    }

    /// The head's steps in degrees.
    pub fn degrees(self, steps: u32) -> f64 {
        f64::from(signed20(steps)) / self.per_degree()
    }

    /// Where it can look, standing or hung from the ceiling (told by where
    /// it looks now: below −30° it hangs, above the ceiling's highest it
    /// stands, between both are allowed). Never past straight up or down.
    pub fn limits(self, tilt_now: f64) -> Limits {
        // Standing: −30° to 210° (AM7) or 195° (FR7); hung: −210° to 30° (AM7) or 15° (FR7).
        let (pan, hung_top) = match self {
            Self::Fr7 => (170.0, 15.0),
            _ => (175.0, 30.0),
        };
        let tilt = if tilt_now < -30.0 {
            (-90.0, hung_top)
        } else if tilt_now > hung_top {
            (-30.0, 90.0)
        } else {
            (-30.0, hung_top)
        };
        Limits {
            pan: (-pan, pan),
            tilt,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Auto => "VISCA",
            Self::Am7 => "BRC-AM7",
            Self::Fr7 => "ILME-FR7",
            Self::Other => "Other",
            Self::Fixed => "Fixed",
        }
    }

    /// A head driven over VISCA (the others are not).
    pub fn drivable(self) -> bool {
        matches!(self, Self::Auto | Self::Am7 | Self::Fr7)
    }
}

/// Where a head looks: degrees, and its zoom (0 wide to `ZOOM_TELE`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Ptz {
    pub pan: f64,
    pub tilt: f64,
    pub zoom: u16,
}

/// Why a head could not be driven.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    /// No answer.
    Silent,
    /// The command refused (the VISCA error).
    Refused(u8),
    /// Another head than the ones known.
    Unknown(u16),
    /// Not a head driven over VISCA (its type).
    NotDriven,
    /// The message refused by the camera's VISCA over IP (`0F 01`: its
    /// sequence number, again after a RESET; `0F 02`: its length).
    Control(u8),
    Io(String),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Silent => write!(f, "no answer"),
            Self::Refused(e) => write!(f, "refused (error {e:02X})"),
            Self::Unknown(m) => write!(f, "unknown model {m:04X}"),
            Self::NotDriven => write!(f, "not driven over VISCA"),
            Self::Control(1) => write!(f, "sequence number refused"),
            Self::Control(2) => write!(f, "message length refused"),
            Self::Control(e) => write!(f, "message refused (0F {e:02X})"),
            Self::Io(e) => write!(f, "{e}"),
        }
    }
}

/// How long an answer is waited for, and how often a message is sent again.
const WAIT: Duration = Duration::from_millis(250);
const TRIES: usize = 3;
/// CAM_VersionInq.
const VERSION: [u8; 5] = [0x81, 0x09, 0x00, 0x02, 0xFF];

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

/// Where the replies of a head go: the camera's address.
struct Mailbox {
    id: u64,
    to: SocketAddr,
    tx: Sender<Message>,
}

/// The socket the heads are talked to from, shared: the replies handed to
/// each head by the camera's address (its port when several heads share an
/// address, any port else).
pub struct Hub {
    sock: UdpSocket,
    port: u16,
    /// The port asked was taken: why.
    taken: Option<String>,
    boxes: Mutex<Vec<Mailbox>>,
    next: AtomicU64,
}

impl Hub {
    /// Bound to `port` of this machine (0: any), else to any port (said
    /// by [`Hub::note`]); its replies read by a thread while it lasts.
    pub fn open(port: u16, v6: bool) -> Result<Arc<Self>, Error> {
        let any = if v6 {
            IpAddr::V6(Ipv6Addr::UNSPECIFIED)
        } else {
            IpAddr::V4(Ipv4Addr::UNSPECIFIED)
        };
        let io = |e: std::io::Error| Error::Io(e.to_string());
        let (sock, taken) = match UdpSocket::bind((any, port)) {
            Ok(s) => (s, None),
            Err(e) if port != 0 => (UdpSocket::bind((any, 0)).map_err(io)?, Some(e.to_string())),
            Err(e) => return Err(io(e)),
        };
        let bound = sock.local_addr().map_err(io)?.port();
        let taken = taken.map(|e| {
            tracing::warn!("VISCA: port {port} taken ({e}), sending from port {bound}");
            format!("port {port} taken, sent from {bound}")
        });
        sock.set_read_timeout(Some(Duration::from_millis(200)))
            .map_err(io)?;
        let read = sock.try_clone().map_err(io)?;
        let hub = Arc::new(Self {
            sock,
            port: bound,
            taken,
            boxes: Mutex::new(Vec::new()),
            next: AtomicU64::new(0),
        });
        let weak = Arc::downgrade(&hub);
        std::thread::Builder::new()
            .name("visca".into())
            .spawn(move || Self::read(read, weak))
            .map_err(io)?;
        Ok(hub)
    }

    /// The port its messages are sent from.
    pub fn port(&self) -> u16 {
        self.port
    }

    /// The port asked was taken (sent from another one).
    pub fn note(&self) -> Option<&str> {
        self.taken.as_deref()
    }

    fn read(sock: UdpSocket, hub: Weak<Self>) {
        let mut b = [0u8; 64];
        loop {
            let got = sock.recv_from(&mut b);
            let Some(hub) = hub.upgrade() else { return };
            let Ok((n, from)) = got else { continue };
            let Some(m) = decode(&b[..n]) else { continue };
            let boxes = lock(&hub.boxes);
            // The head at that port; else at that address, whatever its port.
            let exact = boxes.iter().any(|x| x.to == from);
            for x in boxes.iter().filter(|x| {
                if exact {
                    x.to == from
                } else {
                    x.to.ip() == from.ip()
                }
            }) {
                let _ = x.tx.send(m.clone());
            }
        }
    }

    fn join(&self, to: SocketAddr) -> (u64, Receiver<Message>) {
        let (tx, rx) = mpsc::channel();
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        lock(&self.boxes).push(Mailbox { id, to, tx });
        (id, rx)
    }

    fn leave(&self, id: u64) {
        lock(&self.boxes).retain(|x| x.id != id);
    }
}

/// The hub of this machine, on port 52381 (one for IPv4, one for IPv6).
pub fn hub(v6: bool) -> Result<Arc<Hub>, Error> {
    static HUBS: Mutex<[Option<Arc<Hub>>; 2]> = Mutex::new([None, None]);
    let mut hubs = lock(&HUBS);
    let slot = &mut hubs[usize::from(v6)];
    if let Some(h) = slot {
        return Ok(h.clone());
    }
    let h = Hub::open(PORT, v6)?;
    tracing::info!(port = h.port(), "VISCA over IP: heads talked to");
    *slot = Some(h.clone());
    Ok(h)
}

/// A head driven over VISCA over IP.
pub struct Client {
    hub: Arc<Hub>,
    to: SocketAddr,
    id: u64,
    rx: Receiver<Message>,
    seq: u32,
    pub model: Model,
    /// Its speed for the moves (01 to 18).
    pub speed: u8,
    /// Its inquiries go unanswered (its commands taken): where it looks is
    /// not known.
    pub mute: bool,
    /// Commands sent, not done yet (their sequence numbers).
    pending: Vec<u32>,
    /// A command refused meanwhile.
    refused: Option<u8>,
}

impl Drop for Client {
    fn drop(&mut self) {
        self.hub.leave(self.id);
    }
}

impl Client {
    /// Talks to the head at `addr` (the sequence numbers reset), and finds
    /// its model (`model`: as set, or as it says) and its speed step.
    pub fn connect(addr: &str, port: u16, model: Model) -> Result<Self, Error> {
        Self::open(addr, port, model, true)
    }

    /// As [`Client::connect`]; `strict` false: a head of another model
    /// code taken too (its positions read as a BRC-AM7's), and one whose
    /// inquiries go unanswered ([`Client::mute`]).
    pub fn open(addr: &str, port: u16, model: Model, strict: bool) -> Result<Self, Error> {
        let to = Self::address(addr, port)?;
        Self::open_on(&hub(to.is_ipv6())?, addr, port, model, strict)
    }

    fn address(addr: &str, port: u16) -> Result<SocketAddr, Error> {
        (addr, port)
            .to_socket_addrs()
            .map_err(|e| Error::Io(e.to_string()))?
            .next()
            .ok_or_else(|| Error::Io(format!("{addr}: no address")))
    }

    /// As [`Client::open`], from `hub`.
    pub fn open_on(
        hub: &Arc<Hub>,
        addr: &str,
        port: u16,
        model: Model,
        strict: bool,
    ) -> Result<Self, Error> {
        if !model.drivable() {
            return Err(Error::NotDriven);
        }
        let to = Self::address(addr, port)?;
        let (id, rx) = hub.join(to);
        let mut c = Self {
            hub: hub.clone(),
            to,
            id,
            rx,
            seq: 0,
            model,
            speed: 0x10,
            mute: false,
            pending: Vec::new(),
            refused: None,
        };
        c.reset()?;
        let v = match c.inquire(&VERSION) {
            Ok(v) => v,
            // Answers RESET, not the inquiries: driven blind.
            Err(Error::Silent) if !strict => {
                c.mute = true;
                return Ok(c);
            }
            Err(e) => return Err(e),
        };
        let code = v.get(2..4).map_or(0, |b| u16::from_be_bytes([b[0], b[1]]));
        if c.model == Model::Auto {
            match Model::of_code(code) {
                Some(m) => c.model = m,
                None if strict => return Err(Error::Unknown(code)),
                None => {}
            }
        }
        // About 10°/s: 10 of 24 in Normal steps, 18 of the finer Extended ones.
        c.speed = match c.inquire(&[0x81, 0x09, 0x06, 0x45, 0xFF]) {
            Ok(v) if v.first() == Some(&0x18) => 0x18,
            _ => 0x10,
        };
        Ok(c)
    }

    /// What is not as it should be (the port it is sent from).
    pub fn note(&self) -> Option<&str> {
        self.hub.note()
    }

    /// Answers (RESET answered): still there.
    pub fn ping(&mut self) -> Result<(), Error> {
        self.reset()
    }

    fn send(&self, kind: u16, seq: u32, payload: &[u8]) -> Result<(), Error> {
        self.hub
            .sock
            .send_to(&encode(kind, seq, payload), self.to)
            .map(|_| ())
            .map_err(|e| Error::Io(e.to_string()))
    }

    /// The next message (none after a short while); the completions of
    /// earlier commands taken on the way.
    fn recv(&mut self) -> Option<Message> {
        let m = self.rx.recv_timeout(Duration::from_millis(50)).ok()?;
        if m.kind == REPLY && self.pending.contains(&m.seq) {
            match reply(&m.payload) {
                Some(Reply::Done(..)) => self.pending.retain(|s| *s != m.seq),
                Some(Reply::Error(_, e)) => {
                    self.pending.retain(|s| *s != m.seq);
                    self.refused = Some(e);
                }
                _ => {}
            }
        }
        Some(m)
    }

    /// Sets the sequence numbers back: RESET (`01`, sequence number 0)
    /// answered, the next message is numbered 1 (the FR7 refuses 0 then).
    fn reset(&mut self) -> Result<(), Error> {
        // What came before (for another head at that address too): left.
        while self.rx.try_recv().is_ok() {}
        self.pending.clear();
        for _ in 0..TRIES {
            self.send(CONTROL, 0, &[0x01])?;
            let until = Instant::now() + WAIT;
            while Instant::now() < until {
                if let Some(m) = self.recv() {
                    if m.kind == CONTROL_REPLY && m.payload == [0x01] {
                        self.seq = 1;
                        return Ok(());
                    }
                }
            }
        }
        Err(Error::Silent)
    }

    fn next_seq(&mut self) -> u32 {
        let s = self.seq;
        self.seq = self.seq.wrapping_add(1);
        s
    }

    /// A message sent until answered as `done` says (`Some`: the result),
    /// each time with the next sequence number (one seen already is refused
    /// by the FR7), the answer to any of them taken. Its sequence number
    /// refused (`0F 01`: the camera counts otherwise, e.g. another
    /// controller drives it too): RESET, sent again.
    fn exchange<T>(
        &mut self,
        kind: u16,
        payload: &[u8],
        done: impl Fn(&mut Self, u32, &Message) -> Option<Result<T, Error>>,
    ) -> Result<T, Error> {
        let mut sent: Vec<u32> = Vec::new();
        let mut synced = false;
        let mut tries = 0;
        'send: while tries < TRIES {
            tries += 1;
            let seq = self.next_seq();
            sent.push(seq);
            self.send(kind, seq, payload)?;
            let until = Instant::now() + WAIT;
            while Instant::now() < until {
                let Some(m) = self.recv() else { continue };
                if !sent.contains(&m.seq) {
                    continue;
                }
                if m.kind == CONTROL && m.payload.len() == 2 && m.payload[0] == 0x0F {
                    if m.payload[1] == 0x01 && !synced {
                        synced = true;
                        self.reset()?;
                        sent.clear();
                        tries = 0;
                        continue 'send;
                    }
                    return Err(Error::Control(m.payload[1]));
                }
                if let Some(r) = done(self, m.seq, &m) {
                    return r;
                }
            }
        }
        Err(Error::Silent)
    }

    /// An inquiry's answer (what follows `90 50`).
    pub fn inquire(&mut self, payload: &[u8]) -> Result<Vec<u8>, Error> {
        self.exchange(INQUIRY, payload, |_, _, m| {
            match (m.kind, reply(&m.payload)) {
                (REPLY, Some(Reply::Done(_, data))) => Some(Ok(data)),
                (REPLY, Some(Reply::Error(_, e))) => Some(Err(Error::Refused(e))),
                _ => None,
            }
        })
    }

    /// A command sent and taken (its completion comes later: a refusal
    /// then is told by the next `position`).
    pub fn command(&mut self, payload: &[u8]) -> Result<(), Error> {
        self.refused = None;
        self.exchange(COMMAND, payload, |c, seq, m| {
            match (m.kind, reply(&m.payload)) {
                (REPLY, Some(Reply::Ack(_))) => {
                    c.pending.push(seq);
                    Some(Ok(()))
                }
                // Done before its ACK came (or that was lost).
                (REPLY, Some(Reply::Done(..))) => Some(Ok(())),
                (REPLY, Some(Reply::Error(_, e))) => Some(Err(Error::Refused(e))),
                _ => None,
            }
        })
    }

    /// Where it looks now (a command refused meanwhile: that error).
    pub fn position(&mut self) -> Result<Ptz, Error> {
        let pt = self.inquire(&[0x81, 0x09, 0x06, 0x12, 0xFF])?;
        let z = self.inquire(&[0x81, 0x09, 0x04, 0x47, 0xFF])?;
        if let Some(e) = self.refused.take() {
            return Err(Error::Refused(e));
        }
        if pt.len() < 10 || z.len() < 4 {
            return Err(Error::Refused(0x02));
        }
        Ok(Ptz {
            pan: self.model.degrees(from_nibbles(&pt[0..5])),
            tilt: self.model.degrees(from_nibbles(&pt[5..10])),
            zoom: from_nibbles(&z[0..4]) as u16,
        })
    }

    /// Turns to (pan, tilt), degrees, at its speed.
    pub fn go(&mut self, pan: f64, tilt: f64) -> Result<(), Error> {
        self.command(&pan_tilt(self.model, self.speed, pan, tilt))
    }

    /// Zooms to `z` (0 to `ZOOM_TELE`).
    pub fn zoom(&mut self, z: u16) -> Result<(), Error> {
        self.command(&zoom_direct(z))
    }
}

/// Pan-tiltDrive Home.
pub const HOME: [u8; 5] = [0x81, 0x01, 0x06, 0x04, 0xFF];

/// Pan-tiltDrive at a speed: pan −1 (left) to 1 (right), tilt −1 (down)
/// to 1 (up), the speeds 01 to 18 (pan) and 17 (tilt), as far as asked.
pub fn pan_tilt_drive(pan: f64, tilt: f64) -> Vec<u8> {
    let speed =
        |v: f64, most: u8| ((v.abs().min(1.0) * f64::from(most)).round() as u8).clamp(1, most);
    let (pan, tilt) = (
        if pan.is_finite() { pan } else { 0.0 },
        if tilt.is_finite() { tilt } else { 0.0 },
    );
    let x = if pan.abs() < 0.02 {
        0x03
    } else if pan < 0.0 {
        0x01
    } else {
        0x02
    };
    let y = if tilt.abs() < 0.02 {
        0x03
    } else if tilt > 0.0 {
        0x01
    } else {
        0x02
    };
    vec![
        0x81,
        0x01,
        0x06,
        0x01,
        speed(pan, 0x18),
        speed(tilt, 0x17),
        x,
        y,
        0xFF,
    ]
}

/// CAM_Zoom Tele or Wide (Variable) at a speed, −1 (wide) to 1 (tele); Stop at 0.
pub fn zoom_variable(speed: f64) -> Vec<u8> {
    let speed = if speed.is_finite() { speed } else { 0.0 };
    if speed.abs() < 0.02 {
        return vec![0x81, 0x01, 0x04, 0x07, 0x00, 0xFF];
    }
    let p = ((speed.abs().min(1.0) * 7.0).round() as u8).min(7);
    vec![
        0x81,
        0x01,
        0x04,
        0x07,
        if speed > 0.0 { 0x20 } else { 0x30 } | p,
        0xFF,
    ]
}

/// Pan-tiltDrive AbsolutePosition.
pub fn pan_tilt(model: Model, speed: u8, pan: f64, tilt: f64) -> Vec<u8> {
    let mut p = vec![0x81, 0x01, 0x06, 0x02, speed, speed];
    p.extend(nibbles(model.steps(pan), 5));
    p.extend(nibbles(model.steps(tilt), 5));
    p.push(0xFF);
    p
}

/// CAM_Zoom Direct.
pub fn zoom_direct(z: u16) -> Vec<u8> {
    let mut p = vec![0x81, 0x01, 0x04, 0x47];
    p.extend(nibbles(u32::from(z.min(ZOOM_TELE)), 4));
    p.push(0xFF);
    p
}

/// A head that answers like a Sony one, on this machine (the tests, the
/// sweep tried without a camera).
#[cfg(test)]
pub mod fake {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex};

    /// What the head is doing.
    #[derive(Debug, Clone)]
    pub struct Head {
        pub model: Model,
        /// Degrees, and the zoom.
        pub pan: f64,
        pub tilt: f64,
        pub zoom: f64,
        /// Degrees a second; zoom steps a second.
        pub speed: f64,
        pub zoom_speed: f64,
        /// Where it goes, and the command to complete there.
        target: Option<(f64, f64, u32)>,
        zoom_target: Option<(f64, u32)>,
        /// Refuses the commands (error 41: not executable).
        pub refuse: bool,
        /// Answers nothing.
        pub deaf: bool,
        /// Answers RESET and the commands, not the inquiries.
        pub mute_inquiries: bool,
        /// Answers from another port, to this port of the sender (as the
        /// FR7 does); none: from its port, to the sender's.
        pub answer_to: Option<u16>,
        /// The last sequence number taken (0 after RESET): one not above
        /// refused (`0F 01`), as the FR7 does; none: all taken.
        pub last_seq: Option<u32>,
        pub strict_seq: bool,
        /// Refuses every message for its length (`0F 02`).
        pub length_error: bool,
        /// RESETs received.
        pub resets: usize,
        /// Moves received.
        pub moves: Vec<(f64, f64)>,
        pub zooms: Vec<u16>,
        /// Drives at a speed, zooms at a speed, home: as received.
        pub drives: Vec<Vec<u8>>,
    }

    pub struct Fake {
        pub addr: SocketAddr,
        /// Where it answers from, answering to `answer_to`.
        pub out: SocketAddr,
        pub head: Arc<Mutex<Head>>,
        stop: Arc<AtomicBool>,
    }

    impl Drop for Fake {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::Relaxed);
        }
    }

    pub fn lock(h: &Mutex<Head>) -> std::sync::MutexGuard<'_, Head> {
        h.lock().unwrap_or_else(|p| p.into_inner())
    }

    impl Fake {
        pub fn start(model: Model, pan: f64, tilt: f64, zoom: f64) -> Self {
            Self::start_on("127.0.0.1", model, pan, tilt, zoom)
        }

        /// At `ip` (one of 127.0.0.0/8: told apart from the others there).
        pub fn start_on(ip: &str, model: Model, pan: f64, tilt: f64, zoom: f64) -> Self {
            let sock = UdpSocket::bind((ip, 0)).unwrap();
            sock.set_read_timeout(Some(Duration::from_millis(5)))
                .unwrap();
            let addr = sock.local_addr().unwrap();
            let out_sock = UdpSocket::bind((ip, 0)).unwrap();
            let out = out_sock.local_addr().unwrap();
            let head = Arc::new(Mutex::new(Head {
                model,
                pan,
                tilt,
                zoom,
                speed: 400.0,
                zoom_speed: 80000.0,
                target: None,
                zoom_target: None,
                refuse: false,
                deaf: false,
                mute_inquiries: false,
                answer_to: None,
                last_seq: None,
                strict_seq: false,
                length_error: false,
                resets: 0,
                moves: Vec::new(),
                zooms: Vec::new(),
                drives: Vec::new(),
            }));
            let stop = Arc::new(AtomicBool::new(false));
            let (h, s) = (head.clone(), stop.clone());
            std::thread::spawn(move || serve(sock, out_sock, h, s));
            Self {
                addr,
                out,
                head,
                stop,
            }
        }

        pub fn head(&self) -> std::sync::MutexGuard<'_, Head> {
            lock(&self.head)
        }
    }

    fn toward(now: f64, to: f64, step: f64) -> f64 {
        if (to - now).abs() <= step {
            to
        } else {
            now + step * (to - now).signum()
        }
    }

    fn serve(sock: UdpSocket, out: UdpSocket, head: Arc<Mutex<Head>>, stop: Arc<AtomicBool>) {
        let mut peer: Option<(SocketAddr, bool)> = None;
        let mut last = Instant::now();
        let mut b = [0u8; 64];
        while !stop.load(Ordering::Relaxed) {
            let got = sock.recv_from(&mut b).ok();
            let dt = last.elapsed().as_secs_f64();
            last = Instant::now();
            let mut h = lock(&head);
            // Moving.
            let mut done = Vec::new();
            if let Some((p, t, seq)) = h.target {
                let step = h.speed * dt;
                h.pan = toward(h.pan, p, step);
                h.tilt = toward(h.tilt, t, step);
                if h.pan == p && h.tilt == t {
                    h.target = None;
                    done.push(seq);
                }
            }
            if let Some((z, seq)) = h.zoom_target {
                let step = h.zoom_speed * dt;
                h.zoom = toward(h.zoom, z, step);
                if h.zoom == z {
                    h.zoom_target = None;
                    done.push(seq);
                }
            }
            if let Some((to, other)) = peer {
                for seq in done {
                    let _ = if other { &out } else { &sock }
                        .send_to(&encode(REPLY, seq, &[0x90, 0x51, 0xFF]), to);
                }
            }
            let Some((n, from)) = got else { continue };
            if h.deaf {
                continue;
            }
            let Some(m) = decode(&b[..n]) else { continue };
            let (tx, to) = match h.answer_to {
                Some(port) => (&out, SocketAddr::new(from.ip(), port)),
                None => (&sock, from),
            };
            peer = Some((to, h.answer_to.is_some()));
            let p = m.payload.as_slice();
            let answer = |r: &[u8]| {
                let _ = tx.send_to(&encode(REPLY, m.seq, r), to);
            };
            let control = |r: &[u8]| {
                let _ = tx.send_to(&encode(CONTROL, m.seq, r), to);
            };
            if m.kind == INQUIRY || m.kind == COMMAND {
                if h.length_error {
                    control(&[0x0F, 0x02]);
                    continue;
                }
                if h.strict_seq {
                    if h.last_seq.is_some_and(|l| m.seq <= l) {
                        control(&[0x0F, 0x01]);
                        continue;
                    }
                    h.last_seq = Some(m.seq);
                }
            }
            match m.kind {
                CONTROL if p == [0x01] => {
                    h.resets += 1;
                    h.last_seq = Some(0);
                    let _ = tx.send_to(&encode(CONTROL_REPLY, m.seq, &[0x01]), to);
                }
                INQUIRY if h.mute_inquiries => {}
                INQUIRY => match p {
                    [0x81, 0x09, 0x00, 0x02, 0xFF] => {
                        let code: u16 = if h.model == Model::Fr7 {
                            0x051E
                        } else {
                            0x051F
                        };
                        let c = code.to_be_bytes();
                        answer(&[0x90, 0x50, 0x00, 0x01, c[0], c[1], 0x01, 0x00, 0x02, 0xFF]);
                    }
                    [0x81, 0x09, 0x06, 0x12, 0xFF] => {
                        let mut r = vec![0x90, 0x50];
                        r.extend(nibbles(h.model.steps(h.pan), 5));
                        r.extend(nibbles(h.model.steps(h.tilt), 5));
                        r.push(0xFF);
                        answer(&r);
                    }
                    [0x81, 0x09, 0x04, 0x47, 0xFF] => {
                        let mut r = vec![0x90, 0x50];
                        r.extend(nibbles(h.zoom.round() as u32, 4));
                        r.push(0xFF);
                        answer(&r);
                    }
                    [0x81, 0x09, 0x06, 0x45, 0xFF] => answer(&[0x90, 0x50, 0x08, 0xFF]),
                    _ => answer(&[0x90, 0x60, 0x02, 0xFF]),
                },
                COMMAND if h.refuse => answer(&[0x90, 0x61, 0x41, 0xFF]),
                COMMAND => match p {
                    [0x81, 0x01, 0x06, 0x02, _, _, rest @ ..] if rest.len() == 11 => {
                        let (pan, tilt) = (
                            h.model.degrees(from_nibbles(&rest[0..5])),
                            h.model.degrees(from_nibbles(&rest[5..10])),
                        );
                        h.moves.push((pan, tilt));
                        h.target = Some((pan, tilt, m.seq));
                        answer(&[0x90, 0x41, 0xFF]);
                    }
                    [0x81, 0x01, 0x04, 0x47, rest @ ..] if rest.len() == 5 => {
                        let z = from_nibbles(&rest[0..4]);
                        h.zooms.push(z as u16);
                        h.zoom_target = Some((f64::from(z), m.seq));
                        answer(&[0x90, 0x42, 0xFF]);
                    }
                    [0x81, 0x01, 0x06, 0x01, ..]
                    | [0x81, 0x01, 0x04, 0x07, ..]
                    | [0x81, 0x01, 0x06, 0x04, 0xFF] => {
                        h.drives.push(p.to_vec());
                        answer(&[0x90, 0x41, 0xFF]);
                        answer(&[0x90, 0x51, 0xFF]);
                    }
                    _ => answer(&[0x90, 0x60, 0x02, 0xFF]),
                },
                _ => {}
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_message_has_its_header() {
        let b = encode(
            COMMAND,
            0x0102_0304,
            &[0x81, 0x01, 0x04, 0x47, 0x00, 0x00, 0x00, 0x00, 0xFF],
        );
        assert_eq!(&b[..8], &[0x01, 0x00, 0x00, 0x09, 0x01, 0x02, 0x03, 0x04]);
        let m = decode(&b).unwrap();
        assert_eq!((m.kind, m.seq, m.payload.len()), (COMMAND, 0x0102_0304, 9));
        // The control message RESET.
        assert_eq!(
            encode(CONTROL, 0, &[0x01]),
            vec![0x02, 0x00, 0x00, 0x01, 0, 0, 0, 0, 0x01]
        );
        // Too short, a length it does not have, more than 16 bytes.
        assert!(decode(&[0x01, 0x11, 0x00, 0x03, 0, 0, 0, 1, 0x90]).is_none());
        assert!(decode(&[0x01, 0x11, 0x00, 0x00, 0, 0, 0, 1, 0x90]).is_none());
        assert!(decode(&[0x01, 0x11, 0x00, 0x19, 0, 0, 0, 1, 0x90]).is_none());
        // Pan-tiltDrive AbsolutePosition: 17 bytes.
        let abs = pan_tilt(Model::Am7, 0x10, 1.0, 2.0);
        assert_eq!(abs.len(), 17);
        assert_eq!(
            decode(&encode(COMMAND, 7, &abs)).map(|m| m.payload),
            Some(abs)
        );
    }

    #[test]
    fn replies_are_told_apart() {
        assert_eq!(reply(&[0x90, 0x41, 0xFF]), Some(Reply::Ack(1)));
        assert_eq!(reply(&[0x90, 0x52, 0xFF]), Some(Reply::Done(2, vec![])));
        assert_eq!(
            reply(&[0x90, 0x50, 0x01, 0x02, 0xFF]),
            Some(Reply::Done(0, vec![1, 2]))
        );
        assert_eq!(
            reply(&[0x90, 0x61, 0x41, 0xFF]),
            Some(Reply::Error(1, 0x41))
        );
        assert_eq!(
            reply(&[0x90, 0x60, 0x02, 0xFF]),
            Some(Reply::Error(0, 0x02))
        );
        assert_eq!(reply(&[0x90, 0x41]), None);
        assert_eq!(reply(&[0x81, 0x41, 0xFF]), None);
    }

    #[test]
    fn degrees_are_the_steps_of_each_model() {
        // The tables of Sony's command lists.
        let am7 = Model::Am7;
        assert_eq!(am7.steps(175.0), 0x2AB98);
        assert_eq!(am7.steps(-175.0), 0xD5468);
        assert_eq!(am7.steps(210.0), 0x33450);
        assert_eq!(am7.steps(-30.0), 0xF8AD0);
        assert_eq!(am7.degrees(0xF8AD0), -30.0);
        let fr7 = Model::Fr7;
        assert_eq!(fr7.steps(170.0), 0x09CA7);
        assert_eq!(fr7.steps(-170.0), 0xF6359);
        assert_eq!(fr7.steps(195.0), 0x0B3B0);
        assert_eq!(fr7.steps(-30.0), 0xFE45B);
        assert_eq!(fr7.steps(15.0), 0x00DD2);
        assert_eq!(fr7.steps(-210.0), 0xF3E7D);
        for m in [am7, fr7] {
            for d in [-123.456, -0.5, 0.0, 12.25, 89.9] {
                assert!(
                    (m.degrees(m.steps(d)) - d).abs() < 1.0 / m.per_degree(),
                    "{m:?} {d}"
                );
            }
        }
        assert_eq!(Model::of_code(0x051F), Some(Model::Am7));
        assert_eq!(Model::of_code(0x051E), Some(Model::Fr7));
        assert_eq!(Model::of_code(0x0617), None);
    }

    #[test]
    fn the_commands_are_written_as_sony_says() {
        assert_eq!(
            pan_tilt(Model::Am7, 0x10, -30.0, 30.0),
            vec![
                0x81, 0x01, 0x06, 0x02, 0x10, 0x10, 0x0F, 0x08, 0x0A, 0x0D, 0x00, 0x00, 0x07, 0x05,
                0x03, 0x00, 0xFF
            ]
        );
        assert_eq!(
            zoom_direct(0x4000),
            vec![0x81, 0x01, 0x04, 0x47, 0x04, 0x00, 0x00, 0x00, 0xFF]
        );
        // Clear Image Zoom left out.
        assert_eq!(zoom_direct(0x6000), zoom_direct(0x4000));
        assert_eq!(from_nibbles(&[0x0F, 0x08, 0x0A, 0x0D, 0x00]), 0xF8AD0);
        assert_eq!(signed20(0xF8AD0), -30000);
    }

    #[test]
    fn the_limits_follow_how_it_stands() {
        assert_eq!(
            Model::Am7.limits(0.0),
            Limits {
                pan: (-175.0, 175.0),
                tilt: (-30.0, 30.0)
            }
        );
        assert_eq!(Model::Am7.limits(45.0).tilt, (-30.0, 90.0));
        assert_eq!(
            Model::Fr7.limits(-60.0),
            Limits {
                pan: (-170.0, 170.0),
                tilt: (-90.0, 15.0)
            }
        );
    }

    #[test]
    fn a_head_is_driven_and_read() {
        let f = fake::Fake::start(Model::Fr7, 10.0, -5.0, 0.0);
        let mut c = Client::connect("127.0.0.1", f.addr.port(), Model::Auto).unwrap();
        // Told by the head.
        assert_eq!(c.model, Model::Fr7);
        assert_eq!(c.speed, 0x10);
        let p = c.position().unwrap();
        assert!((p.pan - 10.0).abs() < 0.01 && (p.tilt + 5.0).abs() < 0.01 && p.zoom == 0);
        c.go(-20.0, 12.5).unwrap();
        c.zoom(0x2000).unwrap();
        let until = Instant::now() + Duration::from_secs(3);
        let mut p = c.position().unwrap();
        while (p.pan + 20.0).abs() > 0.01 || p.zoom != 0x2000 {
            assert!(Instant::now() < until, "{p:?}");
            p = c.position().unwrap();
        }
        assert!((p.tilt - 12.5).abs() < 0.01);
        assert_eq!(
            f.head().moves,
            vec![(
                c.model.degrees(c.model.steps(-20.0)),
                c.model.degrees(c.model.steps(12.5))
            )]
        );
        // Its completions taken on the way.
        std::thread::sleep(Duration::from_millis(30));
        let _ = c.position().unwrap();
        assert!(c.pending.is_empty());
        // Refused.
        f.head().refuse = true;
        assert_eq!(c.go(0.0, 0.0), Err(Error::Refused(0x41)));
        // Silent.
        f.head().deaf = true;
        assert_eq!(c.position(), Err(Error::Silent));
    }

    /// Answers as the FR7: from a port of its own, to port `hub.port()`.
    fn fr7_like(ip: &str, hub: &Hub) -> fake::Fake {
        let f = fake::Fake::start_on(ip, Model::Fr7, 0.0, 0.0, 0.0);
        f.head().answer_to = Some(hub.port());
        f.head().strict_seq = true;
        f
    }

    fn settled(c: &mut Client, pan: f64) -> Ptz {
        let until = Instant::now() + Duration::from_secs(3);
        loop {
            let p = c.position().unwrap();
            if (p.pan - pan).abs() < 0.01 {
                return p;
            }
            assert!(Instant::now() < until, "{p:?}");
        }
    }

    #[test]
    fn heads_answering_from_another_port_are_heard_with_the_others() {
        let hub = Hub::open(0, false).unwrap();
        assert_eq!(hub.note(), None);
        // As the FR7, two of them; and one answering from its port, to the sender's.
        let a = fr7_like("127.0.0.2", &hub);
        let b = fr7_like("127.0.0.3", &hub);
        let old = fake::Fake::start(Model::Am7, 0.0, 0.0, 0.0);
        assert_ne!(a.out.port(), a.addr.port());
        let mut ca = Client::open_on(&hub, "127.0.0.2", a.addr.port(), Model::Auto, true).unwrap();
        let mut cb = Client::open_on(&hub, "127.0.0.3", b.addr.port(), Model::Auto, true).unwrap();
        let mut co =
            Client::open_on(&hub, "127.0.0.1", old.addr.port(), Model::Auto, true).unwrap();
        assert_eq!(
            (ca.model, cb.model, co.model),
            (Model::Fr7, Model::Fr7, Model::Am7)
        );
        assert!(!ca.mute && !cb.mute && !co.mute);
        ca.go(-20.0, 5.0).unwrap();
        cb.go(30.0, -5.0).unwrap();
        co.go(45.0, 10.0).unwrap();
        assert!((settled(&mut ca, -20.0).tilt - 5.0).abs() < 0.01);
        assert!((settled(&mut cb, 30.0).tilt + 5.0).abs() < 0.01);
        assert!((settled(&mut co, 45.0).tilt - 10.0).abs() < 0.01);
        assert_eq!(
            (
                a.head().moves.len(),
                b.head().moves.len(),
                old.head().moves.len()
            ),
            (1, 1, 1)
        );
        // Gone: its replies no longer kept.
        drop(cb);
        assert_eq!(lock(&hub.boxes).len(), 2);
    }

    #[test]
    fn the_sequence_numbers_follow_the_camera() {
        let hub = Hub::open(0, false).unwrap();
        let f = fr7_like("127.0.0.4", &hub);
        // After RESET, 1 first: no sequence error.
        let mut c = Client::open_on(&hub, "127.0.0.4", f.addr.port(), Model::Auto, true).unwrap();
        assert_eq!((c.model, f.head().resets), (Model::Fr7, 1));
        // Numbered 0 after RESET, as before: refused, RESET, sent again.
        c.seq = 0;
        c.position().unwrap();
        assert_eq!(f.head().resets, 2);
        // Another controller drove it meanwhile (its count ahead): RESET, sent again.
        f.head().last_seq = Some(5000);
        c.go(12.0, 0.0).unwrap();
        assert_eq!(f.head().resets, 3);
        assert_eq!(f.head().moves.len(), 1);
        settled(&mut c, 12.0);
        // Refused again after RESET: said.
        f.head().strict_seq = false;
        f.head().length_error = true;
        assert_eq!(c.position(), Err(Error::Control(2)));
        assert_eq!(Error::Control(1).to_string(), "sequence number refused");
    }

    #[test]
    fn a_head_whose_inquiries_go_unanswered_is_driven_blind() {
        let hub = Hub::open(0, false).unwrap();
        let f = fr7_like("127.0.0.5", &hub);
        f.head().mute_inquiries = true;
        let mut c = Client::open_on(&hub, "127.0.0.5", f.addr.port(), Model::Auto, false).unwrap();
        assert!(c.mute);
        assert_eq!(c.model, Model::Auto);
        c.command(&pan_tilt_drive(1.0, 0.0)).unwrap();
        c.command(&HOME).unwrap();
        assert_eq!(
            f.head().drives,
            vec![pan_tilt_drive(1.0, 0.0), HOME.to_vec()]
        );
        c.ping().unwrap();
        // Where it looks is asked for by the sweep: not driven.
        assert!(matches!(
            Client::open_on(&hub, "127.0.0.5", f.addr.port(), Model::Auto, true),
            Err(Error::Silent)
        ));
        f.head().deaf = true;
        assert_eq!(c.ping(), Err(Error::Silent));
    }

    #[test]
    fn the_port_taken_another_is_used_and_said() {
        let held = UdpSocket::bind("0.0.0.0:0").unwrap();
        let port = held.local_addr().unwrap().port();
        let hub = Hub::open(port, false).unwrap();
        assert_ne!(hub.port(), port);
        assert_eq!(
            hub.note(),
            Some(format!("port {port} taken, sent from {}", hub.port()).as_str())
        );
        // Answered from its port, to the sender's: driven all the same.
        let f = fake::Fake::start(Model::Am7, 0.0, 0.0, 0.0);
        let c = Client::open_on(&hub, "127.0.0.1", f.addr.port(), Model::Auto, true).unwrap();
        assert_eq!(c.note(), hub.note());
    }

    #[test]
    fn a_head_that_does_not_answer_is_not_driven() {
        let f = fake::Fake::start(Model::Am7, 0.0, 0.0, 0.0);
        f.head().deaf = true;
        assert!(matches!(
            Client::connect("127.0.0.1", f.addr.port(), Model::Auto),
            Err(Error::Silent)
        ));
    }
}
