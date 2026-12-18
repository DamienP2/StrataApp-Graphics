//! The AI's models (`crate::people_ai`) on one picture: the people found
//! (YOLOX, the person class only), followed from picture to picture (their
//! boxes matched by how much they overlap, each with its number), then cut
//! out: MODNet on the whole picture, or on a crop around each person when
//! they are small in it; SAM 2.1 tiny given their boxes. Only what is in a
//! person's box is kept (the objects MODNet takes for people are dropped).
//!
//! Apache-2.0, all three: MODNet (ZHKKKe), YOLOX (Megvii), SAM 2.1 (Meta).

use std::collections::VecDeque;
use std::path::{Path, PathBuf};

use tiny_skia::Pixmap;

use crate::people_ai::Choice;
use crate::people_net::{ai_session, Place};

/// YOLOX's picture.
const DET: usize = 640;
/// A person at least this sure.
const MIN_SCORE: f32 = 0.35;
/// Two boxes of one person overlap more than this.
const NMS_IOU: f32 = 0.5;
/// MODNet on the whole picture: its longer side, the largest first (sides
/// multiples of 32, the picture's shape); smaller while it is slower than the camera.
pub const SIZES: [usize; 3] = [960, 768, 512];
/// MODNet on a crop around a small person.
pub const CROP: (usize, usize) = (320, 384);
/// People smaller than this part of the picture's height are cut out on crops.
const SMALL: f32 = 0.45;
/// At most this many crops (more people: the whole picture).
const MAX_CROPS: usize = 8;
/// The mask's width (its height as the picture's).
const OUT_W: usize = 960;
/// SAM's picture.
const SAM: usize = 1024;

/// MODNet's size for a `pw` × `ph` picture, its longer side `long`.
pub fn full_size(long: usize, pw: f32, ph: f32) -> (usize, usize) {
    let other = |a: f32, b: f32| (((long as f32 * a / b) / 32.0).round() as usize).max(1) * 32;
    if pw >= ph {
        (long, other(ph, pw))
    } else {
        (other(pw, ph), long)
    }
}

/// A box, points of the picture.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rect {
    pub x0: f32,
    pub y0: f32,
    pub x1: f32,
    pub y1: f32,
}

impl Rect {
    pub fn w(&self) -> f32 {
        self.x1 - self.x0
    }
    pub fn h(&self) -> f32 {
        self.y1 - self.y0
    }
    pub fn iou(&self, o: &Rect) -> f32 {
        let iw = (self.x1.min(o.x1) - self.x0.max(o.x0)).max(0.0);
        let ih = (self.y1.min(o.y1) - self.y0.max(o.y0)).max(0.0);
        let i = iw * ih;
        let u = self.w() * self.h() + o.w() * o.h() - i;
        if u <= 0.0 {
            0.0
        } else {
            i / u
        }
    }
}

/// A person found.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Det {
    pub rect: Rect,
    pub score: f32,
}

/// The people of YOLOX's answer (8400 × 85: box, objectness, 80 classes;
/// the boxes not decoded), points of the picture it was made from (`r`:
/// its scale into the 640 × 640 picture).
pub fn yolox_people(out: &[f32], r: f32) -> Vec<Det> {
    let mut found = Vec::new();
    let mut i = 0;
    for stride in [8usize, 16, 32] {
        let n = DET / stride;
        for gy in 0..n {
            for gx in 0..n {
                let p = &out[i * 85..(i + 1) * 85];
                i += 1;
                // The person class (0).
                let score = p[4] * p[5];
                if score < MIN_SCORE {
                    continue;
                }
                let s = stride as f32;
                let (cx, cy) = ((p[0] + gx as f32) * s, (p[1] + gy as f32) * s);
                let (w, h) = (p[2].exp() * s, p[3].exp() * s);
                found.push(Det {
                    rect: Rect {
                        x0: (cx - w / 2.0) / r,
                        y0: (cy - h / 2.0) / r,
                        x1: (cx + w / 2.0) / r,
                        y1: (cy + h / 2.0) / r,
                    },
                    score,
                });
            }
        }
    }
    nms(found)
}

/// The surest of the boxes that overlap.
pub fn nms(mut d: Vec<Det>) -> Vec<Det> {
    d.sort_by(|a, b| b.score.total_cmp(&a.score));
    let mut keep: Vec<Det> = Vec::new();
    for x in d {
        if keep.iter().all(|k| k.rect.iou(&x.rect) < NMS_IOU) {
            keep.push(x);
        }
    }
    keep
}

