//! FreeD (type D1), as the Sony BRC-AM7 and FR7 send it in UDP: one
//! 29-byte message a sample. Byte 0 is 0xD1, byte 1 the camera's number,
//! then pan, tilt and roll (signed 24 bits, 1/32768 of a degree), X, Y and
//! Z (signed 24 bits, 1/64 of a millimetre; Z up), zoom and focus (24 bits,
//! as the lens counts them), two spare bytes, and the checksum: 0x40 minus
//! the sum of the 28 bytes before, modulo 256. Big-endian.
//!
//! FreeD pans clockwise seen from above; OpenTrackIO (and
//! `cg_core::tracking`) the other way: the pan is turned round. The zoom
//! is brought to a focal length by the input's calibration
//! ([`crate::inputs::Zoom`]); the focus is kept as it comes (no distance).

use cg_core::tracking::CameraSample;

use crate::inputs::Zoom;

/// The port listened on for FreeD when nothing else is set.
pub const PORT: u16 = 40000;
/// A D1 message's length.
pub const LEN: usize = 29;
/// The width of a 1.0-type sensor (the BRC-AM7's), mm: FreeD does not tell it.
pub const SENSOR_MM: f64 = 13.2;

/// A D1 message.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct D1 {
    /// The camera's number (set in its menu).
    pub camera: u8,
    /// Degrees, as FreeD counts them.
    pub pan: f64,
    pub tilt: f64,
    pub roll: f64,
    /// Metres.
    pub x: f64,
    pub y: f64,
    pub z: f64,
    /// As the lens counts them.
    pub zoom: u32,
    pub focus: u32,
}

/// The checksum of the bytes before it.
pub fn checksum(b: &[u8]) -> u8 {
    0x40u8.wrapping_sub(b.iter().fold(0u8, |a, x| a.wrapping_add(*x)))
}

fn s24(b: &[u8]) -> i32 {
    (i32::from(b[0]) << 24 | i32::from(b[1]) << 16 | i32::from(b[2]) << 8) >> 8
}

fn u24(b: &[u8]) -> u32 {
    u32::from(b[0]) << 16 | u32::from(b[1]) << 8 | u32::from(b[2])
}

/// A D1 message, when `p` is one and its checksum is right.
pub fn decode(p: &[u8]) -> Option<D1> {
    if p.len() != LEN || p[0] != 0xD1 || checksum(&p[..LEN - 1]) != p[LEN - 1] {
        return None;
    }
    let angle = |i: usize| f64::from(s24(&p[i..i + 3])) / 32768.0;
    let metres = |i: usize| f64::from(s24(&p[i..i + 3])) / 64.0 / 1000.0;
    Some(D1 {
        camera: p[1],
        pan: angle(2),
        tilt: angle(5),
        roll: angle(8),
        x: metres(11),
        y: metres(14),
        z: metres(17),
        zoom: u24(&p[20..23]),
        focus: u24(&p[23..26]),
    })
}

/// The focal length of a raw zoom: from the widest to the longest of the
/// calibration, in proportion (geometric: each step of the motor zooms by
/// the same ratio), held at the ends.
pub fn focal(z: &Zoom, raw: u32) -> f64 {
    let (a, b) = (f64::from(z.wide), f64::from(z.tele));
    let (fa, fb) = (z.wide_mm.max(0.1), z.tele_mm.max(0.1));
    if (b - a).abs() < 1.0 {
        return fa;
    }
    let k = ((f64::from(raw) - a) / (b - a)).clamp(0.0, 1.0);
    fa * (fb / fa).powf(k)
}

/// A D1 message as a sample of the camera.
pub fn sample(d: &D1, zoom: &Zoom) -> CameraSample {
    CameraSample {
        pan: -d.pan,
        tilt: d.tilt,
        roll: d.roll,
        focal: focal(zoom, d.zoom),
        x: d.x,
        y: d.y,
        z: d.z,
        ..Default::default()
    }
}

