//! What the control surfaces may do, as Strata Core says (Core › Graphics
//! › Control, API: `control` of `GET /api/apps/graphics/runtime`, read
//! again on `POST /strata/changed`): the API on or off, its key, and each
//! protocol (on, port, allowed addresses, where OSC feedback goes, whether
//! HTTP needs the key). With an older Core (no `control`), Graphics' own
//! settings (`control` of its config) as before.
//!
//! Also what the Core shows live (`GET /strata/api/state`): the clients of
//! each protocol, a listener that failed, the state variables and the
//! channels to pick from; and the OSC feedback: each variable sent to
//! `feedback` when it changes.

use std::collections::{BTreeMap, HashMap};
use std::net::{IpAddr, UdpSocket};
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

use serde::Deserialize;
use serde_json::{json, Value};
use tokio::sync::watch;

use crate::config::ControlConfig;
use crate::state::Shared;

/// A protocol as the Core sets it.
#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
#[serde(default)]
pub struct Proto {
    pub enabled: bool,
    pub port: u16,
    pub allow: Vec<String>,
    /// OSC: `host:port` the state variables are sent to.
    pub feedback: String,
    /// HTTP, WebSocket: the key is needed.
    pub key: bool,
}

/// `control` of the runtime.
#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
#[serde(default)]
pub struct FromCore {
    pub enabled: bool,
    pub key: String,
    pub protocols: HashMap<String, Proto>,
}

impl FromCore {
    /// A protocol, on only when the API is.
    pub fn proto(&self, p: &str) -> Proto {
        let mut x = self.protocols.get(p).cloned().unwrap_or_default();
        x.enabled &= self.enabled;
        x
    }
}

static CORE: LazyLock<watch::Sender<Option<FromCore>>> = LazyLock::new(|| watch::channel(None).0);

/// What the Core said last (`None`: an older Core, or not known yet).
pub fn from_core() -> Option<FromCore> {
    CORE.borrow().clone()
}

/// Follows what the Core says.
pub fn subscribe() -> watch::Receiver<Option<FromCore>> {
    CORE.subscribe()
}

/// The `control` of a runtime of the Core (a runtime without it: none).
fn parse(rt: &Value) -> Option<FromCore> {
    rt.get("control")
        .filter(|c| c.is_object())
        .and_then(|c| serde_json::from_value::<FromCore>(c.clone()).ok())
}

pub fn set_from_runtime(rt: &Value) {
    let v = parse(rt);
    CORE.send_if_modified(|cur| {
        let changed = *cur != v;
        *cur = v;
        changed
    });
}

/// What OSC (`osc`) or TCP (`tcp`) listen to now; `None`: not listening.
pub fn listener(own: &ControlConfig, which: &str) -> Option<Proto> {
    pick(from_core().as_ref(), own, which)
}

fn pick(core: Option<&FromCore>, own: &ControlConfig, which: &str) -> Option<Proto> {
    let p = match core {
        Some(c) => c.proto(which),
        None => match which {
            "osc" => Proto {
                enabled: own.osc_enabled,
                port: own.osc_port,
                allow: own.allow.clone(),
                ..Default::default()
            },
            _ => Proto {
                enabled: own.tcp_enabled,
                port: own.tcp_port,
                allow: own.allow.clone(),
                ..Default::default()
            },
        },
    };
    (p.enabled && p.port > 0).then_some(p)
}

/// The key of the Core, compared in constant time.
pub fn is_core_key(token: &str) -> bool {
    from_core().is_some_and(|c| same_key(&c.key, token))
}

