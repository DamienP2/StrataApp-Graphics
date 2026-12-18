//! Newsroom systems (Saga by Fonn Group, iNews, ENPS, Octopus…), through
//! Strata Core: the Core is the MOS device, Graphics gives it its objects
//! and plays its running orders.
//!
//! - Journalists add graphics to their stories with the HTML5 MOS plugin
//!   (`/mos/plugin`): it produces MOS items whose payload names a template
//!   and its field values.
//! - The Core asks for the templates as MOS objects (`/strata/mos/objects`,
//!   see [`objects`]).
//! - Graphics follows the running orders the Core received
//!   (`GET /api/mos/running-orders`, long poll): each one becomes a playlist
//!   of the project, with one rundown item per graphic, in story order; the
//!   operator takes them from the operator page or an automation system.
//! - The state of the items (READY, NOT READY, PLAY, STOP) goes back to the
//!   newsroom system through the Core (`POST /api/mos/stat`).

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use cg_core::{Project, RundownItem};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::state::Shared;

/// Schema of our item payloads (also used by the HTML5 plugin).
pub const SCHEMA: &str = "https://stratagraphics.io/mos/v1";

/// What the ids of our MOS objects start with (the Core holds those of
/// several plugins).
pub const OBJ_PREFIX: &str = "graphics:";

// ------------------------------------------------------------- the model ----

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MosItem {
    pub id: String,
    pub slug: String,
    pub mos_id: String,
    pub obj_id: String,
    /// Where the newsroom plays it (`itemChannel`), sent back with its state.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub channel: String,
    /// From our payload; empty for other devices' items.
    pub project: String,
    pub template: String,
    pub zone: String,
    pub data: BTreeMap<String, String>,
    /// Seconds on air before the automatic out (`hold` of our payload); 0 =
    /// out by hand; none = as the template says.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hold: Option<f64>,
    /// The playlist the newsroom puts it in (`playlist` of our payload, « A01 TITRES ») ; empty:
    /// the running order's own.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub playlist: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Story {
    pub id: String,
    pub slug: String,
    pub items: Vec<MosItem>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunningOrder {
    pub id: String,
    pub slug: String,
    pub stories: Vec<Story>,
    /// Our channels of the control room that produces it (none: no control room).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub channels: Vec<String>,
}

/// Where the newsroom is in a running order: the story on air.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Air {
    pub ro: String,
    pub room: String,
    /// The story on air ("" = none).
    pub air: String,
    pub ready: bool,
}

/// By playlist id.
static AIR: Mutex<Option<HashMap<String, Air>>> = Mutex::new(None);

/// Reads our payload (`<strata project=… template=… zone=…><field key=…>…`,
/// `<pulsecg>` in items made before the rename) anywhere in `xml` (the inner
/// XML of a `<mosPayload>`, or a whole item). False: none there.
fn read_payload(xml: &str, item: &mut MosItem) -> bool {
    let wrapped = format!("<r>{xml}</r>");
    let Ok(doc) = roxmltree::Document::parse(&wrapped) else {
        return false;
    };
    let ours = |d: &roxmltree::Node| d.has_tag_name("strata") || d.has_tag_name("pulsecg");
    let Some(p) = doc.descendants().find(ours) else {
        return false;
    };
    item.project = p.attribute("project").unwrap_or("").into();
    item.template = p.attribute("template").unwrap_or("").into();
    item.zone = p.attribute("zone").unwrap_or("").into();
    item.hold = p
        .attribute("hold")
        .and_then(|v| v.trim().parse::<f64>().ok())
        .filter(|v| v.is_finite() && *v >= 0.0);
    item.playlist = p
        .attribute("playlist")
        .unwrap_or("")
        .trim()
        .chars()
        .take(120)
        .collect();
    for f in p.children().filter(|c| c.has_tag_name("field")) {
        if let Some(k) = f.attribute("key") {
            item.data
                .insert(k.into(), f.text().unwrap_or("").to_string());
        }
    }
    true
}

// ------------------------------------------------- what the Core gives ----

