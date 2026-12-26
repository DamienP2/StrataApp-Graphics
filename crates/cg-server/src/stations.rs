//! Production stations: the computers whose Operator really goes on air.
//!
//! They are declared in Strata Core (Settings › Operations › Stations), each
//! with the channels it has access to. The Core's relay says which station a
//! request comes from and its channels (`x-strata-station`,
//! `x-strata-station-name`, `x-strata-station-outputs`). A person drives a
//! real channel from a station that has access to it only; anywhere else, a
//! simulation of it (see `crate::sim`). An older Core says the control rooms
//! of the station instead (`x-strata-station-rooms`): its channels are then
//! those of these rooms (`rooms` of the settings). API keys, MOS, programmed
//! takes and the Premiere panel are not concerned.
//!
//! Preparing is another right (`x-strata-station-prep-outputs`; none: an
//! older Core, all of them): the project loaded on a channel, and for what
//! belongs to no channel (projects, templates, media…) at least one channel
//! (see [`guard`]). One station at a time drives a channel: `crate::hands`.

use axum::extract::{FromRequestParts, Request, State};
use axum::http::request::Parts;
use axum::http::{HeaderMap, Method, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use serde::Serialize;

use crate::config::ServerConfig;
use crate::hands::Hand;

/// The computers that are no declared station, all together.
const OPEN: &str = "open";

/// The station a request comes from, as the Core says.
#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct View {
    pub id: String,
    pub name: String,
    /// Its control rooms (an older Core).
    pub rooms: Vec<String>,
    /// The channels it has access to (`*`: all), as `/strata/outputs` names them; None: an
    /// older Core.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub outputs: Option<Vec<String>>,
    /// The channels it prepares, the same way; None: an older Core, all of them.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub prep: Option<Vec<String>>,
}

/// A list of the Core names this channel: all of them, it, or one of its pictures.
fn names(list: &[String], channel: &str) -> bool {
    list.iter().any(|o| {
        o == "*" || o == channel || o.strip_prefix(channel).is_some_and(|r| r.starts_with('/'))
    })
}

fn decoded(s: &str) -> String {
    crate::auth::decode(s)
}

impl View {
    /// The station of these headers (put by the Core's relay, which drops any from a browser).
    pub fn from_headers(h: &HeaderMap) -> Option<View> {
        let get = |k: &str| h.get(k).and_then(|v| v.to_str().ok()).map(str::trim);
        let id = get("x-strata-station").filter(|v| !v.is_empty())?;
        let list = |k: &str| -> Option<Vec<String>> {
            let l = get(k)?.split(',').map(|r| decoded(r.trim()));
            Some(l.filter(|r| !r.is_empty()).collect())
        };
        Some(View {
            id: id.to_string(),
            name: decoded(get("x-strata-station-name").unwrap_or("")),
            rooms: list("x-strata-station-rooms").unwrap_or_default(),
            outputs: list("x-strata-station-outputs"),
            prep: list("x-strata-station-prep-outputs"),
        })
    }

    /// It has access to this real channel: to one of its pictures.
    pub fn covers(&self, cfg: &ServerConfig, channel: &str) -> bool {
        if let Some(l) = &self.outputs {
            return names(l, channel);
        }
        cfg.rooms
            .iter()
            .any(|r| self.rooms.contains(&r.name) && r.items.iter().any(|c| c == channel))
    }

    /// It prepares this channel: the project loaded on it.
    pub fn prepares(&self, channel: &str) -> bool {
        self.prep.as_ref().is_none_or(|l| names(l, channel))
    }

    /// It prepares a channel at least: what belongs to none is changed from it.
    pub fn prepares_any(&self) -> bool {
        self.prep.as_ref().is_none_or(|l| !l.is_empty())
    }

    /// Who holds a channel driven from here by `actor`: the station, or the
    /// person on a computer that is no declared one.
    pub fn hand(&self, actor: &crate::antenna::Actor) -> Hand {
        if self.id == OPEN {
            return Hand {
                id: format!("{OPEN}:{}", actor.id),
                name: actor.name.clone(),
            };
        }
        Hand {
            id: self.id.clone(),
            name: if self.name.is_empty() {
                &self.id
            } else {
                &self.name
            }
            .clone(),
        }
    }
}