/// A person followed.
#[derive(Debug, Clone)]
pub struct Track {
    pub id: u32,
    pub rect: Rect,
    /// How its edges move, points a second.
    vel: [f32; 4],
    /// When it was last found, s.
    seen: f64,
}

/// The people followed from picture to picture.
#[derive(Debug, Default)]
pub struct Tracker {
    pub tracks: Vec<Track>,
    next: u32,
}

/// Not found again for this long: gone.
const GONE: f64 = 0.7;
/// Matched to its box when they overlap this much.
const MATCH_IOU: f32 = 0.25;

impl Tracker {
    /// Where each person is at `t` (as they moved, 0.15 s ahead at most).
    pub fn at(&self, t: f64) -> Vec<(u32, Rect)> {
        self.tracks
            .iter()
            .map(|k| {
                let dt = (t - k.seen).clamp(0.0, 0.15) as f32;
                let r = k.rect;
                (
                    k.id,
                    Rect {
                        x0: r.x0 + k.vel[0] * dt,
                        y0: r.y0 + k.vel[1] * dt,
                        x1: r.x1 + k.vel[2] * dt,
                        y1: r.y1 + k.vel[3] * dt,
                    },
                )
            })
            .collect()
    }

    /// The people found at `t`: each matched with who overlaps it most
    /// (the surest first), the others new; those not found for `GONE` gone.
    pub fn update(&mut self, found: &[Det], t: f64) {
        let now = self.at(t);
        let mut taken = vec![false; self.tracks.len()];
        let mut order: Vec<&Det> = found.iter().collect();
        order.sort_by(|a, b| b.score.total_cmp(&a.score));
        for d in order {
            let best = now
                .iter()
                .enumerate()
                .filter(|(i, _)| !taken[*i])
                .map(|(i, (_, r))| (i, r.iou(&d.rect)))
                .filter(|(_, o)| *o >= MATCH_IOU)
                .max_by(|a, b| a.1.total_cmp(&b.1));
            match best {
                Some((i, _)) => {
                    taken[i] = true;
                    let k = &mut self.tracks[i];
                    let dt = (t - k.seen) as f32;
                    if dt > 1e-3 {
                        let (a, b) = (k.rect, d.rect);
                        let v = [
                            (b.x0 - a.x0) / dt,
                            (b.y0 - a.y0) / dt,
                            (b.x1 - a.x1) / dt,
                            (b.y1 - a.y1) / dt,
                        ];
                        for (o, n) in k.vel.iter_mut().zip(v) {
                            *o = *o * 0.5 + n * 0.5;
                        }
                    }
                    k.rect = d.rect;
                    k.seen = t;
                }
                None => {
                    self.next += 1;
                    self.tracks.push(Track {
                        id: self.next,
                        rect: d.rect,
                        vel: [0.0; 4],
                        seen: t,
                    });
                    taken.push(true);
                }
            }
        }
        self.tracks.retain(|k| t - k.seen < GONE);
    }
}

/// The box `r` grown around the person (arms, hair) and made of `aspect`
/// (width / height), inside the picture when it fits.
pub fn crop_of(r: &Rect, pw: f32, ph: f32, aspect: f32) -> Rect {
    let (cx, cy) = ((r.x0 + r.x1) / 2.0, (r.y0 + r.y1) / 2.0);
    let (mut w, mut h) = (r.w() * 1.4, r.h() * 1.2);
    if w / h < aspect {
        w = h * aspect;
    } else {
        h = w / aspect;
    }
    let place = |c: f32, len: f32, max: f32| {
        if len >= max {
            ((max - len) / 2.0, (max + len) / 2.0)
        } else {
            let a = (c - len / 2.0).clamp(0.0, max - len);
            (a, a + len)
        }
    };
    let (x0, x1) = place(cx, w, pw);
    let (y0, y1) = place(cy, h, ph);
    Rect { x0, y0, x1, y1 }
}

