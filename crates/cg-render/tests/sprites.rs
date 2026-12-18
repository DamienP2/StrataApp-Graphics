//! The layers kept drawn (sprites) across the moments that cost: shared by
//! the renderers of a picture, kept for the graphic taken again, left alone
//! by what happens on the other layers, drawn again only where a field
//! changed — and the frames those of drawing every layer straight.

use std::sync::Arc;

use cg_core::{sample, ChannelState, Command};
use cg_render::{Frame, FrameCache, OutputFormat, Renderer, SharedSprites};

const OUT: OutputFormat = OutputFormat {
    width: 640,
    height: 360,
};
const T0: f64 = 1_800_000_000_000.0;

fn assets() -> std::path::PathBuf {
    std::env::temp_dir().join(format!("cg-render-sprites-{}", std::process::id()))
}

/// The pixels of two frames that differ by more than 2 (a channel).
fn differ(a: &Frame, b: &Frame) -> usize {
    let (a, b) = (a.data.as_chunks::<4>().0, b.data.as_chunks::<4>().0);
    a.iter()
        .zip(b)
        .filter(|(x, y)| x.iter().zip(y.iter()).any(|(p, q)| p.abs_diff(*q) > 2))
        .count()
}

/// A channel played frame by frame on renderers that keep sprites, checked
/// against one that draws every layer straight.
struct Played {
    p: Arc<cg_core::Project>,
    st: ChannelState,
    kept: Vec<Renderer>,
    straight: Renderer,
    cache: FrameCache,
    n: usize,
    last: Option<Arc<Frame>>,
    /// Pixels of the last frame that are not those of drawing straight.
    off: usize,
}

impl Played {
    /// `renderers` taking the frames in turn, sharing their sprites.
    fn new(renderers: usize) -> Played {
        let shared = SharedSprites::new();
        let kept = (0..renderers)
            .map(|_| {
                let mut r = Renderer::new(assets());
                r.share_sprites(&shared);
                r
            })
            .collect();
        let mut straight = Renderer::new(assets());
        straight.set_sprites(false);
        Played {
            p: Arc::new(sample::demo_project()),
            st: ChannelState::default(),
            kept,
            straight,
            cache: FrameCache::new(),
            n: 0,
            last: None,
            off: 0,
        }
    }

    fn apply(&mut self, cmd: Command) {
        self.st.apply(&self.p, cmd).unwrap();
    }

    /// Plays `frames`; every one is the frame of drawing straight (to a
    /// few pixels of an edge).
    fn run(&mut self, frames: usize) {
        for _ in 0..frames {
            self.st.tick(1.0);
            self.st.auto_resume(&self.p);
            let ms = T0 + self.n as f64 * 20.0;
            let i = self.n % self.kept.len();
            let got =
                self.kept[i].render_channel_cached(&self.p, &self.st, OUT, "UTC", ms, &self.cache);
            let want = self
                .straight
                .render_channel_at(&self.p, &self.st, OUT, "UTC", ms);
            let off = differ(&got, &want);
            if std::env::var_os("SPRITES_TRACE").is_some() {
                eprintln!("frame {}: {off}", self.n);
            }
            // While a layer moves its sprite is laid at the fraction of its
            // place (its edges differ a little); at rest, the same picture.
            assert!(
                off < 1500,
                "frame {}: {off} pixels are not those of drawing straight",
                self.n
            );
            self.off = off;
            self.last = Some(got);
            self.n += 1;
        }
    }

    /// Nothing moves: the last frame is the one of drawing straight.
    fn rest(&self) {
        assert!(
            self.off < 5,
            "at rest, {} pixels are not those of drawing straight",
            self.off
        );
    }

    /// Sprites drawn so far, by all the renderers.
    fn made(&self) -> u64 {
        self.kept.iter().map(|r| r.sprite_counts().0).sum()
    }
}

/// What one render thread drew, the other lays: two renderers sharing their
/// sprites draw no more of them than one alone.
#[test]
fn renderers_of_a_picture_draw_each_sprite_once() {
    let mut one = Played::new(1);
    one.apply(Command::take("lower-third", "lower-third"));
    one.run(40);
    let mut two = Played::new(2);
    two.apply(Command::take("lower-third", "lower-third"));
    two.run(40);
    two.rest();
    assert!(one.made() > 0);
    assert_eq!(two.made(), one.made());
}

