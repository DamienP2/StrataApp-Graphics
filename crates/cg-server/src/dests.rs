//! The destinations of Strata Core the channels are sent to (SDI, ST 2110,
//! NDI, streams): each enabled one is given its picture's flows (the fill,
//! and the key when it takes one), and given back when it is no longer
//! wanted. Checked every few seconds against what the Core says, so a Core
//! restarted, or a destination changed in the Core, comes back on its own.
//!
//! The Core gives the outputs: each picture of a channel is a channel of the
//! Core (`/strata/outputs`: the program's id for its main picture,
//! `<program>/<rendition>` for the others), which takes its outputs there.
//! The pictures' `outputs.core` follow what the Core says (`follow`); only
//! the key (fill + key) is set here. An output reserved before the channels
//! (no channel yet) stays as it was until the Core takes it over.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Mutex;
use std::time::Duration;

use serde_json::{json, Value};

use crate::config::{CoreOutputConfig, OutputsConfig, ServerConfig};
use crate::state::Shared;

/// The channel of the Core of a picture.
pub fn channel_of(program: &str, picture: &str) -> String {
    if picture == "main" {
        program.to_string()
    } else {
        format!("{program}/{picture}")
    }
}

/// `GET /strata/outputs`: every picture of every channel, with the outputs
/// it sends now (taken over by the Core).
pub fn channels(cfg: &ServerConfig) -> Vec<Value> {
    cfg.channels
        .iter()
        .flat_map(|ch| {
            ch.pictures().into_iter().map(move |(picture, _, _, outputs)| {
                let name = match ch.renditions.iter().find(|r| r.id == picture) {
                    Some(r) => format!("{} · {}", ch.name, r.name),
                    None => ch.name.clone(),
                };
                let sent: Vec<&str> = outputs
                    .core
                    .iter()
                    .filter(|o| o.enabled)
                    .map(|o| o.destination.as_str())
                    .collect();
                json!({ "id": channel_of(&ch.id, picture), "name": name, "many": true, "outputs": sent })
            })
        })
        .collect()
}

/// The last list of the Core (what `follow` applies to the settings saved
/// from the outputs page).
fn known() -> std::sync::MutexGuard<'static, Option<Vec<Value>>> {
    static K: Mutex<Option<Vec<Value>>> = Mutex::new(None);
    K.lock().unwrap_or_else(|e| e.into_inner())
}

/// What the Core said last, applied to `cfg` (nothing when it was not read yet).
pub fn apply_known(cfg: &mut ServerConfig) {
    if let Some(l) = known().clone() {
        follow(cfg, &l);
    }
}

/// The pictures' destinations of the Core made what the Core says: a
/// destination given to a channel is in that picture (on, its key kept), one
/// no longer given is gone; one reserved without a channel stays as it is.
/// Whether something changed.
pub fn follow(cfg: &mut ServerConfig, listed: &[Value]) -> bool {
    // Destination → (its channel, its name, it takes a key).
    let given: BTreeMap<&str, (&str, &str, bool)> = listed
        .iter()
        .filter_map(|d| {
            let id = d["id"].as_str()?;
            Some((
                id,
                (
                    d["channel"].as_str().unwrap_or(""),
                    d["name"].as_str().unwrap_or(id),
                    d["alpha"].as_bool() == Some(true),
                ),
            ))
        })
        .collect();
    let mut changed = false;
    // Out of the pictures where they no longer are (kept to be put back).
    let mut out: BTreeMap<String, CoreOutputConfig> = BTreeMap::new();
    for ch in &mut cfg.channels {
        let program = ch.id.clone();
        let mut lists: Vec<(String, &mut OutputsConfig)> = vec![("main".into(), &mut ch.outputs)];
        lists.extend(
            ch.renditions
                .iter_mut()
                .map(|r| (r.id.clone(), &mut r.outputs)),
        );
        lists.push((String::new(), &mut ch.unwired));
        for (picture, o) in lists {
            let here = channel_of(&program, &picture);
            let (keep, gone): (Vec<_>, Vec<_>) =
                std::mem::take(&mut o.core).into_iter().partition(|x| {
                    match given.get(x.destination.as_str()) {
                        None => false,
                        Some((c, ..)) => c.is_empty() || (!picture.is_empty() && *c == here),
                    }
                });
            o.core = keep;
            for x in gone {
                changed = true;
                out.insert(x.destination.clone(), x);
            }
        }
    }
    for (dest, (channel, name, alpha)) in &given {
        if channel.is_empty() {
            continue;
        }
        let Some(ch) = cfg.channels.iter_mut().find(|c| {
            *channel == c.id
                || c.renditions
                    .iter()
                    .any(|r| *channel == channel_of(&c.id, &r.id))
        }) else {
            continue;
        };
        // A new one: an id no destination of the channel has (nor one put back after).
        let mut taken: BTreeSet<String> = out.values().map(|x| x.id.clone()).collect();
        for (_, _, _, o) in ch.pictures() {
            taken.extend(o.ids().map(str::to_string));
        }
        taken.extend(ch.unwired.ids().map(str::to_string));
        let mut n = 1;
        while taken.contains(&format!("core-{n}")) {
            n += 1;
        }
        let o = if *channel == ch.id {
            &mut ch.outputs
        } else {
            let program = ch.id.clone();
            match ch
                .renditions
                .iter_mut()
                .find(|r| *channel == channel_of(&program, &r.id))
            {
                Some(r) => &mut r.outputs,
                None => continue,
            }
        };
        match o.core.iter_mut().find(|x| x.destination == *dest) {
            Some(x) => {
                if !x.enabled || x.name != *name {
                    x.enabled = true;
                    x.name = name.to_string();
                    changed = true;
                }
            }
            None => {
                let mut x = out.remove(*dest).unwrap_or(CoreOutputConfig {
                    id: format!("core-{n}"),
                    enabled: true,
                    name: String::new(),
                    destination: dest.to_string(),
                    key: *alpha,
                });
                x.enabled = true;
                x.name = name.to_string();
                o.core.push(x);
                changed = true;
                ch.ensure_ids();
            }
        }
    }
    changed
}

