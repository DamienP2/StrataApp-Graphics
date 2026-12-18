//! Graphics drawn ahead of their take, off the render threads.
//!
//! The first frame of a graphic costs many times a frame of it on air: its
//! pictures are decoded, its texts set, each of its layers drawn once
//! (`cg_render`'s sprites). Here that work is done before the take, on a
//! thread of its own at the lowest priority:
//! - when a project is loaded on a channel (or saved while loaded): its
//!   pictures are decoded, then every graphic of its rundown is drawn;
//! - when the operator prepares a graphic (cued in the Operator, `cue` of
//!   the API): that one is drawn, with its values of the moment.
//!
//! A graphic is drawn twice, as it comes in (its first frame) and as it
//! holds, with the renderer's sprites shared with the render threads of
//! each picture of the channel ([`register`]): the take then lays what was
//! drawn here. Nothing goes out; nothing of the channel's state is touched.

use std::collections::{BTreeMap, VecDeque};
use std::sync::{Arc, Condvar, Mutex, OnceLock};

use cg_core::playout::{Command, Phase};
use cg_core::{ChannelState, Project};
use cg_render::{OutputFormat, Renderer, SharedSprites};

use crate::state::Shared;

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

/// Pictures of a project decoded ahead, and graphics of its rundown drawn
/// ahead, at most (a huge project warms its first ones).
const MAX_PICTURES: usize = 400;
const MAX_GRAPHICS: usize = 300;
/// Frames a graphic is played, at most, to reach its hold.
const MAX_IN: usize = 1500;

/// A picture of a channel: where its render threads keep their sprites.
struct Target {
    sprites: SharedSprites,
    out: OutputFormat,
    /// Its pictures a second, and whether it is interlaced.
    rate: (f64, bool),
}

enum Job {
    /// Pictures to decode (`/assets/…`).
    Pictures(std::path::PathBuf, Vec<String>),
    /// A graphic taken alone (`state`), to draw for the pictures of `channel`.
    Graphic {
        channel: String,
        /// What it is of the channel (a newer one replaces it while it waits).
        tag: String,
        project: Arc<Project>,
        state: Box<ChannelState>,
        /// Timeline frames a tick of the channel.
        step: f64,
        /// Every frame of its way in (the graphic the operator prepared),
        /// or its first and its hold only.
        whole: bool,
    },
}

#[derive(Default)]
struct Warm {
    targets: Mutex<BTreeMap<(String, String), Target>>,
    jobs: Mutex<VecDeque<Job>>,
    ready: Condvar,
    started: std::sync::Once,
    /// Graphics drawn so far (tests, the log).
    drawn: std::sync::atomic::AtomicU64,
}

fn warm() -> &'static Warm {
    static WARM: OnceLock<Warm> = OnceLock::new();
    WARM.get_or_init(Warm::default)
}

/// A picture of `channel` renders with `sprites` from now on.
pub fn register(
    channel: &str,
    picture: &str,
    sprites: SharedSprites,
    out: OutputFormat,
    rate: (f64, bool),
) {
    lock(&warm().targets).insert(
        (channel.into(), picture.into()),
        Target { sprites, out, rate },
    );
}

/// A picture of `channel` is closed.
pub fn forget(channel: &str, picture: &str) {
    lock(&warm().targets).remove(&(channel.to_string(), picture.to_string()));
}

/// The pictures a project shows (`/assets/…` in its templates and rundown).
fn pictures_of(project: &Project) -> Vec<String> {
    fn walk(v: &serde_json::Value, out: &mut Vec<String>) {
        match v {
            serde_json::Value::String(s) => {
                let l = s.to_ascii_lowercase();
                let picture = [
                    ".png", ".jpg", ".jpeg", ".webp", ".svg", ".gif", ".bmp", ".tga", ".tif",
                    ".tiff",
                ]
                .iter()
                .any(|e| l.ends_with(e));
                if s.starts_with("/assets/") && picture && !out.contains(s) {
                    out.push(s.clone());
                }
            }
            serde_json::Value::Array(a) => a.iter().for_each(|x| walk(x, out)),
            serde_json::Value::Object(o) => o.values().for_each(|x| walk(x, out)),
            _ => {}
        }
    }
    let mut out = Vec::new();
    if let Ok(v) = serde_json::to_value(project) {
        walk(&v, &mut out);
    }
    out.truncate(MAX_PICTURES);
    out
}

