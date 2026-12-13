use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

use cg_core::{ChannelState, Command, Project, ReadMode};
use cg_render::slate::SlateStyle;
use cg_render::Renderer;
use serde::{Deserialize, Serialize};
use tokio::sync::{broadcast, watch, Notify, RwLock};

use crate::auth::Auth;
use crate::config::{slate_style, ChannelConfig, ServerConfig};
use crate::library::{Library, ProjectSummary};

/// Messages pushed to WebSocket clients (filtered per user by the session).
// Made once and shared by every client (`Arc<Sent>`): its size does not matter.
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum Event {
    /// A project was created or saved.
    Project {
        project: Arc<Project>,
    },
    ProjectDeleted {
        id: String,
    },
    /// A project saved with only one of its templates (or drafts) changed
    /// or added: that template, not the whole project.
    #[serde(rename_all = "camelCase")]
    ProjectTemplate {
        project_id: String,
        draft: bool,
        template: Box<cg_core::Template>,
    },
    /// Channel list or loaded projects changed.
    Channels {
        channels: Vec<ChannelInfo>,
    },
    /// Playout state of one channel.
    #[serde(rename_all = "camelCase")]
    Channel {
        channel_id: String,
        state: ChannelState,
        server_time: i64,
    },
    /// Who has the Operator open, on which channel.
    Presence {
        present: Vec<crate::antenna::Present>,
    },
    /// The zones held by operators on a channel changed. `takenFrom` is the
    /// user who lost a zone to another.
    #[serde(rename_all = "camelCase")]
    ZoneLocks {
        channel_id: String,
        locks: Vec<crate::antenna::ZoneLock>,
        taken_from: Option<String>,
    },
    /// A template's edit lock changed (taken, renewed after a take over,
    /// released). `takenFrom` is the designer tab that lost it.
    #[serde(rename_all = "camelCase")]
    Lock {
        project_id: String,
        template_id: String,
        lock: Option<crate::locks::Lock>,
        taken_from: Option<String>,
    },
    /// A data source was checked or changed (the value itself is fetched
    /// with GET /api/data/sources/{id}/value).
    Data {
        source: String,
        status: crate::datasources::Status,
    },
    /// A list other clients show changed and should be fetched again:
    /// `media` (shared media), `media:<project>`, `sources`, `config`.
    Changed {
        what: String,
    },
    /// Folders of the project list changed.
    Folders {
        folders: crate::media::Folders,
    },
    /// A new entry of the as-run log.
    AsRun {
        entry: Box<crate::asrun::Entry>,
    },
    /// What is programmed on a channel changed (`crate::schedule`).
    #[serde(rename_all = "camelCase")]
    Schedule {
        channel_id: String,
        items: Vec<crate::schedule::View>,
    },
    /// A project's social desk changed (`crate::social::moderation`).
    #[serde(rename_all = "camelCase")]
    Social {
        project_id: String,
        change: Box<crate::social::moderation::Change>,
    },
    Error {
        message: String,
    },
}

/// An event as broadcast: written as JSON once, for every client that
/// gets it as it is (not once per client).
#[derive(Debug)]
pub struct Sent {
    pub event: Event,
    json: std::sync::OnceLock<Option<axum::extract::ws::Utf8Bytes>>,
}

impl Sent {
    pub fn json(&self) -> Option<axum::extract::ws::Utf8Bytes> {
        self.json
            .get_or_init(|| serde_json::to_string(&self.event).ok().map(Into::into))
            .clone()
    }
}

/// The events of the server, to the WebSocket clients and the control API.
pub struct Events(broadcast::Sender<Arc<Sent>>);

impl Events {
    pub fn new(capacity: usize) -> Self {
        Self(broadcast::channel(capacity).0)
    }

    pub fn send(&self, event: Event) -> Result<usize, broadcast::error::SendError<Arc<Sent>>> {
        self.0.send(Arc::new(Sent {
            event,
            json: Default::default(),
        }))
    }

    pub fn subscribe(&self) -> broadcast::Receiver<Arc<Sent>> {
        self.0.subscribe()
    }
}

/// The project a channel shows, for its clock: read without waiting on
/// the locks a save or a command holds (an `Arc` swapped under a lock
/// held only for that).
#[derive(Default)]
pub struct Loaded(std::sync::RwLock<Option<Arc<Project>>>);

impl Loaded {
    pub fn new(p: Option<Arc<Project>>) -> Self {
        Self(std::sync::RwLock::new(p))
    }

    pub fn get(&self) -> Option<Arc<Project>> {
        self.0.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    pub fn set(&self, p: Option<Arc<Project>>) {
        *self.0.write().unwrap_or_else(|e| e.into_inner()) = p;
    }
}

/// Messages accepted from WebSocket clients.
#[derive(Debug, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum ClientMessage {
    #[serde(rename_all = "camelCase")]
    Command {
        channel_id: String,
        command: Command,
        /// The outputs it goes to (none: as [`Shared::command`] says).
        #[serde(default)]
        buses: Vec<u32>,
    },
    /// The Operator of this channel is open here (`None`: closed).
    #[serde(rename_all = "camelCase")]
    Presence { channel_id: Option<String> },
}