/// `GET /api/mos/running-orders` of the Core.
#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Feed {
    pub rev: Value,
    pub unchanged: bool,
    pub enabled: bool,
    /// The Core's MOS ID (the device the newsroom system knows).
    pub mos_id: String,
    pub running_orders: Vec<CoreRo>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct CoreRo {
    pub id: String,
    pub slug: String,
    pub stories: Vec<CoreStory>,
    pub air: String,
    pub ready: bool,
    /// The control room that produces it, and its channels by plugin.
    pub room: String,
    pub channels: HashMap<String, Vec<String>>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct CoreStory {
    pub id: String,
    pub slug: String,
    pub items: Vec<CoreItem>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct CoreItem {
    pub id: String,
    pub slug: String,
    pub mos_id: String,
    pub obj_id: String,
    pub channel: String,
    pub metadata: Vec<CoreMetadata>,
    /// The whole `<item>`.
    pub xml: String,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct CoreMetadata {
    pub schema: String,
    /// The inner XML of its `<mosPayload>`.
    pub payload: String,
}

/// One of our items, or None: neither our schema nor for the Core's device.
fn item_of(c: CoreItem, device: &str) -> Option<MosItem> {
    let mut item = MosItem {
        id: c.id,
        slug: c.slug,
        mos_id: c.mos_id,
        obj_id: c.obj_id,
        channel: c.channel,
        ..Default::default()
    };
    let schema = c.metadata.iter().any(|m| m.schema.trim() == SCHEMA);
    let mut metadata: Vec<&CoreMetadata> = c.metadata.iter().collect();
    // Ours first.
    metadata.sort_by_key(|m| m.schema.trim() != SCHEMA);
    let read = metadata.iter().any(|m| read_payload(&m.payload, &mut item))
        || (!c.xml.is_empty() && read_payload(&c.xml, &mut item));
    // The Core's device carries the items of every Strata plugin: another plugin's
    // (`livecut:…`) is not ours.
    let other = item
        .obj_id
        .split_once(':')
        .is_some_and(|(app, _)| !app.is_empty() && format!("{app}:") != OBJ_PREFIX);
    let device = !other && !item.mos_id.is_empty() && item.mos_id.eq_ignore_ascii_case(device);
    (schema || read || device).then_some(item)
}

impl CoreRo {
    /// The running order as Graphics keeps it (`device`: the Core's MOS ID).
    pub fn into_model(self, device: &str) -> RunningOrder {
        RunningOrder {
            id: self.id,
            slug: self.slug,
            channels: self.channels.get("graphics").cloned().unwrap_or_default(),
            stories: self
                .stories
                .into_iter()
                .map(|s| Story {
                    id: s.id,
                    slug: s.slug,
                    items: s
                        .items
                        .into_iter()
                        .filter_map(|i| item_of(i, device))
                        .collect(),
                })
                .collect(),
        }
    }
}

// --------------------------------------------------------- the playlist ----

/// Playlist id of a running order. Ids that had to be cleaned get a short
/// hash of the original, so "RO.1" and "RO/1" stay two playlists.
pub fn playlist_id(ro_id: &str) -> String {
    let legacy = legacy_playlist_id(ro_id);
    if legacy == format!("mos-{ro_id}") {
        return legacy;
    }
    // FNV-1a: stable across versions and machines.
    let h = ro_id.bytes().fold(0x811c9dc5u32, |h, b| {
        (h ^ b as u32).wrapping_mul(0x01000193)
    });
    format!("{legacy}-{h:08x}")
}

/// The id older versions gave (kept to take their playlists over).
fn legacy_playlist_id(ro_id: &str) -> String {
    let safe: String = ro_id
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '-'
            }
        })
        .collect();
    format!("mos-{safe}")
}

/// Writes a running order into a project: one playlist, one rundown item
/// per graphic of the stories whose template the project has, in order.
/// Returns the number of items.
pub fn apply_to_project(p: &mut Project, ro: &RunningOrder) -> usize {
    let pl = playlist_id(&ro.id);
    // A playlist made by an older version under the cleaned id: it is this one.
    let old = legacy_playlist_id(&ro.id);
    if old != pl && !p.playlists.iter().any(|x| x.id == pl) {
        if let Some(x) = p.playlists.iter_mut().find(|x| x.id == old) {
            x.id = pl.clone();
            for r in p.rundown.iter_mut().filter(|r| r.playlist == old) {
                r.playlist = pl.clone();
            }
        }
    }
    let name = if ro.slug.is_empty() {
        ro.id.clone()
    } else {
        ro.slug.clone()
    };
    let items_of: Vec<(&Story, &MosItem)> = ro
        .stories
        .iter()
        .flat_map(|s| s.items.iter().map(move |i| (s, i)))
        .filter(|(_, i)| p.template(&i.template).is_some())
        .collect();
    // The pages the newsroom asked for (one playlist each, in their order).
    let mut pages: Vec<&str> = Vec::new();
    for (_, i) in &items_of {
        if !i.playlist.is_empty() && !pages.contains(&i.playlist.as_str()) {
            pages.push(&i.playlist);
        }
    }
    let main_needed = pages.is_empty() || items_of.iter().any(|(_, i)| i.playlist.is_empty());
    let page_id = |page: &str| format!("{pl}-p{:08x}", fnv(page));
    let ours = |id: &str| id == pl || is_page_of(id, &pl);
    // The settings of the running order's playlist go to its pages.
    let model = p.playlists.iter().find(|x| x.id == pl).cloned();
    let at_pl = p.playlists.iter().position(|x| ours(&x.id));
    let mut wanted: Vec<cg_core::Playlist> = Vec::new();
    let keep = |id: &str, name: String, p: &Project| -> cg_core::Playlist {
        match p.playlists.iter().find(|x| x.id == id) {
            Some(x) => cg_core::Playlist { name, ..x.clone() },
            None => cg_core::Playlist {
                id: id.to_string(),
                name,
                auto_next: model.as_ref().map(|m| m.auto_next).unwrap_or_default(),
                looping: Default::default(),
                outputs: model
                    .as_ref()
                    .map(|m| m.outputs.clone())
                    .unwrap_or_default(),
                owner: String::new(),
            },
        }
    };
    if main_needed {
        wanted.push(keep(&pl, name.clone(), p));
    }
    for page in &pages {
        wanted.push(keep(&page_id(page), format!("{name} · {page}"), p));
    }
    p.playlists.retain(|x| !ours(&x.id));
    let at_pl = at_pl.unwrap_or(p.playlists.len()).min(p.playlists.len());
    p.playlists.splice(at_pl..at_pl, wanted);
    // Keep the position of the running order's items in the rundown.
    let at = p
        .rundown
        .iter()
        .position(|r| ours(&r.playlist))
        .unwrap_or(p.rundown.len());
    p.rundown.retain(|r| !ours(&r.playlist));
    let at = at.min(p.rundown.len());
    let items: Vec<RundownItem> = items_of
        .into_iter()
        .map(|(s, i)| RundownItem {
            read: Default::default(),
            id: rundown_id(ro, s, i),
            name: if i.slug.is_empty() {
                s.slug.clone()
            } else {
                i.slug.clone()
            },
            template_id: i.template.clone(),
            zone: i.zone.clone(),
            playlist: if i.playlist.is_empty() {
                pl.clone()
            } else {
                page_id(&i.playlist)
            },
            layer: 0,
            data: i.data.clone(),
            auto_secs: Default::default(),
            hold: Default::default(),
            named: false,
            out_secs: i.hold,
        })
        .collect();
    let n = items.len();
    p.rundown.splice(at..at, items);
    p.ensure_zones();
    p.ensure_playlists();
    n
}