/// The graphic `cmd` takes, alone on a channel, as the take makes it (its
/// values read from the data sources as for a take).
fn taken(state: &Shared, project: &Project, cmd: Command) -> Option<ChannelState> {
    let Command::Take { rundown_id, .. } = &cmd else {
        return None;
    };
    let rid = rundown_id.clone();
    let mut st = ChannelState::default();
    st.apply(project, cmd).ok()?;
    let store = state.data.store();
    crate::state::bind_state(project, &mut st, &store, None, None, false);
    if let Some(id) = &rid {
        crate::state::bind_state(project, &mut st, &store, None, Some(id), false);
    }
    Some(st)
}

/// Timeline frames a tick of `channel`'s clock moves `project` on.
fn step_of(state: &Shared, channel: &str, project: &Project) -> f64 {
    let fps = state
        .channel(channel)
        .map_or(50.0, |ch| ch.config.load().frame_rate.as_f64())
        .max(1.0);
    project.frame_rate.as_f64() / fps
}

fn push(jobs: impl IntoIterator<Item = Job>, drop_of: Option<&str>) {
    let w = warm();
    {
        let mut q = lock(&w.jobs);
        if let Some(channel) = drop_of {
            // Another project (or the same, saved): what waited is stale.
            q.retain(|j| !matches!(j, Job::Graphic { channel: c, .. } if c == channel));
        }
        for job in jobs {
            if let Job::Graphic { channel, tag, .. } = &job {
                q.retain(|j| !matches!(j, Job::Graphic { channel: c, tag: t, .. } if c == channel && t == tag));
            }
            q.push_back(job);
        }
    }
    w.ready.notify_one();
    w.started.call_once(|| {
        let spawned = std::thread::Builder::new()
            .name("cg-warm".into())
            .spawn(work);
        if let Err(e) = spawned {
            tracing::warn!("graphics are not drawn ahead of their take: {e}");
        }
    });
}

/// A project is loaded on `channel` (or saved while loaded): its pictures
/// decoded, the graphics of its rundown drawn, ahead of their take.
pub fn project(state: &Shared, channel: &str, project: &Arc<Project>) {
    if crate::sim::is_sim(channel) {
        return;
    }
    let step = step_of(state, channel, project);
    let mut jobs = vec![Job::Pictures(state.assets_dir(), pictures_of(project))];
    // Each graphic of the rundown once (the same template with the same
    // values is the same picture).
    let mut seen = std::collections::BTreeSet::new();
    for r in project.rundown.iter() {
        if seen.len() >= MAX_GRAPHICS || !seen.insert((r.template_id.clone(), r.data.clone())) {
            continue;
        }
        let cmd = Command::Take {
            off: Default::default(),
            zone: project.item_zone(r).map(|z| z.id.clone()),
            layer: None,
            template_id: r.template_id.clone(),
            data: Some(r.data.clone()),
            rundown_id: Some(r.id.clone()),
        };
        if let Some(st) = taken(state, project, cmd) {
            jobs.push(Job::Graphic {
                channel: channel.into(),
                tag: format!("rundown/{}", r.id),
                project: project.clone(),
                state: Box::new(st),
                step,
                whole: false,
            });
        }
    }
    push(jobs, Some(channel));
}

