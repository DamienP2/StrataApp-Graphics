//! The video inputs of Graphics are the sources Strata Core gives it (Core ›
//! Graphics › Access): one input per source, kept in step. Camera tracking
//! inputs stay Graphics' own.
//!
//! The sources chosen one by one are all read. « All the sources » makes every
//! source of the Core an input, read only once it is wired in a channel (as
//! its background or one of its sources) or is the picture of a tracked
//! camera, not to read them all for nothing.

use std::collections::HashSet;
use std::sync::Mutex;
use std::time::Duration;

use crate::{
    config::ServerConfig,
    inputs::{InputConfig, InputKind},
    state::Shared,
};

/// What the Core gives: its sources (key, label), and whether they were
/// chosen one by one (else: all of them).
#[derive(Clone, Debug, PartialEq)]
pub struct Given {
    pub sources: Vec<(String, String)>,
    pub chosen: bool,
}

/// The last answer of the Core (None: not known yet, nothing is changed).
fn last() -> std::sync::MutexGuard<'static, Option<Given>> {
    static L: Mutex<Option<Given>> = Mutex::new(None);
    L.lock().unwrap_or_else(|e| e.into_inner())
}

fn fnv(s: &str) -> u32 {
    s.bytes().fold(0x811c9dc5u32, |h, b| {
        (h ^ b as u32).wrapping_mul(0x0100_0193)
    })
}

/// The inputs as the Core gives them. True when something changed.
pub fn follow(cfg: &mut ServerConfig, g: &Given) -> bool {
    let before = cfg.inputs.clone();
    let pictures = cfg
        .inputs
        .iter()
        .filter(|i| i.enabled && i.kind == InputKind::Tracking && !i.image.is_empty())
        .map(|i| i.image.clone());
    let wired: HashSet<String> = cfg
        .channels
        .iter()
        .flat_map(|c| c.background.iter().chain(c.sources.iter()).cloned())
        .chain(pictures)
        .collect();
    let mut seen = HashSet::new();
    cfg.inputs.retain(|i| {
        i.kind != InputKind::Core
            || (g.sources.iter().any(|(k, _)| *k == i.core_source)
                && seen.insert(i.core_source.clone()))
    });
    for (key, label) in &g.sources {
        if let Some(i) = cfg
            .inputs
            .iter_mut()
            .find(|i| i.kind == InputKind::Core && i.core_source == *key)
        {
            i.name = label.clone();
            continue;
        }
        let mut id = format!("core-{:08x}", fnv(key));
        while cfg.inputs.iter().any(|i| i.id == id) {
            id.push('x');
        }
        let mut i: InputConfig = serde_json::from_value(serde_json::json!({ "name": label }))
            .expect("an input with defaults");
        i.id = id;
        i.kind = InputKind::Core;
        i.core_source = key.clone();
        cfg.inputs.push(i);
    }
    for i in cfg.inputs.iter_mut().filter(|i| i.kind == InputKind::Core) {
        i.enabled = g.chosen || wired.contains(&i.id);
    }
    cfg.inputs != before
}

/// The settings saved from a page: its inputs as the Core gives them.
pub fn apply_known(cfg: &mut ServerConfig) {
    if let Some(g) = last().clone() {
        follow(cfg, &g);
    }
}

/// What the Core gives now.
fn ask() -> Result<Given, String> {
    let core = crate::core::core();
    let list = core.sources()?;
    let app = crate::core::app_id();
    let rt = core.get(&format!("/api/apps/{}/runtime", crate::core::segment(&app)))?;
    // The control surfaces and the API, as the Core sets them.
    crate::apiv1::ctl::set_from_runtime(&rt);
    // The limit of the media space.
    crate::space::set_from_runtime(&rt);
    // The model cutting the people out.
    crate::people_ai::set_from_runtime(&rt);
    let chosen = rt["appSources"].as_array().is_some_and(|a| !a.is_empty());
    let sources = list
        .sources
        .iter()
        .filter(|s| s.video.is_some() && s.way != "out")
        .map(|s| (s.key.clone(), s.label.clone()))
        .collect();
    Ok(Given { sources, chosen })
}

