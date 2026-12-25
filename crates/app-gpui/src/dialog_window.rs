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
use crate::Shell;
use gpui_kit::*;
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};

/// The dialog's window while it is open (0: none), for the main window's moves
/// (`follow_main`) and for "in front" (`dialog_in_front`).
static DIALOG_HWND: AtomicIsize = AtomicIsize::new(0);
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

/// The dialog's own window is the one in front (the main window then counts as in front:
/// the chat makes no sound, our stream's preview stays on).
pub fn dialog_in_front() -> bool {
    let h = DIALOG_HWND.load(Ordering::SeqCst);
    h != 0 && unsafe { windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow() }.0 as isize == h
}

/// The click being handled now came from another program (a game): it made our window the one
/// in front, and beside the card it closes nothing.
static RETURNS: AtomicBool = AtomicBool::new(false);

pub fn click_returns() -> bool {
    RETURNS.load(Ordering::SeqCst)
}

/// Watches the dialog's window for such clicks: Windows asks before the click itself
/// (WM_MOUSEACTIVATE) whether it activates, with the old window still in front.
fn watch_returns(hwnd: windows::Win32::Foundation::HWND) {
    use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
    use windows::Win32::UI::Shell::{DefSubclassProc, SetWindowSubclass};
    use windows::Win32::UI::WindowsAndMessaging::*;
    unsafe extern "system" fn proc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM, _id: usize, _data: usize) -> LRESULT {
        unsafe {
            if msg == WM_MOUSEACTIVATE {
                RETURNS.store(GetAncestor(GetForegroundWindow(), GA_ROOTOWNER) != crate::hwnd(), Ordering::SeqCst);
            }
            let out = DefSubclassProc(h, msg, wp, lp);
            if matches!(msg, WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN | WM_XBUTTONDOWN) {
                RETURNS.store(false, Ordering::SeqCst);
            }
            out
        }
    }
    RETURNS.store(false, Ordering::SeqCst);
    if !unsafe { SetWindowSubclass(hwnd, Some(proc), 0x5156, 0) }.as_bool() {
        eprintln!("dialog: a click from another program will close it");
    }
}

/// Asks for the dialog's window to be laid over the main one again (it moved, was resized,
/// hidden or shown): a message to the main window, handled from its message loop, outside
/// GPUI's updates (a size change made inside one does not reach the dialog's GPUI window).
pub fn follow_main() {
    use windows::Win32::Foundation::{LPARAM, WPARAM};
    use windows::Win32::UI::WindowsAndMessaging::PostMessageW;
    if DIALOG_HWND.load(Ordering::SeqCst) != 0 && !FOLLOW_ASKED.swap(true, Ordering::SeqCst) {
        if unsafe { PostMessageW(Some(crate::hwnd()), FOLLOW, WPARAM(0), LPARAM(0)) }.is_err() {
            FOLLOW_ASKED.store(false, Ordering::SeqCst);
        }
    }
}

/// A menu's or dialog's window is over `window`.
pub fn covers(window: isize) -> bool {
    let d = DIALOG_HWND.load(Ordering::SeqCst);
    d != 0 && d != window
}

/// The main window's message for `follow_main`, and whether one is on its way.
const FOLLOW: u32 = windows::Win32::UI::WindowsAndMessaging::WM_APP + 0x52;
static FOLLOW_ASKED: AtomicBool = AtomicBool::new(false);
/// The main window was activated while the dialog shows: the keyboard goes to the dialog.
static ACTIVATE: AtomicBool = AtomicBool::new(false);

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
                Shows::Menu => s.render_voice_menu(cx).or_else(|| s.render_room_menu(cx)).or_else(|| s.render_link_menu(window, cx)).or_else(|| s.render_game_menu(window, cx)).or_else(|| s.render_watch_menu(cx)).or_else(|| s.render_msg_menu(cx)),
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
            DIALOG_HWND.store(0, Ordering::SeqCst);
            // Off the screen at once (its removal comes after this draw): no empty see-through
            // window catching clicks meanwhile.
            unsafe {
                let _ = windows::Win32::UI::WindowsAndMessaging::ShowWindow(windows::Win32::Foundation::HWND(old.hwnd as *mut _), windows::Win32::UI::WindowsAndMessaging::SW_HIDE);
            }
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
            follow_main();
        }
    }

    /// Esc closes the dialog in its own window (the video's Esc binding takes the key first).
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
        own(d.hwnd);
        ACTIVATE.store(false, Ordering::SeqCst);
        DIALOG_HWND.store(d.hwnd, Ordering::SeqCst);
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
    let show = DIALOG_HWND.load(Ordering::SeqCst);
    if show != 0 {
        // Only if it is still the dialog's window then (closed meanwhile: hidden).
        cx.spawn(async move |_| {
            if DIALOG_HWND.load(Ordering::SeqCst) == show {
                place(show, true);
            }
        })
        .detach();
    }
}

