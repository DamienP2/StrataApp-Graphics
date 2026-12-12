//! The camera of a channel (`ChannelConfig::camera`, one a channel): its
//! graphics fixed to the set follow it, those behind the people are cut by
//! the people it sees. Older versions had each template choose its camera
//! (`Template::camera`); moved once, at start:
//!
//! - a channel without a camera takes the one the templates of the project
//!   it plays chose (the one most of them chose, the first one on a tie);
//! - the cameras of projects no channel plays (it cannot be told where they
//!   go): every channel still without a camera takes the one most chosen;
//! - then the templates' choice is cleared (the channel's is the one used).
//!
//! A template of an older version brought in later still follows its own
//! camera on a channel that has none (`cg_render`, `crate::tracking`).

use std::collections::BTreeSet;

use crate::config::ServerConfig;
use crate::library::Library;

/// The camera most of `cams` chose (the first one on a tie).
fn most(cams: &[String]) -> Option<&String> {
    let mut best: Option<(&String, usize)> = None;
    for c in cams {
        let n = cams.iter().filter(|x| *x == c).count();
        if best.is_none_or(|(_, m)| n > m) {
            best = Some((c, n));
        }
    }
    best.map(|(c, _)| c)
}

/// The cameras put on the channels: `channels` (their id, the project
/// they play, their camera), `projects` (their id, the camera each of its
/// templates chose). Returns (channel, camera) for those that take one.
pub fn plan(
    channels: &[(String, Option<String>, Option<String>)],
    projects: &[(String, Vec<String>)],
) -> Vec<(String, String)> {
    let played: BTreeSet<&str> = channels.iter().filter_map(|(_, p, _)| p.as_deref()).collect();
    let mut out = Vec::new();
    for (id, project, camera) in channels {
        if camera.is_some() {
            continue;
        }
        let chosen = project
            .as_deref()
            .and_then(|p| projects.iter().find(|(pid, _)| pid == p))
            .and_then(|(_, cams)| most(cams));
        if let Some(c) = chosen {
            out.push((id.clone(), c.clone()));
        }
    }
    // Played nowhere: on every channel still without one.
    let elsewhere: Vec<String> = projects
        .iter()
        .filter(|(pid, _)| !played.contains(pid.as_str()))
        .flat_map(|(_, cams)| cams.iter().cloned())
        .collect();
    if let Some(c) = most(&elsewhere) {
        for (id, _, camera) in channels {
            if camera.is_none() && !out.iter().any(|(o, _)| o == id) {
                out.push((id.clone(), c.clone()));
            }
        }
    }
    out
}