/// Every 10 s (and when the Core says something changed): the inputs follow.
pub async fn run(s: Shared) {
    loop {
        match tokio::task::spawn_blocking(ask).await {
            Ok(Ok(g)) => {
                let fresh = last().as_ref() != Some(&g);
                *last() = Some(g.clone());
                if fresh {
                    update(&s, &g).await;
                }
            }
            Ok(Err(e)) => tracing::debug!("sources of the Core: {e}"),
            Err(e) => tracing::debug!("sources of the Core: {e}"),
        }
        tokio::select! {
            _ = tokio::time::sleep(Duration::from_secs(10)) => {}
            _ = s.access_changed.notified() => {}
        }
    }
}

async fn update(s: &Shared, g: &Given) {
    let dir = s.data_dir.clone();
    let before = match tokio::task::spawn_blocking(move || ServerConfig::load(&dir)).await {
        Ok(c) => c,
        Err(_) => return,
    };
    let mut cfg = before.clone();
    if !follow(&mut cfg, g) {
        return;
    }
    let saved = cfg.clone();
    let dir = s.data_dir.clone();
    match tokio::task::spawn_blocking(move || saved.save(&dir)).await {
        Ok(Ok(())) => {}
        Ok(Err(e)) => return tracing::warn!("inputs from the Core not saved: {e}"),
        Err(_) => return,
    }
    match crate::reconfig::plan(&before, &cfg) {
        crate::reconfig::Plan::Restart => s.restart.notify_one(),
        crate::reconfig::Plan::InPlace { inputs, channels } => {
            crate::reconfig::apply(s, &cfg, inputs, &channels)
        }
    }
    s.changed("config");
    tracing::info!("video inputs: {} source(s) of the Core", g.sources.len());
}

#[cfg(test)]
mod tests {
    use super::*;

    fn given(keys: &[&str], chosen: bool) -> Given {
        Given {
            sources: keys
                .iter()
                .map(|k| (k.to_string(), k.to_uppercase()))
                .collect(),
            chosen,
        }
    }

    #[test]
    fn inputs_follow_the_sources_of_the_core() {
        let mut cfg: ServerConfig =
            serde_json::from_value(serde_json::json!({ "name": "t", "channels": [] })).unwrap();
        assert!(follow(&mut cfg, &given(&["sdi/a/1", "ndi-in/b"], true)));
        assert_eq!(cfg.inputs.len(), 2);
        let id = cfg.inputs[0].id.clone();
        // The same answer again: nothing changes, the ids stay.
        assert!(!follow(&mut cfg, &given(&["sdi/a/1", "ndi-in/b"], true)));
        // A source taken back: its input goes; the other keeps its id.
        assert!(follow(&mut cfg, &given(&["sdi/a/1"], true)));
        assert_eq!(cfg.inputs.len(), 1);
        assert_eq!(cfg.inputs[0].id, id);
        assert!(cfg.inputs[0].enabled);
        // All the sources: an input not wired is not read.
        follow(&mut cfg, &given(&["sdi/a/1", "ndi-in/b"], false));
        assert!(cfg.inputs.iter().all(|i| !i.enabled));
    }

    #[test]
    fn the_picture_of_a_tracked_camera_is_read() {
        let mut cfg: ServerConfig =
            serde_json::from_value(serde_json::json!({ "name": "t", "channels": [] })).unwrap();
        follow(&mut cfg, &given(&["sdi/a/1", "ndi-in/b"], false));
        let image = cfg.inputs[0].id.clone();
        let mut cam: InputConfig =
            serde_json::from_value(serde_json::json!({ "name": "Cam", "kind": "tracking" }))
                .unwrap();
        cam.id = "input-1".into();
        cam.image = image.clone();
        cfg.inputs.push(cam);
        assert!(follow(&mut cfg, &given(&["sdi/a/1", "ndi-in/b"], false)));
        let on: Vec<&str> = cfg
            .inputs
            .iter()
            .filter(|i| i.kind == InputKind::Core && i.enabled)
            .map(|i| i.id.as_str())
            .collect();
        assert_eq!(on, [image.as_str()]);
        // The camera switched off: its picture is no longer read.
        cfg.inputs
            .iter_mut()
            .find(|i| i.id == "input-1")
            .unwrap()
            .enabled = false;
        assert!(follow(&mut cfg, &given(&["sdi/a/1", "ndi-in/b"], false)));
        assert!(cfg
            .inputs
            .iter()
            .filter(|i| i.kind == InputKind::Core)
            .all(|i| !i.enabled));
    }
}