#[cfg(test)]
pub fn encode(d: &D1) -> Vec<u8> {
    let s = |v: f64| {
        let n = v.round() as i32;
        [(n >> 16) as u8, (n >> 8) as u8, n as u8]
    };
    let u = |v: u32| [(v >> 16) as u8, (v >> 8) as u8, v as u8];
    let mut p = vec![0xD1, d.camera];
    for a in [d.pan, d.tilt, d.roll] {
        p.extend(s(a * 32768.0));
    }
    for m in [d.x, d.y, d.z] {
        p.extend(s(m * 1000.0 * 64.0));
    }
    p.extend(u(d.zoom));
    p.extend(u(d.focus));
    p.extend([0, 0]);
    p.push(checksum(&p));
    p
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_d1_message_is_read() {
        // Camera 3: pan −90°, tilt +12.5°, roll 0, X 1 m, Y −2.5 m, Z 1.6 m, zoom 0x001234, focus 0x000800.
        let mut p = vec![0xD1, 3];
        p.extend([0xD3, 0x00, 0x00]); // −90 × 32768 = −2 949 120 = 0xD30000
        p.extend([0x06, 0x40, 0x00]); // 12.5 × 32768 = 409 600 = 0x064000
        p.extend([0x00, 0x00, 0x00]);
        p.extend([0x00, 0xFA, 0x00]); // 1 m = 64 000
        p.extend([0xFD, 0x8F, 0x00]); // −2.5 m = −160 000
        p.extend([0x01, 0x90, 0x00]); // 1.6 m = 102 400
        p.extend([0x00, 0x12, 0x34]);
        p.extend([0x00, 0x08, 0x00]);
        p.extend([0x00, 0x00]);
        p.push(checksum(&p));
        let d = decode(&p).unwrap();
        assert_eq!(d.camera, 3);
        assert_eq!((d.pan, d.tilt, d.roll), (-90.0, 12.5, 0.0));
        assert!((d.x - 1.0).abs() < 1e-9 && (d.y + 2.5).abs() < 1e-9 && (d.z - 1.6).abs() < 1e-9);
        assert_eq!((d.zoom, d.focus), (0x1234, 0x800));
        assert_eq!(encode(&d), p);
    }

    #[test]
    fn the_checksum_is_checked() {
        let d = D1 {
            camera: 1,
            pan: 12.25,
            tilt: -3.5,
            roll: 0.5,
            x: 0.0,
            y: 0.0,
            z: 1.2,
            zoom: 8000,
            focus: 100,
        };
        let p = encode(&d);
        // 0x40 minus the sum: the whole message sums to 0x40.
        assert_eq!(p.iter().fold(0u8, |a, x| a.wrapping_add(*x)), 0x40);
        assert_eq!(decode(&p), Some(d));
        let mut bad = p.clone();
        bad[4] ^= 0x10;
        assert!(decode(&bad).is_none());
        // Not D1, too short, too long.
        let mut other = p.clone();
        other[0] = 0xD0;
        other[28] = checksum(&other[..28]);
        assert!(decode(&other).is_none());
        assert!(decode(&p[..28]).is_none());
        assert!(decode(&[p.as_slice(), &[0]].concat()).is_none());
    }

    #[test]
    fn the_zoom_is_calibrated() {
        let z = Zoom::default();
        assert!((focal(&z, z.wide) - z.wide_mm).abs() < 1e-9);
        assert!((focal(&z, z.tele) - z.tele_mm).abs() < 1e-9);
        // Half way: the geometric middle; past the ends: held.
        let mid = focal(&z, (z.wide + z.tele) / 2);
        assert!((mid - (z.wide_mm * z.tele_mm).sqrt()).abs() < 1e-6);
        assert!((focal(&z, z.tele + 5000) - z.tele_mm).abs() < 1e-9);
        // Turned round: the pan; the rest as it comes.
        let d = decode(&encode(&D1 {
            camera: 1,
            pan: 10.0,
            tilt: 5.0,
            roll: 0.0,
            x: 0.5,
            y: 0.0,
            z: 1.5,
            zoom: z.wide,
            focus: 0,
        }))
        .unwrap();
        let s = sample(&d, &z);
        assert_eq!((s.pan, s.tilt, s.z), (-10.0, 5.0, 1.5));
        assert!((s.focal - z.wide_mm).abs() < 1e-9);
        // A calibration with both ends the same: the widest.
        let flat = Zoom { tele: z.wide, ..z };
        assert_eq!(focal(&flat, 99), flat.wide_mm);
    }
}
