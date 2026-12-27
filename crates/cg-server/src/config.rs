//! Server settings editable from the web UI (`<data>/config.json`).

use std::collections::HashSet;
use std::path::Path;

use cg_core::FrameRate;
use cg_render::slate::{Slate, SlateStyle};
use serde::{Deserialize, Serialize};

use crate::inputs::InputKind;

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OutputsConfig {
    /// Destinations of Strata Core (SDI, ST 2110, NDI, streams) sent this
    /// picture: its fill, its key and its sound, written in MXL.
    #[serde(default)]
    pub core: Vec<CoreOutputConfig>,
    /// Web links to the picture (`/output/<channel>/<picture>`).
    #[serde(default)]
    pub html5: Vec<Html5Config>,
}

impl OutputsConfig {
    /// Gives every destination an id (`core-1`, `html5-2`…): stable, so
    /// loading twice gives the same config.
    fn ensure_ids(&mut self, taken: &mut HashSet<String>) {
        fn fill(kind: &str, id: &mut String, taken: &mut HashSet<String>) {
            if !id.is_empty() && taken.insert(id.clone()) {
                return;
            }
            let mut n = 1;
            while taken.contains(&format!("{kind}-{n}")) {
                n += 1;
            }
            *id = format!("{kind}-{n}");
            taken.insert(id.clone());
        }
        self.core
            .iter_mut()
            .for_each(|o| fill("core", &mut o.id, taken));
        self.html5
            .iter_mut()
            .for_each(|o| fill("html5", &mut o.id, taken));
    }

    pub fn is_empty(&self) -> bool {
        self.ids().next().is_none()
    }

    /// Ids of the destinations, in order.
    pub fn ids(&self) -> impl Iterator<Item = &str> {
        self.core
            .iter()
            .map(|o| o.id.as_str())
            .chain(self.html5.iter().map(|o| o.id.as_str()))
    }
}

/// A destination of Strata Core (`/api/apps/graphics/destinations`) the
/// picture is sent to.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CoreOutputConfig {
    #[serde(default)]
    pub id: String,
    /// Off: kept, not sent.
    #[serde(default = "yes")]
    pub enabled: bool,
    /// Its name in the Core (shown).
    #[serde(default)]
    pub name: String,
    /// Its id in the Core (`ndi:<id>`, `sdi:<card>/<n>`, `2110:<flow>`, a stream's id).
    pub destination: String,
    /// The key goes with the fill (an SDI pair, an NDI with alpha…), when
    /// the destination takes one.
    #[serde(default = "yes")]
    pub key: bool,
}

/// A web page playing the picture (browser source, web player…).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Html5Config {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub name: String,
    /// Its address: `/output/<path>` (letters, digits, - or _, in parts
    /// split by /; unique). By default `<program>/<ratio>/<n>`.
    #[serde(default)]
    pub path: String,
    /// CSS background of the page ("" = transparent).
    #[serde(default)]
    pub background: String,
}

/// An HTML5 output's path: parts of letters, digits, - or _, split by /.
pub fn valid_output_path(p: &str) -> bool {
    !p.is_empty()
        && p.len() <= 128
        && p.split('/').all(|part| {
            !part.is_empty()
                && part
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
        })
}

/// A name in an address: lower case, no accents, `-` for the rest.
pub fn path_slug(s: &str) -> String {
    let mut out = String::new();
    for c in s.chars().flat_map(char::to_lowercase) {
        let c = match c {
            'à' | 'â' | 'ä' | 'á' | 'ã' | 'å' => 'a',
            'é' | 'è' | 'ê' | 'ë' => 'e',
            'î' | 'ï' | 'í' | 'ì' => 'i',
            'ô' | 'ö' | 'ó' | 'ò' | 'õ' => 'o',
            'ù' | 'û' | 'ü' | 'ú' => 'u',
            'ç' => 'c',
            'ñ' => 'n',
            'œ' => 'o',
            'æ' => 'a',
            c => c,
        };
        if c.is_ascii_alphanumeric() {
            out.push(c);
        } else if !out.is_empty() && !out.ends_with('-') {
            out.push('-');
        }
        if out.len() >= 40 {
            break;
        }
    }
    let out = out.trim_end_matches('-').to_string();
    if out.is_empty() {
        "output".into()
    } else {
        out
    }
}

/// The shape of a picture in an address: `16-9`, `9-16`, `1-1`…
pub fn ratio_slug(width: u32, height: u32) -> String {
    fn gcd(a: u32, b: u32) -> u32 {
        if b == 0 {
            a
        } else {
            gcd(b, a % b)
        }
    }
    let g = gcd(width, height).max(1);
    format!("{}-{}", width / g, height / g)
}

/// A control room and the channels (ids) it has.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RoomConfig {
    pub name: String,
    #[serde(default)]
    pub items: Vec<String>,
}

