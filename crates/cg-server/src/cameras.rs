//! The tracked cameras of a project: each template chooses its own
//! (`Template::track`), fixed to the set it films (tracking) and cut where
//! it sees people (mask). How it cuts its people out is the camera's own
//! (`InputConfig::cut`, the Cameras page). On air, a channel follows the
//! cameras of its graphics on air.
//!
//! The delay at the mixer was computed by older versions when not set
//! (`InputConfig::mixer`): it is now applied as it is set, and set once to
//! what was applied (`set_mixer`).

use std::collections::{BTreeMap, BTreeSet};

use cg_core::{ChannelState, Project};

use crate::config::{ChannelConfig, ServerConfig};
use crate::inputs::{InputConfig, InputKind};
use crate::library::Library;

/// The cameras the templates of `p` use (tracking or mask).
pub fn of_project(p: &Project) -> BTreeSet<String> {
    p.templates
        .iter()
        .filter_map(|t| t.track.camera())
        .map(String::from)
        .collect()
}

/// The cameras the graphics `st` has on air use (taken, held or going out).
pub fn on_air(p: &Project, st: &ChannelState) -> BTreeSet<String> {
    st.layers
        .values()
        .flat_map(|it| {
            std::iter::once(&it.template_id).chain(it.leaving.as_ref().map(|l| &l.item.template_id))
        })
        .filter_map(|id| p.template(id))
        .filter_map(|t| t.track.camera())
        .map(String::from)
        .collect()
}

/// The cameras the templates of each project follow (its id → them).
pub fn by_project(library: &Library) -> BTreeMap<String, BTreeSet<String>> {
    library
        .list()
        .map(|p| (p.id.clone(), of_project(p)))
        .filter(|(_, c)| !c.is_empty())
        .collect()
}

/// The delay at the mixer older versions applied to a camera whose delay was
/// not set: the frames the graphics drawn ahead need (a quarter of a frame
/// to spare), its people found as long as its method takes at first.
pub fn applied_mixer(
    c: &InputConfig,
    channels: &[ChannelConfig],
    cams: &BTreeMap<String, BTreeSet<String>>,
) -> u32 {
    // The channels playing a project with a template following it.
    let ahead = channels
        .iter()
        .filter(|ch| {
            ch.project_id
                .as_ref()
                .and_then(|p| cams.get(p))
                .is_some_and(|c2| c2.contains(&c.id))
        })
        .map(|ch| ch.render_ahead.clamp(1, 4))
        .max()
        .unwrap_or(2) as f64;
    let tracking = ((ahead + 0.25).ceil() as u32).saturating_sub(c.delay);
    let people = if c.image.is_empty() {
        0
    } else {
        1 + (ahead + crate::people::guess(c.cut.method)).ceil().max(1.0) as u32
    };
    tracking.max(people)
}

/// The tracked cameras without a delay at the mixer take the one applied
/// until now (older settings, a camera just added); whether any did.
pub fn set_mixer(cfg: &mut ServerConfig, cams: &BTreeMap<String, BTreeSet<String>>) -> bool {
    let mut changed = false;
    for i in 0..cfg.inputs.len() {
        let c = &cfg.inputs[i];
        if c.kind != InputKind::Tracking || c.mixer.is_some() {
            continue;
        }
        let n = applied_mixer(c, &cfg.channels, cams);
        tracing::info!(
            camera = c.name,
            frames = n,
            "delay at the mixer set to the one applied"
        );
        cfg.inputs[i].mixer = Some(n);
        changed = true;
    }
    changed
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_delay_at_the_mixer_applied_becomes_the_one_set() {
        let mut cfg = ServerConfig::default();
        let cam = |id: &str, extra: serde_json::Value| -> InputConfig {
            let mut v = serde_json::json!({"id": id, "name": id, "kind": "tracking"});
            v.as_object_mut()
                .unwrap()
                .extend(extra.as_object().unwrap().clone());
            serde_json::from_value(v).unwrap()
        };
        cfg.inputs = vec![
            // Tracking only, drawn two frames ahead: 3.
            cam("fr7", serde_json::json!({})),
            // Its own delay counts.
            cam("late", serde_json::json!({"delay": 2})),
            // Its people found by the AI: 1 + ceil(2 + 1) = 4.
            cam("am7", serde_json::json!({"image": "sdi-1"})),
            // The empty set's model, three frames ahead: 1 + ceil(3 + 2) = 6.
            cam(
                "plate",
                serde_json::json!({"image": "sdi-2", "cut": {"method": "plate"}}),
            ),
            // Nobody cut out, in older settings: the AI now.
            cam(
                "none",
                serde_json::json!({"image": "sdi-3", "cut": {"method": "none"}}),
            ),
            // Set already: kept.
            cam("set", serde_json::json!({"mixer": 7})),
        ];
        // A channel playing a project with a template following « plate ».
        cfg.channels = vec![serde_json::from_value(serde_json::json!({
            "id": "news", "name": "News", "width": 1920, "height": 1080,
            "frameRate": {"num": 50, "den": 1}, "projectId": "show", "renderAhead": 3
        }))
        .unwrap()];
        let cams = BTreeMap::from([("show".to_string(), BTreeSet::from(["plate".to_string()]))]);
        assert!(set_mixer(&mut cfg, &cams));
        let got: Vec<Option<u32>> = cfg.inputs.iter().map(|i| i.mixer).collect();
        assert_eq!(
            got,
            vec![Some(3), Some(1), Some(4), Some(6), Some(4), Some(7)]
        );
        // Saved as set: nothing more to do, read back the same.
        assert!(!set_mixer(&mut cfg, &cams));
        let again: ServerConfig =
            serde_json::from_value(serde_json::to_value(&cfg).unwrap()).unwrap();
        assert_eq!(again.inputs[3].mixer, Some(6));
    }

    /// The cameras of the graphics on air: those of their templates that use them.
    #[test]
    fn each_graphic_uses_its_templates_camera() {
        let mut p: Project = serde_json::from_value(serde_json::json!({
            "id": "show", "name": "show", "width": 1920, "height": 1080,
            "frameRate": {"num": 25, "den": 1}, "templates": []
        }))
        .unwrap();
        for (id, cam, on) in [("a", "fr7", true), ("b", "am7", true), ("c", "pt1", false)] {
            let mut t = cg_core::Template::blank(id, "lower", 25.0);
            t.id = id.into();
            t.track.camera = Some(cam.into());
            t.track.mask = on;
            p.templates.push(t);
        }
        assert_eq!(
            of_project(&p),
            BTreeSet::from(["fr7".to_string(), "am7".to_string()])
        );
        let mut st = ChannelState::default();
        assert!(on_air(&p, &st).is_empty());
        let item = |t: &str| -> cg_core::PlayoutItem {
            serde_json::from_value(serde_json::json!({"templateId": t, "data": {}, "frame": 0.0, "target": 0.0, "phase": "holding"})).unwrap()
        };
        st.layers.insert(2, item("a"));
        st.layers.insert(3, item("c"));
        assert_eq!(on_air(&p, &st), BTreeSet::from(["fr7".to_string()]));
    }
}
