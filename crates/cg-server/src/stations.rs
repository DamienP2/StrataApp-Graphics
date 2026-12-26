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

use axum::extract::FromRequestParts;
use axum::http::request::Parts;
use axum::http::HeaderMap;
use serde::Serialize;

use crate::config::ServerConfig;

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
        })
    }

    /// It has access to this real channel: to one of its pictures.
    pub fn covers(&self, cfg: &ServerConfig, channel: &str) -> bool {
        if let Some(l) = &self.outputs {
            return l.iter().any(|o| {
                o == "*" || o == channel || o.strip_prefix(channel).is_some_and(|r| r.starts_with('/'))
            });
        }
        cfg.rooms
            .iter()
            .any(|r| self.rooms.contains(&r.name) && r.items.iter().any(|c| c == channel))
    }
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
}
