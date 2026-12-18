//! The people followed from one picture to the next between two of the
//! AI's (`crate::people_ai`): where each block of the picture moved
//! (blocks compared at 240 × 135 near the people, a fraction of a point
//! from the curve around the best), the last mask carried along instead of
//! held, then mixed with the one before only where nothing moved (no lag,
//! no trail behind what moves).

/// The pictures compared, this size.
pub const LW: usize = 240;
pub const LH: usize = 135;
/// A block, points of that size.
const BLOCK: usize = 12;
/// How far a block is looked for, points.
const REACH: i32 = 8;
/// A block that differs less than this a point where it was is still.
const STILL: f32 = 0.006;

/// A picture's brightness (`LW` × `LH`) and its number.
#[derive(Clone, Debug)]
pub struct Luma {
    pub n: u64,
    pub v: Vec<f32>,
}

impl Luma {
    /// From a picture already made smaller (RGB from 0 to 1, `w` × `h`, at least `LW` × `LH`).
    pub fn of(n: u64, picture: &[[f32; 3]], w: usize, h: usize) -> Self {
        let mut v = Vec::with_capacity(LW * LH);
        for y in 0..LH {
            let (y0, y1) = (y * h / LH, ((y + 1) * h / LH).max(y * h / LH + 1).min(h));
            for x in 0..LW {
                let (x0, x1) = (x * w / LW, ((x + 1) * w / LW).max(x * w / LW + 1).min(w));
                let mut s = 0.0;
                for yy in y0..y1 {
                    for p in &picture[yy * w + x0..yy * w + x1] {
                        s += 0.299 * p[0] + 0.587 * p[1] + 0.114 * p[2];
                    }
                }
                v.push(s / ((y1 - y0) * (x1 - x0)) as f32);
            }
        }
        Self { n, v }
    }
}

/// Where each block's content was in the picture before: `(dx, dy)`, points of `LW` × `LH`.
#[derive(Clone, Debug, PartialEq)]
pub struct Field {
    pub bw: usize,
    pub bh: usize,
    pub v: Vec<(f32, f32)>,
}

impl Field {
    pub fn is_zero(&self) -> bool {
        self.v.iter().all(|(x, y)| *x == 0.0 && *y == 0.0)
    }
}

fn blocks() -> (usize, usize) {
    (LW.div_ceil(BLOCK), LH.div_ceil(BLOCK))
}

/// The blocks near the people of `mask` (`w` × `h`): those with some of
/// them, and those around.
pub fn near(mask: &[f32], w: usize, h: usize) -> Vec<bool> {
    let (bw, bh) = blocks();
    let mut some = vec![false; bw * bh];
    for y in (0..h).step_by(2) {
        let by = (y * LH / h / BLOCK).min(bh - 1);
        for x in (0..w).step_by(2) {
            if mask[y * w + x] > 0.02 {
                some[by * bw + (x * LW / w / BLOCK).min(bw - 1)] = true;
            }
        }
    }
    let mut out = vec![false; bw * bh];
    for by in 0..bh {
        for bx in 0..bw {
            out[by * bw + bx] = (by.saturating_sub(1)..=(by + 1).min(bh - 1))
                .any(|y| (bx.saturating_sub(1)..=(bx + 1).min(bw - 1)).any(|x| some[y * bw + x]));
        }
    }
    out
}

