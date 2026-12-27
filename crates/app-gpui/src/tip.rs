//! Tooltips that are never under the video. GPUI draws a tooltip in the main window; the video
//! windows (another process's children of that window) lie above everything drawn there, so a
//! tooltip that reached over a picture was hidden by it. Here GPUI keeps the timing and the
//! place, and draws nothing; the text shows in one small window of its own, owned by the
//! window the pointer is in: above the videos and the menus, never above other programs.
//! STREAMER_DEBUG_TIPS_INLINE: drawn by GPUI in the window, as before (the spoiled variant).

use crate::color;
use crate::i18n::{t, tf};
use crate::system::{dialog, tip as native, window};
use gpui_kit::base::ElementExt as _;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use backseat_core::stills::{self, Picture};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

/// Whose text is on the window (0: nobody's).
static OWNER: AtomicU64 = AtomicU64::new(0);
static NEXT: AtomicU64 = AtomicU64::new(1);

/// The tooltip builder for `text`: `div().id(..).tooltip(tip::tip(text))`.
pub fn tip(text: impl Into<SharedString>) -> impl Fn(&mut Window, &mut App) -> AnyView + 'static {
    let text = text.into();
    move |window, cx| {
        if std::env::var_os("STREAMER_DEBUG_TIPS_INLINE").is_some() {
            return Tooltip::new(text.clone()).build(window, cx);
        }
        let v = Tip { text: text.clone(), id: NEXT.fetch_add(1, Ordering::SeqCst), failed: false };
        cx.new(|_| v).into()
    }
}

/// `child` with a tooltip, for a component whose own tooltip is drawn in the window (a Button).
pub fn over(id: impl Into<ElementId>, text: impl Into<SharedString>, child: impl IntoElement) -> Stateful<Div> {
    div().id(id).flex_none().tooltip(tip(text)).child(child)
}

struct Tip {
    text: SharedString,
    id: u64,
    /// Its window could not be made: GPUI draws it.
    failed: bool,
}

impl Render for Tip {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (id, text, me) = (self.id, self.text.clone(), cx.entity().downgrade());
        let owner = window::of(window);
        div()
            .max_w(px(native::MAX_W))
            .px_2()
            .py_1()
            .text_xs()
            .map(|d| if self.failed { d.rounded_md().bg(rgb(color::popup())).border_1().border_color(rgb(color::line())).text_color(rgb(color::text())) } else { d.opacity(0.) })
            .child(self.text.clone())
            // Where GPUI would draw it (kept inside the window): there, in its own window.
            .on_prepaint(move |b, window, cx| {
                // Under an open menu or dialog the mouse may still rest on the button that
                // opened it: nothing to say there.
                if dialog::covers(owner) {
                    return;
                }
                if OWNER.load(Ordering::SeqCst) != id && !show(owner, id, &text, (f32::from(b.origin.x), f32::from(b.origin.y)), window.scale_factor()) {
                    let _ = me.update(cx, |t, cx| {
                        if !t.failed {
                            t.failed = true;
                            cx.notify();
                        }
                    });
                }
            })
    }
}

impl Drop for Tip {
    fn drop(&mut self) {
        hide(self.id);
    }
}

/// The tooltip of someone live: a picture of what they stream, asked for as it opens
/// (`core::stills`). None comes (an older app, not shared, a minimized window): nothing shows.
pub fn still(app: Arc<backseat_core::App>, streamer: u64) -> impl Fn(&mut Window, &mut App) -> AnyView + 'static {
    move |_, cx| {
        let app = app.clone();
        cx.new(|cx| {
            let _look = cx.spawn(async move |me: WeakEntity<StillTip>, cx: &mut AsyncApp| {
                let ex = cx.background_executor().clone();
                let picture = loop {
                    let app = app.clone();
                    match cx.update(|cx| crate::background::start(cx, "a stream's picture", move || stills::picture(&app, streamer))).await {
                        Ok(Some(p)) => break p,
                        Ok(None) => ex.timer(Duration::from_millis(100)).await,
                        Err(_) => return,
                    }
                };
                // Then only its age changes.
                loop {
                    let picture = picture.clone();
                    if me.update(cx, |t, cx| { t.picture = Some(picture); cx.notify() }).is_err() {
                        return;
                    }
                    ex.timer(Duration::from_secs(1)).await;
                }
            });
            StillTip { id: NEXT.fetch_add(1, Ordering::SeqCst), picture: None, _look }
        })
        .into()
    }
}

struct StillTip {
    id: u64,
    picture: Option<Arc<Picture>>,
    /// Ends with the tooltip.
    _look: Task<()>,
}

/// How long ago a picture was taken.
fn taken(age: Duration) -> SharedString {
    match age.as_secs() {
        0..=1 => t("still.now"),
        s @ 2..=59 => tf("still.secs", &[("s", &s)]),
        s => tf("still.ago", &[("t", &crate::how_long(s))]),
    }
}

impl Render for StillTip {
    fn render(&mut self, window: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let (id, picture, owner) = (self.id, self.picture.clone(), window::of(window));
        // Its place is kept from the start: GPUI puts it where it fits in the window.
        div().w(px(native::WITH_PICTURE.0)).h(px(native::WITH_PICTURE.1)).on_prepaint(move |b, window, _| {
            let Some(p) = picture.filter(|_| !dialog::covers(owner)) else { return };
            let text = taken(p.age());
            native::show(owner, Some(p), &text, (f32::from(b.origin.x), f32::from(b.origin.y)), window.scale_factor(), || OWNER.store(id, Ordering::SeqCst));
        })
    }
}

impl Drop for StillTip {
    fn drop(&mut self) {
        hide(self.id);
    }
}

/// A menu or a dialog opens: a tooltip of the window under it goes.
pub fn clear() {
    let id = OWNER.load(Ordering::SeqCst);
    if id != 0 {
        hide(id);
    }
}

/// Hides the window if `id`'s text is on it: the next one's may be up already.
fn hide(id: u64) {
    if OWNER.compare_exchange(id, 0, Ordering::SeqCst, Ordering::SeqCst).is_err() {
        return;
    }
    native::hide();
    if backseat_core::testing() {
        eprintln!("tip: hidden");
    }
}

/// Shows `text` at `at` (logical pixels inside `owner`) as `id`'s. False: no window.
fn show(owner: isize, id: u64, text: &str, at: (f32, f32), scale: f32) -> bool {
    native::show(owner, None, text, at, scale, || OWNER.store(id, Ordering::SeqCst))
}

/// Says `text` at once by the pointer (`at`, in the main window) for `COPIED`: what a click did.
pub fn flash(text: &str, at: Point<Pixels>, cx: &mut App) {
    let id = NEXT.fetch_add(1, Ordering::SeqCst);
    let main = window::main();
    if !show(main, id, text, (f32::from(at.x) + 6., f32::from(at.y) + 18.), window::scale(main)) {
        return;
    }
    cx.spawn(async move |cx: &mut AsyncApp| {
        cx.background_executor().timer(crate::notice::COPIED).await;
        hide(id);
    })
    .detach();
}
