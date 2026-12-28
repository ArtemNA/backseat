//! The settings and the go-live dialog in a window of their own over the main one (user's
//! wish 2026-12-06: the stream must not stop behind the settings). A dialog drawn in the main
//! window lay under the video windows (another process's children of the main window), so the
//! videos were hidden while it was open. This window belongs to the main one: an owned,
//! borderless tool window over exactly its client area, never in the taskbar or Alt-Tab,
//! hidden and shown, moved and minimized with it. Its see-through dim covers the main window
//! as the in-window backdrop did; a click on it closes the dialog. The card is drawn by the
//! Shell (`render_dialog`), so the controls work as they did.
//! STREAMER_DEBUG_DIALOG_INLINE: in the main window, videos hidden, as before (the spoiled
//! variant).
//! Our menus (a voice member's volume and stats, a room's menu, my link's) go in the same kind
//! of window, without the dim (2026-12-06: one opened over a watched stream hid it).
//! STREAMER_DEBUG_MENU_INLINE: in the main window, videos hidden, as before.

use crate::dialogs::Open;
use crate::system::{dialog, window};
use crate::Shell;
use gpui_kit::*;
use std::sync::atomic::{AtomicBool, Ordering};

/// Its window could not be made this time: the dialog is drawn in the main window.
static FALLBACK: AtomicBool = AtomicBool::new(false);

/// What the window shows: a dialog, or our menus (whichever is open).
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Shows {
    Dialog(Open),
    Menu,
}

/// The window and what it shows.
pub struct DialogWin {
    handle: AnyWindowHandle,
    kind: Shows,
    hwnd: isize,
}

/// Our menus go in their own window (unless that window could not be made).
pub fn menus_windowed() -> bool {
    !FALLBACK.load(Ordering::SeqCst) && std::env::var_os("STREAMER_DEBUG_MENU_INLINE").is_none()
}

/// Dialogs that go in their own window (the rename stays in the main window: small, short).
pub fn windowed(kind: Open) -> bool {
    matches!(kind, Open::Settings | Open::GoLive) && !FALLBACK.load(Ordering::SeqCst) && std::env::var_os("STREAMER_DEBUG_DIALOG_INLINE").is_none()
}

pub struct DialogView {
    shell: WeakEntity<Shell>,
    kind: Shows,
    _sub: Subscription,
    /// Holds the keyboard when nothing in the card does: Esc reaches the window this way.
    focus: FocusHandle,
    /// The size last drawn at (logged when it changes: the gate checks it fills the window).
    drawn: (i32, i32),
}

impl Render for DialogView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let v = window.viewport_size();
        let scale = window.scale_factor();
        let drawn = ((f32::from(v.width) * scale).round() as i32, (f32::from(v.height) * scale).round() as i32);
        if drawn != self.drawn {
            self.drawn = drawn;
            if backseat_core::testing() {
                eprintln!("dialog: drawn at {}x{}", drawn.0, drawn.1);
            }
        }
        let kind = self.kind;
        let card = self.shell.upgrade().and_then(|s| {
            s.update(cx, |s, cx| match kind {
                Shows::Dialog(_) => s.render_dialog(cx),
                // One menu is open at a time; each draws its own see-through backdrop.
                Shows::Menu => s.render_voice_menu(cx).or_else(|| s.render_room_menu(cx)).or_else(|| s.render_link_menu(cx)).or_else(|| s.render_game_menu(cx)).or_else(|| s.render_watch_menu(cx)).or_else(|| s.render_msg_menu(cx)),
            })
        });
        // Nothing focused in the window (just opened, or the field that had it made again):
        // the window's own focus, so keys (Esc) have a way in.
        if window.focused(cx).is_none() {
            self.focus.focus(window, cx);
        }
        let shell = self.shell.clone();
        div()
            .id("dialog-window")
            .track_focus(&self.focus)
            .relative()
            .size_full()
            // Esc closes the dialog (a list open in it takes its Esc first).
            .on_key_down(move |e: &KeyDownEvent, _, cx| {
                if e.keystroke.key == "escape" {
                    let _ = shell.update(cx, |s, cx| match kind {
                        Shows::Dialog(_) => s.close_dialog(cx),
                        Shows::Menu => s.close_menus(cx),
                    });
                }
            })
            .children(card)
    }
}