/// How `b`'s blocks moved since `a` (only those `only` says, when given).
pub fn field(a: &Luma, b: &Luma, only: Option<&[bool]>) -> Field {
    let (bw, bh) = blocks();
    let mut v = vec![(0.0f32, 0.0f32); bw * bh];
    let sad = |x0: usize, y0: usize, x1: usize, y1: usize, dx: i32, dy: i32| -> f32 {
        let mut s = 0.0;
        for y in y0..y1 {
            let ya = (y as i32 + dy) as usize;
            let (rb, ra) = (&b.v[y * LW..], &a.v[ya * LW..]);
            for x in x0..x1 {
                s += (rb[x] - ra[(x as i32 + dx) as usize]).abs();
            }
        }
        s
    };
    for by in 0..bh {
        for bx in 0..bw {
            if only.is_some_and(|o| !o[by * bw + bx]) {
                continue;
            }
            let (x0, y0) = (bx * BLOCK, by * BLOCK);
            let (x1, y1) = ((x0 + BLOCK).min(LW), (y0 + BLOCK).min(LH));
            let n = ((x1 - x0) * (y1 - y0)) as f32;
            let still = sad(x0, y0, x1, y1, 0, 0);
            if still / n < STILL {
                continue;
            }
            // Where the block may be looked for (inside the picture).
            let (lox, hix) = (-(x0 as i32).min(REACH), ((LW - x1) as i32).min(REACH));
            let (loy, hiy) = (-(y0 as i32).min(REACH), ((LH - y1) as i32).min(REACH));
            let mut best = (still, 0, 0);
            let mut all = vec![f32::MAX; ((2 * REACH + 1) * (2 * REACH + 1)) as usize];
            let at = |dx: i32, dy: i32| ((dy + REACH) * (2 * REACH + 1) + dx + REACH) as usize;
            all[at(0, 0)] = still;
            let mut look = |dx: i32, dy: i32, best: &mut (f32, i32, i32)| {
                if dx < lox || dx > hix || dy < loy || dy > hiy || all[at(dx, dy)] != f32::MAX {
                    return;
                }
                // Nearer is better when as good (a flat block stays).
                let s = sad(x0, y0, x1, y1, dx, dy) * (1.0 + 0.002 * (dx.abs() + dy.abs()) as f32);
                all[at(dx, dy)] = s;
                if s < best.0 {
                    *best = (s, dx, dy);
                }
            };
            // Every other place, then around the best.
            for dy in (-REACH..=REACH).step_by(2) {
                for dx in (-REACH..=REACH).step_by(2) {
                    look(dx, dy, &mut best);
                }
            }
            let (_, cx, cy) = best;
            for dy in cy - 1..=cy + 1 {
                for dx in cx - 1..=cx + 1 {
                    look(dx, dy, &mut best);
                }
            }
            let (_, cx, cy) = best;
            for dy in cy - 1..=cy + 1 {
                for dx in cx - 1..=cx + 1 {
                    look(dx, dy, &mut best);
                }
            }
            let (s, dx, dy) = best;
            // Not clearly better than staying: a block without detail.
            if s > still * 0.85 {
                continue;
            }
            // A fraction of a point: the curve through the best and its neighbours.
            let part = |l: f32, c: f32, r: f32| {
                let d = l - 2.0 * c + r;
                if l == f32::MAX || r == f32::MAX || d <= 1e-6 {
                    0.0
                } else {
                    (0.5 * (l - r) / d).clamp(-0.5, 0.5)
                }
            };
            let get = |x: i32, y: i32| {
                if (-REACH..=REACH).contains(&x) && (-REACH..=REACH).contains(&y) {
                    all[at(x, y)]
                } else {
                    f32::MAX
                }
            };
            let fx = part(get(dx - 1, dy), s, get(dx + 1, dy));
            let fy = part(get(dx, dy - 1), s, get(dx, dy + 1));
            v[by * bw + bx] = (dx as f32 + fx, dy as f32 + fy);
        }
    }
    Field {
        bw,
        bh,
        v: median(&v, bw, bh),
    }
}