fn open(shell: WeakEntity<Shell>, kind: Shows, cx: &mut App) -> Task<Option<DialogWin>> {
    // Its size at once: the main window's client area, in GPUI's logical pixels.
    let (x, y, w, h, scale) = main_client();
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
                hwnd_of(window)
            })?;
            Ok(DialogWin { handle, kind, hwnd })
        });
        made.inspect_err(|e| eprintln!("dialog: no window of its own ({e}); in the main window")).ok()
    })
}

/// The Win32 window of a GPUI one (0: none).
fn hwnd_of(window: &Window) -> isize {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    match HasWindowHandle::window_handle(window).map(|h| h.as_raw()) {
        Ok(RawWindowHandle::Win32(h)) => h.hwnd.get(),
        _ => 0,
    }
}

/// Owned by the main window (above it, hidden and minimized with it) and not topmost (a
/// pop-up is made above every program's windows).
fn own(hwnd: isize) {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::UI::WindowsAndMessaging::*;
    let main = crate::hwnd();
    let me = HWND(hwnd as *mut _);
    unsafe {
        SetWindowLongPtrW(me, GWLP_HWNDPARENT, main.0 as isize);
        let _ = SetWindowPos(me, Some(HWND_NOTOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
    }
    follow_moves(main);
    watch_returns(me);
}

/// The main window's moves and size changes move the dialog's window at once (not at the
/// next 150 ms look). Once per main window.
fn follow_moves(main: windows::Win32::Foundation::HWND) {
    use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
    use windows::Win32::UI::Shell::{DefSubclassProc, SetWindowSubclass};
    use windows::Win32::UI::WindowsAndMessaging::WM_WINDOWPOSCHANGED;
    static ON: AtomicBool = AtomicBool::new(false);
    unsafe extern "system" fn proc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM, _id: usize, _data: usize) -> LRESULT {
        if msg == FOLLOW {
            FOLLOW_ASKED.store(false, Ordering::SeqCst);
            let d = DIALOG_HWND.load(Ordering::SeqCst);
            if d != 0 {
                place(d, false);
                // The main window was activated (its title bar clicked, back from the tray):
                // the keyboard goes to the dialog over it, as to a modal window.
                if ACTIVATE.swap(false, Ordering::SeqCst) {
                    unsafe {
                        let me = HWND(d as *mut _);
                        if windows::Win32::UI::WindowsAndMessaging::IsWindowVisible(me).as_bool() {
                            let _ = windows::Win32::UI::WindowsAndMessaging::SetForegroundWindow(me);
                        }
                    }
                }
            }
            return LRESULT(0);
        }
        let out = unsafe { DefSubclassProc(h, msg, wp, lp) };
        if msg == WM_WINDOWPOSCHANGED {
            follow_main();
        }
        // Activated with a dialog showing, not by a click (Alt+Tab, the taskbar, back from the
        // tray): handed on. A click (on the title bar, to drag it) keeps its own way: taking
        // the foreground then could break the drag.
        if msg == windows::Win32::UI::WindowsAndMessaging::WM_ACTIVATE && (wp.0 & 0xffff) == 1 && DIALOG_HWND.load(Ordering::SeqCst) != 0 {
            ACTIVATE.store(true, Ordering::SeqCst);
            follow_main();
        }
        out
    }
    if !ON.swap(true, Ordering::SeqCst) && !unsafe { SetWindowSubclass(main, Some(proc), 0x5154, 0) }.as_bool() {
        ON.store(false, Ordering::SeqCst);
    }
}

/// The main window's client area on the screen (physical pixels) and its scale.
fn main_client() -> (i32, i32, i32, i32, f32) {
    use windows::Win32::Foundation::{POINT, RECT};
    use windows::Win32::Graphics::Gdi::ClientToScreen;
    use windows::Win32::UI::HiDpi::GetDpiForWindow;
    use windows::Win32::UI::WindowsAndMessaging::GetClientRect;
    let main = crate::hwnd();
    let mut r = RECT::default();
    let mut p = POINT { x: 0, y: 0 };
    unsafe {
        let _ = GetClientRect(main, &mut r);
        let _ = ClientToScreen(main, &mut p);
        let dpi = GetDpiForWindow(main);
        (p.x, p.y, r.right - r.left, r.bottom - r.top, if dpi == 0 { 1.0 } else { dpi as f32 / 96.0 })
    }
}

/// `first`: shown for the first time; it takes the keyboard only if the main window has it
/// (a dialog that comes while a game is in front does not take it away).
fn place(hwnd: isize, first: bool) {
    use windows::Win32::Foundation::{HWND, POINT, RECT};
    use windows::Win32::Graphics::Gdi::ClientToScreen;
    use windows::Win32::UI::WindowsAndMessaging::*;
    let main = crate::hwnd();
    let me = HWND(hwnd as *mut _);
    unsafe {
        let shown = IsWindowVisible(main).as_bool() && !IsIconic(main).as_bool();
        if !shown {
            if IsWindowVisible(me).as_bool() {
                let _ = ShowWindow(me, SW_HIDE);
            }
            return;
        }
        let mut r = RECT::default();
        if GetClientRect(main, &mut r).is_err() {
            return;
        }
        let mut p = POINT { x: 0, y: 0 };
        let _ = ClientToScreen(main, &mut p);
        let (w, h) = (r.right - r.left, r.bottom - r.top);
        // Its client area (what GPUI draws) over the main one's: the window is made bigger by
        // its own invisible frame, if it has one.
        // Twice at most: a move to a monitor of another scale makes the window take the size
        // Windows proposes for that scale, then it is set again.
        for _ in 0..2 {
            let mut cur = RECT::default();
            let _ = GetWindowRect(me, &mut cur);
            let mut cl = RECT::default();
            let _ = GetClientRect(me, &mut cl);
            let mut cp = POINT { x: 0, y: 0 };
            let _ = ClientToScreen(me, &mut cp);
            let (fl, ft) = (cp.x - cur.left, cp.y - cur.top);
            let (fr, fb) = ((cur.right - cur.left) - cl.right - fl, (cur.bottom - cur.top) - cl.bottom - ft);
            let want = (p.x - fl, p.y - ft, w + fl + fr, h + ft + fb);
            if (cur.left, cur.top, cur.right - cur.left, cur.bottom - cur.top) == want {
                break;
            }
            let _ = SetWindowPos(me, None, want.0, want.1, want.2, want.3, SWP_NOZORDER | SWP_NOACTIVATE);
        }
        if !IsWindowVisible(me).as_bool() {
            // Ours in front: the main window or another of its own (the dialog it replaces).
            let fg = GetForegroundWindow();
            let ours = fg == main || GetAncestor(fg, GA_ROOTOWNER) == main;
            // Right above the main window in the order of windows, not above every program's
            // (a dialog that comes while a game is in front stays under the game).
            // (One above that is topmost would make the dialog topmost too: the top of the
            // ordinary windows then.)
            let above = GetWindow(main, GW_HWNDPREV).ok().filter(|h| *h != me && (GetWindowLongW(*h, GWL_EXSTYLE) as u32 & WS_EX_TOPMOST.0) == 0);
            let _ = SetWindowPos(me, Some(above.unwrap_or(HWND_TOP)), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
            let _ = ShowWindow(me, if first && ours { SW_SHOW } else { SW_SHOWNA });
            if first && ours {
                let _ = SetForegroundWindow(me);
            }
        }
    }
}
