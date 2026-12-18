//! Software render engine: turns resolved templates into RGBA frames.
//!
//! The renderer is CPU based (tiny-skia) so it runs headless on any server;
//! the scene evaluation is independent from the rasteriser so a GPU backend
//! (wgpu) can be added behind the same `Renderer` API.

// Drawing functions take the canvas, the box, the style and the time: many arguments by nature.
#![allow(clippy::too_many_arguments, clippy::type_complexity)]

mod cache;
mod mask;
pub mod pattern;
pub mod pool;
mod pseudo3d;
mod scaled;
pub mod sequence;
mod shadow;
pub mod slate;
mod sprite;
mod text;
mod wid;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::SystemTime;

use cg_core::anim::{interpolate_text, resolve_layer, Data, ResolvedLayer};
use cg_core::widgets::{self, clock_text, TimeCtx};
use cg_core::{
    ChannelState, Color, FontStyle, ImageFit, LayerKind, Project, Prop, Template, TextAlign, Value,
    VerticalAlign,
};
use tiny_skia::{FillRule, Mask, Paint, PathBuilder, Pixmap, PixmapPaint, Rect, Stroke, Transform};

pub use cache::FrameCache;
pub use sprite::Shared as SharedSprites;
pub use text::{fonts_changed, FontFamily, FontStore, BUNDLED_FONTS};
pub use wid::qrcode::qr_modules_ec;

/// QR modules of `content` (row-major, true = dark) and the side length,
/// shared with the HTML5 renderer so both draw the same code.
pub fn qr_modules(content: &str) -> Option<(usize, Vec<bool>)> {
    let code =
        qrcode::QrCode::with_error_correction_level(content.as_bytes(), qrcode::EcLevel::M).ok()?;
    Some((
        code.width(),
        code.to_colors()
            .into_iter()
            .map(|c| c == qrcode::Color::Dark)
            .collect(),
    ))
}

/// A picture as JPEG (previews of the live inputs), at most `max_width` wide.
pub fn jpeg(pm: &Pixmap, max_width: u32, quality: u8) -> Option<Vec<u8>> {
    let (w, h) = (pm.width(), pm.height());
    let k = (max_width as f32 / w.max(1) as f32).min(1.0);
    let (tw, th) = (
        ((w as f32 * k).round() as u32).max(1),
        ((h as f32 * k).round() as u32).max(1),
    );
    let small;
    let src = if k < 1.0 {
        let mut out = Pixmap::new(tw, th)?;
        out.draw_pixmap(
            0,
            0,
            pm.as_ref(),
            &PixmapPaint {
                quality: tiny_skia::FilterQuality::Bilinear,
                ..Default::default()
            },
            Transform::from_scale(k, k),
            None,
        );
        small = out;
        &small
    } else {
        pm
    };
    // Over black, without alpha.
    let rgb: Vec<u8> = src
        .data()
        .as_chunks::<4>()
        .0
        .iter()
        .flat_map(|p| [p[0], p[1], p[2]])
        .collect();
    let mut out = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, quality)
        .encode(
            &rgb,
            src.width(),
            src.height(),
            image::ExtendedColorType::Rgb8,
        )
        .ok()?;
    Some(out)
}

/// A rendered video frame, RGBA 8-bit **premultiplied** alpha.
#[derive(Clone)]
pub struct Frame {
    pub width: u32,
    pub height: u32,
    pub data: Vec<u8>,
    /// Wall-clock time the frame was produced (drives RTP timestamps).
    pub captured_at: SystemTime,
}

/// Its buffer goes back to the pool, for the next frame (`pool`).
impl Drop for Frame {
    fn drop(&mut self) {
        pool::give(std::mem::take(&mut self.data));
    }
}

impl Frame {
    pub fn blank(width: u32, height: u32) -> Self {
        Self {
            width,
            height,
            data: vec![0; (width * height * 4) as usize],
            captured_at: SystemTime::now(),
        }
    }

    /// Encodes as PNG (straight alpha), for previews and thumbnails.
    pub fn to_png(&self) -> Vec<u8> {
        let pm = Pixmap::from_vec(
            self.data.clone(),
            tiny_skia::IntSize::from_wh(self.width, self.height).unwrap(),
        );
        pm.and_then(|p| p.encode_png().ok()).unwrap_or_default()
    }
}

/// The pictures of the live video inputs (cg-server), for the Video widget.
pub trait LiveInputs: Send + Sync {
    /// The latest picture of an input (premultiplied RGBA), if it has one.
    fn picture(&self, id: &str) -> Option<Arc<Pixmap>>;

    /// The picture of an input for the frame of the instant `at_ms` (Unix
    /// ms): the same for the same instant whenever the frame is drawn, the
    /// next one for the next frame. The latest, for those that do not know.
    fn picture_at(&self, id: &str, at_ms: f64) -> Option<Arc<Pixmap>> {
        let _ = at_ms;
        self.picture(id)
    }
}

pub struct Renderer {
    fonts: FontStore,
    font_generation: u64,
    assets_dir: PathBuf,
    /// The pictures met, decoded (shared with the other renderers: `DECODED`).
    images: HashMap<String, Option<Arc<Pixmap>>>,
    live: Option<Arc<dyn LiveInputs>>,
    /// How long before they are shown the frames are drawn, ms (`set_live_lead`).
    live_lead: f64,
    /// The instant the live inputs are shown at in the frame being drawn
    /// (Unix ms); none: their latest picture (thumbnails).
    live_at: Option<f64>,
    /// Frames kept and layouts remembered (off: everything drawn from scratch).
    caching: bool,
    /// Bumped when the pictures are read again (`invalidate_assets`).
    assets_generation: u64,
    /// A web picture was asked for while drawing and is not there yet: the
    /// frame shows without it and is not kept.
    pending: bool,
    /// The frame being drawn, step by step (see `cache`).
    steps: Steps,
    /// A frame-sized picture for the drop shadows (cleared before each use).
    scratch: Option<Pixmap>,
    /// A frame-sized picture for the folders laid faded (`draw_faded`),
    /// kept transparent between uses.
    faded: Option<Pixmap>,
    /// Pictures kept scaled to the size they are drawn at (see `scaled`).
    scaled: scaled::Scaled,
    /// Masks kept from frame to frame (faded zones, `mask::Kept`).
    masks: mask::Kept,
    /// A frame-sized picture for the graphics drawn over what moves
    /// (`cache::top_item`), kept cleared between frames.
    over: Option<Pixmap>,
    /// Layers kept drawn (`sprite`).
    sprites: sprite::Sprites,
    /// Scale of the output over the project (sprites of moving layers).
    root_scale: f32,
    /// Drawing a sprite (no sprite inside one, pictures at their best).
    in_sprite: bool,
    /// Asking how the picture of a layer's step depends on time, for its
    /// sprite: the crawl or step moving it (or a group it is in) only places
    /// that picture (`slides`).
    sprite_root: Option<String>,
    /// Drawing a mask folder's mask alone (its layer id): only it is drawn among the folder's children.
    mask_only: Option<String>,
    /// Sprites off: every layer drawn straight (to compare, to measure).
    sprites_on: bool,
    /// Where the people the camera sees are not (`Track::behind`), at the
    /// frame's size, kept for the frame's other layers (by the address of
    /// those people, the same through a frame).
    behind: Option<(usize, Mask)>,
    /// The pictures a second of the channel drawn for (fields, interlaced)
    /// and whether it is interlaced: rolls set to whole pixels a frame
    /// follow it. None (thumbnails, previews): speeds as typed.
    rate: Option<(f64, bool)>,
    /// Whose frames these are: the widgets' memories from frame to frame
    /// (a counter's transitions) are this picture's alone. Unique to this
    /// renderer unless set (the render threads of one picture share theirs).
    scope: String,
}

/// Where a frame being drawn is, in its steps (see `cache`).
#[derive(Default)]
struct Steps {
    /// Planning: the steps met so far (None while drawing).
    plan: Option<Vec<cache::Op>>,
    /// Planning: the graphic on air the steps belong to.
    item: usize,
    /// Planning: inside a Lottie group the operator controls (its own clock).
    clocked: u32,
    /// Drawing: the steps of the plan (empty: the frame is drawn whole).
    ops: Vec<cache::Op>,
    /// Drawing: the step reached.
    at: usize,
    /// Drawing: the steps already in the picture.
    skip: usize,
    /// Drawing: the picture before this step is kept.
    keep: Option<(usize, Option<Pixmap>)>,
    /// Inside a step drawn as one (a drop shadow, a cross-fade).
    whole: u32,
    /// Drawing a layer in two steps (`sub_step`) whose first one is in the
    /// picture already: the widget draws only the second.
    under: bool,
    /// Drawing a layer in two steps: its second one not begun yet.
    split: bool,
    /// Values sliding or turning over (the layers showing them drawn
    /// moved in their box, twice): no sprites.
    fading: bool,
    /// Drawing the sprite of a layer drawn in two steps: its first only.
    base_only: bool,
    /// Values sliding or turning over in the layers showing them.
    anim: Option<ValueAnim>,
}

/// The layers showing values a data source changed, moving in their box
/// (`ValueChange::Slide`, `Flip`), by layer id: how and how far (eased, 0 → 1).
/// `old`: the pass drawing them with the old values (only them).
struct ValueAnim {
    layers: HashMap<String, (cg_core::ValueChange, f32)>,
    old: bool,
}

/// Where a layer showing a changing value is drawn (`h` its height), or
/// nowhere (turned edge on).
fn value_tf(
    tf: Transform,
    kind: cg_core::ValueChange,
    e: f32,
    old: bool,
    h: f32,
) -> Option<Transform> {
    match kind {
        cg_core::ValueChange::Slide => {
            Some(tf.pre_translate(0.0, if old { -e * h } else { (1.0 - e) * h }))
        }
        cg_core::ValueChange::Flip => {
            let s = if old { 1.0 - 2.0 * e } else { 2.0 * e - 1.0 };
            (s > 0.001).then(|| {
                tf.pre_translate(0.0, h / 2.0)
                    .pre_scale(1.0, s)
                    .pre_translate(0.0, -h / 2.0)
            })
        }
        _ => Some(tf),
    }
}

/// Values of the layers changed by a template's logic graph, by layer id.
type Logic = HashMap<String, std::collections::BTreeMap<Prop, Value>>;

/// `data` with the results of the calculations its Logic shows in texts
/// (`cg_core::logic::with_outputs`).
fn with_calculations<'a>(
    data: std::borrow::Cow<'a, cg_core::anim::Data>,
    t: &Template,
    frame: f64,
    clock: cg_core::logic::Clock,
) -> std::borrow::Cow<'a, cg_core::anim::Data> {
    match cg_core::logic::with_outputs(t, frame, &data, clock) {
        Some(d) => std::borrow::Cow::Owned(d),
        None => data,
    }
}

/// `data` with the presence on air (0 → 1) of the graphics its Logic reads
/// (« On air » nodes): see `cg_core::logic::on_air_key`.
fn with_presence<'a, 'b>(
    data: std::borrow::Cow<'a, cg_core::anim::Data>,
    t: &Template,
    project: &Project,
    items: impl Iterator<Item = &'b cg_core::playout::PlayoutItem> + Clone,
    fps: f64,
) -> std::borrow::Cow<'a, cg_core::anim::Data> {
    let logic = cg_core::logic::current(&t.logic);
    let watched = cg_core::logic::on_air_watched(&logic);
    if watched.is_empty() {
        return data;
    }
    let mut d = data.into_owned();
    for (id, transition) in watched {
        let k = cg_core::playout::presence(items.clone(), project, id, transition, fps);
        d.insert(cg_core::logic::on_air_key(id), format!("{k:.4}"));
    }
    std::borrow::Cow::Owned(d)
}

/// A graphic on air, prepared for drawing only when it is drawn (or planned).
struct OnAir<'p> {
    layer: u32,
    item: &'p cg_core::PlayoutItem,
    /// The graphic replaced in its zone, going under the new one.
    going: bool,
    /// Below 1: the graphic replaced in a « Fade » zone, fading out under the
    /// new one, or fading in or out the way a Logic said (« How… »).
    alpha: f32,
    /// Sliding in or out (« How… »): its offset, in frame widths and heights.
    dx: f32,
    dy: f32,
    template: &'p Template,
    /// Laid out for the format, with the operator's settings.
    set: std::cell::OnceCell<std::borrow::Cow<'p, Template>>,
    logic: std::cell::OnceCell<Logic>,
    /// What the graphic's state is drawn from (`sprite`), hashed
    /// (`item_key`, `full_key`, `data_key`).
    key: std::cell::OnceCell<(u64, u64, u64)>,
    /// Its data as shown now (values counting on their way).
    data: std::borrow::Cow<'p, Data>,
}

/// A graphic on air, hashed for the sprites of the layers that read only
/// their own values and texts (a text, a shape, a folder): its template,
/// and the properties a Logic changed (« Animate a property »). Its data
/// is not in it: such a layer's sprite follows the fields it shows
/// (`Renderer::sprite_key`), so one field changed does not draw the others
/// again.
fn item_key(item: &cg_core::PlayoutItem) -> u64 {
    let mut k = sprite::Key::new();
    k.add(&item.template_id);
    if !item.tweaks.is_empty() {
        k.add(&serde_json::to_string(&item.tweaks).unwrap_or_default());
    }
    k.finish()
}

/// A graphic on air, hashed for the sprites of its widgets (they read its
/// data and their states as they please): [`item_key`], `data`, the widget
/// states and clocks — its timeline frame and age aside, which the layers'
/// values and motion keys carry.
fn full_key(item: &cg_core::PlayoutItem, data: &Data) -> u64 {
    let mut k = sprite::Key::new();
    k.add(&item_key(item)).add(data);
    k.add(&serde_json::to_string(&item.widgets).unwrap_or_default());
    k.add(&serde_json::to_string(&item.clocks).unwrap_or_default());
    k.finish()
}

fn data_key(data: &Data) -> u64 {
    let mut k = sprite::Key::new();
    k.add(data);
    k.finish()
}

/// [`item_key`], [`full_key`] and the data hashed, of a graphic shown with `data`.
fn keys_of(item: &cg_core::PlayoutItem, data: &Data) -> (u64, u64, u64) {
    (item_key(item), full_key(item, data), data_key(data))
}

/// Which graphic a sprite is of, whatever else is on air (a graphic taken
/// or cleared on another layer leaves it alone): its playout layer, its
/// template, and whether it is the one going.
fn item_slot(layer: u32, template: &str, going: bool) -> u64 {
    let mut k = sprite::Key::new();
    k.add(&layer).add(template).add(&going);
    k.finish()
}

/// Layers whose picture comes from their own values, their text and the
/// fields their definition names (`{{field}}`), nothing else of the graphic.
fn reads_own_fields(kind: &LayerKind) -> bool {
    matches!(
        kind,
        LayerKind::Text { .. }
            | LayerKind::Rect { .. }
            | LayerKind::Ellipse { .. }
            | LayerKind::Polygon { .. }
            | LayerKind::Group { lottie: None, .. }
    )
}

/// `t` laid out for `format`, with the settings in `data`.
fn prepared<'p>(
    t: &'p Template,
    format: &str,
    data: &Data,
    frame: f64,
    clock: cg_core::logic::Clock,
    fonts: &mut FontStore,
    shown: Option<Shown>,
) -> std::borrow::Cow<'p, Template> {
    use std::borrow::Cow;
    let set = match t.in_format(format) {
        Cow::Borrowed(t) => t.with_settings(data),
        Cow::Owned(laid) => {
            let set = match laid.with_settings(data) {
                Cow::Owned(t) => Some(t),
                Cow::Borrowed(_) => None,
            };
            Cow::Owned(set.unwrap_or(laid))
        }
    };
    // The contents its Logic sets.
    let patched = match cg_core::logic::patched(&set, frame, data, clock) {
        Some(p) => Cow::Owned(p),
        None => set,
    };
    snapped(with_lists(patched, data, fonts), shown)
}

/// Where the frames are shown: how many a second (fields, interlaced), how
/// many of its pixels a pixel of the project is, and whether it is interlaced.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Shown {
    rate: f64,
    scale: f64,
    interlaced: bool,
}

/// `t` with the crawls of its rolls set to whole pixels a frame
/// (`Roll::snap`) at the speed nearest theirs where it is shown: the rows
/// then move by whole pixels, as sharp on every frame
/// (`cg_core::lists::snapped_speed`). As it is when nothing says where.
fn snapped(
    t: std::borrow::Cow<'_, Template>,
    shown: Option<Shown>,
) -> std::borrow::Cow<'_, Template> {
    let Some(sh) = shown else {
        return t;
    };
    let period = |m: &cg_core::Motion| {
        let speed = m.distance / m.period;
        // Lines going up on an interlaced picture: an even number a field.
        let even = sh.interlaced && m.axis == cg_core::MotionAxis::Y;
        m.distance / cg_core::lists::snapped_speed(speed, sh.rate, sh.scale, even)
    };
    let whole = |m: &cg_core::Motion| {
        m.snap && m.kind == cg_core::MotionKind::Crawl && m.period > 0.0 && m.distance > 0.0
    };
    if !t.layers.iter().any(|l| {
        l.motion
            .as_ref()
            .is_some_and(|m| whole(m) && period(m) != m.period)
    }) {
        return t;
    }
    let mut t = t.into_owned();
    for m in t.layers.iter_mut().filter_map(|l| l.motion.as_mut()) {
        if whole(m) {
            m.period = period(m);
        }
    }
    std::borrow::Cow::Owned(t)
}

/// `t` with its list folders' children repeated once per row of their list
/// (`cg_core::lists`).
fn with_lists<'p>(
    t: std::borrow::Cow<'p, Template>,
    data: &Data,
    fonts: &mut FontStore,
) -> std::borrow::Cow<'p, Template> {
    let mut measure = |l: &cg_core::Layer, s: &str| line_width(fonts, l, s, data);
    match cg_core::lists::expand(&t.layers, data, &mut measure) {
        Some(layers) => {
            let mut t = t.into_owned();
            t.layers = layers;
            std::borrow::Cow::Owned(t)
        }
        None => t,
    }
}

/// The width of `text` on one line in the font of the text layer `l` (its
/// size, letter spacing and case as set; other values from `data`), px.
fn line_width(fonts: &mut FontStore, l: &cg_core::Layer, text: &str, data: &Data) -> f64 {
    let LayerKind::Text {
        font_family,
        font_weight,
        uppercase,
        transform,
        ..
    } = &l.kind
    else {
        return 0.0;
    };
    let mut content = interpolate_text(text, data);
    if cg_core::rich::has_markup(&content) {
        content = cg_core::rich::plain(&content);
    }
    content = if *uppercase {
        content.to_uppercase()
    } else {
        transform.apply(&content)
    };
    let num = |p: Prop| {
        l.props
            .get(&p)
            .copied()
            .unwrap_or_else(|| cg_core::anim::layer_default(l, p))
            .as_number()
            .unwrap_or(0.0)
    };
    match fonts.font(font_family, *font_weight) {
        Some(f) if !content.is_empty() => text::text_width(
            &f,
            &content,
            num(Prop::FontSize) as f32,
            num(Prop::LetterSpacing) as f32,
        ) as f64,
        _ => 0.0,
    }
}

struct Ctx<'a> {
    template: &'a Template,
    frame: f64,
    data: &'a Data,
    time: TimeCtx<'a>,
    /// Values of the layers changed by the template's logic graph.
    logic: &'a Logic,
    /// The graphic on air (widget clocks the operator controls), and the
    /// project frame rate its ages are counted in.
    item: Option<&'a cg_core::PlayoutItem>,
    fps: f64,
    /// The project's language (texts without their own).
    lang: &'a str,
    /// The graphic on air, for the sprites: which one it is (`item_slot`),
    /// and its state hashed (`item_key`, `full_key`).
    item_slot: u64,
    item_key: u64,
    full_key: u64,
    /// Its data, hashed (its template is laid out for it: the settings,
    /// the rows of its lists).
    data_key: u64,
    /// The template fixed to the set: where its picture goes (its pose,
    /// moved as its camera sees the set now), and whether that camera moves
    /// it (drawn again on each frame); none: where it was designed.
    place: Option<(Option<Transform>, bool)>,
    /// The people its camera sees (its mask on): the whole template is cut
    /// where they are.
    people: Option<&'a cg_core::tracking::People>,
}

impl<'a> Ctx<'a> {
    /// The same at another frame (the layers of a Lottie group the operator controls).
    fn at_frame(&self, frame: f64) -> Ctx<'a> {
        Ctx {
            template: self.template,
            frame,
            data: self.data,
            time: self.time,
            logic: self.logic,
            item: self.item,
            fps: self.fps,
            lang: self.lang,
            item_slot: self.item_slot,
            item_key: self.item_key,
            full_key: self.full_key,
            data_key: self.data_key,
            place: self.place,
            people: self.people,
        }
    }

    /// Time inputs of one layer: its own clock when the operator controls it.
    fn time_for(&self, layer: &cg_core::Layer) -> TimeCtx<'_> {
        match self.item {
            Some(item) => TimeCtx {
                age_secs: item.layer_age(layer) / self.fps,
                ..self.time
            },
            None => self.time,
        }
    }
}

/// What drawing a step does (see `Renderer::enter_step`).
enum Enter {
    /// The step and its children are in the picture already.
    Done,
    /// The step is, some of its children may not be.
    Children,
    /// To draw.
    Draw,
}

/// The graphics of `frame` keyed over a live picture (the channel's
/// source): the picture scaled to fit the frame, centred on black, the
/// graphics laid over it. The frame is opaque.
pub fn over_live(frame: &Frame, live: &Pixmap) -> Frame {
    let (w, h) = (frame.width, frame.height);
    let mut pm = pool::pixmap(w, h);
    if (live.width(), live.height()) == (w, h) {
        pm.data_mut().copy_from_slice(live.data());
    } else {
        pm.data_mut()
            .copy_from_slice(fit_picture(live, w, h).data());
    }
    scaled::composite_bytes(&mut pm, &frame.data, w, h, 0, 0, 1.0, None);
    Frame {
        width: w,
        height: h,
        data: pm.take(),
        captured_at: frame.captured_at,
    }
}