/// The outputs the Core changed: looked at now.
pub fn poke() {
    wake().notify_one();
}

fn wake() -> &'static tokio::sync::Notify {
    static W: std::sync::OnceLock<tokio::sync::Notify> = std::sync::OnceLock::new();
    W.get_or_init(tokio::sync::Notify::new)
}

/// What a destination should send: the fill flow and its key ("" = none).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Wanted {
    pub fill: String,
    pub key: String,
}

/// The destinations the channels want now, by id in the Core.
pub fn wanted(state: &Shared) -> BTreeMap<String, Wanted> {
    let mut out = BTreeMap::new();
    for ch in state.channels.values() {
        let cfg = ch.config.load();
        for (picture, _, _, outputs) in cfg.pictures() {
            let flows = crate::engine::flows_of(&cfg.id, picture);
            for o in outputs.core.iter().filter(|o| o.enabled) {
                out.insert(
                    o.destination.clone(),
                    Wanted {
                        fill: flows.fill.clone(),
                        key: if o.key {
                            flows.key.clone()
                        } else {
                            String::new()
                        },
                    },
                );
            }
        }
    }
    out
}

/// The destinations given a picture by this process.
fn started() -> std::sync::MutexGuard<'static, BTreeSet<String>> {
    static S: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());
    S.lock().unwrap_or_else(|e| e.into_inner())
}

/// The destinations Graphics may use, as the Core lists them (with what
/// each sends now).
pub fn list() -> Result<Vec<Value>, String> {
    let app = crate::core::app_id();
    let v = crate::core::core().get(&format!(
        "/api/apps/{}/destinations",
        crate::core::segment(&app)
    ))?;
    Ok(v["destinations"].as_array().cloned().unwrap_or_default())
}

fn start(id: &str, w: &Wanted) -> Result<(), String> {
    let app = crate::core::app_id();
    crate::core::core()
        .post(
            &format!(
                "/api/apps/{}/destinations/{}/start",
                crate::core::segment(&app),
                crate::core::segment(id)
            ),
            &json!({ "source": w.fill, "alpha": w.key }),
        )
        .map(drop)
}

fn stop(id: &str) -> Result<(), String> {
    let app = crate::core::app_id();
    crate::core::core()
        .post(
            &format!(
                "/api/apps/{}/destinations/{}/stop",
                crate::core::segment(&app),
                crate::core::segment(id)
            ),
            &json!({}),
        )
        .map(drop)
}

/// One pass: what is wanted started, what is no longer given back.
fn reconcile(want: &BTreeMap<String, Wanted>, listed: &[Value]) {
    let ours = format!("{}/", crate::core::app_id());
    let source_of = |id: &str| {
        listed
            .iter()
            .find(|d| d["id"] == id)
            .map(|d| d["source"].as_str().unwrap_or("").to_string())
    };
    for (id, w) in want {
        match source_of(id) {
            // Not (or no longer) allowed for Graphics in the Core.
            None => {
                started().remove(id);
            }
            Some(src) if src == w.fill && started().contains(id) => {}
            Some(_) => match start(id, w) {
                Ok(()) => {
                    tracing::info!("{} sent to the destination {id} of the Core", w.fill);
                    started().insert(id.clone());
                }
                Err(e) => tracing::warn!("destination {id}: {e}"),
            },
        }
    }
    // Given back: those this process started, and those a previous run left
    // sending a picture of Graphics.
    let gone: Vec<String> = listed
        .iter()
        .filter_map(|d| {
            let id = d["id"].as_str()?;
            let src = d["source"].as_str().unwrap_or("");
            let mine = started().contains(id) || src.starts_with(&ours);
            (mine && !want.contains_key(id) && !src.is_empty()).then(|| id.to_string())
        })
        .collect();
    for id in gone {
        match stop(&id) {
            Ok(()) => {
                tracing::info!("the destination {id} of the Core given back");
                started().remove(&id);
            }
            Err(e) => tracing::warn!("destination {id}: {e}"),
        }
    }
}