/// A site of older versions (the channels were sorted by them): read only,
/// to keep their order when they became one list (see [`ServerConfig::normalize`]).
#[derive(Debug, Clone, PartialEq, Deserialize)]
struct OldLocation {
    id: String,
}

/// Another shape of the same program (e.g. 9:16 for social media): same
/// playout, its own size and outputs. The project format closest in aspect
/// ratio is used, so one take drives every rendition.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Rendition {
    pub id: String,
    pub name: String,
    pub width: u32,
    pub height: u32,
    #[serde(default)]
    pub outputs: OutputsConfig,
    /// Still picture (`/assets/…`) its outputs show while no project is loaded.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub slate: String,
    /// The design shown while no project is loaded (see [`slate_style`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slate_style: Option<SlateStyle>,
    /// An output of its own (an « Écran plateau »): it shows only the
    /// playlists sent to it, on its zones (`cg_core::playout::BUS_STRIDE`);
    /// 0: the antenne in another shape.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub bus: u32,
}

fn is_zero(n: &u32) -> bool {
    *n == 0
}

/// One independent output channel (a studio, a control room…): its own
/// playout clock, video format, baseband outputs and HTML5 output page.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChannelConfig {
    pub id: String,
    pub name: String,
    pub width: u32,
    pub height: u32,
    pub frame_rate: FrameRate,
    /// Interlaced (1080i50): `frame_rate` counts fields, one image is
    /// rendered a field, and the flows of the Core carry them as fields.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub interlaced: bool,
    /// Interlaced: each field's lines are mixed with the lines around them
    /// (1-2-1), so that a detail one line high does not blink at the frame
    /// rate (interline twitter). On unless set off.
    #[serde(default = "yes", skip_serializing_if = "is_yes")]
    pub field_filter: bool,
    /// Show project currently loaded on the channel.
    #[serde(default)]
    pub project_id: Option<String>,
    #[serde(default)]
    pub outputs: OutputsConfig,
    /// Extra renditions (9:16, 1:1…) driven by the same playout.
    #[serde(default)]
    pub renditions: Vec<Rendition>,
    /// The site of older versions: read, never written.
    #[serde(default, skip_serializing)]
    location: String,
    /// Still picture (`/assets/…`) the main picture shows while no project is loaded.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub slate: String,
    /// The design the main picture shows while no project is loaded (see [`slate_style`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slate_style: Option<SlateStyle>,
    /// Frames rendered ahead of when they are sent while nothing moves on
    /// air (as many render threads): how long after a command its first
    /// frame goes out. While something moves the engine renders further
    /// ahead (`engine::QUEUE_MS`), except graphics following a camera.
    #[serde(default = "default_render_ahead")]
    pub render_ahead: u32,
    /// The live input under the graphics (the source wired after the
    /// program in Output streams): the pictures fed through it are the
    /// graphics keyed over it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub background: Option<String>,
    /// Pictures ("main", rendition ids) wired straight to the program:
    /// graphics only, no source under them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub graphics_only: Vec<String>,
    /// The source format the user chose to convert live ("1080p25"): the
    /// source node stays quiet while the source keeps that format.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub source_convert: String,
    /// The live inputs placed as sources in the Video streams canvas.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sources: Vec<String>,
    /// Destinations wired to no picture (their wire was removed): kept,
    /// not started.
    #[serde(default, skip_serializing_if = "OutputsConfig::is_empty")]
    pub unwired: OutputsConfig,
}

fn default_render_ahead() -> u32 {
    2
}

fn is_yes(v: &bool) -> bool {
    *v
}

/// The design a picture shows while no project is loaded. Not set (older
/// settings): its still picture when it has one, else the first design.
pub fn slate_style(style: Option<SlateStyle>, image: &str) -> SlateStyle {
    style.unwrap_or(if image.trim().is_empty() {
        SlateStyle::Aurora
    } else {
        SlateStyle::Custom
    })
}

impl ChannelConfig {
    /// (rendition id, width, height, outputs): the main picture ("main")
    /// then the extra renditions.
    /// Every HTML5 output of the channel with its picture (the unwired ones too).
    pub fn all_html5(&self) -> impl Iterator<Item = (&str, &Html5Config)> {
        self.outputs
            .html5
            .iter()
            .map(|o| ("main", o))
            .chain(
                self.renditions
                    .iter()
                    .flat_map(|r| r.outputs.html5.iter().map(|o| (r.id.as_str(), o))),
            )
            .chain(self.unwired.html5.iter().map(|o| ("", o)))
    }

    pub fn pictures(&self) -> Vec<(&str, u32, u32, &OutputsConfig)> {
        std::iter::once(("main", self.width, self.height, &self.outputs))
            .chain(
                self.renditions
                    .iter()
                    .map(|r| (r.id.as_str(), r.width, r.height, &r.outputs)),
            )
            .collect()
    }