/// `live` fitted into a `w` × `h` picture: scaled (bilinear) to fit,
/// centred on black. Rows are shared out over a few threads: a 720p
/// picture into 1080 takes a few milliseconds.
pub fn fit_picture(live: &Pixmap, w: u32, h: u32) -> Pixmap {
    let mut out = Pixmap::new(w.max(1), h.max(1)).expect("picture size");
    out.fill(tiny_skia::Color::BLACK);
    let (lw, lh) = (live.width() as usize, live.height() as usize);
    let k = (w as f64 / lw.max(1) as f64).min(h as f64 / lh.max(1) as f64);
    let (dw, dh) = (
        ((lw as f64 * k).round() as usize).min(w as usize),
        ((lh as f64 * k).round() as usize).min(h as usize),
    );
    if lw == 0 || lh == 0 || dw == 0 || dh == 0 {
        return out;
    }
    if (dw, dh) == (lw, lh) && (dw, dh) == (w as usize, h as usize) {
        out.data_mut().copy_from_slice(live.data());
        return out;
    }
    let (ox, oy) = ((w as usize - dw) / 2, (h as usize - dh) / 2);
    // Where each output column / row samples the source: the two pixels
    // around its centre and the weight of the second (in 1/256).
    let taps = |n_out: usize, n_in: usize| -> Vec<(usize, usize, u32)> {
        (0..n_out)
            .map(|i| {
                let x = ((i as f64 + 0.5) * n_in as f64 / n_out as f64 - 0.5).max(0.0);
                let a = (x as usize).min(n_in - 1);
                let b = (a + 1).min(n_in - 1);
                (a, b, ((x - a as f64) * 256.0) as u32)
            })
            .collect()
    };
    let (cols, rows) = (taps(dw, lw), taps(dh, lh));
    let src = live.data();
    let stride = w as usize * 4;
    let threads = std::thread::available_parallelism()
        .map_or(1, |n| n.get())
        .clamp(1, 4);
    let band = dh.div_ceil(threads);
    let body = &mut out.data_mut()[oy * stride..(oy + dh) * stride];
    std::thread::scope(|s| {
        for (t, part) in body.chunks_mut(band * stride).enumerate() {
            let (cols, rows) = (&cols, &rows);
            s.spawn(move || {
                // Source rows scaled across, kept while the next output row needs them.
                // (16-bit arithmetic all through: what SSE2 multiplies fast.)
                let mut cache: [(usize, Vec<u8>); 2] =
                    [(usize::MAX, vec![0; dw * 4]), (usize::MAX, vec![0; dw * 4])];
                let across = |y: usize, row: &mut Vec<u8>| {
                    let line = src[y * lw * 4..(y + 1) * lw * 4].as_chunks::<4>().0;
                    for (o, &(a, b, f)) in row.as_chunks_mut::<4>().0.iter_mut().zip(cols) {
                        let (pa, pb, f) = (line[a], line[b], f as u16);
                        for c in 0..4 {
                            o[c] = ((pa[c] as u16 * (256 - f) + pb[c] as u16 * f + 128) >> 8) as u8;
                        }
                    }
                };
                for (j, out_row) in part.chunks_mut(stride).enumerate() {
                    let (a, b, f) = rows[t * band + j];
                    // On one source row (the last one): that row alone.
                    let f = if a == b { 0 } else { f };
                    for (slot, y) in [(0, a), (1, b)]
                        .into_iter()
                        .take(if f == 0 { 1 } else { 2 })
                    {
                        if cache[slot].0 != y {
                            if let Some(other) = cache.iter().position(|(r, _)| *r == y) {
                                cache.swap(slot, other);
                            } else {
                                across(y, &mut cache[slot].1);
                                cache[slot].0 = y;
                            }
                        }
                    }
                    let (ra, rb, f) = (&cache[0].1, &cache[1].1, f as u16);
                    let g = 256 - f;
                    let dst = &mut out_row[ox * 4..(ox + dw) * 4];
                    if f == 0 {
                        dst.copy_from_slice(ra);
                        continue;
                    }
                    for ((d, &a), &b) in dst.iter_mut().zip(ra).zip(rb) {
                        *d = ((a as u16 * g + b as u16 * f + 128) >> 8) as u8;
                    }
                }
            });
        }
    });
    out
}

/// Output raster of a channel. Projects designed for another size are
/// scaled to fit (letterboxed) and their timelines are re-timed.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct OutputFormat {
    pub width: u32,
    pub height: u32,
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

impl Renderer {
    pub fn new(assets_dir: impl Into<PathBuf>) -> Self {
        let assets_dir = assets_dir.into();
        let fonts = FontStore::new(Some(&assets_dir.join("fonts")));
        Self {
            fonts,
            font_generation: text::font_generation(),
            assets_dir,
            images: HashMap::new(),
            live: None,
            live_lead: 0.0,
            live_at: None,
            caching: true,
            assets_generation: 0,
            pending: false,
            steps: Steps::default(),
            scratch: None,
            faded: None,
            scaled: Default::default(),
            over: None,
            masks: Default::default(),
            sprites: Default::default(),
            root_scale: 1.0,
            in_sprite: false,
            sprite_root: None,
            mask_only: None,
            sprites_on: true,
            behind: None,
            rate: None,
            scope: {
                static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
                format!(
                    "r{}",
                    NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
                )
            },
        }
    }

    /// The picture these frames are of: renderers drawing frames of the
    /// same picture (render threads) share what widgets remember between
    /// frames; any other renderer (thumbnails, previews) keeps its own.
    pub fn set_scope(&mut self, scope: impl Into<String>) {
        self.scope = scope.into();
    }

    /// See `set_scope`.
    pub(crate) fn scope(&self) -> &str {
        &self.scope
    }

    /// The frames are those of a channel of `rate` pictures a second
    /// (fields, when `interlaced`): the rolls set to whole pixels a frame
    /// (`Roll::snap`) go at the speed nearest theirs that moves them by
    /// whole pixels of the picture each frame.
    pub fn set_rate(&mut self, rate: f64, interlaced: bool) {
        self.rate = (rate > 0.0).then_some((rate, interlaced));
    }

    /// Caches on (the default) or off: with them off every frame is drawn
    /// whole, from scratch (to compare, and to measure).
    pub fn set_cache(&mut self, on: bool) {
        self.caching = on;
    }

    /// Sprites (layers kept drawn, `sprite`) on or off: off, every layer
    /// is drawn straight each frame (to compare, and to measure).
    pub fn set_sprites(&mut self, on: bool) {
        self.sprites_on = on;
    }

    /// Lays and makes the sprites of `shared` from now on: the renderers
    /// drawing the frames of one picture (the engine's render threads, the
    /// one drawing a graphic ahead of its take) share theirs, so that what
    /// one drew the others lay.
    pub fn share_sprites(&mut self, shared: &SharedSprites) {
        self.sprites.share(shared);
    }

    /// Sprites made and laid again so far (measures).
    pub fn sprite_counts(&self) -> (u64, u64) {
        (self.sprites.made, self.sprites.found)
    }

    /// Where the Video widget finds the pictures of the live inputs.
    pub fn set_live(&mut self, live: Arc<dyn LiveInputs>) {
        self.live = Some(live);
    }

    /// The picture of a live input for the frame being drawn: the one of
    /// its instant (a channel's frame), else the latest.
    pub fn live_picture(&self, id: &str) -> Option<Arc<Pixmap>> {
        let live = self.live.as_ref()?;
        match self.live_at {
            Some(at_ms) => live.picture_at(id, at_ms),
            None => live.picture(id),
        }
    }

    /// The frames are drawn `ms` before they are shown (a channel's render
    /// threads): a live input is then shown as it was that long before the
    /// frame's instant, a picture that exists when the frame is drawn.
    pub fn set_live_lead(&mut self, ms: f64) {
        self.live_lead = ms.max(0.0);
    }

    /// Picks up fonts added since the renderer was created.
    fn refresh_fonts(&mut self) {
        let g = text::font_generation();
        if g != self.font_generation {
            self.fonts = FontStore::new(Some(&self.assets_dir.join("fonts")));
            self.font_generation = g;
        }
    }

    /// Runs the template's logic graph; returns the layers it changed.
    fn logic_values(
        &mut self,
        t: &Template,
        frame: f64,
        data: &Data,
        clock: cg_core::logic::Clock,
    ) -> Logic {
        if t.logic.is_empty() {
            return HashMap::new();
        }
        let hold = t.hold_frame();
        let mut values: cg_core::logic::Values = t
            .layers
            .iter()
            .map(|l| (l.id.clone(), resolve_layer(l, frame, data, hold).values))
            .collect();
        let fonts = &mut self.fonts;
        let mut measure = |id: &str,
                           v: &std::collections::BTreeMap<Prop, Value>,
                           metric: cg_core::logic::TextMetric|
         -> f64 {
            let Some(LayerKind::Text {
                text,
                font_family,
                font_weight,
                uppercase,
                transform,
                line_height,
                ..
            }) = t.layers.iter().find(|l| l.id == id).map(|l| &l.kind)
            else {
                return 0.0;
            };
            let mut content = interpolate_text(text, data);
            content = if *uppercase {
                content.to_uppercase()
            } else {
                transform.apply(&content)
            };
            let line_h = line_height.unwrap_or(text::LINE_HEIGHT) as f64;
            let num = |p: Prop| v.get(&p).and_then(Value::as_number).unwrap_or(0.0);
            let size = num(Prop::FontSize);
            let lines = content.split('\n').count() as f64;
            match metric {
                cg_core::logic::TextMetric::Lines => lines,
                cg_core::logic::TextMetric::Chars => content.chars().count() as f64,
                cg_core::logic::TextMetric::Height => {
                    if content.is_empty() {
                        0.0
                    } else {
                        lines * size * line_h
                    }
                }
                cg_core::logic::TextMetric::Width => match fonts.font(font_family, *font_weight) {
                    Some(f) if !content.is_empty() => {
                        text::text_width(&f, &content, size as f32, num(Prop::LetterSpacing) as f32)
                            as f64
                    }
                    _ => 0.0,
                },
            }
        };
        // The values the graph sets; a pair kept in proportion follows when one of it is set.
        let locked: Vec<&cg_core::Layer> = t
            .layers
            .iter()
            .filter(|l| cg_core::anim::locked_pairs(l).next().is_some())
            .collect();
        let before: Vec<_> = locked
            .iter()
            .filter_map(|l| values.get(&l.id).map(|v| (*l, v.clone())))
            .collect();
        cg_core::logic::apply(&t.logic, &mut values, data, &mut measure, clock);
        for (l, was) in &before {
            if let Some(v) = values.get_mut(&l.id) {
                cg_core::anim::keep_ratios(l, was, v);
            }
        }
        let logic = cg_core::logic::current(&t.logic);
        let targeted = cg_core::logic::targeted(&logic);
        values.retain(|k, _| targeted.contains(k.as_str()));
        values
    }

    pub fn font_families(&mut self) -> Vec<FontFamily> {
        self.refresh_fonts();
        self.fonts.families()
    }

    pub fn font_file(&mut self, family: &str, weight: u16) -> Option<Vec<u8>> {
        self.refresh_fonts();
        self.fonts.file(family, weight)
    }

    /// Forgets cached images (call after an asset upload).
    pub fn invalidate_assets(&mut self) {
        self.sprites.clear();
        self.images.clear();
        self.scaled.clear();
        self.assets_generation += 1;
        lock_decoded().clear();
    }

    /// A still picture (`/assets/…`) filling the whole frame, cropped to the
    /// frame's shape around its centre: what a channel shows while no project
    /// is loaded. Transparent when the picture cannot be read.
    pub fn render_slate(&mut self, src: &str, out: OutputFormat) -> Frame {
        let (w, h) = (out.width.max(1), out.height.max(1));
        let mut pm = Pixmap::new(w, h).expect("valid size");
        if let Some(img) = self.image(src) {
            let k = (w as f32 / img.width() as f32).max(h as f32 / img.height() as f32);
            let tf = Transform::from_translate(
                (w as f32 - img.width() as f32 * k) / 2.0,
                (h as f32 - img.height() as f32 * k) / 2.0,
            )
            .pre_scale(k, k);
            let paint = PixmapPaint {
                quality: tiny_skia::FilterQuality::Bicubic,
                ..Default::default()
            };
            pm.draw_pixmap(0, 0, img.as_ref(), &paint, tf, None);
        }
        Frame {
            width: w,
            height: h,
            data: pm.take(),
            captured_at: SystemTime::now(),
        }
    }

    /// Composites every playout layer of a channel, lowest layer first.
    /// `default_tz` is the zone clocks use when they do not set one.
    pub fn render_channel(
        &mut self,
        project: &Project,
        state: &ChannelState,
        out: OutputFormat,
        default_tz: &str,
    ) -> Frame {
        self.render_channel_at(project, state, out, default_tz, now_ms() as f64)
    }

    /// The channel as shown at `shown_ms` (Unix ms): what moves by the clock
    /// (a ticker, a timer) is drawn at that instant, so frames rendered ahead
    /// or in parallel still step evenly.
    pub fn render_channel_at(
        &mut self,
        project: &Project,
        state: &ChannelState,
        out: OutputFormat,
        default_tz: &str,
        shown_ms: f64,
    ) -> Frame {
        let frame = self.channel(project, None, state, out, default_tz, shown_ms);
        Arc::try_unwrap(frame).unwrap_or_else(|f| (*f).clone())
    }

    /// The channel as shown at `shown_ms`, for the engine: when nothing can
    /// have changed since the frame `cache` kept, that frame again (the same
    /// `Arc`); else only what changed is drawn, on the kept picture of what
    /// did not (see `cache`). The same pixels as [`Self::render_channel_at`].
    pub fn render_channel_cached(
        &mut self,
        project: &Arc<Project>,
        state: &ChannelState,
        out: OutputFormat,
        default_tz: &str,
        shown_ms: f64,
        cache: &FrameCache,
    ) -> Arc<Frame> {
        self.channel(
            project,
            Some((project, cache)),
            state,
            out,
            default_tz,
            shown_ms,
        )
    }

    fn channel(
        &mut self,
        project: &Project,
        cache: Option<(&Arc<Project>, &FrameCache)>,
        state: &ChannelState,
        out: OutputFormat,
        default_tz: &str,
        shown_ms: f64,
    ) -> Arc<Frame> {
        self.refresh_fonts();
        self.behind = None;
        self.scaled.frame();
        self.sprites.frame();
        self.pending = false;
        self.steps = Steps::default();
        self.live_at = Some(shown_ms - self.live_lead);
        // The picture drawn on: blank, or the one kept of the first steps.
        let mut pm = None;
        // The project layout (16:9, 9:16…) closest to this output's shape.
        let (format, dw, dh) = project.format_for(out.width, out.height);
        let sx = out.width as f32 / dw.max(1) as f32;
        let sy = out.height as f32 / dh.max(1) as f32;
        let scale = sx.min(sy);
        let root = Transform::from_translate(
            (out.width as f32 - dw as f32 * scale) / 2.0,
            (out.height as f32 - dh as f32 * scale) / 2.0,
        )
        .pre_scale(scale, scale);
        self.root_scale = scale;
        // Where it is shown, when the picture's rate is known (a channel's).
        let shown = self.rate.map(|(rate, interlaced)| Shown {
            rate,
            scale: scale as f64,
            interlaced,
        });
        let fps = project.frame_rate.as_f64().max(1.0);
        let now = shown_ms.round() as i64;
        let portrait = dh > dw;
        // The graphics on air, lowest first, laid out for this format with
        // the settings the Operator was given (mask, font, logo…) when drawn.
        // A graphic replaced in a « Fade » zone comes just under the new one.
        let on_air: Vec<OnAir> = state
            .layers
            .iter()
            .flat_map(|(l, item)| {
                let going = item
                    .leaving
                    .as_deref()
                    .map(|g| (&g.item, g.look()))
                    .filter(|(_, k)| k.alpha > 0.0);
                going
                    .into_iter()
                    .map(|(it, k)| (it, k, true))
                    .chain([(item, item.look(), false)])
                    .map(|(it, k, going)| (*l, it, k, going))
            })
            .filter(|(_, _, k, _)| k.alpha > 0.0)
            .filter_map(|(l, item, look, going)| {
                project.template(&item.template_id).map(|t| OnAir {
                    layer: l,
                    item,
                    going,
                    alpha: look.alpha,
                    dx: look.dx as f32,
                    dy: look.dy as f32,
                    template: t,
                    set: Default::default(),
                    logic: Default::default(),
                    key: Default::default(),
                    data: with_calculations(
                        with_presence(
                            cg_core::playout::shown_data(item),
                            t,
                            project,
                            state.layers.values(),
                            fps,
                        ),
                        t,
                        item.frame,
                        cg_core::logic::Clock {
                            secs: item.age / fps,
                            now_ms: now,
                        },
                    ),
                })
            })
            .collect();
        let moved = |a: &OnAir| a.alpha < 1.0 || a.dx != 0.0 || a.dy != 0.0;
        let leaving = on_air.iter().any(moved);
        macro_rules! ctx {
            ($i:expr) => {{
                let a = &on_air[$i];
                let clock = cg_core::logic::Clock {
                    secs: a.item.age / fps,
                    now_ms: now,
                };
                let t = a.set.get_or_init(|| {
                    prepared(
                        a.template,
                        format,
                        &a.data,
                        a.item.frame,
                        clock,
                        &mut self.fonts,
                        shown,
                    )
                });
                let logic = match a.logic.get() {
                    Some(l) => l,
                    None => {
                        let mut l = self.logic_values(t, a.item.frame, &a.data, clock);
                        // Properties a Logic changed (« Animate a property »).
                        if !a.item.tweaks.is_empty() {
                            cg_core::playout::apply_tweaks(&mut l, t, a.item, &a.data);
                        }
                        // Internal animations of its widgets playing now.
                        cg_core::built::apply_anims(
                            &mut l,
                            t,
                            a.item.frame,
                            a.item.age / fps,
                            &a.data,
                        );
                        a.logic.get_or_init(|| l)
                    }
                };
                Ctx {
                    template: t,
                    frame: a.item.frame,
                    data: &a.data,
                    time: TimeCtx {
                        now_ms: now,
                        age_secs: a.item.age / fps,
                        default_tz,
                        fps,
                    },
                    logic,
                    item: Some(a.item),
                    fps,
                    lang: &project.language,
                    item_slot: item_slot(a.layer, &a.item.template_id, a.going),
                    item_key: a.key.get_or_init(|| keys_of(a.item, &a.item.data)).0,
                    full_key: a.key.get_or_init(|| keys_of(a.item, &a.item.data)).1,
                    data_key: a.key.get_or_init(|| keys_of(a.item, &a.item.data)).2,
                    // Its camera: fixed to the set (its tracking not cut),
                    // behind the people it sees (its mask not cut; nobody
                    // found: in front of them).
                    place: placed(t, a.item, state, dw as f64, dh as f64),
                    people: t
                        .track
                        .camera
                        .as_ref()
                        .filter(|_| t.track.mask && !a.item.off.no_mask)
                        .and_then(|c| state.people.get(c))
                        .map(|p| &**p),
                }
            }};
        }
        fn fading(item: &cg_core::PlayoutItem) -> Option<(f32, &Data)> {
            item.fade
                .as_ref()
                .filter(|f| f.opacity() > 0.0)
                .map(|f| (f.opacity(), &f.data))
        }
        // Planned: what is the same as in the frames kept, and which
        // graphics are over the last one that moves (drawn apart, cache::top_item;
        // drawn whole too, so that frames are the same either way).
        let mut planned = None;
        // A graphic fading out: every frame drawn whole (the kept steps follow one graphic per layer).
        let kept_cache = cache.filter(|_| self.caching && !leaving);
        let mut top = None;
        let mut top_kept = None;
        if kept_cache.is_none() && on_air.len() > 1 {
            self.steps.plan = Some(Vec::new());
            for (i, a) in on_air.iter().enumerate() {
                self.steps.item = i;
                if fading(a.item).is_some()
                    || moved(a)
                    || !a.item.changes.is_empty()
                    || a.item.tweaks.iter().any(|t| !t.done())
                    || cg_core::built::anims_running(a.template, a.item.age / fps, &a.data)
                {
                    self.plan_step(cache::Motion::Moving);
                } else {
                    let ctx = ctx!(i);
                    let mut nowhere = Pixmap::new(1, 1).expect("valid size");
                    self.draw_children(&mut nowhere, &ctx, None, root, 1.0, None);
                }
            }
            let ops = self.steps.plan.take().unwrap_or_default();
            top = cache::top_item(&ops, on_air.len());
            self.steps = Steps::default();
        }
        if let Some((arc, kept)) = kept_cache {
            let mut scene = cache::Scene {
                project: arc.clone(),
                out,
                tz: default_tz.to_string(),
                fonts: self.font_generation,
                assets: self.assets_generation,
                items: on_air
                    .iter()
                    .map(|a| {
                        let mut item = a.item.clone();
                        item.age = 0.0;
                        item.held = 0.0;
                        (a.layer, item)
                    })
                    .collect(),
                ops: Vec::new(),
            };
            self.steps.plan = Some(Vec::new());
            for (i, a) in on_air.iter().enumerate() {
                self.steps.item = i;
                if fading(a.item).is_some() || !a.item.changes.is_empty() {
                    // A cross-fade, values moving: the graphic drawn whole, as one step.
                    self.plan_step(cache::Motion::Moving);
                } else if let Some(ops) = kept.still_steps(&scene, i) {
                    // The same graphic as in the frame before, nothing of it moving.
                    self.steps.plan.get_or_insert_with(Vec::new).extend(ops);
                } else {
                    let ctx = ctx!(i);
                    // Nothing is drawn while planning (only the widgets' inputs are read).
                    let mut nowhere = Pixmap::new(1, 1).expect("valid size");
                    self.draw_children(&mut nowhere, &ctx, None, root, 1.0, None);
                }
            }
            scene.ops = self.steps.plan.take().unwrap_or_default();
            match kept.plan(&scene) {
                cache::Plan::Same(frame) => {
                    self.steps = Steps::default();
                    return frame;
                }
                cache::Plan::Draw {
                    from,
                    picture,
                    keep,
                } => {
                    pm = picture.map(|p| pool::copy(&p));
                    self.steps.skip = from;
                    self.steps.keep = keep.map(|k| (k, None));
                    self.steps.ops = scene.ops.clone();
                }
            }
            top = cache::top_item(&scene.ops, on_air.len());
            top_kept = top.and_then(|t| kept.top(&scene, t));
            planned = Some((kept, scene));
        }
        let mut pm = pm.unwrap_or_else(|| pool::pixmap(out.width, out.height));
        // The graphics over what moves, drawn apart (when not kept).
        let mut over: Option<Pixmap> = None;
        // The step after the last one of each graphic.
        let mut item_end = vec![0; on_air.len()];
        for (i, op) in self.steps.ops.iter().enumerate() {
            item_end[op.item] = i + 1;
        }
        for i in 0..on_air.len() {
            // Every step of this graphic is in the picture already.
            if item_end[i] > self.steps.at && item_end[i] <= self.steps.skip {
                self.steps.at = item_end[i];
                continue;
            }
            let apart = top.is_some_and(|t| i >= t);
            if apart && top_kept.is_some() {
                // In the kept picture of the graphics over what moves.
                self.steps.at = self.steps.at.max(item_end[i]);
                continue;
            }
            let pm: &mut Pixmap = if apart {
                over.get_or_insert_with(|| {
                    self.over
                        .take()
                        .filter(|p| (p.width(), p.height()) == (out.width, out.height))
                        .unwrap_or_else(|| pool::pixmap(out.width, out.height))
                })
            } else {
                &mut pm
            };
            let (layer, item) = (on_air[i].layer, on_air[i].item);
            let ctx = &ctx!(i);
            // Only what is inside the zone shows on air.
            let zone_mask = project
                .zone_at(layer)
                .map(|z| z.area(format, portrait))
                .filter(|a| !a.is_full())
                .and_then(|a| {
                    Rect::from_xywh(
                        (a.x * dw as f64) as f32,
                        (a.y * dh as f64) as f32,
                        (a.width * dw as f64) as f32,
                        (a.height * dh as f64) as f32,
                    )
                })
                // Fixed to the set: its zone goes with it.
                .map(|r| {
                    build_mask(
                        pm,
                        None,
                        r,
                        match ctx.place {
                            Some((Some(p), _)) => root.pre_concat(p),
                            _ => root,
                        },
                    )
                });
            let alpha = on_air[i].alpha;
            if moved(&on_air[i]) {
                // The graphic going in a « Fade » zone (or fading, sliding the
                // way a Logic said): drawn whole, then laid at its opacity and place.
                let shift = Transform::from_translate(
                    on_air[i].dx * dw as f32 * scale,
                    on_air[i].dy * dh as f32 * scale,
                );
                self.enter_step(pm);
                self.steps.whole += 1;
                // Its layers laid from their sprites, as when it was on air.
                let mut going = pool::pixmap(pm.width(), pm.height());
                self.draw_children(&mut going, ctx, None, root, 1.0, zone_mask.as_ref());
                let (fx, fy) = (shift.tx.floor(), shift.ty.floor());
                if shift.tx == fx && shift.ty == fy {
                    scaled::composite(pm, &going, fx as i32, fy as i32, alpha, None);
                } else {
                    scaled::composite_bilinear(
                        pm,
                        &going,
                        fx as i32,
                        fy as i32,
                        shift.tx - fx,
                        shift.ty - fy,
                        alpha,
                        None,
                    );
                }
                pool::give(going.take());
                self.steps.whole -= 1;
                continue;
            }
            // Values sliding or turning over (a data source changed them): the
            // graphic with the new values, the layers showing them moved in
            // their box, then those layers with the old values.
            let turning: Vec<&cg_core::playout::Change> = item
                .changes
                .iter()
                .filter(|c| {
                    matches!(
                        c.kind,
                        cg_core::ValueChange::Slide | cg_core::ValueChange::Flip
                    )
                })
                .collect();
            if !turning.is_empty() {
                let mut layers = HashMap::new();
                for l in &ctx.template.layers {
                    if matches!(l.kind, LayerKind::Group { .. }) {
                        continue;
                    }
                    let json = cg_core::playout::layer_json(l);
                    if let Some(c) = turning.iter().find(|c| {
                        if c.layer.is_empty() {
                            cg_core::playout::layer_shows(&json, &c.key)
                        } else {
                            c.layer == l.id
                        }
                    }) {
                        layers.insert(l.id.clone(), (c.kind, c.eased() as f32));
                    }
                }
                self.enter_step(pm);
                self.steps.whole += 1;
                self.steps.fading = true;
                self.steps.anim = Some(ValueAnim {
                    layers: layers.clone(),
                    old: false,
                });
                self.draw_children(pm, ctx, None, root, 1.0, zone_mask.as_ref());
                let mut old_data = ctx.data.clone();
                for c in &turning {
                    old_data.insert(c.key.clone(), c.from.clone());
                }
                let clock = cg_core::logic::Clock {
                    secs: item.age / fps,
                    now_ms: now,
                };
                let t_old = prepared(
                    on_air[i].template,
                    format,
                    &old_data,
                    item.frame,
                    clock,
                    &mut self.fonts,
                    shown,
                );
                let logic = self.logic_values(&t_old, item.frame, &old_data, clock);
                let old_ctx = Ctx {
                    template: &t_old,
                    data: &old_data,
                    logic: &logic,
                    full_key: full_key(item, &old_data),
                    data_key: data_key(&old_data),
                    ..ctx.at_frame(ctx.frame)
                };
                self.steps.anim = Some(ValueAnim { layers, old: true });
                self.draw_children(pm, &old_ctx, None, root, 1.0, zone_mask.as_ref());
                self.steps.anim = None;
                self.steps.whole -= 1;
                self.steps.fading = false;
                continue;
            }
            match fading(item) {
                None => self.draw_children(pm, ctx, None, root, 1.0, zone_mask.as_ref()),
                // A cross-fade (Update, data set row): the graphic with
                // the old values and with the new ones, each drawn
                // whole, then mixed (old × k + new × (1 − k)): what both
                // cover stays opaque, the rest fades in or out.
                Some((k, old_data)) => {
                    self.enter_step(pm);
                    self.steps.whole += 1;
                    let (w, h) = (pm.width(), pm.height());
                    // The layers both show are laid from the same sprites.
                    let mut new = pool::pixmap(w, h);
                    self.draw_children(&mut new, ctx, None, root, 1.0, zone_mask.as_ref());
                    let clock = cg_core::logic::Clock {
                        secs: item.age / fps,
                        now_ms: now,
                    };
                    let t_old = prepared(
                        on_air[i].template,
                        format,
                        old_data,
                        item.frame,
                        clock,
                        &mut self.fonts,
                        shown,
                    );
                    let logic = self.logic_values(&t_old, item.frame, old_data, clock);
                    let old_ctx = Ctx {
                        template: &t_old,
                        data: old_data,
                        logic: &logic,
                        full_key: full_key(item, old_data),
                        data_key: data_key(old_data),
                        ..ctx.at_frame(ctx.frame)
                    };
                    let mut old = pool::pixmap(w, h);
                    self.draw_children(&mut old, &old_ctx, None, root, 1.0, zone_mask.as_ref());
                    scaled::cross_fade(&mut new, &old, k);
                    scaled::composite(pm, &new, 0, 0, 1.0, None);
                    pool::give(new.take());
                    pool::give(old.take());
                    self.steps.whole -= 1;
                }
            }
        }
        // The graphics over what moves, laid over the frame.
        let lay = |pm: &mut Pixmap, tiles: &scaled::Tiles| {
            for (x, y, t) in tiles {
                scaled::composite(pm, t, *x, *y, 1.0, None);
            }
        };
        if let Some(tiles) = &top_kept {
            lay(&mut pm, tiles);
        } else if let Some(mut apart) = over {
            // In pieces (what is not transparent), `apart` left cleared.
            let tiles = scaled::tiles(&mut apart);
            lay(&mut pm, &tiles);
            if let (Some((kept, scene)), Some(t), false) = (&planned, top, self.pending) {
                kept.keep_top(scene, t, Arc::new(tiles));
            }
            self.over = Some(apart);
        }
        let keep = self.steps.keep.take();
        self.steps = Steps::default();
        let frame = Arc::new(Frame {
            width: out.width,
            height: out.height,
            data: pm.take(),
            captured_at: SystemTime::now(),
        });
        if let Some((kept, scene)) = planned {
            if let Some((at, Some(picture))) = keep {
                kept.keep_start(&scene, at, picture);
            }
            if scene.still() && !self.pending {
                kept.keep_still(&scene, frame.clone());
            }
        }
        frame
    }