impl Shell {
    /// Opens, swaps or closes the dialog's own window to match the dialog open now. Called at
    /// each draw of the main window; the window work itself runs right after the draw.
    pub(crate) fn sync_dialog_window(&mut self, cx: &mut Context<Self>) {
        // A dialog open: no menu of ours over it (it would show nowhere, then come back when
        // the dialog closed).
        if self.dialogs.open.is_some() && self.menu_open() {
            self.drop_menus();
        }
        // Closed: the next one may try its own window again.
        if self.dialogs.open.is_none() && !self.menu_open() {
            FALLBACK.store(false, Ordering::SeqCst);
        }
        let want = self.window_wants();
        let have = self.dialog_win.as_ref().map(|d| d.kind);
        if want == have || self.dialog_win_busy {
            return;
        }
        self.dialog_win_busy = true;
        let old = self.dialog_win.take();
        if let Some(old) = &old {
            dialog::closed();
            // Off the screen at once (its removal comes after this draw): no empty see-through
            // window catching clicks meanwhile.
            window::hide(old.hwnd);
        }
        let me = cx.entity().downgrade();
        cx.defer(move |cx| {
            if let Some(old) = old {
                remove(&me, old.handle, cx);
            }
            // As it is now (closed or changed meanwhile: that one, or none).
            let Some(kind) = me.upgrade().and_then(|s| s.read(cx).window_wants()) else {
                let _ = me.update(cx, |s, cx| {
                    s.dialog_win_busy = false;
                    cx.notify();
                });
                return;
            };
            // GPUI opens it a turn later. `dialog_win_busy` stays on until then: no second one.
            let opening = open(me.clone(), kind, cx);
            cx.spawn(async move |cx: &mut AsyncApp| {
                let new = opening.await;
                cx.update(|cx| opened(me, kind, new, cx));
            })
            .detach();
        });
    }

    /// What the window is to show now: a dialog that goes in it, else an open menu of ours.
    fn window_wants(&self) -> Option<Shows> {
        self.dialogs.open.filter(|k| windowed(*k)).map(Shows::Dialog).or_else(|| (self.dialogs.open.is_none() && self.menu_open() && menus_windowed()).then_some(Shows::Menu))
    }

    /// A menu of ours is open (a person's, a room's, my link's, the game's sharing, a stream's
    /// quality or "…", a message's).
    pub(crate) fn menu_open(&self) -> bool {
        self.voice_menu.is_some() || self.room_menu.is_some() || self.link_menu.is_some() || self.game_menu.is_some() || self.watch_menu.is_some() || self.chat.menu.is_some()
    }

    /// Our menus are drawn in the main window itself (under the videos: they hide).
    pub(crate) fn menus_inline(&self) -> bool {
        !menus_windowed()
    }

    /// Runs `f` with the main window, right after this update: a menu's item that opens
    /// something with a field or focus (rename, a private chat) is clicked in the menu's own
    /// window, which goes as the menu closes; made for it, the field took no typing.
    /// STREAMER_DEBUG_MENU_ACTS_IN_ITS_WINDOW: with the window clicked in, as before (spoiled).
    pub(crate) fn in_main_window(&mut self, window: &mut Window, cx: &mut Context<Self>, f: impl FnOnce(&mut Shell, &mut Window, &mut Context<Shell>) + 'static) {
        let main = self.main_win.filter(|_| std::env::var_os("STREAMER_DEBUG_MENU_ACTS_IN_ITS_WINDOW").is_none());
        let Some(main) = main.filter(|m| *m != window.window_handle()) else {
            f(self, window, cx);
            return;
        };
        let me = cx.entity().downgrade();
        cx.defer(move |cx| {
            if !main.update(cx, |_, window, cx| me.update(cx, |s, cx| f(s, window, cx)).is_ok()).unwrap_or(false) {
                eprintln!("menu: its action found no main window (closing?)");
            }
        });
    }