fn same_key(key: &str, token: &str) -> bool {
    let (a, b) = (key.as_bytes(), token.as_bytes());
    !a.is_empty()
        && a.len() == b.len()
        && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

// ------------------------------------------------------------ live state ----

/// A listener that could not start (`osc`, `tcp` → why).
static ERRORS: LazyLock<Mutex<BTreeMap<String, String>>> = LazyLock::new(Default::default);

pub fn set_error(which: &str, e: Option<String>) {
    if let Ok(mut m) = ERRORS.lock() {
        let changed = match e {
            Some(e) => m.insert(which.into(), e.clone()).as_ref() != Some(&e),
            None => m.remove(which).is_some(),
        };
        if changed {
            poke_core();
        }
    }
}

fn errors() -> BTreeMap<String, String> {
    ERRORS.lock().map(|m| m.clone()).unwrap_or_default()
}

/// A state variable now.
#[derive(Debug, Clone, PartialEq)]
pub struct Var {
    pub id: String,
    pub decl: &'static str,
    pub scope: String,
    pub value: String,
    pub osc: String,
}

/// A word for variable ids and OSC addresses: lower-case letters, digits, `_`.
fn word(s: &str) -> String {
    let w: String = s
        .trim()
        .to_lowercase()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect();
    let w = w.trim_matches('_').to_string();
    if w.is_empty() {
        "_".into()
    } else {
        w
    }
}

/// The variables of a status (`GET /api/v1/status`): per channel, then per
/// zone. Declared in strata-app.toml (`[[api.vars]]`).
pub fn vars(status: &Value) -> Vec<Var> {
    let mut out = Vec::new();
    let text = |v: &Value| v.as_str().unwrap_or_default().to_string();
    for c in status["channels"].as_array().into_iter().flatten() {
        let (cid, cname) = (word(c["id"].as_str().unwrap_or_default()), text(&c["name"]));
        let zones: Vec<&Value> = c["zones"].as_array().into_iter().flatten().collect();
        let on_air: Vec<String> = zones
            .iter()
            .filter(|z| z["onAir"].as_bool() == Some(true))
            .filter_map(|z| {
                z["item"]["name"]
                    .as_str()
                    .or(z["template"]["name"].as_str())
            })
            .map(str::to_string)
            .collect();
        let mut put = |decl: &'static str, suffix: &str, value: String| {
            out.push(Var {
                id: format!("{cid}_{}", suffix.replace('/', "_")),
                decl,
                scope: cname.clone(),
                value,
                osc: format!("/strata/state/{cid}/{suffix}"),
            })
        };
        put("{channel}_project", "project", text(&c["project"]["name"]));
        put("{channel}_next", "next", text(&c["next"]["name"]));
        put("{channel}_onair", "onair", on_air.join(", "));
        put(
            "{channel}_live",
            "live",
            if on_air.is_empty() { "0" } else { "1" }.into(),
        );
        put(
            "{channel}_ok",
            "ok",
            if c["health"]["ok"].as_bool() == Some(false) {
                "0"
            } else {
                "1"
            }
            .into(),
        );
        for z in zones {
            let zid = word(z["id"].as_str().unwrap_or_default());
            let item = z["item"]["name"]
                .as_str()
                .or(z["template"]["name"].as_str())
                .filter(|_| z["onAir"].as_bool() == Some(true))
                .unwrap_or_default();
            put(
                "{channel}_{zone}_onair",
                &format!("{zid}/onair"),
                item.into(),
            );
            put(
                "{channel}_{zone}_countdown",
                &format!("{zid}/countdown"),
                z["countdown"]["seconds"]
                    .as_u64()
                    .map(|n| n.to_string())
                    .unwrap_or_default(),
            );
        }
    }
    out
}

/// The last variables (made by the feedback task).
static VARS: LazyLock<Mutex<Vec<Var>>> = LazyLock::new(Default::default);