    /// Renders a single template at `frame` (used for thumbnails / previews).
    /// Renders a template in one of the project formats ("main", "vertical"…).
    pub fn render_template(
        &mut self,
        project: &Project,
        template: &Template,
        format: &str,
        frame: f64,
        data: &Data,
    ) -> Frame {
        self.render_template_scaled(project, template, format, frame, data, u32::MAX)
    }

    /// The same, scaled down to at most `max_width` pixels wide (thumbnails:
    /// a small picture is drawn small, not drawn whole then shrunk).
    pub fn render_template_scaled(
        &mut self,
        project: &Project,
        template: &Template,
        format: &str,
        frame: f64,
        data: &Data,
        max_width: u32,
    ) -> Frame {
        self.refresh_fonts();
        self.behind = None;
        self.scaled.frame();
        self.sprites.frame();
        self.live_at = None;
        let (dw, dh) = project
            .formats
            .iter()
            .find(|f| f.id == format)
            .map(|f| (f.width, f.height))
            .unwrap_or((project.width, project.height));
        let (dw, dh) = (dw.max(1), dh.max(1));
        let k = (max_width.max(1) as f64 / dw as f64).min(1.0);
        let (width, height) = if k < 1.0 {
            (
                ((dw as f64 * k).round() as u32).max(1),
                ((dh as f64 * k).round() as u32).max(1),
            )
        } else {
            (dw, dh)
        };
        let root = Transform::from_scale(width as f32 / dw as f32, height as f32 / dh as f32);
        self.root_scale = width as f32 / dw as f32;
        let template = template.in_format(format);
        let template = &*template.with_settings(data);
        let mut pm = Pixmap::new(width, height).expect("valid size");
        let time = TimeCtx {
            now_ms: now_ms(),
            age_secs: frame / project.frame_rate.as_f64().max(1.0),
            default_tz: "",
            fps: project.frame_rate.as_f64().max(1.0),
        };
        // The results of the calculations its Logic shows in texts, the contents it sets.
        let clock = cg_core::logic::Clock {
            secs: time.age_secs,
            now_ms: time.now_ms,
        };
        let computed = cg_core::logic::with_outputs(template, frame, data, clock);
        let data = computed.as_ref().unwrap_or(data);
        let patched = cg_core::logic::patched(template, frame, data, clock);
        let template = patched.as_ref().unwrap_or(template);
        let listed = with_lists(std::borrow::Cow::Borrowed(template), data, &mut self.fonts);
        let template = &*listed;
        let logic = self.logic_values(template, frame, data, clock);
        let ctx = Ctx {
            template,
            frame,
            data,
            time,
            logic: &logic,
            item: None,
            fps: project.frame_rate.as_f64().max(1.0),
            lang: &project.language,
            item_slot: item_slot(0, &template.id, false),
            item_key: {
                let mut k = sprite::Key::new();
                k.add(&template.id);
                k.finish()
            },
            full_key: {
                let mut k = sprite::Key::new();
                k.add(&template.id).add(data);
                k.finish()
            },
            data_key: data_key(data),
            place: None,
            people: None,
        };
        // As on air: only what is inside the template's zone.
        let zone_mask = project
            .zone(&template.zone)
            .map(|z| z.area(format, dh > dw))
            .filter(|a| !a.is_full())
            .and_then(|a| {
                Rect::from_xywh(
                    (a.x * dw as f64) as f32,
                    (a.y * dh as f64) as f32,
                    (a.width * dw as f64) as f32,
                    (a.height * dh as f64) as f32,
                )
            })
            .map(|r| build_mask(&pm, None, r, root));
        self.draw_children(&mut pm, &ctx, None, root, 1.0, zone_mask.as_ref());
        Frame {
            width,
            height,
            data: pm.take(),
            captured_at: SystemTime::now(),
        }
    }

    /// Planning: a step of the frame, with how it moves; its index.
    fn plan_step(&mut self, motion: cache::Motion) -> usize {
        let motion = if self.steps.clocked > 0 {
            cache::Motion::Moving
        } else {
            motion
        };
        let item = self.steps.item;
        let plan = self.steps.plan.get_or_insert_with(Vec::new);
        plan.push(cache::Op {
            motion,
            span: 1,
            item,
        });
        plan.len() - 1
    }

    /// Drawing: a step begins (a layer, before its children).
    fn enter_step(&mut self, pm: &Pixmap) -> Enter {
        let s = &mut self.steps;
        if s.whole > 0 {
            return Enter::Draw;
        }
        let at = s.at;
        if at < s.skip {
            let span = s.ops.get(at).map_or(1, |o| o.span);
            if at + span <= s.skip {
                s.at += span;
                return Enter::Done;
            }
            s.at += 1;
            return Enter::Children;
        }
        if let Some((k, slot)) = &mut s.keep {
            if *k == at && slot.is_none() && !self.pending {
                *slot = Some(pm.clone());
            }
        }
        s.at += 1;
        Enter::Draw
    }

    fn draw_children(
        &mut self,
        pm: &mut Pixmap,
        ctx: &Ctx,
        parent: Option<&str>,
        parent_tf: Transform,
        parent_opacity: f32,
        mask: Option<&Mask>,
    ) {
        let planning = self.steps.plan.is_some();
        // The template fixed to the set: its picture where its camera sees it.
        let parent_tf = match (parent, ctx.place) {
            (None, Some((Some(p), _))) => parent_tf.pre_concat(p),
            (None, Some((None, _))) => return,
            _ => parent_tf,
        };
        // The layers of a Lottie group the operator controls follow its clock.
        let remapped;
        let mut clocked = false;
        let ctx = match (parent, ctx.item) {
            (Some(id), Some(item)) => {
                let group = ctx.template.layers.iter().find(|l| l.id == id);
                clocked = group.is_some_and(|g| {
                    matches!(
                        g.kind,
                        LayerKind::Group {
                            lottie: Some(_),
                            ..
                        }
                    ) && (item.clocks.contains_key(&g.id) || g.manual_start)
                });
                let f = group.map_or(ctx.frame, |g| {
                    item.lottie_frame(g, ctx.frame, ctx.template.hold_frame())
                });
                if f == ctx.frame {
                    ctx
                } else {
                    remapped = ctx.at_frame(f);
                    &remapped
                }
            }
            _ => ctx,
        };
        // Its own clock moves (the operator's age): planned as moving.
        if clocked {
            self.steps.clocked += 1;
        }
        // A mask folder: its mask is not drawn with the others (only when it is drawn alone).
        let mask_of = parent
            .and_then(|id| folder_mask(ctx.template, id))
            .map(|m| m.layer.clone());
        let children: Vec<_> = ctx
            .template
            .layers
            .iter()
            .filter(|l| l.shown_at(ctx.frame) && l.parent.as_deref() == parent)
            .filter(|l| match &mask_of {
                Some(m) if self.mask_only.as_deref() == Some(m.as_str()) => &l.id == m,
                Some(m) => &l.id != m,
                None => true,
            })
            .collect();
        for layer in children {
            let mut r = resolve_layer(layer, ctx.frame, ctx.data, ctx.template.hold_frame());
            // Styles typed by the operator too: the text without their tags.
            if let Some(runs) = cg_core::rich::layer_runs(ctx.template, layer, ctx.data) {
                r.text = Some(runs.into_iter().map(|r| r.text).collect());
            }
            if let Some(v) = ctx.logic.get(&layer.id) {
                r.values = v.clone();
            }
            // Its repeated movement, on its time on air.
            if let Some(m) = &layer.motion {
                let age = ctx.time_for(layer).age_secs;
                cg_core::anim::apply_motion(&mut r.values, m, ctx.frame, ctx.fps, age);
            }
            let opacity = parent_opacity * r.num(Prop::Opacity).clamp(0.0, 1.0) as f32;
            if opacity <= 0.0 {
                continue;
            }
            let (w, h) = (r.num(Prop::Width) as f32, r.num(Prop::Height) as f32);
            let tf = parent_tf.pre_concat(local_transform(&r, w, h));
            // A layer showing a value sliding or turning over: moved in its
            // box, cut by it; the old values' pass draws only these.
            let anim_mask;
            let (tf, mask) = match self
                .steps
                .anim
                .as_ref()
                .map(|a| (a.old, a.layers.get(&layer.id).copied()))
            {
                Some((old, Some((kind, e)))) => {
                    let Some(moved) = value_tf(tf, kind, e, old, h) else {
                        continue;
                    };
                    let Some(rect) = Rect::from_xywh(0.0, 0.0, w.max(0.01), h.max(0.01)) else {
                        continue;
                    };
                    anim_mask = build_mask(pm, mask, rect, tf);
                    (moved, Some(&anim_mask))
                }
                Some((true, None)) if !matches!(layer.kind, LayerKind::Group { .. }) => continue,
                _ => (tf, mask),
            };
            // The template behind the people its camera sees: each of its
            // layers cut where they are.
            let held;
            let mask = match ctx.people {
                Some(people) if parent.is_none() && !planning => {
                    held = self.behind_people(pm, people, mask);
                    Some(&held)
                }
                _ => mask,
            };

            // Crop (reveal mask) in layer space, intersected with the parent mask.
            let crop = crop_rect(&r, w, h);
            let clip_children = matches!(layer.kind, LayerKind::Group { clip: true, .. });
            let own_rect = if crop.is_some() || clip_children {
                match crop.unwrap_or_else(|| Rect::from_xywh(0.0, 0.0, w.max(0.0), h.max(0.0))) {
                    Some(rect) => Some(rect),
                    None => continue, // fully cropped
                }
            } else {
                None
            };
            let is_group = matches!(layer.kind, LayerKind::Group { .. });
            let shadowed = layer.drop_shadow && !matches!(layer.kind, LayerKind::Text { .. });
            // A folder under full opacity: its layers drawn together, then laid
            // at its opacity (they do not show through each other, as in CSS).
            let faded = is_group && r.num(Prop::Opacity) < 0.999;
            // A folder whose rows go by in its box (`Layer::roll`), faded at both
            // ends: drawn with its layers, then laid through its faded box.
            let fade_edges = layer
                .roll
                .as_ref()
                .filter(|ro| clip_children && ro.fade > 0.0)
                .map(|ro| (ro.dir == cg_core::RollDir::Left, ro.fade as f32));
            // Pseudo-3D: drawn flat with its layers, then seen turned.
            let projected = lifted(&r);
            // A mask folder: its children drawn through its mask (one step, drawn each frame).
            let masked = folder_mask(ctx.template, &layer.id).filter(|m| {
                ctx.template
                    .layers
                    .iter()
                    .any(|l| l.id == m.layer && l.parent.as_deref() == Some(layer.id.as_str()))
            });

            if planning && masked.is_some() {
                let outer = self.steps.plan.replace(Vec::new());
                self.draw_children(pm, ctx, Some(&layer.id), tf, 1.0, None);
                self.steps.plan = outer;
                self.plan_step(cache::Motion::Moving);
                continue;
            }
            if planning {
                if shadowed || projected || ((faded || fade_edges.is_some()) && masked.is_none()) {
                    // The layer and its children are one step (drawn together).
                    let outer = self.steps.plan.replace(Vec::new());
                    let (own, then) = self.layer_motion(pm, ctx, &r, tf, opacity);
                    let own = then.map_or(own, |t| own.and(t));
                    if is_group {
                        self.draw_children(pm, ctx, Some(&layer.id), tf, 1.0, None);
                    }
                    let inner = std::mem::replace(&mut self.steps.plan, outer).unwrap_or_default();
                    let m = inner.iter().fold(own, |m, o| m.and(o.motion));
                    self.plan_step(m);
                    continue;
                }
                let (m, then) = self.layer_motion(pm, ctx, &r, tf, opacity);
                let i = self.plan_step(m);
                if let Some(then) = then {
                    self.plan_step(then);
                    if let Some(plan) = self.steps.plan.as_mut() {
                        plan[i].span = 2;
                    }
                }
                if is_group {
                    self.draw_children(pm, ctx, Some(&layer.id), tf, opacity, None);
                    if let Some(plan) = self.steps.plan.as_mut() {
                        plan[i].span = plan.len() - i;
                    }
                }
                continue;
            }

            let own_drawn = match self.enter_step(pm) {
                Enter::Done => continue,
                Enter::Children => true,
                Enter::Draw => false,
            };
            // A layer drawn in two steps (planned so): its second one may be to draw.
            let split = !is_group
                && self.steps.whole == 0
                && self
                    .steps
                    .ops
                    .get(self.steps.at.wrapping_sub(1))
                    .is_some_and(|o| o.span == 2);
            // Its picture does not change with time: laid from its sprite
            // (drawn once), when nothing of it changed.
            // (its own motion, that of its second step when drawn in two)
            let sprite = (self.sprites_on
                && !faded
                && fade_edges.is_none()
                && !projected
                && !own_drawn
                && !self.in_sprite
                && !self.steps.fading
                && self.steps.clocked == 0)
                .then(|| self.step_motion(pm, ctx, &r, tf, opacity, shadowed && is_group, split))
                .filter(|(m, _)| *m != cache::Motion::Moving);
            if projected {
                self.steps.whole += 1;
                let a = parent_tf.pre_concat(turned(&r, w, h));
                let clip = clip_children
                    .then(|| Rect::from_xywh(0.0, 0.0, w.max(0.01), h.max(0.01)))
                    .flatten();
                self.draw_projected(
                    pm,
                    ctx,
                    &r,
                    a,
                    tf,
                    opacity,
                    mask,
                    crop.flatten(),
                    clip,
                    masked,
                    shadowed,
                );
                self.steps.whole -= 1;
                continue;
            }
            let own_mask = own_rect.map(|rect| build_mask(pm, mask, rect, tf));
            let m = own_mask.as_ref().or(mask);
            if let Some(gm) = masked {
                let child_mask = if clip_children || crop.is_some() {
                    m
                } else {
                    mask
                };
                self.steps.whole += 1;
                if let Some(cut) = self.folder_cut(pm, ctx, &layer.id, tf, gm, child_mask) {
                    self.draw_children(pm, ctx, Some(&layer.id), tf, opacity, Some(&cut));
                }
                self.steps.whole -= 1;
                continue;
            }

            // A drop shadow (not for a Text: it has its own): the layer and its children drawn
            // alone, their shadow under them, all at the layer's opacity, cut by its crop.
            if shadowed {
                // A group's own clip cuts its children, not its shadow (CSS overflow vs filter).
                let cut = if crop.is_some() { m } else { mask };
                self.steps.whole += 1;
                let shadow = clip_children.then_some((w, h));
                let laid = sprite.is_some_and(|(m, _)| {
                    self.lay_sprite(pm, ctx, &r, tf, opacity, cut, m, Some(shadow), false)
                });
                if !laid {
                    self.draw_shadowed(pm, ctx, &r, tf, opacity, cut, shadow, true);
                }
                self.steps.whole -= 1;
                continue;
            }
            if faded || fade_edges.is_some() {
                self.steps.whole += 1;
                let edges = fade_edges.and_then(|e| self.faded_box(pm, (w, h), e, tf, mask));
                let laid = edges.as_deref().or(mask);
                self.draw_faded(pm, ctx, &r, tf, opacity, laid, own_rect);
                self.steps.whole -= 1;
                continue;
            }
            // Whole from its sprite; or, drawn in two with a second step that
            // moves (a map's pulsing markers), the first from its sprite and
            // the second over it.
            let whole = sprite.filter(|(_, m2)| m2.is_none_or(|m| m != cache::Motion::Moving));
            let base = sprite.filter(|(_, m2)| m2.is_some() && whole.is_none());
            if whole.is_some_and(|(m1, m2)| {
                let mo = m2.map_or(m1, |m| m1.and(m));
                self.lay_sprite(pm, ctx, &r, tf, opacity, m, mo, None, false)
            }) {
                if split {
                    // Both steps of the widget are laid: the second counted too.
                    self.steps.at += 1;
                    if let Some((k, slot)) = &mut self.steps.keep {
                        if *k < self.steps.at && slot.is_none() {
                            self.steps.keep = None;
                        }
                    }
                }
            } else if !own_drawn || split {
                let under = base.is_some_and(|(m1, _)| {
                    self.lay_sprite(pm, ctx, &r, tf, opacity, m, m1, None, true)
                });
                self.steps.under = own_drawn || under;
                self.steps.split = split;
                self.draw_layer(pm, ctx, &r, tf, opacity, m);
                self.steps.under = false;
                if std::mem::take(&mut self.steps.split) {
                    // The widget did not get to its second step: the steps go on
                    // counted, and no picture is kept (it would not be the one
                    // between them).
                    self.steps.at += 1;
                    if self
                        .steps
                        .keep
                        .as_ref()
                        .is_some_and(|(k, _)| *k < self.steps.at)
                    {
                        if let Some((_, slot)) = &mut self.steps.keep {
                            if slot.is_none() {
                                self.steps.keep = None;
                            }
                        }
                    }
                }
            }
            if is_group {
                // Group crop always applies to children; plain clip only when requested.
                let child_mask = if clip_children || crop.is_some() {
                    m
                } else {
                    mask
                };
                self.draw_children(pm, ctx, Some(&layer.id), tf, opacity, child_mask);
            }
        }
        if clocked {
            self.steps.clocked -= 1;
        }
    }