/// Moves the templates' cameras to the channels (settings and projects
/// saved); whether anything moved.
pub fn migrate(cfg: &mut ServerConfig, library: &mut Library, data_dir: &std::path::Path) -> std::io::Result<bool> {
    let projects: Vec<(String, Vec<String>)> = library
        .list()
        .map(|p| {
            let of = |ts: &[cg_core::Template]| ts.iter().filter_map(|t| t.camera.clone()).collect::<Vec<_>>();
            // The published templates; the drafts when none of those chose one.
            let cams = Some(of(&p.templates)).filter(|c| !c.is_empty()).unwrap_or_else(|| of(&p.drafts));
            (p.id.clone(), cams)
        })
        .filter(|(_, cams)| !cams.is_empty())
        .collect();
    if projects.is_empty() {
        return Ok(false);
    }
    let channels: Vec<_> = cfg
        .channels
        .iter()
        .map(|c| (c.id.clone(), c.project_id.clone(), c.camera.clone()))
        .collect();
    let put = plan(&channels, &projects);
    for (id, cam) in &put {
        if let Some(c) = cfg.channels.iter_mut().find(|c| &c.id == id) {
            tracing::info!(channel = c.name, camera = cam, "camera of the templates put on the channel");
            c.camera = Some(cam.clone());
        }
    }
    if !put.is_empty() {
        cfg.save(data_dir)?;
    }
    for (pid, cams) in &projects {
        let Some(p) = library.get(pid) else {
            continue;
        };
        let mut p = (*p).clone();
        for t in p.templates.iter_mut().chain(p.drafts.iter_mut()) {
            t.camera = None;
        }
        // Cameras no channel took (one a channel): said, not kept.
        let kept: BTreeSet<&String> = cfg.channels.iter().filter_map(|c| c.camera.as_ref()).collect();
        for c in cams.iter().collect::<BTreeSet<_>>() {
            if !kept.contains(c) {
                tracing::warn!(project = p.name, camera = c, "camera of a template on no channel (one camera a channel)");
            }
        }
        library.save(p)?;
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ch(id: &str, project: Option<&str>, camera: Option<&str>) -> (String, Option<String>, Option<String>) {
        (id.into(), project.map(Into::into), camera.map(Into::into))
    }

    fn cams(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn a_channel_takes_the_camera_of_the_project_it_plays() {
        let channels = [ch("a", Some("p1"), None), ch("b", Some("p1"), None), ch("c", Some("p1"), Some("cam3"))];
        let projects = [("p1".to_string(), cams(&["cam2", "cam1", "cam1"]))];
        // The one most chosen; a channel with a camera keeps it.
        assert_eq!(
            plan(&channels, &projects),
            vec![("a".to_string(), "cam1".to_string()), ("b".to_string(), "cam1".to_string())]
        );
        // A tie: the first one chosen.
        let projects = [("p1".to_string(), cams(&["cam2", "cam1"]))];
        assert_eq!(plan(&channels[..1], &projects), vec![("a".to_string(), "cam2".to_string())]);
    }

    #[test]
    fn a_project_played_nowhere_puts_its_camera_on_every_channel() {
        let channels = [ch("a", Some("p1"), None), ch("b", None, None), ch("c", Some("p3"), Some("cam9")), ch("d", Some("p2"), None)];
        let projects = [("p1".to_string(), cams(&["cam1"])), ("p2".to_string(), Vec::new()), ("p4".to_string(), cams(&["cam4", "cam4", "cam5"]))];
        let mut got = plan(&channels, &projects);
        got.sort();
        assert_eq!(
            got,
            vec![
                ("a".to_string(), "cam1".to_string()),
                ("b".to_string(), "cam4".to_string()),
                ("d".to_string(), "cam4".to_string()),
            ]
        );
        // Nothing chosen: nothing moves.
        assert!(plan(&channels, &[]).is_empty());
    }

    #[test]
    fn the_templates_cameras_go_to_the_channels_once() {
        let dir = std::env::temp_dir().join(format!("cg-cameras-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut lib = Library::load(&dir).unwrap();
        let mut p: cg_core::Project = serde_json::from_value(serde_json::json!({
            "id": "show", "name": "Show", "width": 1920, "height": 1080,
            "frameRate": {"num": 25, "den": 1}, "templates": []
        }))
        .unwrap();
        let mut t = cg_core::Template::blank("Band", "lower", 25.0);
        t.camera = Some("fr7".into());
        p.templates.push(t);
        lib.save(p).unwrap();
        let mut cfg = ServerConfig::default();
        cfg.channels = vec![serde_json::from_value(serde_json::json!({
            "id": "news", "name": "News", "width": 1920, "height": 1080,
            "frameRate": {"num": 25, "den": 1}, "projectId": "show"
        }))
        .unwrap()];
        assert!(migrate(&mut cfg, &mut lib, &dir).unwrap());
        assert_eq!(cfg.channels[0].camera.as_deref(), Some("fr7"));
        assert!(lib.get("show").unwrap().templates.iter().all(|t| t.camera.is_none()));
        // Saved: read back, nothing more to move.
        let mut again = Library::load(&dir).unwrap();
        let mut cfg2 = ServerConfig::load(&dir);
        assert_eq!(cfg2.channels[0].camera.as_deref(), Some("fr7"));
        assert!(!migrate(&mut cfg2, &mut again, &dir).unwrap());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