/// `GET /strata/api/state`.
pub async fn state(s: &Shared) -> Value {
    let known = VARS.lock().map(|v| v.clone()).unwrap_or_default();
    let vars = if known.is_empty() {
        let st = super::status::status(s, None, None).await;
        vars(&serde_json::to_value(&st).unwrap_or_default())
    } else {
        known
    };
    let mut channels: Vec<(String, String)> = s
        .channel_infos()
        .await
        .into_iter()
        .map(|c| (c.id, c.name))
        .collect();
    channels.sort_by(|a, b| a.1.cmp(&b.1));
    json!({
        "clients": super::clients(),
        "errors": errors(),
        "devices": [],
        "vars": vars.iter().map(|v| json!({
            "id": v.id, "decl": v.decl, "scope": v.scope, "value": v.value, "osc": v.osc,
        })).collect::<Vec<_>>(),
        "choices": {
            "channel": channels.iter().map(|(id, name)| json!({ "value": id, "label": name })).collect::<Vec<_>>(),
        },
    })
}

/// Tells the Core the live state changed (at most once a second).
pub fn poke_core() {
    static LAST: Mutex<Option<Instant>> = Mutex::new(None);
    static PENDING: Mutex<bool> = Mutex::new(false);
    if from_core().is_none() {
        return;
    }
    let wait = {
        let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
        let since = last.map(|t| t.elapsed()).unwrap_or(Duration::MAX);
        if since >= Duration::from_secs(1) {
            *last = Some(Instant::now());
            Duration::ZERO
        } else {
            let mut p = PENDING.lock().unwrap_or_else(|e| e.into_inner());
            if *p {
                return;
            }
            *p = true;
            Duration::from_secs(1) - since
        }
    };
    std::thread::spawn(move || {
        if !wait.is_zero() {
            std::thread::sleep(wait);
            *PENDING.lock().unwrap_or_else(|e| e.into_inner()) = false;
            *LAST.lock().unwrap_or_else(|e| e.into_inner()) = Some(Instant::now());
        }
        let app = crate::core::app_id();
        let path = format!("/api/control/{}/changed", crate::core::segment(&app));
        if let Err(e) = crate::core::core().post(&path, &json!({})) {
            tracing::debug!("{e}");
        }
    });
}

/// Where OSC feedback goes now (the Core's OSC on, with a target).
fn feedback_target() -> Option<String> {
    target_of(&from_core()?)
}

fn target_of(c: &FromCore) -> Option<String> {
    let p = c.proto("osc");
    (p.enabled && !p.feedback.trim().is_empty()).then(|| p.feedback.trim().to_string())
}

/// Follows the status: keeps the variables for the Core, sends the changed
/// ones over OSC to the feedback target, and tells the Core.
pub async fn feedback(s: Shared) {
    let mut w = super::Watcher::new(&s, None, None);
    let mut core = subscribe();
    let sock = UdpSocket::bind(("0.0.0.0", 0)).ok();
    let mut sent: HashMap<String, String> = HashMap::new();
    let mut target = feedback_target();
    loop {
        let json = tokio::select! {
            j = w.next() => match j { Some(j) => Some(j), None => break },
            r = core.changed() => {
                if r.is_err() {
                    break;
                }
                None
            }
        };
        let now_target = feedback_target();
        if now_target != target {
            // A new target gets every variable.
            sent.clear();
            target = now_target;
        }
        let Some(json) = json else { continue };
        let st: Value = serde_json::from_str(&json).unwrap_or_default();
        let list = vars(&st);
        let changed = VARS
            .lock()
            .map(|mut v| {
                let c = *v != list;
                *v = list.clone();
                c
            })
            .unwrap_or(false);
        if changed {
            poke_core();
        }
        if let (Some(t), Some(sock)) = (&target, &sock) {
            for v in &list {
                if sent.get(&v.id) == Some(&v.value) {
                    continue;
                }
                let msg = super::osc::encode(&v.osc, &[super::osc::Arg::Str(v.value.clone())]);
                if let Err(e) = sock.send_to(&msg, t.as_str()) {
                    tracing::debug!(target = t, "OSC feedback: {e}");
                    break;
                }
                sent.insert(v.id.clone(), v.value.clone());
            }
        }
    }
}

