//! What goes wrong with a tracked camera the templates of a channel's
//! project follow: its tracking no longer comes (its graphics held where it was
//! last seen), its picture no longer comes, the delay set at the mixer is
//! shorter than it needs, its people found otherwise than asked or not at
//! all (the templates with a mask drawn in front of them).
//!
//! Shown with each camera (`GET /api/inputs`, the Tracking page), with each
//! channel's health (control API), and written to the log once per cause
//! when it starts and when it ends (`watch`).

use std::collections::{BTreeMap, BTreeSet};
use std::time::{Duration, Instant};

use serde::Serialize;

use crate::inputs::{InputConfig, InputKind};
use crate::state::AppState;

/// One thing going wrong with a camera.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Cause {
    /// Its tracking no longer comes: its graphics held where it was last seen.
    Tracking,
    /// Its picture no longer comes.
    Picture,
    /// The delay set at the mixer is shorter than it needs.
    Delay,
    /// Its people found otherwise than asked (the built-in model), or not at all.
    Cut,
}

impl Cause {
    fn text(self) -> &'static str {
        match self {
            Self::Tracking => "tracking lost: its graphics held where it was last seen",
            Self::Picture => "picture lost",
            Self::Delay => "the delay set at the mixer is too short",
            Self::Cut => "people cut out otherwise than asked, or not at all",
        }
    }
}

/// A camera as it is now.
#[derive(Debug, Clone, Default)]
pub struct Now {
    /// Its tracking received lately (`None`: not received, off).
    pub tracking: Option<bool>,
    /// It has a picture, and the picture comes.
    pub image: bool,
    pub image_live: bool,
    /// Its people cut out (a picture, a method).
    pub cut: bool,
    /// Found otherwise than asked.
    pub fallback: bool,
    /// Wanted and not found lately.
    pub lost: bool,
    /// Video frames set at the mixer, and needed.
    pub mixer: u32,
    pub need: u32,
}

/// What goes wrong with a camera as it is now (one cause each).
pub fn causes(n: &Now) -> Vec<Cause> {
    let mut out = Vec::new();
    if n.tracking == Some(false) {
        out.push(Cause::Tracking);
    }
    let picture = n.image && !n.image_live;
    if picture {
        out.push(Cause::Picture);
    }
    if n.mixer < n.need {
        out.push(Cause::Delay);
    }
    // The picture lost says it already.
    if n.cut && !picture && (n.fallback || n.lost) {
        out.push(Cause::Cut);
    }
    out
}

/// The cameras the channels follow (their id): those of the templates of
/// the projects they play.
fn followed(s: &AppState) -> BTreeSet<String> {
    s.channels.values().flat_map(|c| c.cameras()).collect()
}

/// What goes wrong with camera `c` now.
fn now(s: &AppState, c: &InputConfig, inputs: &[crate::inputs::InputStatus]) -> Now {
    let tracking = s.tracking.status().into_iter().find(|x| x.id == c.id);
    let people = s.people.status(&c.id);
    Now {
        tracking: tracking.as_ref().map(|t| t.live),
        image: !c.image.is_empty(),
        image_live: inputs.iter().any(|x| x.id == c.image && x.live),
        cut: !c.image.is_empty(),
        fallback: people
            .as_ref()
            .is_some_and(|p| p.builtin || p.fetch.is_some()),
        lost: s.people.lost(&c.id).unwrap_or(false),
        mixer: c.mixer.unwrap_or(0),
        need: s
            .tracking
            .ahead(&c.id)
            .unwrap_or(0)
            .max(s.people.need(&c.id).unwrap_or(0)),
    }
}

/// What goes wrong with each camera the channels follow (switched on).
pub fn all(s: &AppState) -> BTreeMap<String, Vec<Cause>> {
    let followed = followed(s);
    if followed.is_empty() {
        return BTreeMap::new();
    }
    let inputs = s.inputs.status();
    s.config
        .load()
        .inputs
        .iter()
        .filter(|c| c.kind == InputKind::Tracking && c.enabled && followed.contains(&c.id))
        .map(|c| (c.id.clone(), causes(&now(s, c, &inputs))))
        .filter(|(_, v)| !v.is_empty())
        .collect()
}

/// The channels with graphics on air following each camera.
pub async fn on_air(s: &AppState) -> BTreeMap<String, Vec<String>> {
    let mut out: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for ch in s.channels.values() {
        let cams = ch.cameras_on_air(&*ch.state.read().await);
        for cam in cams {
            out.entry(cam)
                .or_default()
                .push(ch.config.load().id.clone());
        }
    }
    out
}

/// A cause gone this long is over for the Core (one that comes and goes
/// is told once).
const OVER: Duration = Duration::from_secs(10);

/// What the Core was told: each cause of each camera, and since when it is
/// gone (none: still there).
#[derive(Default)]
struct Told(BTreeMap<(String, Cause), Option<Instant>>);

