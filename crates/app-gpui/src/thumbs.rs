//! The chat's pictures as small as they are shown. GPUI keeps a picture unpacked at its full
//! size: a photo of 4000x3000 is 48 MB for a box of 320x240, and a chat with a hundred
//! pictures took half a gigabyte. Here each is made smaller off the UI thread, right after it
//! is read, and those scrolled away longest ago are let go past `KEEP_BYTES` (read again when
//! they are back on screen). The one opened big (`render_lightbox`) is read by itself.
//!
//! An animation moves here, not in GPUI's `img`: that one asks for a new frame of the whole
//! window at every refresh of the screen, 144 times a second for a GIF of 10. Here the window is
//! drawn again only when the next picture of it is due, and only while it is drawn at all.

use crate::background::caught;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::collections::HashMap;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

/// The box a picture is shown in, in the chat (logical pixels).
pub const BOX: (f32, f32) = (320., 240.);
/// Pictures kept beyond the newest `KEEP_LAST` (as many as fit on a tall screen: one on it that
/// was let go would be read again at every draw). A long GIF is 14 MB, so not more of them.
const KEEP_BYTES: usize = 48 << 20;
const KEEP_LAST: usize = 12;

type Loaded = Result<Arc<RenderImage>, ImageCacheError>;

/// One picture of an animation (or the only one), and how long it is shown.
type Frame = (Arc<RenderImage>, Duration);

struct Entry {
    /// None while it is read.
    image: Option<Result<Vec<Frame>, ImageCacheError>>,
    /// Which of its frames is shown.
    at: usize,
    /// Waits for the next one: only asked for by a draw.
    turn: Option<Task<()>>,
    bytes: usize,
    /// The screen's scale it was made for.
    scale: f32,
    used: u64,
    /// Who asked meanwhile: drawn again when it is there.
    views: Vec<EntityId>,
    _task: Task<()>,
}

pub struct Thumbs {
    me: WeakEntity<Thumbs>,
    entries: HashMap<Resource, Entry>,
    clock: u64,
    /// The one opened big, whole, while it is open.
    big: Option<(PathBuf, Entity<Thumbs>)>,
    /// Kept whole: this is the cache of the one opened big.
    whole: bool,
}

impl Thumbs {
    pub fn new(cx: &mut App) -> Entity<Self> {
        Self::make(false, cx)
    }

    fn make(whole: bool, cx: &mut App) -> Entity<Self> {
        let e = cx.new(|cx| Thumbs { me: cx.weak_entity(), entries: HashMap::new(), clock: 0, big: None, whole });
        cx.observe_release(&e, |s, cx| {
            for (_, e) in s.entries.drain() {
                forget(e, cx);
            }
        })
        .detach();
        e
    }

    /// Where the picture opened big is kept whole; the one opened before it is let go.
    pub fn big(&mut self, path: &Path, cx: &mut App) -> Entity<Thumbs> {
        match &self.big {
            Some((p, c)) if p == path => c.clone(),
            _ => {
                let c = Self::make(true, cx);
                self.big = Some((path.to_path_buf(), c.clone()));
                c
            }
        }
    }

    pub fn close_big(&mut self) {
        self.big = None;
    }

    /// Unpacked bytes held now, without the big one.
    pub fn bytes(&self) -> usize {
        self.entries.values().map(|e| e.bytes).sum()
    }

    fn start(&self, source: &Resource, scale: f32, cx: &mut App) -> Task<()> {
        let read = ImageAssetLoader::load(source.clone(), cx);
        let whole = self.whole;
        let read = cx.background_executor().spawn(async move {
            // From others: a decoder that panics on it costs that picture, not the app.
            let work = async {
                // Tests only: a picture whose decoder panics.
                if std::env::var_os("STREAMER_DEBUG_PICTURE_PANICS").is_some() {
                    panic!("a test's own");
                }
                read.await.map(|i| frames(if whole { i } else { shrink(i, (BOX.0 * scale, BOX.1 * scale)) }))
            };
            caught("a picture", work).await.unwrap_or_else(|e| Err(ImageCacheError::Asset(e.into())))
        });
        let (me, source) = (self.me.clone(), source.clone());
        cx.spawn(async move |cx| {
            let image = read.await;
            if let Err(e) = &image {
                eprintln!("chat: picture not shown: {e}");
            }
            let _ = me.update(cx, |s, cx| {
                let Some(e) = s.entries.get_mut(&source) else { return };
                e.bytes = image.as_ref().map_or(0, |f| f.iter().map(|(i, _)| size_of_image(i)).sum());
                e.image = Some(image);
                for v in e.views.drain(..) {
                    App::notify(cx, v);
                }
                s.trim(cx);
            });
        })
    }