/// Where people may be, `w` × `h` (1 in their boxes grown a little, down
/// to 0 a little further): what is elsewhere is not a person.
pub fn gate(people: &[Rect], pw: f32, ph: f32, w: usize, h: usize) -> Vec<f32> {
    let mut g = vec![0f32; w * h];
    let (sx, sy) = (w as f32 / pw, h as f32 / ph);
    let soft = 0.02 * w as f32;
    for r in people {
        let (gx, gy) = (r.w() * 0.12, r.h() * 0.06);
        let (x0, x1) = ((r.x0 - gx) * sx, (r.x1 + gx) * sx);
        // Arms raised: more above.
        let (y0, y1) = ((r.y0 - 2.0 * gy) * sy, (r.y1 + gy) * sy);
        let ys = (
            (y0 - soft).floor().max(0.0) as usize,
            ((y1 + soft).ceil().max(0.0) as usize).min(h),
        );
        let xs = (
            (x0 - soft).floor().max(0.0) as usize,
            ((x1 + soft).ceil().max(0.0) as usize).min(w),
        );
        for y in ys.0..ys.1 {
            let fy = y as f32 + 0.5;
            let ky = (1.0 - (y0 - fy).max(fy - y1).max(0.0) / soft).clamp(0.0, 1.0);
            for x in xs.0..xs.1 {
                let fx = x as f32 + 0.5;
                let kx = (1.0 - (x0 - fx).max(fx - x1).max(0.0) / soft).clamp(0.0, 1.0);
                let v = &mut g[y * w + x];
                *v = v.max(kx * ky);
            }
        }
    }
    g
}

/// The part `r` of the picture (points), `w` × `h`, colour by colour, each
/// point `f` of its RGB from 0 to 1; outside the picture, `pad`.
pub fn planar_of(
    pic: &Pixmap,
    r: &Rect,
    w: usize,
    h: usize,
    pad: [f32; 3],
    f: impl Fn([f32; 3]) -> [f32; 3],
) -> Vec<f32> {
    let (pw, ph) = (pic.width() as usize, pic.height() as usize);
    let data = pic.data();
    let n = w * h;
    let mut out = vec![0f32; 3 * n];
    let (kx, ky) = (r.w() / w as f32, r.h() / h as f32);
    let px = |x: usize, y: usize, c: usize| data[(y * pw + x) * 4 + c] as f32;
    for y in 0..h {
        let sy = r.y0 + (y as f32 + 0.5) * ky - 0.5;
        for x in 0..w {
            let sx = r.x0 + (x as f32 + 0.5) * kx - 0.5;
            let i = y * w + x;
            let rgb = if sx < -0.5 || sy < -0.5 || sx > pw as f32 - 0.5 || sy > ph as f32 - 0.5 {
                pad
            } else {
                let (cx, cy) = (
                    sx.clamp(0.0, (pw - 1) as f32),
                    sy.clamp(0.0, (ph - 1) as f32),
                );
                let (x0, y0) = (cx as usize, cy as usize);
                let (x1, y1) = ((x0 + 1).min(pw - 1), (y0 + 1).min(ph - 1));
                let (fx, fy) = (cx - x0 as f32, cy - y0 as f32);
                let c = |c| {
                    let top = px(x0, y0, c) + (px(x1, y0, c) - px(x0, y0, c)) * fx;
                    let bottom = px(x0, y1, c) + (px(x1, y1, c) - px(x0, y1, c)) * fx;
                    (top + (bottom - top) * fy) / 255.0
                };
                f([c(0), c(1), c(2)])
            };
            out[i] = rgb[0];
            out[n + i] = rgb[1];
            out[2 * n + i] = rgb[2];
        }
    }
    out
}