/// The operator prepares the graphic `cmd` takes on `channel`: drawn ahead
/// of its take, with its values of now.
pub fn take(state: &Shared, channel: &str, project: &Arc<Project>, cmd: Command) {
    if crate::sim::is_sim(channel) {
        return;
    }
    let step = step_of(state, channel, project);
    let Some(st) = taken(state, project, cmd) else {
        return;
    };
    push(
        [Job::Graphic {
            channel: channel.into(),
            // One at a time a channel: the last one prepared.
            tag: "prepared".into(),
            project: project.clone(),
            state: Box::new(st),
            step,
            whole: true,
        }],
        None,
    );
}

/// Frames of its way in drawn one by one, at most (the layers whose values
/// animate are kept frame by frame: `cg_render`'s sprites).
const WHOLE_IN: usize = 250;

/// The states to draw of a graphic just taken: as it comes in and as it
/// holds; `whole`: every frame from one to the other.
fn moments(mut st: ChannelState, step: f64, whole: bool) -> Vec<ChannelState> {
    st.tick(step);
    let mut out = vec![st.clone()];
    for _ in 0..MAX_IN {
        if !st.layers.values().any(|it| it.phase == Phase::Playing) {
            break;
        }
        st.tick(step);
        if whole && out.len() < WHOLE_IN {
            out.push(st.clone());
        }
    }
    if !whole {
        out.push(st);
    }
    out
}

fn now_ms() -> f64 {
    crate::state::now_ms() as f64
}

/// Draws `state` for each picture of `channel`, into their sprites.
fn draw(
    r: &mut Renderer,
    channel: &str,
    project: &Project,
    state: ChannelState,
    step: f64,
    whole: bool,
) {
    let targets: Vec<(SharedSprites, OutputFormat, (f64, bool))> = lock(&warm().targets)
        .iter()
        .filter(|((c, _), _)| c == channel)
        .map(|(_, t)| (t.sprites.clone(), t.out, t.rate))
        .collect();
    if targets.is_empty() {
        return;
    }
    let moments = moments(state, step, whole);
    for (sprites, out, rate) in targets {
        r.share_sprites(&sprites);
        r.set_rate(rate.0, rate.1);
        for st in &moments {
            // As the render threads draw it (their time zone: none).
            let _ = r.render_channel_at(project, st, out, "", now_ms());
        }
    }
    // Its own sprites again (nothing kept of the pictures closed since).
    r.share_sprites(&SharedSprites::new());
    warm()
        .drawn
        .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
}

fn work() {
    crate::rt::background();
    let w = warm();
    let mut renderer: Option<(std::path::PathBuf, Renderer)> = None;
    loop {
        let job = {
            let mut q = lock(&w.jobs);
            loop {
                if let Some(j) = q.pop_front() {
                    break j;
                }
                q = w.ready.wait(q).unwrap_or_else(|p| p.into_inner());
            }
        };
        match job {
            Job::Pictures(dir, srcs) => {
                let t = std::time::Instant::now();
                let n = cg_render::preload_images(&dir, srcs.iter().map(String::as_str));
                if n > 0 {
                    tracing::debug!(
                        pictures = n,
                        ms = t.elapsed().as_millis() as u64,
                        "pictures decoded ahead"
                    );
                }
                if renderer.as_ref().is_none_or(|(d, _)| *d != dir) {
                    renderer = Some((dir.clone(), Renderer::new(dir)));
                }
            }
            Job::Graphic {
                channel,
                project,
                state,
                step,
                whole,
                ..
            } => {
                let Some((_, r)) = renderer.as_mut() else {
                    continue;
                };
                // A graphic that cannot be drawn must not end the thread.
                let drawn = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    draw(r, &channel, &project, *state, step, whole)
                }));
                if drawn.is_err() {
                    tracing::warn!(channel, "a graphic could not be drawn ahead of its take");
                    renderer = None;
                }
            }
        }
    }
}

/// Graphics drawn ahead so far.
#[cfg(test)]
pub fn drawn() -> u64 {
    warm().drawn.load(std::sync::atomic::Ordering::Relaxed)
}

