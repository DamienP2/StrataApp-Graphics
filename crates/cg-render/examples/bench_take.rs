//! Take bench: what a frame costs at the moments that hurt a running ticker,
//! at 1080p, on `renderers` renderers taking the frames in turn (the engine's
//! render threads).
//! cargo run --release -p cg-render --example bench_take -- crates/cg-server/examples [filter] [renderers]
//!
//! Per project with a list going by: the ticker taken cold, the ticker alone,
//! a graphic taken on a layer under it, one of its fields changed, the graphic
//! taken out, taken again after 6 s. For each: the worst frame, and how the
//! frames would go out at 50 frames a second (`slips`: grains left to the
//! previous picture by the pre-render queue of `QUEUE` frames).
use cg_core::playout::{ChannelState, Command};
use cg_core::Project;
use cg_render::{FrameCache, OutputFormat, Renderer};
use std::sync::Arc;
use std::time::Instant;

#[derive(serde::Deserialize)]
struct File {
    project: Project,
}

/// Frames the engine renders ahead while something moves.
const QUEUE: usize = 5;
const PERIOD_MS: f64 = 20.0;

/// Grains left without their frame by a queue of `QUEUE` frames filled by
/// `threads` render threads: a frame asked for as soon as there is room, sent
/// in turn, one a tick, never before the one before it.
fn slips(times: &[f64], threads: usize) -> usize {
    let mut free = vec![0.0f64; threads.max(1)];
    // When each frame is rendered; when each left the queue.
    let mut ready = Vec::with_capacity(times.len());
    let mut out: Vec<f64> = Vec::with_capacity(times.len());
    let mut slips = 0;
    for (k, took) in times.iter().enumerate() {
        // Asked for once the frame `QUEUE` before it is out.
        let asked = if k >= QUEUE { out[k - QUEUE] } else { 0.0 };
        let i = (0..free.len())
            .min_by(|a, b| free[*a].total_cmp(&free[*b]))
            .unwrap_or(0);
        let done = free[i].max(asked) + took;
        free[i] = done;
        ready.push(done);
        // Its tick: the one after the frame before it, at the earliest.
        let due = if k == 0 {
            QUEUE as f64 * PERIOD_MS
        } else {
            out[k - 1] + PERIOD_MS
        };
        let at = if done <= due {
            due
        } else {
            (done / PERIOD_MS).ceil() * PERIOD_MS
        };
        slips += ((at - due) / PERIOD_MS).round() as usize;
        out.push(at);
    }
    slips
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let dir = args
        .get(1)
        .map(String::as_str)
        .unwrap_or("crates/cg-server/examples");
    let filter = args.get(2).cloned().unwrap_or_default();
    let nr: usize = args.get(3).and_then(|s| s.parse().ok()).unwrap_or(2).max(1);
    let mut files: Vec<_> = std::fs::read_dir(dir)
        .unwrap()
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "json"))
        .filter(|p| p.to_string_lossy().contains(&filter))
        .collect();
    files.sort();
    let out = OutputFormat {
        width: 1920,
        height: 1080,
    };
    for f in files {
        let d: File = serde_json::from_str(&std::fs::read_to_string(&f).unwrap()).unwrap();
        let p = Arc::new(d.project);
        let layer_of = |zone: &str| p.zones.iter().find(|z| z.id == zone).map_or(0, |z| z.layer);
        // A continuous roll, and a graphic of a layer under it.
        let Some(ticker) = p.templates.iter().find(|t| {
            t.layers.iter().any(|l| {
                l.roll
                    .as_ref()
                    .is_some_and(|r| r.mode == cg_core::RollMode::Continuous)
            })
        }) else {
            continue;
        };
        let Some(under) = p
            .templates
            .iter()
            .filter(|t| t.id != ticker.id && layer_of(&t.zone) < layer_of(&ticker.zone))
            .min_by_key(|t| layer_of(&t.zone))
        else {
            continue;
        };
        let name = f.file_name().unwrap().to_string_lossy().to_string();
        let cache = FrameCache::new();
        // As the engine's render threads: their sprites shared.
        let sprites = cg_render::SharedSprites::new();
        let renderer = || {
            let mut r = Renderer::new(std::env::temp_dir().join("bench-assets"));
            r.share_sprites(&sprites);
            r
        };
        let mut rs: Vec<Renderer> = (0..nr).map(|_| renderer()).collect();
        let mut st = ChannelState::default();
        let mut tick = 0usize;
        let mut run = |st: &mut ChannelState, n: usize| -> Vec<f64> {
            let mut v = Vec::with_capacity(n);
            for _ in 0..n {
                st.tick(1.0);
                st.auto_resume(&p);
                let r = &mut rs[tick % nr];
                let t = Instant::now();
                let _f = r.render_channel_cached(
                    &p,
                    st,
                    out,
                    "Europe/Paris",
                    tick as f64 * PERIOD_MS,
                    &cache,
                );
                v.push(t.elapsed().as_secs_f64() * 1000.0);
                tick += 1;
            }
            v
        };
        let max = |v: &[f64]| v.iter().cloned().fold(0.0, f64::max);
        let pct = |v: &[f64], q: f64| {
            let mut s = v.to_vec();
            s.sort_by(|a, b| a.total_cmp(b));
            s[((s.len() - 1) as f64 * q).round() as usize]
        };
        let first = |v: &[f64]| {
            v.iter()
                .take(8)
                .map(|x| format!("{x:.0}"))
                .collect::<Vec<_>>()
                .join(" ")
        };
        println!(
            "== {name}: « {} » under « {} », {nr} renderers",
            under.name, ticker.name
        );
        let line = |what: &str, v: &[f64]| {
            println!(
                "  {what:<34} worst {:>6.1} ms  p50 {:>5.1}  p99 {:>5.1}  first: {}  slips {}",
                max(v),
                pct(v, 0.5),
                pct(v, 0.99),
                first(v),
                slips(v, nr)
            );
        };
        let _ = st.apply(&p, Command::take(&ticker.zone, &ticker.id));
        line("ticker taken (cold)", &run(&mut st, 150));
        line("ticker alone", &run(&mut st, 250));
        let _ = st.apply(&p, Command::take(&under.zone, &under.id));
        line("graphic taken under it", &run(&mut st, 100));
        if let Some(field) = under.fields.first() {
            let data = [(field.key.clone(), "Mise à jour".to_string())].into();
            let _ = st.apply(
                &p,
                Command::Update {
                    zone: Some(under.zone.clone()),
                    layer: None,
                    data,
                    fade: false,
                },
            );
            line("one of its fields changed", &run(&mut st, 50));
        }
        let _ = st.apply(
            &p,
            Command::TakeOut {
                zone: Some(under.zone.clone()),
                layer: None,
            },
        );
        line("graphic taken out", &run(&mut st, 100));
        let _ = st.apply(
            &p,
            Command::Clear {
                zone: Some(under.zone.clone()),
                layer: None,
            },
        );
        let _ = run(&mut st, 300);
        let _ = st.apply(&p, Command::take(&under.zone, &under.id));
        line("taken again after 6 s", &run(&mut st, 100));
        // Another graphic, prepared by the operator: drawn ahead of its take
        // by another renderer (the server's `warm`), then taken.
        let _ = st.apply(
            &p,
            Command::Clear {
                zone: Some(under.zone.clone()),
                layer: None,
            },
        );
        let _ = run(&mut st, 50);
        let other = under
            .fields
            .first()
            .map(|f| (f.key.clone(), "Préparé d'avance".to_string()));
        let take = Command::Take {
            off: Default::default(),
            zone: Some(under.zone.clone()),
            layer: None,
            template_id: under.id.clone(),
            data: Some(other.into_iter().collect()),
            rundown_id: None,
        };
        let mut warm = renderer();
        let mut alone = ChannelState::default();
        let _ = alone.apply(&p, take.clone());
        let t = Instant::now();
        for _ in 0..250 {
            alone.tick(1.0);
            let _ = warm.render_channel_at(&p, &alone, out, "Europe/Paris", 0.0);
            if !alone
                .layers
                .values()
                .any(|it| it.phase == cg_core::playout::Phase::Playing)
            {
                break;
            }
        }
        let ahead = t.elapsed().as_secs_f64() * 1000.0;
        let _ = st.apply(&p, take);
        line("prepared, then taken", &run(&mut st, 100));
        println!(
            "  (drawn ahead in {ahead:.0} ms, off the render threads; sprites kept: {} MB)",
            sprites.bytes() >> 20
        );
    }
}