    /// What a picture of the channel shows while no project is loaded
    /// (`None`: no such picture).
    pub fn slate_of(&self, picture: &str) -> Option<Slate> {
        let (width, height, image, style) = if picture == "main" {
            (self.width, self.height, &self.slate, self.slate_style)
        } else {
            let r = self.renditions.iter().find(|r| r.id == picture)?;
            (r.width, r.height, &r.slate, r.slate_style)
        };
        Some(Slate {
            style: slate_style(style, image),
            image: image.trim().to_string(),
            channel: self.name.clone(),
            width,
            height,
            rate: (self.frame_rate.num, self.frame_rate.den),
        })
    }

    pub fn new(id: &str, name: &str) -> Self {
        Self {
            id: id.into(),
            name: name.into(),
            width: 1920,
            height: 1080,
            frame_rate: FrameRate::new(50, 1),
            interlaced: false,
            field_filter: true,
            background: None,
            graphics_only: Vec::new(),
            source_convert: String::new(),
            sources: Vec::new(),
            project_id: None,
            outputs: OutputsConfig::default(),
            renditions: Vec::new(),
            location: String::new(),
            slate: String::new(),
            slate_style: None,
            render_ahead: default_render_ahead(),
            unwired: OutputsConfig::default(),
        }
    }

    /// The source under the graphics is one of the channel's sources: one the
    /// canvas does not show is placed on it, or dropped with its input
    /// (`known`: the inputs there are). A source placed whose input is gone
    /// stays: it comes back with it. `graphics_only` holds pictures the
    /// channel has, and nothing without a source.
    fn settle_background(&mut self, known: &HashSet<&str>) {
        if let Some(b) = self.background.take() {
            let placed = self.sources.contains(&b);
            if placed || known.contains(b.as_str()) {
                if !placed {
                    self.sources.push(b.clone());
                }
                self.background = Some(b);
            }
        }
        let renditions = &self.renditions;
        let under = self.background.is_some();
        self.graphics_only
            .retain(|p| under && (p == "main" || renditions.iter().any(|r| r.id == *p)));
    }

    /// Gives the destinations without one an id, and each output of its own
    /// a number no other output of the channel has.
    pub fn ensure_ids(&mut self) {
        let mut buses = HashSet::new();
        let mut next = self.renditions.iter().map(|r| r.bus).max().unwrap_or(0) + 1;
        for r in &mut self.renditions {
            if r.bus > 0 && !buses.insert(r.bus) {
                r.bus = next;
                buses.insert(next);
                next += 1;
            }
        }
        let mut taken = HashSet::new();
        self.outputs.ensure_ids(&mut taken);
        for r in &mut self.renditions {
            r.outputs.ensure_ids(&mut taken);
        }
        self.unwired.ensure_ids(&mut taken);
    }
}

/// Newsroom systems (MOS): the device is Strata Core; older settings
/// (ports, NCS address…) are ignored when read.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MosConfig {
    /// Project receiving the running orders ("" = the project of the items).
    #[serde(default)]
    pub project_id: String,
}

/// OSC (UDP) and TCP text control of the playout (`crate::apiv1`): no
/// login on these, so they are off until enabled and can be limited to
/// some machines.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ControlConfig {
    #[serde(default)]
    pub osc_enabled: bool,
    #[serde(default = "default_osc_port")]
    pub osc_port: u16,
    #[serde(default)]
    pub tcp_enabled: bool,
    #[serde(default = "default_tcp_port")]
    pub tcp_port: u16,
    /// Addresses (or networks `10.0.0.0/24`) allowed to send commands;
    /// empty = any.
    #[serde(default)]
    pub allow: Vec<String>,
}

fn default_osc_port() -> u16 {
    9000
}
fn default_tcp_port() -> u16 {
    9001
}

