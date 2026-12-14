//! The web commands (CGI over HTTP) of the Sony cameras: their account
//! checked, and their head driven when VISCA over IP does not answer
//! (`crate::ptz`). The recent ones (BRC-AM7, ILME-FR7, the PTZ of the SRG
//! and BRC lines) ask for the account of their web page, in Digest (MD5,
//! or SHA-256), some older ones in Basic: both are answered, as the camera
//! asks.
//!
//! The commands (Sony's « CGI Command Manual » of the PTZ cameras):
//!
//! - `GET /command/inquiry.cgi?inq=system`: `ModelName=BRC-AM7&…` (the
//!   account checked);
//! - `GET /command/inquiry.cgi?inq=ptzf`: `AbsolutePTZF=<pan>,<tilt>,<zoom>,<focus>`
//!   (hexadecimal: the steps of VISCA);
//! - `GET /command/ptzf.cgi?Move=<direction>,<speed>`: the head turning
//!   until `Move=stop,motor` (up, down, left, right, up-left…; speed 1 to
//!   24), `Move=tele,<speed>`, `Move=wide,<speed>`, `Move=stop,zoom` (1 to 8);
//! - `GET /command/presetposition.cgi?HomePos=ptz-recall`: home.
//!
//! The firmwares do not all take the same driving commands: `Move` is
//! tried first, then `ContinuousPanTilt=<pan>,<tilt>` and
//! `ContinuousZoom=<zoom>` (signed speeds); the one the camera takes is
//! kept.

use std::time::Duration;

use md5::Md5;
use sha2::{Digest as _, Sha256};

/// The longest a command is waited for.
const TIMEOUT: Duration = Duration::from_secs(2);

/// What went wrong.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    /// Nothing answers at that address (the network, the port).
    Unreachable(String),
    /// The account refused (401, 403).
    Refused,
    /// Another answer (its status).
    Status(u16),
    /// None of the commands tried is taken.
    NotTaken,
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unreachable(e) => write!(f, "{e}"),
            Self::Refused => write!(f, "account refused"),
            Self::Status(s) => write!(f, "HTTP {s}"),
            Self::NotTaken => write!(f, "command not taken"),
        }
    }
}

/// A challenge of the camera: how to answer it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Challenge {
    Basic,
    Digest {
        realm: String,
        nonce: String,
        qop: Option<String>,
        opaque: Option<String>,
        sha256: bool,
    },
}

/// The challenge of a `WWW-Authenticate` header (Digest preferred).
pub fn challenge(headers: &[&str]) -> Option<Challenge> {
    let mut basic = false;
    for h in headers {
        let h = h.trim();
        let (scheme, rest) = h.split_once(' ').unwrap_or((h, ""));
        if scheme.eq_ignore_ascii_case("basic") {
            basic = true;
        }
        if !scheme.eq_ignore_ascii_case("digest") {
            continue;
        }
        let params = params(rest);
        let get = |k: &str| {
            params
                .iter()
                .find(|(n, _)| n.eq_ignore_ascii_case(k))
                .map(|(_, v)| v.clone())
        };
        let algorithm = get("algorithm").unwrap_or_default();
        // `auth` among the qop offered (`auth-int` is not answered).
        let qop = get("qop").map(|q| {
            q.split(',')
                .map(str::trim)
                .find(|x| x.eq_ignore_ascii_case("auth"))
                .unwrap_or("")
                .to_string()
        });
        return Some(Challenge::Digest {
            realm: get("realm").unwrap_or_default(),
            nonce: get("nonce")?,
            qop: qop.filter(|q| !q.is_empty()),
            opaque: get("opaque"),
            sha256: algorithm.to_ascii_uppercase().starts_with("SHA-256"),
        });
    }
    basic.then_some(Challenge::Basic)
}

