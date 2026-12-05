//! The destinations of Strata Core the channels are sent to (SDI, ST 2110,
//! NDI, streams): each enabled one is given its picture's flows (the fill,
//! and the key when it takes one), and given back when it is no longer
//! wanted. Checked every few seconds against what the Core says, so a Core
//! restarted, or a destination changed in the Core, comes back on its own.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Mutex;
use std::time::Duration;

use serde_json::{json, Value};

use crate::state::Shared;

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
                        key: if o.key { flows.key.clone() } else { String::new() },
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
fn reconcile(want: &BTreeMap<String, Wanted>) {
    let ours = format!("{}/", crate::core::app_id());
    let listed = match list() {
        Ok(l) => l,
        Err(e) => {
            tracing::debug!("destinations of the Core: {e}");
            return;
        }
    };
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

/// Keeps the destinations of the Core on what the channels want.
pub async fn run(state: Shared) {
    let mut changed = state.events.subscribe();
    loop {
        let want = wanted(&state);
        let _ = tokio::task::spawn_blocking(move || reconcile(&want)).await;
        tokio::select! {
            _ = tokio::time::sleep(Duration::from_secs(5)) => {}
            _ = changed.recv() => {}
        }
    }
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
