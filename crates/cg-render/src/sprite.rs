//! Layers kept drawn (sprites), so that a layer whose picture does not
//! change is drawn once and laid on the frame after that.
//!
//! A step of a frame (a layer's own drawing, or a layer with its children
//! under a drop shadow) whose picture does not depend on time
//! (`cache::Motion`, not `Moving`) is drawn on a picture of its own, in
//! device pixels without the whole-pixel part of its position, and that
//! picture is laid on the frame at its position, with its opacity, through
//! its clip. The next frames lay the same picture again while nothing of
//! the layer changed (its values, text, data, the motion key…); a slide, a
//! fade, a graphic coming in under a static one: the layer is not drawn
//! again, only laid. At rest the fraction of its position is drawn into the
//! picture, so the frame is the one of drawing the layer straight; while
//! its geometry animates, the picture is laid at the fraction (bilinear)
//! and made at the output scale only, so one picture serves the whole
//! move. Frames are the same whichever renderer draws them: the choice
//! never depends on what a renderer kept, only on the scene.
//!
//! A layer drawing outside its box by more than the margin (the ring of the
//! picture touched) is drawn straight, as before, and remembered so.

use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::sync::{Arc, Mutex};

use tiny_skia::Pixmap;

/// Memory for the sprites of one picture, beyond which the least recently
/// used go. Nothing else drops a sprite: a graphic taken again, however
/// long after, is laid from the sprites of the last time.
const MAX_BYTES: usize = 256 << 20;
/// Sprites kept for one layer of one graphic, drawn from different keys:
/// the old and the new values of a cross-fade, the last few texts, and
/// each frame of a value that animates (a bar growing as the graphic
/// comes in: the graphic taken again plays them from here) — as many as
/// `KEYS`, within `SLOT_BYTES` beyond the last `KEYS_MIN`.
const KEYS: usize = 64;
const KEYS_MIN: usize = 3;
const SLOT_BYTES: usize = 24 << 20;

pub(crate) struct Sprite {
    /// The picture; None: the layer draws out of its margin, drawn straight.
    pub pm: Option<Arc<Pixmap>>,
    /// Where the picture's (0, 0) is, in device pixels less the whole-pixel
    /// part of the layer's position.
    pub x: i32,
    pub y: i32,
    /// What it was drawn from.
    pub key: u64,
    used: u64,
}

impl Sprite {
    fn bytes(&self) -> usize {
        self.pm.as_ref().map_or(0, |p| p.data().len())
    }
}

/// The sprites kept, by graphic and layer.
#[derive(Default)]
struct Kept {
    map: HashMap<(u64, u64), Vec<Sprite>>,
    bytes: usize,
    tick: u64,
}

/// The sprites of a picture, shared by the renderers drawing its frames
/// (the engine's render threads, and the one drawing a graphic ahead of
/// its take): what one drew, the others lay.
#[derive(Clone, Default)]
pub struct Shared(Arc<Mutex<Kept>>);

impl Shared {
    pub fn new() -> Shared {
        Shared::default()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Kept> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// For a frame being drawn: never waited for (`pool::lock_briefly`).
    fn briefly(&self) -> Option<std::sync::MutexGuard<'_, Kept>> {
        crate::pool::lock_briefly(&self.0)
    }

    /// Bytes of the pictures kept (measures).
    pub fn bytes(&self) -> usize {
        self.lock().bytes
    }
}

/// A layer's definition as last hashed at an address.
struct Def {
    /// The data of the graphic it was laid out for, hashed.
    of: u64,
    id: Box<str>,
    hash: u64,
    named: Arc<[String]>,
}

/// The sprites a renderer lays and makes (its own, unless shared).
#[derive(Default)]
pub(crate) struct Sprites {
    kept: Shared,
    /// Layer definitions hashed (`Layer` as JSON), by address, with the
    /// layer's id and the data of the graphic it was laid out for (another
    /// id or other data: another layer stands at the address); made again
    /// now and then all the same. With it, the fields the definition
    /// names (`{{field}}`).
    defs: HashMap<usize, Def>,
    frames: u64,
    /// Sprites drawn and laid again (tests, measures).
    pub made: u64,
    pub found: u64,
}

impl Sprites {
    /// Lays and makes the sprites of `shared` from now on.
    pub fn share(&mut self, shared: &Shared) {
        self.kept = shared.clone();
    }

    /// A frame begins.
    pub fn frame(&mut self) {
        self.frames += 1;
        if self.frames.is_multiple_of(100) {
            self.defs.clear();
        }
        if let Some(mut k) = self.kept.briefly() {
            k.tick += 1;
        }
    }

    pub fn clear(&mut self) {
        let mut k = self.kept.lock();
        k.map.clear();
        k.bytes = 0;
        drop(k);
        self.defs.clear();
    }