/// Each vector the middle of those around it (a stray block follows its neighbours).
fn median(v: &[(f32, f32)], bw: usize, bh: usize) -> Vec<(f32, f32)> {
    let mut out = v.to_vec();
    let mut xs = Vec::with_capacity(9);
    let mut ys = Vec::with_capacity(9);
    for by in 0..bh {
        for bx in 0..bw {
            xs.clear();
            ys.clear();
            for y in by.saturating_sub(1)..=(by + 1).min(bh - 1) {
                for x in bx.saturating_sub(1)..=(bx + 1).min(bw - 1) {
                    xs.push(v[y * bw + x].0);
                    ys.push(v[y * bw + x].1);
                }
            }
            xs.sort_by(f32::total_cmp);
            ys.sort_by(f32::total_cmp);
            out[by * bw + bx] = (xs[xs.len() / 2], ys[ys.len() / 2]);
        }
    }
    out
}

/// `m` (`w` × `h`) carried as `f` says: each point takes the value of where
/// its content was (vectors between the blocks' centres).
pub fn warp(m: &[f32], w: usize, h: usize, f: &Field) -> Vec<f32> {
    if f.is_zero() {
        return m.to_vec();
    }
    let (kx, ky) = (LW as f32 / w as f32, LH as f32 / h as f32);
    // A point's place among the blocks' centres: the two around, and how far.
    let along = |p: usize, k: f32, nb: usize| {
        let b = (((p as f32 + 0.5) * k) / BLOCK as f32 - 0.5).clamp(0.0, (nb - 1) as f32);
        let b0 = b as usize;
        (b0, (b0 + 1).min(nb - 1), b - b0 as f32)
    };
    let cols: Vec<_> = (0..w).map(|x| along(x, kx, f.bw)).collect();
    let sample = |x: f32, y: f32| {
        let x = x.clamp(0.0, (w - 1) as f32);
        let y = y.clamp(0.0, (h - 1) as f32);
        let (x0, y0) = (x as usize, y as usize);
        let (x1, y1) = ((x0 + 1).min(w - 1), (y0 + 1).min(h - 1));
        let (fx, fy) = (x - x0 as f32, y - y0 as f32);
        let top = m[y0 * w + x0] + (m[y0 * w + x1] - m[y0 * w + x0]) * fx;
        let bottom = m[y1 * w + x0] + (m[y1 * w + x1] - m[y1 * w + x0]) * fx;
        top + (bottom - top) * fy
    };
    let mut out = vec![0f32; w * h];
    for y in 0..h {
        let (b0, b1, t) = along(y, ky, f.bh);
        for (x, &(c0, c1, s)) in cols.iter().enumerate() {
            let q = [
                f.v[b0 * f.bw + c0],
                f.v[b0 * f.bw + c1],
                f.v[b1 * f.bw + c0],
                f.v[b1 * f.bw + c1],
            ];
            let i = y * w + x;
            if q.iter().all(|(a, b)| *a == 0.0 && *b == 0.0) {
                out[i] = m[i];
                continue;
            }
            let lerp = |a: f32, b: f32, k: f32| a + (b - a) * k;
            let dx = lerp(lerp(q[0].0, q[1].0, s), lerp(q[2].0, q[3].0, s), t) / kx;
            let dy = lerp(lerp(q[0].1, q[1].1, s), lerp(q[2].1, q[3].1, s), t) / ky;
            out[i] = sample(x as f32 + dx, y as f32 + dy);
        }
    }
    out
}

/// How still each point of `b` is since `a` (1 still, 0 moving), `LW` × `LH`.
pub fn stillness(a: &Luma, b: &Luma) -> Vec<f32> {
    let d: Vec<f32> = a.v.iter().zip(&b.v).map(|(a, b)| (a - b).abs()).collect();
    // The largest difference around each point (an edge that moves is moving on both sides).
    let mut out = vec![0f32; LW * LH];
    for y in 0..LH {
        for x in 0..LW {
            let mut m = 0f32;
            for yy in y.saturating_sub(1)..=(y + 1).min(LH - 1) {
                for xx in x.saturating_sub(1)..=(x + 1).min(LW - 1) {
                    m = m.max(d[yy * LW + xx]);
                }
            }
            out[y * LW + x] = 1.0 - ((m - 0.015) / 0.035).clamp(0.0, 1.0);
        }
    }
    out
}

