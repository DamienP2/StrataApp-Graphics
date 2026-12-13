//! The tracked camera of a template (`Template::camera`): its layers fixed
//! to the set follow it, those behind the people are cut by the people it
//! sees; a template without one has no tracking and no cut out. On air, a
//! channel follows the cameras of the templates it has on air (several at
//! once: each graphic its own).
//!
//! Version 0.1.29 had one camera a channel (`ChannelConfig::old_camera`,
//! the templates' cameras moved there): put back once, at start, on the
//! templates of the project each channel plays that follow none (published
//! and drafts); then the channel's is cleared.
//!
//! The delay at the mixer was computed by older versions when not set
//! (`InputConfig::mixer`): it is now applied as it is set, and set once to
//! what was applied (`set_mixer`).

use std::collections::{BTreeMap, BTreeSet};

use cg_core::{ChannelState, Project};

use crate::config::{ChannelConfig, ServerConfig};
use crate::inputs::{InputConfig, InputKind, Method};
use crate::library::Library;

/// The cameras the templates of `p` follow.
pub fn of_project(p: &Project) -> BTreeSet<String> {
    p.templates.iter().filter_map(|t| t.camera.clone()).collect()
}

/// The cameras the graphics `st` has on air follow (taken, held or going out).
pub fn on_air(p: &Project, st: &ChannelState) -> BTreeSet<String> {
    let camera = |id: &str| p.template(id).and_then(|t| t.camera.clone());
    st.layers
        .values()
        .flat_map(|it| std::iter::once(&it.template_id).chain(it.leaving.as_ref().map(|l| &l.item.template_id)))
        .filter_map(|id| camera(id))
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
pub fn applied_mixer(c: &InputConfig, channels: &[ChannelConfig], cams: &BTreeMap<String, BTreeSet<String>>) -> u32 {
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
    let people = if c.image.is_empty() || c.cut.method == Method::None {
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
        tracing::info!(camera = c.name, frames = n, "delay at the mixer set to the one applied");
        cfg.inputs[i].mixer = Some(n);
        changed = true;
    }
    changed
}

/// The cameras of the channels of older settings put on the templates of
/// the projects they play that follow none (projects saved), then cleared
/// from the channels (settings saved); whether anything changed.
pub fn migrate(cfg: &mut ServerConfig, library: &mut Library, data_dir: &std::path::Path) -> std::io::Result<bool> {
    let olds: Vec<(String, Option<String>, String)> = cfg
        .channels
        .iter()
        .filter_map(|c| Some((c.name.clone(), c.project_id.clone(), c.old_camera.clone()?)))
        .collect();
    if olds.is_empty() {
        return Ok(false);
    }
    // By project, the cameras of the channels playing it (the first channel first).
    let mut put: BTreeMap<String, String> = BTreeMap::new();
    for (name, project, camera) in &olds {
        let Some(pid) = project else {
            tracing::warn!(channel = name, camera, "camera of a channel playing no project: on no template");
            continue;
        };
        match put.get(pid) {
            Some(first) if first != camera => {
                tracing::warn!(channel = name, camera, kept = first, "another camera on a channel playing the same project: the first one kept");
            }
            Some(_) => {}
            None => {
                put.insert(pid.clone(), camera.clone());
            }
        }
    }
    for (pid, camera) in &put {
        let Some(p) = library.get(pid) else {
            continue;
        };
        let mut p = (*p).clone();
        let mut n = 0;
        for t in p.templates.iter_mut().chain(p.drafts.iter_mut()) {
            if t.camera.is_none() {
                t.camera = Some(camera.clone());
                n += 1;
            }
        }
        if n > 0 {
            tracing::info!(project = p.name, camera, templates = n, "camera of the channel put on its templates");
            library.save(p)?;
        }
    }
    for c in &mut cfg.channels {
        c.old_camera = None;
    }
    cfg.save(data_dir)?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_delay_at_the_mixer_applied_becomes_the_one_set() {
        let mut cfg = ServerConfig::default();
        let cam = |id: &str, extra: serde_json::Value| -> InputConfig {
            let mut v = serde_json::json!({"id": id, "name": id, "kind": "tracking"});
            v.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
            serde_json::from_value(v).unwrap()
        };
        cfg.inputs = vec![
            // Tracking only, drawn two frames ahead: 3.
            cam("fr7", serde_json::json!({})),
            // Its own delay counts.
            cam("late", serde_json::json!({"delay": 2})),
            // Its people found (the built-in model at first): 1 + ceil(2 + 0.8) = 4.
            cam("am7", serde_json::json!({"image": "sdi-1"})),
            // The empty set's model, three frames ahead: 1 + ceil(3 + 2) = 6.
            cam("plate", serde_json::json!({"image": "sdi-2", "cut": {"method": "plate"}})),
            // Nobody cut out: tracking only.
            cam("none", serde_json::json!({"image": "sdi-3", "cut": {"method": "none"}})),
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
        assert_eq!(got, vec![Some(3), Some(1), Some(4), Some(6), Some(3), Some(7)]);
        // Saved as set: nothing more to do, read back the same.
        assert!(!set_mixer(&mut cfg, &cams));
        let again: ServerConfig = serde_json::from_value(serde_json::to_value(&cfg).unwrap()).unwrap();
        assert_eq!(again.inputs[3].mixer, Some(6));
    }

    /// The cameras of the graphics on air: each its template's (none: none).
    #[test]
    fn each_graphic_follows_its_templates_camera() {
        let mut p: Project = serde_json::from_value(serde_json::json!({
            "id": "show", "name": "Show", "width": 1920, "height": 1080,
            "frameRate": {"num": 25, "den": 1}, "templates": []
        }))
        .unwrap();
        for (id, cam) in [("a", Some("fr7")), ("b", Some("am7")), ("c", None)] {
            let mut t = cg_core::Template::blank(id, "lower", 25.0);
            t.id = id.into();
            t.camera = cam.map(Into::into);
            p.templates.push(t);
        }
        assert_eq!(of_project(&p), BTreeSet::from(["am7".to_string(), "fr7".into()]));
        let mut st = ChannelState::default();
        let item = |t: &str| -> cg_core::PlayoutItem {
            serde_json::from_value(serde_json::json!({"templateId": t, "data": {}, "frame": 0.0, "target": 0.0, "phase": "holding"})).unwrap()
        };
        st.layers.insert(1, item("c"));
        assert!(on_air(&p, &st).is_empty());
        st.layers.insert(2, item("a"));
        assert_eq!(on_air(&p, &st), BTreeSet::from(["fr7".to_string()]));
    }

    /// 0.1.29: the channel's camera, put back on the templates of the
    /// project it plays that follow none; then cleared, once.
    #[test]
    fn the_channels_camera_goes_back_to_its_templates_once() {
        let dir = std::env::temp_dir().join(format!("cg-cameras-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut lib = Library::load(&dir).unwrap();
        let mut p: cg_core::Project = serde_json::from_value(serde_json::json!({
            "id": "show", "name": "Show", "width": 1920, "height": 1080,
            "frameRate": {"num": 25, "den": 1}, "templates": []
        }))
        .unwrap();
        p.templates.push(cg_core::Template::blank("Band", "lower", 25.0));
        let mut own = cg_core::Template::blank("Wall", "full", 25.0);
        own.camera = Some("am7".into());
        p.templates.push(own);
        lib.save(p).unwrap();
        let mut cfg = ServerConfig::default();
        cfg.channels = vec![
            serde_json::from_value(serde_json::json!({
                "id": "news", "name": "News", "width": 1920, "height": 1080,
                "frameRate": {"num": 25, "den": 1}, "projectId": "show", "camera": "fr7", "cameras": ["am7"]
            }))
            .unwrap(),
            serde_json::from_value(serde_json::json!({
                "id": "sport", "name": "Sport", "width": 1920, "height": 1080,
                "frameRate": {"num": 25, "den": 1}, "projectId": "show", "camera": "cam9"
            }))
            .unwrap(),
        ];
        assert!(migrate(&mut cfg, &mut lib, &dir).unwrap());
        let cams: Vec<Option<String>> = lib.get("show").unwrap().templates.iter().map(|t| t.camera.clone()).collect();
        // The first channel's; a template's own kept.
        assert_eq!(cams, vec![Some("fr7".to_string()), Some("am7".into())]);
        assert!(cfg.channels.iter().all(|c| c.old_camera.is_none()));
        // Never written again: read back, nothing more to move.
        let json = serde_json::to_value(&cfg.channels[0]).unwrap();
        assert!(json.get("camera").is_none() && json.get("cameras").is_none());
        let mut again = Library::load(&dir).unwrap();
        let mut cfg2 = ServerConfig::load(&dir);
        assert!(cfg2.channels.iter().all(|c| c.old_camera.is_none()));
        assert!(!migrate(&mut cfg2, &mut again, &dir).unwrap());
        assert_eq!(by_project(&again).get("show"), Some(&BTreeSet::from(["am7".to_string(), "fr7".into()])));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
