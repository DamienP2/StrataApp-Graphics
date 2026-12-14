//! The tracked camera of a project (`Project::camera`, its tracking on):
//! the layers of all its templates fixed to the set follow it, those behind
//! the people are cut by the people it sees. How it cuts its people out is
//! the camera's own (`InputConfig::cut`, the Cameras page); what those
//! layers do while nobody is found is the project's (`ProjectTracking::uncut`).
//! Tracking off: no camera, no cut out. On air, a channel follows its
//! project's camera while it has graphics on air.
//!
//! Older versions chose the camera on each template (and, until 0.1.29, on
//! each channel, `ChannelConfig::old_camera`): moved once to the project
//! (`Project::migrate_tracking`, [`migrate_tracking`]). For a while the
//! project said how its people were cut out (`ProjectTracking::old_cut`):
//! put back once on its camera ([`migrate_cuts`]).
//!
//! The delay at the mixer was computed by older versions when not set
//! (`InputConfig::mixer`): it is now applied as it is set, and set once to
//! what was applied (`set_mixer`).

use std::collections::{BTreeMap, BTreeSet};

use cg_core::{ChannelState, CutMethod, CutProcessor, Project, ProjectCut};

use crate::config::{ChannelConfig, ServerConfig};
use crate::inputs::{Cut, InputConfig, InputKind, Method};
use crate::library::Library;
use crate::people_net::Processor;

/// The camera the templates of `p` follow (none while its tracking is off).
pub fn of_project(p: &Project) -> BTreeSet<String> {
    p.camera().map(String::from).into_iter().collect()
}

/// The camera the graphics `st` has on air follow (taken, held or going out).
pub fn on_air(p: &Project, st: &ChannelState) -> BTreeSet<String> {
    let airing = st
        .layers
        .values()
        .flat_map(|it| std::iter::once(&it.template_id).chain(it.leaving.as_ref().map(|l| &l.item.template_id)))
        .any(|id| p.template(id).is_some());
    p.camera().filter(|_| airing).map(String::from).into_iter().collect()
}

/// A camera's cut out as an older project said (its method and fine
/// settings), what was painted on the camera kept.
pub fn from_project(own: &Cut, p: &ProjectCut) -> Cut {
    Cut {
        method: match (p.on, p.method) {
            (false, _) => Method::None,
            (true, CutMethod::Auto) => Method::Auto,
            (true, CutMethod::Fine) => Method::Fine,
            (true, CutMethod::Plate) => Method::Plate,
        },
        processor: match p.processor {
            CutProcessor::Auto => Processor::Auto,
            CutProcessor::Gpu => Processor::Gpu,
            CutProcessor::Cpu => Processor::Cpu,
        },
        contour: if p.contour.is_finite() { p.contour.clamp(-10.0, 10.0) } else { 0.0 },
        edge: if p.edge.is_finite() { p.edge.clamp(0.0, 100.0) } else { 40.0 },
        steady: if p.steady.is_finite() { p.steady.clamp(0.0, 100.0) } else { 60.0 },
        shift: p.shift.clamp(-3, 3),
        ..own.clone()
    }
}

/// Older projects: their templates' cameras moved to the project, and the
/// cut out the project said forgotten (put on the camera at start-up,
/// [`migrate_cuts`]: a file imported, a version restored keep their
/// camera's); whether it changed.
pub fn migrate_project(p: &mut Project) -> bool {
    let moved = p.migrate_tracking();
    let cut = p.take_old_cuts().is_some();
    moved || cut
}

/// Every project of the library brought to the project's tracking (saved
/// when changed); how many were.
pub fn migrate_tracking(library: &mut Library) -> std::io::Result<usize> {
    let mut changed = Vec::new();
    for p in library.list() {
        let mut p = (**p).clone();
        if migrate_project(&mut p) {
            changed.push(p);
        }
    }
    let n = changed.len();
    for p in changed {
        tracing::info!(project = p.name, camera = p.tracking.camera.as_deref().unwrap_or(""), "tracking moved from the templates to the project");
        library.save(p)?;
    }
    Ok(n)
}

