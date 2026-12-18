//! Production stations: the computers whose Operator really goes on air.
//!
//! They are declared in Strata Core (Settings › Production › Control rooms),
//! each in one or more control rooms. The Core's relay says which station a
//! request comes from (`x-strata-station`, `x-strata-station-name`,
//! `x-strata-station-rooms`); Graphics keeps which control room each of its
//! channels is in (`rooms` of its settings, set from the same page). A
//! person drives a real channel from a station of one of its rooms only;
//! anywhere else, a simulation of it (see `crate::sim`). API keys, MOS,
//! programmed takes and the Premiere panel are not concerned.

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
    /// Its control rooms.
    pub rooms: Vec<String>,
}

fn decoded(s: &str) -> String {
    crate::auth::decode(s)
}

impl View {
    /// The station of these headers (put by the Core's relay, which drops any from a browser).
    pub fn from_headers(h: &HeaderMap) -> Option<View> {
        let get = |k: &str| h.get(k).and_then(|v| v.to_str().ok()).map(str::trim);
        let id = get("x-strata-station").filter(|v| !v.is_empty())?;
        let rooms = get("x-strata-station-rooms")
            .unwrap_or("")
            .split(',')
            .map(|r| decoded(r.trim()))
            .filter(|r| !r.is_empty())
            .collect();
        Some(View {
            id: id.to_string(),
            name: decoded(get("x-strata-station-name").unwrap_or("")),
            rooms,
        })
    }

    /// One of its control rooms has this real channel.
    pub fn covers(&self, cfg: &ServerConfig, channel: &str) -> bool {
        cfg.rooms
            .iter()
            .any(|r| self.rooms.contains(&r.name) && r.items.iter().any(|c| c == channel))
    }
}

/// The production station a request comes from, if any.
pub struct OnStation(pub Option<View>);

impl OnStation {
    /// A person here drives this real channel (one of the station's rooms has it).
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
    fn a_station_drives_the_channels_of_its_rooms_only() {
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
    }
}
