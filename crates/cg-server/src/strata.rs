//! What Graphics tells the Core (docs/APPLIS.md of the Core): whether
//! someone may open it (`GET /strata/access`), its own settings shown in
//! Strata Core › Graphics (`GET`/`PUT /strata/settings`), the Core saying
//! that rights or groups changed (`POST /strata/changed`), the templates as
//! MOS objects for the Core's MOS device (`GET /strata/mos/objects`), and the
//! key of the HTML5 MOS plugin for a newsroom of another server
//! (`GET /strata/mos/key`), what the media space holds by kind of file
//! (`GET /strata/storage/media`, `usage` of the space), the tracked cameras
//! whose picture the Core shows and changes (`/strata/inputs`, Réglages ›
//! Graphics › Flux), the model cutting the people out chosen or tried in
//! the Core (`/strata/ai`, `/strata/ai/test`, `crate::people_ai`).
//! The Core's relay never forwards `/strata/…` from a browser: only the
//! Core, on this machine, reaches these.

use axum::{
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    routing::{get, post, put},
    Json, Router,
};
use cg_core::{ChannelState, Phase};
use serde::Deserialize;
use serde_json::{json, Map, Value};

use crate::{
    api::{bad, internal, require, ApiResult},
    auth::{CurrentUser, User},
    config::ServerConfig,
    inputs::InputKind,
    state::Shared,
};

pub fn routes() -> Router<Shared> {
    Router::new()
        .route("/strata/access", get(access))
        .route("/strata/settings", get(get_settings).put(put_settings))
        .route("/strata/changed", post(changed))
        .route("/strata/ai", post(crate::people_ai::notify))
        .route("/strata/ai/test", post(crate::people_ai::test))
        .route("/strata/outputs", get(outputs))
        .route("/strata/live", get(live))
        .route("/strata/inputs", get(inputs))
        .route("/strata/inputs/{id}", put(set_input))
        .route("/strata/mos/objects", get(mos_objects))
        .route("/strata/mos/channels", get(mos_channels))
        .route("/strata/mos/key", get(mos_key))
        .route("/strata/api/state", get(api_state))
        .route("/strata/storage/media", get(storage_usage))
        .route("/api/storage", get(storage_room))
        .route("/api/core/sources", get(core_sources))
        .route("/api/core/destinations", get(core_destinations))
}

/// The sources of the Core with a picture, for the inputs (signed in).
async fn core_sources(CurrentUser(_): CurrentUser) -> ApiResult<Json<Value>> {
    let list = tokio::task::spawn_blocking(|| crate::core::core().sources())
        .await
        .map_err(internal)?
        .map_err(|e| (StatusCode::BAD_GATEWAY, e))?;
    let sources: Vec<Value> = list
        .sources
        .iter()
        .filter(|s| s.video.is_some() && s.way != "out")
        .map(|s| {
            json!({
                "key": s.key, "label": s.label, "kind": s.kind, "logo": s.logo,
                "settling": s.settling, "disconnected": s.disconnected,
            })
        })
        .collect();
    Ok(Json(json!({ "sources": sources })))
}

/// The destinations of the Core Graphics may use (admins: the channels'
/// outputs).
async fn core_destinations(CurrentUser(me): CurrentUser) -> ApiResult<Json<Value>> {
    require(me.is_admin())?;
    let list = tokio::task::spawn_blocking(crate::dests::list)
        .await
        .map_err(internal)?
        .map_err(|e| (StatusCode::BAD_GATEWAY, e))?;
    Ok(Json(json!({ "destinations": list })))
}

/// Whether the person the Core asks about may open Graphics.
async fn access(headers: HeaderMap) -> Json<Value> {
    let ok = User::from_headers(&headers).is_some_and(|u| u.access);
    Json(json!({ "access": ok }))
}

/// The templates of every project as MOS objects (the Core's MOS device
/// lists them to the newsroom system).
async fn mos_objects(State(s): State<Shared>) -> Json<Value> {
    let projects: Vec<_> = s.library.read().await.list().cloned().collect();
    Json(crate::mos::objects(&projects))
}