/// Keeps the pictures' outputs on what the Core gives, and the destinations
/// of the Core on what the channels want.
pub async fn run(state: Shared) {
    let mut changed = state.events.subscribe();
    loop {
        match tokio::task::spawn_blocking(list).await {
            Ok(Ok(listed)) => {
                *known() = Some(listed.clone());
                update(&state, &listed).await;
                let want = wanted(&state);
                let _ = tokio::task::spawn_blocking(move || reconcile(&want, &listed)).await;
            }
            Ok(Err(e)) => tracing::debug!("destinations of the Core: {e}"),
            Err(_) => {}
        }
        tokio::select! {
            _ = tokio::time::sleep(Duration::from_secs(5)) => {}
            _ = changed.recv() => {}
            _ = wake().notified() => {}
        }
    }
}

/// The settings follow the Core (saved, applied in place: the outputs on air go on).
async fn update(s: &Shared, listed: &[Value]) {
    let dir = s.data_dir.clone();
    let Ok(before) = tokio::task::spawn_blocking(move || ServerConfig::load(&dir)).await else {
        return;
    };
    let mut cfg = before.clone();
    if !follow(&mut cfg, listed) {
        return;
    }
    if let Err(e) = cfg.validate() {
        return tracing::warn!("outputs from the Core not applied: {e}");
    }
    let saved = cfg.clone();
    let dir = s.data_dir.clone();
    match tokio::task::spawn_blocking(move || saved.save(&dir)).await {
        Ok(Ok(())) => {}
        Ok(Err(e)) => return tracing::warn!("outputs from the Core not saved: {e}"),
        Err(_) => return,
    }
    match crate::reconfig::plan(&before, &cfg) {
        crate::reconfig::Plan::Restart => s.restart.notify_one(),
        crate::reconfig::Plan::InPlace { inputs, channels } => {
            crate::reconfig::apply(s, &cfg, inputs, &channels)
        }
    }
    s.changed("config");
    tracing::info!("outputs: as the Core gives them");
}

/// The destinations still sending a picture of Graphics, given back as the
/// plugin stops.
pub fn give_back_all() {
    let ids: Vec<String> = started().iter().cloned().collect();
    for id in ids {
        let _ = stop(&id);
    }
    started().clear();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg() -> ServerConfig {
        let mut c = ServerConfig::default();
        c.channels = vec![serde_json::from_value(json!({
            "id": "a", "name": "Plateau", "width": 1920, "height": 1080,
            "frameRate": {"num": 25, "den": 1},
            "outputs": {"core": [
                {"id": "core-1", "name": "SDI 1", "destination": "sdi:0/1", "key": false},
                {"id": "core-2", "name": "Off", "destination": "ndi:off", "enabled": false},
            ]},
            "renditions": [{"id": "v", "name": "9:16", "width": 1080, "height": 1920}]
        }))
        .unwrap()];
        c.normalize();
        c
    }

    #[test]
    fn the_pictures_are_the_channels_of_the_core() {
        let l = channels(&cfg());
        assert_eq!(l.len(), 2);
        assert_eq!(l[0]["id"], "a");
        assert_eq!(l[0]["outputs"], json!(["sdi:0/1"]));
        assert_eq!(l[1]["id"], "a/v");
        assert_eq!(l[1]["name"], "Plateau · 9:16");
        assert_eq!(l[1]["many"], true);
    }

    #[test]
    fn outputs_follow_the_core() {
        let mut c = cfg();
        // Reserved before the channels: as it was.
        let before = vec![
            json!({"id": "sdi:0/1", "name": "SDI 1", "channel": ""}),
            json!({"id": "ndi:off", "name": "Off", "channel": ""}),
        ];
        assert!(!follow(&mut c, &before));
        // Taken over, then moved to the 9:16 picture: its key kept.
        let moved = vec![
            json!({"id": "sdi:0/1", "name": "SDI 1", "channel": "a/v"}),
            json!({"id": "ndi:new", "name": "NDI", "channel": "a", "alpha": true}),
        ];
        assert!(follow(&mut c, &moved));
        let ch = &c.channels[0];
        assert_eq!(ch.outputs.core.len(), 1);
        assert_eq!(ch.outputs.core[0].destination, "ndi:new");
        assert!(ch.outputs.core[0].key && ch.outputs.core[0].enabled);
        let v = &ch.renditions[0].outputs.core;
        assert_eq!(
            (v[0].destination.as_str(), v[0].key, v[0].id.as_str()),
            ("sdi:0/1", false, "core-1")
        );
        assert!(c.validate().is_ok());
        assert!(!follow(&mut c, &moved));
        // No longer given: gone.
        assert!(follow(&mut c, &[]));
        assert!(c.channels[0].pictures().iter().all(|p| p.3.core.is_empty()));
    }
}