    /// The room menu's "Rename": the menu closes, the rename opens in the main window.
    pub(crate) fn rename_from_menu(&mut self, r: crate::Room, window: &mut Window, cx: &mut Context<Self>) {
        self.room_menu = None;
        cx.notify();
        self.in_main_window(window, cx, move |s, w, cx| s.open_rename(r, w, cx));
    }

    /// Tests: the room menu's "Rename" as clicked in the menu's own window (open now).
    pub(crate) fn test_rename_in_menu_window(&mut self, cx: &mut Context<Self>) {
        let (Some(d), Some((r, _))) = (self.dialog_win.as_ref(), self.room_menu.clone()) else {
            eprintln!("test: no menu window to rename from");
            return;
        };
        let handle = d.handle;
        let me = cx.entity().downgrade();
        cx.defer(move |cx| {
            let _ = handle.update(cx, |_, w, cx| {
                let _ = me.update(cx, |s, cx| s.rename_from_menu(r, w, cx));
            });
        });
    }

    pub(crate) fn close_menus(&mut self, cx: &mut Context<Self>) {
        self.drop_menus();
        cx.notify();
    }

    fn drop_menus(&mut self) {
        self.voice_menu = None;
        self.room_menu = None;
        self.link_menu = None;
        self.game_menu = None;
        self.watch_menu = None;
        self.chat.menu = None;
    }

    /// Whether a dialog is drawn in the main window itself (under the videos: they hide).
    pub(crate) fn dialog_inline(&self) -> bool {
        self.dialogs.open.is_some_and(|k| !windowed(k))
    }

    /// Lays the dialog's window over the main window's client area, shown only while the
    /// main window is (hidden in the tray: hidden too). Each 150 ms and when it opens.
    pub(crate) fn place_dialog_window(&self) {
        if self.dialog_win.is_some() {
            dialog::follow_main();
        }
    }

    /// Esc closes the dialog in its own window (the video's Esc binding takes the key first), and
    /// the security code, which has nothing typed to lose.
    pub(crate) fn esc_dialog(&mut self, cx: &mut Context<Self>) -> bool {
        match self.dialog_win.as_ref().map(|d| d.kind) {
            Some(Shows::Dialog(_)) => {
                self.close_dialog(cx);
                true
            }
            Some(Shows::Menu) => {
                self.close_menus(cx);
                true
            }
            None if self.dialogs.open == Some(Open::Security) => {
                self.close_dialog(cx);
                true
            }
            None => false,
        }
    }
}

/// Removes a window of ours (`handle`) and counts the Shell to the main window again.
fn remove(me: &WeakEntity<Shell>, handle: AnyWindowHandle, cx: &mut App) {
    let _ = handle.update(cx, |_, window, _| window.remove_window());
    // GPUI counts us to the window that drew us last. When that was this one (the
    // main window is in the tray, not drawn), we are now in none: every `update_in`
    // failed and the app's loops (rooms, voice, the local API) ended for good.
    // `defer_in` counts us to the main window again.
    // STREAMER_DEBUG_CLOSED_WINDOW_KEPT: not done, as before (the spoiled variant).
    let main = me.upgrade().and_then(|s| s.read(cx).main_win).filter(|_| std::env::var_os("STREAMER_DEBUG_CLOSED_WINDOW_KEPT").is_none());
    if let Some(main) = main {
        let _ = main.update(cx, |_, window, cx| me.update(cx, |_, cx| cx.defer_in(window, |_, _, _| {})));
    }
}