/// Whether nothing waits to be drawn.
#[cfg(test)]
pub fn idle() -> bool {
    lock(&warm().jobs).is_empty()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_pictures_of_a_project_are_found() {
        let mut p = cg_core::sample::demo_project();
        p.rundown[0]
            .data
            .insert("logo".into(), "/assets/logos/a.PNG".into());
        p.rundown[0]
            .data
            .insert("name".into(), "/assets/not-a-picture".into());
        p.rundown[0]
            .data
            .insert("web".into(), "https://example.com/b.png".into());
        let found = pictures_of(&p);
        assert!(
            found.contains(&"/assets/logos/a.PNG".to_string()),
            "{found:?}"
        );
        assert!(!found
            .iter()
            .any(|s| s.contains("not-a-picture") || s.contains("example.com")));
    }

    /// A graphic is drawn as it comes in and as it holds.
    #[test]
    fn a_graphic_is_drawn_coming_in_and_holding() {
        let p = cg_core::sample::demo_project();
        let mut st = ChannelState::default();
        st.apply(&p, Command::take("lower-third", "lower-third"))
            .unwrap();
        let m = moments(st.clone(), 1.0, false);
        assert_eq!(m.len(), 2);
        let (first, held) = (
            m[0].layers.values().next().unwrap(),
            m[1].layers.values().next().unwrap(),
        );
        assert_eq!(first.phase, Phase::Playing);
        assert_eq!(held.phase, Phase::Holding);
        assert!(held.frame > first.frame);
        // Prepared by the operator: every frame of its way in.
        let all = moments(st, 1.0, true);
        assert!(all.len() > 10);
        assert_eq!(all[0], m[0]);
        assert_eq!(all.last(), m.last());
        let frames: Vec<f64> = all
            .iter()
            .map(|s| s.layers.values().next().unwrap().frame)
            .collect();
        assert!(
            frames
                .windows(2)
                .all(|w| w[1] == w[0] + 1.0 || w[1] == w[0]),
            "{frames:?}"
        );
    }

    /// A project loaded on a channel: its graphics are drawn into the
    /// sprites of the channel's pictures before any take, and so is the
    /// graphic the operator prepares.
    #[tokio::test]
    async fn the_graphics_of_a_project_are_drawn_ahead() {
        let dir = std::env::temp_dir().join(format!("warm-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();
        let s = crate::state::test_state(&dir, |_| {});
        let id = s.channels.keys().next().unwrap().clone();
        let pid = s.summaries().await[0].id.clone();
        s.load_project(&id, Some(pid)).await.unwrap();
        let project = s.channel(&id).unwrap().loaded.get().unwrap();
        let sprites = SharedSprites::new();
        // Its own channel name: the tests share the thread.
        let channel = format!("warm-test-{id}");
        register(
            &channel,
            "main",
            sprites.clone(),
            OutputFormat {
                width: 320,
                height: 180,
            },
            (50.0, false),
        );
        let wait = |until: &dyn Fn() -> bool| {
            let t = std::time::Instant::now();
            while !until() && t.elapsed() < std::time::Duration::from_secs(60) {
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            assert!(until(), "nothing drawn ahead");
        };
        let before = drawn();
        super::project(&s, &channel, &project);
        let graphics = project.rundown.len() as u64;
        wait(&|| drawn() >= before + graphics.min(3) && idle());
        let kept = sprites.bytes();
        assert!(kept > 0);
        // Prepared with other values: drawn too.
        let before = drawn();
        let cmd = Command::Take {
            off: Default::default(),
            zone: Some("lower-third".into()),
            layer: None,
            template_id: "lower-third".into(),
            data: Some([("name".to_string(), "Prepared Ahead".to_string())].into()),
            rundown_id: None,
        };
        take(&s, &channel, &project, cmd);
        wait(&|| drawn() > before && idle());
        assert!(sprites.bytes() > kept);
        forget(&channel, "main");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