/// The live state of the control API, for Graphics › Control, API in the
/// Core: clients, listeners, variables.
async fn api_state(State(s): State<Shared>) -> Json<Value> {
    Json(crate::apiv1::ctl::state(&s).await)
}

/// The channels, for the control rooms of the newsroom (the Core lists them
/// with the connectors).
async fn mos_channels(State(s): State<Shared>) -> Json<Value> {
    let mut list: Vec<Value> = s
        .channel_infos()
        .await
        .into_iter()
        .map(|c| serde_json::json!({ "id": c.id, "name": c.name, "kind": "graphics" }))
        .collect();
    list.sort_by(|a, b| a["name"].as_str().cmp(&b["name"].as_str()));
    Json(serde_json::json!({ "channels": list }))
}

/// The key the Core adds to the address of the HTML5 MOS plugin it gives a
/// newsroom system of another server (`[mos] key`): read-only, kept.
async fn mos_key(State(s): State<Shared>) -> ApiResult<Json<Value>> {
    let auth = s.auth.clone();
    let key = tokio::task::spawn_blocking(move || auth.plugin_key())
        .await
        .map_err(internal)?
        .map_err(internal)?;
    Ok(Json(json!({ "key": key })))
}

/// The media space by kind of file, for Strata Core › Graphics › Storage.
async fn storage_usage(State(s): State<Shared>, headers: HeaderMap) -> Json<Value> {
    let lang = headers
        .get("x-strata-lang")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    let fr = lang.is_empty() || lang.starts_with("fr");
    let dir = s.assets_dir();
    let u = tokio::task::spawn_blocking(move || crate::space::usage(&dir))
        .await
        .unwrap_or_default();
    Json(crate::space::parts(&u, fr))
}

/// The room of the media space, for the pages that add media (bytes; a
/// limit of 0: none): a file too big is said before it is sent.
async fn storage_room(State(s): State<Shared>, CurrentUser(_): CurrentUser) -> Json<Value> {
    let limit = crate::space::limit();
    let dir = s.assets_dir();
    let used = tokio::task::spawn_blocking(move || crate::space::usage(&dir).total())
        .await
        .unwrap_or(0);
    Json(
        json!({ "limit": limit, "used": used, "maxFile": crate::space::max_file(&s.config.load()) }),
    )
}

/// Rights or groups changed in the Core: open pages reconnect with what
/// each may do now.
async fn changed(State(s): State<Shared>) -> StatusCode {
    s.auth.everyone_changed();
    s.access_changed.notify_one();
    crate::dests::poke();
    StatusCode::NO_CONTENT
}

/// Each picture of each channel, a channel of the Core that takes its outputs
/// there (read by the Core, from the machine).
async fn outputs(State(s): State<Shared>) -> Json<Value> {
    Json(json!({ "channels": crate::dests::channels(&s.config.load()) }))
}

/// Whether a channel has a graphic on air (coming in or held; not one only
/// going out).
fn on_air(st: &ChannelState) -> bool {
    st.layers
        .values()
        .any(|it| !matches!(it.phase, Phase::Out | Phase::OutHold))
}

/// What is on each picture of each channel (`[outputs] live`: Multiview
/// reads its tally there, several times a second).
async fn live(State(s): State<Shared>) -> Json<Value> {
    let mut on = std::collections::HashSet::new();
    for ch in s.channels.values() {
        if on_air(&*ch.state.read().await) {
            on.insert(ch.config.load().id.clone());
        }
    }
    let cfg = s.config.load_full();
    let channels: Vec<Value> = cfg
        .channels
        .iter()
        .flat_map(|ch| {
            let tally = if on.contains(&ch.id) { "pgm" } else { "" };
            ch.pictures().into_iter().map(move |(picture, ..)| {
                json!({ "id": crate::dests::channel_of(&ch.id, picture), "tally": tally })
            })
        })
        .collect();
    Json(json!({ "channels": channels }))
}