/// A mask the AI gave: `w` × `h`, of the picture `luma`.
pub struct Fresh {
    pub alpha: Vec<f32>,
    pub w: usize,
    pub h: usize,
    pub luma: Luma,
}

/// The mask of each picture from the AI's, the newest carried to it.
#[derive(Default)]
pub struct Temporal {
    prev: Option<Luma>,
    out: Option<(Vec<f32>, usize, usize)>,
}

impl Temporal {
    /// The mask of the picture `now`, given the AI's newest if it came
    /// since (`fresh`), mixed with the one before where still as much as
    /// `steady` (0 to 100) says; none before the AI's first.
    pub fn step(
        &mut self,
        now: &Luma,
        fresh: Option<Fresh>,
        steady: f32,
    ) -> Option<(&[f32], usize, usize)> {
        // Carried along; with a new mask, only mixed where nothing moved: as it was.
        let carried = match (self.out.take(), &self.prev) {
            (Some((m, w, h)), Some(p)) if p.n != now.n && fresh.is_none() => {
                let f = field(p, now, Some(&near(&m, w, h)));
                Some((warp(&m, w, h, &f), w, h))
            }
            (out, _) => out,
        };
        let next = match fresh {
            Some(fr) => {
                let mut m = if fr.luma.n == now.n {
                    fr.alpha
                } else {
                    let f = field(&fr.luma, now, Some(&near(&fr.alpha, fr.w, fr.h)));
                    warp(&fr.alpha, fr.w, fr.h, &f)
                };
                let k = (steady.clamp(0.0, 100.0) / 100.0 * 0.8).min(0.8);
                match (&carried, &self.prev) {
                    (Some((c, w, h)), Some(p)) if (*w, *h) == (fr.w, fr.h) && k > 0.0 => {
                        let still = stillness(p, now);
                        blend(&mut m, c, &still, fr.w, fr.h, k);
                    }
                    _ => {}
                }
                Some((m, fr.w, fr.h))
            }
            None => carried,
        };
        self.out = next;
        self.prev = Some(now.clone());
        self.out.as_ref().map(|(m, w, h)| (m.as_slice(), *w, *h))
    }

    /// Forgets the people (another model, a long gap).
    pub fn reset(&mut self) {
        *self = Self::default();
    }
}