/// A channel as shown to clients.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ChannelInfo {
    pub id: String,
    pub name: String,
    pub width: u32,
    pub height: u32,
    pub frame_rate: cg_core::FrameRate,
    /// Two fields a frame (the rate counts fields).
    pub interlaced: bool,
    pub project_id: Option<String>,
    /// What the channel goes out to: "SDI · name", "NDI · name"…
    pub outputs: Vec<String>,
    /// Extra pictures of the channel (9:16…), each with its HTML5 page
    /// /output/<channel>/<rendition>.
    pub renditions: Vec<RenditionInfo>,
    /// Still picture shown while no project is loaded ("" = none).
    pub slate: String,
    /// The design shown while no project is loaded.
    pub slate_style: SlateStyle,
    /// Its HTML5 pages (`/output/<path>`).
    pub html5: Vec<Html5Info>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Html5Info {
    pub path: String,
    /// "main" or a rendition's id.
    pub picture: String,
    /// CSS background ("" = transparent).
    pub background: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RenditionInfo {
    pub id: String,
    pub name: String,
    pub width: u32,
    pub height: u32,
    pub slate: String,
    pub slate_style: SlateStyle,
    /// An output of its own (> 0: shows only the playlists sent to it).
    #[serde(skip_serializing_if = "is_zero")]
    pub bus: u32,
}

fn is_zero(n: &u32) -> bool {
    *n == 0
}

pub struct ChannelRt {
    /// Its settings (its outputs change while it runs: `engine::reconfigure`).
    pub config: arc_swap::ArcSwap<ChannelConfig>,
    pub project_id: RwLock<Option<String>>,
    pub state: RwLock<ChannelState>,
    /// The project loaded (`project_id`), for the clock (set with it).
    pub loaded: Loaded,
    /// The state the clock published last (the same one is not sent again).
    pub published: Mutex<Option<ChannelState>>,
    /// Changed since it was last saved to disk.
    pub dirty: std::sync::atomic::AtomicBool,
    /// Zones held by operators, actions that can be undone.
    pub ops: crate::antenna::ChannelOps,
    /// Its outputs changed: the settings its clock takes at the next tick.
    pub next: std::sync::Mutex<Option<Arc<ChannelConfig>>>,
}

/// What a channel has on air, kept on disk so a restart (or a crash) puts
/// it back: graphics, their data, running timers (timestamps).
#[derive(Serialize, Deserialize)]
struct OnAir {
    project_id: Option<String>,
    state: ChannelState,
}

fn on_air_path(data_dir: &std::path::Path, channel: &str) -> PathBuf {
    let safe: String = channel
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    data_dir.join("on-air").join(format!("{safe}.json"))
}

/// What the channel had on air with this project, when the engine stopped.
pub fn load_on_air(
    data_dir: &std::path::Path,
    channel: &str,
    project: Option<&str>,
) -> ChannelState {
    std::fs::read(on_air_path(data_dir, channel))
        .ok()
        .and_then(|b| serde_json::from_slice::<OnAir>(&b).ok())
        .filter(|o| o.project_id.as_deref() == project)
        .map(|o| o.state)
        .unwrap_or_default()
}

/// Saves what the channel has on air (written aside, then renamed).
pub fn save_on_air(
    data_dir: &std::path::Path,
    channel: &str,
    project: Option<String>,
    state: ChannelState,
) {
    let path = on_air_path(data_dir, channel);
    let res = (|| -> std::io::Result<()> {
        std::fs::create_dir_all(path.parent().expect("in a folder"))?;
        let tmp = path.with_extension("json.tmp");
        std::fs::write(
            &tmp,
            serde_json::to_vec(&OnAir {
                project_id: project,
                state,
            })?,
        )?;
        std::fs::rename(tmp, &path)
    })();
    if let Err(e) = res {
        tracing::warn!("cannot save what {channel} has on air: {e}");
    }
}

impl ChannelRt {
    /// The tracked cameras the templates of its project follow.
    pub fn cameras(&self) -> BTreeSet<String> {
        self.loaded.get().map(|p| crate::cameras::of_project(&p)).unwrap_or_default()
    }

    /// The tracked cameras its graphics on air follow (taken, held or going out).
    pub fn cameras_on_air(&self, st: &ChannelState) -> BTreeSet<String> {
        self.loaded.get().map(|p| crate::cameras::on_air(&p, st)).unwrap_or_default()
    }

    pub async fn info(&self) -> ChannelInfo {
        let c = &self.config;
        let outputs = c
            .load()
            .pictures()
            .into_iter()
            .flat_map(|(_, _, _, o)| {
                o.core
                    .iter()
                    .filter(|o| o.enabled)
                    .map(|o| o.name.clone())
                    .chain(o.html5.iter().map(|o| format!("HTML5 · {}", o.name)))
            })
            .collect();
        ChannelInfo {
            id: c.load().id.clone(),
            name: c.load().name.clone(),
            width: c.load().width,
            height: c.load().height,
            frame_rate: c.load().frame_rate,
            interlaced: c.load().interlaced,
            project_id: self.project_id.read().await.clone(),
            outputs,
            renditions: c
                .load()
                .renditions
                .iter()
                .map(|r| RenditionInfo {
                    id: r.id.clone(),
                    name: r.name.clone(),
                    width: r.width,
                    height: r.height,
                    slate: r.slate.clone(),
                    slate_style: slate_style(r.slate_style, &r.slate),
                    bus: r.bus,
                })
                .collect(),
            slate: c.load().slate.clone(),
            slate_style: slate_style(c.load().slate_style, &c.load().slate),
            html5: c
                .load()
                .pictures()
                .into_iter()
                .flat_map(|(picture, _, _, o)| {
                    o.html5.iter().map(move |h| Html5Info {
                        path: h.path.clone(),
                        picture: picture.to_string(),
                        background: h.background.clone(),
                    })
                })
                .collect(),
        }
    }
}

pub struct AppState {
    pub data_dir: PathBuf,
    pub library: RwLock<Library>,
    pub channels: BTreeMap<String, Arc<ChannelRt>>,
    pub events: Events,
    pub renderer: Mutex<Renderer>,
    /// Thumbnails made last (PNG), see `crate::thumbs`.
    pub thumbs: crate::thumbs::Thumbs,
    /// Held while a project is written to disk: saves one after the other,
    /// without holding the library (the playout clocks read it).
    pub saving: tokio::sync::Mutex<()>,
    /// Users and sessions outlive engine restarts.
    pub auth: Arc<Auth>,
    /// What the Operator drives elsewhere (`crate::sim`).
    pub sims: crate::sim::Sims,
    /// Running orders received from the newsroom system (MOS).
    pub mos: Arc<crate::mos::Store>,
    /// Data connectors and their latest values.
    pub data: Arc<crate::datasources::Hub>,
    /// Social network connections and their messages.
    pub social: Arc<crate::social::Hub>,
    /// What each project does with them: moderation, hashtags, on air.
    pub moderation: Arc<crate::social::moderation::Desk>,
    /// Who edits which template in the designer.
    pub locks: Arc<crate::locks::Locks>,
    /// Held from reading a project to saving it, so two edits at the same
    /// time (an autosave and a rundown change…) never undo each other.
    pub edits: tokio::sync::Mutex<()>,
    /// Whether each video output runs, by channel and output id.
    pub output_status: Arc<OutputStatus>,
    /// Live video inputs (kept across engine restarts).
    pub inputs: Arc<crate::inputs::Inputs>,
    /// Camera tracking inputs (kept across engine restarts).
    pub tracking: Arc<crate::tracking::Tracking>,
    /// The people the tracked cameras see (kept across engine restarts).
    pub people: Arc<crate::people::People>,
    /// The sweeps of the empty set by the heads (VISCA over IP).
    pub sweeps: Arc<crate::sweep::Sweeps>,
    /// Load of the machine, the channels, outputs and inputs (kept across engine restarts).
    pub perf: Arc<crate::perf::Perf>,
    /// The settings (those applied while the engine runs replace it).
    pub config: arc_swap::ArcSwap<ServerConfig>,
    pub started_at: SystemTime,
    /// Ask the server loop to rebuild the engine with fresh settings.
    pub restart: Notify,
    /// The Core said its settings for Graphics changed: the inputs follow its sources.
    pub access_changed: Notify,
    /// Flips to true when this cycle ends, so long-lived WebSockets close.
    pub closing: watch::Sender<bool>,
    /// Who has the Operator open, on which channel.
    pub presence: crate::antenna::Presence,
    /// Takes and outs programmed in advance.
    pub schedule: crate::schedule::Schedule,
}

pub type Shared = Arc<AppState>;

/// State of one video output (SDI, ST 2110, NDI).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OutputState {
    pub ok: bool,
    pub message: String,
    /// The full error, when it says more than `message`.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub detail: String,
}

/// Video output states, by channel id then output id.
#[derive(Default)]
pub struct OutputStatus {
    map: std::sync::Mutex<BTreeMap<String, BTreeMap<String, OutputState>>>,
}

impl OutputStatus {
    pub fn set(&self, channel: &str, output: &str, ok: bool, message: impl Into<String>) {
        self.set_detailed(channel, output, ok, message, String::new());
    }

