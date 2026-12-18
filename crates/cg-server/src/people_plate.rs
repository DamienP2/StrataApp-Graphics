//! The empty set of a tracked camera (`Method::Plate`): pictures of it taken
//! while the camera is swept over it with nobody in front, each kept with
//! where the camera looked (pan, tilt, roll, zoom). The set as the camera
//! sees it now is drawn from them: each point of the picture is looked for
//! in the views that saw it (`follow`: the camera turns about its axes, so a
//! direction is enough), the sharpest first, and its light brought to the
//! picture's (`light`).
//!
//! Kept in `<data>/people/<camera>/plate`: the views (JPEG, `PW` × `PH`) and
//! `plate.json`.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use cg_core::tracking::{follow, CameraSample, Track, FOCAL_MM, SENSOR_MM};

/// A view's size.
pub const PW: usize = 960;
pub const PH: usize = 540;
/// Every this many points of the picture, where it is looked for (between: interpolated).
const STEP: usize = 16;
/// A view is kept when more than this much of it is new.
const NEW: f32 = 0.2;
/// A view seen this much bigger than it was taken is too soft to stand for the set.
const SOFTEST: f64 = 1.7;
/// Views kept at most.
const MOST: usize = 400;

/// A view of the empty set.
struct View {
    track: Track,
    file: String,
    rgb: Vec<[f32; 3]>,
}

#[derive(Serialize, Deserialize, Default)]
struct Saved {
    views: Vec<SavedView>,
}

#[derive(Serialize, Deserialize)]
struct SavedView {
    file: String,
    track: Track,
}

/// The empty set of one camera.
#[derive(Default)]
pub struct Plate {
    dir: PathBuf,
    views: Vec<View>,
}

/// Where a camera is, as an anchor (its direction only).
fn track_of(c: &CameraSample) -> Track {
    Track {
        pan: c.pan,
        tilt: c.tilt,
        roll: c.roll,
        focal: c.focal,
        sensor: c.sensor,
        zoom: false,
        distance: 0.0,
        distortion: c.distortion,
    }
}

fn sample_of(t: &Track) -> CameraSample {
    CameraSample {
        pan: t.pan,
        tilt: t.tilt,
        roll: t.roll,
        focal: t.focal,
        sensor: t.sensor,
        distortion: t.distortion,
        ..CameraSample::default()
    }
}

/// The focal length in widths of the picture.
fn focal(t: &Track) -> f64 {
    let f = if t.focal > 0.0 { t.focal } else { FOCAL_MM };
    let s = if t.sensor > 0.0 { t.sensor } else { SENSOR_MM };
    f / s
}

/// Where each point of a `w` × `h` grid (every `STEP`) of the picture seen
/// from `now` is in `view` (its points, `PW` × `PH`); None out of it.
struct Grid {
    gw: usize,
    gh: usize,
    at: Vec<Option<(f32, f32)>>,
}

fn grid(now: &Track, view: &Track, w: usize, h: usize) -> Grid {
    let cam = sample_of(view);
    let (gw, gh) = (w.div_ceil(STEP) + 1, h.div_ceil(STEP) + 1);
    let (kx, ky) = (PW as f64 / w as f64, PH as f64 / h as f64);
    let mut at = Vec::with_capacity(gw * gh);
    for gy in 0..gh {
        for gx in 0..gw {
            let (px, py) = ((gx * STEP) as f64, (gy * STEP) as f64);
            at.push(
                follow(now, &cam, w as f64, h as f64, px, py)
                    .map(|(dx, dy, _)| (((px + dx) * kx) as f32, ((py + dy) * ky) as f32)),
            );
        }
    }
    Grid { gw, gh, at }
}