/// How the projects of older versions cut their people out, put once on
/// their camera (its tracking on; what was painted on it kept): the
/// settings saved, then the projects without it. A camera that several
/// projects cut out differently takes the one of the first channel playing
/// one of them, else the one saved last (the others said in the log).
/// Whether anything changed.
pub fn migrate_cuts(cfg: &mut ServerConfig, library: &mut Library, data_dir: &std::path::Path) -> std::io::Result<bool> {
    // The projects the channels play first, in their order, then the others
    // (the one saved last first).
    let mut order: Vec<String> = cfg.channels.iter().filter_map(|c| c.project_id.clone()).collect();
    let mut others: Vec<(Option<u64>, String)> = library
        .list()
        .filter(|p| !order.contains(&p.id))
        .map(|p| (library.summary(p).modified_at, p.id.clone()))
        .collect();
    others.sort_by_key(|o| std::cmp::Reverse(o.0));
    order.extend(others.into_iter().map(|(_, id)| id));
    let mut put: BTreeMap<String, (String, ProjectCut)> = BTreeMap::new();
    let mut changed = Vec::new();
    for id in &order {
        let Some(p) = library.get(id) else {
            continue;
        };
        let mut p = (*p).clone();
        let Some(cuts) = p.take_old_cuts() else {
            continue;
        };
        for (camera, cut) in cuts {
            match put.get(&camera) {
                Some((first, kept)) if from_project(&Cut::default(), kept) != from_project(&Cut::default(), &cut) => {
                    tracing::warn!(project = p.name, camera, kept = first, "another cut out for the same camera: the first one kept");
                }
                Some(_) => {}
                None => {
                    put.insert(camera, (p.name.clone(), cut));
                }
            }
        }
        changed.push(p);
    }
    if changed.is_empty() {
        return Ok(false);
    }
    let mut settings = false;
    for (camera, (project, cut)) in &put {
        let Some(i) = cfg.inputs.iter_mut().find(|i| i.id == *camera && i.kind == InputKind::Tracking) else {
            tracing::warn!(project, camera, "cut out of a project for a camera that is gone: forgotten");
            continue;
        };
        let next = from_project(&i.cut, cut);
        if next != i.cut {
            tracing::info!(project, camera, "cut out of the project put on its camera");
            i.cut = next;
            settings = true;
        }
    }
    if settings {
        cfg.save(data_dir)?;
    }
    for p in changed {
        library.save(p)?;
    }
    Ok(true)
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
            if t.old_camera.is_none() {
                t.old_camera = Some(camera.clone());
                n += 1;
            }
        }
        if n > 0 {
            tracing::info!(project = p.name, camera, templates = n, "camera of the channel put on its templates");
            // Then on the project (the templates' cameras are never written).
            migrate_project(&mut p);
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

    fn project(id: &str) -> Project {
        serde_json::from_value(serde_json::json!({
            "id": id, "name": id, "width": 1920, "height": 1080,
            "frameRate": {"num": 25, "den": 1}, "templates": []
        }))
        .unwrap()
    }

    fn tracked(id: &str, camera: &str) -> Project {
        let mut p = project(id);
        p.tracking = cg_core::ProjectTracking {
            on: true,
            camera: Some(camera.into()),
            ..Default::default()
        };
        p
    }

    /// The camera of the graphics on air: the project's, while its tracking is on.
    #[test]
    fn every_graphic_follows_the_projects_camera() {
        let mut p = tracked("show", "fr7");
        for id in ["a", "b"] {
            let mut t = cg_core::Template::blank(id, "lower", 25.0);
            t.id = id.into();
            p.templates.push(t);
        }
        assert_eq!(of_project(&p), BTreeSet::from(["fr7".to_string()]));
        let mut st = ChannelState::default();
        assert!(on_air(&p, &st).is_empty());
        let item = |t: &str| -> cg_core::PlayoutItem {
            serde_json::from_value(serde_json::json!({"templateId": t, "data": {}, "frame": 0.0, "target": 0.0, "phase": "holding"})).unwrap()
        };
        st.layers.insert(2, item("a"));
        assert_eq!(on_air(&p, &st), BTreeSet::from(["fr7".to_string()]));
        // Its tracking off: no camera at all.
        p.tracking.on = false;
        assert!(of_project(&p).is_empty() && on_air(&p, &st).is_empty());
    }

    fn input(id: &str, cut: serde_json::Value) -> InputConfig {
        serde_json::from_value(serde_json::json!({"id": id, "name": id, "kind": "tracking", "image": "sdi-1", "cut": cut})).unwrap()
    }

    /// Older projects: the camera most templates followed (a draft counts
    /// for its template) becomes the project's; « in front » if a layer
    /// said so; once, the templates' never written again.
    #[test]
    fn the_templates_cameras_move_to_the_project_once() {
        let tpl = |id: &str, camera: Option<&str>, uncut: Option<&str>| {
            let mut v = serde_json::json!({
                "id": id, "name": id, "duration": 10.0, "zone": "", "fields": [], "markers": [],
                "layers": [{"id": format!("{id}-l"), "name": "L", "type": "rect", "behind": true,
                            "props": {"x": 0.0, "y": 0.0, "width": 10.0, "height": 10.0}}]
            });
            if let Some(c) = camera {
                v["camera"] = c.into();
            }
            if let Some(u) = uncut {
                v["layers"][0]["uncut"] = u.into();
            }
            v
        };
        let mut p: Project = serde_json::from_value(serde_json::json!({
            "id": "show", "name": "Show", "width": 1920, "height": 1080, "frameRate": {"num": 25, "den": 1},
            "templates": [tpl("a", Some("am7"), None), tpl("b", Some("fr7"), Some("front")), tpl("c", Some("fr7"), None), tpl("d", None, None)],
            // c's draft follows am7, e is new: am7 three times, fr7 once.
            "drafts": [tpl("c", Some("am7"), None), tpl("e", Some("am7"), None)]
        }))
        .unwrap();
        assert!(migrate_project(&mut p));
        assert!(p.tracking.on);
        assert_eq!(p.camera(), Some("am7"));
        assert_eq!(p.tracking.uncut, cg_core::Uncut::Front);
        // Written without them; read back, nothing more to move.
        let json = serde_json::to_value(&p).unwrap();
        for t in json["templates"].as_array().unwrap().iter().chain(json["drafts"].as_array().unwrap()) {
            assert!(t.get("camera").is_none(), "{t}");
            assert!(t["layers"][0].get("uncut").is_none(), "{t}");
            assert_eq!(t["layers"][0]["behind"], true);
        }
        assert_eq!(json["tracking"]["camera"], "am7");
        let mut again: Project = serde_json::from_value(json).unwrap();
        assert!(!migrate_project(&mut again));
        assert_eq!(again.tracking, p.tracking);

        // A tie: the first camera met.
        let mut tie: Project = serde_json::from_value(serde_json::json!({
            "id": "tie", "name": "Tie", "width": 1920, "height": 1080, "frameRate": {"num": 25, "den": 1},
            "templates": [tpl("a", Some("fr7"), None), tpl("b", Some("am7"), None)]
        }))
        .unwrap();
        assert!(migrate_project(&mut tie));
        assert_eq!(tie.camera(), Some("fr7"));

        // No camera anywhere: tracking stays off; a layer's choice only forgotten.
        let mut none: Project = serde_json::from_value(serde_json::json!({
            "id": "none", "name": "None", "width": 1920, "height": 1080, "frameRate": {"num": 25, "den": 1},
            "templates": [tpl("a", None, Some("front"))]
        }))
        .unwrap();
        assert!(migrate_project(&mut none));
        assert_eq!(none.tracking, cg_core::ProjectTracking::default());
        assert!(!migrate_project(&mut none));
        // Already the project's (a newer copy): kept as it is.
        let mut newer = tracked("newer", "fr7");
        newer.templates.push(serde_json::from_value(tpl("a", Some("am7"), None)).unwrap());
        assert!(migrate_project(&mut newer));
        assert_eq!(newer.camera(), Some("fr7"));
        assert!(newer.templates[0].old_camera.is_none());
    }

    /// The cut out older projects said: put once on their camera (what was
    /// painted on it kept), the first channel's project first; « in front »
    /// stays the project's; never written again.
    #[test]
    fn the_projects_cut_out_goes_to_its_camera_once() {
        let dir = std::env::temp_dir().join(format!("cg-cuts-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut lib = Library::load(&dir).unwrap();
        let old = |id: &str, camera: &str, cut: serde_json::Value| -> Project {
            serde_json::from_value(serde_json::json!({
                "id": id, "name": id, "width": 1920, "height": 1080, "frameRate": {"num": 25, "den": 1},
                "templates": [], "tracking": {"on": true, "camera": camera, "cut": cut}
            }))
            .unwrap()
        };
        // As read from files of the version before (written with their cut out).
        let news = old("news", "am7", serde_json::json!({"on": true, "method": "plate", "edge": 70.0, "processor": "gpu", "uncut": "front"}));
        let sport = old("sport", "am7", serde_json::json!({"on": true, "method": "fine"}));
        let quiet = old("quiet", "fr7", serde_json::json!({"on": false, "method": "auto"}));
        let gone = old("gone", "cam9", serde_json::json!({"on": true}));
        for p in [&news, &sport, &quiet, &gone] {
            lib.insert(std::sync::Arc::new(p.clone()));
        }
        let mut cfg = ServerConfig::default();
        let painted = serde_json::json!([{"size": 0.03, "points": [[0.5, 0.5]]}]);
        cfg.inputs = vec![
            input("am7", serde_json::json!({"method": "auto", "foreground": "chosen", "strokes": painted})),
            input("fr7", serde_json::json!({"method": "fine", "edge": 20.0})),
        ];
        // The first channel plays sport: its cut out wins for am7.
        cfg.channels = vec![serde_json::from_value(serde_json::json!({
            "id": "ch", "name": "Ch", "width": 1920, "height": 1080,
            "frameRate": {"num": 25, "den": 1}, "projectId": "sport"
        }))
        .unwrap()];
        assert!(migrate_cuts(&mut cfg, &mut lib, &dir).unwrap());
        let am7 = &cfg.inputs[0].cut;
        assert_eq!((am7.method, am7.foreground, am7.strokes.len()), (Method::Fine, cg_core_foreground(), 1));
        // Its cut out off: nobody cut out, its fine settings as they were.
        let fr7 = &cfg.inputs[1].cut;
        assert_eq!((fr7.method, fr7.edge), (Method::None, 40.0));
        // Saved: the settings with the cut out, the projects without it (« in front » kept).
        let saved = ServerConfig::load(&dir);
        assert_eq!(saved.inputs[0].cut.method, Method::Fine);
        let mut again = Library::load(&dir).unwrap();
        let news = again.get("news").unwrap();
        assert_eq!(news.tracking.uncut, cg_core::Uncut::Front);
        assert!(news.tracking.old_cut.is_none());
        let file = std::fs::read_to_string(dir.join("projects").join("news.json")).unwrap_or_default();
        assert!(!file.contains("\"method\""), "{file}");
        // Once: nothing more to move.
        let mut cfg2 = ServerConfig::load(&dir);
        assert!(!migrate_cuts(&mut cfg2, &mut again, &dir).unwrap());
        assert_eq!(cfg2.inputs, saved.inputs);
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn cg_core_foreground() -> crate::inputs::Foreground {
        crate::inputs::Foreground::Chosen
    }

    /// 0.1.29: the channel's camera, put back on the templates of the
    /// project it plays that follow none, then on the project; cleared, once.
    #[test]
    fn the_channels_camera_goes_to_its_project_once() {
        let dir = std::env::temp_dir().join(format!("cg-cameras-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut lib = Library::load(&dir).unwrap();
        let mut p = project("show");
        p.templates.push(cg_core::Template::blank("Band", "lower", 25.0));
        let mut own = cg_core::Template::blank("Wall", "full", 25.0);
        own.old_camera = Some("am7".into());
        p.templates.push(own);
        lib.save(p.clone()).unwrap();
        // As read from an older file (the templates' cameras are never written).
        lib.insert(std::sync::Arc::new(p));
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
        // The first channel's on Band, Wall's own: a tie, the first one met.
        let show = lib.get("show").unwrap();
        assert_eq!(show.camera(), Some("fr7"));
        assert!(show.templates.iter().all(|t| t.old_camera.is_none()));
        assert!(cfg.channels.iter().all(|c| c.old_camera.is_none()));
        // Never written again: read back, nothing more to move.
        let json = serde_json::to_value(&cfg.channels[0]).unwrap();
        assert!(json.get("camera").is_none() && json.get("cameras").is_none());
        let mut again = Library::load(&dir).unwrap();
        let mut cfg2 = ServerConfig::load(&dir);
        assert!(cfg2.channels.iter().all(|c| c.old_camera.is_none()));
        assert!(!migrate(&mut cfg2, &mut again, &dir).unwrap());
        assert_eq!(migrate_tracking(&mut again).unwrap(), 0);
        assert_eq!(by_project(&again).get("show"), Some(&BTreeSet::from(["fr7".to_string()])));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