/// What a request changes belongs to no channel (a project, a template, the
/// media, the data sources…): asked of a station that prepares one. Not what
/// only reads or computes, the settings, nor a template left in the Designer.
fn shared_content(method: &Method, path: &str) -> bool {
    if matches!(*method, Method::GET | Method::HEAD | Method::OPTIONS) {
        return false;
    }
    let seg: Vec<&str> = path.trim_matches('/').split('/').collect();
    let ["api", rest @ ..] = seg.as_slice() else {
        return false;
    };
    match rest {
        ["projects", _, "templates", _, "lock"] => method != Method::DELETE,
        ["data", "sources", _, "refresh"] | ["social", "sources", _, "test"] => false,
        ["social", "sources", ..] | ["data", "sources", ..] => true,
        ["widgets", "press" | "act"] => false,
        [first, ..] => matches!(
            *first,
            "projects"
                | "examples"
                | "import"
                | "media"
                | "media-folders"
                | "folders"
                | "assets"
                | "fonts"
                | "colors"
                | "logic-flows"
                | "widgets"
                | "template-library"
        ),
        [] => false,
    }
}

/// Refuses a person the shared content from a station that prepares no
/// channel. Their training project (`crate::learn`) is theirs anywhere.
pub async fn guard(State(s): State<crate::state::Shared>, req: Request, next: Next) -> Response {
    let h = req.headers();
    if shared_content(req.method(), req.uri().path())
        && View::from_headers(h).is_some_and(|v| !v.prepares_any())
        && crate::auth::User::from_headers(h).is_some()
    {
        let project = req
            .uri()
            .path()
            .strip_prefix("/api/projects/")
            .and_then(|p| p.split('/').next());
        if !project.is_some_and(|p| crate::learn::is_training(&s.data_dir, p)) {
            return (StatusCode::FORBIDDEN, "this computer prepares no channel").into_response();
        }
    }
    next.run(req).await
}

/// The production station a request comes from, if any.
pub struct OnStation(pub Option<View>);

impl OnStation {
    /// A person here drives this real channel (the station has access to it).
    pub fn drives(&self, s: &crate::state::Shared, channel: &str) -> bool {
        self.0
            .as_ref()
            .is_some_and(|v| v.covers(&s.config.load(), channel))
    }

    /// Prepared from here (no station said: an older Core, everything is).
    pub fn prepares(&self, channel: &str) -> bool {
        self.0.as_ref().is_none_or(|v| v.prepares(channel))
    }

    /// The project of this channel is chosen from here: it prepares it (an older Core:
    /// it drives it).
    pub fn loads(&self, s: &crate::state::Shared, channel: &str) -> bool {
        match self.0.as_ref().filter(|v| v.prep.is_some()) {
            Some(v) => v.prepares(channel),
            None => self.drives(s, channel),
        }
    }
}

impl FromRequestParts<crate::state::Shared> for OnStation {
    type Rejection = std::convert::Infallible;