    /// How a layer's own picture (not its children's) depends on time; a
    /// layer drawn in two steps (`sub_step`): how each does.
    fn layer_motion(
        &mut self,
        pm: &mut Pixmap,
        ctx: &Ctx,
        r: &ResolvedLayer,
        tf: Transform,
        opacity: f32,
    ) -> (cache::Motion, Option<cache::Motion>) {
        use cache::Motion;
        // It (or a group it is in) repeats a movement: drawn again on each frame.
        if ctx.place.is_some_and(|(_, moving)| moving)
            || ctx.people.is_some()
            || loops(ctx.template, r.layer)
        {
            return (Motion::Moving, None);
        }
        // Rows going by (a crawl, pages): placed anew on each frame; for its
        // sprite, only a movement inside the step's layer counts.
        if slides(ctx.template, r.layer, self.sprite_root.as_deref()) {
            return (Motion::Moving, None);
        }
        if cg_core::wid::widget_id(&r.layer.kind).is_some() {
            if let Some((a, b)) = self.widget(pm, ctx, r, tf, opacity, None, wid::split_motions) {
                return (a, Some(b));
            }
            let motion = self.widget(pm, ctx, r, tf, opacity, None, wid::motion);
            if let Some(m) = motion {
                return (m, None);
            }
        }
        // The generic drawing (lib.rs), when the widget code leaves it the layer.
        let m = match &r.layer.kind {
            LayerKind::Group { .. }
            | LayerKind::Rect { .. }
            | LayerKind::Ellipse { .. }
            | LayerKind::Text { .. }
            | LayerKind::Image { .. }
            | LayerKind::QrCode { .. }
            | LayerKind::Polygon { .. }
            | LayerKind::Pen { .. }
            | LayerKind::Table { .. }
            | LayerKind::Chart { .. }
            | LayerKind::Map { .. }
            | LayerKind::Scoreboard { .. }
            | LayerKind::SocialWall { .. }
            | LayerKind::SocialBadge { .. }
            | LayerKind::Web { .. } => Motion::Still,
            // Clocks, counters, rotators… (by the time on air).
            _ => Motion::Moving,
        };
        (m, None)
    }

    /// Drawing: how the step of `r` (its own picture; with its children when
    /// `subtree`; both steps of a widget drawn in two when `split`) depends on
    /// time: from the plan when the frame has one, else asked now.
    fn step_motion(
        &mut self,
        pm: &mut Pixmap,
        ctx: &Ctx,
        r: &ResolvedLayer,
        tf: Transform,
        opacity: f32,
        subtree: bool,
        split: bool,
    ) -> (cache::Motion, Option<cache::Motion>) {
        use cache::Motion;
        // Going by in a crawl or pages: moving for the plan, the picture
        // itself perhaps not (asked now, its movement left out).
        let slid = slides(ctx.template, r.layer, None);
        if !slid && self.steps.whole == 0 && !self.steps.ops.is_empty() {
            let at = self.steps.at.wrapping_sub(1);
            return match self.steps.ops.get(at) {
                Some(op) => (
                    op.motion,
                    split.then(|| {
                        self.steps
                            .ops
                            .get(at + 1)
                            .map_or(Motion::Moving, |o| o.motion)
                    }),
                ),
                None => (Motion::Moving, None),
            };
        }
        let outer = self.steps.plan.replace(Vec::new());
        let root = self.sprite_root.replace(r.layer.id.clone());
        let (own, then) = self.layer_motion(pm, ctx, r, tf, opacity);
        if subtree {
            self.draw_children(pm, ctx, Some(&r.layer.id), tf, 1.0, None);
        }
        self.sprite_root = root;
        let inner = std::mem::replace(&mut self.steps.plan, outer).unwrap_or_default();
        (inner.iter().fold(own, |m, o| m.and(o.motion)), then)
    }

    /// Drawing a layer in two steps for its sprite: its first step only.
    pub(crate) fn base_only(&self) -> bool {
        self.steps.base_only
    }

    /// What the step of `r` is drawn from, hashed (`sprite`): the graphic's
    /// state, the layer's values but its placement, its text, the fonts and
    /// pictures, the sprite's transform; with its children when `subtree`.
    /// With it, the box the drawing is expected in, in layer space.
    fn sprite_key(
        &mut self,
        ctx: &Ctx,
        r: &ResolvedLayer,
        s: Transform,
        moving: bool,
        motion: cache::Motion,
        subtree: bool,
    ) -> (u64, Rect) {
        const PLACE: [Prop; 8] = [
            Prop::X,
            Prop::Y,
            Prop::AnchorX,
            Prop::AnchorY,
            Prop::Rotation,
            Prop::ScaleX,
            Prop::ScaleY,
            Prop::Opacity,
        ];
        fn value(k: &mut sprite::Key, v: &Value) {
            match v {
                Value::Number(n) => {
                    k.f64(*n);
                }
                Value::Color(c) => {
                    for x in c.0 {
                        k.f32(x);
                    }
                }
            }
        }
        fn frame_sensitive(kind: &LayerKind) -> bool {
            matches!(
                kind,
                LayerKind::Pen { .. }
                    | LayerKind::Typewriter { .. }
                    | LayerKind::Rotator { .. }
                    | LayerKind::Slideshow { .. }
                    | LayerKind::Group {
                        lottie: Some(_),
                        ..
                    }
            )
        }
        // What a layer reads of the graphic: the fields its definition
        // names, as shown now, when it reads nothing else; else all of it.
        // (The styled parts of a text come from its definition and those
        // fields too: the text itself is kept without their tags.)
        fn of_graphic(k: &mut sprite::Key, ctx: &Ctx, l: &cg_core::Layer, named: &[String]) {
            if reads_own_fields(&l.kind) {
                k.add(&ctx.item_key);
                for field in named {
                    k.add(&ctx.data.get(field));
                }
            } else {
                k.add(&ctx.full_key);
            }
        }
        let mut k = sprite::Key::new();
        let (def, named) = self.sprites.def(r.layer, ctx.data_key);
        k.add(&ctx.template.id)
            .add(&ctx.template.revision)
            .add(&def);
        of_graphic(&mut k, ctx, r.layer, &named);
        for (p, v) in &r.values {
            if !PLACE.contains(p) {
                k.add(p);
                value(&mut k, v);
            }
        }
        k.add(&r.text).add(&r.image_src);
        // The pictures of a Text (their characters stay the same).
        for i in cg_core::rich::layer_images(ctx.template, r.layer, ctx.data) {
            k.add(&i.src);
        }
        match motion {
            cache::Motion::Still => k.add(&0u8),
            cache::Motion::Key(x) => k.add(&x),
            cache::Motion::Moving => k.add(&1u8),
        };
        k.f32(s.sx)
            .f32(s.kx)
            .f32(s.ky)
            .f32(s.sy)
            .f32(s.tx)
            .f32(s.ty);
        k.add(&moving)
            .add(&self.font_generation)
            .add(&self.assets_generation)
            .add(ctx.lang)
            .add(ctx.time.default_tz);
        if frame_sensitive(&r.layer.kind) {
            k.f64(ctx.frame);
        }
        let (w, h) = (r.num(Prop::Width) as f32, r.num(Prop::Height) as f32);
        let mut bounds = Rect::from_xywh(0.0, 0.0, w.max(1.0), h.max(1.0))
            .unwrap_or_else(|| Rect::from_xywh(0.0, 0.0, 1.0, 1.0).expect("a rect"));
        if subtree {
            // The children: everything of them (their placement moves inside).
            let hold = ctx.template.hold_frame();
            let mut stack = vec![(r.layer.id.as_str(), Transform::identity())];
            while let Some((parent, ptf)) = stack.pop() {
                for l in ctx
                    .template
                    .layers
                    .iter()
                    .filter(|l| l.parent.as_deref() == Some(parent))
                {
                    let (def, named) = self.sprites.def(l, ctx.data_key);
                    k.add(&def);
                    if !l.shown_at(ctx.frame) {
                        continue;
                    }
                    of_graphic(&mut k, ctx, l, &named);
                    let mut c = resolve_layer(l, ctx.frame, ctx.data, hold);
                    if let Some(runs) = cg_core::rich::layer_runs(ctx.template, l, ctx.data) {
                        c.text = Some(runs.into_iter().map(|r| r.text).collect());
                    }
                    if let Some(v) = ctx.logic.get(&l.id) {
                        c.values = v.clone();
                    }
                    for (p, v) in &c.values {
                        k.add(p);
                        value(&mut k, v);
                    }
                    k.add(&c.text).add(&c.image_src);
                    for i in cg_core::rich::layer_images(ctx.template, l, ctx.data) {
                        k.add(&i.src);
                    }
                    if frame_sensitive(&l.kind) {
                        k.f64(ctx.frame);
                    }
                    let (cw, ch) = (c.num(Prop::Width) as f32, c.num(Prop::Height) as f32);
                    let ctf = ptf.pre_concat(local_transform(&c, cw, ch));
                    if let Some(b) = Rect::from_xywh(0.0, 0.0, cw.max(1.0), ch.max(1.0))
                        .and_then(|b| PathBuilder::from_rect(b).transform(ctf))
                        .map(|p| p.bounds())
                    {
                        bounds = Rect::from_ltrb(
                            bounds.left().min(b.left()),
                            bounds.top().min(b.top()),
                            bounds.right().max(b.right()),
                            bounds.bottom().max(b.bottom()),
                        )
                        .unwrap_or(bounds);
                    }
                    stack.push((l.id.as_str(), ctf));
                }
            }
        }
        (k.finish(), bounds)
    }

    /// Lays the step of `r` from its sprite, made now when none fits (the
    /// layer alone, or with its children under their drop shadow when
    /// `shadow` is given). False when the layer is drawn straight instead
    /// (it draws out of the sprite's margin, or is too big).
    #[allow(clippy::too_many_arguments)]
    fn lay_sprite(
        &mut self,
        pm: &mut Pixmap,
        ctx: &Ctx,
        r: &ResolvedLayer,
        tf: Transform,
        opacity: f32,
        mask: Option<&Mask>,
        motion: cache::Motion,
        shadow: Option<Option<(f32, f32)>>,
        base_only: bool,
    ) -> bool {
        let moving = geometry_moving(ctx, r.layer);
        // The sprite's space: device pixels less the whole-pixel part of the
        // position; while the geometry moves, the output scale only (one
        // sprite for the whole move, laid through the transform).
        let s = if moving {
            let (sx, sy) = tf.get_scale();
            Transform::from_scale(sx.max(1e-3), sy.max(1e-3))
        } else {
            Transform {
                tx: tf.tx - tf.tx.floor(),
                ty: tf.ty - tf.ty.floor(),
                ..tf
            }
        };
        let (key, bounds) = self.sprite_key(ctx, r, s, moving, motion, shadow.is_some());
        // Going by in a roll set to whole pixels a frame: laid on whole
        // pixels (its place moves by whole pixels: the same rounding on
        // every frame), so each row is as sharp as at rest.
        let whole = moving && self.rate.is_some() && snapped_crawl(ctx.template, r.layer);
        let lay = |pm: &mut Pixmap, spm: &Pixmap, x: i32, y: i32| {
            // Sprite pixels → device: through the layer's transform, from the sprite's.
            let from = s.post_translate(-x as f32, -y as f32);
            let Some(back) = from.invert() else {
                return;
            };
            let c = tf.pre_concat(back);
            if c.is_translate() {
                // (Just under the half: a place on the half pixel rounds
                // the same way whatever the last bit of its sum.)
                let (ix, iy) = if whole {
                    ((c.tx + 0.4995).floor(), (c.ty + 0.4995).floor())
                } else {
                    (c.tx.round(), c.ty.round())
                };
                if whole || ((c.tx - ix).abs() < 1e-3 && (c.ty - iy).abs() < 1e-3) {
                    scaled::composite(pm, spm, ix as i32, iy as i32, opacity, mask);
                } else {
                    let (fx, fy) = (c.tx.floor(), c.ty.floor());
                    scaled::composite_bilinear(
                        pm,
                        spm,
                        fx as i32,
                        fy as i32,
                        c.tx - fx,
                        c.ty - fy,
                        opacity,
                        mask,
                    );
                }
            } else {
                let paint = PixmapPaint {
                    opacity,
                    quality: tiny_skia::FilterQuality::Bilinear,
                    ..PixmapPaint::default()
                };
                pm.draw_pixmap(0, 0, spm.as_ref(), &paint, c, mask);
            }
        };
        // The box the drawing is expected in, in sprite space, with a margin
        // for strokes and shadows (anything beyond: drawn straight).
        let scale = {
            let (sx, sy) = s.get_scale();
            sx.abs().max(sy.abs()).max(1e-3)
        };
        let mut pad = 8.0 + r.num(Prop::StrokeWidth).abs() as f32;
        if r.layer.drop_shadow || matches!(r.layer.kind, LayerKind::Text { .. }) {
            pad += r.num(Prop::ShadowX).abs() as f32
                + r.num(Prop::ShadowY).abs() as f32
                + r.num(Prop::ShadowBlur).abs() as f32 * 1.5
                + 2.0;
        }
        let Some(b) = PathBuilder::from_rect(bounds)
            .transform(s)
            .map(|p| p.bounds())
        else {
            return false;
        };
        let pad = pad * scale;
        let (mut x0, mut y0) = (
            (b.left() - pad).floor() as i32,
            (b.top() - pad).floor() as i32,
        );
        let (mut x1, mut y1) = (
            (b.right() + pad).ceil() as i32,
            (b.bottom() + pad).ceil() as i32,
        );
        let (fw, fh) = (pm.width() as i64, pm.height() as i64);
        let too_big = |x0: i32, y0: i32, x1: i32, y1: i32| {
            let (sw, sh) = ((x1 - x0).max(1) as i64, (y1 - y0).max(1) as i64);
            sw > 8192 || sh > 8192 || sw * sh > 2 * fw * fh
        };
        // A big layer at rest (a vignette larger than the frame): only what
        // the frame shows of it, which is where it stands.
        let mut sides = [true; 4];
        let mut key = key;
        if too_big(x0, y0, x1, y1) && !moving {
            let (ox, oy) = (tf.tx.floor() as i32, tf.ty.floor() as i32);
            let (vx0, vy0) = (-ox - 2, -oy - 2);
            let (vx1, vy1) = (vx0 + fw as i32 + 4, vy0 + fh as i32 + 4);
            if x0 < vx0 {
                x0 = vx0;
                sides[0] = false;
            }
            if y0 < vy0 {
                y0 = vy0;
                sides[1] = false;
            }
            if x1 > vx1 {
                x1 = vx1;
                sides[2] = false;
            }
            if y1 > vy1 {
                y1 = vy1;
                sides[3] = false;
            }
            let mut k = sprite::Key::new();
            k.add(&key).add(&ox).add(&oy).add(&fw).add(&fh);
            key = k.finish();
        }
        if base_only {
            let mut k = sprite::Key::new();
            k.add(&key).add(&true);
            key = k.finish();
        }
        if let Some((spm, x, y)) = self.sprites.get(ctx.item_slot, &r.layer.id, key) {
            let Some(spm) = spm else {
                return false;
            };
            lay(pm, &spm, x, y);
            return true;
        }
        if too_big(x0, y0, x1, y1) || x1 <= x0 || y1 <= y0 {
            return false;
        }
        let (sw, sh) = ((x1 - x0) as u64, (y1 - y0) as u64);
        let mut spm = pool::pixmap(sw as u32, sh as u32);
        let s_in = s.post_translate(-x0 as f32, -y0 as f32);
        let pending = self.pending;
        self.in_sprite = true;
        self.steps.whole += 1;
        self.steps.base_only = base_only;
        let (under, split) = (
            std::mem::take(&mut self.steps.under),
            std::mem::take(&mut self.steps.split),
        );
        match shadow {
            Some(clip) => self.draw_shadowed(&mut spm, ctx, r, s_in, 1.0, None, clip, false),
            None => self.draw_layer(&mut spm, ctx, r, s_in, 1.0, None),
        }
        self.steps.under = under;
        self.steps.split = split;
        self.steps.whole -= 1;
        self.steps.base_only = false;
        self.in_sprite = false;
        if sprite::touches_edge(&spm, sides) {
            // Drawn beyond the margin: straight, and remembered so.
            if self.caching && self.pending == pending {
                self.sprites
                    .put(ctx.item_slot, &r.layer.id, key, None, x0, y0);
            }
            return false;
        }
        lay(pm, &spm, x0, y0);
        if self.caching && self.pending == pending {
            self.sprites
                .put(ctx.item_slot, &r.layer.id, key, Some(spm), x0, y0);
        }
        true
    }

    /// Drawing: the second step of a layer drawn in two (the map's markers
    /// over its base map), begun. Called by the widget between the two.
    pub(crate) fn sub_step(&mut self, pm: &Pixmap) {
        let s = &mut self.steps;
        if s.whole > 0 || s.plan.is_some() || !s.split {
            return;
        }
        s.split = false;
        if let Some((k, slot)) = &mut s.keep {
            if *k == s.at && slot.is_none() && !self.pending {
                *slot = Some(pm.clone());
            }
        }
        s.at += 1;
    }

    /// The mask of a mask folder, frame-sized: its mask layer drawn alone,
    /// read as a shape (or its opacity), softened, turned round when it
    /// excludes, cut by `parent`.
    fn folder_cut(
        &mut self,
        pm: &Pixmap,
        ctx: &Ctx,
        folder: &str,
        tf: Transform,
        gm: &cg_core::model::GroupMask,
        parent: Option<&Mask>,
    ) -> Option<Mask> {
        let mut alone = Pixmap::new(pm.width(), pm.height())?;
        let was = self.mask_only.replace(gm.layer.clone());
        let in_sprite = std::mem::replace(&mut self.in_sprite, true);
        self.draw_children(&mut alone, ctx, Some(folder), tf, 1.0, None);
        self.in_sprite = in_sprite;
        self.mask_only = was;
        let (w, h) = (alone.width() as usize, alone.height() as usize);
        let mut a: Vec<f32> = alone
            .data()
            .as_chunks::<4>()
            .0
            .iter()
            .map(|p| {
                let v = p[3] as f32 / 255.0;
                // Its shape: what it covers, whatever its opacity (its edge stays smooth).
                if gm.alpha {
                    v
                } else {
                    (v * 4.0).min(1.0)
                }
            })
            .collect();
        let scale = (tf.sx * tf.sy - tf.kx * tf.ky).abs().sqrt();
        shadow::blur(&mut a, w, h, gm.feather.max(0.0) * scale / 2.0);
        let mut cut = Mask::new(w as u32, h as u32)?;
        for (d, v) in cut.data_mut().iter_mut().zip(&a) {
            let v = if gm.exclude { 1.0 - v } else { *v };
            *d = (v.clamp(0.0, 1.0) * 255.0).round() as u8;
        }
        if let Some(p) = parent {
            for (d, q) in cut.data_mut().iter_mut().zip(p.data()) {
                *d = ((*d as u16 * *q as u16 + 127) / 255) as u8;
            }
        }
        Some(cut)
    }

    /// A layer with its drop shadow (`Layer::drop_shadow`), as the HTML5 renderer's CSS
    /// `drop-shadow()` on the layer's box: offset and blur in the layer's space.
    fn draw_shadowed(
        &mut self,
        pm: &mut Pixmap,
        ctx: &Ctx,
        r: &ResolvedLayer,
        tf: Transform,
        opacity: f32,
        mask: Option<&Mask>,
        clip: Option<(f32, f32)>,
        scratch: bool,
    ) {
        // A frame-sized picture, cleared (kept between shadows: no 8 MB
        // allocation each time).
        let mut content = match self.scratch.take().filter(|_| scratch) {
            Some(mut c) if (c.width(), c.height()) == (pm.width(), pm.height()) => {
                c.fill(tiny_skia::Color::TRANSPARENT);
                c
            }
            _ => match Pixmap::new(pm.width(), pm.height()) {
                Some(c) => c,
                None => return,
            },
        };
        self.draw_layer(&mut content, ctx, r, tf, 1.0, None);
        if matches!(r.layer.kind, LayerKind::Group { .. }) {
            let clip = clip
                .and_then(|(w, h)| Rect::from_xywh(0.0, 0.0, w.max(0.0), h.max(0.0)))
                .map(|rc| build_mask(&content, None, rc, tf));
            self.draw_children(&mut content, ctx, Some(&r.layer.id), tf, 1.0, clip.as_ref());
        }
        let (ox, oy) = (r.num(Prop::ShadowX) as f32, r.num(Prop::ShadowY) as f32);
        let (dx, dy) = (tf.sx * ox + tf.kx * oy, tf.ky * ox + tf.sy * oy);
        let scale = (tf.sx * tf.sy - tf.kx * tf.ky).abs().sqrt();
        let sigma = r.num(Prop::ShadowBlur).max(0.0) as f32 * scale / 2.0;
        let composed = shadow::compose(&content, r.color(Prop::ShadowColor), dx, dy, sigma);
        if self.caching && scratch {
            self.scratch = Some(content);
        }
        let Some((out, x, y)) = composed else {
            return;
        };
        let paint = PixmapPaint {
            opacity,
            ..PixmapPaint::default()
        };
        pm.draw_pixmap(x, y, out.as_ref(), &paint, Transform::identity(), mask);
    }