/// Values of `src` (`sw` × `sh`, covering `r` of a picture) laid on a
/// `w` × `h` mask of a `pw` × `ph` picture (the largest where they overlap).
fn paste(
    dst: &mut [f32],
    (w, h): (usize, usize),
    (pw, ph): (f32, f32),
    (src, sw, sh): (&[f32], usize, usize),
    r: &Rect,
) {
    let (sx, sy) = (w as f32 / pw, h as f32 / ph);
    let (x0, x1) = (
        (r.x0 * sx).floor().max(0.0) as usize,
        ((r.x1 * sx).ceil().max(0.0) as usize).min(w),
    );
    let (y0, y1) = (
        (r.y0 * sy).floor().max(0.0) as usize,
        ((r.y1 * sy).ceil().max(0.0) as usize).min(h),
    );
    for y in y0..y1 {
        let v = ((y as f32 + 0.5) / sy - r.y0) / r.h() * sh as f32 - 0.5;
        if v < -0.5 || v > sh as f32 - 0.5 {
            continue;
        }
        let v = v.clamp(0.0, (sh - 1) as f32);
        let (v0, fv) = (v as usize, v.fract());
        let v1 = (v0 + 1).min(sh - 1);
        for x in x0..x1 {
            let u = ((x as f32 + 0.5) / sx - r.x0) / r.w() * sw as f32 - 0.5;
            if u < -0.5 || u > sw as f32 - 0.5 {
                continue;
            }
            let u = u.clamp(0.0, (sw - 1) as f32);
            let (u0, fu) = (u as usize, u.fract());
            let u1 = (u0 + 1).min(sw - 1);
            let top = src[v0 * sw + u0] + (src[v0 * sw + u1] - src[v0 * sw + u0]) * fu;
            let bottom = src[v1 * sw + u0] + (src[v1 * sw + u1] - src[v1 * sw + u0]) * fu;
            let d = &mut dst[y * w + x];
            *d = d.max(top + (bottom - top) * fv);
        }
    }
}

fn run1(s: &mut ort::session::Session, x: Vec<f32>, shape: [usize; 4]) -> Result<Vec<f32>, String> {
    let e = |e: ort::Error| e.to_string();
    let t = ort::value::Tensor::from_array((shape, x)).map_err(e)?;
    let o = s.run(ort::inputs![t]).map_err(e)?;
    Ok(o[0].try_extract_tensor::<f32>().map_err(e)?.1.to_vec())
}

enum Nets {
    Modnet {
        det: ort::session::Session,
        net: ort::session::Session,
    },
    Sam {
        det: ort::session::Session,
        enc: ort::session::Session,
        dec: ort::session::Session,
    },
}

/// One picture cut out by the model chosen.
pub struct Matter {
    nets: Nets,
    pub tracker: Tracker,
    /// The runtime used.
    pub provider: String,
    jobs: u64,
    last_det: f64,
    /// `SIZES` taken now.
    step: usize,
    took: VecDeque<f64>,
    /// Seconds between two pictures of the camera.
    pub period: f64,
}

/// The file `name` of the model, as the Core gives it.
fn file(c: &Choice, name: &str) -> Result<PathBuf, String> {
    c.files
        .get(name)
        .map(PathBuf::from)
        .filter(|p| p.exists())
        .ok_or_else(|| format!("{name} is missing"))
}

/// The people detector, MODNet's (the SAM model has none of its own).
fn detector(c: &Choice) -> Result<PathBuf, String> {
    file(c, "yolox_s.onnx").or_else(|e| {
        Path::new(&c.dir)
            .parent()
            .map(|d| d.join("modnet-yolox").join("yolox_s.onnx"))
            .filter(|p| p.exists())
            .ok_or(if c.model == "sam2.1-tiny" {
                crate::people_ai::SAM_NEEDS_DETECTOR.to_string()
            } else {
                e
            })
    })
}

impl Matter {
    /// The model `c`, where `place` says (its TensorRT engines kept in `cache`).
    pub fn load(c: &Choice, place: &Place, cache: Option<&Path>) -> Result<Self, String> {
        let trt = |shapes: Option<[String; 3]>| Place {
            tensorrt: cache.map(|d| d.join(&c.model)),
            shapes,
            ..place.clone()
        };
        let cuda = Place {
            tensorrt: None,
            ..place.clone()
        };
        let (det, provider) = ai_session(&detector(c)?, &trt(None))?;
        let nets = match c.model.as_str() {
            "modnet-yolox" => {
                // From the smallest of 16:9 to the largest square; 16:9 the most.
                let (low, high) = (full_size(SIZES[2], 16.0, 9.0), SIZES[0]);
                let opt = full_size(SIZES[0], 16.0, 9.0);
                let shapes = [
                    format!("input:1x3x{}x{}", low.1, low.0.min(CROP.0)),
                    format!("input:1x3x{high}x{high}"),
                    format!("input:1x3x{}x{}", opt.1, opt.0),
                ];
                let (net, _) = ai_session(&file(c, "modnet.onnx")?, &trt(Some(shapes)))?;
                Nets::Modnet { det, net }
            }
            "sam2.1-tiny" => {
                let (enc, _) = ai_session(&file(c, "vision_encoder.onnx")?, &cuda)?;
                let (dec, _) = ai_session(&file(c, "prompt_encoder_mask_decoder.onnx")?, &cuda)?;
                Nets::Sam { det, enc, dec }
            }
            m => return Err(format!("{m} is not supported")),
        };
        Ok(Self {
            nets,
            tracker: Tracker::default(),
            provider,
            jobs: 0,
            last_det: f64::NEG_INFINITY,
            step: 0,
            took: VecDeque::new(),
            period: 1.0 / 50.0,
        })
    }