/// `a="b", c=d` as pairs (the quotes taken off).
fn params(s: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut rest = s.trim();
    while !rest.is_empty() {
        let Some((name, after)) = rest.split_once('=') else {
            break;
        };
        let after = after.trim_start();
        let (value, next) = if let Some(q) = after.strip_prefix('"') {
            let end = q.find('"').unwrap_or(q.len());
            (q[..end].to_string(), q.get(end + 1..).unwrap_or(""))
        } else {
            let end = after.find(',').unwrap_or(after.len());
            (after[..end].trim().to_string(), &after[end..])
        };
        out.push((name.trim().to_string(), value));
        rest = next.trim_start().trim_start_matches(',').trim_start();
    }
    out
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// The `Authorization` header answering `c` for `GET uri` (`nc`: the
/// number of this answer to the same nonce; `cnonce`: ours).
pub fn authorization(
    c: &Challenge,
    user: &str,
    password: &str,
    uri: &str,
    nc: u32,
    cnonce: &str,
) -> String {
    use base64::Engine as _;
    match c {
        Challenge::Basic => format!(
            "Basic {}",
            base64::engine::general_purpose::STANDARD.encode(format!("{user}:{password}"))
        ),
        Challenge::Digest {
            realm,
            nonce,
            qop,
            opaque,
            sha256,
        } => {
            let h = |s: String| {
                if *sha256 {
                    hex(&Sha256::digest(s.as_bytes()))
                } else {
                    hex(&Md5::digest(s.as_bytes()))
                }
            };
            let ha1 = h(format!("{user}:{realm}:{password}"));
            let ha2 = h(format!("GET:{uri}"));
            let nc = format!("{nc:08x}");
            let response = match qop {
                Some(q) => h(format!("{ha1}:{nonce}:{nc}:{cnonce}:{q}:{ha2}")),
                None => h(format!("{ha1}:{nonce}:{ha2}")),
            };
            let mut a = format!(
                "Digest username=\"{user}\", realm=\"{realm}\", nonce=\"{nonce}\", uri=\"{uri}\", response=\"{response}\", algorithm={}",
                if *sha256 { "SHA-256" } else { "MD5" }
            );
            if let Some(q) = qop {
                a.push_str(&format!(", qop={q}, nc={nc}, cnonce=\"{cnonce}\""));
            }
            if let Some(o) = opaque {
                a.push_str(&format!(", opaque=\"{o}\""));
            }
            a
        }
    }
}

/// A camera's web commands, with its account.
pub struct Cgi {
    base: String,
    user: String,
    password: String,
    agent: ureq::Agent,
    /// The last challenge, answered again (its nonce counted) until refused.
    challenge: Option<Challenge>,
    nc: u32,
}

impl Cgi {
    /// The camera at `address` (`host` or `host:port`), port `port` unless said.
    pub fn new(address: &str, port: u16, user: &str, password: &str) -> Self {
        let host = address.trim();
        let said = host.contains(':') && !host.starts_with('[');
        let base = if said || port == 80 || port == 0 {
            format!("http://{host}")
        } else {
            format!("http://{host}:{port}")
        };
        let agent = ureq::Agent::config_builder()
            .timeout_global(Some(TIMEOUT))
            .http_status_as_error(false)
            .max_redirects(0)
            .build()
            .into();
        Self {
            base,
            user: user.to_string(),
            password: password.to_string(),
            agent,
            challenge: None,
            nc: 0,
        }
    }

    fn send(&self, uri: &str, auth: Option<String>) -> Result<(u16, Vec<String>, String), Error> {
        let mut req = self.agent.get(format!("{}{uri}", self.base));
        if let Some(a) = auth {
            req = req.header("Authorization", a);
        }
        let mut res = req.call().map_err(|e| Error::Unreachable(short(&e)))?;
        let status = res.status().as_u16();
        let asks = res
            .headers()
            .get_all("www-authenticate")
            .iter()
            .filter_map(|v| v.to_str().ok().map(str::to_string))
            .collect();
        let body = res.body_mut().read_to_string().unwrap_or_default();
        Ok((status, asks, body))
    }

    /// `GET uri`, the account given as the camera asks: its answer.
    pub fn get(&mut self, uri: &str) -> Result<String, Error> {
        // A challenge of this very call: answered, then refused is refused.
        let mut fresh = false;
        for _ in 0..3 {
            let auth = self.challenge.clone().map(|c| {
                self.nc += 1;
                let cnonce = format!("{:016x}", rand_u64());
                authorization(&c, &self.user, &self.password, uri, self.nc, &cnonce)
            });
            let sent = auth.is_some();
            let (status, asks, body) = self.send(uri, auth)?;
            match status {
                200..=299 => return Ok(body),
                401 => {
                    let asks: Vec<&str> = asks.iter().map(String::as_str).collect();
                    let stale = asks
                        .iter()
                        .any(|a| a.to_ascii_lowercase().contains("stale=true"));
                    let Some(next) = challenge(&asks) else {
                        return Err(Error::Refused);
                    };
                    if sent && fresh && !stale {
                        return Err(Error::Refused);
                    }
                    self.challenge = Some(next);
                    self.nc = 0;
                    fresh = true;
                }
                403 => return Err(Error::Refused),
                s => return Err(Error::Status(s)),
            }
        }
        Err(Error::Refused)
    }

    /// The camera's model, as it says (its account checked).
    pub fn model(&mut self) -> Result<String, Error> {
        let body = self.get("/command/inquiry.cgi?inq=system")?;
        Ok(field(&body, "ModelName").unwrap_or_default())
    }
}

/// `name=value` of an inquiry's answer (`a=1&b=2`, or a line each).
pub fn field(body: &str, name: &str) -> Option<String> {
    body.split(['&', '\n', '\r'])
        .filter_map(|p| p.split_once('='))
        .find(|(k, _)| k.trim().eq_ignore_ascii_case(name))
        .map(|(_, v)| v.trim().to_string())
}

/// Pan, tilt and zoom in VISCA's steps, from `AbsolutePTZF=p,t,z,f`.
pub fn ptzf(body: &str) -> Option<(u32, u32, u32)> {
    let v = field(body, "AbsolutePTZF")?;
    let mut it = v.split(',').map(|x| u32::from_str_radix(x.trim(), 16).ok());
    Some((it.next()??, it.next()??, it.next()??))
}

/// The driving commands a camera takes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dialect {
    /// `Move=<direction>,<speed>`, `Move=stop,motor`.
    Move,
    /// `ContinuousPanTilt=<pan>,<tilt>`, `ContinuousZoom=<zoom>`.
    Continuous,
}