/// FNV-1a: stable across versions and machines.
fn fnv(s: &str) -> u32 {
    s.bytes().fold(0x811c9dc5u32, |h, b| {
        (h ^ b as u32).wrapping_mul(0x01000193)
    })
}

/// A page's playlist of the running order whose playlist is `pl`.
fn is_page_of(id: &str, pl: &str) -> bool {
    id.strip_prefix(pl)
        .and_then(|x| x.strip_prefix("-p"))
        .is_some_and(|h| h.len() == 8 && h.bytes().all(|b| b.is_ascii_hexdigit()))
}

pub fn remove_from_project(p: &mut Project, ro_id: &str) {
    let ids = [playlist_id(ro_id), legacy_playlist_id(ro_id)];
    let ours = |id: &str| ids.iter().any(|pl| id == pl || is_page_of(id, pl));
    p.rundown.retain(|r| !ours(&r.playlist));
    p.playlists.retain(|x| !ours(&x.id));
    p.ensure_playlists();
}

/// The rundown item a MOS item became (see [`apply_to_project`]).
fn rundown_id(ro: &RunningOrder, story: &Story, item: &MosItem) -> String {
    format!("mos:{}:{}:{}", ro.id, story.id, item.id)
}

// -------------------------------------------------------------- objects ----

/// The templates as MOS objects, for the Core (`GET /strata/mos/objects`).
pub fn objects(projects: &[Arc<Project>]) -> Value {
    let esc = |s: &str| {
        s.replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;")
            .replace('"', "&quot;")
    };
    let mut out = Vec::new();
    for p in projects {
        for t in &p.templates {
            let fields: Vec<&str> = t.fields.iter().map(|f| f.label.as_str()).collect();
            // Each field with its label, its kind and its default: the newsroom system shows
            // them in the story and lets them be changed there.
            let payload_fields: String = t
                .fields
                .iter()
                .map(|f| {
                    let kind = serde_json::to_value(f.kind)
                        .ok()
                        .and_then(|v| v.as_str().map(str::to_string))
                        .unwrap_or_default();
                    format!(
                        "<field key=\"{}\" label=\"{}\" kind=\"{}\">{}</field>",
                        esc(&f.key),
                        esc(&f.label),
                        esc(&kind),
                        esc(&f.default)
                    )
                })
                .collect();
            // Its timing: the in animation, the out animation, and the hold before an
            // automatic out (none: out by hand).
            let fps = p.frame_rate.as_f64().max(1.0);
            let on_air = t.hold_frame();
            let hold = t
                .markers
                .iter()
                .find(|m| m.kind == cg_core::MarkerKind::Out)
                .and_then(|m| match m.resume {
                    cg_core::Resume::After { seconds } => Some(seconds.max(0.0)),
                    _ => None,
                })
                .map(|h| format!(" hold=\"{h:.2}\""))
                .unwrap_or_default();
            let timing = format!(
                " in=\"{:.2}\" out=\"{:.2}\"{hold}",
                on_air / fps,
                (t.duration - on_air).max(0.0) / fps
            );
            out.push(json!({
                "objID": format!("{OBJ_PREFIX}{}/{}", p.id, t.id),
                "objSlug": format!("{} — {}", p.name, t.name),
                "objGroup": p.name,
                "objType": "STILL",
                // Exact for 29.97 / 59.94: a time base of num, durations in 1/num s.
                "objTB": p.frame_rate.num.max(1),
                "objDur": (t.duration.max(0.0) as u64).saturating_mul(p.frame_rate.den.max(1) as u64),
                "description": format!("Fields: {}", fields.join(", ")),
                "mosExternalMetadata": [{
                    "mosSchema": SCHEMA,
                    "mosPayload": format!(
                        "<strata project=\"{}\" template=\"{}\" zone=\"{}\"{timing}>{}</strata>",
                        esc(&p.id),
                        esc(&t.id),
                        esc(&t.zone),
                        payload_fields
                    ),
                }],
            }));
        }
    }
    json!({ "objects": out })
}