impl Default for ControlConfig {
    fn default() -> Self {
        Self {
            osc_enabled: false,
            osc_port: default_osc_port(),
            tcp_enabled: false,
            tcp_port: default_tcp_port(),
            allow: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ServerConfig {
    /// Friendly name shown in the UI and the tray app.
    #[serde(default = "default_name")]
    pub name: String,
    /// HTML5 output pages (OBS / vMix / CasparCG browser sources) play
    /// without logging in; always on (an older `false` is read back as on).
    #[serde(default = "yes")]
    pub public_outputs: bool,
    /// Addresses of other sites whose pages may act with a user's session
    /// (`https://newsroom.example.org`); the server's own address, however
    /// it is reached (another PC, a reverse proxy), never needs to be here.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub trusted_origins: Vec<String>,
    /// Sites of older versions: their channels, in their order, became the
    /// list of channels (read, never written).
    #[serde(default, skip_serializing)]
    locations: Option<Vec<OldLocation>>,
    #[serde(default)]
    pub channels: Vec<ChannelConfig>,
    #[serde(default)]
    pub mos: MosConfig,
    /// Live video inputs (sources of the Core) shown by the Video widget.
    #[serde(default)]
    pub inputs: Vec<crate::inputs::InputConfig>,
    /// Control surfaces without HTTP (Bitfocus Buttons over OSC or TCP).
    #[serde(default)]
    pub control: ControlConfig,
    /// The control rooms (Strata Core › Control rooms) and the real channels each has: a
    /// production station of one of them drives these (`crate::stations`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub rooms: Vec<RoomConfig>,
    /// The media space (`crate::space`).
    #[serde(default)]
    pub media: MediaConfig,
    /// Pre-0.2 single-channel outputs, moved into the first channel on load.
    #[serde(default, skip_serializing)]
    outputs: Option<OutputsConfig>,
}

fn default_name() -> String {
    "Strata".into()
}

fn yes() -> bool {
    true
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            name: default_name(),
            public_outputs: true,
            trusted_origins: Vec::new(),
            locations: None,
            channels: Vec::new(),
            mos: MosConfig::default(),
            inputs: Vec::new(),
            control: ControlConfig::default(),
            rooms: Vec::new(),
            media: MediaConfig::default(),
            outputs: None,
        }
    }
}

/// The media space: what Graphics keeps there (Strata Core › Graphics ›
/// Storage).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct MediaConfig {
    /// The largest file that may be added, in GB (1024³ bytes).
    pub max_file_gb: u32,
}

impl Default for MediaConfig {
    fn default() -> Self {
        Self { max_file_gb: 2 }
    }
}

/// Les réglages changés d'un enregistrement (`ServerConfig::changes`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Changes {
    /// Les caméras suivies.
    pub cameras: bool,
    /// Tout le reste (canaux, sorties, contrôle…).
    pub others: bool,
}

const FILE: &str = "config.json";

impl ServerConfig {
    /// Loads `config.json` (migrating older layouts). The returned config
    /// always has at least one channel.
    pub fn load(data_dir: &Path) -> Self {
        let mut c = match std::fs::read(data_dir.join(FILE)) {
            Ok(bytes) => serde_json::from_slice(&bytes).unwrap_or_else(|e| {
                tracing::error!("invalid {FILE} ({e}); using defaults");
                Self::default()
            }),
            Err(_) => {
                let mut c = Self::default();
                if let Ok(bytes) = std::fs::read(data_dir.join("outputs.json")) {
                    match serde_json::from_slice::<OutputsConfig>(&bytes) {
                        Ok(o) => c.outputs = Some(o),
                        Err(e) => tracing::error!("invalid outputs.json: {e}"),
                    }
                }
                c
            }
        };
        // The product was called Pulse CG: a server never renamed takes the new name.
        if c.name == "Pulse CG" {
            c.name = default_name();
        }
        let legacy = c.outputs.take();
        if c.channels.is_empty() {
            let mut ch = ChannelConfig::new("main", "Canal 1");
            ch.outputs = legacy.unwrap_or_default();
            // A new channel has its web page, as one added on the page.
            if ch.outputs.html5.is_empty() {
                ch.outputs.html5.push(Html5Config {
                    id: String::new(),
                    name: "Web page".into(),
                    path: String::new(),
                    background: String::new(),
                });
            }
            c.channels.push(ch);
            let _ = c.save(data_dir);
        } else if let Some(o) = legacy {
            c.channels[0].outputs = o;
            let _ = c.save(data_dir);
        }
        let before = c.clone();
        c.normalize();
        if c != before {
            let _ = c.save(data_dir);
        }
        c
    }

    /// As the pages see it: the cameras' passwords never sent back
    /// (`inputs::HIDDEN` when set).
    pub fn hide_secrets(&mut self) {
        for i in &mut self.inputs {
            if !i.visca.password.is_empty() {
                i.visca.password = crate::inputs::HIDDEN.into();
            }
        }
    }

    /// As a page sends it back: a password still hidden is the one saved
    /// (`before`) for the same camera.
    pub fn keep_secrets(&mut self, before: &ServerConfig) {
        for i in &mut self.inputs {
            if i.visca.password == crate::inputs::HIDDEN {
                i.visca.password = before
                    .inputs
                    .iter()
                    .find(|b| b.id == i.id)
                    .map(|b| b.visca.password.clone())
                    .unwrap_or_default();
            }
        }
    }

