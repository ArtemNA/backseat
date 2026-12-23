//! Tooltips that are never under the video. GPUI draws a tooltip in the main window; the video
//! windows (another process's children of that window) lie above everything drawn there, so a
//! tooltip that reached over a picture was hidden by it. Here GPUI keeps the timing and the
//! place, and draws nothing; the text shows in one small window of its own, owned by the
//! window the pointer is in: above the videos and the menus, never above other programs.
//! STREAMER_DEBUG_TIPS_INLINE: drawn by GPUI in the window, as before (the spoiled variant).

use crate::color;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use windows::core::w;
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{DwmSetWindowAttribute, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUNDSMALL};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::UI::WindowsAndMessaging::*;

/// A text wider than this (logical pixels) takes more lines.
const MAX_W: f32 = 300.;

/// The one window, once made; the text in it; whose tip is on it.
static WINDOW: Mutex<isize> = Mutex::new(0);
static TEXT: Mutex<(Vec<u16>, f32)> = Mutex::new((Vec::new(), 1.));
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
        let owner = hwnd_of(window);
        div()
            .max_w(px(MAX_W))
            .px_2()
            .py_1()
            .text_xs()
            .map(|d| if self.failed { d.rounded_md().bg(rgb(color::popup())).border_1().border_color(rgb(color::line())).text_color(rgb(color::text())) } else { d.opacity(0.) })
            .child(self.text.clone())
            // Where GPUI would draw it (kept inside the window): there, in its own window.
            .child(
                canvas(
                    move |b, window, cx| {
                        // Under an open menu or dialog the mouse may still rest on the button that
                        // opened it: nothing to say there.
                        if crate::dialog_window::covers(owner) {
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
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .inset_0(),
            )
    }
}

impl Drop for Tip {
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
    let h = *WINDOW.lock().unwrap();
    unsafe {
        let _ = ShowWindow(HWND(h as *mut _), SW_HIDE);
    }
    if backseat_core::testing() {
        eprintln!("tip: hidden");
    }
}

fn hwnd_of(window: &Window) -> isize {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    match HasWindowHandle::window_handle(window).map(|h| h.as_raw()) {
        Ok(RawWindowHandle::Win32(h)) => h.hwnd.get(),
        _ => 0,
    }
}

fn font(scale: f32) -> HFONT {
    unsafe { CreateFontW(-(12. * scale).round() as i32, 0, 0, 0, 400, 0, 0, 0, DEFAULT_CHARSET, OUT_DEFAULT_PRECIS, CLIP_DEFAULT_PRECIS, CLEARTYPE_QUALITY, 0, w!("Segoe UI")) }
}

/// Shows `text` at `at` (logical pixels in the client area of `owner`). False: no window.
fn show(owner: isize, id: u64, text: &str, at: (f32, f32), scale: f32) -> bool {
    let text: Vec<u16> = text.encode_utf16().collect();
    let owner = HWND(owner as *mut _);
    let mut slot = WINDOW.lock().unwrap();
    unsafe {
        if *slot == 0 || !IsWindow(Some(HWND(*slot as *mut _))).as_bool() {
            let Some(h) = make(owner) else { return false };
            *slot = h.0 as isize;
        }
        let h = HWND(*slot as *mut _);
        drop(slot);
        // The text's own size, then its place: kept on the owner's monitor.
        let dc = GetDC(Some(h));
        let f = font(scale);
        let old = SelectObject(dc, f.into());
        let mut r = RECT { left: 0, top: 0, right: (MAX_W * scale) as i32, bottom: 0 };
        DrawTextW(dc, &mut text.clone(), &mut r, DT_CALCRECT | DT_WORDBREAK | DT_NOPREFIX);
        SelectObject(dc, old);
        let _ = DeleteObject(f.into());
        ReleaseDC(Some(h), dc);
        let (px, py) = pad(scale);
        let (w, hh) = (r.right + 2 * px, r.bottom + 2 * py);
        let mut p = POINT { x: (at.0 * scale) as i32, y: (at.1 * scale) as i32 };
        let _ = ClientToScreen(owner, &mut p);
        let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        if GetMonitorInfoW(MonitorFromWindow(owner, MONITOR_DEFAULTTONEAREST), &mut mi).as_bool() {
            p.x = p.x.min(mi.rcWork.right - w).max(mi.rcWork.left);
            p.y = p.y.min(mi.rcWork.bottom - hh).max(mi.rcWork.top);
        }
        *TEXT.lock().unwrap() = (text, scale);
        // Owned by the window it is said in: above it and its videos, under what is above it.
        SetWindowLongPtrW(h, GWLP_HWNDPARENT, owner.0 as isize);
        OWNER.store(id, Ordering::SeqCst);
        let ok = SetWindowPos(h, Some(HWND_TOP), p.x, p.y, w, hh, SWP_NOACTIVATE | SWP_SHOWWINDOW).is_ok();
        let _ = InvalidateRect(Some(h), None, true);
        if backseat_core::testing() {
            eprintln!("tip: shown {w}x{hh} at {},{}", p.x, p.y);
        }
        ok
    }
}

fn pad(scale: f32) -> (i32, i32) {
    ((8. * scale) as i32, (5. * scale) as i32)
}

unsafe fn make(owner: HWND) -> Option<HWND> {
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    let inst = GetModuleHandleW(None).ok()?;
    let class = w!("BackseatTip");
    // Registered once; a second time fails and does no harm.
    RegisterClassW(&WNDCLASSW { lpfnWndProc: Some(proc), hInstance: inst.into(), lpszClassName: class, ..Default::default() });
    // It takes no clicks, no keyboard, no place in the taskbar or Alt-Tab.
    let h = CreateWindowExW(WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TRANSPARENT | WS_EX_LAYERED, class, w!(""), WS_POPUP, 0, 0, 1, 1, Some(owner), None, Some(inst.into()), None).ok()?;
    let _ = SetLayeredWindowAttributes(h, COLORREF(0), 255, LWA_ALPHA);
    let round = DWMWCP_ROUNDSMALL;
    let _ = DwmSetWindowAttribute(h, DWMWA_WINDOW_CORNER_PREFERENCE, &round as *const _ as *const _, 4);
    Some(h)
}

unsafe extern "system" fn proc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let bgr = |c: u32| COLORREF((c & 0xff) << 16 | (c & 0xff00) | (c >> 16 & 0xff));
    match msg {
        WM_NCHITTEST => LRESULT(HTTRANSPARENT as isize),
        WM_ERASEBKGND => LRESULT(1),
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let dc = BeginPaint(h, &mut ps);
            let mut r = RECT::default();
            let _ = GetClientRect(h, &mut r);
            let (mut text, scale) = TEXT.lock().unwrap().clone();
            for (inset, c) in [(0, color::line()), (1, color::popup())] {
                let b = CreateSolidBrush(bgr(c));
                FillRect(dc, &RECT { left: inset, top: inset, right: r.right - inset, bottom: r.bottom - inset }, b);
                let _ = DeleteObject(b.into());
            }
            let f = font(scale);
            let old = SelectObject(dc, f.into());
            SetBkMode(dc, TRANSPARENT);
            SetTextColor(dc, bgr(color::text()));
            let (px, py) = pad(scale);
            let mut t = RECT { left: px, top: py, right: r.right - px + 1, bottom: r.bottom };
            DrawTextW(dc, &mut text, &mut t, DT_WORDBREAK | DT_NOPREFIX);
            SelectObject(dc, old);
            let _ = DeleteObject(f.into());
            let _ = EndPaint(h, &ps);
            LRESULT(0)
        }
        _ => DefWindowProcW(h, msg, wp, lp),
    }
}

/// Says `text` at once by the pointer (`at`, in the main window) for `COPIED`: what a click did.
pub fn flash(text: &str, at: Point<Pixels>, cx: &mut App) {
    let id = NEXT.fetch_add(1, Ordering::SeqCst);
    let scale = unsafe { windows::Win32::UI::HiDpi::GetDpiForWindow(crate::hwnd()) }.max(96) as f32 / 96.;
    if !show(crate::hwnd().0 as isize, id, text, (f32::from(at.x) + 6., f32::from(at.y) + 18.), scale) {
        return;
    }
    cx.spawn(async move |cx: &mut AsyncApp| {
        cx.background_executor().timer(crate::notice::COPIED).await;
        hide(id);
    })
    .detach();
}
