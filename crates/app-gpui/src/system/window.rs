//! The app's windows: the main one, and what is asked of any of them.

use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::Mutex;
use windows::Win32::Foundation::HWND;
use windows::Win32::UI::WindowsAndMessaging::*;

/// The main window, for showing and hiding it from the tray and other threads (0: not open yet).
static MAIN: AtomicIsize = AtomicIsize::new(0);

pub fn set_main(h: isize) {
    MAIN.store(h, Ordering::SeqCst);
}

pub fn main() -> isize {
    MAIN.load(Ordering::SeqCst)
}

pub(super) fn hwnd(h: isize) -> HWND {
    HWND(h as *mut _)
}

/// The system's window of a GPUI one (0: none).
pub fn of(window: &gpui_kit::Window) -> isize {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    match HasWindowHandle::window_handle(window).map(|h| h.as_raw()) {
        Ok(RawWindowHandle::Win32(h)) => h.hwnd.get(),
        _ => 0,
    }
}

/// The window in front of all programs' is `h`, or one that belongs to it.
pub fn is_front(h: isize) -> bool {
    let fg = unsafe { GetForegroundWindow() };
    fg == hwnd(h) || unsafe { GetAncestor(fg, GA_ROOTOWNER) } == hwnd(h)
}

pub fn is_visible(h: isize) -> bool {
    unsafe { IsWindowVisible(hwnd(h)) }.as_bool()
}

/// Shows it as it was: a minimized one comes back to its size.
pub fn show(h: isize) {
    unsafe {
        let _ = ShowWindow(hwnd(h), if IsIconic(hwnd(h)).as_bool() { SW_RESTORE } else { SW_SHOW });
    }
}

pub fn hide(h: isize) {
    unsafe {
        let _ = ShowWindow(hwnd(h), SW_HIDE);
    }
}

pub fn to_front(h: isize) {
    unsafe {
        let _ = SetForegroundWindow(hwnd(h));
    }
}

/// As its X button does.
pub fn ask_to_close(h: isize) {
    unsafe {
        let _ = PostMessageW(Some(hwnd(h)), WM_CLOSE, Default::default(), Default::default());
    }
}

/// Flashes its taskbar button until it comes to the front.
pub fn flash(h: isize) {
    let info = FLASHWINFO { cbSize: std::mem::size_of::<FLASHWINFO>() as u32, hwnd: hwnd(h), dwFlags: FLASHW_TRAY | FLASHW_TIMERNOFG, uCount: 0, dwTimeout: 0 };
    unsafe {
        let _ = FlashWindowEx(&info);
    }
}

/// Physical pixels to a logical one on its monitor.
pub fn scale(h: isize) -> f32 {
    unsafe { windows::Win32::UI::HiDpi::GetDpiForWindow(hwnd(h)) }.max(96) as f32 / 96.
}

static DRAGGED: AtomicBool = AtomicBool::new(false);

/// The user moved or sized the watched window by hand since the last call.
pub fn dragged() -> bool {
    DRAGGED.swap(false, Ordering::SeqCst)
}

/// Notes for `dragged` what the user does with the window: dragging it by its title or edge,
/// also to the edge of a screen, and its maximize button. Windows' own moves send neither message.
/// Not a click on the title, which moves nothing, nor bringing it back from the taskbar: with its
/// monitor gone meanwhile, where it comes back is Windows' choice.
pub fn watch_drags(h: isize) {
    use windows::Win32::Foundation::{LPARAM, LRESULT, RECT, WPARAM};
    use windows::Win32::UI::Shell::{DefSubclassProc, SetWindowSubclass};
    static FROM: Mutex<RECT> = Mutex::new(RECT { left: 0, top: 0, right: 0, bottom: 0 });
    fn at(h: HWND) -> RECT {
        let mut r = RECT::default();
        let _ = unsafe { GetWindowRect(h, &mut r) };
        r
    }
    unsafe extern "system" fn proc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM, _id: usize, _data: usize) -> LRESULT {
        // The low four bits of a system command are Windows' own.
        let button = msg == WM_SYSCOMMAND && matches!(wp.0 as u32 & 0xfff0, SC_MAXIMIZE | SC_RESTORE) && !unsafe { IsIconic(h) }.as_bool();
        if msg == WM_ENTERSIZEMOVE {
            *FROM.lock().unwrap() = at(h);
        }
        let moved = msg == WM_EXITSIZEMOVE && *FROM.lock().unwrap() != at(h);
        // GPUI takes the maximize button's click itself: no system command comes of it.
        let button = button || (msg == WM_NCLBUTTONUP && wp.0 as u32 == HTMAXBUTTON);
        if button || moved {
            DRAGGED.store(true, Ordering::SeqCst);
        }
        unsafe { DefSubclassProc(h, msg, wp, lp) }
    }
    unsafe {
        let _ = SetWindowSubclass(hwnd(h), Some(proc), 0x5157, 0);
    }
}