impl Told {
    /// What to tell the Core `at`, as the causes are `now`: those starting
    /// (true), those gone for [`OVER`] (false).
    fn step(
        &mut self,
        now: &BTreeSet<(String, Cause)>,
        at: Instant,
    ) -> Vec<((String, Cause), bool)> {
        let mut out = Vec::new();
        for k in now {
            match self.0.get_mut(k) {
                Some(gone) => *gone = None,
                None => {
                    self.0.insert(k.clone(), None);
                    out.push((k.clone(), true));
                }
            }
        }
        self.0.retain(|k, gone| {
            if now.contains(k) {
                return true;
            }
            let since = *gone.get_or_insert(at);
            if at.duration_since(since) >= OVER {
                out.push((k.clone(), false));
                return false;
            }
            true
        });
        out
    }
}

/// The alert of the Core for `cause` of camera `id` (named `name`): its
/// key (one per cause and camera), what to say, then that it is over.
fn alert(id: &str, name: &str, cause: Cause) -> (String, String, String) {
    let (word, text, over) = match cause {
        Cause::Tracking => (
            "tracking",
            "tracking perdu (calques figés)",
            "tracking rétabli",
        ),
        Cause::Picture => ("picture", "image perdue", "image rétablie"),
        Cause::Delay => (
            "delay",
            "retard au mélangeur trop court",
            "retard au mélangeur suffisant",
        ),
        Cause::Cut => ("cut", "découpe en repli", "découpe rétablie"),
    };
    let mut key = format!("camera-{word}:{id}");
    while key.len() > 64 {
        key.pop();
    }
    (key, format!("{name} : {text}"), format!("{name} : {over}"))
}

/// Tells the Core (`POST /api/health/alerts/app`, its Journal and its
/// alerts) what starts and what is over.
fn tell(core: &crate::core::Core, said: &[(String, String, String, bool)]) {
    for (key, text, over, active) in said {
        let body = serde_json::json!({
            "app": crate::core::app_id(),
            "key": key,
            "text": text,
            "over": over,
            "active": active,
        });
        if let Err(e) = core.post("/api/health/alerts/app", &body) {
            tracing::debug!("alert {key}: {e}");
        }
    }
}

