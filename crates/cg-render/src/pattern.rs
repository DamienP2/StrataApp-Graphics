//! A test pattern laid over the frames of a channel, to check on the
//! output itself (a recording of the SDI, an NDI monitor) that every frame
//! goes out once, in turn, at an even pace.
//!
//! In a band at the top of the picture:
//! - a bar moving by a whole number of pixels each frame ([`STEP`], at
//!   1080 lines): from one frame to the next it moves by exactly that much;
//!   a frame shown twice holds it, a frame lost makes it jump twice as far;
//! - under it, a bar moving by a fraction of a pixel more each frame
//!   ([`FRACTION`]): its edge is sharp one frame in two, soft the other —
//!   what a scroll not set to whole pixels looks like;
//! - the number of the frame, in digits and as squares (binary, the low
//!   bit on the right): on a recording, it goes up by one at each frame.
//!
//! The number is the frame's place in the channel's line (frames are
//! numbered as their state is made), so it counts what the engine drew:
//! held on a grain the engine left empty, never passed.

use crate::Frame;

/// Pixels the first bar moves each frame, at 1080 lines (a whole number
/// of pixels at any size: the nearest).
pub const STEP: f32 = 8.0;
/// Pixels the second bar moves each frame, at 1080 lines (a whole number
/// and a half at any size).
pub const FRACTION: f32 = 2.5;
/// Squares of the number in binary.
pub const BITS: u32 = 24;

/// The band's layout for a picture `w` × `h`: everything in pixels.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Layout {
    /// Pixels a 1080-line pixel is.
    pub k: f32,
    pub band_h: u32,
    /// The bars: top, height, width; the track they move along (x0, length).
    pub bar_y: [u32; 2],
    pub bar_h: u32,
    pub bar_w: u32,
    pub track: (u32, u32),
    /// Pixels each bar moves a frame.
    pub step: [f32; 2],
    /// The squares: top, side, the left of the first (the high bit).
    pub bit_y: u32,
    pub bit: u32,
    pub bits_x: u32,
    /// The digits: top left, the size of a dot of their 3 × 5 shapes.
    pub digits: (u32, u32),
    pub dot: u32,
}

impl Layout {
    pub fn of(w: u32, h: u32) -> Layout {
        let k = h as f32 / 1080.0;
        let px = |v: f32| ((v * k).round() as u32).max(1);
        let band_h = px(132.0).min(h);
        let bit = px(14.0);
        Layout {
            k,
            band_h,
            bar_y: [px(8.0), px(48.0)],
            bar_h: px(32.0),
            bar_w: px(24.0),
            track: (0, w),
            step: [
                (STEP * k).round().max(1.0),
                ((FRACTION - 0.5) * k).round().max(1.0) + 0.5,
            ],
            bit_y: px(96.0),
            bit,
            bits_x: w.saturating_sub((BITS * (bit + px(4.0))) + px(16.0)),
            digits: (px(16.0), px(92.0)),
            dot: px(6.0),
        }
    }

    /// Where the left edge of bar `i` is at frame `n`, px (it goes round the track).
    pub fn bar_x(&self, i: usize, n: u64) -> f32 {
        let step = f64::from(self.step[i.min(1)]);
        let span = f64::from(self.track.1.max(1));
        // (In f64, the round taken off first: exact however long it runs.)
        self.track.0 as f32 + ((n as f64 * step) % span) as f32
    }
}

/// The digits 0 to 9, 3 dots wide and 5 high (a row a nibble, the left dot the high bit).
const DIGITS: [[u8; 5]; 10] = [
    [7, 5, 5, 5, 7],
    [2, 6, 2, 2, 7],
    [7, 1, 7, 4, 7],
    [7, 1, 7, 1, 7],
    [5, 5, 7, 1, 1],
    [7, 4, 7, 1, 7],
    [7, 4, 7, 5, 7],
    [7, 1, 1, 1, 1],
    [7, 5, 7, 5, 7],
    [7, 5, 7, 1, 7],
];

