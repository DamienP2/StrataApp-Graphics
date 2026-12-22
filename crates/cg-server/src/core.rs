//! What Graphics asks the Core of this machine (`STRATA_CORE_URL`): the
//! sources of the server (`/api/sources`), read in MXL by the Video widget,
//! the destinations the channels are sent to (see `crate::dests`), and the
//! running orders of its MOS device (see `crate::mos`).
//! The sources are kept a moment: several pages open do not multiply calls.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    sync::{Arc, Mutex, OnceLock},
    time::{Duration, Instant},
};

/// A source of the server (`GET /api/sources`).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct Source {
    pub key: String,
    pub label: String,
    /// `sdi`, `2110`, `audio` (sound only), `stream`, `ndi`, `mxl`, `pattern`.
    pub kind: String,
    /// `in` (received), `out` (sent), `app` (written by a plugin).
    pub way: String,
    /// The names of the MXL flows (`strata_mxl::flow_id`), or `uuid:<id>`.
    pub video: Option<String>,
    pub audio: Vec<String>,
    /// The logo given in the Core (`data:image/…;base64,…`).
    pub logo: Option<String>,
    /// Its reception is not steady yet.
    pub settling: bool,
    /// A ST 2110 receiver the NMOS controller disconnected: no picture.
    pub disconnected: bool,
}

#[derive(Deserialize, Clone, Debug, Default)]
#[serde(default)]
pub struct SourceList {
    pub sources: Vec<Source>,
    /// The MXL domain of the server (null: no MXL).
    pub mxl: Option<String>,
}

/// The header naming the plugin to the Core (its quotas of sources apply).
const APP_HEADER: &str = "X-Strata-App";

type Cached<T> = Option<(Instant, Arc<T>)>;

pub struct Core {
    base: String,
    agent: ureq::Agent,
    sources: Mutex<Cached<SourceList>>,
}

/// The MXL id of a source's flow: its Strata name, or `uuid:<id>` (a
/// plugin's flow).
pub fn flow_of(name: &str) -> strata_mxl::Uuid {
    name.strip_prefix("uuid:")
        .and_then(|u| u.parse().ok())
        .unwrap_or_else(|| strata_mxl::flow_id(name))
}

/// The plugin (`STRATA_APP_ID`), `graphics` by default.
pub fn app_id() -> String {
    std::env::var("STRATA_APP_ID")
        .ok()
        .filter(|v| !v.trim().is_empty())
        .unwrap_or_else(|| "graphics".into())
}

/// The Core of this machine.
pub fn core() -> &'static Core {
    static C: OnceLock<Core> = OnceLock::new();
    C.get_or_init(|| {
        Core::new(
            &std::env::var("STRATA_CORE_URL").unwrap_or_else(|_| "http://127.0.0.1:8080".into()),
        )
    })
}

/// MXL, opened at the first need on the domain the Core gives
/// (`STRATA_MXL_DOMAIN`, else the one of `/api/sources`); tried again every
/// 30 s when it does not open.
pub fn mxl() -> Option<Arc<strata_mxl::Mxl>> {
    static M: Mutex<(Option<Arc<strata_mxl::Mxl>>, Option<Instant>)> = Mutex::new((None, None));
    let mut m = M.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(x) = &m.0 {
        return Some(x.clone());
    }
    if m.1.is_some_and(|t| t.elapsed() < Duration::from_secs(30)) {
        return None;
    }
    m.1 = Some(Instant::now());
    let domain = std::env::var("STRATA_MXL_DOMAIN")
        .ok()
        .filter(|d| !d.is_empty())
        .or_else(|| core().sources().ok().and_then(|l| l.mxl.clone()))?;
    match strata_mxl::Mxl::open_at(std::path::Path::new(&domain)) {
        Ok(x) => {
            tracing::info!("MXL {} on {domain}", x.version);
            let x = Arc::new(x);
            m.0 = Some(x.clone());
            Some(x)
        }
        Err(e) => {
            tracing::warn!("MXL: {e}");
            None
        }
    }
}