/// `m` mixed with `prev` by `k` where the picture is still (`still`, `LW` × `LH`).
pub fn blend(m: &mut [f32], prev: &[f32], still: &[f32], w: usize, h: usize, k: f32) {
    for y in 0..h {
        let sy = (y * LH / h).min(LH - 1);
        for x in 0..w {
            let s = still[sy * LW + (x * LW / w).min(LW - 1)];
            if s > 0.0 {
                let i = y * w + x;
                m[i] += (prev[i] - m[i]) * k * s;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A textured picture, its content moved by `(dx, dy)` points.
    fn scene(n: u64, dx: f32, dy: f32) -> Luma {
        let v = (0..LW * LH)
            .map(|i| {
                let (x, y) = ((i % LW) as f32 - dx, (i / LW) as f32 - dy);
                0.5 + 0.2 * (x * 0.37).sin() * (y * 0.23).cos() + 0.1 * ((x + 2.0 * y) * 0.11).sin()
            })
            .collect();
        Luma { n, v }
    }

    #[test]
    fn a_still_picture_has_no_motion() {
        let a = scene(1, 0.0, 0.0);
        let f = field(&a, &scene(2, 0.0, 0.0), None);
        assert!(f.is_zero());
    }

    #[test]
    fn a_moved_picture_is_followed_to_a_fraction_of_a_point() {
        let a = scene(1, 0.0, 0.0);
        let b = scene(2, 3.4, -2.0);
        let f = field(&a, &b, None);
        // Inside (the borders, and their neighbours, see what came in).
        let (bw, bh) = (f.bw, f.bh);
        for by in 2..bh - 2 {
            for bx in 2..bw - 2 {
                let (x, y) = f.v[by * bw + bx];
                // Its content was 3.4 points to the left, 2 below.
                assert!(
                    (x + 3.4).abs() < 0.35 && (y - 2.0).abs() < 0.35,
                    "{bx},{by}: {x},{y}"
                );
            }
        }
    }

    #[test]
    fn the_mask_follows_the_motion() {
        let (w, h) = (480, 270);
        // A square of people at 100..160 × 80..140 (points of 480 × 270).
        let mask = |ox: f32| -> Vec<f32> {
            (0..w * h)
                .map(|i| {
                    let (x, y) = ((i % w) as f32 - ox, (i / w) as f32);
                    if (100.0..160.0).contains(&x) && (80.0..140.0).contains(&y) {
                        1.0
                    } else {
                        0.0
                    }
                })
                .collect()
        };
        // The whole picture moved 4 points of 240 to the right: 8 of 480.
        let f = field(&scene(1, 0.0, 0.0), &scene(2, 4.0, 0.0), None);
        let out = warp(&mask(0.0), w, h, &f);
        let want = mask(8.0);
        let off = out
            .iter()
            .zip(&want)
            .filter(|(a, b)| (*a - *b).abs() > 0.5)
            .count();
        // At most the points of its two edges a point off.
        assert!(off <= 2 * 60, "{off} points off");
    }

    #[test]
    fn the_masks_are_mixed_only_where_nothing_moves() {
        let (w, h) = (LW, LH);
        let a = scene(1, 0.0, 0.0);
        // The right half moved.
        let mut b = a.clone();
        b.n = 2;
        for y in 0..LH {
            for x in LW / 2..LW {
                b.v[y * LW + x] += 0.3;
            }
        }
        let still = stillness(&a, &b);
        let mut m = vec![1.0; w * h];
        let prev = vec![0.0; w * h];
        blend(&mut m, &prev, &still, w, h, 0.5);
        // Left, still: half the one before; right, moving: the new one.
        assert!((m[20 * LW + 20] - 0.5).abs() < 1e-3, "{}", m[20 * LW + 20]);
        assert_eq!(m[20 * LW + LW - 20], 1.0);
    }

    #[test]
    fn between_two_masks_the_last_is_carried_not_held() {
        let (w, h) = (LW, LH);
        let square = |ox: usize| -> Vec<f32> {
            (0..w * h)
                .map(|i| {
                    if (40 + ox..80 + ox).contains(&(i % w)) && (40..80).contains(&(i / w)) {
                        1.0
                    } else {
                        0.0
                    }
                })
                .collect()
        };
        let mut t = Temporal::default();
        let f0 = scene(1, 0.0, 0.0);
        let first = t
            .step(
                &f0,
                Some(Fresh {
                    alpha: square(0),
                    w,
                    h,
                    luma: f0.clone(),
                }),
                60.0,
            )
            .unwrap()
            .0
            .to_vec();
        assert_eq!(first, square(0));
        // The next picture moved 3 points, no new mask: the square moved with it.
        let f1 = scene(2, 3.0, 0.0);
        let (out, _, _) = t.step(&f1, None, 60.0).unwrap();
        assert!(
            out[60 * w + 41] < 0.5 && out[60 * w + 82] > 0.5,
            "{} {}",
            out[60 * w + 41],
            out[60 * w + 82]
        );
        // A mask of an older picture comes: carried to this one.
        let f2 = scene(3, 6.0, 0.0);
        let (out, _, _) = t
            .step(
                &f2,
                Some(Fresh {
                    alpha: square(3),
                    w,
                    h,
                    luma: f1,
                }),
                0.0,
            )
            .unwrap();
        assert!(
            out[60 * w + 44] < 0.5 && out[60 * w + 85] > 0.5,
            "{} {}",
            out[60 * w + 44],
            out[60 * w + 85]
        );
    }
}
