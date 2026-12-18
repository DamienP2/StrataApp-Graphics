//! The pictures kept between frames (scaled pictures, faded zones, the
//! picture of the graphics over what moves) give the frames drawn
//! without them: a frame only depends on what is on air, never on what was
//! drawn before.

use std::sync::Arc;

use cg_core::{sample, ChannelState, Command, Project};
use cg_render::{FrameCache, OutputFormat, Renderer};

const OUT: OutputFormat = OutputFormat {
    width: 640,
    height: 360,
};

/// The assets folder, written once: the tests run together, and a renderer
/// reading the picture while another test writes it again would get a
/// broken file.
fn assets() -> std::path::PathBuf {
    static DIR: std::sync::OnceLock<std::path::PathBuf> = std::sync::OnceLock::new();
    DIR.get_or_init(|| {
        let dir = std::env::temp_dir().join(format!("cg-render-caches-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        // A small picture shown large (scaled once, then kept).
        let mut img = image::RgbaImage::new(16, 10);
        for (x, y, p) in img.enumerate_pixels_mut() {
            *p = image::Rgba([
                (x * 15) as u8,
                (y * 25) as u8,
                200,
                if x == 0 { 120 } else { 255 },
            ]);
        }
        img.save(dir.join("small.png")).unwrap();
        dir
    })
    .clone()
}

fn take(st: &mut ChannelState, p: &Project, template: &str, layer: u32) {
    take_in(st, p, template, Some(layer), None);
}

/// Takes `template` on `layer`, or in zone `zone`.
fn take_in(
    st: &mut ChannelState,
    p: &Project,
    template: &str,
    layer: Option<u32>,
    zone: Option<&str>,
) {
    let credits: String = (0..30).map(|i| format!("Role {i}\nName {i}\n\n")).collect();
    st.apply(
        p,
        Command::Take {
            off: Default::default(),
            zone: zone.map(str::to_string),
            layer,
            template_id: template.into(),
            data: Some([("credits".to_string(), credits)].into()),
            rundown_id: None,
        },
    )
    .unwrap();
}

/// Renders `frames` with a renderer drawing everything whole and, taking
/// turns, two sharing a frame cache; all the same, byte for byte; and the
/// same as a renderer that draws only that frame. The cache.
fn same_everywhere(p: &Arc<Project>, frames: &[(ChannelState, f64)]) -> FrameCache {
    let dir = assets();
    let mut plain = Renderer::new(&dir);
    plain.set_cache(false);
    let (mut a, mut b) = (Renderer::new(&dir), Renderer::new(&dir));
    let cache = FrameCache::new();
    for (i, (st, ms)) in frames.iter().enumerate() {
        let want = plain.render_channel_at(p, st, OUT, "UTC", *ms);
        let r = if i % 2 == 0 { &mut a } else { &mut b };
        let got = r.render_channel_cached(p, st, OUT, "UTC", *ms, &cache);
        assert!(got.data == want.data, "frame {i} differs with the cache");
        if i % 5 == 4 {
            let fresh = Renderer::new(&dir).render_channel_at(p, st, OUT, "UTC", *ms);
            assert!(
                fresh.data == want.data,
                "frame {i} depends on the frames before"
            );
        }
    }
    cache
}

/// A static bug and clock over a ticker that moves: their picture is kept
/// and laid over the ticker each frame; changed, it is drawn again.
#[test]
fn graphics_over_what_moves_are_kept() {
    let p = Arc::new(sample::demo_project());
    let mut st = ChannelState::default();
    take(&mut st, &p, "ticker", 5);
    take(&mut st, &p, "score-bug", 20);
    for _ in 0..120 {
        st.tick(1.0);
    }
    let mut frames = Vec::new();
    let mut ms = 1_800_000_000_000.0;
    for i in 0..16 {
        if i == 8 {
            // The bug changes: drawn again (the same frames as drawn whole).
            st.apply(
                &p,
                Command::Update {
                    zone: None,
                    layer: Some(20),
                    data: [("home".to_string(), "XYZ".to_string())].into(),
                    fade: false,
                },
            )
            .unwrap();
        }
        frames.push((st.clone(), ms));
        st.tick(1.0);
        ms += 20.0;
    }
    let cache = same_everywhere(&p, &frames);
    assert!(cache.tops() >= 10, "{}", cache.tops());
}

/// Credits rolling (a list going up in its box): the same frames however
/// they are drawn, and they move.
#[test]
fn a_roll_is_the_same_kept_or_not() {
    let p = Arc::new(sample::demo_project());
    let mut st = ChannelState::default();
    take_in(&mut st, &p, "credits", None, Some("full-screen"));
    let mut frames = Vec::new();
    let mut ms = 1_800_000_000_000.0;
    for _ in 0..40 {
        frames.push((st.clone(), ms));
        for _ in 0..3 {
            st.tick(1.0);
        }
        ms += 60.0;
    }
    same_everywhere(&p, &frames);
    let dir = assets();
    let mut r = Renderer::new(&dir);
    let f1 = r.render_channel_at(&p, &frames[20].0, OUT, "UTC", frames[20].1);
    let f2 = r.render_channel_at(&p, &frames[21].0, OUT, "UTC", frames[21].1);
    assert!(f1.data != f2.data, "the roll moves");
}

/// Brightness along `axis` (x: columns, else rows) over the band `band`
/// across it, from `from` on.
fn profile(f: &cg_render::Frame, x_axis: bool, band: std::ops::Range<u32>, from: u32) -> Vec<f64> {
    let len = if x_axis { f.width } else { f.height };
    (from..len)
        .map(|i| {
            band.clone()
                .map(|j| {
                    let (x, y) = if x_axis { (i, j) } else { (j, i) };
                    let o = ((y * f.width + x) * 4) as usize;
                    f.data[o..o + 3].iter().map(|&c| f64::from(c)).sum::<f64>()
                })
                .sum()
        })
        .collect()
}

/// How far `b` is moved against `a`, px (to a fortieth).
fn shift(a: &[f64], b: &[f64]) -> f64 {
    let at = |v: &[f64], x: f64| {
        let i = x.floor();
        let (k, f) = (i as isize, x - i);
        let get = |k: isize| v.get(k.max(0) as usize).copied().unwrap_or(0.0);
        get(k) * (1.0 - f) + get(k + 1) * f
    };
    let e: Vec<(f64, f64)> = (-40..=40)
        .map(|k| f64::from(k) / 40.0)
        .map(|s| {
            (
                s,
                (2..a.len() - 2)
                    .map(|x| (a[x] - at(b, x as f64 + s)).powi(2))
                    .sum(),
            )
        })
        .collect();
    let best = e
        .iter()
        .copied()
        .min_by(|p, q| p.1.total_cmp(&q.1))
        .unwrap_or((0.0, 0.0));
    // Nothing to tell where it is (next to nothing in the band): not moved.
    let (at0, far) = (e[40].1, (e[0].1 + e[80].1) / 2.0);
    if at0 - best.1 <= 0.02 * (far - best.1) {
        return 0.0;
    }
    best.0
}

/// The pixels of two frames that differ by more than 2 (a channel).
fn differ(a: &cg_render::Frame, b: &cg_render::Frame) -> usize {
    let (a, b) = (a.data.as_chunks::<4>().0, b.data.as_chunks::<4>().0);
    a.iter()
        .zip(b)
        .filter(|(x, y)| x.iter().zip(y.iter()).any(|(p, q)| p.abs_diff(*q) > 2))
        .count()
}

/// Each frame (shift, pixels that differ, moved), and the sprites (made, laid).
type Seen = (Vec<(f64, usize, bool)>, (u64, u64));

/// Rows going by in `template` drawn with sprites and straight, frame by
/// frame: where they are (shift, px), how different the frames are, and
/// whether they moved since the frame before; the sprites made and laid.
fn rows_kept_and_straight(
    p: &Arc<Project>,
    st: &mut ChannelState,
    frames: usize,
    x_axis: bool,
    band: std::ops::Range<u32>,
    from: u32,
) -> Seen {
    let dir = assets();
    let (mut kept, mut straight) = (Renderer::new(&dir), Renderer::new(&dir));
    straight.set_sprites(false);
    let mut out = Vec::new();
    let mut before: Option<cg_render::Frame> = None;
    let mut ms = 1_800_000_000_000.0;
    for _ in 0..frames {
        let a = kept.render_channel_at(p, st, OUT, "UTC", ms);
        let b = straight.render_channel_at(p, st, OUT, "UTC", ms);
        let s = shift(
            &profile(&b, x_axis, band.clone(), from),
            &profile(&a, x_axis, band.clone(), from),
        );
        let moved = before.as_ref().is_some_and(|f| f.data != b.data);
        out.push((s, differ(&a, &b), moved));
        before = Some(b);
        st.tick(1.0);
        ms += 20.0;
    }
    (out, kept.sprite_counts())
}

/// A crawl: each row drawn once, then carried along, laid at the fraction
/// of its place: where it is drawn straight, to a quarter pixel. The same
/// frames kept or not.
#[test]
fn a_crawl_is_drawn_once_and_carried_along() {
    let p = Arc::new(sample::demo_project());
    let mut st = ChannelState::default();
    take(&mut st, &p, "ticker", 5);
    for _ in 0..60 {
        st.tick(1.0);
    }
    let mut frames = Vec::new();
    let mut s2 = st.clone();
    for i in 0..12 {
        frames.push((s2.clone(), 1_800_000_000_000.0 + f64::from(i) * 20.0));
        s2.tick(1.0);
    }
    same_everywhere(&p, &frames);
    let (got, (made, laid)) = rows_kept_and_straight(&p, &mut st, 40, true, 322..350, 90);
    assert!(got.iter().skip(1).all(|g| g.2), "the crawl moves");
    for (i, (s, _, _)) in got.iter().enumerate() {
        assert!(s.abs() <= 0.25, "frame {i}: {s} px off");
    }
    // The rows (and the still layers) drawn once, not on each frame.
    assert!(made <= 24 && laid >= 40 * 8, "{made} made, {laid} laid");
}

/// Pages (one box of rows at a time) and a single pass: at rest, the
/// frames drawn straight (sharp); sliding, to a quarter pixel.
#[test]
fn pages_and_a_single_pass_rest_sharp() {
    let mut p = sample::demo_project();
    let t = p.templates.iter_mut().find(|t| t.id == "credits").unwrap();
    let roll = t.layers.iter_mut().find(|l| l.id == "cr-roll").unwrap();
    let r = roll.roll.as_mut().unwrap();
    r.mode = cg_core::RollMode::One;
    r.pause = 0.5;
    let t = p.templates.iter_mut().find(|t| t.id == "ticker").unwrap();
    let crawl = t.layers.iter_mut().find(|l| l.id == "tk-crawl").unwrap();
    let r = crawl.roll.as_mut().unwrap();
    r.by = cg_core::RollBy::Duration;
    r.duration = 2.0;
    let p = Arc::new(p);

    let mut st = ChannelState::default();
    take_in(&mut st, &p, "credits", None, Some("full-screen"));
    for _ in 0..60 {
        st.tick(1.0);
    }
    // Two pages: 0.5 s at rest, 0.6 s sliding.
    let (got, _) = rows_kept_and_straight(&p, &mut st, 110, false, 160..480, 4);
    let (still, moving): (Vec<_>, Vec<_>) = got.iter().skip(1).partition(|g| !g.2);
    assert!(
        still.len() >= 30 && moving.len() >= 30,
        "{} still, {} moving",
        still.len(),
        moving.len()
    );
    for (s, _, _) in &got {
        assert!(s.abs() <= 0.25, "{s} px off");
    }
    for (_, d, _) in still {
        assert!(d == 0, "at rest: {d} pixels off");
    }

    let mut st = ChannelState::default();
    take(&mut st, &p, "ticker", 5);
    for _ in 0..25 {
        st.tick(1.0);
    }
    // Once by (2 s), then at rest (a few pixels at the edge of its clip).
    let (got, _) = rows_kept_and_straight(&p, &mut st, 110, true, 322..350, 90);
    let moving = got.iter().filter(|g| g.2).count();
    assert!((50..=80).contains(&moving), "{moving} frames moving");
    for (i, (s, d, moved)) in got.iter().enumerate() {
        if *moved {
            assert!(s.abs() <= 0.25, "frame {i}: {s} px off");
        }
        if i > 90 {
            assert!(!moved && *d <= 8, "frame {i} at rest: {d} pixels off");
        }
    }
}

/// A small picture shown large in a rounded frame, sliding in then at
/// rest: scaled once at rest, the same pixels as scaled each frame.
#[test]
fn a_scaled_picture_is_the_same_kept() {
    let t: cg_core::Template = serde_json::from_value(serde_json::json!({
        "id": "pic", "name": "Picture", "duration": 40.0, "zone": "", "fields": [],
        "markers": [],
        "layers": [{
            "id": "img", "name": "Image", "type": "image", "src": "/assets/small.png",
            "fit": "cover", "mask": "rounded", "radius": 28.0,
            "props": {"x": 100.0, "y": 60.0, "width": 800.0, "height": 560.0},
            "tracks": {"x": [{"frame": 0.0, "value": -300.0}, {"frame": 10.0, "value": 100.5}]}
        }]
    }))
    .unwrap();
    let mut p = sample::demo_project();
    p.templates.push(t);
    let p = Arc::new(p);
    let mut st = ChannelState::default();
    take_in(&mut st, &p, "pic", None, Some("full-screen"));
    let mut frames = Vec::new();
    let mut ms = 1_800_000_000_000.0;
    for _ in 0..24 {
        frames.push((st.clone(), ms));
        st.tick(1.0);
        ms += 20.0;
    }
    same_everywhere(&p, &frames);
    // Something is drawn.
    let dir = assets();
    let f = Renderer::new(&dir).render_channel_at(&p, &frames[23].0, OUT, "UTC", frames[23].1);
    assert!(f.data.chunks(4).filter(|px| px[3] == 255).count() > 10_000);
}

/// A template's camera: fixed to the set from its pose (`tracking`), behind
/// the people (`mask`).
fn tracked(t: &mut cg_core::Template, camera: &str, tracking: bool, mask: bool) {
    t.track = cg_core::tracking::TemplateTrack {
        camera: Some(camera.into()),
        tracking,
        mask,
        ..Default::default()
    };
}

/// A template fixed to the set follows the camera from its pose: drawn
/// where the camera sees it, kept or not, and on the other side when it
/// pans; its tracking cut by the operator: where it was designed.
#[test]
fn a_tracked_template_follows_the_camera() {
    let mut t: cg_core::Template = serde_json::from_value(serde_json::json!({
        "id": "tag", "name": "Tag", "duration": 10.0, "zone": "", "fields": [],
        "markers": [],
        "layers": [{
            "id": "box", "name": "Box", "type": "rect",
            "props": {"x": 900.0, "y": 500.0, "width": 120.0, "height": 80.0, "fill": [0.9, 0.3, 0.2, 1.0]}
        }]
    }))
    .unwrap();
    tracked(&mut t, "fr7", true, false);
    // Placed 300 px to the right, seen by the camera at rest.
    t.track.pose = cg_core::tracking::Pose {
        x: 300.0,
        y: 0.0,
        s: 1.0,
        anchor: Some(
            serde_json::from_value(
                serde_json::json!({"pan": 0.0, "tilt": 0.0, "focal": 35.0, "sensor": 35.6}),
            )
            .unwrap(),
        ),
        at: Some((1260.0, 540.0)),
    };
    let mut p = sample::demo_project();
    p.templates.push(t);
    let p = Arc::new(p);
    let mut st = ChannelState::default();
    take_in(&mut st, &p, "tag", None, Some("full-screen"));
    for _ in 0..12 {
        st.tick(1.0);
    }
    let mut frames = Vec::new();
    let mut ms = 1_800_000_000_000.0;
    for i in 0..12 {
        let mut s = st.clone();
        let cam = cg_core::tracking::CameraSample {
            pan: i as f64 * 0.5,
            focal: 35.0,
            sensor: 35.6,
            ..Default::default()
        };
        s.cameras.insert("fr7".into(), cam);
        frames.push((s, ms));
        ms += 20.0;
    }
    same_everywhere(&p, &frames);
    // Where the red box is: its middle, in output pixels.
    let middle = |st: &ChannelState| {
        let f = Renderer::new(assets()).render_channel_at(&p, st, OUT, "UTC", ms);
        let xs: Vec<usize> = f
            .data
            .chunks(4)
            .enumerate()
            .filter(|(_, px)| px[0] > 180 && px[1] < 120 && px[3] == 255)
            .map(|(i, _)| i % OUT.width as usize)
            .collect();
        assert!(!xs.is_empty(), "the box is drawn");
        xs.iter().sum::<usize>() as f64 / xs.len() as f64
    };
    let still = middle(&frames[0].0);
    // At its pose (1/3 scale).
    assert!((still - 1260.0 / 3.0).abs() < 2.0, "{still}");
    let panned = middle(&frames[10].0);
    // Pan 5° to the left: the scene, and the box, go right (1/3 scale).
    let f = 35.0 / 35.6 * 1920.0;
    let want = f * (5f64.to_radians() + (300f64 / f).atan()).tan() / 3.0 - 300.0 / 3.0;
    assert!(
        (panned - still - want).abs() < 2.0,
        "{} vs {want}",
        panned - still
    );
    // Its tracking cut: where it was designed, whatever the camera.
    let mut off = frames[10].0.clone();
    off.layers
        .values_mut()
        .for_each(|it| it.off.no_tracking = true);
    assert!((middle(&off) - 960.0 / 3.0).abs() < 2.0);
}

/// A template behind the people is cut where the camera sees one: the
/// same kept or not, whole again once they are gone, or when nobody can be
/// found; its mask cut by the operator: never cut.
#[test]
fn a_masked_template_is_cut_where_the_people_are() {
    let mut t: cg_core::Template = serde_json::from_value(serde_json::json!({
        "id": "wall", "name": "Wall", "duration": 10.0, "zone": "", "fields": [],
        "markers": [],
        "layers": [{
            "id": "panel", "name": "Panel", "type": "rect",
            "props": {"x": 0.0, "y": 0.0, "width": 1920.0, "height": 1080.0, "fill": [0.2, 0.4, 0.9, 1.0]}
        }]
    }))
    .unwrap();
    tracked(&mut t, "fr7", false, true);
    let mut p = sample::demo_project();
    p.templates.push(t);
    let p = Arc::new(p);
    let mut st = ChannelState::default();
    take_in(&mut st, &p, "wall", None, Some("full-screen"));
    for _ in 0..12 {
        st.tick(1.0);
    }
    // A person on the right half of the picture.
    let (w, h) = (32u32, 18u32);
    let data: Vec<u8> = (0..w * h)
        .map(|i| if i % w >= w / 2 { 255 } else { 0 })
        .collect();
    let mut frames = Vec::new();
    let mut ms = 1_800_000_000_000.0;
    for i in 0..8 {
        let mut s = st.clone();
        if i < 6 {
            s.people.insert(
                "fr7".into(),
                Arc::new(cg_core::tracking::People {
                    width: w,
                    height: h,
                    data: if i == 4 {
                        vec![0; (w * h) as usize]
                    } else {
                        data.clone()
                    },
                }),
            );
        }
        frames.push((s, ms));
        ms += 20.0;
    }
    same_everywhere(&p, &frames);
    let alpha = |st: &ChannelState, x: u32| {
        let f = Renderer::new(assets()).render_channel_at(&p, st, OUT, "UTC", ms);
        f.data[((OUT.height / 2 * OUT.width + x) * 4 + 3) as usize]
    };
    assert_eq!(alpha(&frames[0].0, 40), 255, "drawn where nobody is");
    assert_eq!(alpha(&frames[0].0, OUT.width - 40), 0, "cut on the person");
    assert_eq!(alpha(&frames[4].0, OUT.width - 40), 255, "nobody: whole");
    assert_eq!(
        alpha(&frames[7].0, OUT.width - 40),
        255,
        "nobody found: whole, in front"
    );
    let mut off = frames[0].0.clone();
    off.layers.values_mut().for_each(|it| it.off.no_mask = true);
    assert_eq!(alpha(&off, OUT.width - 40), 255, "mask cut: in front");
}

/// A roll set to whole pixels a frame (`Roll::snap`), on a channel: its
/// rows move by the same whole number of pixels each frame, and every
/// frame is the one before moved by that much, pixel for pixel (as sharp
/// on every frame). As typed (2.4 px a frame), no two frames are.
#[test]
fn a_snapped_roll_moves_by_whole_pixels() {
    const FULL: OutputFormat = OutputFormat {
        width: 1920,
        height: 1080,
    };
    let frames = |snap: bool| -> Vec<cg_render::Frame> {
        let mut p = sample::demo_project();
        let fps = p.frame_rate.as_f64();
        let t = p.templates.iter_mut().find(|t| t.id == "ticker").unwrap();
        let roll = t.layers.iter_mut().find_map(|l| l.roll.as_mut()).unwrap();
        // 2.4 px a frame at 50 frames a second.
        roll.speed = 2.4 * fps;
        roll.snap = snap;
        let p = Arc::new(p);
        let mut st = ChannelState::default();
        take(&mut st, &p, "ticker", 5);
        // Its rows well into the box.
        for _ in 0..700 {
            st.tick(1.0);
        }
        let mut r = Renderer::new(assets());
        r.set_rate(fps, false);
        (0..8)
            .map(|i| {
                st.tick(1.0);
                r.render_channel_at(
                    &p,
                    &st,
                    FULL,
                    "UTC",
                    1_800_000_000_000.0 + f64::from(i) * 20.0,
                )
            })
            .collect()
    };
    // The ticker's band, away from its ends: `b` is `a` moved left by `k` px.
    let moved_by = |a: &cg_render::Frame, b: &cg_render::Frame, k: usize| {
        (966..1050usize).all(|y| {
            let row = |f: &cg_render::Frame, x0: usize| {
                f.data[(y * 1920 + x0) * 4..(y * 1920 + x0 + 600) * 4].to_vec()
            };
            row(a, 700 + k) == row(b, 700)
        })
    };
    let snapped = frames(true);
    assert!(
        snapped.windows(2).all(|w| w[0].data != w[1].data),
        "it moves"
    );
    for (i, w) in snapped.windows(2).enumerate() {
        assert!(
            !moved_by(&w[0], &w[1], 0),
            "frame {i}: rows are in the band, and move"
        );
        assert!(
            moved_by(&w[0], &w[1], 2),
            "frame {i}: not the frame before moved by 2 px"
        );
    }
    let typed = frames(false);
    assert!(typed
        .windows(2)
        .all(|w| (0..6).all(|k| !moved_by(&w[0], &w[1], k))));
}