// ---------------------------------------------------------------- store ----

/// The running orders received and the project each went to, kept so that
/// those the Core no longer has leave their project, even after a restart.
pub struct Store {
    path: PathBuf,
    ros: Mutex<BTreeMap<String, (String, RunningOrder)>>,
}

impl Store {
    pub fn load(data_dir: &Path) -> Self {
        let path = data_dir.join("mos").join("running_orders.json");
        let ros = std::fs::read(&path)
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        Self {
            path,
            ros: Mutex::new(ros),
        }
    }

    fn all(&self) -> BTreeMap<String, (String, RunningOrder)> {
        self.ros.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    fn change(&self, f: impl FnOnce(&mut BTreeMap<String, (String, RunningOrder)>)) {
        let mut ros = self.ros.lock().unwrap_or_else(|e| e.into_inner());
        f(&mut ros);
        if let Some(d) = self.path.parent() {
            let _ = std::fs::create_dir_all(d);
        }
        if let Err(e) = std::fs::write(&self.path, serde_json::to_vec(&*ros).unwrap_or_default()) {
            tracing::warn!("MOS: cannot save running orders: {e}");
        }
    }
}

/// What the Core said last: its MOS ID and whether its MOS is on.
static DEVICE: Mutex<Option<(String, bool)>> = Mutex::new(None);

fn device() -> (String, bool) {
    DEVICE
        .lock()
        .ok()
        .and_then(|d| d.clone())
        .unwrap_or_default()
}

/// What the HTML5 plugin needs to build items (`GET /api/mos/info`).
pub fn info(state: &Shared) -> Value {
    let (mos_id, enabled) = device();
    json!({
        "mosId": mos_id,
        "enabled": enabled,
        "projectId": state.config.load().mos.project_id,
        "schema": SCHEMA,
        "air": AIR.lock().ok().and_then(|a| a.clone()).unwrap_or_default(),
    })
}

// ------------------------------------------------- following the Core ----

const RUNNING_ORDERS: &str = "/api/mos/running-orders";
/// Longer than the Core holds a long poll (about 25 s).
const LONG_POLL: Duration = Duration::from_secs(40);
const RETRY_FIRST: Duration = Duration::from_secs(2);
const RETRY_MAX: Duration = Duration::from_secs(60);

fn rev_text(v: &Value) -> Option<String> {
    match v {
        Value::Number(n) => Some(n.to_string()),
        Value::String(s) if !s.is_empty() => Some(s.clone()),
        _ => None,
    }
}

/// Waits until the project of the settings (`mos.projectId`) changes.
async fn project_changed(
    state: &Shared,
    events: &mut tokio::sync::broadcast::Receiver<Arc<crate::state::Sent>>,
    project_id: &mut String,
) {
    loop {
        match events.recv().await {
            Ok(ev) if !matches!(&ev.event, crate::state::Event::Changed { what } if what == "config") => {
                continue
            }
            Err(tokio::sync::broadcast::error::RecvError::Closed) => {
                std::future::pending::<()>().await
            }
            _ => {}
        }
        let now = state.config.load().mos.project_id.clone();
        if now != *project_id {
            *project_id = now;
            return;
        }
    }
}

/// Follows the running orders of the Core while the engine cycle lasts.
pub async fn run(state: Shared) {
    let closing = crate::state::until_true(state.closing.subscribe());
    tokio::pin!(closing);
    let mut events = state.events.subscribe();
    let mut project_id = state.config.load().mos.project_id.clone();
    let mut rev: Option<String> = None;
    let mut retry = RETRY_FIRST;
    let mut failing = false;
    loop {
        let path = match &rev {
            Some(r) => format!("{RUNNING_ORDERS}?rev={}", crate::core::encode(r)),
            None => RUNNING_ORDERS.to_string(),
        };
        let asked = Instant::now();
        let poll =
            tokio::task::spawn_blocking(move || crate::core::core().get_waiting(&path, LONG_POLL));
        let got = tokio::select! {
            _ = &mut closing => return,
            r = poll => r.map_err(|e| e.to_string()).and_then(|r| r),
            // Placed again in the project of the settings.
            _ = project_changed(&state, &mut events, &mut project_id) => {
                rev = None;
                continue;
            }
        };
        let feed = got.and_then(|v| {
            serde_json::from_value::<Feed>(v).map_err(|e| format!("Core {RUNNING_ORDERS}: {e}"))
        });
        match feed {
            Ok(feed) => {
                if failing {
                    tracing::info!("MOS: following the running orders of the Core");
                }
                failing = false;
                retry = RETRY_FIRST;
                let next = rev_text(&feed.rev);
                let quick = feed.unchanged || next.is_none() || next == rev;
                if !feed.unchanged {
                    sync(&state, feed).await;
                }
                rev = next;
                // A Core that answers at once: not asked again at once.
                if quick && asked.elapsed() < Duration::from_secs(1) {
                    tokio::select! {
                        _ = &mut closing => return,
                        _ = tokio::time::sleep(Duration::from_secs(2)) => {}
                    }
                }
            }
            Err(e) => {
                // An older Core, its MOS off, or the Core restarting.
                if !failing {
                    tracing::info!("MOS: no running orders from the Core ({e}); trying again");
                }
                failing = true;
                tokio::select! {
                    _ = &mut closing => return,
                    _ = tokio::time::sleep(retry) => {}
                }
                retry = (retry * 2).min(RETRY_MAX);
            }
        }
    }
}

/// Project receiving a running order: the one of the settings, else the
/// project of its first Strata item, else the first project.
async fn target_project(state: &Shared, ro: &RunningOrder) -> Option<String> {
    // The project loaded on a channel of its control room.
    let on_channel = if ro.channels.is_empty() {
        None
    } else {
        state
            .channel_infos()
            .await
            .into_iter()
            .filter(|c| ro.channels.contains(&c.id))
            .find_map(|c| c.project_id)
    };
    let lib = state.library.read().await;
    if let Some(p) = on_channel.filter(|p| lib.get(p).is_some()) {
        return Some(p);
    }
    let chosen = state.config.load().mos.project_id.clone();
    if !chosen.is_empty() && lib.get(&chosen).is_some() {
        return Some(chosen);
    }
    ro.stories
        .iter()
        .flat_map(|s| &s.items)
        .find(|i| !i.project.is_empty() && lib.get(&i.project).is_some())
        .map(|i| i.project.clone())
        .or_else(|| lib.first_id())
}

/// Takes what the Core has: new and changed running orders go to their
/// project, those it no longer has leave theirs.
async fn sync(state: &Shared, feed: Feed) {
    if let Ok(mut d) = DEVICE.lock() {
        *d = Some((feed.mos_id.clone(), feed.enabled));
    }
    // MOS off in the Core: the playlists stay as they are.
    if !feed.enabled {
        return;
    }
    if let Ok(mut a) = AIR.lock() {
        *a = Some(
            feed.running_orders
                .iter()
                .map(|r| {
                    let air = Air {
                        ro: r.id.clone(),
                        room: r.room.clone(),
                        air: r.air.clone(),
                        ready: r.ready,
                    };
                    (playlist_id(&r.id), air)
                })
                .collect(),
        );
    }
    let ros: Vec<RunningOrder> = feed
        .running_orders
        .into_iter()
        .map(|r| r.into_model(&feed.mos_id))
        .filter(|r| !r.id.is_empty())
        .collect();
    let known = state.mos.all();
    for (id, (pid, _)) in &known {
        if !ros.iter().any(|r| &r.id == id) {
            if let Err(e) = unplace(state, pid, id).await {
                tracing::warn!(ro = id, "MOS: {e}");
                continue;
            }
            tracing::info!(ro = id, project = pid, "MOS running order removed");
            state.mos.change(|m| {
                m.remove(id);
            });
        }
    }
    for ro in ros {
        let Some(pid) = target_project(state, &ro).await else {
            tracing::warn!(ro = ro.id, "MOS: no project to receive the running order");
            continue;
        };
        let before = known.get(&ro.id);
        if before.is_some_and(|(p, r)| *p == pid && *r == ro) {
            // Said again now and then: the Core keeps the last state and drops what it has.
            report_ready(&ro, state.project(&pid).await.as_deref());
            continue;
        }
        // Moved to another project (the settings changed).
        if let Some((old, _)) = before.filter(|(p, _)| *p != pid) {
            if let Err(e) = unplace(state, old, &ro.id).await {
                tracing::warn!(ro = ro.id, "MOS: {e}");
            }
        }
        match place(state, &pid, &ro).await {
            Ok(n) => {
                tracing::info!(
                    ro = ro.id,
                    items = n,
                    project = pid,
                    "MOS running order received"
                );
                report_ready(&ro, state.project(&pid).await.as_deref());
                state.mos.change(|m| {
                    m.insert(ro.id.clone(), (pid, ro));
                });
            }
            Err(e) => tracing::warn!(ro = ro.id, "MOS: {e}"),
        }
    }
}

async fn place(state: &Shared, project_id: &str, ro: &RunningOrder) -> Result<usize, String> {
    let _edit = state.edits.lock().await;
    let mut p = (*state.project(project_id).await.ok_or("no such project")?).clone();
    let n = apply_to_project(&mut p, ro);
    state.save_project(p).await.map_err(|e| e.to_string())?;
    Ok(n)
}

async fn unplace(state: &Shared, project_id: &str, ro_id: &str) -> Result<(), String> {
    let _edit = state.edits.lock().await;
    let Some(p) = state.project(project_id).await else {
        return Ok(());
    };
    let mut p = (*p).clone();
    remove_from_project(&mut p, ro_id);
    state
        .save_project(p)
        .await
        .map(|_| ())
        .map_err(|e| e.to_string())
}

// ------------------------------------------ the state sent to the NCS ----

/// The items said READY / NOT READY lately (not said again on each pass):
/// forgotten every few minutes, and when a state did not reach the Core, so
/// everything is said again — the Core drops what the newsroom already has.
static SAID: Mutex<Option<(std::time::Instant, HashSet<String>)>> = Mutex::new(None);
const SAY_AGAIN: std::time::Duration = std::time::Duration::from_secs(300);

/// `POST /api/mos/stat` of an item: `status` READY, NOT READY, PLAY, STOP.
fn stat(ro: &RunningOrder, story: &Story, item: &MosItem, status: &str) -> Value {
    json!({
        "roId": ro.id,
        "storyId": story.id,
        "itemId": item.id,
        "objId": item.obj_id,
        "channel": item.channel,
        "status": status,
    })
}

/// Sends the states to the Core one after the other.
fn send_stat(body: Value) {
    static OUTBOX: OnceLock<Option<tokio::sync::mpsc::UnboundedSender<Value>>> = OnceLock::new();
    if !device().1 {
        return;
    }
    let tx = OUTBOX.get_or_init(|| {
        let rt = tokio::runtime::Handle::try_current().ok()?;
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<Value>();
        rt.spawn(async move {
            let mut failing = false;
            while let Some(b) = rx.recv().await {
                // A few tries (the Core restarting), then READY / NOT READY are said
                // again on the next pass.
                for attempt in 0..4 {
                    let body = b.clone();
                    let r = tokio::task::spawn_blocking(move || {
                        crate::core::core().post("/api/mos/stat", &body)
                    })
                    .await;
                    match r.map_err(|e| e.to_string()).and_then(|r| r) {
                        Ok(_) => {
                            failing = false;
                            break;
                        }
                        Err(e) => {
                            if !failing {
                                failing = true;
                                tracing::warn!(
                                    "MOS: the state of an item did not reach the Core: {e}"
                                );
                            }
                            *SAID.lock().unwrap_or_else(|e| e.into_inner()) = None;
                            if attempt < 3 {
                                tokio::time::sleep(std::time::Duration::from_secs(2)).await;
                            }
                        }
                    }
                }
            }
        });
        Some(tx)
    });
    if let Some(tx) = tx {
        let _ = tx.send(body);
    }
}

/// After a running order is received or changed, and again now and then:
/// READY for our items the project can play, NOT READY for those it cannot
/// (a template missing).
fn report_ready(ro: &RunningOrder, project: Option<&Project>) {
    let mut said = SAID.lock().unwrap_or_else(|e| e.into_inner());
    if said
        .as_ref()
        .is_some_and(|(at, _)| at.elapsed() > SAY_AGAIN)
    {
        *said = None;
    }
    let (_, said) = said.get_or_insert_with(|| (std::time::Instant::now(), HashSet::new()));
    for story in &ro.stories {
        for item in &story.items {
            let ok = project.is_some_and(|p| p.template(&item.template).is_some());
            let key = format!("{}|{}", rundown_id(ro, story, item), ok);
            if said.insert(key) {
                send_stat(stat(
                    ro,
                    story,
                    item,
                    if ok { "READY" } else { "NOT READY" },
                ));
            }
        }
    }
}

/// Sends the state of the newsroom's items while the engine cycle lasts:
/// PLAY when one of them goes on air (on any channel), STOP when it goes
/// out; READY / NOT READY as running orders come (see [`report_ready`]).
pub async fn report(state: Shared) {
    let mut events = state.events.subscribe();
    let mut on_air: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let closing = crate::state::until_true(state.closing.subscribe());
    tokio::pin!(closing);
    loop {
        let ev = tokio::select! {
            _ = &mut closing => break,
            ev = events.recv() => ev,
        };
        let ev = match ev {
            Ok(ev) => ev,
            Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
            Err(_) => break,
        };
        let crate::state::Event::Channel {
            channel_id,
            state: ch,
            ..
        } = &ev.event
        else {
            continue;
        };
        let now: BTreeSet<String> = ch
            .layers
            .values()
            .filter(|i| {
                !matches!(
                    i.phase,
                    cg_core::playout::Phase::Out | cg_core::playout::Phase::OutHold
                )
            })
            .filter_map(|i| i.rundown_id.clone())
            .filter(|r| r.starts_with("mos:"))
            .collect();
        let was = on_air
            .insert(channel_id.clone(), now.clone())
            .unwrap_or_default();
        let others: BTreeSet<String> = on_air
            .iter()
            .filter(|(c, _)| *c != channel_id)
            .flat_map(|(_, s)| s.iter().cloned())
            .collect();
        let changes: Vec<(&String, &str)> = now
            .difference(&was)
            .map(|r| (r, "PLAY"))
            .chain(
                was.difference(&now)
                    .filter(|r| !others.contains(*r))
                    .map(|r| (r, "STOP")),
            )
            .collect();
        if changes.is_empty() {
            continue;
        }
        let ros: Vec<RunningOrder> = state.mos.all().into_values().map(|(_, ro)| ro).collect();
        for (rid, status) in changes {
            'find: for ro in &ros {
                for story in &ro.stories {
                    for item in &story.items {
                        if rundown_id(ro, story, item) == *rid {
                            send_stat(stat(ro, story, item, status));
                            break 'find;
                        }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_state_of_an_item_goes_back_with_its_ids() {
        let item = MosItem {
            id: "I1".into(),
            obj_id: "OBJ<1>".into(),
            channel: "CG1".into(),
            ..Default::default()
        };
        let story = Story {
            id: "S1".into(),
            slug: String::new(),
            items: vec![item.clone()],
        };
        let ro = RunningOrder {
            id: "RO1".into(),
            slug: String::new(),
            stories: vec![story.clone()],
            channels: Vec::new(),
        };
        assert_eq!(
            stat(&ro, &story, &item, "PLAY"),
            json!({"roId": "RO1", "storyId": "S1", "itemId": "I1", "objId": "OBJ<1>", "channel": "CG1", "status": "PLAY"})
        );
        assert_eq!(rundown_id(&ro, &story, &item), "mos:RO1:S1:I1");
    }

    #[test]
    fn running_orders_never_share_a_playlist() {
        assert_eq!(playlist_id("RO-1"), "mos-RO-1");
        let (a, b) = (playlist_id("RO.1"), playlist_id("RO/1"));
        assert_ne!(a, b);
        assert!(a.starts_with("mos-RO-1-"));
        assert_eq!(a, playlist_id("RO.1"), "stable");
    }

    /// A running order as the Core gives it.
    fn feed() -> Feed {
        serde_json::from_value(json!({
            "rev": 7, "enabled": true, "mosId": "strata.mos",
            "runningOrders": [{
                "id": "RO-1", "slug": "Evening news", "updated": "2026-12-05T18:00:00Z",
                "stories": [
                    {"id": "S1", "slug": "Opening", "items": [
                        {"id": "1", "slug": "LT Ada", "mosId": "strata.mos", "objId": "graphics:demo/lower-third", "channel": "CG1", "abstract": "",
                         "metadata": [
                            {"schema": "http://other.example/x", "payload": "<other/>"},
                            {"schema": SCHEMA, "payload": "<strata project=\"demo\" template=\"lower-third\" zone=\"lower-third\"><field key=\"name\">Ada &amp; co</field><field key=\"title\">Mathematician</field></strata>"}
                         ], "xml": ""},
                        {"id": "2", "slug": "Video", "mosId": "video.server", "objId": "v", "channel": "", "abstract": "", "metadata": [], "xml": "<item><itemID>2</itemID></item>"},
                        {"id": "3", "slug": "Unknown", "mosId": "STRATA.MOS", "objId": "z", "channel": "", "abstract": "", "metadata": [], "xml": ""},
                        {"id": "4", "slug": "Clip", "mosId": "strata.mos", "objId": "livecut:7", "channel": "", "abstract": "", "metadata": [], "xml": ""}
                    ]},
                    {"id": "S2", "slug": "Sport", "items": [
                        {"id": "1", "slug": "Score", "mosId": "", "objId": "y", "channel": "", "abstract": "", "metadata": [],
                         "xml": "<item><itemID>1</itemID><mosExternalMetadata><mosPayload><pulsecg project=\"demo\" template=\"score-bug\"/></mosPayload></mosExternalMetadata></item>"}
                    ]}
                ]
            }]
        }))
        .unwrap()
    }

    #[test]
    fn core_running_orders_become_items() {
        let f = feed();
        assert_eq!(rev_text(&f.rev).as_deref(), Some("7"));
        let device = f.mos_id.clone();
        let ro = f
            .running_orders
            .into_iter()
            .next()
            .unwrap()
            .into_model(&device);
        assert_eq!((ro.slug.as_str(), ro.stories.len()), ("Evening news", 2));
        let s1 = &ro.stories[0].items;
        // The video server's item is not ours, nor another plugin's; the Core's device keeps its own.
        assert_eq!(
            s1.iter().map(|i| i.id.as_str()).collect::<Vec<_>>(),
            ["1", "3"]
        );
        assert_eq!(
            (
                s1[0].project.as_str(),
                s1[0].template.as_str(),
                s1[0].zone.as_str(),
                s1[0].channel.as_str()
            ),
            ("demo", "lower-third", "lower-third", "CG1")
        );
        assert_eq!(s1[0].data["name"], "Ada & co");
        assert!(s1[1].template.is_empty());
        // Older items: <pulsecg>, found in the whole item.
        assert_eq!(ro.stories[1].items[0].template, "score-bug");
        let unchanged: Feed = serde_json::from_value(json!({"rev": 7, "unchanged": true})).unwrap();
        assert!(unchanged.unchanged && unchanged.running_orders.is_empty());
    }

    #[test]
    fn running_order_to_playlist() {
        let f = feed();
        let device = f.mos_id.clone();
        let mut ro = f
            .running_orders
            .into_iter()
            .next()
            .unwrap()
            .into_model(&device);
        let mut p = cg_core::sample::demo_project();
        assert_eq!(apply_to_project(&mut p, &ro), 2);
        let items: Vec<_> = p
            .rundown
            .iter()
            .filter(|r| r.playlist == "mos-RO-1")
            .collect();
        assert_eq!(items[0].data["name"], "Ada & co");
        assert_eq!(items[0].id, "mos:RO-1:S1:1");
        assert_eq!(items[1].template_id, "score-bug");
        assert!(p
            .playlists
            .iter()
            .any(|x| x.id == "mos-RO-1" && x.name == "Evening news"));

        // The Core sends it again without the lower third: replaced.
        ro.stories[0].items.remove(0);
        assert_eq!(apply_to_project(&mut p, &ro), 1);
        assert_eq!(
            p.rundown
                .iter()
                .filter(|r| r.playlist == "mos-RO-1")
                .count(),
            1
        );
        remove_from_project(&mut p, "RO-1");
        assert!(!p.rundown.iter().any(|r| r.playlist == "mos-RO-1"));
        assert!(!p.playlists.iter().any(|x| x.id == "mos-RO-1"));
    }

    #[test]
    fn one_playlist_per_page() {
        let f = feed();
        let device = f.mos_id.clone();
        let mut ro = f
            .running_orders
            .into_iter()
            .next()
            .unwrap()
            .into_model(&device);
        ro.stories[0].items[0].playlist = "A01 TITRES".into();
        ro.stories[1].items[0].playlist = "A02 SPORT".into();
        let mut p = cg_core::sample::demo_project();
        assert_eq!(apply_to_project(&mut p, &ro), 2);
        let names: Vec<&str> = p
            .playlists
            .iter()
            .filter(|x| x.id.starts_with("mos-RO-1"))
            .map(|x| x.name.as_str())
            .collect();
        assert_eq!(
            names,
            ["Evening news · A01 TITRES", "Evening news · A02 SPORT"]
        );
        assert!(p.rundown.iter().all(|r| r.playlist != "mos-RO-1"));
        // Back to one playlist.
        for s in ro.stories.iter_mut() {
            for i in s.items.iter_mut() {
                i.playlist.clear();
            }
        }
        apply_to_project(&mut p, &ro);
        assert_eq!(
            p.playlists
                .iter()
                .filter(|x| x.id.starts_with("mos-RO-1"))
                .count(),
            1
        );
        remove_from_project(&mut p, "RO-1");
        assert!(!p.playlists.iter().any(|x| x.id.starts_with("mos-RO-1")));
    }

    #[test]
    fn templates_are_objects_for_the_core() {
        let p = Arc::new(cg_core::sample::demo_project());
        let v = objects(std::slice::from_ref(&p));
        let list = v["objects"].as_array().unwrap();
        assert_eq!(list.len(), p.templates.len());
        let t = &p.templates[0];
        let o = &list[0];
        assert_eq!(o["objID"], format!("graphics:{}/{}", p.id, t.id));
        assert_eq!(o["objType"], "STILL");
        let meta = &o["mosExternalMetadata"][0];
        assert_eq!(meta["mosSchema"], SCHEMA);
        // The payload reads back as an item of this template.
        let mut item = MosItem::default();
        assert!(read_payload(
            meta["mosPayload"].as_str().unwrap(),
            &mut item
        ));
        assert_eq!(
            (item.project.as_str(), item.template.as_str()),
            (p.id.as_str(), t.id.as_str())
        );
    }
}