impl Grid {
    /// Where the point (x, y) of the picture is in the view (between the grid's points).
    fn at(&self, x: usize, y: usize) -> Option<(f32, f32)> {
        let (gx, gy) = (x / STEP, y / STEP);
        let (fx, fy) = (
            (x % STEP) as f32 / STEP as f32,
            (y % STEP) as f32 / STEP as f32,
        );
        let g = |i: usize, j: usize| {
            self.at[(gy + j).min(self.gh - 1) * self.gw + (gx + i).min(self.gw - 1)]
        };
        let (a, b, c, d) = (g(0, 0)?, g(1, 0)?, g(0, 1)?, g(1, 1)?);
        let top = (a.0 + (b.0 - a.0) * fx, a.1 + (b.1 - a.1) * fx);
        let bottom = (c.0 + (d.0 - c.0) * fx, c.1 + (d.1 - c.1) * fx);
        Some((
            top.0 + (bottom.0 - top.0) * fy,
            top.1 + (bottom.1 - top.1) * fy,
        ))
    }

    fn any_inside(&self) -> bool {
        self.at
            .iter()
            .flatten()
            .any(|(x, y)| (0.0..PW as f32).contains(x) && (0.0..PH as f32).contains(y))
    }
}

/// How much a point of a view counts: little near its edges.
fn feather(x: f32, y: f32) -> f32 {
    let d = x.min(PW as f32 - 1.0 - x).min(y).min(PH as f32 - 1.0 - y);
    if d < 0.0 {
        0.0
    } else {
        (d / (PW as f32 * 0.08)).clamp(0.02, 1.0)
    }
}

fn sample(rgb: &[[f32; 3]], x: f32, y: f32) -> [f32; 3] {
    let (x, y) = (x.clamp(0.0, (PW - 1) as f32), y.clamp(0.0, (PH - 1) as f32));
    let (x0, y0) = (x as usize, y as usize);
    let (x1, y1) = ((x0 + 1).min(PW - 1), (y0 + 1).min(PH - 1));
    let (fx, fy) = (x - x0 as f32, y - y0 as f32);
    let p = |xx: usize, yy: usize| rgb[yy * PW + xx];
    let mut out = [0f32; 3];
    for (c, o) in out.iter_mut().enumerate() {
        let top = p(x0, y0)[c] + (p(x1, y0)[c] - p(x0, y0)[c]) * fx;
        let bottom = p(x0, y1)[c] + (p(x1, y1)[c] - p(x0, y1)[c]) * fx;
        *o = top + (bottom - top) * fy;
    }
    out
}

/// The empty set swept, cell by cell, for the page: the directions the
/// views saw, pan across and tilt down.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Cover {
    pub cols: usize,
    pub rows: usize,
    /// The grid's edges, degrees: its left and right (pan: positive to the
    /// left), its top and bottom (tilt).
    pub left: f64,
    pub right: f64,
    pub top: f64,
    pub bottom: f64,
    /// How much of each cell the views saw (0 to 1), row by row from the top.
    pub cells: Vec<f32>,
}

/// Columns of the grid.
const COVER_COLS: usize = 12;

/// Half the field of view of a camera across and down, degrees.
fn half_view(t: &Track) -> (f64, f64) {
    let f = focal(t);
    (
        (0.5 / f).atan().to_degrees(),
        (0.5 * PH as f64 / PW as f64 / f).atan().to_degrees(),
    )
}

impl Plate {
    /// The views kept in `dir`.
    pub fn load(dir: PathBuf) -> Self {
        let saved: Saved = std::fs::read(dir.join("plate.json"))
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        let views = saved
            .views
            .into_iter()
            .filter_map(|v| {
                let img = image::open(dir.join(&v.file)).ok()?.to_rgb8();
                if img.width() as usize != PW || img.height() as usize != PH {
                    return None;
                }
                let rgb = img
                    .pixels()
                    .map(|p| p.0.map(|c| c as f32 / 255.0))
                    .collect();
                Some(View {
                    track: v.track.clone(),
                    file: v.file,
                    rgb,
                })
            })
            .collect();
        Self { dir, views }
    }

    pub fn len(&self) -> usize {
        self.views.len()
    }

    /// Forgets every view (and their files).
    pub fn clear(&mut self) {
        self.views.clear();
        let _ = std::fs::remove_dir_all(&self.dir);
    }