/// GPUI (gpui_platform_windows 0.3.0, `handle_size_msg`) does not resize its drawing surface on the
/// first WM_SIZE after the window was minimized (it counts on a call that is not there): a window
/// that came back at another size, moved by Windows to another monitor meanwhile (the user's
/// monitor turned off, 2026-12-06), drew only its old size, the rest see-through, until dragged.
/// After that first WM_SIZE, the window's size now goes to GPUI once more, as a plain WM_SIZE
/// (posted: GPUI is done with the first one by then). STREAMER_DEBUG_NO_RESTORE_RESIZE: not.
pub fn resize_after_restore(hwnd: isize) {
    use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
    use windows::Win32::UI::Shell::{DefSubclassProc, SetWindowSubclass};
    use windows::Win32::UI::WindowsAndMessaging::{GetClientRect, IsZoomed, PostMessageW, SIZE_MAXIMIZED, SIZE_MINIMIZED, SIZE_RESTORED, WM_APP, WM_SIZE};
    const AGAIN: u32 = WM_APP + 0x51;
    static MINIMIZED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    unsafe extern "system" fn proc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM, _id: usize, _data: usize) -> LRESULT {
        unsafe {
            if msg == AGAIN {
                let mut r = RECT::default();
                if GetClientRect(h, &mut r).is_ok() && r.right > 0 && r.bottom > 0 {
                    let kind = if IsZoomed(h).as_bool() { SIZE_MAXIMIZED } else { SIZE_RESTORED };
                    let size = ((r.bottom as u32 & 0xffff) << 16) | (r.right as u32 & 0xffff);
                    eprintln!("window: size {}x{} again after a restore", r.right, r.bottom);
                    return DefSubclassProc(h, WM_SIZE, WPARAM(kind as usize), LPARAM(size as isize));
                }
                return LRESULT(0);
            }
            let out = DefSubclassProc(h, msg, wp, lp);
            if msg == WM_SIZE {
                if wp.0 == SIZE_MINIMIZED as usize {
                    MINIMIZED.store(true, Ordering::SeqCst);
                } else if MINIMIZED.swap(false, Ordering::SeqCst) {
                    let _ = PostMessageW(Some(h), AGAIN, WPARAM(0), LPARAM(0));
                }
            }
            out
        }
    }
    if std::env::var_os("STREAMER_DEBUG_NO_RESTORE_RESIZE").is_some() {
        return;
    }
    unsafe {
        let _ = SetWindowSubclass(HWND(hwnd as *mut _), Some(proc), 0x5153, 0);
    }
}

/// A click in the main window (the chat's box, a button) takes the keyboard back from a video
/// window: a click on a picture gives the video the keys (its own process: F11, Esc, T), and
/// GPUI does not ask for them again, so the chat's box took no typing after it (2026-12-06).
/// STREAMER_DEBUG_KEYS_STAY_IN_VIDEO: not (the spoiled variant).
pub fn keys_back_on_click(hwnd: isize) {
    use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
    use windows::Win32::UI::Input::KeyboardAndMouse::{GetFocus, SetFocus};
    use windows::Win32::UI::Shell::{DefSubclassProc, SetWindowSubclass};
    use windows::Win32::UI::WindowsAndMessaging::{WM_LBUTTONDOWN, WM_MBUTTONDOWN, WM_RBUTTONDOWN};
    unsafe extern "system" fn proc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM, _id: usize, _data: usize) -> LRESULT {
        unsafe {
            if matches!(msg, WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN) && GetFocus() != h {
                if std::env::var_os("STREAMER_APP_TEST_GPUI").is_some() {
                    eprintln!("window: keys back from a video window");
                }
                let _ = SetFocus(Some(h));
            }
            DefSubclassProc(h, msg, wp, lp)
        }
    }
    if std::env::var_os("STREAMER_DEBUG_KEYS_STAY_IN_VIDEO").is_some() {
        return;
    }
    unsafe {
        let _ = SetWindowSubclass(HWND(hwnd as *mut _), Some(proc), 0x5155, 0);
    }
}