    /// A layer in pseudo-3D (`lifted`): it and its layers drawn flat (`tf`, a
    /// folder's `clip` cutting its layers), their thickness behind them, their
    /// drop shadow (`shadowed`), all cut by its `crop` (CSS: filter, then
    /// clip-path), then seen turned round its anchor (`a`: its space up to its
    /// rotation) at `opacity` through `mask`.
    #[allow(clippy::too_many_arguments)]
    fn draw_projected(
        &mut self,
        pm: &mut Pixmap,
        ctx: &Ctx,
        r: &ResolvedLayer,
        a: Transform,
        tf: Transform,
        opacity: f32,
        mask: Option<&Mask>,
        crop: Option<Rect>,
        clip: Option<Rect>,
        masked: Option<&cg_core::model::GroupMask>,
        shadowed: bool,
    ) {
        let mut content = match self.scratch.take() {
            Some(mut c) if (c.width(), c.height()) == (pm.width(), pm.height()) => {
                c.fill(tiny_skia::Color::TRANSPARENT);
                c
            }
            _ => match Pixmap::new(pm.width(), pm.height()) {
                Some(c) => c,
                None => return,
            },
        };
        let cut = clip.map(|rc| build_mask(&content, None, rc, tf));
        self.draw_layer(&mut content, ctx, r, tf, 1.0, None);
        if matches!(r.layer.kind, LayerKind::Group { .. }) {
            match masked {
                Some(gm) => {
                    if let Some(c) =
                        self.folder_cut(&content, ctx, &r.layer.id, tf, gm, cut.as_ref())
                    {
                        self.draw_children(&mut content, ctx, Some(&r.layer.id), tf, 1.0, Some(&c));
                    }
                }
                None => {
                    self.draw_children(&mut content, ctx, Some(&r.layer.id), tf, 1.0, cut.as_ref())
                }
            }
        }
        // The thickness, a pixel of the layer's space at a time.
        let n = r.num(Prop::Depth).max(0.0).round() as u32;
        if n > 0 {
            let (dx, dy) = depth_dir(r);
            let (vx, vy) = (tf.sx * dx + tf.kx * dy, tf.ky * dx + tf.sy * dy);
            pseudo3d::extrude(&mut content, vx, vy, n.min(400), depth_color(r));
        }
        // Its drop shadow, in its space as drawn flat.
        let mut composed = shadowed
            .then(|| {
                let (ox, oy) = (r.num(Prop::ShadowX) as f32, r.num(Prop::ShadowY) as f32);
                let (dx, dy) = (tf.sx * ox + tf.kx * oy, tf.ky * ox + tf.sy * oy);
                let scale = (tf.sx * tf.sy - tf.kx * tf.ky).abs().sqrt();
                let sigma = r.num(Prop::ShadowBlur).max(0.0) as f32 * scale / 2.0;
                shadow::compose(&content, r.color(Prop::ShadowColor), dx, dy, sigma)
            })
            .flatten();
        if let Some(rc) = crop {
            match &mut composed {
                Some((out, x, y)) => {
                    let m =
                        build_mask(out, None, rc, tf.post_translate(-(*x as f32), -(*y as f32)));
                    out.apply_mask(&m);
                }
                None => {
                    let m = build_mask(&content, None, rc, tf);
                    content.apply_mask(&m);
                }
            }
        }
        let (src, x, y) = match &composed {
            Some((out, x, y)) => (out, *x, *y),
            None => (&content, 0, 0),
        };
        let (rx, ry) = (r.num(Prop::RotateX) as f32, r.num(Prop::RotateY) as f32);
        match (rx.abs() > 1e-3 || ry.abs() > 1e-3)
            .then(|| pseudo3d::homography(a, rx, ry, r.num(Prop::Perspective) as f32))
            .flatten()
        {
            Some(h) => pseudo3d::warp(pm, src, x, y, &h, opacity, mask),
            None => {
                let paint = PixmapPaint {
                    opacity,
                    ..PixmapPaint::default()
                };
                pm.draw_pixmap(x, y, src.as_ref(), &paint, Transform::identity(), mask);
            }
        }
        if self.caching {
            self.scratch = Some(content);
        }
    }

    /// The box (`w` × `h`) of a folder whose rows go by, its ends faded over
    /// `fade` px along x (`horiz`) or y, inside `parent`: kept while it does
    /// not move (`mask::Kept`).
    fn faded_box(
        &mut self,
        pm: &Pixmap,
        (w, h): (f32, f32),
        (horiz, fade): (bool, f32),
        tf: Transform,
        parent: Option<&Mask>,
    ) -> Option<Arc<Mask>> {
        let r = Rect::from_xywh(0.0, 0.0, w.max(0.01), h.max(0.01))?;
        let (fw, fh) = (pm.width(), pm.height());
        let region = scaled::device_bounds(r, tf, fw, fh)
            .and_then(|b| {
                tiny_skia::IntRect::from_ltrb(
                    (b.left() - 3).max(0),
                    (b.top() - 3).max(0),
                    (b.right() + 3).min(fw as i32),
                    (b.bottom() + 3).min(fh as i32),
                )
            })
            .unwrap_or_else(|| tiny_skia::IntRect::from_xywh(0, 0, 1, 1).expect("a pixel"));
        let nums = [w, h, fade, tf.sx, tf.ky, tf.kx, tf.sy, tf.tx, tf.ty];
        let key = mask::Kept::key(fw, fh, &nums, horiz, parent, region);
        self.masks.get_or_make(key, || {
            let len = if horiz { w } else { h };
            let f = (fade / len.max(1.0)).clamp(0.0, 0.5);
            let end = if horiz {
                tiny_skia::Point::from_xy(w, 0.0)
            } else {
                tiny_skia::Point::from_xy(0.0, h)
            };
            let (c0, c1) = (
                tiny_skia::Color::from_rgba8(0, 0, 0, 0),
                tiny_skia::Color::from_rgba8(0, 0, 0, 255),
            );
            let mut paint = Paint::default();
            paint.set_color_rgba8(0, 0, 0, 255);
            if let Some(sh) = tiny_skia::LinearGradient::new(
                tiny_skia::Point::from_xy(0.0, 0.0),
                end,
                vec![
                    tiny_skia::GradientStop::new(0.0, c0),
                    tiny_skia::GradientStop::new(f, c1),
                    tiny_skia::GradientStop::new(1.0 - f, c1),
                    tiny_skia::GradientStop::new(1.0, c0),
                ],
                tiny_skia::SpreadMode::Pad,
                Transform::identity(),
            ) {
                paint.shader = sh;
            }
            mask::painted(fw, fh, r, &paint, tf, parent)
        })
    }

    /// A folder and its layers drawn on their own, then laid at `opacity`
    /// through `mask`; `rect`: its crop or clip.
    #[allow(clippy::too_many_arguments)]
    fn draw_faded(
        &mut self,
        pm: &mut Pixmap,
        ctx: &Ctx,
        r: &ResolvedLayer,
        tf: Transform,
        opacity: f32,
        mask: Option<&Mask>,
        rect: Option<Rect>,
    ) {
        let (fw, fh) = (pm.width(), pm.height());
        // What it can cover: its crop or clip on the frame (rows going by
        // in a strip: a ticker), or the whole frame without one.
        let whole = tiny_skia::IntRect::from_xywh(0, 0, fw, fh).expect("a frame");
        let region = match rect {
            Some(rc) => match scaled::device_bounds(rc, tf, fw, fh) {
                Some(b) => b,
                None => return,
            },
            None => whole,
        };
        // Kept transparent between uses (only `region` is cleared after).
        let mut content = match self.faded.take() {
            Some(c) if (c.width(), c.height()) == (fw, fh) => c,
            _ => match Pixmap::new(fw, fh) {
                Some(c) => c,
                None => return,
            },
        };
        let cut = rect.map(|rc| build_mask(&content, None, rc, tf));
        self.draw_layer(&mut content, ctx, r, tf, 1.0, cut.as_ref());
        self.draw_children(&mut content, ctx, Some(&r.layer.id), tf, 1.0, cut.as_ref());
        scaled::composite_region(pm, &content, region, opacity, mask);
        if self.caching {
            scaled::clear_region(&mut content, region);
            self.faded = Some(content);
        }
    }

    /// Calls `f` (a widget's drawing or motion, src/wid) with the layer's inputs.
    fn widget<R>(
        &mut self,
        pm: &mut Pixmap,
        ctx: &Ctx,
        r: &ResolvedLayer,
        tf: Transform,
        opacity: f32,
        mask: Option<&Mask>,
        f: fn(&mut wid::Draw) -> R,
    ) -> R {
        let (w, h) = (r.num(Prop::Width) as f32, r.num(Prop::Height) as f32);
        let time = ctx.time_for(r.layer);
        let null = serde_json::Value::Null;
        let state = ctx
            .item
            .and_then(|i| i.widgets.get(&r.layer.id))
            .unwrap_or(&null);
        let moving = !self.in_sprite && geometry_moving(ctx, r.layer);
        let mut d = wid::Draw {
            rd: self,
            pm,
            r,
            layer: r.layer,
            tf,
            mask,
            opacity,
            w,
            h,
            time,
            data: ctx.data,
            frame: ctx.frame,
            hold: ctx.template.hold_frame(),
            fps: ctx.fps,
            state,
            lang: ctx.lang,
            runs: cg_core::rich::layer_runs(ctx.template, r.layer, ctx.data),
            inline: cg_core::rich::layer_images(ctx.template, r.layer, ctx.data),
            moving,
            follow: match &r.layer.kind {
                LayerKind::Progress { x: c, .. } => {
                    let none = Default::default();
                    cg_core::wid::progress::followed(
                        &ctx.template.layers,
                        c,
                        ctx.item.map_or(&none, |i| &i.widgets),
                        ctx.data,
                        time.now_ms,
                        time.age_secs,
                        time.default_tz,
                    )
                }
                _ => None,
            },
        };
        f(&mut d)
    }