    pub fn set_detailed(
        &self,
        channel: &str,
        output: &str,
        ok: bool,
        message: impl Into<String>,
        detail: String,
    ) {
        let mut map = self.map.lock().unwrap_or_else(|e| e.into_inner());
        map.entry(channel.into()).or_default().insert(
            output.into(),
            OutputState {
                ok,
                message: message.into(),
                detail,
            },
        );
    }

    /// Forgets an output (removed from the settings).
    pub fn remove(&self, channel: &str, output: &str) {
        let mut map = self.map.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(c) = map.get_mut(channel) {
            c.remove(output);
        }
    }

    /// Forgets a channel's outputs (the engine restarts them).
    pub fn reset(&self, channel: &str) {
        let mut map = self.map.lock().unwrap_or_else(|e| e.into_inner());
        map.remove(channel);
    }

    pub fn snapshot(&self) -> BTreeMap<String, BTreeMap<String, OutputState>> {
        self.map.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }
}

pub fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

impl AppState {
    /// Tells the clients that a list changed (see [`Event::Changed`]).
    pub fn changed(&self, what: impl Into<String>) {
        let _ = self.events.send(Event::Changed { what: what.into() });
    }

    /// The media (`/assets/…`): the space the Core gives, else `<data>/assets`.
    pub fn assets_dir(&self) -> PathBuf {
        crate::space::media_dir(&self.data_dir)
    }

    pub fn channel(&self, id: &str) -> Option<&Arc<ChannelRt>> {
        self.channels.get(id)
    }

    /// A channel, or a simulation of one (`crate::sim`).
    pub fn channel_or_sim(&self, id: &str) -> Option<Arc<ChannelRt>> {
        match self.channels.get(id) {
            Some(c) => Some(c.clone()),
            None => self.sims.get(id),
        }
    }

    /// The channel an output page `/output/<at>` plays: the one of the HTML5
    /// output at that address, else the channel of that id (older links).
    pub fn output_channel(&self, at: &str) -> Option<String> {
        self.channels
            .values()
            .find(|c| {
                c.config
                    .load()
                    .pictures()
                    .iter()
                    .any(|(_, _, _, o)| o.html5.iter().any(|h| h.path.eq_ignore_ascii_case(at)))
            })
            .map(|c| c.config.load().id.clone())
            .or_else(|| self.channels.contains_key(at).then(|| at.to_string()))
    }

    pub async fn project(&self, id: &str) -> Option<Arc<Project>> {
        self.library.read().await.get(id)
    }

    /// The projects, training ones aside (crate::learn).
    pub async fn summaries(&self) -> Vec<ProjectSummary> {
        let training = crate::learn::projects(&self.data_dir);
        let lib = self.library.read().await;
        lib.list()
            .filter(|p| !training.contains(&p.id) && p.id != crate::widgets::HOST)
            .map(|p| lib.summary(p))
            .collect()
    }

    pub async fn channel_infos(&self) -> Vec<ChannelInfo> {
        let mut out = Vec::new();
        for c in self.channels.values() {
            out.push(c.info().await);
        }
        out
    }

    pub async fn save_project(&self, mut project: Project) -> anyhow::Result<Arc<Project>> {
        project.ensure_zones();
        // An older project (a file imported, a version restored): its tracking the project's.
        crate::cameras::migrate_project(&mut project, &self.config.load().inputs);
        // Written (compact) off the library lock, saves in turn; the
        // library is locked only to swap the project in.
        let _saving = self.saving.lock().await;
        let p = Arc::new(project);
        let (dir, file) = (self.library.read().await.dir().to_path_buf(), p.clone());
        tokio::task::spawn_blocking(move || Library::write_file(&dir, &file)).await??;
        let old = self.library.write().await.insert(p.clone());
        for ch in self.channels.values().cloned().chain(self.sims.all()) {
            let pid = ch.project_id.read().await;
            if pid.as_deref() == Some(p.id.as_str()) {
                ch.loaded.set(Some(p.clone()));
            }
        }
        let event = match old.as_deref().and_then(|old| template_change(old, &p)) {
            Some((draft, template)) => Event::ProjectTemplate {
                project_id: p.id.clone(),
                draft,
                template: Box::new(template),
            },
            None => Event::Project { project: p.clone() },
        };
        let _ = self.events.send(event);
        self.settle_cuts();
        Ok(p)
    }

    /// The cameras cut out as the projects the channels play say (each the
    /// one last taken on air with it, `cameras::Leads`).
    pub fn settle_cuts(&self) {
        let playing: Vec<Arc<Project>> = self.channels.values().filter_map(|c| c.loaded.get()).collect();
        self.people.settle(playing.iter().map(|p| &**p));
    }

    pub async fn delete_project(&self, id: &str) -> anyhow::Result<bool> {
        let deleted = {
            let _saving = self.saving.lock().await;
            self.library.write().await.delete(id)?
        };
        if deleted {
            // Unload it from every channel showing it.
            for ch in self.channels.values().cloned().chain(self.sims.all()) {
                let mut pid = ch.project_id.write().await;
                if pid.as_deref() == Some(id) {
                    *pid = None;
                    ch.loaded.set(None);
                    ch.state.write().await.layers.clear();
                }
            }
            self.persist_loaded_projects().await;
            self.settle_cuts();
            let _ = self.events.send(Event::ProjectDeleted { id: id.into() });
            let _ = self.events.send(Event::Channels {
                channels: self.channel_infos().await,
            });
        }
        Ok(deleted)
    }

    /// Loads a project on a channel (clears what is on air).
    pub async fn load_project(
        &self,
        channel_id: &str,
        project_id: Option<String>,
    ) -> Result<(), String> {
        let ch = self.channel(channel_id).ok_or("no such channel")?;
        if let Some(pid) = &project_id {
            if self.project(pid).await.is_none() {
                return Err("no such project".into());
            }
        }
        {
            let mut pid = ch.project_id.write().await;
            let loaded = match &project_id {
                Some(id) => self.project(id).await,
                None => None,
            };
            *pid = project_id;
            ch.loaded.set(loaded);
        }
        {
            // Another project: nothing on air, the channel's tracking and cut out back on.
            let mut st = ch.state.write().await;
            st.layers.clear();
            st.tracking_off = false;
            st.cut_off = false;
        }
        self.settle_cuts();
        self.persist_loaded_projects().await;
        self.broadcast_channel(ch).await;
        let _ = self.events.send(Event::Channels {
            channels: self.channel_infos().await,
        });
        Ok(())
    }

    /// Re-keys graphics on air after zones of a project changed layer.
    pub async fn move_layers(&self, project_id: &str, moves: &[(u32, u32)]) {
        for ch in self.channels.values() {
            if ch.project_id.read().await.as_deref() != Some(project_id) {
                continue;
            }
            {
                let mut st = ch.state.write().await;
                let mut taken: Vec<(u32, cg_core::PlayoutItem)> = moves
                    .iter()
                    .filter_map(|(from, to)| st.layers.remove(from).map(|i| (*to, i)))
                    .collect();
                for (to, item) in taken.drain(..) {
                    st.layers.insert(to, item);
                }
            }
            self.broadcast_channel(ch).await;
        }
    }

    /// Remembers which project each channel shows across restarts.
    async fn persist_loaded_projects(&self) {
        let mut cfg = ServerConfig::load(&self.data_dir);
        for c in cfg.channels.iter_mut() {
            if let Some(rt) = self.channels.get(&c.id) {
                c.project_id = rt.project_id.read().await.clone();
            }
        }
        if let Err(e) = cfg.save(&self.data_dir) {
            tracing::warn!("cannot save loaded projects: {e}");
        }
    }