    /// After its time the next picture of the animation. The draw that follows asks for the one
    /// after it; scrolled away, there is no draw of it, and it stands.
    fn turn(&self, source: &Resource, after: Duration, view: EntityId, cx: &mut App) -> Task<()> {
        let (me, source) = (self.me.clone(), source.clone());
        cx.spawn(async move |cx| {
            cx.background_executor().timer(after).await;
            let _ = me.update(cx, |s, cx| {
                let Some(e) = s.entries.get_mut(&source) else { return };
                e.at += 1;
                e.turn = None;
                App::notify(cx, view);
            });
        })
    }

    /// Lets go of those shown longest ago, past `KEEP_BYTES`.
    fn trim(&mut self, cx: &mut App) {
        let mut total = self.bytes();
        if total <= KEEP_BYTES || spoiled() {
            return;
        }
        let mut old: Vec<(u64, Resource)> = self.entries.iter().filter(|(_, e)| e.image.is_some()).map(|(k, e)| (e.used, k.clone())).collect();
        old.sort_unstable_by_key(|(used, _)| std::cmp::Reverse(*used));
        while total > KEEP_BYTES && old.len() > KEEP_LAST {
            let Some(e) = old.pop().and_then(|(_, k)| self.entries.remove(&k)) else { break };
            total -= e.bytes;
            forget(e, cx);
        }
    }
}

/// How far off the screen a picture is read already.
const NEAR: Pixels = px(200.);

/// A picture of the chat in its box `size`, asked for only once it is drawn on the screen or
/// `NEAR` it. The list measures every row, again with each message and at every step of a file's
/// way, and GPUI's `img` reads its picture as it is measured: past `KEEP_BYTES` all those let go
/// were read and let go again each time.
/// STREAMER_DEBUG_PICTURES_ALL: read when measured, the old way (the spoiled variant).
pub fn shown(path: &Path, cache: Option<Entity<Thumbs>>, size: Option<(f32, f32)>) -> AnyElement {
    let picture = img(path.to_path_buf()).when_some(cache, |i, c| i.image_cache(&c)).object_fit(ObjectFit::Contain);
    let Some((w, h)) = size.filter(|_| std::env::var_os("STREAMER_DEBUG_PICTURES_ALL").is_none()) else {
        return picture.max_w(px(BOX.0)).max_h(px(BOX.1)).when_some(size, |i, (w, h)| i.w(px(w)).h(px(h))).into_any_element();
    };
    canvas(
        move |at, window, cx| {
            // (Of a box below the list the mask is an empty one at that box.)
            let screen = Bounds::new(point(px(0.), px(0.)), window.viewport_size());
            if ![window.content_mask().bounds, screen].iter().all(|b| b.dilate(NEAR).intersects(&at)) {
                return None;
            }
            let mut picture = picture.w(at.size.width).h(at.size.height).into_any_element();
            picture.prepaint_as_root(at.origin, at.size.into(), window, cx);
            Some(picture)
        },
        |_, picture, window, cx| {
            if let Some(mut picture) = picture {
                picture.paint(window, cx);
            }
        },
    )
    .w(px(w))
    .h(px(h))
    .into_any_element()
}