    fn draw_layer(
        &mut self,
        pm: &mut Pixmap,
        ctx: &Ctx,
        r: &ResolvedLayer,
        tf: Transform,
        opacity: f32,
        mask: Option<&Mask>,
    ) {
        let (w, h) = (r.num(Prop::Width) as f32, r.num(Prop::Height) as f32);
        let time = ctx.time_for(r.layer);
        // The widgets of the spec draw themselves (src/wid).
        if cg_core::wid::widget_id(&r.layer.kind).is_some()
            && self.widget(pm, ctx, r, tf, opacity, mask, wid::draw)
        {
            return;
        }
        let fill = paint_for(r.color(Prop::Fill), opacity);
        let stroke_w = r.num(Prop::StrokeWidth) as f32;
        let stroke = paint_for(r.color(Prop::Stroke), opacity);
        let kind = &r.layer.kind;
        // Widgets stay inside their box.
        let boxed;
        let mask = if matches!(
            kind,
            LayerKind::Clock { .. }
                | LayerKind::Counter { .. }
                | LayerKind::Typewriter { .. }
                | LayerKind::Rotator { .. }
                | LayerKind::BarChart { .. }
                | LayerKind::Slideshow { .. }
        ) {
            boxed = Rect::from_xywh(0.0, 0.0, w.max(1.0), h.max(1.0))
                .map(|b| build_mask(pm, mask, b, tf));
            boxed.as_ref().or(mask)
        } else {
            mask
        };
        match kind {
            LayerKind::Group { .. } => {
                // Groups paint a background only if a visible fill is set explicitly.
                if r.layer.props.contains_key(&Prop::Fill)
                    || r.layer.tracks.contains_key(&Prop::Fill)
                {
                    if let Some(path) = rounded_rect(w, h, r.num(Prop::CornerRadius) as f32) {
                        pm.fill_path(&path, &fill, FillRule::Winding, tf, mask);
                    }
                }
            }
            LayerKind::Rect { .. } => {
                if let Some(path) = rounded_rect(w, h, r.num(Prop::CornerRadius) as f32) {
                    pm.fill_path(&path, &fill, FillRule::Winding, tf, mask);
                    if stroke_w > 0.0 {
                        pm.stroke_path(
                            &path,
                            &stroke,
                            &Stroke {
                                width: stroke_w,
                                ..Default::default()
                            },
                            tf,
                            mask,
                        );
                    }
                }
            }
            LayerKind::Ellipse { .. } => {
                if let Some(path) = Rect::from_xywh(0.0, 0.0, w, h).and_then(PathBuilder::from_oval)
                {
                    pm.fill_path(&path, &fill, FillRule::Winding, tf, mask);
                    if stroke_w > 0.0 {
                        pm.stroke_path(
                            &path,
                            &stroke,
                            &Stroke {
                                width: stroke_w,
                                ..Default::default()
                            },
                            tf,
                            mask,
                        );
                    }
                }
            }
            LayerKind::Text {
                font_family,
                font_weight,
                align,
                vertical_align,
                wrap,
                decoration,
                line_height,
                overflow,
                squeeze,
                min_size,
                ..
            } => {
                let Some(content) = r.text.as_deref().filter(|t| !t.is_empty()) else {
                    return;
                };
                let Some(font) = self.fonts.font(font_family, *font_weight) else {
                    tracing::warn!(font_family, "no font available");
                    return;
                };
                let style = text::TextStyle {
                    size: r.num(Prop::FontSize) as f32,
                    letter_spacing: r.num(Prop::LetterSpacing) as f32,
                    align: *align,
                    vertical_align: *vertical_align,
                    box_w: w,
                    box_h: h,
                    line_height: line_height.unwrap_or(text::LINE_HEIGHT),
                    decoration: *decoration,
                };
                // Too long for its box: narrower and smaller, "…", or cut.
                let fit = text::fit_text(
                    &font, content, &style, *wrap, *overflow, *squeeze, *min_size,
                );
                let style = text::TextStyle {
                    size: fit.size,
                    box_w: w / fit.squeeze,
                    ..style
                };
                let boxed;
                let mask = if fit.clip {
                    boxed = Rect::from_xywh(0.0, 0.0, w.max(1.0), h.max(1.0))
                        .map(|r| build_mask(pm, mask, r, tf));
                    boxed.as_ref().or(mask)
                } else {
                    mask
                };
                let tf = tf.pre_scale(fit.squeeze, 1.0);
                if let Some(path) = text::layout_text(&font, &fit.text, &style) {
                    pm.fill_path(&path, &fill, FillRule::Winding, tf, mask);
                    if stroke_w > 0.0 {
                        pm.stroke_path(
                            &path,
                            &stroke,
                            &Stroke {
                                width: stroke_w,
                                ..Default::default()
                            },
                            tf,
                            mask,
                        );
                    }
                }
            }
            LayerKind::Clock {
                x: _,
                mode,
                format,
                timezone,
                target,
                font,
            } => {
                let text = clock_text(*mode, format, timezone, target, ctx.data, &time);
                let text = if font.uppercase {
                    text.to_uppercase()
                } else {
                    text
                };
                self.draw_text(
                    pm,
                    r,
                    font,
                    &text,
                    (font.align, font.vertical_align),
                    (0.0, 0.0, w, h),
                    tf,
                    opacity,
                    mask,
                );
            }
            LayerKind::Image { fit, .. } => {
                if let Some(src) = r.image_src.clone() {
                    self.draw_image(pm, &src, *fit, w, h, tf, opacity, mask);
                }
            }
            LayerKind::AnalogClock {
                timezone,
                seconds,
                accent,
            } => {
                let (ha, ma, sa) = widgets::clock_hands(timezone, &time);
                let d = w.min(h);
                let (cx, cy, rad) = (w / 2.0, h / 2.0, d / 2.0);
                if let Some(face) = PathBuilder::from_circle(cx, cy, rad) {
                    pm.fill_path(&face, &fill, FillRule::Winding, tf, mask);
                }
                let ink = paint_for(r.color(Prop::Stroke), opacity);
                let line = |pb: &mut PathBuilder, deg: f32, r0: f32, r1: f32| {
                    let (sn, cs) = deg.to_radians().sin_cos();
                    pb.move_to(cx + sn * r0, cy - cs * r0);
                    pb.line_to(cx + sn * r1, cy - cs * r1);
                };
                let stroke = |width: f32| Stroke {
                    width,
                    line_cap: tiny_skia::LineCap::Round,
                    ..Default::default()
                };
                let mut ticks = PathBuilder::new();
                for i in 0..12 {
                    line(
                        &mut ticks,
                        i as f32 * 30.0,
                        rad * if i % 3 == 0 { 0.78 } else { 0.84 },
                        rad * 0.92,
                    );
                }
                if let Some(p) = ticks.finish() {
                    pm.stroke_path(&p, &ink, &stroke((d * 0.02).max(1.5)), tf, mask);
                }
                for (deg, len, width) in [(ha, 0.5, 0.06), (ma, 0.74, 0.04)] {
                    let mut pb = PathBuilder::new();
                    line(&mut pb, deg as f32, -rad * 0.08, rad * len);
                    if let Some(p) = pb.finish() {
                        pm.stroke_path(&p, &ink, &stroke(d * width), tf, mask);
                    }
                }
                let accent = paint_for(Color::from_hex(accent).unwrap_or(Color::WHITE), opacity);
                if *seconds {
                    let mut pb = PathBuilder::new();
                    line(&mut pb, sa as f32, -rad * 0.15, rad * 0.86);
                    if let Some(p) = pb.finish() {
                        pm.stroke_path(&p, &accent, &stroke((d * 0.012).max(1.0)), tf, mask);
                    }
                }
                if let Some(dot) = PathBuilder::from_circle(cx, cy, d * 0.035) {
                    pm.fill_path(
                        &dot,
                        if *seconds { &accent } else { &ink },
                        FillRule::Winding,
                        tf,
                        mask,
                    );
                }
            }
            LayerKind::Counter {
                x: _,
                from,
                to,
                duration,
                decimals,
                prefix,
                suffix,
                grouping,
                font,
            } => {
                let text = widgets::counter_text(
                    from,
                    to,
                    *duration,
                    *decimals,
                    prefix,
                    suffix,
                    *grouping,
                    ctx.data,
                    time.age_secs,
                );
                self.draw_text(
                    pm,
                    r,
                    font,
                    &text,
                    (font.align, font.vertical_align),
                    (0.0, 0.0, w, h),
                    tf,
                    opacity,
                    mask,
                );
            }
            LayerKind::Progress {
                x: _,
                value,
                max,
                duration,
                track,
            } => {
                let ratio =
                    widgets::progress_ratio(value, max, *duration, ctx.data, time.age_secs) as f32;
                let radius = r.num(Prop::CornerRadius) as f32;
                let track_paint = paint_for(
                    Color::from_hex(track).unwrap_or(Color::TRANSPARENT),
                    opacity,
                );
                if let Some(p) = rounded_rect(w, h, radius) {
                    pm.fill_path(&p, &track_paint, FillRule::Winding, tf, mask);
                }
                if let Some(p) = rounded_rect(w * ratio, h, radius.min(w * ratio / 2.0)) {
                    pm.fill_path(&p, &fill, FillRule::Winding, tf, mask);
                }
            }
            LayerKind::Rotator {
                text,
                interval,
                fade,
                font,
            } => {
                let items = widgets::lines(text, ctx.data);
                if items.is_empty() {
                    return;
                }
                let (idx, alpha) =
                    widgets::rotator_state(items.len(), *interval, *fade, time.age_secs);
                let item = if font.uppercase {
                    items[idx].to_uppercase()
                } else {
                    items[idx].clone()
                };
                self.draw_text(
                    pm,
                    r,
                    font,
                    &item,
                    (font.align, font.vertical_align),
                    (0.0, 0.0, w, h),
                    tf,
                    opacity * alpha as f32,
                    mask,
                );
            }
            LayerKind::Typewriter {
                x: _,
                text,
                speed,
                cursor,
                font,
            } => {
                let shown =
                    widgets::typewriter_text(text, *speed, *cursor, ctx.data, time.age_secs);
                let shown = if font.uppercase {
                    shown.to_uppercase()
                } else {
                    shown
                };
                self.draw_text(
                    pm,
                    r,
                    font,
                    &shown,
                    (font.align, font.vertical_align),
                    (0.0, 0.0, w, h),
                    tf,
                    opacity,
                    mask,
                );
            }
            LayerKind::Slideshow {
                images,
                interval,
                fade,
                fit,
            } => {
                let list = widgets::lines(images, ctx.data);
                if list.is_empty() {
                    return;
                }
                let (cur, next, mix) =
                    widgets::slideshow_state(list.len(), *interval, *fade, time.age_secs);
                self.draw_image(
                    pm,
                    &list[cur],
                    *fit,
                    w,
                    h,
                    tf,
                    opacity * (1.0 - mix as f32),
                    mask,
                );
                if mix > 0.0 {
                    self.draw_image(pm, &list[next], *fit, w, h, tf, opacity * mix as f32, mask);
                }
            }
            // Drawn by src/wid (wid::draw returns true for them).
            LayerKind::Polygon { .. }
            | LayerKind::Pen { .. }
            | LayerKind::Table { .. }
            | LayerKind::Chart { .. }
            | LayerKind::Map { .. }
            | LayerKind::Scoreboard { .. }
            | LayerKind::SocialWall { .. }
            | LayerKind::SocialBadge { .. }
            | LayerKind::Web { .. } => {}
            LayerKind::QrCode {
                data, background, ..
            } => {
                let content = interpolate_text(data, ctx.data);
                let Some((n, modules)) = qr_modules(&content) else {
                    return;
                };
                let side = w.min(h);
                let cell = side / (n + 8) as f32; // 4-module quiet zone
                let (ox, oy) = ((w - side) / 2.0 + 4.0 * cell, (h - side) / 2.0 + 4.0 * cell);
                let bg = paint_for(Color::from_hex(background).unwrap_or(Color::WHITE), opacity);
                if let Some(rc) = Rect::from_xywh((w - side) / 2.0, (h - side) / 2.0, side, side) {
                    pm.fill_rect(rc, &bg, tf, mask);
                }
                let mut pb = PathBuilder::new();
                for (i, dark) in modules.iter().enumerate() {
                    if *dark {
                        let (x, y) = ((i % n) as f32, (i / n) as f32);
                        if let Some(rc) =
                            Rect::from_xywh(ox + x * cell, oy + y * cell, cell + 0.02, cell + 0.02)
                        {
                            pb.push_rect(rc);
                        }
                    }
                }
                if let Some(p) = pb.finish() {
                    pm.fill_path(&p, &fill, FillRule::Winding, tf, mask);
                }
            }
            LayerKind::BarChart {
                text,
                percent,
                duration,
                track,
                text_color,
                font,
            } => {
                let rows = widgets::chart_rows(text, ctx.data);
                if rows.is_empty() {
                    return;
                }
                let total: f64 = rows.iter().map(|(_, v)| v.max(0.0)).sum();
                let max = rows.iter().map(|(_, v)| *v).fold(0.0_f64, f64::max);
                let grow = widgets::grow(*duration, time.age_secs) as f32;
                let row_h = h / rows.len() as f32;
                let (label_w, value_w) = (w * 0.28, w * 0.16);
                let bar_x = label_w + w * 0.02;
                let bar_w = (w - label_w - value_w - w * 0.04).max(0.0);
                let track_paint = paint_for(
                    Color::from_hex(track).unwrap_or(Color::TRANSPARENT),
                    opacity,
                );
                let text_r = ResolvedLayer {
                    values: {
                        let mut v = r.values.clone();
                        v.insert(
                            Prop::Fill,
                            Value::Color(Color::from_hex(text_color).unwrap_or(Color::WHITE)),
                        );
                        v.insert(Prop::StrokeWidth, Value::Number(0.0));
                        v
                    },
                    ..r.clone()
                };
                for (i, (label, v)) in rows.iter().enumerate() {
                    let y = i as f32 * row_h;
                    let bh = row_h * 0.56;
                    let by = y + (row_h - bh) / 2.0;
                    if let Some(p) = rounded_rect(bar_w, bh, bh / 4.0) {
                        pm.fill_path(
                            &p,
                            &track_paint,
                            FillRule::Winding,
                            tf.pre_translate(bar_x, by),
                            mask,
                        );
                    }
                    let frac = if max > 0.0 {
                        (v / max).clamp(0.0, 1.0) as f32
                    } else {
                        0.0
                    };
                    if let Some(p) = rounded_rect(bar_w * frac * grow, bh, bh / 4.0) {
                        pm.fill_path(
                            &p,
                            &fill,
                            FillRule::Winding,
                            tf.pre_translate(bar_x, by),
                            mask,
                        );
                    }
                    let label = if font.uppercase {
                        label.to_uppercase()
                    } else {
                        label.clone()
                    };
                    self.draw_text(
                        pm,
                        &text_r,
                        font,
                        &label,
                        (TextAlign::Left, VerticalAlign::Middle),
                        (0.0, y, label_w, row_h),
                        tf,
                        opacity,
                        mask,
                    );
                    let shown = if *percent {
                        let pct = if total > 0.0 { v / total * 100.0 } else { 0.0 };
                        format!("{}%", widgets::format_number(pct * grow as f64, 0, false))
                    } else {
                        widgets::format_number(
                            v * grow as f64,
                            if v.fract() == 0.0 { 0 } else { 1 },
                            true,
                        )
                    };
                    self.draw_text(
                        pm,
                        &text_r,
                        font,
                        &shown,
                        (TextAlign::Right, VerticalAlign::Middle),
                        (w - value_w, y, value_w, row_h),
                        tf,
                        opacity,
                        mask,
                    );
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_image(
        &mut self,
        pm: &mut Pixmap,
        src: &str,
        fit: ImageFit,
        w: f32,
        h: f32,
        tf: Transform,
        opacity: f32,
        mask: Option<&Mask>,
    ) {
        if opacity <= 0.0 {
            return;
        }
        // Cover: clip to the layer box.
        let cover_mask = if fit == ImageFit::Cover {
            Rect::from_xywh(0.0, 0.0, w, h).map(|rc| build_mask(pm, mask, rc, tf))
        } else {
            None
        };
        let Some(img) = self.image(src) else { return };
        let (iw, ih) = (img.width() as f32, img.height() as f32);
        let (sx, sy) = match fit {
            ImageFit::Stretch => (w / iw, h / ih),
            ImageFit::Contain => {
                let s = (w / iw).min(h / ih);
                (s, s)
            }
            ImageFit::Cover => {
                let s = (w / iw).max(h / ih);
                (s, s)
            }
        };
        let img_tf = tf
            .pre_translate((w - iw * sx) / 2.0, (h - ih * sy) / 2.0)
            .pre_scale(sx, sy);
        let paint = PixmapPaint {
            opacity,
            quality: tiny_skia::FilterQuality::Bicubic,
            ..Default::default()
        };
        pm.draw_pixmap(
            0,
            0,
            img.as_ref(),
            &paint,
            img_tf,
            cover_mask.as_ref().or(mask),
        );
    }

    /// Draws `content` with a widget's font inside the box (x, y, w, h)
    /// of the layer.
    #[allow(clippy::too_many_arguments)]
    fn draw_text(
        &mut self,
        pm: &mut Pixmap,
        r: &ResolvedLayer,
        font: &FontStyle,
        content: &str,
        (align, vertical_align): (TextAlign, VerticalAlign),
        (x, y, w, h): (f32, f32, f32, f32),
        tf: Transform,
        opacity: f32,
        mask: Option<&Mask>,
    ) {
        if content.is_empty() {
            return;
        }
        let Some(f) = self.fonts.font(&font.font_family, font.font_weight) else {
            tracing::warn!(font = font.font_family, "no font available");
            return;
        };
        let style = text::TextStyle {
            size: r.num(Prop::FontSize) as f32,
            letter_spacing: r.num(Prop::LetterSpacing) as f32,
            align,
            vertical_align,
            box_w: w,
            box_h: h,
            line_height: text::LINE_HEIGHT,
            decoration: cg_core::TextDecoration::None,
        };
        let Some(path) = text::layout_text(&f, content, &style) else {
            return;
        };
        let tf = tf.pre_translate(x, y);
        pm.fill_path(
            &path,
            &paint_for(r.color(Prop::Fill), opacity),
            FillRule::Winding,
            tf,
            mask,
        );
        let stroke_w = r.num(Prop::StrokeWidth) as f32;
        if stroke_w > 0.0 {
            let stroke = Stroke {
                width: stroke_w,
                ..Default::default()
            };
            pm.stroke_path(
                &path,
                &paint_for(r.color(Prop::Stroke), opacity),
                &stroke,
                tf,
                mask,
            );
        }
    }

    /// Draws the picture `src` through `img_tf` (picture → frame) at
    /// `opacity`, cut by `mask`, inside the frame region `clip`: kept scaled
    /// to its size on the frame (see `scaled`), bicubic, bilinear while it
    /// moves (`moving`). Its size in pixels (None: no such picture).
    pub(crate) fn draw_picture(
        &mut self,
        pm: &mut Pixmap,
        src: &str,
        img_tf: Transform,
        moving: bool,
        opacity: f32,
        mask: Option<&Mask>,
        clip: Option<tiny_skia::IntRect>,
    ) -> Option<(u32, u32)> {
        self.image(src)?;
        let img = self.images.get(src)?.as_deref()?;
        scaled_picture(
            &mut self.scaled,
            pm,
            src,
            img,
            img_tf,
            moving,
            opacity,
            mask,
            clip,
        );
        Some((img.width(), img.height()))
    }

    fn image(&mut self, src: &str) -> Option<&Pixmap> {
        if !self.images.contains_key(src) {
            let loaded = decoded(&self.assets_dir, src);
            if loaded.is_none() {
                // A web picture not fetched yet: asked for, and looked for again.
                if is_url(src) {
                    fetch_url(src, false);
                    self.pending = true;
                    return None;
                }
                tracing::warn!(src, "image not found or unreadable");
            }
            self.images.insert(src.to_string(), loaded);
        }
        self.images.get(src).and_then(Option::as_deref)
    }

    /// The same, to keep.
    pub(crate) fn image_shared(&mut self, src: &str) -> Option<Arc<Pixmap>> {
        self.image(src)?;
        self.images.get(src).cloned().flatten()
    }
}

/// The pictures decoded, by assets folder and name: decoded once for every
/// renderer (the render threads of every picture, the thumbnails), and
/// ahead of their first frame when a project is loaded ([`preload_images`]).
type Decoded = HashMap<(PathBuf, String), Arc<Pixmap>>;
static DECODED: std::sync::OnceLock<std::sync::Mutex<Decoded>> = std::sync::OnceLock::new();
/// Held while a picture is decoded: a renderer asking for the same one
/// waits for it instead of decoding it too.
static DECODING: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn lock_decoded() -> std::sync::MutexGuard<'static, Decoded> {
    DECODED
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

/// The picture `src` of `assets_dir`, decoded (now, if no renderer met it yet).
fn decoded(assets_dir: &Path, src: &str) -> Option<Arc<Pixmap>> {
    let key = (assets_dir.to_path_buf(), src.to_string());
    let known = |key: &(PathBuf, String)| {
        let all = pool::lock_briefly(DECODED.get_or_init(Default::default))?;
        all.get(key).cloned()
    };
    if let Some(p) = known(&key) {
        return Some(p);
    }
    // One at a time when it costs nothing to wait (never behind the thread
    // that decodes ahead, which may be put aside: see `pool::lock_briefly`).
    let _one = DECODING.try_lock();
    if let Some(p) = known(&key) {
        return Some(p);
    }
    let p = Arc::new(load_image(assets_dir, src)?);
    if let Some(mut all) = pool::lock_briefly(DECODED.get_or_init(Default::default)) {
        all.insert(key, p.clone());
    }
    Some(p)
}

/// Decodes the pictures `srcs` of `assets_dir` ahead of the frames showing
/// them (a project just loaded: off the render threads); how many it read.
pub fn preload_images<'a>(assets_dir: &Path, srcs: impl IntoIterator<Item = &'a str>) -> usize {
    srcs.into_iter()
        .filter(|s| !is_url(s))
        .filter(|s| decoded(assets_dir, s).is_some())
        .count()
}

/// Draws `img` (named `key`) through `img_tf`: kept scaled when the
/// transform only scales and moves it (see `scaled`), else drawn directly.
/// Bicubic, bilinear while it moves.
pub(crate) fn scaled_picture(
    scaled: &mut scaled::Scaled,
    pm: &mut Pixmap,
    key: &str,
    img: &Pixmap,
    img_tf: Transform,
    moving: bool,
    opacity: f32,
    mask: Option<&Mask>,
    clip: Option<tiny_skia::IntRect>,
) {
    let quality = if moving {
        tiny_skia::FilterQuality::Bilinear
    } else {
        tiny_skia::FilterQuality::Bicubic
    };
    if !scaled.draw(pm, key, img, img_tf, quality, opacity, mask, clip, !moving) {
        let paint = PixmapPaint {
            opacity,
            quality,
            ..Default::default()
        };
        pm.draw_pixmap(0, 0, img.as_ref(), &paint, img_tf, mask);
    }
}

/// A picture at a web address (`http://`, `https://`).
pub fn is_url(src: &str) -> bool {
    let s = src.trim().to_ascii_lowercase();
    s.starts_with("http://") || s.starts_with("https://")
}

/// Where a web picture is kept once fetched (`<assets>/.web/<hash>`).
pub fn url_cache_path(assets_dir: &Path, url: &str) -> std::path::PathBuf {
    // FNV-1a: the same name on every run.
    let h = url.trim().bytes().fold(0xcbf2_9ce4_8422_2325_u64, |h, b| {
        (h ^ b as u64).wrapping_mul(0x0100_0000_01b3)
    });
    assets_dir.join(".web").join(format!("{h:016x}"))
}

/// Fetches a web picture into its cache file (`again`: even if it is there).
type UrlFetcher = dyn Fn(&str, bool) + Send + Sync;
static URL_FETCHER: std::sync::OnceLock<Box<UrlFetcher>> = std::sync::OnceLock::new();

/// The host (the server) fetches the web pictures the renderers ask for.
pub fn set_url_fetcher(f: Box<UrlFetcher>) {
    let _ = URL_FETCHER.set(f);
}

/// Asks the host for a web picture (nothing without a host).
pub fn fetch_url(url: &str, again: bool) {
    if let Some(f) = URL_FETCHER.get() {
        f(url.trim(), again);
    }
}

fn load_image(assets_dir: &Path, src: &str) -> Option<Pixmap> {
    if is_url(src) {
        let path = url_cache_path(assets_dir, src);
        let data = std::fs::read(&path).ok()?;
        let head = String::from_utf8_lossy(&data[..data.len().min(256)]).to_ascii_lowercase();
        if head.contains("<svg") {
            return load_svg(&path);
        }
        let img = image::load_from_memory(&data).ok()?.to_rgba8();
        return premultiplied(img);
    }
    let name = src.trim().strip_prefix("/assets/")?;
    // In the assets only (not `/assets//etc/…`, `..`, a drive or a share).
    let rel = Path::new(name);
    if !rel
        .components()
        .all(|c| matches!(c, std::path::Component::Normal(_)))
        || name.contains(['\\', ':'])
    {
        return None;
    }
    let path = assets_dir.join(rel);
    if name.to_ascii_lowercase().ends_with(".svg") {
        return load_svg(&path);
    }
    premultiplied(image::open(path).ok()?.to_rgba8())
}

fn premultiplied(img: image::RgbaImage) -> Option<Pixmap> {
    let (w, h) = img.dimensions();
    let mut data = img.into_raw();
    for px in data.as_chunks_mut::<4>().0 {
        let a = px[3] as u16;
        for c in &mut px[..3] {
            *c = ((*c as u16 * a + 127) / 255) as u8;
        }
    }
    Pixmap::from_vec(data, tiny_skia::IntSize::from_wh(w, h)?)
}

/// How SVGs are read: the pictures they hold in themselves (`data:`), no
/// file of the machine their `<image>` would name.
pub fn svg_options() -> resvg::usvg::Options<'static> {
    let mut o = resvg::usvg::Options::default();
    o.image_href_resolver.resolve_string = Box::new(|_, _| None);
    o
}

/// An SVG drawn into a picture (2048 px on its long side: sharp when scaled
/// down, as logos are).
fn load_svg(path: &Path) -> Option<Pixmap> {
    let data = std::fs::read(path).ok()?;
    let tree = resvg::usvg::Tree::from_data(&data, &svg_options()).ok()?;
    let size = tree.size();
    let k = 2048.0 / size.width().max(size.height()).max(1.0);
    let (w, h) = (
        (size.width() * k).round().max(1.0) as u32,
        (size.height() * k).round().max(1.0) as u32,
    );
    let mut pm = Pixmap::new(w, h)?;
    resvg::render(&tree, Transform::from_scale(k, k), &mut pm.as_mut());
    Some(pm)
}

/// Where a graphic on air fixed to the set is drawn (`TemplateTrack::place`,
/// its tracking not cut by the operator), in the `w` × `h` picture it is
/// laid out in (none: nowhere, its camera looks away); whether its camera
/// moves it. None: where it was designed.
fn placed(
    t: &Template,
    item: &cg_core::PlayoutItem,
    state: &ChannelState,
    w: f64,
    h: f64,
) -> Option<(Option<Transform>, bool)> {
    let track = &t.track;
    let cam = track
        .camera
        .as_ref()
        .filter(|_| track.tracking && !item.off.no_tracking)?;
    let seen = state.cameras.get(cam);
    let moving = seen.is_some() && track.pose.anchor.is_some();
    let tf = track
        .place(seen, w, h)
        .map(|(k, x, y)| Transform::from_row(k as f32, 0.0, 0.0, k as f32, x as f32, y as f32));
    Some((tf, moving))
}

/// The layer or one of its parents repeats a movement (`Layer::motion`).
fn loops(t: &Template, layer: &cg_core::Layer) -> bool {
    let mut at = Some(layer);
    for _ in 0..64 {
        let Some(l) = at else { break };
        let repeats = l.motion.as_ref().is_some_and(|m| !slide(m));
        if repeats {
            return true;
        }
        at = l
            .parent
            .as_deref()
            .and_then(|id| t.layers.iter().find(|x| x.id == id));
    }
    false
}

/// A movement that only carries the layer along its axis (a list's rows
/// going by: a crawl, pages): its picture stays the same.
fn slide(m: &cg_core::Motion) -> bool {
    matches!(
        m.kind,
        cg_core::MotionKind::Crawl | cg_core::MotionKind::Step
    )
}

/// The layer or one of its parents goes by in a crawl or pages
/// (`Layer::motion`), below `upto` (that layer and its parents left out:
/// they move the whole sprite of `upto`, not what is in it).
fn slides(t: &Template, layer: &cg_core::Layer, upto: Option<&str>) -> bool {
    let mut at = Some(layer);
    for _ in 0..64 {
        let Some(l) = at else { break };
        if upto == Some(l.id.as_str()) {
            return false;
        }
        if l.motion.as_ref().is_some_and(slide) {
            return true;
        }
        at = l
            .parent
            .as_deref()
            .and_then(|id| t.layers.iter().find(|x| x.id == id));
    }
    false
}

/// The layer goes by in a crawl set to whole pixels a frame (`Motion::snap`),
/// its own or a parent's, and nothing else moves it.
fn snapped_crawl(t: &Template, layer: &cg_core::Layer) -> bool {
    let mut at = Some(layer);
    let mut found = false;
    for _ in 0..64 {
        let Some(l) = at else { break };
        // Keyframes on its geometry: placed to the fraction.
        if l.tracks.values().any(|k| k.len() > 1) {
            return false;
        }
        match &l.motion {
            Some(m) if m.kind == cg_core::MotionKind::Crawl && m.snap => found = true,
            Some(_) => return false,
            None => {}
        }
        at = l
            .parent
            .as_deref()
            .and_then(|id| t.layers.iter().find(|x| x.id == id));
    }
    found
}

/// The crawl or pages of `l` move it on this frame (not paused, not at
/// rest on a page, nor at the end of a single pass).
fn slide_moves(ctx: &Ctx, l: &cg_core::Layer, m: &cg_core::Motion) -> bool {
    let Some(item) = ctx.item else {
        return false;
    };
    let paused = match item.clocks.get(cg_core::lists::clock_id(&l.id)) {
        Some(c) => c.paused_at.is_some(),
        None => l.manual_start,
    };
    if paused {
        return false;
    }
    let fps = ctx.fps.max(1.0);
    // As `anim::apply_motion` places it.
    let at = |frame: f64, age: f64| {
        if frame < m.from || m.period <= 0.0 {
            0.0
        } else {
            cg_core::anim::travel(m, (age - m.from / fps).max(0.0))
        }
    };
    // Moving from the frame before to the next (a frame at rest beside one
    // that moves, at the start or the end of a page's slide, stays sharp).
    let (age, dt) = (ctx.time_for(l).age_secs, 1.0 / fps);
    let here = at(ctx.frame, age);
    here != at(ctx.frame + 1.0, age + dt) && here != at(ctx.frame - 1.0, (age - dt).max(0.0))
}

/// The layer or one of its parents moves, turns or changes size between
/// this frame and the next (keyframes, a crawl or pages going by):
/// pictures are then scaled with a cheaper filter (bilinear) than at rest
/// (bicubic), and its sprite is laid at the fraction of its position.
fn geometry_moving(ctx: &Ctx, layer: &cg_core::Layer) -> bool {
    let (t, frame) = (ctx.template, ctx.frame);
    const GEOMETRY: [Prop; 9] = [
        Prop::X,
        Prop::Y,
        Prop::Width,
        Prop::Height,
        Prop::AnchorX,
        Prop::AnchorY,
        Prop::Rotation,
        Prop::ScaleX,
        Prop::ScaleY,
    ];
    let mut at = Some(layer);
    for _ in 0..64 {
        let Some(l) = at else { break };
        let moves = GEOMETRY.iter().any(|p| {
            l.tracks.get(p).is_some_and(|k| {
                k.len() > 1
                    && cg_core::anim::sample_track(k, frame)
                        != cg_core::anim::sample_track(k, frame + 1.0)
            })
        });
        if moves
            || l.motion
                .as_ref()
                .is_some_and(|m| slide(m) && slide_moves(ctx, l, m))
        {
            return true;
        }
        at = l
            .parent
            .as_deref()
            .and_then(|id| t.layers.iter().find(|x| x.id == id));
    }
    false
}

/// Same convention as the web renderer: position is the top-left of the box
/// in parent space, rotation/scale happen around the anchor point.
fn local_transform(r: &ResolvedLayer, w: f32, h: f32) -> Transform {
    let ax = r.num(Prop::AnchorX) as f32 * w;
    let ay = r.num(Prop::AnchorY) as f32 * h;
    turned(r, w, h)
        .pre_concat(skew(r))
        .pre_scale(r.num(Prop::ScaleX) as f32, r.num(Prop::ScaleY) as f32)
        .pre_translate(-ax, -ay)
}

/// The layer's space up to its anchor and rotation (its pseudo-3D turn happens there).
fn turned(r: &ResolvedLayer, w: f32, h: f32) -> Transform {
    let ax = r.num(Prop::AnchorX) as f32 * w;
    let ay = r.num(Prop::AnchorY) as f32 * h;
    Transform::from_translate(r.num(Prop::X) as f32 + ax, r.num(Prop::Y) as f32 + ay)
        .pre_rotate(r.num(Prop::Rotation) as f32)
}

/// CSS `skew(x, y)`: x' = x + tan(x)·y, y' = tan(y)·x + y.
fn skew(r: &ResolvedLayer) -> Transform {
    let kx = (r.num(Prop::SkewX) as f32)
        .clamp(-89.0, 89.0)
        .to_radians()
        .tan();
    let ky = (r.num(Prop::SkewY) as f32)
        .clamp(-89.0, 89.0)
        .to_radians()
        .tan();
    Transform::from_row(1.0, ky, kx, 1.0, 0.0, 0.0)
}

/// Turned round X / Y, or with a thickness: drawn flat, then seen in perspective.
fn lifted(r: &ResolvedLayer) -> bool {
    r.num(Prop::RotateX).abs() > 1e-3
        || r.num(Prop::RotateY).abs() > 1e-3
        || r.num(Prop::Depth) >= 0.5
}

/// The colour of a layer's thickness (premultiplied, opaque): its fill darker
/// (shapes, texts), else a dark blue. Same as the HTML5 renderer (depthColor).
fn depth_color(r: &ResolvedLayer) -> [u8; 4] {
    let shaped = matches!(
        r.layer.kind,
        LayerKind::Rect { .. }
            | LayerKind::Ellipse { .. }
            | LayerKind::Polygon { .. }
            | LayerKind::Pen { .. }
            | LayerKind::Text { .. }
    );
    let [cr, cg, cb] = if shaped {
        let c = r.color(Prop::Fill).0;
        [c[0] * 0.45, c[1] * 0.45, c[2] * 0.45]
    } else {
        [58.0 / 255.0, 68.0 / 255.0, 118.0 / 255.0]
    };
    let b = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
    [b(cr), b(cg), b(cb), 255]
}

/// The direction of the thickness in the layer's space: away from the eye,
/// down right when it faces it.
fn depth_dir(r: &ResolvedLayer) -> (f32, f32) {
    let (dx, dy) = (
        -(r.num(Prop::RotateY) as f32).to_radians().sin(),
        (r.num(Prop::RotateX) as f32).to_radians().sin(),
    );
    let n = (dx * dx + dy * dy).sqrt();
    if n < 1e-3 {
        (
            std::f32::consts::FRAC_1_SQRT_2,
            std::f32::consts::FRAC_1_SQRT_2,
        )
    } else {
        (dx / n, dy / n)
    }
}

/// Returns `None` when no crop is set, `Some(None)` when fully cropped.
fn crop_rect(r: &ResolvedLayer, w: f32, h: f32) -> Option<Option<Rect>> {
    let (l, rt, t, b) = (
        r.num(Prop::CropLeft) as f32,
        r.num(Prop::CropRight) as f32,
        r.num(Prop::CropTop) as f32,
        r.num(Prop::CropBottom) as f32,
    );
    if l <= 0.0 && rt <= 0.0 && t <= 0.0 && b <= 0.0 {
        return None;
    }
    let x0 = w * l.clamp(0.0, 1.0);
    let x1 = w * (1.0 - rt.clamp(0.0, 1.0));
    let y0 = h * t.clamp(0.0, 1.0);
    let y1 = h * (1.0 - b.clamp(0.0, 1.0));
    Some(Rect::from_ltrb(x0, y0, x1, y1))
}

/// The mask of a mask folder (its layer `id`), if it is one.
fn folder_mask<'a>(t: &'a Template, id: &str) -> Option<&'a cg_core::model::GroupMask> {
    t.layers
        .iter()
        .find(|l| l.id == id)
        .and_then(|l| match &l.kind {
            LayerKind::Group { mask: Some(m), .. } if !m.layer.is_empty() => Some(m),
            _ => None,
        })
}