/// The commands turning the head at `pan`, `tilt` (−1 to 1: right, up).
pub fn pan_tilt_uri(d: Dialect, pan: f64, tilt: f64) -> String {
    let (pan, tilt) = (clean(pan), clean(tilt));
    match d {
        Dialect::Move => {
            let v = match (tilt > 0.0, tilt < 0.0, pan < 0.0, pan > 0.0) {
                (true, _, true, _) => "up-left",
                (true, _, _, true) => "up-right",
                (_, true, true, _) => "down-left",
                (_, true, _, true) => "down-right",
                (true, ..) => "up",
                (_, true, ..) => "down",
                (_, _, true, _) => "left",
                (_, _, _, true) => "right",
                _ => return "/command/ptzf.cgi?Move=stop,motor".into(),
            };
            let speed = (pan.abs().max(tilt.abs()) * 24.0).round().clamp(1.0, 24.0);
            format!("/command/ptzf.cgi?Move={v},{speed}")
        }
        Dialect::Continuous => format!(
            "/command/ptzf.cgi?ContinuousPanTilt={},{}",
            (pan * 24.0).round() as i32,
            (tilt * 24.0).round() as i32
        ),
    }
}

/// The commands zooming at `zoom` (−1 to 1: wide, tele).
pub fn zoom_uri(d: Dialect, zoom: f64) -> String {
    let zoom = clean(zoom);
    match d {
        Dialect::Move if zoom == 0.0 => "/command/ptzf.cgi?Move=stop,zoom".into(),
        Dialect::Move => format!(
            "/command/ptzf.cgi?Move={},{}",
            if zoom > 0.0 { "tele" } else { "wide" },
            (zoom.abs() * 8.0).round().clamp(1.0, 8.0)
        ),
        Dialect::Continuous => format!(
            "/command/ptzf.cgi?ContinuousZoom={}",
            (zoom * 8.0).round() as i32
        ),
    }
}