impl ImageCache for Thumbs {
    fn load(&mut self, source: &Resource, window: &mut Window, cx: &mut App) -> Option<Loaded> {
        self.clock += 1;
        let (now, scale) = (self.clock, window.scale_factor());
        // On a monitor with a bigger scale it would be blurred: made again.
        if self.entries.get(source).is_some_and(|e| e.scale < scale) {
            if let Some(e) = self.entries.remove(source) {
                forget(e, cx);
            }
        }
        if !self.entries.contains_key(source) {
            let _task = self.start(source, scale, cx);
            self.entries.insert(source.clone(), Entry { image: None, at: 0, turn: None, bytes: 0, scale, used: now, views: vec![], _task });
        }
        let view = window.current_view();
        let e = self.entries.get_mut(source)?;
        e.used = now;
        let frames = match &e.image {
            None => {
                if !e.views.contains(&view) {
                    e.views.push(view);
                }
                return None;
            }
            Some(Err(why)) => return Some(Err(why.clone())),
            Some(Ok(f)) => f,
        };
        let (image, lasts) = frames.get(e.at % frames.len().max(1))?.clone();
        // It stands while the user is in another window (a game), as in GPUI.
        if frames.len() > 1 && e.turn.is_none() && moves(window) && !cx.reduce_motion() {
            let turn = self.turn(source, lasts, view, cx);
            self.entries.get_mut(source)?.turn = Some(turn);
        }
        Some(Ok(image))
    }
}

/// A link preview's picture, unpacked as GPUI does it, but a decoder that panics on it costs that
/// picture, not the app.
pub enum Preview {}

impl Asset for Preview {
    type Source = Arc<Image>;
    type Output = Loaded;

    fn load(source: Arc<Image>, cx: &mut App) -> impl Future<Output = Loaded> + Send + 'static {
        let svg = cx.svg_renderer();
        async move {
            let r = caught("a preview's picture", async { source.to_image_data(svg).map_err(ImageCacheError::from) }).await;
            r.unwrap_or_else(|e| Err(ImageCacheError::Asset(e.into()))).inspect_err(|e| eprintln!("chat: preview picture not shown: {e}"))
        }
    }
}

/// Out of the graphics memory too.
fn forget(e: Entry, cx: &mut App) {
    for (i, _) in e.image.and_then(|i| i.ok()).unwrap_or_default() {
        cx.drop_image(i, None);
    }
}

fn size_of_image(i: &RenderImage) -> usize {
    (0..i.frame_count()).filter_map(|n| i.as_bytes(n)).map(|b| b.len()).sum()
}

/// An animation taken apart, each picture with its time. As browsers do, one of no time to
/// speak of gets a tenth of a second.
fn frames(i: Arc<RenderImage>) -> Vec<Frame> {
    if i.frame_count() < 2 {
        return vec![(i, Duration::ZERO)];
    }
    (0..i.frame_count())
        .filter_map(|n| {
            let size = i.size(n);
            let one = image::RgbaImage::from_raw(size.width.0 as u32, size.height.0 as u32, i.as_bytes(n)?.to_vec())?;
            let lasts = Duration::from(i.delay(n));
            let lasts = if lasts < Duration::from_millis(20) { Duration::from_millis(100) } else { lasts };
            Some((Arc::new(RenderImage::new(vec![image::Frame::new(one)])), lasts))
        })
        .collect()
}

/// Tests only: STREAMER_DEBUG_GIF_STILL: animations stand, the old way (the spoiled variant);
/// STREAMER_DEBUG_GIF_UNFOCUSED: they move in a window not in use too (on the gates' hidden
/// desktop none is).
fn moves(window: &Window) -> bool {
    std::env::var_os("STREAMER_DEBUG_GIF_STILL").is_none() && (window.is_window_active() || std::env::var_os("STREAMER_DEBUG_GIF_UNFOCUSED").is_some())
}

/// STREAMER_DEBUG_BIG_THUMBS: pictures kept whole and all of them, the old way (the spoiled variant).
fn spoiled() -> bool {
    std::env::var_os("STREAMER_DEBUG_BIG_THUMBS").is_some()
}

/// The picture within `max` (pixels), in its own shape; an animation frame by frame. One that
/// fits already stays as it is.
fn shrink(i: Arc<RenderImage>, max: (f32, f32)) -> Arc<RenderImage> {
    let whole = i.size(0);
    let (w, h) = (whole.width.0 as f32, whole.height.0 as f32);
    let k = (max.0 / w).min(max.1 / h);
    if !(k < 1.) || spoiled() {
        return i;
    }
    let (tw, th) = ((w * k).round().max(1.) as u32, (h * k).round().max(1.) as u32);
    let mut frames = Vec::with_capacity(i.frame_count());
    for n in 0..i.frame_count() {
        let size = i.size(n);
        let Some(view) = i.as_bytes(n).and_then(|b| image::ImageBuffer::<image::Rgba<u8>, &[u8]>::from_raw(size.width.0 as u32, size.height.0 as u32, b)) else { return i };
        frames.push(image::Frame::from_parts(smaller(&view, tw, th), 0, 0, i.delay(n)));
    }
    Arc::new(RenderImage::new(frames))
}