/// The tracked cameras, each with the source of the Core its picture comes
/// from (the people the layers pass behind are found in it), chosen only in
/// the Core (Flux › Gestion des flux). On air while graphics follow it.
async fn inputs(State(s): State<Shared>, CurrentUser(me): CurrentUser) -> ApiResult<Json<Value>> {
    require(me.has(crate::rights::CAMERAS))?;
    let on_air = crate::camwatch::on_air(&s).await;
    let cfg = s.config.load_full();
    let l: Vec<Value> = cfg
        .inputs
        .iter()
        .filter(|i| i.kind == InputKind::Tracking)
        .map(|i| {
            json!({ "id": i.id, "name": i.name, "source": picture_source(&cfg, &i.image),
                "kinds": ["video"], "busy": on_air.contains_key(&i.id) })
        })
        .collect();
    Ok(Json(json!({ "inputs": l })))
}

/// The source of the Core a live input reads ("" : none).
fn picture_source(cfg: &ServerConfig, input: &str) -> String {
    cfg.inputs
        .iter()
        .find(|i| i.id == input && i.kind == InputKind::Core)
        .map(|i| i.core_source.clone())
        .unwrap_or_default()
}

#[derive(Deserialize)]
struct InputPut {
    #[serde(default)]
    source: String,
    #[serde(default)]
    force: bool,
}

/// The Core gives a tracked camera the picture of one of its sources (its
/// live input, made as the Core's sources are), or none.
async fn set_input(
    State(s): State<Shared>,
    CurrentUser(me): CurrentUser,
    Path(id): Path<String>,
    Json(b): Json<InputPut>,
) -> ApiResult<StatusCode> {
    require(me.has(crate::rights::CAMERAS))?;
    let err = |code: StatusCode, e: &str| (code, json!({ "error": e }).to_string());
    let dir = s.data_dir.clone();
    let before = tokio::task::spawn_blocking(move || ServerConfig::load(&dir))
        .await
        .map_err(internal)?;
    let mut cfg = before.clone();
    crate::access::apply_known(&mut cfg);
    let key = b.source.trim();
    let image = if key.is_empty() {
        String::new()
    } else {
        cfg.inputs
            .iter()
            .find(|i| i.kind == InputKind::Core && i.core_source == key)
            .map(|i| i.id.clone())
            .ok_or_else(|| err(StatusCode::NOT_FOUND, "no such source"))?
    };
    let cam = cfg
        .inputs
        .iter_mut()
        .find(|i| i.id == id && i.kind == InputKind::Tracking)
        .ok_or_else(|| err(StatusCode::NOT_FOUND, &format!("no such input: {id}")))?;
    if cam.image == image {
        return Ok(StatusCode::NO_CONTENT);
    }
    if !b.force && crate::camwatch::on_air(&s).await.contains_key(&id) {
        return Err(err(StatusCode::CONFLICT, "on air"));
    }
    cam.image = image;
    // Its picture wired, its live input runs (and the one left, if no longer used, stops).
    crate::access::apply_known(&mut cfg);
    commit(&s, &before, cfg).await?;
    tracing::info!(
        "camera {id}: picture {key:?} (set in the Core by {})",
        me.username
    );
    Ok(StatusCode::NO_CONTENT)
}

/// Saves the settings changed outside the pages and applies them (in place,
/// or by a restart), as the pages' own saves do.
async fn commit(
    s: &Shared,
    before: &ServerConfig,
    mut cfg: ServerConfig,
) -> ApiResult<ServerConfig> {
    cfg.normalize();
    cfg.validate()
        .map_err(|e| bad(json!({ "error": e }).to_string()))?;
    let plan = crate::reconfig::plan(before, &cfg);
    let saved = cfg.clone();
    let dir = s.data_dir.clone();
    tokio::task::spawn_blocking(move || saved.save(&dir))
        .await
        .map_err(internal)?
        .map_err(internal)?;
    match plan {
        crate::reconfig::Plan::Restart => s.restart.notify_one(),
        crate::reconfig::Plan::InPlace { inputs, channels } => {
            crate::reconfig::apply(s, &cfg, inputs, &channels)
        }
    }
    s.changed("config");
    Ok(cfg)
}