/// A graphic taken, taken out or cleared on another layer leaves the
/// sprites of a ticker alone: none of the ticker is drawn again.
#[test]
fn a_graphic_taken_under_a_ticker_leaves_it_alone() {
    let out = Command::TakeOut {
        zone: Some("lower-third".into()),
        layer: None,
    };
    let clear = Command::Clear {
        zone: Some("lower-third".into()),
        layer: None,
    };
    // What the graphic alone has drawn: in, out, cleared.
    let mut alone = Played::new(2);
    alone.apply(Command::take("lower-third", "lower-third"));
    alone.run(60);
    alone.apply(out.clone());
    alone.run(60);
    alone.apply(clear.clone());
    alone.run(10);

    let mut p = Played::new(2);
    p.apply(Command::take("ticker", "ticker"));
    p.run(60);
    let ticker = p.made();
    assert!(ticker > 0);
    // The same on a layer under the ticker's: only its own layers are drawn.
    p.apply(Command::take("lower-third", "lower-third"));
    p.run(60);
    p.apply(out);
    p.run(60);
    p.apply(clear);
    p.run(10);
    assert_eq!(p.made() - ticker, alone.made());
}

/// Taken again, however long after: laid from the sprites of the first
/// time, nothing drawn.
#[test]
fn a_graphic_taken_again_is_not_drawn_again() {
    let mut p = Played::new(2);
    p.apply(Command::take("lower-third", "lower-third"));
    p.run(60);
    p.apply(Command::Clear {
        zone: None,
        layer: None,
    });
    // Eight seconds off air.
    p.run(400);
    let before = p.made();
    p.apply(Command::take("lower-third", "lower-third"));
    p.run(60);
    p.rest();
    assert_eq!(p.made(), before);
}

/// One field changed: only the layers showing it are drawn again, and the
/// picture is the one of the new value.
#[test]
fn one_field_changed_draws_only_what_shows_it() {
    let mut p = Played::new(2);
    p.apply(Command::take("lower-third", "lower-third"));
    p.run(60);
    let (before, was) = (p.made(), p.last.clone().unwrap());
    let all = before;
    let data = [("title".to_string(), "Another title".to_string())].into();
    p.apply(Command::Update {
        zone: Some("lower-third".into()),
        layer: None,
        data,
        fade: false,
    });
    p.run(10);
    p.rest();
    let again = p.made() - before;
    assert!(again >= 1, "the new title is drawn");
    assert!(
        again <= 2 && again < all,
        "{again} sprites drawn again of {all}"
    );
    assert!(
        differ(&was, p.last.as_ref().unwrap()) > 20,
        "the title changed on the picture"
    );
    // Back to the first value: its sprite is still there.
    let before = p.made();
    let data = [(
        "title".to_string(),
        p.p.template("lower-third").unwrap().default_data()["title"].clone(),
    )]
    .into();
    p.apply(Command::Update {
        zone: Some("lower-third".into()),
        layer: None,
        data,
        fade: false,
    });
    p.run(10);
    assert_eq!(p.made(), before);
    assert!(differ(&was, p.last.as_ref().unwrap()) < 40);
}

/// A cross-fade between two values (Update with a fade): the layers both
/// show are laid from their sprites, the frames those of drawing straight,
/// all through the fade.
#[test]
fn a_cross_fade_keeps_the_sprites() {
    let mut p = Played::new(2);
    p.apply(Command::take("lower-third", "lower-third"));
    p.run(60);
    let before = p.made();
    let data = [("name".to_string(), "Someone Else".to_string())].into();
    p.apply(Command::Update {
        zone: Some("lower-third".into()),
        layer: None,
        data,
        fade: true,
    });
    // The fade and after: each frame checked against drawing straight.
    p.run(40);
    p.rest();
    let again = p.made() - before;
    assert!(
        (1..=2).contains(&again),
        "{again} sprites drawn for the fade"
    );
}