    fn save(&self) -> std::io::Result<()> {
        let saved = Saved {
            views: self
                .views
                .iter()
                .map(|v| SavedView {
                    file: v.file.clone(),
                    track: v.track.clone(),
                })
                .collect(),
        };
        let tmp = self.dir.join("plate.json.tmp");
        std::fs::write(&tmp, serde_json::to_vec(&saved).unwrap_or_default())?;
        std::fs::rename(tmp, self.dir.join("plate.json"))
    }

    /// The views that can stand for the set seen from `now` (not too soft), each
    /// with where the picture's points are in it.
    fn seeing(&self, now: &Track, w: usize, h: usize) -> Vec<(&View, Grid, f32)> {
        let f = focal(now);
        // Half the picture's diagonal, in degrees.
        let half = |f: f64| {
            (0.5 * (1.0 + (h as f64 / w as f64).powi(2)).sqrt() / f)
                .atan()
                .to_degrees()
        };
        self.views
            .iter()
            .filter(|v| f / focal(&v.track) <= SOFTEST)
            // Looking elsewhere: not looked at closer.
            .filter(|v| {
                let reach = half(f) + half(focal(&v.track)) + 2.0;
                let pan = (v.track.pan - now.pan + 540.0).rem_euclid(360.0) - 180.0;
                let tilt = v.track.tilt - now.tilt;
                tilt.abs() < reach
                    && (pan.abs() * now.tilt.to_radians().cos().abs().max(0.2)) < reach
            })
            .filter_map(|v| {
                let g = grid(now, &v.track, w, h);
                // Taken nearer the zoom of now: preferred.
                let sharp = (focal(&v.track) / f).min(1.0) as f32;
                g.any_inside().then_some((v, g, sharp))
            })
            .collect()
    }

    /// Where the views were taken, as a grid around them (and around where
    /// the camera looks now, `now`).
    pub fn cover(&self, now: Option<&CameraSample>) -> Cover {
        let seen: Vec<(Track, (f64, f64))> = self
            .views
            .iter()
            .map(|v| (v.track.clone(), half_view(&v.track)))
            .collect();
        let here = now.map(track_of);
        let mut span = seen
            .iter()
            .chain(here.as_ref().map(|t| (t.clone(), half_view(t))).iter())
            .fold(None::<(f64, f64, f64, f64)>, |acc, (t, (hx, hy))| {
                let b = (t.pan - hx, t.pan + hx, t.tilt - hy, t.tilt + hy);
                Some(acc.map_or(b, |a| {
                    (a.0.min(b.0), a.1.max(b.1), a.2.min(b.2), a.3.max(b.3))
                }))
            })
            .unwrap_or((-40.0, 40.0, -20.0, 10.0));
        // A little around, on 5° steps; at least 60° across and 20° down.
        let out = |lo: f64, hi: f64, least: f64| {
            let (mut lo, mut hi) = (
                ((lo - 5.0) / 5.0).floor() * 5.0,
                ((hi + 5.0) / 5.0).ceil() * 5.0,
            );
            if hi - lo < least {
                let more = ((least - (hi - lo)) / 10.0).ceil() * 5.0;
                lo -= more;
                hi += more;
            }
            (lo, hi)
        };
        let (right, left) = out(span.0, span.1, 60.0);
        let (bottom, top) = out(span.2, span.3, 20.0);
        span = (right, left, bottom, top);
        let cols = COVER_COLS;
        let rows = ((cols as f64 * (top - bottom) / (left - right)).round() as usize).clamp(2, 6);
        // Each cell: the share of its directions (4 × 4) a view saw.
        const SUB: usize = 4;
        let mut cells = Vec::with_capacity(cols * rows);
        for r in 0..rows {
            for c in 0..cols {
                let mut hit = 0;
                for sy in 0..SUB {
                    for sx in 0..SUB {
                        let pan = span.1
                            - (c as f64 + (sx as f64 + 0.5) / SUB as f64) / cols as f64
                                * (left - right);
                        let tilt = span.3
                            - (r as f64 + (sy as f64 + 0.5) / SUB as f64) / rows as f64
                                * (top - bottom);
                        let saw = seen.iter().any(|(t, (hx, hy))| {
                            let dp = (pan - t.pan + 540.0).rem_euclid(360.0) - 180.0;
                            (dp * tilt.to_radians().cos()).abs() < *hx
                                && (tilt - t.tilt).abs() < *hy
                        });
                        hit += usize::from(saw);
                    }
                }
                cells.push(hit as f32 / (SUB * SUB) as f32);
            }
        }
        Cover {
            cols,
            rows,
            left,
            right,
            top,
            bottom,
            cells,
        }
    }