    /// A layer's definition, hashed; and the fields of the graphic's data
    /// it names (`{{field}}`, as `cg_core::anim::interpolate_text` reads
    /// them): what it shows of the data.
    /// `of`: the data of the graphic the layer is laid out for (its
    /// template's settings and lists follow it).
    pub fn def(&mut self, layer: &cg_core::Layer, of: u64) -> (u64, Arc<[String]>) {
        let at = layer as *const cg_core::Layer as usize;
        if let Some(d) = self.defs.get(&at) {
            if d.of == of && *d.id == *layer.id {
                return (d.hash, d.named.clone());
            }
        }
        let json = serde_json::to_string(layer).unwrap_or_default();
        let mut k = Key::new();
        k.add(json.as_bytes());
        let made = (k.finish(), Arc::<[String]>::from(named_fields(&json)));
        let def = Def {
            of,
            id: layer.id.as_str().into(),
            hash: made.0,
            named: made.1.clone(),
        };
        self.defs.insert(at, def);
        made
    }

    fn id(layer: &str) -> u64 {
        let mut k = Key::new();
        k.add(layer);
        k.finish()
    }

    /// The sprite of (`item`, `layer`) made from `key`, if kept: its
    /// picture (None: the layer is drawn straight) and where it goes.
    pub fn get(
        &mut self,
        item: u64,
        layer: &str,
        key: u64,
    ) -> Option<(Option<Arc<Pixmap>>, i32, i32)> {
        let mut k = self.kept.briefly()?;
        let tick = k.tick;
        let s = k
            .map
            .get_mut(&(item, Self::id(layer)))?
            .iter_mut()
            .find(|s| s.key == key)?;
        s.used = tick;
        self.found += 1;
        Some((s.pm.clone(), s.x, s.y))
    }

    /// Keeps a sprite just made (or the knowledge that the layer is drawn
    /// straight); the picture as kept.
    pub fn put(
        &mut self,
        item: u64,
        layer: &str,
        key: u64,
        pm: Option<Pixmap>,
        x: i32,
        y: i32,
    ) -> Option<Arc<Pixmap>> {
        let pm = pm.map(Arc::new);
        let slot = (item, Self::id(layer));
        self.made += 1;
        let Some(mut guard) = self.kept.briefly() else {
            return pm;
        };
        let k = &mut *guard;
        let tick = k.tick;
        let mut freed = 0;
        let of = k.map.entry(slot).or_default();
        // Made by another renderer meanwhile: that one stays.
        of.retain(|s| {
            if s.key == key {
                freed += s.bytes();
            }
            s.key != key
        });
        let len = pm.as_ref().map_or(0, |p| p.data().len());
        let mut held: usize = of.iter().map(Sprite::bytes).sum::<usize>() + len;
        while of.len() >= KEYS || (of.len() >= KEYS_MIN && held > SLOT_BYTES) {
            let oldest = (0..of.len()).min_by_key(|i| of[*i].used).unwrap_or(0);
            let gone = of.remove(oldest).bytes();
            freed += gone;
            held -= gone;
        }
        of.push(Sprite {
            pm: pm.clone(),
            x,
            y,
            key,
            used: tick,
        });
        k.bytes = k.bytes + len - freed;
        if k.bytes > MAX_BYTES {
            // The least recently used go until it fits (never this one).
            let mut by_age: Vec<((u64, u64), u64, u64)> = k
                .map
                .iter()
                .flat_map(|(at, v)| v.iter().map(|s| (*at, s.key, s.used)))
                .filter(|(at, sk, _)| !(*at == slot && *sk == key))
                .collect();
            by_age.sort_by_key(|(_, _, used)| *used);
            for (at, sk, _) in by_age {
                if k.bytes <= MAX_BYTES {
                    break;
                }
                if let Some(v) = k.map.get_mut(&at) {
                    if let Some(i) = v.iter().position(|s| s.key == sk) {
                        k.bytes -= v.remove(i).bytes();
                    }
                    if v.is_empty() {
                        k.map.remove(&at);
                    }
                }
            }
        }
        pm
    }
}

/// The fields `text` names between `{{` and `}}`, each once.
fn named_fields(text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut rest = text;
    while let Some(start) = rest.find("{{") {
        let after = &rest[start + 2..];
        let Some(end) = after.find("}}") else {
            break;
        };
        let key = after[..end].trim();
        if !out.iter().any(|k| k == key) {
            out.push(key.to_string());
        }
        rest = &after[end + 2..];
    }
    out
}

/// A hasher for the keys (what a sprite is drawn from).
pub(crate) struct Key(std::collections::hash_map::DefaultHasher);

impl Key {
    pub fn new() -> Key {
        Key(std::collections::hash_map::DefaultHasher::new())
    }
    pub fn add<T: Hash + ?Sized>(&mut self, v: &T) -> &mut Key {
        v.hash(&mut self.0);
        self
    }
    pub fn f32(&mut self, v: f32) -> &mut Key {
        self.add(&v.to_bits())
    }
    pub fn f64(&mut self, v: f64) -> &mut Key {
        self.add(&v.to_bits())
    }
    pub fn finish(&self) -> u64 {
        self.0.finish()
    }
}