    /// Tells clients the state the playout clock just made (not the same
    /// one again).
    pub fn publish_channel(&self, ch: &ChannelRt, state: ChannelState) {
        {
            let mut last = ch.published.lock().unwrap_or_else(|e| e.into_inner());
            if last.as_ref() == Some(&state) {
                return;
            }
            *last = Some(state.clone());
        }
        ch.dirty.store(true, std::sync::atomic::Ordering::Relaxed);
        let _ = self.events.send(Event::Channel {
            channel_id: ch.config.load().id.clone(),
            state,
            server_time: now_ms(),
        });
    }

    pub async fn broadcast_channel(&self, ch: &ChannelRt) {
        ch.dirty.store(true, std::sync::atomic::Ordering::Relaxed);
        let state = ch.state.read().await.clone();
        let _ = self.events.send(Event::Channel {
            channel_id: ch.config.load().id.clone(),
            state,
            server_time: now_ms(),
        });
    }

    /// Applies a command on air for `actor`: refused on a zone another
    /// operator holds, kept for an undo, written to the as-run log.
    pub async fn command(
        &self,
        channel_id: &str,
        cmd: Command,
        actor: &crate::antenna::Actor,
    ) -> Result<ChannelState, String> {
        self.command_on(channel_id, cmd, Vec::new(), actor).await
    }

    /// [`Self::command`] for some outputs of the channel (`buses`); none: a
    /// take from a playlist goes to the playlist's outputs, the rest to the antenne.
    pub async fn command_on(
        &self,
        channel_id: &str,
        cmd: Command,
        buses: Vec<u32>,
        actor: &crate::antenna::Actor,
    ) -> Result<ChannelState, String> {
        let ch = self.channel_or_sim(channel_id).ok_or("no such channel")?;
        self.sims.touch(channel_id);
        let pid = ch
            .project_id
            .read()
            .await
            .clone()
            .ok_or("no project loaded on this channel")?;
        let project = self
            .project(&pid)
            .await
            .ok_or("the loaded project no longer exists")?;
        let store = self.data.store();
        let all = channel_buses(&ch.config.load());
        let mut buses: Vec<u32> = buses.into_iter().filter(|b| all.contains(b)).collect();
        if buses.is_empty() {
            if let Command::Take {
                rundown_id: Some(rid),
                ..
            } = &cmd
            {
                buses = playlist_buses(&ch.config.load(), &project, rid);
            }
        }
        if cmd.is_camera() {
            return self.camera_command(&ch, &project, cmd, actor).await;
        }
        let zone = crate::antenna::command_zone(&project, &cmd);
        if let Some(l) = zone.as_deref().and_then(|z| ch.ops.held_by_other(z, actor)) {
            return Err(format!("{} holds this zone", l.user_name));
        }
        // Taking a graphic on a free zone gives it to the operator.
        if let (Command::Take { .. }, Some(z)) = (&cmd, zone.as_deref()) {
            if ch.ops.claim(z, actor, now_ms()) {
                let _ = self.events.send(Event::ZoneLocks {
                    channel_id: channel_id.into(),
                    locks: ch.ops.locks(),
                    taken_from: None,
                });
            }
        }
        // Everything out: but the zones others hold.
        let others: Vec<String> = project
            .zones
            .iter()
            .filter(|z| ch.ops.held_by_other(&z.id, actor).is_some())
            .map(|z| z.id.clone())
            .collect();
        if let Command::Clear {
            zone: None,
            layer: None,
        } = &cmd
        {
            if !others.is_empty() {
                let mut last = Ok(ch.state.read().await.clone());
                for z in project.zones.iter().filter(|z| !others.contains(&z.id)) {
                    let one = Command::Clear {
                        zone: Some(z.id.clone()),
                        layer: None,
                    };
                    last = Box::pin(self.command_on(channel_id, one, all.clone(), actor)).await;
                }
                return last;
            }
        }
        let action = crate::antenna::action_name(&cmd);
        let acted = matches!(cmd, Command::Act { .. });
        let mut values = BTreeMap::new();
        let snapshot = {
            let mut st = ch.state.write().await;
            let before = st.clone();
            let label = crate::antenna::command_label(&project, &before, &cmd);
            let old = zone
                .as_deref()
                .and_then(|z| project.zone(z))
                .and_then(|z| {
                    let bus = buses.first().copied().unwrap_or(0);
                    before
                        .layers
                        .get(&(z.layer + bus * cg_core::playout::BUS_STRIDE))
                })
                .map(|it| it.data.clone())
                .unwrap_or_default();
            if let Command::Update { data, .. }
            | Command::Take {
                data: Some(data), ..
            } = &cmd
            {
                for (k, v) in data {
                    if k.starts_with("__") || old.get(k) == Some(v) {
                        continue;
                    }
                    values.insert(k.clone(), (old.get(k).cloned(), v.clone()));
                }
            }
            let taken = match &cmd {
                Command::Take { rundown_id, .. } => rundown_id.clone(),
                _ => None,
            };
            let is_take = matches!(cmd, Command::Take { .. });
            let mut cmd = cmd;
            // Values set by hand for some seconds: until when, on the server's clock.
            if let Command::Update { data, .. }
            | Command::Take {
                data: Some(data), ..
            } = &mut cmd
            {
                for (k, v) in data.iter_mut() {
                    if let Some(secs) = k
                        .ends_with("__manual")
                        .then(|| v.strip_prefix("for:"))
                        .flatten()
                        .and_then(|n| n.trim().parse::<f64>().ok())
                        .filter(|s| s.is_finite() && *s >= 0.0)
                    {
                        // At most a day: no overflow, and never "manual for ever" by accident.
                        let ms = (secs.min(86_400.0) * 1000.0) as i64;
                        *v = format!("until:{}", now_ms().saturating_add(ms));
                    }
                }
            }
            // A widget's "reload": its graphic's sources are read again now.
            if let Command::Act {
                zone, layer, op, ..
            } = &cmd
            {
                if op == "reload" {
                    let at = layer.or_else(|| {
                        zone.as_deref()
                            .and_then(|z| project.zone(z))
                            .map(|z| z.layer)
                    });
                    if let Some(t) = at
                        .and_then(|l| st.layers.get(&l))
                        .and_then(|it| project.template(&it.template_id))
                    {
                        for src in cg_core::datapath::sources(t) {
                            self.data.refresh(src);
                        }
                    }
                }
            }
            st.apply_routed(&project, cmd, &buses)
                .map_err(|e| e.to_string())?;
            // Taken on air (not in a preview): its camera cuts out as this project says.
            if is_take && self.channels.contains_key(channel_id) {
                self.people.took(&project);
            }
            bind_state(&project, &mut st, &store, None, taken.as_deref(), false);
            if actor.kind != crate::antenna::ActorKind::Auto {
                ch.ops.push_undo(crate::antenna::UndoStep {
                    at: now_ms(),
                    actor: actor.clone(),
                    action: action.into(),
                    label: label.clone(),
                    zone: zone.clone().unwrap_or_default(),
                    count: if action == "clear" {
                        before.layers.len().saturating_sub(st.layers.len())
                    } else {
                        0
                    },
                    before,
                });
            }
            crate::asrun::record(
                self,
                crate::asrun::Entry {
                    at: now_ms(),
                    channel_id: channel_id.into(),
                    channel_name: ch.config.load().name.clone(),
                    project_id: project.id.clone(),
                    project_name: project.name.clone(),
                    action: action.into(),
                    label,
                    zone: zone.clone().unwrap_or_default(),
                    actor: actor.clone(),
                    values: std::mem::take(&mut values),
                    detail: String::new(),
                },
            );
            st.clone()
        };
        let _ = self.events.send(Event::Channel {
            channel_id: channel_id.into(),
            state: snapshot.clone(),
            server_time: now_ms(),
        });
        if acted {
            self.keep_widget_values(&project, &snapshot).await;
        }
        Ok(snapshot)
    }