    /// Ce qui change par rapport aux réglages enregistrés (`before`). Ni les
    /// projets à l'antenne, ni les sources et destinations données par le
    /// Core : les pages n'en décident pas.
    pub fn changes(&self, before: &ServerConfig) -> Changes {
        let cameras = |c: &ServerConfig| -> Vec<crate::inputs::InputConfig> {
            let tracked = |i: &&crate::inputs::InputConfig| i.kind == InputKind::Tracking;
            c.inputs.iter().filter(tracked).cloned().collect()
        };
        let others = |c: &ServerConfig| {
            let mut c = c.clone();
            crate::access::apply_known(&mut c);
            crate::dests::apply_known(&mut c);
            // Avant : une caméra retirée ne change pas les canaux.
            c.inputs.retain(|i| i.kind == InputKind::Other);
            c.normalize();
            c.channels.iter_mut().for_each(|x| x.project_id = None);
            c
        };
        Changes {
            cameras: cameras(self) != cameras(before),
            others: others(self) != others(before),
        }
    }

    /// Ids for every destination; the channels of older versions' sites
    /// become one list, site after site.
    pub fn normalize(&mut self) {
        self.media.max_file_gb = self.media.max_file_gb.clamp(1, 1000);
        // HTML5 output pages are always open: that is what they are for.
        self.public_outputs = true;
        // The control rooms: named once each, their channels once each.
        let mut seen = std::collections::HashSet::new();
        self.rooms.retain_mut(|r| {
            r.name = r.name.trim().chars().take(60).collect();
            let mut ids = std::collections::HashSet::new();
            r.items.retain(|c| !c.is_empty() && ids.insert(c.clone()));
            !r.name.is_empty() && seen.insert(r.name.clone())
        });
        if let Some(sites) = self.locations.take() {
            // A channel of no known site was shown in the first one.
            let rank =
                |c: &ChannelConfig| sites.iter().position(|l| l.id == c.location).unwrap_or(0);
            self.channels.sort_by_key(rank);
        }
        for ch in &mut self.channels {
            ch.location.clear();
            ch.ensure_ids();
        }
        self.ensure_output_paths();
        let known: HashSet<&str> = self.inputs.iter().map(|i| i.id.as_str()).collect();
        for ch in &mut self.channels {
            ch.settle_background(&known);
        }
        // Inputs: `input-1`, `input-2`…, unique.
        let mut taken = HashSet::new();
        for i in &mut self.inputs {
            if i.id.is_empty() || !taken.insert(i.id.clone()) {
                let mut n = 1;
                while taken.contains(&format!("input-{n}")) {
                    n += 1;
                }
                i.id = format!("input-{n}");
                taken.insert(i.id.clone());
            }
        }
    }

    pub fn save(&self, data_dir: &Path) -> std::io::Result<()> {
        let tmp = data_dir.join("config.json.tmp");
        std::fs::write(
            &tmp,
            serde_json::to_vec_pretty(self).map_err(std::io::Error::other)?,
        )?;
        std::fs::rename(tmp, data_dir.join(FILE))
    }

    /// Gives every HTML5 output without one its address: the channel's id
    /// for the first page of its main picture (the links of older versions),
    /// else `<channel>-<picture>`, `-2`, `-3`… — never another's.
    /// An address for the HTML5 outputs without one: `<program>/<ratio>/<n>`
    /// (an output of its own: its name for the ratio), `n` the first free.
    fn ensure_output_paths(&mut self) {
        let channels: HashSet<String> = self.channels.iter().map(|c| c.id.clone()).collect();
        let mut taken: HashSet<String> = self
            .channels
            .iter()
            .flat_map(|c| c.all_html5())
            .filter(|(_, o)| !o.path.is_empty())
            .map(|(_, o)| o.path.to_lowercase())
            .collect();
        for ch in &mut self.channels {
            let program = path_slug(&ch.name);
            let main = ratio_slug(ch.width, ch.height);
            let mut fill = |shape: &str, o: &mut Html5Config| {
                if !o.path.is_empty() {
                    return;
                }
                let free = |p: &str| !taken.contains(&p.to_lowercase()) && !channels.contains(p);
                let mut n = 1;
                let mut path = format!("{program}/{shape}/{n}");
                while !free(&path) {
                    n += 1;
                    path = format!("{program}/{shape}/{n}");
                }
                taken.insert(path.to_lowercase());
                o.path = path;
            };
            for o in &mut ch.outputs.html5 {
                fill(&main, o);
            }
            for r in &mut ch.renditions {
                let shape = if r.bus > 0 {
                    path_slug(&r.name)
                } else {
                    ratio_slug(r.width, r.height)
                };
                for o in &mut r.outputs.html5 {
                    fill(&shape, o);
                }
            }
            for o in &mut ch.unwired.html5 {
                fill(&main, o);
            }
        }
    }