/// Writes to the log what starts going wrong, and what ends (once each);
/// tells the Core too, when Graphics runs in it (`STRATA_CORE_URL`).
pub async fn watch(s: crate::state::Shared) {
    let mut told: BTreeSet<(String, Cause)> = BTreeSet::new();
    let mut core = Told::default();
    let to_core = std::env::var("STRATA_CORE_URL").is_ok_and(|u| !u.trim().is_empty());
    loop {
        tokio::time::sleep(Duration::from_secs(2)).await;
        let now: BTreeSet<(String, Cause)> = all(&s)
            .into_iter()
            .flat_map(|(id, v)| v.into_iter().map(move |c| (id.clone(), c)))
            .collect();
        let name = |id: &str| {
            s.config
                .load()
                .inputs
                .iter()
                .find(|i| i.id == id)
                .map_or_else(|| id.to_string(), |i| i.name.clone())
        };
        for (id, c) in now.difference(&told) {
            tracing::warn!(camera = name(id), "{}", c.text());
        }
        for (id, c) in told.difference(&now) {
            tracing::info!(camera = name(id), "over: {}", c.text());
        }
        let said: Vec<(String, String, String, bool)> = core
            .step(&now, Instant::now())
            .into_iter()
            .map(|((id, c), active)| {
                let (key, text, over) = alert(&id, &name(&id), c);
                (key, text, over, active)
            })
            .collect();
        if to_core && !said.is_empty() {
            tokio::task::spawn_blocking(move || tell(crate::core::core(), &said));
        }
        told = now;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_cause_each() {
        let ok = Now {
            tracking: Some(true),
            image: true,
            image_live: true,
            cut: true,
            mixer: 4,
            need: 4,
            ..Default::default()
        };
        assert!(causes(&ok).is_empty());
        assert_eq!(
            causes(&Now {
                tracking: Some(false),
                ..ok.clone()
            }),
            vec![Cause::Tracking]
        );
        assert_eq!(
            causes(&Now {
                need: 5,
                ..ok.clone()
            }),
            vec![Cause::Delay]
        );
        assert_eq!(
            causes(&Now {
                fallback: true,
                ..ok.clone()
            }),
            vec![Cause::Cut]
        );
        assert_eq!(
            causes(&Now {
                lost: true,
                ..ok.clone()
            }),
            vec![Cause::Cut]
        );
        // The picture lost: said once (not its people too).
        assert_eq!(
            causes(&Now {
                image_live: false,
                lost: true,
                ..ok.clone()
            }),
            vec![Cause::Picture]
        );
        // Nobody cut out: nothing about them.
        assert!(causes(&Now {
            cut: false,
            lost: true,
            ..ok.clone()
        })
        .is_empty());
        // Not received (off): nothing about its tracking.
        assert!(causes(&Now {
            tracking: None,
            ..ok
        })
        .is_empty());
    }

    /// Each cause of each camera told to the Core once when it starts, once
    /// when it has been gone a while; one that comes and goes, once.
    #[test]
    fn the_core_is_told_once_per_cause() {
        let t0 = Instant::now();
        let mut told = Told::default();
        let set = |v: &[(&str, Cause)]| {
            v.iter()
                .map(|(i, c)| (i.to_string(), *c))
                .collect::<BTreeSet<_>>()
        };
        let k = |i: &str, c: Cause| (i.to_string(), c);
        let s = Duration::from_secs(1);
        assert_eq!(
            told.step(&set(&[("a", Cause::Tracking), ("a", Cause::Delay)]), t0),
            vec![
                (k("a", Cause::Tracking), true),
                (k("a", Cause::Delay), true)
            ]
        );
        // Still there: nothing more.
        assert!(told
            .step(
                &set(&[("a", Cause::Tracking), ("a", Cause::Delay)]),
                t0 + s * 2
            )
            .is_empty());
        // The tracking gone, back 4 s later: nothing.
        assert!(told
            .step(&set(&[("a", Cause::Delay)]), t0 + s * 4)
            .is_empty());
        assert!(told
            .step(
                &set(&[("a", Cause::Tracking), ("a", Cause::Delay)]),
                t0 + s * 8
            )
            .is_empty());
        // Gone for good: over once, 10 s later.
        assert!(told
            .step(&set(&[("a", Cause::Delay)]), t0 + s * 10)
            .is_empty());
        assert!(told
            .step(&set(&[("a", Cause::Delay)]), t0 + s * 19)
            .is_empty());
        assert_eq!(
            told.step(&set(&[("a", Cause::Delay)]), t0 + s * 20),
            vec![(k("a", Cause::Tracking), false)]
        );
        assert!(told
            .step(&set(&[("a", Cause::Delay)]), t0 + s * 40)
            .is_empty());
        let (key, text, over) = alert("cam-1", "Caméra 1", Cause::Picture);
        assert_eq!(
            (key.as_str(), text.as_str(), over.as_str()),
            (
                "camera-picture:cam-1",
                "Caméra 1 : image perdue",
                "Caméra 1 : image rétablie"
            )
        );
        assert!(alert(&"x".repeat(100), "X", Cause::Cut).0.len() <= 64);
    }

    /// The alerts reach the Core as LiveCut's do (`POST /api/health/alerts/app`).
    #[test]
    fn the_alerts_reach_the_core() {
        use std::io::{BufRead, BufReader, Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let got = std::thread::spawn(move || {
            let mut out = Vec::new();
            for _ in 0..2 {
                let (stream, _) = listener.accept().unwrap();
                let mut r = BufReader::new(stream);
                let mut line = String::new();
                r.read_line(&mut line).unwrap();
                let path = line
                    .split_whitespace()
                    .nth(1)
                    .unwrap_or_default()
                    .to_string();
                let mut len = 0;
                let mut app = String::new();
                loop {
                    let mut h = String::new();
                    r.read_line(&mut h).unwrap();
                    if h.trim().is_empty() {
                        break;
                    }
                    let (name, v) = h.split_once(':').unwrap_or_default();
                    match name.to_ascii_lowercase().as_str() {
                        "content-length" => len = v.trim().parse().unwrap(),
                        "x-strata-app" => app = v.trim().to_string(),
                        _ => {}
                    }
                }
                let mut body = vec![0; len];
                r.read_exact(&mut body).unwrap();
                r.get_mut()
                    .write_all(
                        b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}",
                    )
                    .unwrap();
                out.push((
                    path,
                    app,
                    serde_json::from_slice::<serde_json::Value>(&body).unwrap(),
                ));
            }
            out
        });
        let core = crate::core::Core::new(&base);
        let (key, text, over) = alert("cam-1", "Caméra 1", Cause::Tracking);
        tell(
            &core,
            &[
                (key.clone(), text.clone(), over.clone(), true),
                (key, text, over, false),
            ],
        );
        let got = got.join().unwrap();
        assert_eq!(got.len(), 2);
        for (path, app, _) in &got {
            assert_eq!(
                (path.as_str(), app.as_str()),
                ("/api/health/alerts/app", "graphics")
            );
        }
        assert_eq!(got[0].2["key"], "camera-tracking:cam-1");
        assert_eq!(
            got[0].2["text"],
            "Caméra 1 : tracking perdu (calques figés)"
        );
        assert_eq!(got[0].2["over"], "Caméra 1 : tracking rétabli");
        assert_eq!(
            (got[0].2["active"].as_bool(), got[1].2["active"].as_bool()),
            (Some(true), Some(false))
        );
    }
}
