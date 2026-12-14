mod access;
mod ae_import;
mod antenna;
mod api;
mod apiv1;
mod archive;
mod asrun;
mod auth;
mod cameras;
mod camwatch;
mod colors;
mod config;
mod core;
mod datarules;
mod datasources;
mod engine;
mod examples;
mod guard;
mod iconlib;
mod import;
mod inputs;
mod learn;
mod library;
mod locks;
mod logicflows;
mod media;
mod mos;
mod paths;
mod freed;
mod people;
mod people_models;
mod people_net;
mod people_plate;
mod perf;
mod prefs;
mod ptz;
mod premiere;
mod reconfig;
mod render;
mod rt;
mod schedule;
mod sim;
mod social;
mod sonycgi;
mod sound;
mod space;
mod state;
mod dests;
mod strata;
mod sweep;
mod stations;
mod thumbs;
mod timecode;
mod tpllib;
mod tracking;
mod visca;
mod web;
mod webimages;
mod webproxy;
mod widgets;

use std::collections::BTreeMap;
use std::future::Future;
use std::io::IsTerminal;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

use axum::routing::get;
use clap::Parser;
use tokio::sync::{watch, Notify, RwLock};
use tower_http::cors::CorsLayer;
use tower_http::services::{ServeDir, ServeFile};

use crate::state::{AppState, ChannelRt, Shared};

pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Strata Graphics, a plugin of Strata Core: the Core starts it and gives it
/// its port, its data folder and the address of the Core (`STRATA_*`).
#[derive(Parser, Debug, Clone)]
#[command(name = "strata-graphics", version, about = "Strata Graphics — character generator plugin of Strata Core")]
pub struct RunArgs {
    /// Address to listen on [default: STRATA_APP_BIND:STRATA_APP_PORT, else 127.0.0.1:8103].
    #[arg(long)]
    bind: Option<SocketAddr>,
    /// Data folder [default: STRATA_APP_DATA, else the per-user one].
    #[arg(long, env = "STRATA_APP_DATA")]
    data_dir: Option<PathBuf>,
    /// Serve the web app from this folder instead of the embedded copy
    /// (useful while developing the UI).
    #[arg(long, env = "CG_WEB_DIR")]
    web_dir: Option<PathBuf>,
}

/// Where to listen: what the Core gave (`STRATA_APP_BIND`, `STRATA_APP_PORT`).
fn bind_of(args: &RunArgs) -> SocketAddr {
    if let Some(b) = args.bind {
        return b;
    }
    let ip = std::env::var("STRATA_APP_BIND")
        .ok()
        .and_then(|v| v.parse::<std::net::IpAddr>().ok())
        .unwrap_or(std::net::IpAddr::from([127, 0, 0, 1]));
    let port = std::env::var("STRATA_APP_PORT")
        .ok()
        .and_then(|v| v.parse::<u16>().ok())
        .unwrap_or(8103);
    SocketAddr::new(ip, port)
}

fn init_logging() {
    let filter = tracing_subscriber::EnvFilter::try_from_default_env()
        // tiny-skia warns of every empty shape it is asked to fill (a shape
        // scaled from zero, ten times a second while it animates): not news.
        .unwrap_or_else(|_| "info,tower_http=warn,tiny_skia=error".into());
    // The Core keeps what the plugin writes (its journal).
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_ansi(std::io::stdout().is_terminal())
        .init();
}

fn main() -> anyhow::Result<()> {
    let mut args = RunArgs::parse();
    args.bind = Some(bind_of(&args));
    init_logging();
    tokio::runtime::Runtime::new()?.block_on(serve(args, shutdown_signal()))
}

/// Ctrl-C, or SIGTERM (the Core stopping the plugin).
async fn shutdown_signal() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        .expect("SIGTERM handler");
    tokio::select! {
        _ = ctrl_c => {}
        _ = term.recv() => {}
    }
}

/// After a restart the previous process may still hold the port briefly.
async fn bind_retry(addr: Option<SocketAddr>) -> std::io::Result<tokio::net::TcpListener> {
    let addr = addr.unwrap_or_else(|| SocketAddr::from(([127, 0, 0, 1], 8103)));
    let mut attempt = 0;
    loop {
        match tokio::net::TcpListener::bind(addr).await {
            Err(e) if e.kind() == std::io::ErrorKind::AddrInUse && attempt < 20 => {
                attempt += 1;
                tokio::time::sleep(std::time::Duration::from_millis(250)).await;
            }
            r => return r,
        }
    }
}