    /// How much of the picture seen from `cam` the views cover (0 to 1).
    pub fn coverage(&self, cam: &CameraSample) -> f32 {
        let now = track_of(cam);
        let seeing = self.seeing(&now, PW, PH);
        let (gw, gh) = (PW.div_ceil(STEP), PH.div_ceil(STEP));
        let mut known = 0;
        for gy in 0..gh {
            for gx in 0..gw {
                let (x, y) = (gx * STEP + STEP / 2, gy * STEP + STEP / 2);
                if seeing
                    .iter()
                    .any(|(_, g, _)| g.at(x, y).is_some_and(|(sx, sy)| feather(sx, sy) > 0.0))
                {
                    known += 1;
                }
            }
        }
        known as f32 / (gw * gh) as f32
    }

    /// The picture (`PW` × `PH`, RGB from 0 to 1) kept as a view of the set
    /// when enough of it is new; whether it was.
    pub fn offer(&mut self, picture: &[[f32; 3]], cam: &CameraSample) -> bool {
        if picture.len() != PW * PH || self.views.len() >= MOST || self.coverage(cam) > 1.0 - NEW {
            return false;
        }
        if std::fs::create_dir_all(&self.dir).is_err() {
            return false;
        }
        let n = (0..)
            .map(|k| format!("{k:04}.jpg"))
            .find(|f| !self.views.iter().any(|v| &v.file == f))
            .unwrap_or_default();
        let bytes: Vec<u8> = picture
            .iter()
            .flat_map(|p| p.map(|c| (c * 255.0).round().clamp(0.0, 255.0) as u8))
            .collect();
        let Some(img) = image::RgbImage::from_raw(PW as u32, PH as u32, bytes) else {
            return false;
        };
        if img.save(self.dir.join(&n)).is_err() {
            return false;
        }
        self.views.push(View {
            track: track_of(cam),
            file: n,
            rgb: picture.to_vec(),
        });
        if let Err(e) = self.save() {
            tracing::warn!("plate {}: {e}", self.dir.display());
        }
        true
    }

    /// The empty set seen from `cam`, `w` × `h`, and how known each point is (0 to 1).
    pub fn render(&self, cam: &CameraSample, w: usize, h: usize) -> (Vec<[f32; 3]>, Vec<f32>) {
        let now = track_of(cam);
        let seeing = self.seeing(&now, w, h);
        let mut rgb = vec![[0f32; 3]; w * h];
        let mut known = vec![0f32; w * h];
        let rows = h.div_ceil(4).max(1);
        std::thread::scope(|s| {
            for (k, (rgb, known)) in rgb
                .chunks_mut(rows * w)
                .zip(known.chunks_mut(rows * w))
                .enumerate()
            {
                let seeing = &seeing;
                s.spawn(move || {
                    for (i, (o, kn)) in rgb.iter_mut().zip(known.iter_mut()).enumerate() {
                        let (x, y) = (i % w, k * rows + i / w);
                        let (mut sum, mut wsum) = ([0f32; 3], 0f32);
                        for (v, g, sharp) in seeing {
                            let Some((sx, sy)) = g.at(x, y) else {
                                continue;
                            };
                            let f = feather(sx, sy);
                            if f <= 0.0 {
                                continue;
                            }
                            let wt = f * sharp * sharp;
                            let p = sample(&v.rgb, sx, sy);
                            for c in 0..3 {
                                sum[c] += p[c] * wt;
                            }
                            wsum += wt;
                        }
                        if wsum > 0.0 {
                            *o = sum.map(|c| c / wsum);
                            *kn = (wsum / 0.02).min(1.0);
                        }
                    }
                });
            }
        });
        (rgb, known)
    }
}