fn w(fr: bool, en: &'static str, fr_text: &'static str) -> &'static str {
    if fr {
        fr_text
    } else {
        en
    }
}

/// `projects`: (id, name) of each, for the project of the running orders;
/// `channels`: (id, name) of the real channels, for the control rooms.
fn doc(
    cfg: &ServerConfig,
    projects: &[(String, String)],
    channels: &[(String, String)],
    fr: bool,
) -> Value {
    let c = &cfg.control;
    let room_options: Vec<Value> = channels
        .iter()
        .map(|(id, name)| json!({ "value": id, "label": name, "group": "Graphics", "kind": "graphics" }))
        .collect();
    let mut targets = vec![json!({ "value": "", "label": w(fr, "Automatic", "Automatique") })];
    targets.extend(
        projects
            .iter()
            .map(|(id, name)| json!({ "value": id, "label": name })),
    );
    let mut d = json!({ "sections": [
        {
            "id": "sorties",
            "name": w(fr, "Output streams", "Flux de sorties"),
            "icon": "cast",
            // The wiring of the programs, their formats and their outputs: Graphics' own editor,
            // shown in the Core's tab.
            "page": "/outputs?embed=1",
            "cards": [],
        },
        {
            "id": "control",
            "name": w(fr, "Control", "Contrôle"),
            "icon": "gamepad-2",
            "cards": [{
                "title": w(fr, "Control surfaces", "Surfaces de contrôle"),
                "icon": "gamepad-2",
                "fields": [
                    { "key": "control.oscEnabled", "type": "switch", "label": "OSC", "value": c.osc_enabled },
                    { "key": "control.oscPort", "type": "number", "label": w(fr, "OSC port", "Port OSC"),
                      "min": 1, "max": 65535, "step": 1, "value": c.osc_port },
                    { "key": "control.tcpEnabled", "type": "switch", "label": "TCP", "value": c.tcp_enabled },
                    { "key": "control.tcpPort", "type": "number", "label": w(fr, "TCP port", "Port TCP"),
                      "min": 1, "max": 65535, "step": 1, "value": c.tcp_port },
                    { "key": "control.allow", "type": "text",
                      "label": w(fr, "Allowed addresses", "Adresses permises"),
                      "placeholder": "10.0.0.0/24, 192.168.1.20",
                      "value": c.allow.join(", ") },
                ],
            }],
        },
        {
            "id": "storage",
            // Shown by the Core with the media space (Strata Core › Graphics › Storage).
            "name": w(fr, "Storage", "Stockage"),
            "icon": "hard-drive",
            "cards": [{
                "title": w(fr, "Media", "Médias"),
                "icon": "hard-drive",
                "fields": [
                    { "key": "media.maxFileGb", "type": "number", "space": crate::space::SPACE,
                      "label": w(fr, "Largest file", "Taille max d’un fichier"),
                      "unit": w(fr, "GB", "Go"), "min": 1, "max": 1000, "step": 1,
                      "value": cfg.media.max_file_gb },
                ],
            }],
        },
        {
            "id": "rooms",
            // Shown by the Core in Settings › Production › Control rooms: the channels of
            // each room, driven on air from the production stations of that room only.
            "place": "newsroom/rooms",
            "name": w(fr, "Control rooms", "Régies"),
            "icon": "sliders-horizontal",
            "cards": [{
                "title": w(fr, "Graphics channels", "Canaux Graphics"),
                "icon": "layers",
                "fields": [
                    { "key": "rooms", "type": "sets", "label": "", "value": cfg.rooms,
                      "options": room_options,
                      "placeholder": w(fr, "Control room A", "Régie A") },
                ],
            }],
        },
        {
            "id": "mos",
            // Shown by the Core in Settings › Production › MOS.
            "place": "app/mos",
            "name": "MOS",
            "icon": "newspaper",
            "cards": [{
                "title": w(fr, "Running orders", "Conducteurs"),
                "icon": "list-ordered",
                "fields": [
                    { "key": "mos.projectId", "type": "select",
                      "label": w(fr, "Project", "Projet"),
                      "options": targets,
                      "value": cfg.mos.project_id },
                ],
            }],
        },
    ]});
    // A Core that sets the control surfaces and the API shows them in its
    // own tabs (Control, API).
    if crate::apiv1::ctl::from_core().is_some() {
        if let Some(l) = d["sections"].as_array_mut() {
            l.retain(|x| x["id"] != "control");
        }
    }
    d
}