impl Renderer {
    /// Where the people are not, over the frame (and inside `parent`).
    fn behind_people(
        &mut self,
        pm: &Pixmap,
        people: &cg_core::tracking::People,
        parent: Option<&Mask>,
    ) -> Mask {
        let (w, h) = (pm.width(), pm.height());
        let key = people as *const cg_core::tracking::People as usize;
        let kept = self
            .behind
            .as_ref()
            .is_some_and(|(k, m)| *k == key && m.width() == w && m.height() == h);
        if !kept {
            let mut m = Mask::new(w, h).expect("valid size");
            not_people(people, w, h, m.data_mut());
            self.behind = Some((key, m));
        }
        let (_, m) = self.behind.as_ref().expect("just set");
        let mut out = m.clone();
        if let Some(p) = parent.filter(|p| p.width() == w && p.height() == h) {
            for (o, p) in out.data_mut().iter_mut().zip(p.data()) {
                *o = ((*o as u16 * *p as u16 + 127) / 255) as u8;
            }
        }
        out
    }
}

/// 255 where there is no person, 0 on them: `people` stretched over a
/// `w` × `h` picture (between its points).
fn not_people(people: &cg_core::tracking::People, w: u32, h: u32, out: &mut [u8]) {
    let (pw, ph) = (people.width as usize, people.height as usize);
    if pw == 0 || ph == 0 || people.data.len() < pw * ph {
        out.fill(255);
        return;
    }
    // Each column: the two points it falls between, and how far.
    let cols: Vec<(usize, usize, u32)> = (0..w)
        .map(|x| {
            let fx = ((x as f32 + 0.5) * pw as f32 / w as f32 - 0.5).clamp(0.0, (pw - 1) as f32);
            let x0 = fx.floor() as usize;
            (x0, (x0 + 1).min(pw - 1), ((fx - x0 as f32) * 256.0) as u32)
        })
        .collect();
    let mut row = vec![0u32; pw];
    for y in 0..h as usize {
        let fy = ((y as f32 + 0.5) * ph as f32 / h as f32 - 0.5).clamp(0.0, (ph - 1) as f32);
        let y0 = fy.floor() as usize;
        let y1 = (y0 + 1).min(ph - 1);
        let ky = ((fy - y0 as f32) * 256.0) as u32;
        let (a, b) = (&people.data[y0 * pw..][..pw], &people.data[y1 * pw..][..pw]);
        for (r, (a, b)) in row.iter_mut().zip(a.iter().zip(b)) {
            *r = *a as u32 * (256 - ky) + *b as u32 * ky;
        }
        let line = &mut out[y * w as usize..][..w as usize];
        for (o, (x0, x1, kx)) in line.iter_mut().zip(&cols) {
            let v = (row[*x0] * (256 - kx) + row[*x1] * kx) >> 16;
            *o = 255 - v.min(255) as u8;
        }
    }
}

fn build_mask(pm: &Pixmap, parent: Option<&Mask>, rect: Rect, tf: Transform) -> Mask {
    let path = PathBuilder::from_rect(rect);
    match parent {
        Some(p) => mask::intersect(p, &path, tf),
        None => {
            let mut m = Mask::new(pm.width(), pm.height()).expect("valid size");
            m.fill_path(&path, FillRule::Winding, true, tf);
            m
        }
    }
}

fn paint_for(c: Color, opacity: f32) -> Paint<'static> {
    let [r, g, b, a] = c.0;
    let mut p = Paint::default();
    p.set_color(
        tiny_skia::Color::from_rgba(
            r.clamp(0.0, 1.0),
            g.clamp(0.0, 1.0),
            b.clamp(0.0, 1.0),
            (a * opacity).clamp(0.0, 1.0),
        )
        .unwrap_or(tiny_skia::Color::TRANSPARENT),
    );
    p.anti_alias = true;
    p
}

fn rounded_rect(w: f32, h: f32, radius: f32) -> Option<tiny_skia::Path> {
    if w <= 0.0 || h <= 0.0 {
        return None;
    }
    let r = radius.clamp(0.0, w.min(h) / 2.0);
    if r <= 0.0 {
        return Some(PathBuilder::from_rect(Rect::from_xywh(0.0, 0.0, w, h)?));
    }
    // Circular arcs approximated with cubics (kappa).
    let k = r * 0.552_284_8;
    let mut pb = PathBuilder::new();
    pb.move_to(r, 0.0);
    pb.line_to(w - r, 0.0);
    pb.cubic_to(w - r + k, 0.0, w, r - k, w, r);
    pb.line_to(w, h - r);
    pb.cubic_to(w, h - r + k, w - r + k, h, w - r, h);
    pb.line_to(r, h);
    pb.cubic_to(r - k, h, 0.0, h - r + k, 0.0, h - r);
    pb.line_to(0.0, r);
    pb.cubic_to(0.0, r - k, r - k, 0.0, r, 0.0);
    pb.close();
    pb.finish()
}

#[cfg(test)]
mod tests {
    /// Layers at rest laid from their sprites are the layers drawn straight
    /// (to the rounding of laying premultiplied pixels twice), fractions of
    /// positions included; moving, they are laid bilinear, close to it.
    #[test]
    fn sprites_draw_what_straight_drawing_does() {
        use super::*;
        let project = cg_core::sample::demo_project();
        let t: Template = serde_json::from_value(serde_json::json!({
            "id": "sp", "name": "S", "duration": 100.0, "markers": [], "fields": [], "zone": "",
            "layers": [
                {"id": "a", "name": "Card", "type": "rect", "dropShadow": true,
                 "props": {"x": 100.5, "y": 80.25, "width": 500.0, "height": 240.0, "fill": [0.9, 0.3, 0.2, 1.0], "cornerRadius": 18.0, "shadowBlur": 24.0, "shadowX": 0.0, "shadowY": 10.0, "shadowColor": [0.0, 0.0, 0.0, 0.6]}},
                {"id": "b", "name": "Disc", "type": "ellipse",
                 "props": {"x": 700.0, "y": 60.0, "width": 300.0, "height": 300.0, "fill": [0.2, 0.5, 0.9, 1.0]},
                 "tracks": {"x": [{"frame": 0.0, "value": 700.0, "easing": {"type": "linear"}}, {"frame": 50.0, "value": 900.0, "easing": {"type": "linear"}}]}},
                {"id": "c", "name": "Text", "type": "text", "text": "Bonjour le monde", "fontFamily": "Inter", "fontWeight": 700,
                 "props": {"x": 120.75, "y": 400.0, "width": 800.0, "height": 120.0, "fontSize": 72.0, "fill": [1.0, 1.0, 1.0, 1.0]}},
                {"id": "g", "name": "Group", "type": "group", "dropShadow": true,
                 "props": {"x": 300.0, "y": 560.0, "width": 400.0, "height": 160.0, "shadowBlur": 12.0, "shadowY": 6.0, "shadowColor": [0.0, 0.0, 0.0, 0.5]}},
                {"id": "h", "name": "In group", "type": "rect", "parent": "g",
                 "props": {"x": 20.0, "y": 20.0, "width": 360.0, "height": 120.0, "fill": [0.3, 0.8, 0.4, 1.0]}}
            ]
        }))
        .unwrap();
        let dir = std::env::temp_dir().join("cg-render-test-assets");
        let mut with = Renderer::new(&dir);
        let mut without = Renderer::new(&dir);
        without.set_sprites(false);
        let data = Data::default();
        let diff = |frame: f64, with: &mut Renderer, without: &mut Renderer| {
            let a = with.render_template(&project, &t, "main", frame, &data);
            let b = without.render_template(&project, &t, "main", frame, &data);
            let (mut max, mut n) = (0u8, 0usize);
            for (x, y) in a.data.iter().zip(&b.data) {
                let d = x.abs_diff(*y);
                max = max.max(d);
                n += usize::from(d > 1);
            }
            (max, n)
        };
        // At rest (frame 60: the disc stopped), twice (the second from the
        // sprites kept). A few edge pixels differ by one coverage step (the
        // path's coordinates rounded in another place).
        for _ in 0..2 {
            let (max, n) = diff(60.0, &mut with, &mut without);
            assert!(
                max <= 24 && n <= 64,
                "at rest, sprites differ by {max} on {n} bytes"
            );
        }
        assert!(with.sprites.found > 0, "sprites laid again");
        // Moving (the disc slides): laid bilinear, close to the straight drawing.
        let (max, n) = diff(25.0, &mut with, &mut without);
        assert!(
            n < 20_000,
            "moving, {n} bytes differ by more than 1 (max {max})"
        );
    }

    /// A mask folder: its others seen in its mask's shape (or outside it), the
    /// mask itself not drawn.
    #[test]
    fn a_mask_folder_shows_its_layers_in_its_mask() {
        use super::*;
        let project = cg_core::sample::demo_project();
        let make = |exclude: bool| -> Template {
            serde_json::from_value(serde_json::json!({
                "id": "mk", "name": "M", "duration": 10.0, "markers": [], "fields": [], "zone": "",
                "layers": [
                    {"id": "g", "name": "Masque", "type": "group", "mask": {"layer": "m", "exclude": exclude},
                     "props": {"x": 0.0, "y": 0.0, "width": 1920.0, "height": 1080.0}},
                    {"id": "p", "name": "Photo", "type": "rect", "parent": "g",
                     "props": {"x": 0.0, "y": 0.0, "width": 1920.0, "height": 1080.0, "fill": [1.0, 0.0, 0.0, 1.0]}},
                    {"id": "m", "name": "Cadre", "type": "rect", "parent": "g",
                     "props": {"x": 0.0, "y": 0.0, "width": 960.0, "height": 1080.0, "fill": [0.0, 0.0, 1.0, 1.0]}}
                ]
            }))
            .unwrap()
        };
        let dir = std::env::temp_dir().join("cg-render-test-assets");
        let mut r = Renderer::new(&dir);
        let data = Data::default();
        let px = |f: &Frame, x: usize, y: usize| {
            let i = (y * f.width as usize + x) * 4;
            [f.data[i], f.data[i + 1], f.data[i + 2], f.data[i + 3]]
        };
        let f = r.render_template(&project, &make(false), "main", 1.0, &data);
        let (w, h) = (f.width as usize, f.height as usize);
        // Inside the mask: the photo (red), never the mask's blue.
        assert_eq!(px(&f, w / 4, h / 2), [255, 0, 0, 255]);
        // Outside: nothing.
        assert_eq!(px(&f, 3 * w / 4, h / 2)[3], 0);
        let f = r.render_template(&project, &make(true), "main", 1.0, &data);
        assert_eq!(px(&f, w / 4, h / 2)[3], 0);
        assert_eq!(px(&f, 3 * w / 4, h / 2), [255, 0, 0, 255]);
    }

    /// A folder at half opacity: its layers laid together (the red one under
    /// the blue one not seen through it), as the browser does.
    #[test]
    fn a_faded_folder_is_laid_as_one() {
        use super::*;
        let project = cg_core::sample::demo_project();
        let rect = |id: &str, fill: [f32; 4]| {
            serde_json::json!({"id": id, "name": id, "type": "rect", "parent": "g",
             "props": {"x": 0.0, "y": 0.0, "width": 200.0, "height": 200.0, "fill": fill}})
        };
        let t: Template = serde_json::from_value(serde_json::json!({
            "id": "fd", "name": "F", "duration": 10.0, "markers": [], "fields": [], "zone": "",
            "layers": [
                {"id": "g", "name": "Dossier", "type": "group",
                 "props": {"x": 0.0, "y": 0.0, "width": 200.0, "height": 200.0, "opacity": 0.5}},
                rect("r", [1.0, 0.0, 0.0, 1.0]),
                rect("b", [0.0, 0.0, 1.0, 1.0])
            ]
        }))
        .unwrap();
        let dir = std::env::temp_dir().join("cg-render-test-assets");
        let mut r = Renderer::new(&dir);
        let f = r.render_template(&project, &t, "main", 1.0, &Data::default());
        let i = (100 * f.width as usize + 100) * 4;
        let p = [f.data[i], f.data[i + 1], f.data[i + 2], f.data[i + 3]];
        assert!(p[0] <= 1 && p[1] == 0 && p[3].abs_diff(128) <= 1, "{p:?}");
    }

    /// An image's path stays in the assets.
    #[test]
    fn images_are_read_in_the_assets_only() {
        let dir = std::env::temp_dir().join("cg-render-test-assets");
        for src in [
            "/assets//etc/hosts.png",
            "/assets/../x.png",
            "/assets/C:/x.png",
            "/assets/\\\\host\\s\\x.png",
        ] {
            assert!(super::load_image(&dir, src).is_none(), "{src}");
        }
    }

    /// Over a live picture: the graphics where they draw, the picture
    /// (scaled to fit, on black) elsewhere; opaque.
    #[test]
    fn a_source_of_another_size_is_fitted_on_black() {
        // 4:3 into 16:9: bars left and right, the colour kept inside.
        let mut live = Pixmap::new(160, 120).unwrap();
        live.fill(tiny_skia::Color::from_rgba8(200, 100, 50, 255));
        let out = fit_picture(&live, 320, 180);
        let px = |x: usize, y: usize| &out.data()[(y * 320 + x) * 4..(y * 320 + x) * 4 + 4];
        assert_eq!(px(5, 90), &[0, 0, 0, 255]);
        assert_eq!(px(314, 90), &[0, 0, 0, 255]);
        for (x, y) in [(40, 0), (160, 90), (279, 179)] {
            assert_eq!(px(x, y), &[200, 100, 50, 255], "at {x},{y}");
        }
        // A ramp stays a ramp (no step where the bands meet).
        let mut ramp = Pixmap::new(64, 64).unwrap();
        for (i, p) in ramp
            .data_mut()
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .enumerate()
        {
            let v = (i / 64 * 4) as u8;
            p.copy_from_slice(&[v, v, v, 255]);
        }
        let up = fit_picture(&ramp, 96, 96);
        let col: Vec<u8> = (0..96).map(|y| up.data()[(y * 96 + 10) * 4]).collect();
        assert!(
            col.windows(2).all(|w| w[1] >= w[0] && w[1] - w[0] <= 4),
            "{col:?}"
        );
    }

    #[test]
    fn graphics_are_keyed_over_the_live_picture() {
        use super::*;
        let mut g = Frame::blank(4, 2);
        // A half-transparent red pixel at (0, 0) (premultiplied).
        g.data[..4].copy_from_slice(&[128, 0, 0, 128]);
        let mut live = Pixmap::new(2, 1).unwrap();
        live.fill(tiny_skia::Color::from_rgba8(0, 0, 200, 255));
        let f = over_live(&g, &live);
        let px = |x: usize, y: usize| &f.data[(y * 4 + x) * 4..(y * 4 + x) * 4 + 4];
        assert!(f.data.chunks(4).all(|p| p[3] == 255));
        // Red over blue at (0, 0), blue elsewhere (2×1 scaled to 4×2).
        assert_eq!(px(0, 0)[0], 128);
        assert!(px(0, 0)[2] > 90 && px(0, 0)[2] < 110);
        assert_eq!(px(3, 1), &[0, 0, 200, 255]);
    }