    /// The channel's cameras: their tracking or their cut out cut or back on
    /// air (never the delay at the mixer). Kept for an undo, written to the
    /// as-run log; nothing when it is so.
    async fn camera_command(
        &self,
        ch: &ChannelRt,
        project: &Project,
        cmd: Command,
        actor: &crate::antenna::Actor,
    ) -> Result<ChannelState, String> {
        let cfg = ch.config.load();
        // The cameras of its graphics on air, else those of its project.
        let all = crate::cameras::of_project(project);
        if all.is_empty() {
            return Err("no template of this project follows a camera".into());
        }
        let airing = crate::cameras::on_air(project, &*ch.state.read().await);
        let inputs = &self.config.load().inputs;
        let label = if airing.is_empty() { &all } else { &airing }
            .iter()
            .map(|c| inputs.iter().find(|i| &i.id == c).map_or_else(|| c.clone(), |i| i.name.clone()))
            .collect::<Vec<_>>()
            .join(", ");
        let detail = match &cmd {
            Command::Tracking { on } | Command::Cut { on } => if *on { "on" } else { "off" }.into(),
            _ => String::new(),
        };
        let action = crate::antenna::action_name(&cmd);
        let snapshot = {
            let mut st = ch.state.write().await;
            let before = st.clone();
            st.apply(project, cmd).map_err(|e| e.to_string())?;
            if (st.tracking_off, st.cut_off) == (before.tracking_off, before.cut_off) {
                *st = before;
                return Ok(st.clone());
            }
            if actor.kind != crate::antenna::ActorKind::Auto {
                ch.ops.push_undo(crate::antenna::UndoStep {
                    at: now_ms(),
                    actor: actor.clone(),
                    action: action.into(),
                    label: label.clone(),
                    zone: String::new(),
                    count: 0,
                    before,
                });
            }
            crate::asrun::record(
                self,
                crate::asrun::Entry {
                    at: now_ms(),
                    channel_id: cfg.id.clone(),
                    channel_name: cfg.name.clone(),
                    project_id: project.id.clone(),
                    project_name: project.name.clone(),
                    action: action.into(),
                    label,
                    zone: String::new(),
                    actor: actor.clone(),
                    values: BTreeMap::new(),
                    detail,
                },
            );
            st.clone()
        };
        let _ = self.events.send(Event::Channel {
            channel_id: cfg.id.clone(),
            state: snapshot.clone(),
            server_time: now_ms(),
        });
        Ok(snapshot)
    }

    /// What the operator did on air to built widgets stays with their
    /// rundown item: the next take starts from it (their variables marked to
    /// keep; the others start again).
    async fn keep_widget_values(&self, project: &Project, st: &ChannelState) {
        let mut changes = Vec::new();
        for item in st.layers.values() {
            let (Some(rid), Some(t)) = (&item.rundown_id, project.template(&item.template_id))
            else {
                continue;
            };
            if !t.layers.iter().any(|l| l.widget.is_some()) {
                continue;
            }
            let kept = cg_core::built::kept(&project.widgets, &t.layers, &item.data);
            let drop = cg_core::built::not_kept(&project.widgets, &t.layers);
            let Some(r) = project.rundown.iter().find(|r| &r.id == rid) else {
                continue;
            };
            if kept.iter().all(|(k, v)| r.data.get(k) == Some(v))
                && drop.iter().all(|k| !r.data.contains_key(k))
            {
                continue;
            }
            changes.push((rid.clone(), kept, drop));
        }
        if changes.is_empty() {
            return;
        }
        // A project being saved right now: the next action keeps it all.
        let Ok(_edit) = self.edits.try_lock() else {
            return;
        };
        let Some(p) = self.project(&project.id).await else {
            return;
        };
        let mut p = (*p).clone();
        for (rid, kept, drop) in changes {
            if let Some(r) = p.rundown.iter_mut().find(|r| r.id == rid) {
                r.data.extend(kept);
                for k in drop {
                    r.data.remove(&k);
                }
            }
        }
        if let Err(e) = self.save_project(p).await {
            tracing::warn!(error = %e, "could not keep the widgets' values in the rundown");
        }
    }

    /// Puts the channel back as it was before its last action that can be
    /// undone (the last `UNDO_STEPS` are kept).
    pub async fn undo(
        &self,
        channel_id: &str,
        actor: &crate::antenna::Actor,
    ) -> Result<ChannelState, String> {
        let ch = self.channel_or_sim(channel_id).ok_or("no such channel")?;
        let step = {
            let mut undo = ch.ops.undo.lock().map_err(|_| "busy".to_string())?;
            let last = undo.back().ok_or("nothing to undo")?;
            // Not an action in a zone another operator holds now.
            if let Some(l) = ch.ops.held_by_other(&last.zone, actor) {
                return Err(format!("{} holds this zone", l.user_name));
            }
            undo.pop_back().ok_or("nothing to undo")?
        };
        let project = match ch.project_id.read().await.clone() {
            Some(id) => self.project(&id).await,
            None => None,
        };
        let snapshot = {
            let mut st = ch.state.write().await;
            let mut before = step.before.clone();
            // An action in one zone: the others stay as they are now.
            let layer = project
                .as_ref()
                .and_then(|p| p.zone(&step.zone))
                .map(|z| z.layer);
            if let Some(layer) = layer {
                let mut only = st.clone();
                match before.layers.remove(&layer) {
                    Some(it) => only.layers.insert(layer, it),
                    None => only.layers.remove(&layer),
                };
                before = only;
            }
            // Values changed on air go back without replaying the graphic.
            if matches!(step.action.as_str(), "update" | "widget" | "row") {
                for (layer, it) in before.layers.iter_mut() {
                    if let Some(now) = st.layers.get(layer).filter(|n| {
                        n.template_id == it.template_id && n.rundown_id == it.rundown_id
                    }) {
                        it.frame = now.frame;
                        it.target = now.target;
                        it.phase = now.phase;
                        it.age = now.age;
                        it.held = now.held;
                        it.pause_ahead = now.pause_ahead;
                        it.clocks = now.clocks.clone();
                        it.advanced = now.advanced;
                    }
                }
            }
            // The channel's cameras: as they were before this action only
            // (another action leaves them as they are now).
            let camera = (st.tracking_off, st.cut_off);
            (before.tracking_off, before.cut_off) = match step.action.as_str() {
                "tracking" => (before.tracking_off, camera.1),
                "cut" => (camera.0, before.cut_off),
                _ => camera,
            };
            if matches!(step.action.as_str(), "tracking" | "cut") {
                before.layers = st.layers.clone();
                before.played = st.played.clone();
            }
            *st = before;
            if let Some(p) = &project {
                bind_state(p, &mut st, &self.data.store(), None, None, false);
            }
            st.clone()
        };
        crate::asrun::record(
            self,
            crate::asrun::Entry {
                at: now_ms(),
                channel_id: channel_id.into(),
                channel_name: ch.config.load().name.clone(),
                project_id: project.as_ref().map(|p| p.id.clone()).unwrap_or_default(),
                project_name: project.as_ref().map(|p| p.name.clone()).unwrap_or_default(),
                action: "undo".into(),
                label: step.label.clone(),
                zone: step.zone.clone(),
                actor: actor.clone(),
                values: BTreeMap::new(),
                detail: step.action.clone(),
            },
        );
        let _ = self.events.send(Event::Channel {
            channel_id: channel_id.into(),
            state: snapshot.clone(),
            server_time: now_ms(),
        });
        Ok(snapshot)
    }