impl Core {
    pub fn new(base: &str) -> Core {
        let agent = ureq::Agent::config_builder()
            .timeout_global(Some(Duration::from_secs(4)))
            .http_status_as_error(false)
            .build()
            .into();
        Core {
            base: base.trim_end_matches('/').to_string(),
            agent,
            sources: Mutex::new(None),
        }
    }

    fn answer(
        path: &str,
        res: Result<ureq::http::Response<ureq::Body>, ureq::Error>,
    ) -> Result<Value, String> {
        let mut res = res.map_err(|e| format!("Core {path}: {e}"))?;
        let status = res.status();
        let text = res.body_mut().read_to_string().unwrap_or_default();
        if !status.is_success() {
            let why = if text.trim().is_empty() {
                status.to_string()
            } else {
                text.trim().to_string()
            };
            return Err(format!("Core {path}: {why}"));
        }
        Ok(if text.trim().is_empty() {
            Value::Null
        } else {
            serde_json::from_str(&text).map_err(|e| format!("Core {path}: {e}"))?
        })
    }

    pub fn get(&self, path: &str) -> Result<Value, String> {
        let url = format!("{}{path}", self.base);
        Self::answer(
            path,
            self.agent.get(&url).header(APP_HEADER, app_id()).call(),
        )
    }

    /// A GET the Core may hold (a long poll), `wait` at most.
    pub fn get_waiting(&self, path: &str, wait: Duration) -> Result<Value, String> {
        let url = format!("{}{path}", self.base);
        Self::answer(
            path,
            self.agent
                .get(&url)
                .header(APP_HEADER, app_id())
                .config()
                .timeout_global(Some(wait))
                .build()
                .call(),
        )
    }

    pub fn post(&self, path: &str, body: &Value) -> Result<Value, String> {
        let url = format!("{}{path}", self.base);
        Self::answer(
            path,
            self.agent
                .post(&url)
                .header(APP_HEADER, app_id())
                .header("Content-Type", "application/json")
                .send(body.to_string()),
        )
    }

    /// The sources of the server (kept 2 s).
    pub fn sources(&self) -> Result<Arc<SourceList>, String> {
        if let Some((t, v)) = &*self.sources.lock().unwrap_or_else(|e| e.into_inner()) {
            if t.elapsed() < Duration::from_secs(2) {
                return Ok(v.clone());
            }
        }
        let v: SourceList = serde_json::from_value(self.get("/api/sources")?)
            .map_err(|e| format!("Core /api/sources: {e}"))?;
        let v = Arc::new(v);
        *self.sources.lock().unwrap_or_else(|e| e.into_inner()) = Some((Instant::now(), v.clone()));
        Ok(v)
    }

    /// Says that this plugin reads the source `key`: one in standby is woken
    /// (received, its flow written), and stays so for 30 s after (docs/APPLIS.md
    /// of the Core, « Sources actives et en veille »).
    pub fn reading(&self, key: &str) -> Result<(), String> {
        self.get(&format!("/api/sources/status?source={}", encode(key)))
            .map(drop)
    }

    pub fn source(&self, key: &str) -> Result<Source, String> {
        self.sources()?
            .sources
            .iter()
            .find(|s| s.key == key)
            .cloned()
            .ok_or_else(|| format!("the Core has no source {key}"))
    }
}

/// One encoded segment of a path (a destination `sdi:<card>/<n>` stays one).
pub fn segment(s: &str) -> String {
    encode(s).replace('/', "%2F")
}

/// Percent-encoding of a parameter of an address.
pub fn encode(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' | b'/' => {
                (b as char).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn helpers() {
        assert_eq!(encode("2110in/retour"), "2110in/retour");
        assert_eq!(segment("sdi:0/1"), "sdi%3A0%2F1");
        assert_eq!(segment("2110:pgm"), "2110%3Apgm");
        assert_eq!(encode("ndi-in/RÉGIE (1)"), "ndi-in/R%C3%89GIE%20%281%29");
        assert_eq!(flow_of("2110/rvid"), strata_mxl::flow_id("2110/rvid"));
        let id = strata_mxl::flow_id("x");
        assert_eq!(flow_of(&format!("uuid:{id}")), id);
    }
}