    #[test]
    fn a_web_picture_is_read_from_its_cache() {
        let dir = std::env::temp_dir().join(format!("cg-web-{}", std::process::id()));
        let url = "https://example.com/logo.png?v=2";
        assert!(is_url(url) && !is_url("/assets/a.png"));
        let path = url_cache_path(&dir, url);
        assert!(load_image(&dir, url).is_none());
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        image::RgbaImage::from_pixel(3, 2, image::Rgba([255, 0, 0, 255]))
            .save_with_format(&path, image::ImageFormat::Png)
            .unwrap();
        let pm = load_image(&dir, url).expect("read from the cache");
        assert_eq!((pm.width(), pm.height()), (3, 2));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_slate_fills_the_frame() {
        let dir = std::env::temp_dir().join(format!("cg-slate-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        // 4×1: red then blue halves; in a 2×2 frame it is cropped to its middle.
        let img = image::RgbaImage::from_fn(4, 1, |x, _| {
            if x < 2 {
                image::Rgba([255, 0, 0, 255])
            } else {
                image::Rgba([0, 0, 255, 255])
            }
        });
        img.save(dir.join("slate.png")).unwrap();
        let mut r = Renderer::new(&dir);
        let f = r.render_slate(
            "/assets/slate.png",
            OutputFormat {
                width: 2,
                height: 2,
            },
        );
        assert_eq!((f.width, f.height), (2, 2));
        assert!(
            f.data.chunks(4).all(|p| p[3] == 255),
            "covers the whole frame"
        );
        assert!(f.data[0] > 150 && f.data[6] > 150, "red left, blue right");
        // No picture: transparent.
        let f = r.render_slate(
            "/assets/missing.png",
            OutputFormat {
                width: 2,
                height: 2,
            },
        );
        assert!(f.data.iter().all(|b| *b == 0));
        let _ = std::fs::remove_dir_all(&dir);
    }

    use super::*;
    use cg_core::{sample, Command};

    const OUT: OutputFormat = OutputFormat {
        width: 1920,
        height: 1080,
    };

    #[test]
    fn only_the_zone_shows_on_air() {
        let mut project = sample::demo_project();
        // The credits (a full-frame shade) taken in a top-left zone.
        project.zones = vec![cg_core::Zone {
            id: "top-left".into(),
            name: "Top left".into(),
            layer: 50,
            color: String::new(),
            transition: cg_core::ZoneTransition::Cut,
            areas: Default::default(),
        }];
        let mut state = ChannelState::default();
        state
            .apply(
                &project,
                Command::Take {
                    off: Default::default(),
                    zone: None,
                    layer: Some(50),
                    template_id: "credits".into(),
                    data: None,
                    rundown_id: None,
                },
            )
            .unwrap();
        for _ in 0..60 {
            state.tick(1.0);
        }
        let mut r = Renderer::new(std::env::temp_dir().join("cg-render-test-assets"));
        let f = r.render_channel(&project, &state, OUT, "UTC");
        let alpha = |x: usize, y: usize| f.data[(y * 1920 + x) * 4 + 3];
        // Top-left zone: 4 %..28 % x 5 %..19 % of the frame.
        assert!(alpha(200, 100) > 0);
        assert_eq!(alpha(1500, 800), 0);
    }

    #[test]
    fn a_layer_shows_only_within_its_span() {
        let mut project = sample::demo_project();
        project.zones = vec![cg_core::Zone {
            id: "top-left".into(),
            name: "Top left".into(),
            layer: 50,
            color: String::new(),
            transition: cg_core::ZoneTransition::Cut,
            areas: Default::default(),
        }];
        // Every layer of the credits shown from frame 0 to 8 only.
        let t = project
            .templates
            .iter_mut()
            .find(|t| t.id == "credits")
            .unwrap();
        for l in &mut t.layers {
            l.span = Some(cg_core::Span { from: 0.0, to: 8.0 });
        }
        let mut state = ChannelState::default();
        state
            .apply(
                &project,
                Command::Take {
                    off: Default::default(),
                    zone: None,
                    layer: Some(50),
                    template_id: "credits".into(),
                    data: None,
                    rundown_id: None,
                },
            )
            .unwrap();
        let mut r = Renderer::new(std::env::temp_dir().join("cg-render-test-assets"));
        let alpha = |f: &Frame| f.data[(100 * 1920 + 200) * 4 + 3];
        for _ in 0..5 {
            state.tick(1.0);
        }
        let f = r.render_channel(&project, &state, OUT, "UTC");
        assert!(alpha(&f) > 0, "shown at frame 5");
        // Held at its pause (frame 12): gone.
        for _ in 0..20 {
            state.tick(1.0);
        }
        let f = r.render_channel(&project, &state, OUT, "UTC");
        assert_eq!(alpha(&f), 0, "gone after frame 8");
    }

    #[test]
    fn an_update_cross_fades() {
        let project = sample::demo_project();
        let mut state = ChannelState::default();
        let data =
            |name: &str| std::collections::BTreeMap::from([("name".to_string(), name.to_string())]);
        state
            .apply(
                &project,
                Command::Take {
                    off: Default::default(),
                    zone: Some("lower-third".into()),
                    layer: None,
                    template_id: "lower-third".into(),
                    data: Some(data("A")),
                    rundown_id: None,
                },
            )
            .unwrap();
        for _ in 0..200 {
            state.tick(1.0);
        }
        let mut r = Renderer::new(std::env::temp_dir().join("cg-render-test-assets"));
        let old = r.render_channel(&project, &state, OUT, "UTC");
        let update = |fade| Command::Update {
            zone: Some("lower-third".into()),
            layer: None,
            data: data("Wolfgang Amadeus Mozart"),
            fade,
        };
        let mut cut = state.clone();
        cut.apply(&project, update(false)).unwrap();
        let new = r.render_channel(&project, &cut, OUT, "UTC");
        assert_ne!(old.data, new.data);
        // Halfway through the fade: half the old picture plus half the new one.
        state.apply(&project, update(true)).unwrap();
        let f = state
            .layers
            .values_mut()
            .next()
            .unwrap()
            .fade
            .as_mut()
            .unwrap();
        f.frame = f.length / 2.0;
        let mid = r.render_channel(&project, &state, OUT, "UTC");
        let worst = (0..mid.data.len())
            .map(|i| (mid.data[i] as i32 - (old.data[i] as i32 + new.data[i] as i32) / 2).abs())
            .max()
            .unwrap();
        assert!(worst <= 2, "off by {worst}");
    }

    #[test]
    fn a_fade_zone_draws_the_graphic_going_under_the_new_one() {
        let mut project = sample::demo_project();
        let data =
            |name: &str| std::collections::BTreeMap::from([("name".to_string(), name.to_string())]);
        let take = |name: &str| Command::Take {
            off: Default::default(),
            zone: Some("lower-third".into()),
            layer: None,
            template_id: "lower-third".into(),
            data: Some(data(name)),
            rundown_id: None,
        };
        let mut state = ChannelState::default();
        state.apply(&project, take("Marie Curie")).unwrap();
        for _ in 0..200 {
            state.tick(1.0);
        }
        // The same take in a Cut zone: the new graphic alone.
        let mut cut = state.clone();
        for z in &mut project.zones {
            z.transition = cg_core::ZoneTransition::Cut;
        }
        cut.apply(&project, take("Albert Einstein")).unwrap();
        for z in &mut project.zones {
            z.transition = cg_core::ZoneTransition::Fade;
        }
        state.apply(&project, take("Albert Einstein")).unwrap();
        let mut r = Renderer::new(std::env::temp_dir().join("cg-render-test-assets"));
        let alone = r.render_channel(&project, &cut, OUT, "UTC");
        let both = r.render_channel(&project, &state, OUT, "UTC");
        assert_ne!(alone.data, both.data, "the graphic going still shows");
        // Faded out: only the new graphic.
        let going = state
            .layers
            .values_mut()
            .next()
            .unwrap()
            .leaving
            .as_mut()
            .unwrap();
        going.frame = going.length;
        let after = r.render_channel(&project, &state, OUT, "UTC");
        assert_eq!(alone.data, after.data);
    }

    #[test]
    fn a_how_slides_the_graphic_in() {
        let project = sample::demo_project();
        let take = Command::Take {
            off: Default::default(),
            zone: Some("lower-third".into()),
            layer: None,
            template_id: "lower-third".into(),
            data: Some(std::collections::BTreeMap::from([(
                "name".to_string(),
                "Marie Curie".to_string(),
            )])),
            rundown_id: None,
        };
        let mut still = ChannelState::default();
        still.how.0 = Some(cg_core::playout::How {
            mode: cg_core::playout::HowMode::Cut,
            ..Default::default()
        });
        still.apply(&project, take.clone()).unwrap();
        let mut sliding = ChannelState::default();
        sliding.how.0 = Some(cg_core::playout::How {
            mode: cg_core::playout::HowMode::Slide,
            seconds: 1.0,
            easing: cg_core::Easing::Linear,
            side: cg_core::playout::Side::Left,
        });
        sliding.apply(&project, take).unwrap();
        let mut r = Renderer::new(std::env::temp_dir().join("cg-render-test-assets"));
        let at_rest = r.render_channel(&project, &still, OUT, "UTC");
        // At the start it is wholly out of the frame, on the left.
        let empty = r.render_channel(&project, &ChannelState::default(), OUT, "UTC");
        let start = r.render_channel(&project, &sliding, OUT, "UTC");
        assert_eq!(start.data, empty.data);
        let fps = project.frame_rate.as_f64();
        for _ in 0..(fps as usize / 2) {
            sliding.tick(1.0);
        }
        let half = r.render_channel(&project, &sliding, OUT, "UTC");
        assert_ne!(half.data, at_rest.data);
        assert_ne!(half.data, empty.data);
        for _ in 0..fps as usize {
            sliding.tick(1.0);
        }
        let end = r.render_channel(&project, &sliding, OUT, "UTC");
        assert_eq!(end.data, at_rest.data);
    }

    #[test]
    fn svg_pictures_are_drawn() {
        let dir = std::env::temp_dir().join("cg-render-svg-test");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("dot.svg"),
            r##"<svg xmlns="http://www.w3.org/2000/svg" width="10" height="20"><rect width="10" height="20" fill="#00ff00"/></svg>"##,
        )
        .unwrap();
        let pm = load_svg(&dir.join("dot.svg")).expect("drawn");
        assert_eq!((pm.width(), pm.height()), (1024, 2048));
        let p = pm.pixel(500, 1000).unwrap();
        assert_eq!((p.red(), p.green(), p.blue(), p.alpha()), (0, 255, 0, 255));
        assert!(load_image(&dir, "/assets/dot.svg").is_some());
    }

    #[test]
    fn a_timer_with_an_analog_face_draws_its_face_and_hands() {
        let project = sample::demo_project();
        let t: cg_core::Template = serde_json::from_value(serde_json::json!({
            "id": "ac", "name": "T", "duration": 50.0, "markers": [], "zone": "", "fields": [],
            "layers": [{
                "id": "c", "name": "Clock", "type": "clock", "timerMode": "countdown", "cdDuration": 11730000, "face": "analog",
                "analog": {"face": "#0000ff", "hands": "#ffffff", "accent": "#ff0000", "ticks": "hours"},
                "props": {"x": 0.0, "y": 0.0, "width": 400.0, "height": 400.0, "fill": [1.0, 1.0, 1.0, 1.0]}
            }]
        }))
        .unwrap();
        let mut r = Renderer::new(std::env::temp_dir().join("cg-render-test-assets"));
        let f = r.render_template(&project, &t, "main", 0.0, &Default::default());
        let px = |x: u32, y: u32| {
            let i = ((y * f.width + x) * 4) as usize;
            [f.data[i], f.data[i + 1], f.data[i + 2], f.data[i + 3]]
        };
        // A countdown not started yet shows 3:15:30 (hands away from 12): blue face,
        // nothing in the corner, the red dot of the second hand at the centre.
        assert_eq!(px(200, 60), [0, 0, 255, 255]);
        assert_eq!(px(5, 5)[3], 0);
        assert_eq!(px(200, 200), [255, 0, 0, 255]);
        // The 12 o'clock mark is white.
        assert_eq!(px(200, 26), [255, 255, 255, 255]);
    }

    #[test]
    fn a_ticker_of_before_goes_by_as_its_list() {
        let project = sample::demo_project();
        let t: cg_core::Template = serde_json::from_value(serde_json::json!({
            "id": "tk", "name": "T", "duration": 500.0, "markers": [], "zone": "", "fields": [],
            "layers": [{
                "id": "k", "name": "Ticker", "type": "ticker", "text": "", "speed": 600.0,
                "fontFamily": "Inter", "sepType": "none",
                "items": [{"cat": "", "text": "MMMMMMMM", "on": true}],
                "props": {"x": 0.0, "y": 0.0, "width": 1200.0, "height": 100.0, "fill": [1.0, 1.0, 1.0, 1.0], "fontSize": 60.0}
            }]
        }))
        .unwrap();
        let mut r = Renderer::new(std::env::temp_dir().join("cg-render-test-assets"));
        let fps = project.frame_rate.as_f64();
        // Ink along the middle line of the ticker.
        let mut ink = |frame: f64| {
            let f = r.render_template(&project, &t, "main", frame, &Default::default());
            (0..f.width)
                .filter(|&x| f.data[((50 * f.width + x) * 4 + 3) as usize] > 128)
                .count()
        };
        // At the take it starts beyond the right edge; a second later, on screen.
        assert_eq!(ink(0.0), 0);
        assert!(ink(fps) > 100);
    }

    #[test]
    fn a_drop_shadow_falls_under_the_layer_and_its_children() {
        let project = sample::demo_project();
        let shadow = serde_json::json!({"shadowColor": [0.0, 0.0, 1.0, 1.0], "shadowX": 20.0, "shadowY": 30.0, "shadowBlur": 0.0});
        let props = |x: f64, y: f64, extra: &serde_json::Value| {
            let mut p = serde_json::json!({"x": x, "y": y, "width": 200.0, "height": 100.0, "fill": [1.0, 0.0, 0.0, 1.0]});
            for (k, v) in extra.as_object().unwrap() {
                p[k] = v.clone();
            }
            p
        };
        let t: cg_core::Template = serde_json::from_value(serde_json::json!({
            "id": "sh", "name": "T", "duration": 10.0, "markers": [], "zone": "", "fields": [],
            "layers": [
                {"id": "a", "name": "Rect", "type": "rect", "dropShadow": true, "props": props(100.0, 100.0, &shadow)},
                {"id": "e", "name": "Ellipse", "type": "ellipse", "dropShadow": true, "fillStyle": {"kind": "solid"}, "props": props(600.0, 100.0, &shadow)},
                // A group's shadow is its children's.
                {"id": "g", "name": "Group", "type": "group", "dropShadow": true, "props": {"x": 100.0, "y": 400.0, "width": 200.0, "height": 100.0, "shadowColor": [0.0, 0.0, 1.0, 1.0], "shadowX": 20.0, "shadowY": 30.0, "shadowBlur": 0.0}},
                {"id": "c", "name": "Child", "type": "rect", "parent": "g", "props": props(0.0, 0.0, &serde_json::json!({}))},
                // Blurred, and at half opacity.
                {"id": "b", "name": "Soft", "type": "rect", "dropShadow": true, "props": props(1100.0, 100.0, &serde_json::json!({"shadowColor": [0.0, 0.0, 1.0, 1.0], "shadowY": 30.0, "shadowBlur": 20.0, "opacity": 0.5}))},
                // A Text keeps its own shadow: no layer shadow.
                {"id": "t", "name": "Text", "type": "text", "text": "████", "fontFamily": "Inter", "dropShadow": true, "props": props(600.0, 400.0, &shadow)}
            ]
        }))
        .unwrap();
        let mut r = Renderer::new(std::env::temp_dir().join("cg-render-test-assets"));
        let f = r.render_template(&project, &t, "main", 0.0, &Default::default());
        let px = |x: u32, y: u32| {
            let i = ((y * f.width + x) * 4) as usize;
            [f.data[i], f.data[i + 1], f.data[i + 2], f.data[i + 3]]
        };
        // The rectangle over its shadow, the shadow 20 px right and 30 px down.
        assert_eq!(px(110, 110), [255, 0, 0, 255]);
        assert_eq!(px(310, 215), [0, 0, 255, 255]);
        assert_eq!(px(90, 90)[3], 0);
        assert_eq!(px(325, 215)[3], 0);
        // The ellipse's shadow is round too (its box corner stays empty).
        assert_eq!(px(700, 150), [255, 0, 0, 255]);
        assert_eq!(px(720, 225), [0, 0, 255, 255]);
        assert_eq!(px(816, 228)[3], 0);
        // The group's child casts it.
        assert_eq!(px(310, 515), [0, 0, 255, 255]);
        // Blurred: soft at the edge, at the layer's opacity.
        let mid = px(1200, 215);
        assert!(mid[2] > 100 && mid[3] < 140 && mid[3] > 100, "{mid:?}");
        let edge = px(1200, 245);
        assert!(edge[3] > 0 && edge[3] < mid[3], "{edge:?}");
        // No shadow for the Text.
        assert_eq!(px(810, 520)[3], 0);
    }

    #[test]
    fn an_ellipse_arc_and_inner_radius_animate() {
        let project = sample::demo_project();
        // A ring (inner 50 % from its settings) whose end goes 0° → 360°
        // over 10 frames, and whose inner radius goes to 0 at frame 20.
        let t: cg_core::Template = serde_json::from_value(serde_json::json!({
            "id": "el", "name": "T", "duration": 30.0, "markers": [], "zone": "", "fields": [],
            "layers": [{
                "id": "e", "name": "Ring", "type": "ellipse", "circle": true, "inner": 50.0,
                "fillStyle": {"kind": "solid"},
                "props": {"x": 0.0, "y": 0.0, "width": 400.0, "height": 400.0, "fill": [1.0, 0.0, 0.0, 1.0]},
                "tracks": {
                    "arcEnd": [
                        {"frame": 0.0, "value": 0.0, "easing": {"type": "linear"}},
                        {"frame": 10.0, "value": 360.0, "easing": {"type": "linear"}}
                    ],
                    "innerRadius": [
                        {"frame": 10.0, "value": 50.0, "easing": {"type": "linear"}},
                        {"frame": 20.0, "value": 0.0, "easing": {"type": "linear"}}
                    ]
                }
            }]
        }))
        .unwrap();
        let mut r = Renderer::new(std::env::temp_dir().join("cg-render-test-assets"));
        let at = |r: &mut Renderer, frame: f64| {
            let f = r.render_template(&project, &t, "main", frame, &Default::default());
            move |x: u32, y: u32| f.data[((y * f.width + x) * 4 + 3) as usize]
        };
        // Frame 0: no sweep, nothing drawn.
        let a = at(&mut r, 0.0);
        assert_eq!(a(350, 200), 0);
        // Frame 5: the right half of the ring (0° → 180°), not the left one.
        let a = at(&mut r, 5.0);
        assert_eq!(a(350, 200), 255);
        assert_eq!(a(50, 200), 0);
        // Inside the 50 % hole: empty.
        assert_eq!(a(230, 200), 0);
        // Frame 20: a full disc (no hole any more).
        let a = at(&mut r, 20.0);
        assert_eq!(a(50, 200), 255);
        assert_eq!(a(230, 200), 255);
    }

    #[test]
    fn styled_parts_of_a_text_have_their_colour() {
        let project = sample::demo_project();
        let t: cg_core::Template = serde_json::from_value(serde_json::json!({
            "id": "rt", "name": "T", "duration": 10.0, "markers": [], "zone": "",
            "fields": [{"key": "v", "label": "V", "kind": "text", "default": ""}],
            "layers": [{
                "id": "t", "name": "Text", "type": "text", "fontFamily": "Inter",
                "text": "MMMM <c=#00ff00>MMMM</c> {{v}}",
                "props": {"x": 0.0, "y": 0.0, "width": 1600.0, "height": 200.0, "fontSize": 120.0, "fill": [1.0, 0.0, 0.0, 1.0]}
            }]
        }))
        .unwrap();
        let mut r = Renderer::new(std::env::temp_dir().join("cg-render-test-assets"));
        let count = |f: &Frame, want: [u8; 3]| {
            f.data
                .chunks(4)
                .filter(|p| p[3] == 255 && p[..3] == want)
                .count()
        };
        // The operator's value is styled too (a typed field).
        let data: Data = [("v".to_string(), "<c=#0000ff>MMMM</c>".to_string())].into();
        let f = r.render_template(&project, &t, "main", 5.0, &data);
        assert!(count(&f, [255, 0, 0]) > 500, "the text's own colour");
        assert!(count(&f, [0, 255, 0]) > 500, "the green part");
        assert!(count(&f, [0, 0, 255]) > 500, "the operator's blue part");
    }

    #[test]
    fn table_rows_take_their_colour_from_the_data() {
        let project = sample::demo_project();
        let t: cg_core::Template = serde_json::from_value(serde_json::json!({
            "id": "tt", "name": "T", "duration": 10.0, "markers": [], "fields": [], "zone": "",
            "layers": [{
                "id": "tb", "name": "Table", "type": "table",
                "grid": [["team", "color"], ["A", "#00ff00"], ["B", "#0000ff"]],
                "cols": [{"src": "team", "label": "Team", "pct": 100.0}],
                "title": {"on": false, "text": ""}, "headerRow": false, "showRank": false,
                "cascade": {"on": false}, "rowH": 100.0, "gap": 0.0,
                "rowFrom": "color", "rowPaint": "bg",
                "props": {"x": 0.0, "y": 0.0, "width": 800.0, "height": 400.0}
            }]
        }))
        .unwrap();
        let mut r = Renderer::new(std::env::temp_dir().join("cg-render-test-assets"));
        let f = r.render_template(&project, &t, "main", 5.0, &Default::default());
        let w = f.width as usize;
        let px = |x: usize, y: usize| &f.data[(y * w + x) * 4..(y * w + x) * 4 + 3];
        // Far right of each row (no text there): the row's own colour.
        assert_eq!(px(780, 50), [0, 255, 0], "first row green");
        assert_eq!(px(780, 150), [0, 0, 255], "second row blue");
    }

    #[test]
    fn widgets_render_and_scale() {
        let project = sample::demo_project();
        let mut state = ChannelState::default();
        for (layer, id) in [
            (30, "clock"),
            (31, "analog-clock"),
            (40, "ticker"),
            (50, "credits"),
            (60, "poll"),
            (70, "qr-code"),
            (80, "countdown"),
        ] {
            state
                .apply(
                    &project,
                    Command::Take {
                        off: Default::default(),
                        zone: None,
                        layer: Some(layer),
                        template_id: id.into(),
                        data: None,
                        rundown_id: None,
                    },
                )
                .unwrap();
        }
        for _ in 0..200 {
            state.tick(1.0);
        }
        let mut r = Renderer::new(std::env::temp_dir().join("cg-render-test-assets"));
        // Half-size channel: the project is scaled down.
        let f = r.render_channel(
            &project,
            &state,
            OutputFormat {
                width: 960,
                height: 540,
            },
            "UTC",
        );
        assert_eq!((f.width, f.height), (960, 540));
        if let Ok(path) = std::env::var("CG_DUMP_WIDGETS") {
            std::fs::write(path, f.to_png()).unwrap();
        }
        let alpha = |x: usize, y: usize| f.data[(y * 960 + x) * 4 + 3];
        // Ticker bar along the bottom (y 990..1050 -> 495..525), under the credits shade.
        assert!(alpha(600, 510) > 240);
        // Clock plate top right (1640..1840 x 60..124 -> 820..920 x 30..62).
        assert!(alpha(825, 33) > 240);
    }

    #[test]
    fn renders_demo_lower_third() {
        let project = sample::demo_project();
        let mut state = ChannelState::default();
        state
            .apply(
                &project,
                Command::Take {
                    off: Default::default(),
                    zone: None,
                    layer: Some(1),
                    template_id: "lower-third".into(),
                    data: None,
                    rundown_id: None,
                },
            )
            .unwrap();
        for _ in 0..40 {
            state.tick(1.0);
        }
        let mut r = Renderer::new(std::env::temp_dir().join("cg-render-test-assets"));
        let f = r.render_channel(&project, &state, OUT, "UTC");
        assert_eq!(f.data.len(), 1920 * 1080 * 4);
        // The red accent bar at (160..174, 820..970) must be opaque.
        let px = |x: usize, y: usize| &f.data[(y * 1920 + x) * 4..(y * 1920 + x) * 4 + 4];
        assert_eq!(px(165, 900)[3], 255);
        assert!(px(165, 900)[0] > 200);
        // Outside the graphic stays transparent.
        assert_eq!(px(10, 10)[3], 0);
        if let Ok(path) = std::env::var("CG_DUMP_PNG") {
            std::fs::write(path, f.to_png()).unwrap();
        }
    }

    #[test]
    fn a_paused_lottie_freezes_while_the_template_plays_on() {
        let mut project = sample::demo_project();
        // A Lottie group whose square moves 0 → 1000 px over the 100 frames of the In.
        let t: cg_core::Template = serde_json::from_value(serde_json::json!({
            "id": "lot", "name": "T", "duration": 100.0, "markers": [], "zone": "", "fields": [],
            "layers": [
                {"id": "g", "name": "Anim", "type": "group", "lottie": "/assets/a.json",
                 "props": {"x": 0.0, "y": 0.0, "width": 1920.0, "height": 1080.0}},
                {"id": "r", "name": "Square", "type": "rect", "parent": "g",
                 "props": {"y": 0.0, "width": 100.0, "height": 100.0, "fill": [1.0, 0.0, 0.0, 1.0]},
                 "tracks": {"x": [
                     {"frame": 0.0, "value": 0.0, "easing": {"type": "linear"}},
                     {"frame": 100.0, "value": 1000.0, "easing": {"type": "linear"}}
                 ]}}
            ]
        }))
        .unwrap();
        project.templates.push(t);
        // Taken in the full-screen zone.
        let mut state = ChannelState::default();
        let take = Command::Take {
            off: Default::default(),
            zone: None,
            layer: Some(50),
            template_id: "lot".into(),
            data: None,
            rundown_id: None,
        };
        state.apply(&project, take).unwrap();
        for _ in 0..50 {
            state.tick(1.0);
        }
        let pause = Command::Widget {
            zone: None,
            layer: Some(50),
            target: "Anim".into(),
            control: cg_core::WidgetControl::Pause,
        };
        state.apply(&project, pause).unwrap();
        for _ in 0..30 {
            state.tick(1.0);
        }
        let mut r = Renderer::new(std::env::temp_dir().join("cg-render-test-assets"));
        let f = r.render_channel(&project, &state, OUT, "UTC");
        let alpha = |x: usize, y: usize| f.data[(y * 1920 + x) * 4 + 3];
        // Frozen at frame 50 (x = 500) while the template is at frame 80.
        assert_eq!(alpha(550, 50), 255);
        assert_eq!(alpha(850, 50), 0);
    }

    /// A list folder whose rows go by: a 100 px chip per row, crawling at
    /// 100 px/s in a box of 600 × 60 at (200, 100), faded over 50 px at its
    /// ends; frames drawn with the cache are the frames drawn whole.
    #[test]
    fn the_rows_of_a_list_go_by_in_their_box() {
        let mut project = sample::demo_project();
        let t: cg_core::Template = serde_json::from_value(serde_json::json!({
            "id": "news", "name": "T", "duration": 10.0, "markers": [], "zone": "", "fields": [],
            "layers": [
                {"id": "g", "name": "News", "type": "group",
                 "props": {"x": 200.0, "y": 100.0, "width": 600.0, "height": 60.0},
                 "list": {"key": "items", "layout": "row", "gap": 20.0},
                 "roll": {"mode": "continuous", "dir": "left", "by": "speed", "speed": 100.0, "fade": 50.0}},
                {"id": "chip", "name": "Chip", "type": "rect", "parent": "g",
                 "props": {"x": 0.0, "y": 0.0, "width": 100.0, "height": 60.0, "fill": [1.0, 0.0, 0.0, 1.0]}}
            ]
        }))
        .unwrap();
        project.templates.push(t);
        let project = Arc::new(project);
        let mut state = ChannelState::default();
        let take = Command::Take {
            off: Default::default(),
            zone: None,
            layer: Some(50),
            template_id: "news".into(),
            data: Some(Data::from([(
                "items".to_string(),
                r#"[{"a":"1"},{"a":"2"}]"#.to_string(),
            )])),
            rundown_id: None,
        };
        state.apply(&project, take).unwrap();
        let dir = std::env::temp_dir().join("cg-render-test-assets");
        let mut whole = Renderer::new(&dir);
        whole.set_cache(false);
        let mut cached = Renderer::new(&dir);
        let cache = FrameCache::new();
        let ms = 1_800_000_000_000.0;
        let mut frames = Vec::new();
        // Ages 1 s and 3 s (50 fps), and frames next to them.
        for age in 0..=150 {
            if age > 0 {
                state.tick(1.0);
            }
            if ![0, 1, 2, 49, 50, 51, 150].contains(&age) {
                continue;
            }
            let want = whole.render_channel_at(&project, &state, OUT, "UTC", ms);
            let got = cached.render_channel_cached(&project, &state, OUT, "UTC", ms, &cache);
            assert!(got.data == want.data, "frame {age} differs with the cache");
            if age == 50 || age == 150 {
                frames.push(want);
            }
        }
        let alpha = |f: &Frame, x: usize| f.data[(130 * 1920 + x) * 4 + 3];
        // At 1 s: 500 px from where it ends (the box's left): the first chip
        // at 700..800, faded at the box's right end; nothing left of it.
        let a = &frames[0];
        assert_eq!(alpha(a, 720), 255);
        assert_eq!(alpha(a, 650), 0);
        assert!((20..120).contains(&alpha(a, 790)), "{}", alpha(a, 790));
        assert_eq!(alpha(a, 820), 0, "the second chip is cut by the box");
        // At 3 s: 300 px; the chips at 500..600 and 620..720, then the rows
        // again 240 px further (740..840, cut at 800).
        let b = &frames[1];
        assert_eq!(alpha(b, 550), 255);
        assert_eq!(alpha(b, 610), 0);
        assert_eq!(alpha(b, 700), 255);
        assert_eq!(alpha(b, 730), 0);
        assert!(alpha(b, 760) > 200);
        assert_ne!(a.data, b.data);
    }
}