    /// Frees the zones held by people who no longer have the channel's
    /// Operator open.
    pub fn release_absent_locks(&self) {
        let present = self.presence.list();
        for (id, ch) in &self.channels {
            let here = |u: &str| {
                present
                    .iter()
                    .any(|p| p.user_id == u && &p.channel_id == id)
            };
            if ch.ops.release_absent(&here) {
                let _ = self.events.send(Event::ZoneLocks {
                    channel_id: id.clone(),
                    locks: ch.ops.locks(),
                    taken_from: None,
                });
            }
        }
    }

    /// Gives `zone` of a channel to `user` (taken from whoever held it, who
    /// is told), or frees it.
    pub fn set_zone_lock(
        &self,
        channel_id: &str,
        zone: &str,
        user: Option<&crate::auth::User>,
    ) -> Result<(), String> {
        let ch = self.channel(channel_id).ok_or("no such channel")?;
        let mut taken_from = None;
        {
            let mut locks = ch.ops.locks.lock().map_err(|_| "busy".to_string())?;
            match user {
                Some(u) => {
                    let me = crate::antenna::Actor::user(u);
                    if let Some(prev) = locks.get(zone).filter(|l| l.user_id != u.id) {
                        taken_from = Some(prev.user_id.clone());
                    }
                    locks.insert(
                        zone.into(),
                        crate::antenna::ZoneLock {
                            zone: zone.into(),
                            user_id: u.id.clone(),
                            user_name: me.name,
                            since: now_ms(),
                        },
                    );
                }
                None => {
                    locks.remove(zone);
                }
            }
        }
        let _ = self.events.send(Event::ZoneLocks {
            channel_id: channel_id.into(),
            locks: ch.ops.locks(),
            taken_from,
        });
        Ok(())
    }
}

/// Fills fields bound to data sources into the graphics on air (and the
/// ones queued); `only` limits it to templates reading that source. Items
/// read "on take" are only filled when `taken` (the rundown item just
/// taken), items read "manually" never: the operator saved their values.
pub fn bind_state(
    project: &Project,
    st: &mut ChannelState,
    store: &cg_core::datapath::Store,
    only: Option<&str>,
    taken: Option<&str>,
    live: bool,
) -> bool {
    let mut changed = false;
    for item in st.layers.values_mut() {
        let mut one = |template_id: &str, rundown_id: Option<&str>, data: &mut cg_core::Data| {
            let Some(t) = project.template(template_id) else {
                return;
            };
            // Data sets always follow their source, on the row shown.
            if only.is_none_or(|src| t.datasets.iter().any(|d| d.source == src)) {
                changed |= cg_core::datapath::bind_datasets(t, data, store);
            }
            let mode = rundown_id
                .and_then(|id| project.rundown.iter().find(|r| r.id == id))
                .map(|r| r.read)
                .unwrap_or_default();
            match mode {
                ReadMode::Live => {}
                ReadMode::Take if taken.is_some() && taken == rundown_id => {}
                _ => return,
            }
            if only.is_some_and(|src| !cg_core::datapath::sources(t).any(|s| s == src)) {
                return;
            }
            changed |= cg_core::datapath::bind(t, data, store);
        };
        let old = item.data.clone();
        one(
            &item.template_id,
            item.rundown_id.as_deref(),
            &mut item.data,
        );
        if item.data != old {
            // Widgets that play a change of their list (the social wall's cards).
            cg_core::playout::source_data_changed(project, item, &old);
            // New values of the sources shown as their layers say (fade,
            // slide, count, held until the operator updates…).
            if live {
                cg_core::playout::live_changes(project, item, &old);
            }
        }
        if let Some(q) = &mut item.next {
            one(&q.template_id, q.rundown_id.as_deref(), &mut q.data);
        }
    }
    changed
}

impl AppState {
    /// Re-applies data bindings on every channel after a source changed.
    pub async fn rebind(&self, source: Option<&str>) {
        let store = self.data.store();
        for ch in self.channels.values() {
            let Some(pid) = ch.project_id.read().await.clone() else {
                continue;
            };
            let Some(project) = self.project(&pid).await else {
                continue;
            };
            let changed = {
                let mut st = ch.state.write().await;
                bind_state(&project, &mut st, &store, source, None, true)
            };
            if changed {
                self.broadcast_channel(ch).await;
            }
        }
    }
}

/// What clients do with an `Event::ProjectTemplate`: the template replaces
/// the one with its id in the templates (or drafts), else is added last.
pub fn apply_template(p: &mut Project, draft: bool, t: cg_core::Template) {
    let list = if draft {
        &mut p.drafts
    } else {
        &mut p.templates
    };
    match list.iter_mut().find(|x| x.id == t.id) {
        Some(x) => *x = t,
        None => list.push(t),
    }
}

/// The one template (or draft) a save changed or added, when that is all
/// it changed: `old` with it applied is `new`.
fn template_change(old: &Project, new: &Project) -> Option<(bool, cg_core::Template)> {
    for draft in [false, true] {
        let (a, b) = if draft {
            (&old.drafts, &new.drafts)
        } else {
            (&old.templates, &new.templates)
        };
        if b.len() != a.len() && b.len() != a.len() + 1 {
            continue;
        }
        let Some(i) = (0..b.len()).find(|&i| a.get(i) != b.get(i)) else {
            continue;
        };
        let t = b[i].clone();
        let mut patched = old.clone();
        apply_template(&mut patched, draft, t.clone());
        return (patched == *new).then_some((draft, t));
    }
    None
}

/// Resolves once the watched flag becomes true (or its sender is gone).
pub async fn until_true(mut rx: watch::Receiver<bool>) {
    while !*rx.borrow_and_update() {
        if rx.changed().await.is_err() {
            return;
        }
    }
}

/// The outputs of a channel: the antenne (0) and its own outputs.
pub fn channel_buses(cfg: &crate::config::ChannelConfig) -> Vec<u32> {
    std::iter::once(0)
        .chain(cfg.renditions.iter().map(|r| r.bus).filter(|b| *b > 0))
        .collect()
}