/// The light of the set brought to the picture's: for each colour, the gain
/// and offset that best take `plate` to `picture` where the set is surely
/// seen (known, nobody there before), the points that differ most left out.
pub fn light(
    picture: &[[f32; 3]],
    plate: &[[f32; 3]],
    known: &[f32],
    people: Option<&[f32]>,
) -> [(f32, f32); 3] {
    let pts: Vec<usize> = (0..picture.len())
        .step_by(2)
        .filter(|i| known[*i] > 0.99 && people.is_none_or(|p| p.get(*i).is_some_and(|v| *v < 0.05)))
        .collect();
    let mut out = [(1.0, 0.0); 3];
    if pts.len() < 200 {
        return out;
    }
    for (c, o) in out.iter_mut().enumerate() {
        let mut keep = pts.clone();
        for _ in 0..3 {
            let n = keep.len() as f64;
            let (mut sx, mut sy, mut sxx, mut sxy) = (0f64, 0f64, 0f64, 0f64);
            for i in &keep {
                let (x, y) = (plate[*i][c] as f64, picture[*i][c] as f64);
                sx += x;
                sy += y;
                sxx += x * x;
                sxy += x * y;
            }
            let var = sxx - sx * sx / n;
            let g = if var > 1e-6 {
                ((sxy - sx * sy / n) / var).clamp(0.5, 2.0)
            } else {
                1.0
            };
            let off = (sy - g * sx) / n;
            *o = (g as f32, off as f32);
            let off = |i: usize| (picture[i][c] - (plate[i][c] * o.0 + o.1)).abs();
            let mut r: Vec<f32> = keep.iter().map(|i| off(*i)).collect();
            r.sort_by(f32::total_cmp);
            let cut = (r[r.len() / 2] * 3.0).max(0.02);
            keep.retain(|i| off(*i) < cut);
            if keep.len() < 100 {
                break;
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cam(pan: f64, tilt: f64, focal: f64) -> CameraSample {
        CameraSample {
            pan,
            tilt,
            focal,
            sensor: SENSOR_MM,
            ..Default::default()
        }
    }

    /// A set: a colour for each direction (a checker of 2 degrees). The
    /// camera turns as the tracking says (`cg_core::tracking`: pan about the
    /// vertical, positive to the left; tilt positive up).
    fn set_seen(c: &CameraSample) -> Vec<[f32; 3]> {
        let f = focal(&track_of(c)) * PW as f64;
        let (sp, cp) = c.pan.to_radians().sin_cos();
        let (st, ct) = c.tilt.to_radians().sin_cos();
        let mut out = Vec::with_capacity(PW * PH);
        for y in 0..PH {
            for x in 0..PW {
                let (u, v) = (
                    (x as f64 - PW as f64 / 2.0) / f,
                    (y as f64 - PH as f64 / 2.0) / f,
                );
                // Tilt (about x), then pan (about z), of [u, 1, -v].
                let (ly, lz) = (ct - st * -v, st + ct * -v);
                let (dx, dy, dz) = (cp * u - sp * ly, sp * u + cp * ly, lz);
                let pan = (-dx).atan2(dy).to_degrees();
                let tilt = dz.atan2(dx.hypot(dy)).to_degrees();
                let k = ((pan / 2.0).floor() + (tilt / 2.0).floor()) as i64;
                out.push(if k % 2 == 0 {
                    [0.8, 0.3, 0.2]
                } else {
                    [0.1, 0.5, 0.9]
                });
            }
        }
        out
    }

    fn dir() -> PathBuf {
        std::env::temp_dir().join(format!(
            "cg-plate-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ))
    }

    #[test]
    fn a_sweep_keeps_the_new_views_and_covers_the_set() {
        let mut p = Plate::load(dir());
        p.clear();
        let mut kept = 0;
        for pan in (-30..=30).step_by(5) {
            let c = cam(pan as f64, 0.0, 35.0);
            if p.offer(&set_seen(&c), &c) {
                kept += 1;
            }
        }
        // Not every picture: the ones that see much that is new.
        assert!((3..13).contains(&kept), "{kept}");
        assert!(p.coverage(&cam(10.0, 0.0, 35.0)) > 0.95);
        // Zoomed in far more than the sweep: too soft.
        assert!(p.coverage(&cam(10.0, 0.0, 120.0)) < 0.01);
        // Looking up, out of the sweep: half known.
        let up = p.coverage(&cam(0.0, 12.0, 35.0));
        assert!((0.2..0.8).contains(&up), "{up}");
        // Kept on the disk.
        assert_eq!(Plate::load(dir()).len(), kept);
        p.clear();
        assert_eq!(Plate::load(dir()).len(), 0);
    }

    #[test]
    fn the_set_is_redrawn_as_the_camera_sees_it_now() {
        let mut p = Plate::load(dir());
        p.clear();
        for pan in [-12.0, 0.0, 12.0] {
            let c = cam(pan, 0.0, 35.0);
            p.offer(&set_seen(&c), &c);
        }
        let now = cam(5.0, 1.0, 45.0);
        let (rgb, known) = p.render(&now, PW, PH);
        let truth = set_seen(&now);
        let (mut err, mut n) = (0f32, 0);
        for i in 0..PW * PH {
            if known[i] > 0.99 {
                err += (rgb[i][0] - truth[i][0]).abs();
                n += 1;
            }
        }
        assert!(n > PW * PH * 9 / 10, "{n}");
        // Wrong only on the checker's edges.
        assert!(err / (n as f32) < 0.05, "{}", err / n as f32);
        p.clear();
    }

    #[test]
    fn the_light_of_the_set_follows_the_picture() {
        let plate: Vec<[f32; 3]> = (0..10_000)
            .map(|i| [(i % 97) as f32 / 97.0, 0.5, (i % 13) as f32 / 13.0])
            .collect();
        let mut picture: Vec<[f32; 3]> = plate
            .iter()
            .map(|p| [p[0] * 1.1 + 0.02, p[1] * 0.9, p[2]])
            .collect();
        // Someone in front, where nothing said so.
        for p in &mut picture[..1500] {
            *p = [0.95, 0.1, 0.4];
        }
        let known = vec![1.0; plate.len()];
        let g = light(&picture, &plate, &known, None);
        assert!(
            (g[0].0 - 1.1).abs() < 0.02 && (g[0].1 - 0.02).abs() < 0.01,
            "{g:?}"
        );
        assert!((g[2].0 - 1.0).abs() < 0.02, "{g:?}");
    }

    #[test]
    fn the_grid_shows_where_the_views_were_taken() {
        let mut p = Plate::default();
        // Nothing taken, nowhere looked: a grid in front, all to sweep.
        let c = p.cover(None);
        assert_eq!((c.cols, c.cells.len()), (COVER_COLS, c.cols * c.rows));
        assert!(c.cells.iter().all(|v| *v == 0.0));
        // A view straight ahead (about 54° across, 32° down).
        p.views.push(View {
            track: track_of(&cam(0.0, 0.0, 35.0)),
            file: String::new(),
            rgb: Vec::new(),
        });
        let c = p.cover(None);
        assert_eq!(
            (c.left, c.right, c.top, c.bottom),
            (35.0, -35.0, 25.0, -25.0)
        );
        let at = |pan: f64, tilt: f64| {
            let col = ((c.left - pan) / (c.left - c.right) * c.cols as f64) as usize;
            let row = ((c.top - tilt) / (c.top - c.bottom) * c.rows as f64) as usize;
            c.cells[row * c.cols + col]
        };
        assert_eq!(at(0.5, 0.5), 1.0);
        assert_eq!(at(34.0, 24.0), 0.0);
        assert_eq!(at(-34.0, -24.0), 0.0);
        // Looking left of it: the grid goes there too.
        let c = p.cover(Some(&cam(60.0, 0.0, 35.0)));
        assert!(c.left >= 85.0 && c.right == -35.0, "{} {}", c.left, c.right);
        assert!(c.cells[..c.cols].iter().all(|v| *v < 1.0));
    }
}