    pub fn validate(&self) -> Result<(), String> {
        if self.name.trim().is_empty() {
            return Err("the server name cannot be empty".into());
        }
        if self.channels.is_empty() {
            return Err("at least one channel is required".into());
        }
        let mut paths = HashSet::new();
        for ch in &self.channels {
            for (_, o) in ch.all_html5() {
                if !valid_output_path(&o.path) {
                    return Err(format!(
                        "HTML5 output address: letters, digits, - or _ only, in parts split by / (`{}`)",
                        o.path
                    ));
                }
                let other = self
                    .channels
                    .iter()
                    .any(|c| c.id != ch.id && c.id == o.path);
                if other || !paths.insert(o.path.to_lowercase()) {
                    return Err(format!("HTML5 output address already used: `{}`", o.path));
                }
            }
        }
        let mut ids = HashSet::new();
        for ch in &self.channels {
            let valid_id = !ch.id.is_empty()
                && ch
                    .id
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
            if !valid_id || !ids.insert(ch.id.as_str()) {
                return Err(format!(
                    "channel ids must be unique and use letters, digits, - or _ (`{}`)",
                    ch.id
                ));
            }
            if ch.name.trim().is_empty() {
                return Err("every channel needs a name".into());
            }
            if !(16..=7680).contains(&ch.width) || !(16..=4320).contains(&ch.height) {
                return Err(format!("channel `{}`: invalid resolution", ch.name));
            }
            if ch.frame_rate.num == 0 || ch.frame_rate.den == 0 || ch.frame_rate.as_f64() > 120.0 {
                return Err(format!("channel `{}`: invalid frame rate", ch.name));
            }
            let mut rendition_ids = HashSet::from(["main"]);
            for r in &ch.renditions {
                let ok = !r.id.is_empty()
                    && r.id
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
                if !ok || !rendition_ids.insert(r.id.as_str()) {
                    return Err(format!(
                        "channel `{}`: rendition ids must be unique (letters, digits, - or _)",
                        ch.name
                    ));
                }
                if !(16..=7680).contains(&r.width) || !(16..=7680).contains(&r.height) {
                    return Err(format!("rendition `{}`: invalid resolution", r.name));
                }
            }
            let mut out_ids: HashSet<&str> = ch.unwired.ids().collect();
            for (_, _, _, outputs) in ch.pictures() {
                for id in outputs.ids() {
                    if !out_ids.insert(id) {
                        return Err(format!("channel `{}`: output ids must be unique", ch.name));
                    }
                }
                for o in &outputs.core {
                    if o.destination.trim().is_empty() {
                        return Err(format!(
                            "channel `{}`: choose a destination of the Core",
                            ch.name
                        ));
                    }
                }
            }
            // A destination of the Core takes one picture at a time.
            let mut dests = HashSet::new();
            for (_, _, _, outputs) in ch.pictures() {
                for o in outputs.core.iter().filter(|o| o.enabled) {
                    if !dests.insert(o.destination.as_str()) {
                        return Err(format!(
                            "channel `{}`: the destination `{}` is used twice",
                            ch.name, o.name
                        ));
                    }
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A camera's VISCA account: its password saved, never sent back to
    /// the pages; sent back hidden, the one saved kept; retyped, replaced.
    #[test]
    fn a_cameras_password_is_kept_and_never_read_back() {
        let dir =
            std::env::temp_dir().join(format!("cg-secrets-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();
        let c = ServerConfig {
            inputs: vec![serde_json::from_value(serde_json::json!({
                "id": "am7", "name": "AM7", "kind": "tracking",
                "visca": {"on": true, "address": "10.0.3.41", "model": "am7", "user": "admin", "password": "Strata2026"}
            }))
            .unwrap()],
            ..Default::default()
        };
        c.save(&dir).unwrap();
        let saved = ServerConfig::load(&dir);
        assert_eq!(
            (
                saved.inputs[0].visca.user.as_str(),
                saved.inputs[0].visca.password.as_str()
            ),
            ("admin", "Strata2026")
        );
        // As the page gets it.
        let mut page = saved.clone();
        page.hide_secrets();
        let json = serde_json::to_string(&page).unwrap();
        assert!(!json.contains("Strata2026"), "{json}");
        assert_eq!(page.inputs[0].visca.password, crate::inputs::HIDDEN);
        assert_eq!(page.inputs[0].visca.user, "admin");
        // Sent back untouched: kept.
        let mut back = page.clone();
        back.keep_secrets(&saved);
        assert_eq!(back.inputs[0].visca.password, "Strata2026");
        // Retyped: the new one; cleared: none.
        let mut typed = page.clone();
        typed.inputs[0].visca.password = "new".into();
        typed.keep_secrets(&saved);
        assert_eq!(typed.inputs[0].visca.password, "new");
        let mut cleared = page.clone();
        cleared.inputs[0].visca.password.clear();
        cleared.keep_secrets(&saved);
        assert!(cleared.inputs[0].visca.password.is_empty());
        // Hidden, for a camera not saved before: nothing (never « •••• » itself).
        let mut other = page;
        other.inputs[0].id = "fr7".into();
        other.keep_secrets(&saved);
        assert!(other.inputs[0].visca.password.is_empty());
        // No password: nothing hidden, nothing written.
        let mut none = ServerConfig {
            inputs: vec![serde_json::from_value(
                serde_json::json!({"id": "c", "name": "C", "kind": "tracking"}),
            )
            .unwrap()],
            ..Default::default()
        };
        none.hide_secrets();
        assert!(none.inputs[0].visca.password.is_empty());
        assert!(serde_json::to_value(&none.inputs[0])
            .unwrap()
            .get("visca")
            .is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn older_mos_settings_still_read() {
        let c: ServerConfig = serde_json::from_value(serde_json::json!({
            "mos": {"enabled": true, "mosId": "strata.mos", "lowerPort": 10540, "upperPort": 10541,
                    "projectId": "news", "ncsHost": "10.0.0.20", "ncsPort": 10541}
        }))
        .unwrap();
        assert_eq!(c.mos.project_id, "news");
        assert_eq!(
            serde_json::to_value(&c.mos).unwrap(),
            serde_json::json!({"projectId": "news"})
        );
    }

    #[test]
    fn an_older_time_zone_is_dropped() {
        // The clocks take the server's zone: a zone saved by an older version is no longer read.
        let c: ServerConfig = serde_json::from_value(serde_json::json!({
            "timezone": "Not/A_Zone"
        }))
        .unwrap();
        assert!(serde_json::to_value(&c).unwrap().get("timezone").is_none());
    }

    #[test]
    fn the_sites_of_older_versions_become_one_list() {
        let ch = |id: &str, site: &str| {
            serde_json::json!({"id": id, "name": id, "width": 1920, "height": 1080,
                "frameRate": {"num": 25, "den": 1}, "location": site})
        };
        let mut c: ServerConfig = serde_json::from_value(serde_json::json!({
            "locations": [{"id": "truck", "name": "Car"}, {"id": "main", "name": "Principal"}],
            "channels": [ch("a", "main"), ch("b", "truck"), ch("c", "gone"), ch("d", "truck"), ch("e", "main")]
        }))
        .unwrap();
        c.normalize();
        let ids: Vec<_> = c.channels.iter().map(|c| c.id.as_str()).collect();
        // Site after site, in their order (no known site: the first one).
        assert_eq!(ids, ["b", "c", "d", "a", "e"]);
        let saved = serde_json::to_value(&c).unwrap();
        assert!(saved.get("locations").is_none(), "{saved}");
        assert!(saved["channels"][0].get("location").is_none(), "{saved}");
        assert!(c.validate().is_ok());
        // Saved again: as it is.
        let mut again: ServerConfig = serde_json::from_value(saved).unwrap();
        again.normalize();
        assert_eq!(again, c);
    }

    #[test]
    fn a_destination_of_the_core_takes_one_picture() {
        let mut c = ServerConfig::default();
        let ch: ChannelConfig = serde_json::from_value(serde_json::json!({
            "id": "news", "name": "News", "width": 1920, "height": 1080,
            "frameRate": {"num": 25, "den": 1},
            "outputs": {"core": [
                {"name": "SDI 1", "destination": "sdi:0/1"},
                {"name": "Again", "destination": "sdi:0/1"},
            ]}
        }))
        .unwrap();
        c.channels = vec![ch];
        c.normalize();
        assert!(c.validate().unwrap_err().contains("used twice"));
        c.channels[0].outputs.core[1].destination = "ndi:pgm".into();
        assert!(c.validate().is_ok());
        assert_eq!(c.channels[0].outputs.core[0].id, "core-1");
        assert!(c.channels[0].outputs.core[0].key);
        c.channels[0].outputs.core[1].destination.clear();
        assert!(c.validate().is_err());
    }

    #[test]
    fn html5_outputs_get_unique_addresses() {
        let mut c = ServerConfig::default();
        let page = |path: &str| Html5Config {
            id: String::new(),
            name: "Web".into(),
            path: path.into(),
            background: String::new(),
        };
        let mut ch: ChannelConfig = serde_json::from_str(
            r#"{"id":"a","name":"Plateau Élysée","width":1920,"height":1080,"frameRate":{"num":25,"den":1},
            "renditions":[{"id":"v","name":"9:16","width":1080,"height":1920},
                          {"id":"s","name":"Écran plateau","width":1920,"height":1080,"bus":1}]}"#,
        )
        .unwrap();
        ch.outputs.html5 = vec![page(""), page("")];
        ch.renditions[0].outputs.html5 = vec![page("")];
        ch.renditions[1].outputs.html5 = vec![page("")];
        c.channels.push(ch);
        c.channels.push(ChannelConfig::new("b", "B"));
        c.normalize();
        let paths: Vec<_> = c.channels[0]
            .all_html5()
            .map(|(_, o)| o.path.clone())
            .collect();
        // `<program>/<ratio>/<n>`; an output of its own: its name for the ratio.
        assert_eq!(
            paths,
            [
                "plateau-elysee/16-9/1",
                "plateau-elysee/16-9/2",
                "plateau-elysee/9-16/1",
                "plateau-elysee/ecran-plateau/1"
            ]
        );
        assert!(c.validate().is_ok());
        // Chosen by hand: unique, and not another channel's old link.
        c.channels[0].outputs.html5[1].path = "Plateau-Elysee/16-9/1".into();
        assert!(c.validate().unwrap_err().contains("already used"));
        c.channels[0].outputs.html5[1].path = "b".into();
        assert!(c.validate().unwrap_err().contains("already used"));
        c.channels[0].outputs.html5[1].path = "obs//1".into();
        assert!(c.validate().unwrap_err().contains("letters"));
        c.channels[0].outputs.html5[1].path = "obs 1".into();
        assert!(c.validate().unwrap_err().contains("letters"));
        // Changed by hand, in parts.
        c.channels[0].outputs.html5[1].path = "regie/obs/1".into();
        assert!(c.validate().is_ok());
        c.channels[0].outputs.html5[1].path = "obs-plateau".into();
        assert!(c.validate().is_ok());
    }

    #[test]
    fn slates_default_to_the_first_design_or_the_picture_set() {
        let ch: ChannelConfig = serde_json::from_str(
            r#"{"id":"a","name":"Studio","width":1920,"height":1080,"frameRate":{"num":25,"den":1},
            "renditions":[{"id":"v","name":"9:16","width":1080,"height":1920,"slate":"/assets/v.png"},
            {"id":"s","name":"1:1","width":1080,"height":1080,"slate":"/assets/s.png","slateStyle":"lines"}]}"#,
        )
        .unwrap();
        let main = ch.slate_of("main").unwrap();
        assert_eq!(main.style, SlateStyle::Aurora);
        assert_eq!(
            (main.channel.as_str(), main.width, main.rate),
            ("Studio", 1920, (25, 1))
        );
        let v = ch.slate_of("v").unwrap();
        assert_eq!(
            (v.style, v.image.as_str(), v.height),
            (SlateStyle::Custom, "/assets/v.png", 1920)
        );
        assert_eq!(ch.slate_of("s").unwrap().style, SlateStyle::Lines);
        assert!(ch.slate_of("nope").is_none());
        // Saved as read: an unset design stays unset.
        let json = serde_json::to_value(&ch).unwrap();
        assert!(json.get("slateStyle").is_none());
        assert_eq!(json["renditions"][1]["slateStyle"], "lines");
    }

    #[test]
    fn the_source_under_the_graphics_is_one_of_the_channel() {
        let settle = |channel: serde_json::Value| {
            let mut ch = serde_json::json!({"id": "a", "name": "A", "width": 1920, "height": 1080,
                "frameRate": {"num": 50, "den": 1}, "renditions": [{"id": "v", "name": "9:16", "width": 1080, "height": 1920}]});
            ch.as_object_mut()
                .unwrap()
                .extend(channel.as_object().unwrap().clone());
            let mut c: ServerConfig = serde_json::from_value(serde_json::json!({
                "channels": [ch], "inputs": [{"id": "cam", "name": "Cam", "coreSource": "sdi/a/1"}]
            }))
            .unwrap();
            c.normalize();
            let ch = c.channels.remove(0);
            (ch.background, ch.sources, ch.graphics_only)
        };
        let some = |s: &str| Some(s.to_string());
        let list = |l: &[&str]| l.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        // As it should be: kept, but for a picture the channel no longer has.
        assert_eq!(
            settle(
                serde_json::json!({"background": "cam", "sources": ["cam"], "graphicsOnly": ["v", "gone"]})
            ),
            (some("cam"), list(&["cam"]), list(&["v"]))
        );
        // Under the graphics without being on the canvas: placed there.
        assert_eq!(
            settle(serde_json::json!({"background": "cam"})),
            (some("cam"), list(&["cam"]), vec![])
        );
        // Neither placed nor known: dropped, with what went with it.
        assert_eq!(
            settle(serde_json::json!({"background": "old", "graphicsOnly": ["main"]})),
            (None, vec![], vec![])
        );
        // Placed, its input gone from the Core for now: it comes back with it.
        assert_eq!(
            settle(serde_json::json!({"background": "old", "sources": ["old"]})),
            (some("old"), list(&["old"]), vec![])
        );
        // Taken off by an older page: its formats get the next source.
        assert_eq!(
            settle(serde_json::json!({"sources": ["cam"], "graphicsOnly": ["main"]})),
            (None, list(&["cam"]), vec![])
        );
    }
}