/// The outputs the playlist `playlist` sends its graphics to (« main » or
/// an unknown one: the antenne).
pub fn list_buses(
    cfg: &crate::config::ChannelConfig,
    project: &Project,
    playlist: &str,
) -> Vec<u32> {
    let Some(list) = project.playlists.iter().find(|p| p.id == playlist) else {
        return Vec::new();
    };
    let mut out: Vec<u32> = list
        .outputs
        .iter()
        .map(|o| {
            cfg.renditions
                .iter()
                .find(|r| &r.id == o)
                .map_or(0, |r| r.bus)
        })
        .collect();
    out.sort_unstable();
    out.dedup();
    out
}

/// The outputs a rundown item's playlist sends its graphics to (ids of the
/// channel's outputs; « main » or an unknown one: the antenne).
pub fn playlist_buses(
    cfg: &crate::config::ChannelConfig,
    project: &Project,
    rundown_id: &str,
) -> Vec<u32> {
    let Some(list) = project
        .rundown
        .iter()
        .find(|r| r.id == rundown_id)
        .and_then(|r| project.playlists.iter().find(|p| p.id == r.playlist))
    else {
        return Vec::new();
    };
    let mut out: Vec<u32> = list
        .outputs
        .iter()
        .map(|o| {
            cfg.renditions
                .iter()
                .find(|r| &r.id == o)
                .map_or(0, |r| r.bus)
        })
        .collect();
    out.sort_unstable();
    out.dedup();
    out
}