pub async fn serve(
    args: RunArgs,
    shutdown: impl Future<Output = ()> + Send + 'static,
) -> anyhow::Result<()> {
    let data_dir = args.data_dir.clone().unwrap_or_else(paths::user_data_dir);
    // The media: in the space the Core gives (those of an older place moved there once).
    let media = space::media_dir(&data_dir);
    if media != data_dir.join("assets") {
        let (d, m) = (data_dir.clone(), media.clone());
        tokio::task::spawn_blocking(move || space::migrate(&d, &m)).await?;
    }
    std::fs::create_dir_all(&media)?;
    tracing::info!(version = env!("CARGO_PKG_VERSION"), data_dir = %data_dir.display(), "starting Strata");
    let (stop_tx, stop_rx) = watch::channel(false);
    tokio::spawn(async move {
        shutdown.await;
        let _ = stop_tx.send(true);
    });
    let started_at = SystemTime::now();
    // API keys of the automation.
    let auth = Arc::new(auth::Auth::load(&data_dir));
    let mos_store = Arc::new(mos::Store::load(&data_dir));
    let data_hub = Arc::new(datasources::Hub::load(&data_dir));
    let social_hub = Arc::new(social::Hub::load(&data_dir));
    let moderation = Arc::new(social::moderation::Desk::load(&data_dir));
    let locks = Arc::new(locks::Locks::default());
    let output_status = Arc::new(state::OutputStatus::default());
    // Live inputs keep running across engine restarts.
    let inputs = Arc::new(inputs::Inputs::default());
    let tracking = Arc::new(tracking::Tracking::default());
    let people = Arc::new(people::People::new(data_dir.clone()));
    let sweeps = Arc::new(sweep::Sweeps::default());
    let ptz = Arc::new(ptz::Heads::default());
    let perf = Arc::new(perf::Perf::default());
    // Each iteration is one engine "cycle"; settings changes end the cycle
    // and the loop rebuilds everything with the new configuration.
    loop {
        let mut config = config::ServerConfig::load(&data_dir);
        let listener = bind_retry(args.bind).await?;
        let bind = listener.local_addr()?;
        let mut library = library::Library::load(&data_dir)?;
        // How the projects cut their people out (the version before): on their camera, once.
        if let Err(e) = cameras::migrate_cuts(&mut config, &mut library, &data_dir) {
            tracing::warn!("cut out of the projects not put on their cameras: {e}");
        }
        // The cameras of the channels of 0.1.29: on the templates they play.
        if let Err(e) = cameras::migrate(&mut config, &mut library, &data_dir) {
            tracing::warn!("cameras of the channels not put on their templates: {e}");
        }
        // The templates' cameras of older versions: the project's, once.
        if let Err(e) = cameras::migrate_tracking(&mut library) {
            tracing::warn!("tracking of the projects not moved from their templates: {e}");
        }
        // The delays at the mixer of older settings: set to what was applied.
        if cameras::set_mixer(&mut config, &cameras::by_project(&library)) {
            if let Err(e) = config.save(&data_dir) {
                tracing::warn!("delays at the mixer not saved: {e}");
            }
        }
        let mut channels = BTreeMap::new();
        for c in &config.channels {
            // None: no project, on purpose; a deleted one unloads.
            let pid = c.project_id.clone().filter(|id| library.get(id).is_some());
            // What it had on air before the restart.
            let on_air = state::load_on_air(&data_dir, &c.id, pid.as_deref());
            channels.insert(
                c.id.clone(),
                Arc::new(ChannelRt {
                    config: arc_swap::ArcSwap::from_pointee(c.clone()),
                    state: RwLock::new(on_air),
                    loaded: state::Loaded::new(pid.as_deref().and_then(|id| library.get(id))),
                    project_id: RwLock::new(pid),
                    published: Default::default(),
                    dirty: Default::default(),
                    ops: Default::default(),
                    next: Default::default(),
                }),
            );
        }
        let events = state::Events::new(256);
        let (closing, _) = watch::channel(false);
        let shared: Shared = Arc::new(AppState {
            data_dir: data_dir.clone(),
            library: RwLock::new(library),
            channels,
            events,
            renderer: Mutex::new(cg_render::Renderer::new(media.clone())),
            thumbs: Default::default(),
            saving: Default::default(),
            auth: auth.clone(),
            sims: Default::default(),
            mos: mos_store.clone(),
            data: data_hub.clone(),
            social: social_hub.clone(),
            moderation: moderation.clone(),
            locks: locks.clone(),
            edits: Default::default(),
            output_status: output_status.clone(),
            inputs: inputs.clone(),
            tracking: tracking.clone(),
            people: people.clone(),
            sweeps: sweeps.clone(),
            ptz: ptz.clone(),
            perf: perf.clone(),
            config: arc_swap::ArcSwap::from_pointee(config),
            started_at,
            restart: Notify::new(),
            access_changed: Notify::new(),
            closing,
            presence: Default::default(),
            schedule: schedule::Schedule::load(&data_dir),
        });
        shared.inputs.apply(&shared.config.load().inputs);
        shared
            .tracking
            .apply(&shared.config.load().inputs, None);
        shared.people.apply(
            &shared.config.load().inputs,
            &shared.inputs,
            &shared.tracking,
        );
        shared.data.set_cameras(&shared.config.load().inputs);
        shared
            .renderer
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .set_live(shared.inputs.clone());
        let channels = engine::start(&shared);
        let engine = vec![
            // The running orders of the Core's MOS device, in the projects.
            tokio::spawn(mos::run(shared.clone())),
            tokio::spawn(access::run(shared.clone())),
            // The state of the newsroom's items, sent back through the Core.
            tokio::spawn(mos::report(shared.clone())),
            tokio::spawn(datasources::run(shared.clone())),
            // The cameras' values in their data sources.
            tokio::spawn(tracking::to_data(shared.clone())),
            // What goes wrong with the cameras the channels follow, in the log.
            tokio::spawn(camwatch::watch(shared.clone())),
            tokio::spawn(social::run::run(shared.clone())),
            tokio::spawn(social::moderation::run(shared.clone())),
            // OSC and TCP control (Bitfocus Buttons…), when enabled.
            tokio::spawn(apiv1::serve(shared.clone())),
            tokio::spawn(schedule::run(shared.clone())),
            // The picture library's updates, looked for once a week.
            tokio::spawn(iconlib::run(shared.clone())),
            tokio::spawn(engine::give_back_memory()),
            // The destinations of the Core the channels are sent to.
            tokio::spawn(dests::run(shared.clone())),
        ];

        let app = api::router()
            .route("/fonts/{name}", get(web::font))
            .merge(premiere::router())
            .merge(strata::routes())
            .nest_service(
                "/assets",
                axum::Router::new()
                    .fallback_service(ServeDir::new(&media))
                    .layer(axum::middleware::from_fn(guard::uploaded_files)),
            );
        let app = match &args.web_dir {
            Some(dir) => {
                let _ = web::WEB_DIR.set(dir.clone());
                let index = dir.join("index.html");
                app.fallback_service(ServeDir::new(dir).fallback(ServeFile::new(index)))
            }
            None => app.fallback(web::embedded),
        };
        let app = app
            // JSON and text gzipped for clients that take it (web.rs).
            .layer(axum::middleware::from_fn(web::compress))
            // Pages of other sites never act with a user's cookie.
            .layer(axum::middleware::from_fn_with_state(
                shared.clone(),
                guard::csrf,
            ))
            .layer(axum::middleware::from_fn(guard::every_answer))
            .layer(CorsLayer::permissive())
            .with_state(shared.clone());

        tracing::info!("listening on http://{bind}");
        let stop = state::until_true(stop_rx.clone());
        let cycle = shared.clone();
        // HTML5 output pages read a few routes under `/output/_/` (guard::public_read).
        // The HTML5 MOS plugin, a few under `/mos/_/` with its API key (guard::plugin_read).
        let app = tower::ServiceBuilder::new()
            .layer(axum::middleware::from_fn_with_state(
                shared.clone(),
                guard::mos_plugin,
            ))
            .map_request(|mut req: axum::http::Request<axum::body::Body>| {
                guard::public_read(&mut req);
                req
            })
            .service(app);
        axum::serve(
            listener,
            axum::ServiceExt::<axum::http::Request<axum::body::Body>>::into_make_service_with_connect_info::<SocketAddr>(app),
        )
        .with_graceful_shutdown(async move {
            tokio::select! {
                _ = stop => {}
                _ = cycle.restart.notified() => {}
            }
            let _ = cycle.closing.send(true);
        })
        .await?;
        // Channels stop by themselves once `closing` is set, closing their
        // outputs (ports and NDI names the next cycle may open again).
        for h in channels {
            let abort = h.abort_handle();
            if tokio::time::timeout(std::time::Duration::from_secs(5), h)
                .await
                .is_err()
            {
                tracing::warn!("a channel took too long to stop");
                abort.abort();
            }
        }
        for h in &engine {
            h.abort();
        }
        for h in engine {
            let _ = h.await;
        }
        if *stop_rx.borrow() {
            break;
        }
        tracing::info!("restarting the engine with the new settings");
    }
    // The destinations of the Core stop sending our flows.
    let _ = tokio::task::spawn_blocking(dests::give_back_all).await;
    inputs.stop();
    // The heads swept: back where they were.
    sweeps.stop_all();
    // The heads driven by hand: stopped.
    ptz.stop_all();
    tracking.stop();
    tracing::info!("stopped");
    Ok(())
}