/// The window asked for in `sync_dialog_window` is open (None: it could not be made).
fn opened(me: WeakEntity<Shell>, kind: Shows, new: Option<DialogWin>, cx: &mut App) {
    // Closed, or another one asked for, while it was opening: it goes unseen, and the next draw
    // opens the one wanted now.
    let wanted = me.upgrade().is_some_and(|s| s.read(cx).window_wants() == Some(kind));
    if !wanted {
        if let Some(d) = new {
            remove(&me, d.handle, cx);
        }
        let _ = me.update(cx, |s, cx| {
            s.dialog_win_busy = false;
            cx.notify();
        });
        return;
    }
    if let Some(d) = &new {
        dialog::own(d.hwnd);
        dialog::opened(d.hwnd);
        crate::tip::clear();
        eprintln!("dialog: {kind:?} in its own window");
    } else {
        FALLBACK.store(true, Ordering::SeqCst);
    }
    // Its fields and lists made again in it (they were made with the main window), or in the
    // main window, where it is drawn now.
    let drawn_in = new.as_ref().map(|d| d.handle).or_else(|| me.upgrade().and_then(|s| s.read(cx).main_win));
    if let Some(w) = drawn_in {
        let _ = w.update(cx, |_, window, cx| {
            let _ = me.update(cx, |s, cx| s.rebuild_dialog_in(window, cx));
        });
    }
    let _ = me.update(cx, |s, cx| {
        s.dialog_win = new;
        s.dialog_win_busy = false;
        cx.notify();
    });
    // Shown in place once GPUI is not busy (its size change must reach the window).
    let show = dialog::current();
    if show != 0 {
        // Only if it is still the dialog's window then (closed meanwhile: hidden).
        cx.spawn(async move |_| {
            if dialog::current() == show {
                dialog::place(show, true);
            }
        })
        .detach();
    }
}

fn open(shell: WeakEntity<Shell>, kind: Shows, cx: &mut App) -> Task<Option<DialogWin>> {
    // Its size at once: the main window's client area, in GPUI's logical pixels.
    let (x, y, w, h, scale) = dialog::main_client();
    let options = WindowOptions {
        // A tool window (not in the taskbar or Alt-Tab); made owned and not topmost below.
        kind: WindowKind::PopUp,
        titlebar: None,
        // Shown once owned and in place (`place`): no flash over every program's windows.
        focus: false,
        show: false,
        is_movable: false,
        is_resizable: false,
        is_minimizable: false,
        window_background: WindowBackgroundAppearance::Transparent,
        window_bounds: Some(WindowBounds::Windowed(Bounds { origin: point(px(x as f32 / scale), px(y as f32 / scale)), size: size(px(w.max(1) as f32 / scale), px(h.max(1) as f32 / scale)) })),
        ..Default::default()
    };
    let opening = gpui_kit::open_window(options, cx, move |window, cx| {
        // See-through: the plugins' surface colour (the theme's background) is set over by the
        // Root's own style, applied after them.
        let s = shell.clone();
        let closing = shell.clone();
        // Closed from outside (Alt+F4, Windows): the dialog closes; the sync then removes it.
        window.on_window_should_close(cx, move |_, cx| {
            let _ = closing.update(cx, |s, cx| match kind {
                Shows::Dialog(_) => s.close_dialog(cx),
                Shows::Menu => s.close_menus(cx),
            });
            false
        });
        cx.new(|cx| {
            let sub = match s.upgrade() {
                Some(e) => cx.observe(&e, |_, _, cx| cx.notify()),
                None => cx.observe_global::<gpui_kit::component::Theme>(|_, cx| cx.notify()),
            };
            DialogView { shell: s, kind, _sub: sub, focus: cx.focus_handle(), drawn: (0, 0) }
        })
    });
    cx.spawn(async move |cx: &mut AsyncApp| {
        let made = opening.await.and_then(|(handle, _)| {
            let hwnd = handle.update(cx, |_, window, cx| {
                gpui_kit::base::Root::update(window, cx, |r, _, cx| {
                    r.style().background = Some(gpui_kit::hsla(0., 0., 0., 0.).into());
                    cx.notify();
                });
                window::of(window)
            })?;
            Ok(DialogWin { handle, kind, hwnd })
        });
        made.inspect_err(|e| eprintln!("dialog: no window of its own ({e}); in the main window")).ok()
    })
}