/// The address of an HTTP client, from `X-Forwarded-For` (the Core puts
/// the browser's there, after those of a relay of its machine): the last
/// one that is not this machine.
pub fn client_ip(headers: &axum::http::HeaderMap) -> Option<IpAddr> {
    let list: Vec<IpAddr> = headers
        .get("x-forwarded-for")
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default()
        .split(',')
        .filter_map(|v| v.trim().parse::<IpAddr>().ok())
        .map(|ip| ip.to_canonical())
        .collect();
    list.iter()
        .rev()
        .find(|ip| !ip.is_loopback())
        .or(list.last())
        .copied()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn control_from_the_core() {
        let rt = json!({ "control": {
            "enabled": true, "key": "sk_abc",
            "protocols": { "osc": { "enabled": true, "port": 8000, "allow": ["10.0.0.0/24"], "feedback": "10.0.0.31:12321" },
                           "tcp": { "enabled": false, "port": 9001 } } } });
        let c = parse(&rt).unwrap();
        let own = ControlConfig::default();
        let osc = pick(Some(&c), &own, "osc").unwrap();
        assert_eq!(
            (osc.port, osc.allow.as_slice()),
            (8000, &["10.0.0.0/24".to_string()][..])
        );
        assert!(pick(Some(&c), &own, "tcp").is_none());
        assert!(same_key(&c.key, "sk_abc") && !same_key(&c.key, "sk_abd") && !same_key(&c.key, ""));
        assert!(!same_key("", ""));
        assert_eq!(target_of(&c).as_deref(), Some("10.0.0.31:12321"));
        // The API off: nothing listens.
        let mut off = rt.clone();
        off["control"]["enabled"] = json!(false);
        let off = parse(&off).unwrap();
        assert!(pick(Some(&off), &own, "osc").is_none() && target_of(&off).is_none());
        // An older Core: Graphics' own settings.
        assert!(parse(&json!({ "app": "graphics" })).is_none());
        let own = ControlConfig {
            tcp_enabled: true,
            ..ControlConfig::default()
        };
        assert_eq!(pick(None, &own, "tcp").unwrap().port, 9001);
        assert!(pick(None, &own, "osc").is_none());
    }

    #[test]
    fn state_variables() {
        let st = json!({ "channels": [{
            "id": "Main", "name": "Principal", "project": { "id": "p", "name": "JT" }, "next": { "id": "i2", "name": "Météo" },
            "health": { "ok": true },
            "zones": [
                { "id": "lower", "onAir": true, "item": { "id": "i1", "name": "Bandeau" }, "countdown": { "seconds": 4 } },
                { "id": "bug", "onAir": false, "item": null, "template": null, "countdown": null },
            ] }] });
        let v = vars(&st);
        let get = |id: &str| v.iter().find(|x| x.id == id).map(|x| x.value.clone());
        assert_eq!(get("main_onair").as_deref(), Some("Bandeau"));
        assert_eq!(get("main_live").as_deref(), Some("1"));
        assert_eq!(get("main_next").as_deref(), Some("Météo"));
        assert_eq!(get("main_lower_countdown").as_deref(), Some("4"));
        assert_eq!(get("main_bug_onair").as_deref(), Some(""));
        let o = v.iter().find(|x| x.id == "main_lower_onair").unwrap();
        assert_eq!(
            (o.osc.as_str(), o.decl, o.scope.as_str()),
            (
                "/strata/state/main/lower/onair",
                "{channel}_{zone}_onair",
                "Principal"
            )
        );
        let mut h = axum::http::HeaderMap::new();
        h.insert("x-forwarded-for", "10.0.0.5, 127.0.0.1".parse().unwrap());
        assert_eq!(client_ip(&h), Some("10.0.0.5".parse().unwrap()));
        h.insert("x-forwarded-for", "127.0.0.1".parse().unwrap());
        assert_eq!(client_ip(&h), Some("127.0.0.1".parse().unwrap()));
        h.insert("x-forwarded-for", "10.0.0.5".parse().unwrap());
        assert_eq!(client_ip(&h), Some("10.0.0.5".parse().unwrap()));
    }
}
