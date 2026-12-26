//! The window our dialogs and menus are drawn in (`dialog_window`): it belongs to the main window
//! and lies exactly over the inside of it, wherever that goes.

use super::window::{self, hwnd};
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use windows::Win32::Foundation::HWND;

/// The dialog's window while it is open (0: none), for the main window's moves
/// (`follow_main`) and for "in front" (`in_front`).
static DIALOG_HWND: AtomicIsize = AtomicIsize::new(0);

/// The one open now (0: none).
pub fn current() -> isize {
    DIALOG_HWND.load(Ordering::SeqCst)
}

/// `h` (made ours by `own`) is the one open now.
pub fn opened(h: isize) {
    ACTIVATE.store(false, Ordering::SeqCst);
    DIALOG_HWND.store(h, Ordering::SeqCst);
}

/// None is.
pub fn closed() {
    DIALOG_HWND.store(0, Ordering::SeqCst);
}

/// The dialog's own window is the one in front (the main window then counts as in front:
/// the chat makes no sound, our stream's preview stays on).
pub fn in_front() -> bool {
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
fn watch_returns(h: HWND) {
    use windows::Win32::Foundation::{LPARAM, LRESULT, WPARAM};
    use windows::Win32::UI::Shell::{DefSubclassProc, SetWindowSubclass};
    use windows::Win32::UI::WindowsAndMessaging::*;
    unsafe extern "system" fn proc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM, _id: usize, _data: usize) -> LRESULT {
        unsafe {
            if msg == WM_MOUSEACTIVATE {
                RETURNS.store(GetAncestor(GetForegroundWindow(), GA_ROOTOWNER) != hwnd(window::main()), Ordering::SeqCst);
            }
            let out = DefSubclassProc(h, msg, wp, lp);
            if matches!(msg, WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN | WM_XBUTTONDOWN) {
                RETURNS.store(false, Ordering::SeqCst);
            }
            out
        }
    }
    RETURNS.store(false, Ordering::SeqCst);
    if !unsafe { SetWindowSubclass(h, Some(proc), 0x5156, 0) }.as_bool() {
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
        if unsafe { PostMessageW(Some(hwnd(window::main())), FOLLOW, WPARAM(0), LPARAM(0)) }.is_err() {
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

/// Owned by the main window (above it, hidden and minimized with it) and not topmost (a
/// pop-up is made above every program's windows).
pub fn own(h: isize) {
    use windows::Win32::UI::WindowsAndMessaging::*;
    let main = hwnd(window::main());
    let me = hwnd(h);
    unsafe {
        SetWindowLongPtrW(me, GWLP_HWNDPARENT, main.0 as isize);
        let _ = SetWindowPos(me, Some(HWND_NOTOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
    }
    follow_moves(main);
    watch_returns(me);
}

/// The main window's moves and size changes move the dialog's window at once (not at the
/// next 150 ms look). Once per main window.
fn follow_moves(main: HWND) {
    use windows::Win32::Foundation::{LPARAM, LRESULT, WPARAM};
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
                        let me = hwnd(d);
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
pub fn main_client() -> (i32, i32, i32, i32, f32) {
    use windows::Win32::Foundation::{POINT, RECT};
    use windows::Win32::Graphics::Gdi::ClientToScreen;
    use windows::Win32::UI::HiDpi::GetDpiForWindow;
    use windows::Win32::UI::WindowsAndMessaging::GetClientRect;
    let main = hwnd(window::main());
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
pub fn place(h: isize, first: bool) {
    use windows::Win32::Foundation::{POINT, RECT};
    use windows::Win32::Graphics::Gdi::ClientToScreen;
    use windows::Win32::UI::WindowsAndMessaging::*;
    let main = hwnd(window::main());
    let me = hwnd(h);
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