    async fn from_request_parts(
        parts: &mut Parts,
        _s: &crate::state::Shared,
    ) -> Result<Self, Self::Rejection> {
        Ok(OnStation(View::from_headers(&parts.headers)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::RoomConfig;

    #[test]
    fn a_station_drives_its_channels_only() {
        let mut h = HeaderMap::new();
        assert!(View::from_headers(&h).is_none());
        h.insert("x-strata-station", "st1".parse().unwrap());
        h.insert("x-strata-station-name", "Poste%201".parse().unwrap());
        h.insert(
            "x-strata-station-rooms",
            "R%C3%A9gie%20A,Studio".parse().unwrap(),
        );
        let v = View::from_headers(&h).unwrap();
        assert_eq!(v.name, "Poste 1");
        assert_eq!(v.rooms, vec!["Régie A".to_string(), "Studio".to_string()]);
        let mut cfg = ServerConfig::default();
        cfg.rooms.push(RoomConfig {
            name: "Régie A".into(),
            items: vec!["ch1".into()],
        });
        cfg.rooms.push(RoomConfig {
            name: "Régie B".into(),
            items: vec!["ch2".into()],
        });
        assert!(v.covers(&cfg, "ch1"));
        assert!(!v.covers(&cfg, "ch2"));
        assert!(!v.covers(&cfg, "ch3"));
        // The Core says the channels themselves: the rooms no longer count.
        h.insert("x-strata-station-outputs", "ch2,ch4/v".parse().unwrap());
        let v = View::from_headers(&h).unwrap();
        assert!(!v.covers(&cfg, "ch1"));
        assert!(v.covers(&cfg, "ch2") && v.covers(&cfg, "ch4"));
        assert!(!v.covers(&cfg, "ch"));
        h.insert("x-strata-station-outputs", "".parse().unwrap());
        assert!(!View::from_headers(&h).unwrap().covers(&cfg, "ch2"));
        h.insert("x-strata-station-outputs", "*".parse().unwrap());
        assert!(View::from_headers(&h).unwrap().covers(&cfg, "ch1"));
    }

    fn station(outputs: &str, prep: Option<&str>) -> View {
        let mut h = HeaderMap::new();
        h.insert("x-strata-station", "st1".parse().unwrap());
        h.insert("x-strata-station-outputs", outputs.parse().unwrap());
        if let Some(p) = prep {
            h.insert("x-strata-station-prep-outputs", p.parse().unwrap());
        }
        View::from_headers(&h).unwrap()
    }

    #[test]
    fn preparing_and_driving_are_two_rights() {
        let cfg = ServerConfig::default();
        let v = station("ch1", Some("ch2,ch3/v"));
        assert!(v.covers(&cfg, "ch1") && !v.prepares("ch1"));
        assert!(!v.covers(&cfg, "ch2") && v.prepares("ch2") && v.prepares("ch3"));
        assert!(v.prepares_any());
        // Driving only.
        let v = station("*", Some(""));
        assert!(v.covers(&cfg, "ch1") && !v.prepares("ch1") && !v.prepares_any());
        // All of them, said or by an older Core.
        for v in [station("", Some("*")), station("", None)] {
            assert!(!v.covers(&cfg, "ch1") && v.prepares("ch1") && v.prepares_any());
        }
        assert!(OnStation(None).prepares("ch1"));
    }

    #[test]
    fn an_open_computer_counts_as_its_person() {
        let person = crate::antenna::Actor {
            kind: crate::antenna::ActorKind::User,
            id: "u1".into(),
            name: "Julie".into(),
        };
        let mut v = station("*", None);
        // Without a name: its id.
        assert_eq!(v.hand(&person).name, "st1");
        v.name = "Poste 1".into();
        let h = v.hand(&person);
        assert_eq!((h.id.as_str(), h.name.as_str()), ("st1", "Poste 1"));
        v.id = OPEN.into();
        let h = v.hand(&person);
        assert_eq!((h.id.as_str(), h.name.as_str()), ("open:u1", "Julie"));
    }

    #[test]
    fn what_belongs_to_no_channel() {
        for (m, p) in [
            ("POST", "/api/projects"),
            ("PUT", "/api/projects/p1/rundown"),
            ("PUT", "/api/projects/p1/templates/t1"),
            ("POST", "/api/projects/p1/templates/t1/lock"),
            ("POST", "/api/projects/p1/social/approve"),
            ("POST", "/api/import/analyze"),
            ("PUT", "/api/media/a.png"),
            ("PUT", "/api/data/sources/s1/value"),
            ("DELETE", "/api/social/sources/s1"),
            ("PUT", "/api/widgets/w1"),
        ] {
            assert!(shared_content(&m.parse().unwrap(), p), "{m} {p}");
        }
        for (m, p) in [
            ("GET", "/api/projects/p1"),
            ("DELETE", "/api/projects/p1/templates/t1/lock"),
            ("POST", "/api/channels/ch1/command"),
            ("PUT", "/api/channels/ch1/project"),
            ("POST", "/api/simulate"),
            ("POST", "/api/widgets/press"),
            ("POST", "/api/widgets/act"),
            ("POST", "/api/data/sources/s1/refresh"),
            ("POST", "/api/data/test"),
            ("POST", "/api/social/hook/s1"),
            ("POST", "/api/render"),
            ("POST", "/api/learn"),
            ("PUT", "/api/me/shortcuts"),
            ("PUT", "/api/system/config"),
            ("PUT", "/strata/settings"),
        ] {
            assert!(!shared_content(&m.parse().unwrap(), p), "{m} {p}");
        }
    }
}