/// `frame` with the pattern of frame number `n` over it.
pub fn over(frame: &Frame, n: u64) -> Frame {
    let (w, h) = (frame.width, frame.height);
    let mut pm = crate::pool::pixmap(w, h);
    pm.data_mut().copy_from_slice(&frame.data);
    let l = Layout::of(w, h);
    let stride = w as usize * 4;
    let data = pm.data_mut();
    // An opaque rectangle, its left and right edges at fractions of a pixel
    // (covered in proportion).
    let mut rect = |x0: f32, y: u32, bw: f32, bh: u32, c: [u8; 3]| {
        let (x0, x1) = (x0.max(0.0), (x0 + bw).min(w as f32));
        if x1 <= x0 {
            return;
        }
        let (first, last) = (x0.floor() as usize, (x1.ceil() as usize).min(w as usize));
        for row in y.min(h)..(y + bh).min(h) {
            let line = &mut data[row as usize * stride..(row as usize + 1) * stride];
            for x in first..last {
                let cover = ((x as f32 + 1.0).min(x1) - (x as f32).max(x0)).clamp(0.0, 1.0);
                let a = (cover * 255.0).round() as u32;
                let p = &mut line[x * 4..x * 4 + 4];
                for (d, s) in p.iter_mut().zip([c[0], c[1], c[2], 255]) {
                    *d = ((u32::from(s) * a + u32::from(*d) * (255 - a) + 127) / 255) as u8;
                }
            }
        }
    };
    // The band: opaque black (the key shows it whole).
    rect(0.0, 0, w as f32, l.band_h, [0, 0, 0]);
    // The bars, going round the picture.
    for (i, c) in [[255, 255, 255], [255, 200, 0]].into_iter().enumerate() {
        let x = l.bar_x(i, n);
        rect(x, l.bar_y[i], l.bar_w as f32, l.bar_h, c);
        // Its end that passed the right edge comes in at the left.
        rect(x - l.track.1 as f32, l.bar_y[i], l.bar_w as f32, l.bar_h, c);
    }
    // The number in digits (8, the last ones).
    let (dx, dy) = l.digits;
    let digits = format!("{:08}", n % 100_000_000);
    for (i, ch) in digits.bytes().enumerate() {
        let shape = DIGITS[usize::from(ch - b'0')];
        let left = dx + i as u32 * l.dot * 4;
        for (r, bits) in shape.iter().enumerate() {
            for col in 0..3u32 {
                if bits & (4 >> col) != 0 {
                    rect(
                        (left + col * l.dot) as f32,
                        dy + r as u32 * l.dot,
                        l.dot as f32,
                        l.dot,
                        [255, 255, 255],
                    );
                }
            }
        }
    }
    // And in squares: white for a 1, grey for a 0 (each one is seen).
    let gap = l.bit + ((4.0 * l.k).round() as u32).max(1);
    for b in 0..BITS {
        let on = n >> (BITS - 1 - b) & 1 == 1;
        let c = if on { [255, 255, 255] } else { [64, 64, 64] };
        rect((l.bits_x + b * gap) as f32, l.bit_y, l.bit as f32, l.bit, c);
    }
    Frame {
        width: w,
        height: h,
        data: pm.take(),
        captured_at: frame.captured_at,
    }
}

/// The frame number read back from the squares of a picture with the
/// pattern (a recording checked by a program; the tests).
pub fn read_number(frame: &Frame) -> u64 {
    let l = Layout::of(frame.width, frame.height);
    let gap = l.bit + ((4.0 * l.k).round() as u32).max(1);
    let y = l.bit_y + l.bit / 2;
    (0..BITS).fold(0, |n, b| {
        let x = l.bits_x + b * gap + l.bit / 2;
        let o = ((y * frame.width + x) * 4) as usize;
        n << 1 | u64::from(frame.data.get(o).is_some_and(|v| *v > 160))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The left edge of the white bar on its row, px.
    fn bar_left(f: &Frame, l: &Layout) -> Option<u32> {
        let y = l.bar_y[0] + l.bar_h / 2;
        (0..f.width).find(|x| f.data[((y * f.width + x) * 4) as usize] > 200)
    }

    /// From a frame to the next the bar moves by the same whole number of
    /// pixels, and the number goes up by one — whatever the picture's size.
    #[test]
    fn the_bar_moves_evenly_and_the_number_counts() {
        for (w, h) in [(1920u32, 1080u32), (1280, 720), (3840, 2160)] {
            let blank = Frame::blank(w, h);
            let l = Layout::of(w, h);
            let step = l.step[0] as u32;
            assert_eq!(
                l.step[0], step as f32,
                "a whole number of pixels at {h} lines"
            );
            assert_eq!(l.step[1].fract(), 0.5);
            let frames: Vec<Frame> = (1000..1012).map(|n| over(&blank, n)).collect();
            for (i, f) in frames.iter().enumerate() {
                assert_eq!(read_number(f), 1000 + i as u64);
            }
            let at: Vec<u32> = frames.iter().map(|f| bar_left(f, &l).unwrap()).collect();
            assert!(at.windows(2).all(|p| p[1] == p[0] + step), "{at:?}");
            assert_eq!(
                step,
                [8, 5, 16][[1080, 720, 2160].iter().position(|x| *x == h).unwrap()]
            );
            // The band is opaque (it is keyed whole); the rest is the frame.
            let f = &frames[0];
            assert!(f.data[..(l.band_h * w * 4) as usize]
                .as_chunks::<4>()
                .0
                .iter()
                .all(|p| p[3] == 255));
            assert!(f.data[(l.band_h * w * 4) as usize..]
                .iter()
                .all(|b| *b == 0));
        }
    }

    /// The bar goes round: past the right edge it comes in at the left,
    /// and its place is exact after days on air.
    #[test]
    fn the_bar_goes_round() {
        let l = Layout::of(1920, 1080);
        assert_eq!(l.bar_x(0, 0), 0.0);
        assert_eq!(l.bar_x(0, 239), 1912.0);
        assert_eq!(l.bar_x(0, 240), 0.0);
        // Ten days at 50 frames a second.
        let n = 43_200_000u64;
        assert_eq!(l.bar_x(0, n), ((n % 240) * 8) as f32);
        // The other one moves by half pixels.
        assert_eq!(l.bar_x(1, 1), 2.5);
        assert_eq!(l.bar_x(1, 2), 5.0);
        let (a, b) = (
            over(&Frame::blank(1920, 1080), 1),
            over(&Frame::blank(1920, 1080), 2),
        );
        let edge = |f: &Frame, x: u32| f.data[(((l.bar_y[1] + 2) * 1920 + x) * 4) as usize];
        // At 2.5: its first pixel half covered; at 5.0: whole.
        assert!((120..=135).contains(&edge(&a, 2)) && edge(&a, 3) == 255);
        assert_eq!((edge(&b, 4), edge(&b, 5)), (0, 255));
    }
}
