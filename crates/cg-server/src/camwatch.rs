//! What goes wrong with a tracked camera a channel follows (one camera a
//! channel): its tracking no longer comes (its graphics held where it was
//! last seen), its picture no longer comes, the delay set at the mixer is
//! shorter than it needs, its people found otherwise than asked or not at
//! all (the layers behind them do as each says, `Layer::uncut`).
//!
//! Shown with each camera (`GET /api/inputs`, the Cameras page), with each
//! channel's health (control API), and written to the log once per cause
//! when it starts and when it ends (`watch`).

use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use serde::Serialize;

use crate::inputs::{InputConfig, InputKind, Method};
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

/// The cameras the channels follow (their id), as the engine runs them.
fn followed(s: &AppState) -> BTreeSet<String> {
    s.channels
        .values()
        .filter_map(|c| c.config.load().camera.clone())
        .collect()
}

/// What goes wrong with camera `c` now.
fn now(s: &AppState, c: &InputConfig, inputs: &[crate::inputs::InputStatus]) -> Now {
    let tracking = s.tracking.status().into_iter().find(|x| x.id == c.id);
    let people = s.people.status(&c.id);
    Now {
        tracking: tracking.as_ref().map(|t| t.live),
        image: !c.image.is_empty(),
        image_live: inputs.iter().any(|x| x.id == c.image && x.live),
        cut: !c.image.is_empty() && c.cut.method != Method::None,
        fallback: people.as_ref().is_some_and(|p| !p.fallback.is_empty() || p.fetch.is_some()),
        lost: s.people.lost(&c.id).unwrap_or(false),
        mixer: c.mixer.unwrap_or(0),
        need: s.tracking.ahead(&c.id).unwrap_or(0).max(s.people.need(&c.id).unwrap_or(0)),
    }
}

/// What goes wrong with each camera a channel follows (switched on).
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

/// The channels following each camera with graphics on air.
pub async fn on_air(s: &AppState) -> BTreeMap<String, Vec<String>> {
    let mut out: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for ch in s.channels.values() {
        let cfg = ch.config.load();
        let Some(cam) = cfg.camera.clone() else {
            continue;
        };
        if !ch.state.read().await.layers.is_empty() {
            out.entry(cam).or_default().push(cfg.id.clone());
        }
    }
    out
}

/// Writes to the log what starts going wrong, and what ends (once each).
pub async fn watch(s: crate::state::Shared) {
    let mut told: BTreeSet<(String, Cause)> = BTreeSet::new();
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
        assert_eq!(causes(&Now { tracking: Some(false), ..ok.clone() }), vec![Cause::Tracking]);
        assert_eq!(causes(&Now { need: 5, ..ok.clone() }), vec![Cause::Delay]);
        assert_eq!(causes(&Now { fallback: true, ..ok.clone() }), vec![Cause::Cut]);
        assert_eq!(causes(&Now { lost: true, ..ok.clone() }), vec![Cause::Cut]);
        // The picture lost: said once (not its people too).
        assert_eq!(causes(&Now { image_live: false, lost: true, ..ok.clone() }), vec![Cause::Picture]);
        // Nobody cut out: nothing about them.
        assert!(causes(&Now { cut: false, lost: true, ..ok.clone() }).is_empty());
        // Not received (off): nothing about its tracking.
        assert!(causes(&Now { tracking: None, ..ok }).is_empty());
    }
}