async fn channels_of(s: &Shared) -> Vec<(String, String)> {
    let mut l: Vec<(String, String)> = s
        .channel_infos()
        .await
        .into_iter()
        .map(|c| (c.id, c.name))
        .collect();
    l.sort_by(|a, b| a.1.cmp(&b.1));
    l
}

async fn projects_of(s: &Shared) -> Vec<(String, String)> {
    s.library
        .read()
        .await
        .list()
        .map(|p| (p.id.clone(), p.name.clone()))
        .collect()
}

fn speaks_french(me: &User) -> bool {
    me.lang.is_empty() || me.lang.starts_with("fr")
}

async fn get_settings(
    State(s): State<Shared>,
    CurrentUser(me): CurrentUser,
) -> ApiResult<Json<Value>> {
    require(me.is_admin())?;
    Ok(Json(doc(
        &s.config.load(),
        &projects_of(&s).await,
        &channels_of(&s).await,
        speaks_french(&me),
    )))
}

#[derive(Deserialize)]
struct Put {
    #[serde(default)]
    values: Map<String, Value>,
}

fn port(v: &Value, now: u16) -> ApiResult<u16> {
    match v.as_u64() {
        Some(n @ 1..=65535) => Ok(n as u16),
        None if v.is_null() => Ok(now),
        _ => Err(bad(json!({ "error": "port 1-65535" }))),
    }
}

async fn put_settings(
    State(s): State<Shared>,
    CurrentUser(me): CurrentUser,
    Json(b): Json<Put>,
) -> ApiResult<Json<Value>> {
    require(me.is_admin())?;
    let dir = s.data_dir.clone();
    let before = {
        let d = dir.clone();
        tokio::task::spawn_blocking(move || ServerConfig::load(&d))
            .await
            .map_err(internal)?
    };
    let mut cfg = before.clone();
    for (k, v) in &b.values {
        let text = || v.as_str().unwrap_or("").trim().to_string();
        match k.as_str() {
            "mos.projectId" => cfg.mos.project_id = text(),
            "media.maxFileGb" => {
                cfg.media.max_file_gb = v
                    .as_f64()
                    .map(|n| n.round().clamp(1.0, 1000.0) as u32)
                    .unwrap_or(cfg.media.max_file_gb)
            }
            "rooms" => {
                cfg.rooms = serde_json::from_value(v.clone())
                    .map_err(|e| bad(json!({ "error": e.to_string() }).to_string()))?
            }
            "control.oscEnabled" => {
                cfg.control.osc_enabled = v.as_bool().unwrap_or(cfg.control.osc_enabled)
            }
            "control.tcpEnabled" => {
                cfg.control.tcp_enabled = v.as_bool().unwrap_or(cfg.control.tcp_enabled)
            }
            "control.oscPort" => cfg.control.osc_port = port(v, cfg.control.osc_port)?,
            "control.tcpPort" => cfg.control.tcp_port = port(v, cfg.control.tcp_port)?,
            "control.allow" => {
                cfg.control.allow = text()
                    .split([',', ' ', '\n'])
                    .map(str::trim)
                    .filter(|a| !a.is_empty())
                    .map(String::from)
                    .collect()
            }
            _ => {}
        }
    }
    let cfg = commit(&s, &before, cfg).await?;
    tracing::info!("settings changed by {} (in the Core)", me.username);
    Ok(Json(doc(
        &cfg,
        &projects_of(&s).await,
        &channels_of(&s).await,
        speaks_french(&me),
    )))
}