    /// Each size it will take run once (TensorRT builds its engines then).
    pub fn warm(&mut self) -> Result<(), String> {
        let pic = Pixmap::new(1920, 1080).ok_or("no picture")?;
        self.detect(&pic)?;
        if let Nets::Modnet { net, .. } = &mut self.nets {
            let sizes = SIZES
                .iter()
                .take(if cfg!(test) { 1 } else { SIZES.len() })
                .map(|l| full_size(*l, 16.0, 9.0));
            for (w, h) in sizes.chain([CROP]) {
                run1(net, vec![0.0; 3 * w * h], [1, 3, h, w])?;
            }
        }
        Ok(())
    }

    fn detect(&mut self, pic: &Pixmap) -> Result<Vec<Det>, String> {
        let det = match &mut self.nets {
            Nets::Modnet { det, .. } | Nets::Sam { det, .. } => det,
        };
        let (pw, ph) = (pic.width() as f32, pic.height() as f32);
        let r = (DET as f32 / pw).min(DET as f32 / ph);
        // The picture in the top left of a grey square, BGR from 0 to 255.
        let area = Rect {
            x0: 0.0,
            y0: 0.0,
            x1: DET as f32 / r,
            y1: DET as f32 / r,
        };
        let x = planar_of(pic, &area, DET, DET, [114.0; 3], |p| {
            [p[2] * 255.0, p[1] * 255.0, p[0] * 255.0]
        });
        let out = run1(det, x, [1, 3, DET, DET])?;
        if out.len() != 8400 * 85 {
            return Err(format!("the detector gave {} values", out.len()));
        }
        Ok(yolox_people(&out, r))
    }