pub const HOME: &str = "/command/presetposition.cgi?HomePos=ptz-recall";

/// Under the dead zone (or not a number): still.
fn clean(v: f64) -> f64 {
    if v.is_finite() && v.abs() >= 0.02 {
        v.clamp(-1.0, 1.0)
    } else {
        0.0
    }
}

/// A short reason a camera cannot be reached.
fn short(e: &ureq::Error) -> String {
    match e {
        ureq::Error::Timeout(_) => "no answer (timeout)".into(),
        ureq::Error::HostNotFound => "host not found".into(),
        ureq::Error::ConnectionFailed => "connection failed".into(),
        ureq::Error::Io(io) if io.kind() == std::io::ErrorKind::ConnectionRefused => {
            "connection refused".into()
        }
        other => other.to_string(),
    }
}

/// A number different at each call (the client nonce).
fn rand_u64() -> u64 {
    use std::hash::{BuildHasher, Hasher};
    let mut h = std::collections::hash_map::RandomState::new().build_hasher();
    h.write_u128(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos()),
    );
    h.finish()
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;
    use std::sync::{Arc, Mutex};

    /// A camera's web server asking for `user`/`password` in Digest (MD5,
    /// qop auth), answering the commands; the paths it was asked, in order.
    pub fn camera(user: &'static str, password: &'static str) -> (u16, Arc<Mutex<Vec<String>>>) {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let s2 = seen.clone();
        std::thread::spawn(move || {
            for c in l.incoming().flatten() {
                let mut r = BufReader::new(c.try_clone().unwrap());
                let mut line = String::new();
                if r.read_line(&mut line).is_err() {
                    continue;
                }
                let uri = line.split(' ').nth(1).unwrap_or("").to_string();
                let mut auth = None;
                loop {
                    let mut h = String::new();
                    if r.read_line(&mut h).is_err() || h.trim().is_empty() {
                        break;
                    }
                    if let Some(v) = h
                        .strip_prefix("authorization: ")
                        .or(h.strip_prefix("Authorization: "))
                    {
                        auth = Some(v.trim().to_string());
                    }
                }
                let ok = auth.as_deref().is_some_and(|a| {
                    let p = params(a.strip_prefix("Digest ").unwrap_or(""));
                    let get = |k: &str| {
                        p.iter()
                            .find(|(n, _)| n == k)
                            .map(|(_, v)| v.clone())
                            .unwrap_or_default()
                    };
                    let c = Challenge::Digest {
                        realm: "Sony".into(),
                        nonce: "abc123".into(),
                        qop: Some("auth".into()),
                        opaque: None,
                        sha256: false,
                    };
                    let nc = u32::from_str_radix(&get("nc"), 16).unwrap_or(0);
                    let want = authorization(&c, user, password, &uri, nc, &get("cnonce"));
                    get("username") == user
                        && want.contains(&format!("response=\"{}\"", get("response")))
                });
                let mut w = c;
                if !ok {
                    let _ = write!(w, "HTTP/1.1 401 Unauthorized\r\nWWW-Authenticate: Digest realm=\"Sony\", nonce=\"abc123\", qop=\"auth\", algorithm=MD5\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                    continue;
                }
                s2.lock().unwrap().push(uri.clone());
                let body = if uri.contains("inq=system") {
                    "ModelName=BRC-AM7&Serial=1".to_string()
                } else if uri.contains("inq=ptzf") {
                    "AbsolutePTZF=02ab9,f8ad0,2000,1000".to_string()
                } else if uri.contains("ContinuousPanTilt") || uri.contains("ContinuousZoom") {
                    let _ = write!(w, "HTTP/1.1 400 Bad Request\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                    continue;
                } else {
                    String::new()
                };
                let _ = write!(
                    w,
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
            }
        });
        (port, seen)
    }

    /// RFC 2617's example.
    #[test]
    fn a_digest_answer_is_the_one_of_the_rfc() {
        let c = challenge(&[r#"Digest realm="testrealm@host.com", qop="auth,auth-int", nonce="dcd98b7102dd2f0e8b11d0f600bfb0c093", opaque="5ccc069c403ebaf9f0171e9517f40e41""#]).unwrap();
        let a = authorization(
            &c,
            "Mufasa",
            "Circle Of Life",
            "/dir/index.html",
            1,
            "0a4f113b",
        );
        assert!(
            a.contains(r#"response="6629fae49393a05397450978507c4ef1""#),
            "{a}"
        );
        assert!(a.contains("qop=auth, nc=00000001"));
        assert!(a.contains(r#"opaque="5ccc069c403ebaf9f0171e9517f40e41""#));
        assert_eq!(challenge(&["Basic realm=\"x\""]), Some(Challenge::Basic));
        assert_eq!(
            authorization(&Challenge::Basic, "a", "b", "/", 1, ""),
            "Basic YTpi"
        );
    }

    #[test]
    fn the_account_is_checked_and_refused() {
        let (port, seen) = camera("admin", "secret");
        let mut ok = Cgi::new("127.0.0.1", port, "admin", "secret");
        assert_eq!(ok.model().unwrap(), "BRC-AM7");
        // The nonce answered again, counted.
        assert_eq!(
            ptzf(&ok.get("/command/inquiry.cgi?inq=ptzf").unwrap()),
            Some((0x2ab9, 0xf8ad0, 0x2000))
        );
        assert_eq!(seen.lock().unwrap().len(), 2);
        let mut bad = Cgi::new("127.0.0.1", port, "admin", "wrong");
        assert_eq!(bad.model(), Err(Error::Refused));
        // Nobody at that port.
        let closed = TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let mut gone = Cgi::new("127.0.0.1", closed, "admin", "secret");
        assert!(matches!(gone.model(), Err(Error::Unreachable(_))));
    }

    #[test]
    fn speeds_become_web_commands() {
        assert_eq!(
            pan_tilt_uri(Dialect::Move, 1.0, 0.0),
            "/command/ptzf.cgi?Move=right,24"
        );
        assert_eq!(
            pan_tilt_uri(Dialect::Move, -0.5, 0.5),
            "/command/ptzf.cgi?Move=up-left,12"
        );
        assert_eq!(
            pan_tilt_uri(Dialect::Move, 0.0, 0.0),
            "/command/ptzf.cgi?Move=stop,motor"
        );
        assert_eq!(
            pan_tilt_uri(Dialect::Continuous, -0.5, 1.0),
            "/command/ptzf.cgi?ContinuousPanTilt=-12,24"
        );
        assert_eq!(
            zoom_uri(Dialect::Move, 0.6),
            "/command/ptzf.cgi?Move=tele,5"
        );
        assert_eq!(
            zoom_uri(Dialect::Move, 0.0),
            "/command/ptzf.cgi?Move=stop,zoom"
        );
        assert_eq!(
            zoom_uri(Dialect::Continuous, -1.0),
            "/command/ptzf.cgi?ContinuousZoom=-8"
        );
    }
}