/// A server with its demo project and channel (its settings as `edit`
/// makes them), nothing running.
#[cfg(test)]
pub(crate) fn test_state(dir: &std::path::Path, edit: impl FnOnce(&mut crate::config::ServerConfig)) -> Shared {
    use crate::state::{AppState, ChannelRt};
    use tokio::sync::RwLock;
    let mut config = crate::config::ServerConfig::load(dir);
    edit(&mut config);
    let channels = config
        .channels
        .iter()
        .map(|c| {
            let rt = ChannelRt {
                config: arc_swap::ArcSwap::from_pointee(c.clone()),
                project_id: RwLock::new(None),
                state: RwLock::new(Default::default()),
                loaded: Default::default(),
                published: Default::default(),
                dirty: Default::default(),
                ops: Default::default(),
                next: Default::default(),
            };
            (c.id.clone(), Arc::new(rt))
        })
        .collect();
    Arc::new(AppState {
        data_dir: dir.to_path_buf(),
        library: RwLock::new({
            let mut lib = crate::library::Library::load(dir).unwrap();
            lib.save(cg_core::sample::demo_project()).unwrap();
            lib
        }),
        channels,
        events: crate::state::Events::new(256),
        renderer: std::sync::Mutex::new(cg_render::Renderer::new(dir.join("assets"))),
        thumbs: Default::default(),
        saving: Default::default(),
        auth: Arc::new(crate::auth::Auth::load(dir)),
        sims: Default::default(),
        mos: Arc::new(crate::mos::Store::load(dir)),
        data: Arc::new(crate::datasources::Hub::load(dir)),
        social: Arc::new(crate::social::Hub::load(dir)),
        moderation: Arc::new(crate::social::moderation::Desk::load(dir)),
        locks: Default::default(),
        edits: Default::default(),
        output_status: Default::default(),
        inputs: Default::default(),
        tracking: Default::default(),
        people: Default::default(),
        sweeps: Default::default(),
        perf: Default::default(),
        config: arc_swap::ArcSwap::from_pointee(config),
        started_at: std::time::SystemTime::now(),
        restart: Default::default(),
        access_changed: Default::default(),
        closing: tokio::sync::watch::channel(false).0,
        presence: Default::default(),
        schedule: crate::schedule::Schedule::load(dir),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A playlist sent to an output of its own: its takes go there (and to
    /// the antenne too when it is ticked); unknown outputs are the antenne.
    #[test]
    fn a_playlist_goes_to_its_outputs() {
        let mut cfg: crate::config::ChannelConfig = serde_json::from_str(
            r#"{"id":"c","name":"C","width":1920,"height":1080,"frameRate":{"num":25,"den":1},
            "renditions":[{"id":"v","name":"9:16","width":1080,"height":1920},
                          {"id":"screen","name":"Écran","width":1920,"height":1080,"bus":1}]}"#,
        )
        .unwrap();
        cfg.ensure_ids();
        assert_eq!(channel_buses(&cfg), vec![0, 1]);
        let mut p = cg_core::sample::demo_project();
        let rid = p.rundown[0].id.clone();
        let pl = p.rundown[0].playlist.clone();
        let list = p.playlists.iter_mut().find(|x| x.id == pl).unwrap();
        list.outputs = vec!["screen".into()];
        assert_eq!(playlist_buses(&cfg, &p, &rid), vec![1]);
        let list = p.playlists.iter_mut().find(|x| x.id == pl).unwrap();
        list.outputs = vec!["main".into(), "screen".into(), "gone".into()];
        assert_eq!(playlist_buses(&cfg, &p, &rid), vec![0, 1]);
    }

    /// A save that changed one template is told as that template; clients
    /// applying it get the saved project.
    #[test]
    fn one_template_changed_or_added() {
        let old = cg_core::sample::demo_project();
        let mut new = old.clone();
        new.templates[1].name.push_str(" (2)");
        let (draft, t) = template_change(&old, &new).unwrap();
        assert!(!draft && t.id == new.templates[1].id);
        let mut applied = old.clone();
        apply_template(&mut applied, draft, t);
        assert_eq!(applied, new);
        // A new draft.
        let mut new = old.clone();
        let mut d = old.templates[0].clone();
        d.id = "new-draft".into();
        new.drafts.push(d);
        assert_eq!(template_change(&old, &new).map(|c| c.0), Some(true));
        // Two templates, or something else: the whole project.
        let mut new = old.clone();
        new.templates[0].name.push('x');
        new.templates[1].name.push('x');
        assert!(template_change(&old, &new).is_none());
        let mut new = old.clone();
        new.templates[0].name.push('x');
        new.name.push('x');
        assert!(template_change(&old, &new).is_none());
        assert!(template_change(&old, &old).is_none());
    }

    /// The channel's cameras driven by its operators: a state of the
    /// channel (its graphics and the cameras' settings untouched), written
    /// to the as-run log, undone one step at a time; only by those who
    /// drive the channel.
    #[tokio::test]
    async fn the_operator_drives_the_channels_camera() {
        use crate::antenna::{Actor, ActorKind};
        let dir = std::env::temp_dir().join(format!("opcam-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();
        let s = test_state(&dir, |c| {
            for (id, name) in [("cam-1", "Caméra 1"), ("cam-2", "Caméra 2")] {
                c.inputs.push(
                    serde_json::from_value(serde_json::json!({"id": id, "name": name, "kind": "tracking", "mixer": 4}))
                        .unwrap(),
                );
            }
        });
        let id = s.channels.keys().next().unwrap().clone();
        let pid = s.summaries().await[0].id.clone();
        let me = Actor { kind: ActorKind::User, id: "u1".into(), name: "Ann".into() };
        // The project's tracking off: nothing to drive.
        s.load_project(&id, Some(pid.clone())).await.unwrap();
        assert!(s.command(&id, Command::Tracking { on: false }, &me).await.is_err());
        // On, with Caméra 1, for all its templates.
        let mut p = (*s.project(&pid).await.unwrap()).clone();
        let zone = p.zones[0].id.clone();
        let first = p.templates.iter().position(|t| t.zone == zone).unwrap();
        p.tracking = cg_core::ProjectTracking { on: true, camera: Some("cam-1".into()), ..Default::default() };
        s.save_project(p.clone()).await.unwrap();
        s.load_project(&id, Some(pid.clone())).await.unwrap();
        let ch = s.channel(&id).unwrap().clone();
        assert_eq!(ch.cameras().into_iter().collect::<Vec<_>>(), vec!["cam-1".to_string()]);
        let mut events = s.events.subscribe();
        let mut asrun = || {
            let mut out = Vec::new();
            while let Ok(e) = events.try_recv() {
                if let Event::AsRun { entry } = &e.event {
                    out.push((entry.action.clone(), entry.label.clone(), entry.detail.clone()));
                }
            }
            out
        };
        let entry = |a: &str, l: &str, d: &str| (a.to_string(), l.to_string(), d.to_string());
        let inputs = s.config.load().inputs.clone();
        let take = Command::take(&zone, &p.templates[first].id);
        s.command(&id, take, &me).await.unwrap();
        let layers = ch.state.read().await.layers.clone();
        // On air: the project's camera.
        assert_eq!(ch.cameras_on_air(&ch.state.read().await.clone()).into_iter().collect::<Vec<_>>(), vec!["cam-1".to_string()]);
        asrun();

        // Its tracking cut: the pose held, its graphics as they are.
        let st = s.command(&id, Command::Tracking { on: false }, &me).await.unwrap();
        assert!(st.tracking_off && !st.cut_off && st.layers == layers);
        assert_eq!(asrun(), vec![entry("tracking", "Caméra 1", "off")]);
        // Cut again: nothing more (no step to undo, nothing written).
        let steps = ch.ops.undo_list().len();
        s.command(&id, Command::Tracking { on: false }, &me).await.unwrap();
        assert_eq!((ch.ops.undo_list().len(), asrun().len()), (steps, 0));
        // Its cut out cut.
        let st = s.command(&id, Command::Cut { on: false }, &me).await.unwrap();
        assert_eq!((st.tracking_off, st.cut_off), (true, true));
        assert_eq!(asrun(), vec![entry("cut", "Caméra 1", "off")]);
        // Never the cameras' settings (their delay at the mixer).
        assert_eq!(s.config.load().inputs, inputs);

        // A graphic out, then undone: the switches stay as they are now.
        s.command(&id, Command::TakeOut { zone: Some(zone.clone()), layer: None }, &me).await.unwrap();
        let st = s.undo(&id, &me).await.unwrap();
        assert_eq!((st.tracking_off, st.cut_off), (true, true));
        // Undone one at a time: the cut out, the tracking, the graphic left alone.
        let st = s.undo(&id, &me).await.unwrap();
        assert_eq!((st.tracking_off, st.cut_off), (true, false));
        let st = s.undo(&id, &me).await.unwrap();
        assert!(!st.tracking_off && !st.cut_off);
        assert_eq!(st.layers.keys().collect::<Vec<_>>(), layers.keys().collect::<Vec<_>>());
        asrun();

        // Another project: the switches back on.
        s.command(&id, Command::Cut { on: false }, &me).await.unwrap();
        s.load_project(&id, Some(pid.clone())).await.unwrap();
        let st = ch.state.read().await.clone();
        assert!(!st.cut_off);
        asrun();
        // Nothing on air: named after the camera of the project.
        s.command(&id, Command::Tracking { on: false }, &me).await.unwrap();
        assert_eq!(asrun(), vec![entry("tracking", "Caméra 1", "off")]);

        // Driven by those who drive the channel: an operator, not a viewer.
        let user = |rights: &str| {
            let mut h = axum::http::HeaderMap::new();
            h.insert("x-strata-user-id", "u1".parse().unwrap());
            h.insert("x-strata-user", "ann".parse().unwrap());
            h.insert("x-strata-rights", rights.parse().unwrap());
            crate::auth::User::from_headers(&h).unwrap()
        };
        let operator = user("graphics.access,graphics.operate");
        let viewer = user("graphics.access");
        let actor = Actor::user(&operator);
        assert!(crate::api::authorize_drive(&s, &operator, &actor, true, &id).await.is_ok());
        assert!(crate::api::authorize_drive(&s, &viewer, &Actor::user(&viewer), true, &id).await.is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Two channels play two projects with the same camera: it cuts out as
    /// the project last taken on air says (a preview never counts); a
    /// publish of that project is followed at once.
    #[tokio::test]
    async fn the_project_last_taken_on_air_decides_how_a_camera_cuts_out() {
        use crate::antenna::{Actor, ActorKind};
        let dir = std::env::temp_dir().join(format!("lead-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();
        let s = test_state(&dir, |c| {
            c.inputs.push(serde_json::from_value(serde_json::json!({"id": "cam-1", "name": "Caméra 1", "kind": "tracking"})).unwrap());
            let mut two = c.channels[0].clone();
            two.id = "two".into();
            two.name = "Two".into();
            c.channels.push(two);
        });
        let me = Actor { kind: ActorKind::User, id: "u1".into(), name: "Ann".into() };
        let base = (*s.project(&s.summaries().await[0].id).await.unwrap()).clone();
        let made = |id: &str, method: cg_core::CutMethod| {
            let mut p = base.clone();
            p.id = id.into();
            p.tracking = cg_core::ProjectTracking {
                on: true,
                camera: Some("cam-1".into()),
                cut: cg_core::ProjectCut { on: true, method, ..Default::default() },
            };
            p
        };
        s.save_project(made("news", cg_core::CutMethod::Fine)).await.unwrap();
        s.save_project(made("sport", cg_core::CutMethod::Plate)).await.unwrap();
        let ids: Vec<String> = s.channels.keys().cloned().collect();
        s.load_project(&ids[0], Some("news".into())).await.unwrap();
        s.load_project(&ids[1], Some("sport".into())).await.unwrap();
        let lead = || s.people.lead("cam-1").map(|(p, c)| (p, c.method));
        // Nothing taken yet: the first channel's.
        assert_eq!(lead(), Some(("news".into(), cg_core::CutMethod::Fine)));
        let take = |p: &Project| {
            let t = &p.templates[0];
            Command::take(&t.zone, &t.id)
        };
        let sport = s.project("sport").await.unwrap();
        s.command(&ids[1], take(&sport), &me).await.unwrap();
        assert_eq!(lead(), Some(("sport".into(), cg_core::CutMethod::Plate)));
        // Still sport's while both play, and as sport publishes it.
        s.settle_cuts();
        let mut sport2 = (*sport).clone();
        sport2.tracking.cut.method = cg_core::CutMethod::Auto;
        s.save_project(sport2).await.unwrap();
        assert_eq!(lead(), Some(("sport".into(), cg_core::CutMethod::Auto)));
        let news = s.project("news").await.unwrap();
        s.command(&ids[0], take(&news), &me).await.unwrap();
        assert_eq!(lead(), Some(("news".into(), cg_core::CutMethod::Fine)));
        // News unloaded: sport's again.
        s.load_project(&ids[0], None).await.unwrap();
        assert_eq!(lead(), Some(("sport".into(), cg_core::CutMethod::Auto)));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