/// True when a pixel of the outer ring of `pm` is not transparent: the
/// drawing reached the edge, so it may go on beyond it. `sides`: which of
/// left, top, right, bottom to look at (a side cut by the frame does not
/// matter).
pub(crate) fn touches_edge(pm: &Pixmap, sides: [bool; 4]) -> bool {
    let (w, h) = (pm.width() as usize, pm.height() as usize);
    if w < 3 || h < 3 {
        return true;
    }
    let d = pm.data();
    let row_has = |y: usize| {
        d[y * w * 4..(y + 1) * w * 4]
            .as_chunks::<4>()
            .0
            .iter()
            .any(|p| p[3] != 0)
    };
    if (sides[1] && row_has(0)) || (sides[3] && row_has(h - 1)) {
        return true;
    }
    (1..h - 1).any(|y| {
        (sides[0] && d[(y * w) * 4 + 3] != 0) || (sides[2] && d[(y * w + w - 1) * 4 + 3] != 0)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_sprite_is_found_by_its_key_however_long_after() {
        let mut s = Sprites::default();
        s.frame();
        s.put(0, "a", 7, Some(Pixmap::new(4, 4).unwrap()), 1, 2);
        assert!(s
            .get(0, "a", 7)
            .is_some_and(|(p, x, y)| p.is_some() && x == 1 && y == 2));
        assert!(s.get(0, "a", 8).is_none());
        // Kept while the project is loaded: not forgotten after a while.
        for _ in 0..10_000 {
            s.frame();
        }
        assert!(s.get(0, "a", 7).is_some());
        // Many keys a layer (the values of a cross-fade, the frames of a
        // value that animates), the least recently used gone beyond.
        for key in 8..8 + KEYS as u64 {
            s.frame();
            s.put(0, "a", key, Some(Pixmap::new(4, 4).unwrap()), 0, 0);
        }
        assert!(s.get(0, "a", 7).is_none());
        assert!(s.get(0, "a", 8).is_some() && s.get(0, "a", 10).is_some());
        assert_eq!(s.kept.bytes(), KEYS * 64);
        // Big ones: the last few only.
        for key in 100..110u64 {
            s.frame();
            s.put(1, "big", key, Some(Pixmap::new(2048, 1024).unwrap()), 0, 0);
        }
        assert!(s.get(1, "big", 109).is_some() && s.get(1, "big", 107).is_some());
        assert!(s.get(1, "big", 106).is_none());
        s.clear();
        assert_eq!(s.kept.bytes(), 0);
    }

    /// What one renderer drew, the renderers sharing its sprites lay; the
    /// same layer of another graphic is another sprite.
    #[test]
    fn the_fields_a_definition_names_are_found() {
        assert_eq!(
            named_fields(r#"{"text":"{{ name }} — {{title}}","fill":"{{name}}"}"#),
            ["name", "title"]
        );
        assert!(named_fields(r#"{"text":"no field {{"}"#).is_empty());
    }

    #[test]
    fn renderers_share_their_sprites() {
        let shared = Shared::new();
        let (mut a, mut b) = (Sprites::default(), Sprites::default());
        a.share(&shared);
        b.share(&shared);
        a.frame();
        a.put(1, "title", 7, Some(Pixmap::new(4, 4).unwrap()), 0, 0);
        b.frame();
        assert!(b.get(1, "title", 7).is_some());
        assert!(b.get(2, "title", 7).is_none());
        assert_eq!((a.made, b.found), (1, 1));
    }

    #[test]
    fn the_oldest_sprites_go_when_memory_is_full() {
        let mut s = Sprites::default();
        // 64 MB each: the fifth does not fit with the four before.
        for i in 0..5u64 {
            s.frame();
            s.put(i, "big", 1, Some(Pixmap::new(4096, 4096).unwrap()), 0, 0);
        }
        assert!(s.kept.bytes() <= MAX_BYTES);
        assert!(s.get(0, "big", 1).is_none());
        assert!(s.get(4, "big", 1).is_some() && s.get(1, "big", 1).is_some());
    }

    #[test]
    fn the_edge_ring_is_checked() {
        let mut pm = Pixmap::new(5, 5).unwrap();
        let all = [true; 4];
        assert!(!touches_edge(&pm, all));
        pm.pixels_mut()[2 * 5 + 2] =
            tiny_skia::PremultipliedColorU8::from_rgba(0, 0, 0, 255).unwrap();
        assert!(!touches_edge(&pm, all));
        pm.pixels_mut()[4 * 5 + 2] =
            tiny_skia::PremultipliedColorU8::from_rgba(0, 0, 0, 255).unwrap();
        assert!(touches_edge(&pm, all));
        assert!(!touches_edge(&pm, [true, true, true, false]));
    }
}