/// Where it is see-through, each pixel's colour counts by how much of it is seen: the colour of
/// what is not seen (black, mostly) darkened thin lines on nothing.
fn smaller(i: &image::ImageBuffer<image::Rgba<u8>, &[u8]>, w: u32, h: u32) -> image::RgbaImage {
    use image::imageops::{resize, FilterType::Triangle};
    if i.pixels().all(|p| p.0[3] == 255) {
        return resize(i, w, h, Triangle);
    }
    let seen = image::ImageBuffer::<image::Rgba<u16>, Vec<u16>>::from_fn(i.width(), i.height(), |x, y| {
        let [b, g, r, a] = i.get_pixel(x, y).0.map(u16::from);
        image::Rgba([b * a, g * a, r * a, a * 255])
    });
    let seen = resize(&seen, w, h, Triangle);
    image::RgbaImage::from_fn(w, h, |x, y| {
        let [b, g, r, a] = seen.get_pixel(x, y).0.map(u32::from);
        let c = |v: u32| if a == 0 { 0 } else { ((v * 255 + a / 2) / a).min(255) as u8 };
        image::Rgba([c(b), c(g), c(r), ((a + 127) / 255) as u8])
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    fn picture(w: u32, h: u32, frames: u32) -> Arc<RenderImage> {
        let one = |n: u32| image::Frame::from_parts(image::RgbaImage::from_pixel(w, h, image::Rgba([10, 20, 30 + n as u8, 255])), 0, 0, image::Delay::from_numer_denom_ms(40 + n, 1));
        Arc::new(RenderImage::new((0..frames).map(one).collect::<Vec<_>>()))
    }

    #[test]
    fn a_photo_takes_as_much_as_its_box() {
        let i = shrink(picture(4000, 3000, 1), BOX);
        assert_eq!((i.size(0).width.0, i.size(0).height.0), (320, 240));
        assert_eq!(size_of_image(&i), 320 * 240 * 4);
        // The colours in their places.
        assert_eq!(&i.as_bytes(0).unwrap()[..4], [10, 20, 30, 255]);
        // Its own shape; never thinner than a pixel.
        assert_eq!(shrink(picture(2000, 500, 1), BOX).size(0).height.0, 80);
        assert_eq!(shrink(picture(8000, 2, 1), BOX).size(0).height.0, 1);
    }

    #[test]
    fn a_small_one_stays_and_an_animation_keeps_its_frames() {
        let small = picture(300, 200, 1);
        assert!(Arc::ptr_eq(&small, &shrink(small.clone(), BOX)));
        let i = shrink(picture(640, 480, 3), BOX);
        assert_eq!(i.frame_count(), 3);
        assert_eq!(i.as_bytes(2).unwrap()[2], 32);
        assert_eq!(i.delay(2).numer_denom_ms(), (42, 1));
    }

    #[test]
    fn a_thin_line_on_nothing_keeps_its_colour() {
        // Every fourth column white, the rest see-through black.
        let p = image::RgbaImage::from_fn(1280, 960, |x, _| if x % 4 == 0 { image::Rgba([255, 200, 100, 255]) } else { image::Rgba([0, 0, 0, 0]) });
        let i = shrink(Arc::new(RenderImage::new(vec![image::Frame::new(p)])), BOX);
        let px: Vec<&[u8]> = i.as_bytes(0).unwrap().chunks(4).collect();
        assert!(px.iter().any(|p| p[3] > 40 && p[3] < 90), "the line is seen, faintly");
        for p in px.iter().filter(|p| p[3] > 0) {
            assert!(p[0] >= 253 && p[1].abs_diff(200) <= 2 && p[2].abs_diff(100) <= 2, "{p:?}");
        }
    }
}