    /// The mask of `pic` (taken at `t`, s): `w` × `h`, the people only.
    pub fn run(&mut self, pic: &Pixmap, t: f64) -> Result<(Vec<f32>, usize, usize), String> {
        let t0 = std::time::Instant::now();
        let (pw, ph) = (pic.width() as f32, pic.height() as f32);
        let sam = matches!(self.nets, Nets::Sam { .. });
        // Not every picture: every other, and whenever nobody is followed.
        if sam
            || self.tracker.tracks.is_empty()
            || self.jobs.is_multiple_of(2)
            || t - self.last_det > 0.2
        {
            let found = self.detect(pic)?;
            self.tracker.update(&found, t);
            self.last_det = t;
        }
        self.jobs += 1;
        let people: Vec<Rect> = self.tracker.at(t).into_iter().map(|(_, r)| r).collect();
        let w = OUT_W.min(pic.width() as usize);
        let h = ((ph * w as f32 / pw).round() as usize).max(2);
        let mut m = vec![0f32; w * h];
        if people.is_empty() {
            return Ok((m, w, h));
        }
        // MODNet's colours: from −1 to 1.
        let modnet = |p: [f32; 3]| p.map(|c| c * 2.0 - 1.0);
        let step = self.step;
        match &mut self.nets {
            Nets::Modnet { net, .. } => {
                let small = people.len() <= MAX_CROPS && people.iter().all(|r| r.h() < SMALL * ph);
                if small {
                    let aspect = CROP.0 as f32 / CROP.1 as f32;
                    for r in &people {
                        let c = crop_of(r, pw, ph, aspect);
                        let x = planar_of(pic, &c, CROP.0, CROP.1, [0.0; 3], modnet);
                        let a = run1(net, x, [1, 3, CROP.1, CROP.0])?;
                        paste(&mut m, (w, h), (pw, ph), (&a, CROP.0, CROP.1), &c);
                    }
                } else {
                    let (sw, sh) = full_size(SIZES[step.min(SIZES.len() - 1)], pw, ph);
                    let all = Rect {
                        x0: 0.0,
                        y0: 0.0,
                        x1: pw,
                        y1: ph,
                    };
                    let x = planar_of(pic, &all, sw, sh, [0.0; 3], modnet);
                    let a = run1(net, x, [1, 3, sh, sw])?;
                    paste(&mut m, (w, h), (pw, ph), (&a, sw, sh), &all);
                }
            }
            Nets::Sam { enc, dec, .. } => {
                let (mean, std) = ([0.485, 0.456, 0.406], [0.229, 0.224, 0.225]);
                let all = Rect {
                    x0: 0.0,
                    y0: 0.0,
                    x1: pw,
                    y1: ph,
                };
                let x = planar_of(pic, &all, SAM, SAM, [0.0; 3], |p| {
                    [0, 1, 2].map(|c| (p[c] - mean[c]) / std[c])
                });
                let e = |e: ort::Error| e.to_string();
                let x = ort::value::Tensor::from_array(([1usize, 3, SAM, SAM], x)).map_err(e)?;
                let emb = enc.run(ort::inputs![x]).map_err(e)?;
                let emb: Vec<(Vec<i64>, Vec<f32>)> = (0..3)
                    .map(|i| {
                        emb[i]
                            .try_extract_tensor::<f32>()
                            .map(|(s, v)| (s.to_vec(), v.to_vec()))
                            .map_err(e)
                    })
                    .collect::<Result<_, _>>()?;
                let (kx, ky) = (SAM as f32 / pw, SAM as f32 / ph);
                let tensor = |(s, v): &(Vec<i64>, Vec<f32>)| {
                    let shape: Vec<usize> = s.iter().map(|d| *d as usize).collect();
                    ort::value::Tensor::from_array((shape, v.clone())).map_err(e)
                };
                let all = Rect {
                    x0: 0.0,
                    y0: 0.0,
                    x1: pw,
                    y1: ph,
                };
                // Each person given by their box (no point: one that is not one, label −1).
                for r in &people {
                    let out = dec
                        .run(ort::inputs![
                            "input_points" => ort::value::Tensor::from_array(([1usize, 1, 1, 2], vec![0f32; 2])).map_err(e)?,
                            "input_labels" => ort::value::Tensor::from_array(([1usize, 1, 1], vec![-1i64])).map_err(e)?,
                            "input_boxes" => ort::value::Tensor::from_array(([1usize, 1, 4], vec![r.x0 * kx, r.y0 * ky, r.x1 * kx, r.y1 * ky])).map_err(e)?,
                            "image_embeddings.0" => tensor(&emb[0])?,
                            "image_embeddings.1" => tensor(&emb[1])?,
                            "image_embeddings.2" => tensor(&emb[2])?,
                        ])
                        .map_err(e)?;
                    let (_, iou) = out["iou_scores"].try_extract_tensor::<f32>().map_err(e)?;
                    let (shape, masks) =
                        out["pred_masks"].try_extract_tensor::<f32>().map_err(e)?;
                    let (k, mh, mw) = (shape[2] as usize, shape[3] as usize, shape[4] as usize);
                    let best = (0..k)
                        .max_by(|a, b| iou[*a].total_cmp(&iou[*b]))
                        .unwrap_or(0);
                    let at = best * mh * mw;
                    let a: Vec<f32> = masks[at..at + mh * mw]
                        .iter()
                        .map(|l| 1.0 / (1.0 + (-4.0 * l).exp()))
                        .collect();
                    paste(&mut m, (w, h), (pw, ph), (&a, mw, mh), &all);
                }
            }
        }
        let g = gate(&people, pw, ph, w, h);
        for (v, g) in m.iter_mut().zip(&g) {
            *v = v.clamp(0.0, 1.0) * g;
        }
        // Slower than the camera on the whole picture: smaller from now on.
        self.took.push_back(t0.elapsed().as_secs_f64());
        if self.took.len() >= 20 {
            let mut t: Vec<f64> = self.took.drain(..).collect();
            t.sort_by(f64::total_cmp);
            if t[t.len() / 2] > self.period * 0.8 && self.step + 1 < SIZES.len() {
                self.step += 1;
                tracing::info!(
                    "people: MODNet at {} (slower than the camera)",
                    SIZES[self.step]
                );
            }
        }
        Ok((m, w, h))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A YOLOX answer with one box: at the cell `(gx, gy)` of `stride`.
    /// Stride, cell x, cell y, box, score, class.
    type Cell = (usize, usize, usize, [f32; 4], f32, usize);

    fn answer(cells: &[Cell]) -> Vec<f32> {
        let mut out = vec![0f32; 8400 * 85];
        for &(stride, gx, gy, b, score, class) in cells {
            let mut i = 0;
            for s in [8, 16, 32] {
                if s == stride {
                    i += gy * (DET / s) + gx;
                    break;
                }
                i += (DET / s) * (DET / s);
            }
            let p = &mut out[i * 85..(i + 1) * 85];
            p[..4].copy_from_slice(&b);
            p[4] = 1.0;
            p[5 + class] = score;
        }
        out
    }

    #[test]
    fn the_detector_keeps_the_people_only() {
        // A person at the cell (10, 20) of 16: centre (10.5, 20.5) × 16, 64 × 128;
        // a car elsewhere; a person not sure enough.
        let out = answer(&[
            (16, 10, 20, [0.5, 0.5, (4f32).ln(), (8f32).ln()], 0.9, 0),
            (8, 40, 40, [0.0, 0.0, 1.0, 1.0], 0.9, 2),
            (32, 5, 5, [0.0, 0.0, 1.0, 1.0], 0.2, 0),
        ]);
        // The picture was made half as large.
        let p = yolox_people(&out, 0.5);
        assert_eq!(p.len(), 1);
        let r = p[0].rect;
        assert!(
            (r.x0 - (168.0 - 32.0) * 2.0).abs() < 1e-3
                && (r.y1 - (328.0 + 64.0) * 2.0).abs() < 1e-3,
            "{r:?}"
        );
    }

    #[test]
    fn overlapping_boxes_are_one_person() {
        let b = |x: f32, s: f32| Det {
            rect: Rect {
                x0: x,
                y0: 0.0,
                x1: x + 100.0,
                y1: 200.0,
            },
            score: s,
        };
        let kept = nms(vec![b(0.0, 0.8), b(5.0, 0.9), b(300.0, 0.5)]);
        assert_eq!(kept, vec![b(5.0, 0.9), b(300.0, 0.5)]);
    }

    #[test]
    fn people_keep_their_number_as_they_move() {
        let d = |x: f32| Det {
            rect: Rect {
                x0: x,
                y0: 100.0,
                x1: x + 80.0,
                y1: 300.0,
            },
            score: 0.9,
        };
        let mut t = Tracker::default();
        t.update(&[d(100.0), d(600.0)], 0.0);
        let ids: Vec<u32> = t.tracks.iter().map(|k| k.id).collect();
        // They move 20 points a picture; found in the other order.
        t.update(&[d(620.0), d(120.0)], 0.04);
        t.update(&[d(140.0), d(640.0)], 0.08);
        let at = t.at(0.08);
        assert_eq!(at.len(), 2);
        assert_eq!(at.iter().find(|(_, r)| r.x0 == 140.0).unwrap().0, ids[0]);
        assert_eq!(at.iter().find(|(_, r)| r.x0 == 640.0).unwrap().0, ids[1]);
        // Between two detections: where they go.
        let ahead = t.at(0.12);
        let first = ahead.iter().find(|(id, _)| *id == ids[0]).unwrap().1;
        assert!(first.x0 > 145.0 && first.x0 < 165.0, "{first:?}");
        // One not found again: kept a while, then gone; a new one is new.
        t.update(&[d(160.0)], 0.12);
        assert_eq!(t.tracks.len(), 2);
        t.update(&[d(200.0)], 0.5);
        t.update(&[d(220.0), d(1000.0)], 0.85);
        let ids2: Vec<u32> = t.tracks.iter().map(|k| k.id).collect();
        assert_eq!(ids2, vec![ids[0], 3]);
    }

    #[test]
    fn modnet_takes_the_picture_s_shape() {
        assert_eq!(full_size(960, 1920.0, 1080.0), (960, 544));
        assert_eq!(full_size(768, 1920.0, 1080.0), (768, 448));
        assert_eq!(full_size(512, 1280.0, 720.0), (512, 288));
        assert_eq!(full_size(960, 810.0, 1080.0), (736, 960));
    }

    #[test]
    fn a_crop_is_around_the_person_and_inside_the_picture() {
        let r = Rect {
            x0: 10.0,
            y0: 500.0,
            x1: 110.0,
            y1: 800.0,
        };
        let c = crop_of(&r, 1920.0, 1080.0, 320.0 / 384.0);
        assert!(
            c.x0 >= 0.0 && c.y0 >= 0.0 && c.x1 <= 1920.0 && c.y1 <= 1080.0,
            "{c:?}"
        );
        assert!(
            c.x0 <= r.x0 && c.x1 >= r.x1 && c.y0 <= r.y0 && c.y1 >= r.y1,
            "{c:?}"
        );
        assert!((c.w() / c.h() - 320.0 / 384.0).abs() < 1e-3);
    }

    #[test]
    fn what_is_outside_the_people_is_dropped() {
        let g = gate(
            &[Rect {
                x0: 400.0,
                y0: 200.0,
                x1: 600.0,
                y1: 800.0,
            }],
            1920.0,
            1080.0,
            960,
            540,
        );
        let at = |x: usize, y: usize| g[y * 960 + x];
        assert_eq!(at(250, 250), 1.0);
        assert_eq!(at(700, 250), 0.0);
        assert_eq!(at(250, 10), 0.0);
        // A soft edge just outside.
        assert!(
            (0.0..1.0).contains(&at(200 - 20, 250)) && at(200 - 20, 250) > 0.0,
            "{}",
            at(180, 250)
        );
    }

    #[test]
    fn a_crop_s_mask_lands_where_it_was_taken() {
        let mut m = vec![0f32; 96 * 54];
        let r = Rect {
            x0: 960.0,
            y0: 540.0,
            x1: 1440.0,
            y1: 1080.0,
        };
        paste(&mut m, (96, 54), (1920.0, 1080.0), (&[1.0; 16], 4, 4), &r);
        assert_eq!(m[30 * 96 + 50], 1.0);
        assert_eq!(m[20 * 96 + 50], 0.0);
        assert_eq!(m[30 * 96 + 40], 0.0);
        assert_eq!(m[30 * 96 + 75], 0.0);
    }

    /// The models of the Core, on pictures of `STRATA_TEST_AI` (`<dir>/modnet-yolox`,
    /// `<dir>/sam2.1-tiny`, `<dir>/people.jpg`…), on the processor with ONNX Runtime
    /// from `STRATA_ONNXRUNTIME`: skipped without them. Times printed.
    #[test]
    fn the_models_of_the_core_cut_the_people_out() {
        let Some(dir) = std::env::var_os("STRATA_TEST_AI").map(PathBuf::from) else {
            return;
        };
        let pic = |f: &str| {
            let img = image::open(dir.join(f)).unwrap().to_rgba8();
            let (w, h) = img.dimensions();
            Pixmap::from_vec(img.into_raw(), tiny_skia::IntSize::from_wh(w, h).unwrap()).unwrap()
        };
        for model in ["modnet-yolox", "sam2.1-tiny"] {
            let d = dir.join(model);
            if !d.exists() {
                continue;
            }
            let files = std::fs::read_dir(&d)
                .unwrap()
                .flatten()
                .map(|e| {
                    (
                        e.file_name().to_string_lossy().into_owned(),
                        e.path().display().to_string(),
                    )
                })
                .collect();
            let c = Choice {
                model: model.into(),
                dir: d.display().to_string(),
                files,
                ready: true,
                ..Choice::default()
            };
            let mut m = Matter::load(&c, &Place::default(), None).unwrap();
            m.warm().unwrap();
            for f in ["zidane.jpg", "bus.jpg"] {
                if !dir.join(f).exists() {
                    continue;
                }
                let p = pic(f);
                m.tracker = Tracker::default();
                let t0 = std::time::Instant::now();
                let (a, w, h) = m.run(&p, 10.0).unwrap();
                let ms = t0.elapsed().as_secs_f64() * 1000.0;
                let people = m.tracker.tracks.len();
                let cover = a.iter().filter(|v| **v > 0.5).count() as f64 / a.len() as f64;
                println!(
                    "{model} {f}: {people} people, {:.0} % of the picture, {ms:.0} ms ({} × {h})",
                    cover * 100.0,
                    w
                );
                let img = image::GrayImage::from_raw(
                    w as u32,
                    h as u32,
                    a.iter().map(|v| (v * 255.0) as u8).collect(),
                )
                .unwrap();
                img.save(std::env::temp_dir().join(format!("{model}-{f}.png")))
                    .unwrap();
                assert!(people >= 2 && cover > 0.05, "{model} {f}");
            }
        }
    }
}
