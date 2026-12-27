//! Windows presentation: a Win32 window, a D3D11 device shared with the decoder, and a
//! flip-discard swapchain with tearing. Frames arrive as D3D11 textures through appsink and
//! are copied into the back buffer on the GPU. Stage 0: adds ~0.1 ms over decode, where
//! d3d11videosink capped at 30 fps on the test machine.

use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::mpsc;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use windows::core::{w, Interface};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_UNKNOWN;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{GetDpiForWindow, SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2};
use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MonitorFromWindow, MONITORINFO, MONITOR_DEFAULTTONEAREST};
use windows::Win32::UI::WindowsAndMessaging::*;

const GST_MAP_D3D11: u32 = gst::ffi::GST_MAP_FLAG_LAST << 1;

#[link(name = "gstd3d11-1.0")]
extern "C" {
    fn gst_d3d11_device_new_wrapped(device: *mut c_void) -> *mut c_void;
    fn gst_d3d11_context_new(device: *mut c_void) -> *mut gst::ffi::GstContext;
    fn gst_d3d11_device_lock(device: *mut c_void);
    fn gst_d3d11_device_unlock(device: *mut c_void);
    fn gst_is_d3d11_memory(mem: *mut gst::ffi::GstMemory) -> i32;
    fn gst_d3d11_memory_get_resource_handle(mem: *mut c_void) -> *mut c_void;
    fn gst_d3d11_memory_get_subresource_index(mem: *mut c_void) -> u32;
}

pub struct Renderer {
    /// Set on the viewer pipeline so the decoder allocates on our device.
    pub context: gst::Context,
    /// The appsink frames come from, and the capsfilter that sets their size.
    pub frames: mpsc::Sender<(gst_app::AppSink, gst::Element)>,
    pub closed: Arc<AtomicBool>,
    pub stats: Arc<RenderStats>,
    pub window: Window,
}

/// Commands for the video window, carried out on its own thread.
#[derive(Clone, Copy, Debug)]
pub struct Window {
    hwnd: isize,
}

const WM_SHOW: u32 = WM_APP + 1;
/// wparam: 0 off, 1 on, 2 toggle.
const WM_FULLSCREEN: u32 = WM_APP + 2;
/// wparam: 0 off, 1 on.
const WM_TOPMOST: u32 = WM_APP + 3;
/// Apply the slot, popped-out and hidden state from WinState.
const WM_PLACE: u32 = WM_APP + 4;
/// Close for good (the watch ended). A user closing a popped-out window sends WM_CLOSE,
/// which puts it back into the app instead.
const WM_END: u32 = WM_APP + 5;

impl Window {
    fn post(&self, msg: u32, w: usize) {
        unsafe {
            let _ = PostMessageW(Some(HWND(self.hwnd as *mut c_void)), msg, WPARAM(w), LPARAM(0));
        }
    }

    /// Restores the window if minimized and brings it to the front.
    pub fn show(&self) {
        self.post(WM_SHOW, 0);
    }

    /// Borderless over the whole monitor the window is on, or back.
    pub fn set_fullscreen(&self, on: bool) {
        self.post(WM_FULLSCREEN, on as usize);
    }

    pub fn toggle_fullscreen(&self) {
        self.post(WM_FULLSCREEN, 2);
    }

    /// Keeps the window above all others.
    pub fn set_topmost(&self, on: bool) {
        self.post(WM_TOPMOST, on as usize);
    }

    /// Closes the window; its thread then ends.
    pub fn close(&self) {
        self.post(WM_END, 0);
    }

    fn update(&self, f: impl FnOnce(&mut WinState)) {
        if let Some(st) = WINDOWS.lock().unwrap().get_mut(&self.hwnd) {
            f(st);
        }
        self.post(WM_PLACE, 0);
    }

    /// Where the video goes inside the app's main window, in its client pixels; None
    /// hides it (no slot on screen).
    pub fn place(&self, rect: Option<(i32, i32, i32, i32)>) {
        self.place_z(rect, false);
    }

    /// As `place`; `under`: below the other videos (each video is placed by its own process,
    /// in no set order: on top of them by order of placing, the theater's big one sometimes
    /// came last and covered its small ones).
    pub fn place_z(&self, rect: Option<(i32, i32, i32, i32)>, under: bool) {
        self.update(|st| {
            st.slot = rect.map(|(x, y, w, h)| RECT { left: x, top: y, right: x + w, bottom: y + h });
            st.under = under;
        });
    }

    /// Takes the video out into a window of its own, or puts it back into the app.
    pub fn set_popped(&self, popped: bool) {
        self.update(|st| st.popped = popped);
    }

    /// Hides embedded video while the app shows something over it (a dialog): the
    /// UI cannot draw above a child window.
    pub fn set_hidden(&self, hidden: bool) {
        self.update(|st| st.hidden = hidden);
    }

    /// Whether the window still exists.
    /// Places the video where it already is (tests: the UI's `place` calls).
    pub fn place_again(&self) {
        self.update(|_| ());
    }

    /// Keys the window does not take itself (a file playing: Space, Left, Right).
    pub fn set_key_handler(&self, handler: Option<KeyHandler>) {
        if let Some(st) = WINDOWS.lock().unwrap().get_mut(&self.hwnd) {
            st.keys = handler;
        }
    }

    pub fn set_audio_handler(&self, handler: AudioHandler) {
        if let Some(st) = WINDOWS.lock().unwrap().get_mut(&self.hwnd) {
            st.audio = Some(handler);
        }
    }

    pub fn alive(&self) -> bool {
        WINDOWS.lock().unwrap().contains_key(&self.hwnd)
    }

    pub fn set_title(&self, title: &str) {
        let wide: Vec<u16> = title.encode_utf16().chain(Some(0)).collect();
        unsafe {
            let _ = SetWindowTextW(HWND(self.hwnd as *mut c_void), windows::core::PCWSTR(wide.as_ptr()));
        }
    }

    pub fn state(&self) -> WindowState {
        WINDOWS
            .lock()
            .unwrap()
            .get(&self.hwnd)
            .map(|w| WindowState {
                fullscreen: w.fullscreen.is_some(),
                topmost: w.topmost,
                overlay: w.overlay,
                badge: w.badge,
                embedded: w.parent != 0 && !w.popped,
            })
            .unwrap_or_default()
    }

    /// Shows or hides the diagnostic overlay (F3 in the window does the same). One state for
    /// all video windows: every open window follows, and the next one opens with it.
    pub fn set_overlay(&self, on: bool) {
        set_overlay_all(on);
    }

    /// Shows or hides the badge (F3 in the window does the same); like the overlay, one
    /// state for all video windows.
    pub fn set_badge(&self, on: bool) {
        set_badge_all(on);
    }

    /// The badge's line ("1080p60 · 12.4 Mbit/s · AV1", parts joined by `badge_separator`)
    /// and the dot: true green, false amber. Empty text: no badge (no video yet).
    pub fn set_badge_info(&self, text: &str, ok: bool) {
        if let Some(st) = WINDOWS.lock().unwrap().get_mut(&self.hwnd) {
            if st.badge_text != text {
                st.badge_text = text.to_string();
            }
            st.badge_ok = ok;
        }
    }

    /// A notice over the video, under the badge (amber dot), whether the badge is on or not:
    /// it no longer takes a line over the video in the app, which made the layout jump
    /// (2026-12-04). Empty: none.
    pub fn set_notice(&self, text: &str) {
        // The video loop draws it, with the next frame or, with none coming, over the last one.
        if let Some(st) = WINDOWS.lock().unwrap().get_mut(&self.hwnd) {
            if st.notice != text {
                // Logged when it comes and goes, not at each new number.
                if st.notice.is_empty() != text.is_empty() {
                    eprintln!("video: notice {}", if text.is_empty() { "off".to_string() } else { format!("on: {text}") });
                }
                st.notice = text.to_string();
            }
        }
    }

    /// The room's newest messages over the video, oldest first (the stream-first layout); empty:
    /// none. Drawn with the next frame or, with none coming, over the last one.
    pub fn set_chat(&self, lines: &[(String, String)]) {
        if let Some(st) = WINDOWS.lock().unwrap().get_mut(&self.hwnd) {
            if st.chat != lines {
                st.chat = lines.to_vec();
            }
        }
    }

    /// A line shown in the middle of the window until the first frame ("Connecting...");
    /// empty clears it.
    pub fn set_status(&self, text: &str) {
        let changed = match WINDOWS.lock().unwrap().get_mut(&self.hwnd) {
            Some(st) if st.status != text => {
                st.status = text.to_string();
                true
            }
            _ => false,
        };
        if changed {
            unsafe {
                let _ = windows::Win32::Graphics::Gdi::InvalidateRect(Some(HWND(self.hwnd as *mut c_void)), None, true);
            }
        }
    }

    /// The overlay's text; drawn while the overlay is on.
    pub fn set_overlay_text(&self, text: &str) {
        if let Some(st) = WINDOWS.lock().unwrap().get_mut(&self.hwnd) {
            if st.overlay_text != text {
                st.overlay_text = text.to_string();
                st.overlay_version += 1;
            }
        }
    }
}

#[derive(Clone, Copy, Debug, Default, serde::Serialize)]
pub struct WindowState {
    pub fullscreen: bool,
    pub topmost: bool,
    pub overlay: bool,
    /// The small badge (quality, fps, bitrate, codec) in the top right corner.
    pub badge: bool,
    /// Shown inside the app's main window (not popped out).
    pub embedded: bool,
}

/// Per-window state, by HWND: an app may show several streams at once.
struct WinState {
    /// A frame was shown: the loader stops.
    video: bool,
    closed: Arc<AtomicBool>,
    stats: Arc<RenderStats>,
    /// Where the pointer was at the last mouse move counted (`count_move`).
    last_move: Option<isize>,
    /// Placement and style before fullscreen, while fullscreen.
    fullscreen: Option<(WINDOWPLACEMENT, i32)>,
    topmost: bool,
    overlay: bool,
    overlay_text: String,
    overlay_version: u64,
    badge: bool,
    /// The badge's line and whether all is well (the dot's colour); empty: not drawn.
    badge_text: String,
    badge_ok: bool,
    /// See `Window::set_notice`.
    notice: String,
    /// See `Window::set_chat`.
    chat: Vec<(String, String)>,
    /// Shown before the first frame; see `Window::set_status`.
    status: String,
    /// The app's main window when the video lives inside it, else 0 (own window).
    parent: isize,
    /// Its place in the parent's client area; None: not on screen.
    slot: Option<RECT>,
    /// Below the other videos (`Window::place_z`).
    under: bool,
    /// Out in a window of its own, by the user's choice.
    popped: bool,
    /// Hidden for a dialog.
    hidden: bool,
    /// Fullscreen was entered from inside the main window: go back there on exit.
    fs_from_embedded: bool,
    /// Sets and reads the stream's sound for the controls drawn over the video.
    audio: Option<AudioHandler>,
    /// Keys for what plays in the window (a file: pause, seek), else none.
    keys: Option<KeyHandler>,
    /// The controls show until then (the mouse moved near the bottom).
    controls_until: Option<std::time::Instant>,
    /// The control under the mouse.
    over: crate::controls::Lit,
    /// The volume bar is being dragged.
    dragging: bool,
    /// Fullscreen only: the wheel over the picture zooms in (to 4x) and out.
    zoom: crate::scaler::Zoom,
    /// The zoomed picture is being dragged: where the button went down (client pixels) and
    /// the zoom then.
    pan: Option<((i32, i32), crate::scaler::Zoom)>,
}

/// Sets mute and/or volume (0..1) when given and returns both as they now are.
pub type AudioHandler = Arc<dyn Fn(Option<bool>, Option<f32>) -> (bool, f32) + Send + Sync>;
/// Gets a key (its virtual-key code); true when it took it.
pub type KeyHandler = Arc<dyn Fn(usize) -> bool + Send + Sync>;

/// How long the controls stay after the mouse stops.
const CONTROLS_FOR: std::time::Duration = std::time::Duration::from_millis(2500);

unsafe fn hide_controls(hwnd: HWND) {
    if let Some(st) = WINDOWS.lock().unwrap().get_mut(&(hwnd.0 as isize)) {
        st.controls_until = None;
    }
}

/// The controls' look while they show.
fn controls_of(hwnd: HWND) -> Option<crate::controls::Look> {
    let (audio, fullscreen, over) = {
        let map = WINDOWS.lock().unwrap();
        let st = map.get(&(hwnd.0 as isize))?;
        if !st.dragging && st.controls_until.is_none_or(|t| t < std::time::Instant::now()) {
            return None;
        }
        (st.audio.clone()?, st.fullscreen.is_some(), st.over)
    };
    let (muted, volume) = audio(None, None);
    Some(crate::controls::Look { muted, volume, fullscreen, over })
}

/// The client size and DPI scale of a window.
unsafe fn client_and_scale(hwnd: HWND) -> ((u32, u32), f32) {
    let mut rc = RECT::default();
    let _ = GetClientRect(hwnd, &mut rc);
    (((rc.right - rc.left).max(0) as u32, (rc.bottom - rc.top).max(0) as u32), GetDpiForWindow(hwnd).max(96) as f32 / 96.0)
}

/// STREAMER_DEBUG_CONTROLS_ANYWHERE: the controls come up at any move over any video, inside
/// the app too (as before 2026-12; the spoiled variant).
fn controls_anywhere() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("STREAMER_DEBUG_CONTROLS_ANYWHERE").is_some())
}

/// Sets the hand cursor when the pointer is on a control (mute, volume bar, fullscreen) of
/// a window that has them. True when it did.
unsafe fn controls_cursor(hwnd: HWND) -> bool {
    use crate::controls::Hit;
    if controls_of(hwnd).is_none() {
        return false;
    }
    let mut p = windows::Win32::Foundation::POINT::default();
    if windows::Win32::UI::WindowsAndMessaging::GetCursorPos(&mut p).is_err() || !windows::Win32::Graphics::Gdi::ScreenToClient(hwnd, &mut p).as_bool() {
        return false;
    }
    let (size, scale) = client_and_scale(hwnd);
    match crate::controls::hit(size, scale, p.x, p.y) {
        Hit::Mute | Hit::Bar(_) | Hit::Fullscreen => {
            if let Ok(c) = LoadCursorW(None, IDC_HAND) {
                SetCursor(Some(c));
            }
            true
        }
        _ => false,
    }
}

/// The diagnostic overlay is one state for all video windows (`set_overlay_all`).
static OVERLAY: AtomicBool = AtomicBool::new(false);

/// Turns the overlay on or off in every video window, and for the ones opened later.
fn set_overlay_all(on: bool) {
    let mut all = WINDOWS.lock().unwrap();
    OVERLAY.store(on, Ordering::Relaxed);
    for st in all.values_mut() {
        st.overlay = on;
    }
}

/// The badge, one state for all video windows, on by default.
static BADGE: AtomicBool = AtomicBool::new(true);

fn set_badge_all(on: bool) {
    let mut all = WINDOWS.lock().unwrap();
    BADGE.store(on, Ordering::Relaxed);
    for st in all.values_mut() {
        st.badge = on;
    }
}

/// What joins the badge's parts.
pub fn badge_separator() -> &'static str {
    crate::badge::SEP
}

/// A fullscreen switch: the next size is taken at once, not after the 120 ms that wait out a
/// border being dragged (a switch took 156 ms median, 120 of them waiting).
static FIT_NOW: AtomicBool = AtomicBool::new(false);

/// Mouse input for the controls. True when it was theirs.
unsafe fn controls_mouse(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> bool {
    use crate::controls::Hit;
    use windows::Win32::UI::Input::KeyboardAndMouse::{ReleaseCapture, SetCapture};
    let (x, y) = ((l.0 & 0xFFFF) as i16 as i32, ((l.0 >> 16) & 0xFFFF) as i16 as i32);
    let (size, scale) = client_and_scale(hwnd);
    let (audio, showing, dragging) = {
        let mut map = WINDOWS.lock().unwrap();
        let Some(st) = map.get_mut(&(hwnd.0 as isize)) else { return false };
        let showing = st.controls_until.is_some_and(|t| t > std::time::Instant::now());
        // The wheel does not bring the panel up: it only zooms (fullscreen), and a notch near
        // the bottom set the volume once the panel showed (second review 2026-11-22).
        // Inside the app the stream's bar has the same buttons: none over the picture. Out of
        // it (fullscreen, a window of its own) they come up near the bottom, not at any move,
        // and go as the mouse leaves for the picture.
        let inside = st.fullscreen.is_none() && st.parent != 0 && !st.popped;
        let here = controls_anywhere() || (!inside && crate::controls::near(size, scale, y));
        if (msg == WM_MOUSEMOVE && here) || (msg == WM_MOUSEWHEEL && st.fullscreen.is_none() && wheel_volume()) {
            st.controls_until = Some(std::time::Instant::now() + CONTROLS_FOR);
        } else if msg == WM_MOUSEMOVE {
            st.controls_until = None;
        }
        if msg == WM_MOUSEMOVE {
            st.over = match crate::controls::hit(size, scale, x, y) {
                Hit::Mute => crate::controls::Lit::Mute,
                Hit::Fullscreen => crate::controls::Lit::Fullscreen,
                _ => crate::controls::Lit::None,
            };
        }
        // Taken before the button-up clears it: cleared first, the button-up never saw a drag
        // and never let the mouse go, so every click anywhere kept coming here (the app and
        // other windows could not be clicked after moving the volume bar).
        let was = st.dragging;
        if msg == WM_LBUTTONUP {
            st.dragging = false;
        }
        let dragging = was;
        (st.audio.clone(), showing, dragging)
    };
    // Fullscreen, the wheel over the picture zooms (to the point under the cursor). It sets the
    // volume nowhere: it did outside fullscreen and over the panel, and turned the sound by
    // accident (user's request 2026-11-28). The wheel's point comes in screen pixels.
    // STREAMER_DEBUG_NO_ZOOM: no zoom; STREAMER_DEBUG_WHEEL_VOLUME: the volume where it was
    // (the old way, the spoiled variant).
    if msg == WM_MOUSEWHEEL {
        if std::env::var_os("STREAMER_DEBUG_NO_ZOOM").is_none() {
            let mut p = windows::Win32::Foundation::POINT { x, y };
            let _ = windows::Win32::Graphics::Gdi::ScreenToClient(hwnd, &mut p);
            let over_panel = showing && crate::controls::hit(size, scale, p.x, p.y) != crate::controls::Hit::Outside;
            let mut map = WINDOWS.lock().unwrap();
            if let Some(st) = map.get_mut(&(hwnd.0 as isize)) {
                // Only with the cursor over the picture (the wheel can come to the focused window
                // from a cursor on another monitor).
                let inside = p.x >= 0 && p.y >= 0 && (p.x as u32) < size.0 && (p.y as u32) < size.1;
                if st.fullscreen.is_some() && !over_panel && inside {
                    let notches = ((w.0 >> 16) & 0xFFFF) as i16 as f32 / 120.0;
                    st.zoom = st.zoom.wheel(notches, (p.x as f32 / size.0 as f32, p.y as f32 / size.1 as f32));
                    // Mid-drag, the drag goes on from here at the new zoom.
                    if st.pan.is_some() {
                        st.pan = Some(((p.x, p.y), st.zoom));
                    }
                    zoom_log(st.zoom);
                    return true;
                }
            }
        }
        // Taken here, not passed on to the main window behind.
        if !wheel_volume() {
            return true;
        }
    }
    let Some(audio) = audio else { return false };
    match msg {
        WM_MOUSEWHEEL => {
            let notches = ((w.0 >> 16) & 0xFFFF) as i16 as f32 / 120.0;
            let (_, v) = audio(None, None);
            audio(Some(false), Some(v + notches * 0.05));
            true
        }
        WM_MOUSEMOVE if dragging => {
            audio(Some(false), Some(crate::controls::bar_level(size, scale, x)));
            true
        }
        WM_LBUTTONUP if dragging => {
            let _ = ReleaseCapture();
            true
        }
        WM_LBUTTONDOWN | WM_LBUTTONDBLCLK if showing => match crate::controls::hit(size, scale, x, y) {
            Hit::Mute => {
                let (m, _) = audio(None, None);
                audio(Some(!m), None);
                true
            }
            Hit::Bar(level) => {
                audio(Some(false), Some(level));
                if let Some(st) = WINDOWS.lock().unwrap().get_mut(&(hwnd.0 as isize)) {
                    st.dragging = true;
                }
                SetCapture(hwnd);
                true
            }
            Hit::Fullscreen => {
                fullscreen(hwnd, 2);
                true
            }
            Hit::Panel => true,
            Hit::Outside => false,
        },
        _ => false,
    }
}

/// Passes a key to the window's key handler (outside the window list's lock).
fn file_key(hwnd: HWND, key: usize) -> bool {
    let h = WINDOWS.lock().unwrap().get(&(hwnd.0 as isize)).and_then(|st| st.keys.clone());
    h.is_some_and(|h| h(key))
}

/// The zoom to draw with: fullscreen and zoomed in, else None.
fn zoom_of(hwnd: HWND) -> Option<crate::scaler::Zoom> {
    let map = WINDOWS.lock().unwrap();
    let st = map.get(&(hwnd.0 as isize))?;
    (st.fullscreen.is_some() && st.zoom.active()).then_some(st.zoom)
}

/// STREAMER_DEBUG_WHEEL_VOLUME: the wheel sets the volume outside fullscreen and over the panel
/// (the old way, the spoiled variant for the wheel gate).
fn wheel_volume() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("STREAMER_DEBUG_WHEEL_VOLUME").is_some())
}

fn zoom_timing() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("STREAMER_DEBUG_ZOOM_TIMING").is_some())
}

/// STREAMER_DEBUG_ZOOM_TIMING also logs each new zoom (the gates check where it went).
fn zoom_log(z: crate::scaler::Zoom) {
    if zoom_timing() {
        eprintln!("zoom: {:.3}x at {:.4},{:.4}", z.z, z.l, z.t);
    }
}

/// The button down over the zoomed picture: a drag begins (the mouse is held by the window
/// until the button comes up). Without moving it is still a click: the focus and a double
/// click do what they did. STREAMER_DEBUG_NO_PAN: no drag (the spoiled variant).
unsafe fn pan_down(hwnd: HWND, l: LPARAM) {
    if std::env::var_os("STREAMER_DEBUG_NO_PAN").is_some() {
        return;
    }
    let (x, y) = ((l.0 & 0xFFFF) as i16 as i32, ((l.0 >> 16) & 0xFFFF) as i16 as i32);
    let started = {
        let mut map = WINDOWS.lock().unwrap();
        match map.get_mut(&(hwnd.0 as isize)) {
            Some(st) if st.fullscreen.is_some() && st.zoom.active() => {
                st.pan = Some(((x, y), st.zoom));
                true
            }
            _ => false,
        }
    };
    if started {
        windows::Win32::UI::Input::KeyboardAndMouse::SetCapture(hwnd);
    }
}

/// A move or the button up during a drag of the zoomed picture. True when it was one.
unsafe fn pan_mouse(hwnd: HWND, msg: u32, l: LPARAM) -> bool {
    let (x, y) = ((l.0 & 0xFFFF) as i16 as i32, ((l.0 >> 16) & 0xFFFF) as i16 as i32);
    let size = client_size(hwnd);
    let (release, moved) = {
        let mut map = WINDOWS.lock().unwrap();
        let Some(st) = map.get_mut(&(hwnd.0 as isize)) else { return false };
        let Some(((x0, y0), from)) = st.pan else { return false };
        // Out of fullscreen meanwhile (Esc with the button held): the drag is over.
        if msg == WM_LBUTTONUP || st.fullscreen.is_none() || size.0 == 0 || size.1 == 0 {
            st.pan = None;
            (true, None)
        } else {
            st.zoom = crate::scaler::Zoom::dragged(from, ((x - x0) as f32 / size.0 as f32, (y - y0) as f32 / size.1 as f32));
            (false, Some(st.zoom))
        }
    };
    if let Some(z) = moved {
        zoom_log(z);
    }
    if release {
        // Sends WM_CAPTURECHANGED: never under the state lock.
        let _ = windows::Win32::UI::Input::KeyboardAndMouse::ReleaseCapture();
    }
    true
}

/// The four-way arrow over the zoomed picture: it can be dragged. True when it set it.
unsafe fn pan_cursor(hwnd: HWND) -> bool {
    if zoom_of(hwnd).is_none() || std::env::var_os("STREAMER_DEBUG_NO_PAN").is_some() {
        return false;
    }
    if let Ok(c) = LoadCursorW(None, IDC_SIZEALL) {
        SetCursor(Some(c));
    }
    true
}

/// The badge's line and dot while the badge is on and there is something to show.
fn badge_of(hwnd: HWND) -> Option<(String, bool)> {
    let map = WINDOWS.lock().unwrap();
    let st = map.get(&(hwnd.0 as isize))?;
    (st.badge && !st.badge_text.is_empty()).then(|| (st.badge_text.clone(), st.badge_ok))
}

/// The notice and its row: under the badge while the badge shows, else in its place.
fn notice_of(hwnd: HWND) -> Option<(String, u32)> {
    let map = WINDOWS.lock().unwrap();
    let st = map.get(&(hwnd.0 as isize))?;
    (!st.notice.is_empty()).then(|| (st.notice.clone(), (st.badge && !st.badge_text.is_empty()) as u32))
}

/// The chat lines over the video (`Window::set_chat`).
fn chat_of(hwnd: HWND) -> Vec<(String, String)> {
    WINDOWS.lock().unwrap().get(&(hwnd.0 as isize)).map(|st| st.chat.clone()).unwrap_or_default()
}

/// The overlay text and its version while the overlay is on.
fn overlay_of(hwnd: HWND) -> Option<(u64, String)> {
    let map = WINDOWS.lock().unwrap();
    let st = map.get(&(hwnd.0 as isize))?;
    (st.overlay && !st.overlay_text.is_empty()).then(|| (st.overlay_version, st.overlay_text.clone()))
}

/// The app's main window: new video windows are created inside it. 0: each video gets a
/// window of its own (the command-line viewer).
static DEFAULT_PARENT: std::sync::atomic::AtomicIsize = std::sync::atomic::AtomicIsize::new(0);

pub fn set_default_parent(hwnd: isize) {
    DEFAULT_PARENT.store(hwnd, Ordering::SeqCst);
}

pub fn default_parent() -> isize {
    DEFAULT_PARENT.load(Ordering::SeqCst)
}

/// Counts a mouse move over the picture (`RenderStats::moves`) when the pointer is somewhere
/// else than at the last one: Windows also sends WM_MOUSEMOVE to the window under a pointer
/// that stood still when windows are shown, hidden or moved (the theater's other streams
/// going away would bring them back). Never handles it (false).
fn count_move(hwnd: HWND, at: isize) -> bool {
    if let Some(st) = WINDOWS.lock().unwrap().get_mut(&(hwnd.0 as isize)) {
        // STREAMER_DEBUG_COUNT_EVERY_MOVE: each one counted (the spoiled variant).
        if st.last_move != Some(at) || std::env::var_os("STREAMER_DEBUG_COUNT_EVERY_MOVE").is_some() {
            st.last_move = Some(at);
            st.stats.moves.fetch_add(1, Ordering::Relaxed);
        }
    }
    false
}

/// Puts the window where WinState says: a child of the app's main window at its slot,
/// or a window of its own. Never holds the state lock while calling into Win32, since
/// those calls can send messages back to this window.
unsafe fn apply_place(hwnd: HWND) {
    let (parent, slot, popped, hidden, fs, under) = {
        let map = WINDOWS.lock().unwrap();
        let Some(st) = map.get(&(hwnd.0 as isize)) else { return };
        (st.parent, st.slot, st.popped, st.hidden, st.fullscreen.is_some(), st.under)
    };
    if parent == 0 || fs {
        return;
    }
    let parent_hwnd = HWND(parent as *mut c_void);
    // Really a child of the main window: GetParent also gives the owner of a popup (the fullscreen
    // video is owned by the main window), which then stayed a popup at the slot's client
    // coordinates taken as screen ones.
    let is_child = GetWindowLongW(hwnd, GWL_STYLE) & WS_CHILD.0 as i32 != 0 && GetAncestor(hwnd, GA_PARENT) == parent_hwnd;
    if !popped {
        if !is_child {
            // Hidden first, as a top-level window still: a window of its own (popped out) had a
            // taskbar button, which a style changed under it left behind. Shown again below, as a
            // child.
            let _ = ShowWindow(hwnd, SW_HIDE);
            // No owner left over from fullscreen (then the style turns it into a child).
            SetWindowLongPtrW(hwnd, GWLP_HWNDPARENT, 0);
            SetWindowLongW(hwnd, GWL_STYLE, (WS_CHILD | WS_CLIPSIBLINGS).0 as i32);
            SetWindowLongW(hwnd, GWL_EXSTYLE, WS_EX_NOPARENTNOTIFY.0 as i32);
            let _ = SetParent(hwnd, Some(parent_hwnd));
        }
        match slot {
            Some(r) if !hidden && r.right > r.left && r.bottom > r.top => {
                let _ = SetWindowPos(
                    hwnd,
                    Some(if under { HWND_BOTTOM } else { HWND_TOP }),
                    r.left,
                    r.top,
                    r.right - r.left,
                    r.bottom - r.top,
                    SWP_FRAMECHANGED | SWP_NOACTIVATE | SWP_SHOWWINDOW,
                );
            }
            _ => {
                let _ = ShowWindow(hwnd, SW_HIDE);
            }
        }
    } else if is_child || GetWindowLongW(hwnd, GWL_STYLE) & WS_POPUP.0 as i32 != 0 {
        // Out into its own window, near the main window, 1280x720 of picture (also when
        // it was popped out while fullscreen from inside the app). A window of its own, in
        // Alt-Tab and the taskbar: no owner (fullscreen from inside the app gave it one).
        let _ = SetParent(hwnd, None);
        SetWindowLongPtrW(hwnd, GWLP_HWNDPARENT, 0);
        SetWindowLongW(hwnd, GWL_STYLE, (WS_OVERLAPPEDWINDOW | WS_VISIBLE).0 as i32);
        let mut pr = RECT::default();
        let _ = GetWindowRect(parent_hwnd, &mut pr);
        let scale = windows::Win32::UI::HiDpi::GetDpiForWindow(parent_hwnd).max(96) as i32;
        let mut r = RECT { left: 0, top: 0, right: 1280 * scale / 96, bottom: 720 * scale / 96 };
        let _ = AdjustWindowRect(&mut r, WS_OVERLAPPEDWINDOW, false);
        let _ = SetWindowPos(
            hwnd,
            Some(HWND_TOP),
            pr.left + 48,
            pr.top + 48,
            r.right - r.left,
            r.bottom - r.top,
            SWP_FRAMECHANGED | SWP_SHOWWINDOW,
        );
        let _ = SetForegroundWindow(hwnd);
    }
}

static WINDOWS: std::sync::LazyLock<Mutex<HashMap<isize, WinState>>> = std::sync::LazyLock::new(Default::default);

/// Virtual-key codes, without the keyboard feature of the windows crate.
const KEY_ESCAPE: usize = 0x1B;
const KEY_F11: usize = 0x7A;
const KEY_F3: usize = 0x72;

/// Black, with a turning loader until the first frame and the status line under it while
/// there is one. Once frames come, the swapchain covers the window. (Black alone looked
/// broken while a stream started.)
/// The window's client size in pixels.
unsafe fn client_size(hwnd: HWND) -> (u32, u32) {
    let mut rc = RECT::default();
    let _ = GetClientRect(hwnd, &mut rc);
    ((rc.right - rc.left).max(0) as u32, (rc.bottom - rc.top).max(0) as u32)
}

/// `src` (a frame, `from` pixels) into `back` (`size` pixels): a plain copy when the sizes
/// match, else the video part drawn where a frame of `size` has it (`crate::scaler`).
unsafe fn blit(pdevice: &ID3D11Device, pcontext: &ID3D11DeviceContext, scaler: &mut Option<crate::scaler::Scaler>, back: &ID3D11Texture2D, size: (u32, u32), src: &ID3D11Texture2D, from: (u32, u32), aspect: Option<f32>) {
    if from == size {
        pcontext.CopyResource(back, src);
        return;
    }
    if scaler.is_none() {
        *scaler = crate::scaler::Scaler::new(pdevice).map_err(|e| eprintln!("scaler: {e}")).ok();
    }
    if let Some(s) = scaler.as_mut() {
        let aspect = aspect.unwrap_or(from.0 as f32 / from.1.max(1) as f32);
        if let Err(e) = s.draw(back, size, src, from, aspect) {
            eprintln!("scaler: {e}");
        }
    }
}

/// Tests only: STREAMER_DEBUG_SHOT=<folder> saves what is about to be shown, every 2 s, as
/// shot-<n>.bmp there (a window drawn by a swapchain cannot be pictured from outside).
unsafe fn debug_shot(device: &ID3D11Device, context: &ID3D11DeviceContext, back: &ID3D11Texture2D) {
    static NEXT: Mutex<Option<(std::time::Instant, u32)>> = Mutex::new(None);
    static DIR: std::sync::OnceLock<Option<std::ffi::OsString>> = std::sync::OnceLock::new();
    let Some(dir) = DIR.get_or_init(|| std::env::var_os("STREAMER_DEBUG_SHOT")).clone() else { return };
    let n = {
        let mut g = NEXT.lock().unwrap();
        match *g {
            Some((t, _)) if t.elapsed() < std::time::Duration::from_secs(2) => return,
            Some((_, n)) => {
                *g = Some((std::time::Instant::now(), n + 1));
                n + 1
            }
            None => {
                *g = Some((std::time::Instant::now(), 0));
                0
            }
        }
    };
    let mut d = D3D11_TEXTURE2D_DESC::default();
    back.GetDesc(&mut d);
    d.Usage = D3D11_USAGE_STAGING;
    d.BindFlags = 0;
    d.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
    d.MiscFlags = 0;
    let mut t = None;
    if device.CreateTexture2D(&d, None, Some(&mut t)).is_err() {
        return;
    }
    let Some(t) = t else { return };
    context.CopyResource(&t, back);
    let mut m = D3D11_MAPPED_SUBRESOURCE::default();
    if context.Map(&t, 0, D3D11_MAP_READ, 0, Some(&mut m)).is_err() {
        return;
    }
    let (w, h) = (d.Width as usize, d.Height as usize);
    let mut bmp = Vec::with_capacity(54 + w * h * 4);
    let size = (54 + w * h * 4) as u32;
    bmp.extend_from_slice(b"BM");
    bmp.extend_from_slice(&size.to_le_bytes());
    bmp.extend_from_slice(&[0; 4]);
    bmp.extend_from_slice(&54u32.to_le_bytes());
    bmp.extend_from_slice(&40u32.to_le_bytes());
    bmp.extend_from_slice(&(w as i32).to_le_bytes());
    // Negative height: rows top to bottom.
    bmp.extend_from_slice(&(-(h as i32)).to_le_bytes());
    bmp.extend_from_slice(&1u16.to_le_bytes());
    bmp.extend_from_slice(&32u16.to_le_bytes());
    bmp.extend_from_slice(&[0; 24]);
    for row in 0..h {
        let p = (m.pData as *const u8).add(row * m.RowPitch as usize);
        bmp.extend_from_slice(std::slice::from_raw_parts(p, w * 4));
    }
    context.Unmap(&t, 0);
    let _ = std::fs::write(std::path::Path::new(&dir).join(format!("shot-{n}.bmp")), bmp);
}

/// Notices pictures that stop reaching the screen while frames keep coming (reported 2026-11-22:
/// a windowed video froze for half a second now and then, or went black until fullscreen) and
/// says in the log why: the swapchain's queue never freed, Present failing or "occluded", the
/// window hidden or empty. Once per stall, when it ends or after 2 s.
#[derive(Default)]
struct Stall {
    last_shown: Option<std::time::Instant>,
    queue_full: u32,
    still_drawing: u32,
    other: Option<(windows::core::HRESULT, u32)>,
    told: bool,
}

const STALL: std::time::Duration = std::time::Duration::from_millis(400);

impl Stall {
    fn queue_full(&mut self, hwnd: HWND, size: (u32, u32)) {
        if self.last_shown.is_none() {
            self.last_shown = Some(std::time::Instant::now());
        }
        self.queue_full += 1;
        self.check(hwnd, size, false);
    }

    fn presented(&mut self, hwnd: HWND, hr: windows::core::HRESULT, size: (u32, u32)) {
        // The watch starts here: no picture yet counts from the first frame on.
        if self.last_shown.is_none() {
            self.last_shown = Some(std::time::Instant::now());
        }
        if hr == DXGI_ERROR_WAS_STILL_DRAWING {
            self.still_drawing += 1;
            self.check(hwnd, size, false);
        } else if hr.is_ok() && hr.0 == 0 {
            self.check(hwnd, size, true);
            *self = Stall { last_shown: Some(std::time::Instant::now()), ..Default::default() };
        } else {
            // DXGI_STATUS_OCCLUDED and the like (success codes that show nothing), or errors.
            let n = self.other.map(|(_, n)| n).unwrap_or(0) + 1;
            self.other = Some((hr, n));
            self.check(hwnd, size, false);
        }
    }

    fn check(&mut self, hwnd: HWND, size: (u32, u32), ended: bool) {
        let Some(t) = self.last_shown else { return };
        let gap = t.elapsed();
        if gap < STALL || (self.told && !ended) || (!ended && gap < std::time::Duration::from_secs(2)) {
            return;
        }
        self.told = true;
        let (client, visible, iconic) = unsafe { (client_size(hwnd), IsWindowVisible(hwnd).as_bool(), IsIconic(hwnd).as_bool()) };
        let (embedded, fs, hidden) = WINDOWS.lock().unwrap().get(&(hwnd.0 as isize)).map(|s| (s.parent != 0 && !s.popped, s.fullscreen.is_some(), s.hidden)).unwrap_or_default();
        eprintln!(
            "present: no picture shown for {} ms{} (frames meanwhile: queue full {}, still drawing {}, Present {}); swapchain {}x{}, window {}x{} visible {visible} minimized {iconic} embedded {embedded} fullscreen {fs} hidden {hidden}",
            gap.as_millis(),
            if ended { "" } else { " so far" },
            self.queue_full,
            self.still_drawing,
            self.other.map(|(hr, n)| format!("{:#010x} x{n}", hr.0 as u32)).unwrap_or("ok".into()),
            size.0,
            size.1,
            client.0,
            client.1,
        );
    }
}

/// While zoomed, the stream's own frames, not ones fitted to the window: the view is cut from
/// the full resolution. STREAMER_DEBUG_ZOOM_OLD: fitted frames and a linear enlargement (the
/// old way, the spoiled variant for the sharpness gate).
fn zoom_old() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("STREAMER_DEBUG_ZOOM_OLD").is_some())
}

/// The zoomed view of `src` (a frame of `from` pixels holding video of `aspect`) over all of
/// `back`: high-quality cubic (linear the old way).
#[allow(clippy::too_many_arguments)]
unsafe fn draw_zoomed(pdevice: &ID3D11Device, pcontext: &ID3D11DeviceContext, scaler: &mut Option<crate::scaler::Scaler>, back: &ID3D11Texture2D, size: (u32, u32), src: &ID3D11Texture2D, from: (u32, u32), z: crate::scaler::Zoom, aspect: Option<f32>) {
    if scaler.is_none() {
        *scaler = crate::scaler::Scaler::new(pdevice).map_err(|e| eprintln!("scaler: {e}")).ok();
    }
    if let Some(s) = scaler.as_mut() {
        use windows::Win32::Graphics::Direct2D::{D2D1_INTERPOLATION_MODE_HIGH_QUALITY_CUBIC, D2D1_INTERPOLATION_MODE_LINEAR};
        // Probe: STREAMER_DEBUG_ZOOM_FILTER=<D2D1_INTERPOLATION_MODE number> another filter.
        static FILTER: std::sync::OnceLock<Option<i32>> = std::sync::OnceLock::new();
        let mode = match *FILTER.get_or_init(|| std::env::var("STREAMER_DEBUG_ZOOM_FILTER").ok().and_then(|v| v.parse().ok())) {
            Some(m) => windows::Win32::Graphics::Direct2D::D2D1_INTERPOLATION_MODE(m),
            None if zoom_old() => D2D1_INTERPOLATION_MODE_LINEAR,
            None => D2D1_INTERPOLATION_MODE_HIGH_QUALITY_CUBIC,
        };
        let aspect = aspect.unwrap_or(from.0 as f32 / from.1.max(1) as f32);
        let t = std::time::Instant::now();
        let gpu = if zoom_timing() { GPU_TIMER.with(|g| g.borrow_mut().get_or_insert_with(|| GpuTimer::new(pdevice)).begin(pcontext)) } else { false };
        if let Err(e) = s.draw_zoom(back, size, src, from, aspect, z, mode) {
            eprintln!("scaler: {e}");
        }
        // STREAMER_DEBUG_ZOOM_TIMING: each 120 zoomed frames, the median and longest time this
        // takes on the CPU (the D2D wrappers made per frame, the draw call), and on the GPU
        // (timestamps around it, every few frames).
        if zoom_timing() {
            if gpu {
                GPU_TIMER.with(|g| g.borrow_mut().as_mut().map(|g| g.end(pcontext)));
            }
            static ACC: Mutex<Vec<u64>> = Mutex::new(Vec::new());
            let mut a = ACC.lock().unwrap();
            a.push(t.elapsed().as_micros() as u64);
            if a.len() >= 120 {
                a.sort_unstable();
                let mut g = GPU_TIMER.with(|g| g.borrow_mut().as_mut().map(|g| std::mem::take(&mut g.done)).unwrap_or_default());
                g.sort_unstable();
                let gs = if g.is_empty() { "none".to_string() } else { format!("median {} us, max {} us over {}", g[g.len() / 2], g[g.len() - 1], g.len()) };
                eprintln!("zoom timing: {}x{} from {}x{}, cpu median {} us, max {} us over {}; gpu {gs}", size.0, size.1, from.0, from.1, a[a.len() / 2], a[a.len() - 1], a.len());
                a.clear();
            }
        }
    }
}

thread_local! {
    static GPU_TIMER: std::cell::RefCell<Option<GpuTimer>> = const { std::cell::RefCell::new(None) };
}

/// Tests only (STREAMER_DEBUG_ZOOM_TIMING): the GPU time of the zoom's draw, from timestamp
/// queries, read back frames later without waiting.
struct GpuTimer {
    queries: Option<(ID3D11Query, ID3D11Query, ID3D11Query)>,
    pending: bool,
    done: Vec<u64>,
}

impl GpuTimer {
    unsafe fn new(device: &ID3D11Device) -> Self {
        let make = |q| {
            let mut out = None;
            device.CreateQuery(&D3D11_QUERY_DESC { Query: q, MiscFlags: 0 }, Some(&mut out)).ok().and(out)
        };
        let queries = match (make(D3D11_QUERY_TIMESTAMP_DISJOINT), make(D3D11_QUERY_TIMESTAMP), make(D3D11_QUERY_TIMESTAMP)) {
            (Some(d), Some(a), Some(b)) => Some((d, a, b)),
            _ => None,
        };
        Self { queries, pending: false, done: Vec::new() }
    }

    /// The query's data when ready (S_OK), without flushing.
    unsafe fn data<T: Default>(context: &ID3D11DeviceContext, q: &ID3D11Query) -> Option<T> {
        let mut v = T::default();
        let hr = (Interface::vtable(context).GetData)(Interface::as_raw(context), q.as_raw(), &mut v as *mut T as *mut c_void, std::mem::size_of::<T>() as u32, D3D11_ASYNC_GETDATA_DONOTFLUSH.0 as u32);
        (hr.0 == 0).then_some(v)
    }

    /// Reads the last measure if ready; true when a new one begins now.
    unsafe fn begin(&mut self, context: &ID3D11DeviceContext) -> bool {
        let Some((d, a, b)) = &self.queries else { return false };
        if self.pending {
            let Some(dj) = Self::data::<D3D11_QUERY_DATA_TIMESTAMP_DISJOINT>(context, d) else { return false };
            if let (Some(t0), Some(t1)) = (Self::data::<u64>(context, a), Self::data::<u64>(context, b)) {
                if !dj.Disjoint.as_bool() && dj.Frequency > 0 && t1 >= t0 {
                    self.done.push((t1 - t0) * 1_000_000 / dj.Frequency);
                }
            }
            self.pending = false;
        }
        context.Begin(d);
        context.End(a);
        true
    }

    unsafe fn end(&mut self, context: &ID3D11DeviceContext) {
        let Some((d, _, b)) = &self.queries else { return };
        context.End(b);
        context.End(d);
        self.pending = true;
    }
}

/// The decoded video's aspect (width / height), from the fitting element's input.
fn video_aspect(fit: &Option<gst::Element>) -> Option<f32> {
    use gst::prelude::{ElementExt, PadExt};
    // `fit` is the capsfilter after the converter; the converter's input is the decoded video.
    let convert = fit.as_ref()?.static_pad("sink")?.peer()?.parent_element()?;
    let caps = convert.static_pad("sink")?.current_caps()?;
    let s = caps.structure(0)?;
    let (w, h) = (s.get::<i32>("width").ok()?, s.get::<i32>("height").ok()?);
    (w > 0 && h > 0).then(|| w as f32 / h as f32)
}

/// The decoded video's size, from the fitting element's input (see `video_aspect`).
fn video_size(fit: &gst::Element) -> Option<(u32, u32)> {
    use gst::prelude::{ElementExt, PadExt};
    let convert = fit.static_pad("sink")?.peer()?.parent_element()?;
    let caps = convert.static_pad("sink")?.current_caps()?;
    let s = caps.structure(0)?;
    let (w, h) = (s.get::<i32>("width").ok()?, s.get::<i32>("height").ok()?);
    (w > 0 && h > 0).then_some((w as u32, h as u32))
}

/// A flip-model swapchain for the window, `size` pixels, and its frame-latency handle.
unsafe fn make_swapchain(factory: &IDXGIFactory6, device: &ID3D11Device, hwnd: HWND, size: (u32, u32), flags: u32) -> (IDXGISwapChain1, windows::Win32::Foundation::HANDLE) {
    let desc = DXGI_SWAP_CHAIN_DESC1 {
        Width: size.0,
        Height: size.1,
        Format: DXGI_FORMAT_B8G8R8A8_UNORM,
        Stereo: false.into(),
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
        // Several buffers, so DWM holding one never blocks Present (as in Moonlight).
        BufferCount: 3,
        // Frames already match the window; stretch only covers the moment between a resize
        // and the next frame of the new size.
        Scaling: DXGI_SCALING_STRETCH,
        SwapEffect: DXGI_SWAP_EFFECT_FLIP_DISCARD,
        AlphaMode: DXGI_ALPHA_MODE_IGNORE,
        Flags: flags,
    };
    let sc = factory.CreateSwapChainForHwnd(device, hwnd, &desc, None, None).unwrap();
    // A frame queue slot is free when this handle is signalled; checking it with a zero
    // timeout lets us skip a frame instead of blocking inside Present.
    let mut waitable = windows::Win32::Foundation::HANDLE::default();
    if let Ok(sc2) = sc.cast::<IDXGISwapChain2>() {
        let _ = sc2.SetMaximumFrameLatency(2);
        waitable = sc2.GetFrameLatencyWaitableObject();
    }
    (sc, waitable)
}

unsafe fn paint_status(hwnd: HWND) {
    use windows::Win32::Graphics::Gdi::*;
    let mut ps = PAINTSTRUCT::default();
    let dc = BeginPaint(hwnd, &mut ps);
    let mut rc = RECT::default();
    let _ = GetClientRect(hwnd, &mut rc);
    FillRect(dc, &rc, HBRUSH(GetStockObject(BLACK_BRUSH).0));
    let (status, video) = WINDOWS.lock().unwrap().get(&(hwnd.0 as isize)).map(|s| (s.status.clone(), s.video)).unwrap_or_default();
    let scale = windows::Win32::UI::HiDpi::GetDpiForWindow(hwnd).max(96) as i32;
    // The loader and the status are drawn into the swapchain (`crate::loader`): painted here
    // they never showed inside the main window, which DirectComposition composes.
    let loader = false;
    let ring = 0;
    let _ = video;
    if !status.is_empty() {
        let font = CreateFontW(-(18 * scale / 96), 0, 0, 0, 400, 0, 0, 0, DEFAULT_CHARSET, OUT_DEFAULT_PRECIS, CLIP_DEFAULT_PRECIS, CLEARTYPE_QUALITY, 0, w!("Segoe UI"));
        let old = SelectObject(dc, font.into());
        SetTextColor(dc, windows::Win32::Foundation::COLORREF(0x00DCDCDC));
        SetBkMode(dc, TRANSPARENT);
        let mut wide: Vec<u16> = status.encode_utf16().collect();
        // Measure the wrapped text, then centre it vertically.
        let pad = 24 * scale / 96;
        let mut box_ = RECT { left: rc.left + pad, top: 0, right: rc.right - pad, bottom: 0 };
        DrawTextW(dc, &mut wide, &mut box_, DT_CALCRECT | DT_WORDBREAK | DT_CENTER);
        let h = box_.bottom - box_.top;
        let below = if loader { ring + 12 * scale / 96 } else { 0 };
        let mut place = RECT { left: rc.left + pad, top: (rc.bottom - h) / 2 + below, right: rc.right - pad, bottom: (rc.bottom + h) / 2 + below };
        DrawTextW(dc, &mut wide, &mut place, DT_WORDBREAK | DT_CENTER);
        SelectObject(dc, old);
        let _ = DeleteObject(font.into());
    }
    let _ = EndPaint(hwnd, &ps);
}

/// The fullscreen switch before the fix: holds the state lock across the Win32 calls.
/// STREAMER_DEBUG_FS_OLD selects it; the spoiled variant for the fullscreen gate.
unsafe fn fullscreen_old(hwnd: HWND, mode: usize) {
    let mut map = WINDOWS.lock().unwrap();
    let Some(st) = map.get_mut(&(hwnd.0 as isize)) else { return };
    let on = match mode {
        0 => false,
        1 => true,
        _ => st.fullscreen.is_none(),
    };
    if on == st.fullscreen.is_some() {
        return;
    }
    if on {
        let embedded = st.parent != 0 && !st.popped;
        st.fs_from_embedded = embedded;
        if embedded {
            let _ = SetParent(hwnd, None);
            SetWindowLongW(hwnd, GWL_STYLE, (WS_OVERLAPPEDWINDOW | WS_VISIBLE).0 as i32);
        }
        let mut place = WINDOWPLACEMENT { length: std::mem::size_of::<WINDOWPLACEMENT>() as u32, ..Default::default() };
        let _ = GetWindowPlacement(hwnd, &mut place);
        let style = GetWindowLongW(hwnd, GWL_STYLE);
        let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        let _ = GetMonitorInfoW(MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST), &mut mi);
        let r = mi.rcMonitor;
        SetWindowLongW(hwnd, GWL_STYLE, (style & !(WS_OVERLAPPEDWINDOW.0 as i32)) | WS_POPUP.0 as i32);
        let _ = SetWindowPos(hwnd, Some(HWND_TOP), r.left, r.top, r.right - r.left, r.bottom - r.top, SWP_FRAMECHANGED | SWP_NOOWNERZORDER | SWP_SHOWWINDOW);
        let _ = SetForegroundWindow(hwnd);
        let _ = windows::Win32::UI::Input::KeyboardAndMouse::SetFocus(Some(hwnd));
        st.fullscreen = Some((place, style));
        st.zoom = Default::default();
        st.pan = None;
    } else if st.fs_from_embedded {
        st.fullscreen = None;
        st.zoom = Default::default();
        st.pan = None;
        st.fs_from_embedded = false;
        drop(map);
        apply_place(hwnd);
    } else if let Some((place, style)) = st.fullscreen.take() {
        SetWindowLongW(hwnd, GWL_STYLE, style);
        let _ = SetWindowPlacement(hwnd, &place);
        let _ = SetWindowPos(hwnd, None, 0, 0, 0, 0, SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOOWNERZORDER);
    }
}
/// Fullscreen on (1), off (0) or toggled (2). Like `apply_place`, never holds the state lock
/// while calling into Win32: taking an embedded video out of the main window sends messages
/// to the main window's thread, and that thread takes the lock for every `place` call. Held
/// across those calls, the lock froze both the app and the video (found going in and out
/// of fullscreen several times while watching).
unsafe fn fullscreen(hwnd: HWND, mode: usize) {
    FIT_NOW.store(true, Ordering::SeqCst);
    if std::env::var_os("STREAMER_DEBUG_FS_OLD").is_some() {
        return fullscreen_old(hwnd, mode);
    }
    let (on, embedded, parent) = {
        let map = WINDOWS.lock().unwrap();
        let Some(st) = map.get(&(hwnd.0 as isize)) else { return };
        let on = match mode {
            0 => false,
            1 => true,
            _ => st.fullscreen.is_none(),
        };
        if on == st.fullscreen.is_some() {
            return;
        }
        (on, st.parent != 0 && !st.popped, st.parent)
    };
    if on {
        // Marked first, so a `place` arriving meanwhile leaves the window alone.
        let mark = |f: &mut WinState| {
            f.fullscreen = Some((WINDOWPLACEMENT::default(), 0));
            f.zoom = Default::default();
            f.fs_from_embedded = embedded;
        };
        if let Some(st) = WINDOWS.lock().unwrap().get_mut(&(hwnd.0 as isize)) {
            mark(st);
        }
        // The monitor it is on now, before leaving the main window: taken out, its position
        // relative to the main window turns into one on the primary monitor, and the video
        // went fullscreen there instead of where the app was (any other monitor).
        let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        let _ = GetMonitorInfoW(MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST), &mut mi);
        // From inside the main window: become a window of its own first, borderless at once.
        // (Through a framed window on the way, its title bar and frame showed for a moment.)
        if embedded {
            // Hidden while it turns into a window of its own and gets its owner: shown unowned
            // for a moment, Windows gave it a taskbar button that the owner set after did not
            // take away (the user saw a second window named after the streamer, 2026-12-08). It
            // shows below, owned.
            let _ = ShowWindow(hwnd, SW_HIDE);
            let visible = WINDOW_STYLE(0);
            let style = WS_POPUP | visible;
            SetWindowLongW(hwnd, GWL_STYLE, style.0 as i32);
            let _ = SetParent(hwnd, None);
            // Still part of the app, not a window of its own: owned by the main window, it
            // stays out of Alt-Tab and the taskbar, and comes back with the app (it showed as
            // a second window there; Windows left it without an owner, a test here got one).
            // STREAMER_DEBUG_FS_UNOWNED: no owner, as seen then (the spoiled variant).
            let owner = if std::env::var_os("STREAMER_DEBUG_FS_UNOWNED").is_some() { 0 } else { parent };
            SetWindowLongPtrW(hwnd, GWLP_HWNDPARENT, owner);
        }
        let mut place = WINDOWPLACEMENT { length: std::mem::size_of::<WINDOWPLACEMENT>() as u32, ..Default::default() };
        let _ = GetWindowPlacement(hwnd, &mut place);
        let style = GetWindowLongW(hwnd, GWL_STYLE);
        let mut r = mi.rcMonitor;
        // Tests only: STREAMER_DEBUG_FS_SIZE=<w>x<h> "fullscreen" of that size at the monitor's
        // corner (a smaller monitor than the test machine's: the zoom gate's frames larger
        // than the screen).
        if let Some((w, h)) = std::env::var("STREAMER_DEBUG_FS_SIZE").ok().and_then(|v| v.split_once('x').and_then(|(w, h)| Some((w.parse::<i32>().ok()?, h.parse::<i32>().ok()?)))) {
            r.right = r.left + w;
            r.bottom = r.top + h;
        }
        SetWindowLongW(hwnd, GWL_STYLE, (style & !(WS_OVERLAPPEDWINDOW.0 as i32)) | WS_POPUP.0 as i32);
        let _ = SetWindowPos(hwnd, Some(HWND_TOP), r.left, r.top, r.right - r.left, r.bottom - r.top, SWP_FRAMECHANGED | SWP_NOOWNERZORDER | SWP_SHOWWINDOW);
        let _ = SetForegroundWindow(hwnd);
        let _ = windows::Win32::UI::Input::KeyboardAndMouse::SetFocus(Some(hwnd));
        if let Some(st) = WINDOWS.lock().unwrap().get_mut(&(hwnd.0 as isize)) {
            st.fullscreen = Some((place, style));
            st.zoom = Default::default();
        st.pan = None;
        }
    } else {
        let (from_embedded, saved) = {
            let mut map = WINDOWS.lock().unwrap();
            let Some(st) = map.get_mut(&(hwnd.0 as isize)) else { return };
            let from = std::mem::take(&mut st.fs_from_embedded);
            (from, st.fullscreen.take())
        };
        if from_embedded {
            // Back into its place in the main window (or a window of its own if it was
            // popped out meanwhile).
            apply_place(hwnd);
        } else if let Some((place, style)) = saved {
            SetWindowLongW(hwnd, GWL_STYLE, style);
            let _ = SetWindowPlacement(hwnd, &place);
            let _ = SetWindowPos(hwnd, None, 0, 0, 0, 0, SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOOWNERZORDER);
            // Put back into the app meanwhile: go there now.
            apply_place(hwnd);
        }
    }
    hide_controls(hwnd);
}

#[derive(Default)]
pub struct RenderStats {
    pub presented: AtomicU64,
    /// Frames dropped because the swapchain had no free slot, or the GPU was still drawing.
    pub skipped: AtomicU64,
    /// Of `skipped`: Present said the GPU was still drawing (busy with something else).
    pub still_drawing: AtomicU64,
    /// Frames taken from the decoder (the rest were replaced by newer ones before this loop
    /// came for them: the loop was late).
    pub pulled: AtomicU64,
    pub max_present_us: AtomicU64,
    /// Longest hold of the lock shared with the decoder.
    pub max_lock_us: AtomicU64,
    /// Turns of the loop: stands still while it hangs (the app's watchdog reads it).
    pub loops: AtomicU64,
    /// Frames shown since the last report: (pts, `platform::qpc_ns` when Present returned),
    /// for the delay from capture to the screen. At most `SHOWN_KEPT`.
    pub shown: Mutex<Vec<(u64, u64)>>,
    /// Clicks on the picture inside the app's window (the app highlights that stream).
    pub clicks: AtomicU64,
    /// Mouse moves over the picture, and presses of T (theater mode, the app's key) in it.
    pub moves: AtomicU64,
    pub theater_keys: AtomicU64,
    /// Presses of L (the app's offer of a longer delay, said over the video) in it.
    pub offer_keys: AtomicU64,
}

pub const SHOWN_KEPT: usize = 240;

struct Send_<T>(T);
unsafe impl<T> Send for Send_<T> {}

/// Messages handled by the window thread, and its half-second timer: they go on inside the
/// modal loop of a move or resize by the user (or the system menu), where the presentation
/// loop's own count stands still. The video process's watchdog reads both
/// (review 2026-11-22: holding a popped-out window's title bar for 5 s got it ended).
static TICKS: AtomicU64 = AtomicU64::new(0);
const TICK_TIMER: usize = 0x5EED;

/// Signs of life of the video windows' thread: loop turns and messages handled.
pub fn ticks() -> u64 {
    // STREAMER_DEBUG_NO_TICK_TIMER: neither the timer nor the messages count (the old way).
    if std::env::var_os("STREAMER_DEBUG_NO_TICK_TIMER").is_some() {
        return 0;
    }
    TICKS.load(Ordering::Relaxed)
}

/// What the video windows' thread is at, and the window message it handled last: which call a
/// thread that stands still is in (`Standing`).
static STEP: Mutex<&str> = Mutex::new("its start");
static LAST_MSG: AtomicU32 = AtomicU32::new(0);

fn at(step: &'static str) {
    *STEP.lock().unwrap() = step;
}

/// Says when the video windows' thread stands still for a while, at what, and for how long in
/// all: a log then tells a slow call from a hung one (2026-12-27: ended by the watchdog on a
/// loaded machine in its first seconds, twice, and nothing said why).
pub struct Standing {
    start: std::time::Instant,
    turns: u64,
    moved: std::time::Instant,
    said: Option<String>,
}

/// More than the 500 ms between two signs of life while a window is dragged.
const STANDS_STILL: std::time::Duration = std::time::Duration::from_millis(800);

impl Standing {
    pub fn new(now: std::time::Instant) -> Self {
        Standing { start: now, turns: 0, moved: now, said: None }
    }

    /// `turns`: the thread's signs of life so far. What to log, if anything.
    pub fn check(&mut self, turns: u64, step: impl FnOnce() -> String, now: std::time::Instant) -> Option<String> {
        if turns != self.turns {
            let stood = now - self.moved;
            self.turns = turns;
            self.moved = now;
            return self.said.take().map(|at| format!("present: the window goes on after {:.1} s at {at}", stood.as_secs_f64()));
        }
        if self.said.is_none() && now - self.moved >= STANDS_STILL {
            let at = step();
            let line = format!("present: the window stands still at {at}, {:.1} s after the start", (self.moved - self.start).as_secs_f64());
            self.said = Some(at);
            return Some(line);
        }
        None
    }
}

/// The step the thread is at, for `Standing`.
pub fn step() -> String {
    let step = *STEP.lock().unwrap();
    match step {
        MESSAGES => format!("{step} (0x{:04x})", LAST_MSG.load(Ordering::Relaxed)),
        _ => step.to_string(),
    }
}
const MESSAGES: &str = "a window message";
const LOADER_SWAPCHAIN: &str = "the loader's swapchain";
const SWAPCHAIN_SIZE: &str = "the swapchain's size";

const SHARED_TEXTURE: &str = "making the shared texture";

/// Drawing with the presentation device and showing it.
const DRAWING: [&str; 6] = ["making the loader", "drawing the loader", "showing the loader", "drawing the last frame again", "drawing a frame", "showing a frame"];

/// Whether the thread waits for the graphics driver now: for memory (a swapchain, a texture), on
/// a loaded machine up to 2.9 s, or in drawing and showing a frame, there over 2.2 s, in three
/// windows at once too; and then it went on (2026-12-27).
pub fn in_driver() -> bool {
    let step = *STEP.lock().unwrap();
    matches!(step, LOADER_SWAPCHAIN | SWAPCHAIN_SIZE | SHARED_TEXTURE) || DRAWING.contains(&step)
}

/// Tests only: sleeps for `ms`, once.
fn slow_once(ms: &mut Option<u64>) {
    if let Some(ms) = ms.take() {
        std::thread::sleep(std::time::Duration::from_millis(ms));
    }
}

/// Such a call is over, a sign of life of its own: the rest of the turn does not count as one
/// stand with it, under the shorter limit.
fn out_of_driver(step: &'static str) {
    TICKS.fetch_add(1, Ordering::Relaxed);
    at(step);
}

extern "system" fn wndproc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    TICKS.fetch_add(1, Ordering::Relaxed);
    LAST_MSG.store(msg, Ordering::Relaxed);
    unsafe {
        match msg {
            WM_TIMER if w.0 == TICK_TIMER => LRESULT(0),
            WM_CLOSE => {
                // The user closed a popped-out video: it goes back into the app.
                let back = {
                    let mut map = WINDOWS.lock().unwrap();
                    match map.get_mut(&(hwnd.0 as isize)) {
                        Some(st) if st.parent != 0 => {
                            st.popped = false;
                            st.fullscreen = None;
                            st.zoom = Default::default();
        st.pan = None;
                            st.fs_from_embedded = false;
                            true
                        }
                        _ => false,
                    }
                };
                if back {
                    apply_place(hwnd);
                    return LRESULT(0);
                }
                wndproc(hwnd, WM_END, w, l)
            }
            WM_END => {
                let map = WINDOWS.lock().unwrap();
                if let Some(st) = map.get(&(hwnd.0 as isize)) {
                    st.closed.store(true, Ordering::SeqCst);
                }
                drop(map);
                let _ = DestroyWindow(hwnd);
                LRESULT(0)
            }
            WM_DESTROY => {
                WINDOWS.lock().unwrap().remove(&(hwnd.0 as isize));
                PostQuitMessage(0);
                LRESULT(0)
            }
            WM_SHOW => {
                if IsIconic(hwnd).as_bool() {
                    let _ = ShowWindow(hwnd, SW_RESTORE);
                }
                let _ = SetForegroundWindow(hwnd);
                LRESULT(0)
            }
            WM_FULLSCREEN => {
                fullscreen(hwnd, w.0);
                LRESULT(0)
            }
            WM_PLACE => {
                apply_place(hwnd);
                LRESULT(0)
            }
            // The mouse taken away mid-drag (Alt+Tab, another capture): the drag is over.
            WM_CAPTURECHANGED => {
                if let Some(st) = WINDOWS.lock().unwrap().get_mut(&(hwnd.0 as isize)) {
                    st.dragging = false;
                    st.pan = None;
                }
                LRESULT(0)
            }
            // The hand over the panel's buttons and volume bar, as over the app's own buttons;
            // over the zoomed picture, the arrows of a drag.
            WM_SETCURSOR if (l.0 & 0xFFFF) as u32 == HTCLIENT && (controls_cursor(hwnd) || pan_cursor(hwnd)) => LRESULT(1),
            // Counted for the app (its theater shows the other streams on a move), then as before.
            WM_MOUSEMOVE if count_move(hwnd, l.0) => LRESULT(0),
            WM_MOUSEMOVE | WM_MOUSEWHEEL | WM_LBUTTONUP if controls_mouse(hwnd, msg, w, l) => LRESULT(0),
            WM_MOUSEMOVE | WM_LBUTTONUP if pan_mouse(hwnd, msg, l) => LRESULT(0),
            WM_MOUSEMOVE | WM_LBUTTONUP => DefWindowProcW(hwnd, msg, w, l),
            WM_LBUTTONDOWN | WM_LBUTTONDBLCLK if controls_mouse(hwnd, msg, w, l) => LRESULT(0),
            WM_LBUTTONDOWN => {
                // Inside the main window, a click gives the video the keys (F11, Esc, F3).
                // Only inside the app's window (as T): a popped-out one highlighted in theater left
                // its big place black.
                if let Some(st) = WINDOWS.lock().unwrap().get(&(hwnd.0 as isize)).filter(|st| st.parent != 0 && !st.popped && st.fullscreen.is_none()) {
                    st.stats.clicks.fetch_add(1, Ordering::Relaxed);
                }
                let _ = windows::Win32::UI::Input::KeyboardAndMouse::SetFocus(Some(hwnd));
                // Zoomed in: the picture can be dragged.
                pan_down(hwnd, l);
                LRESULT(0)
            }
            WM_TOPMOST => {
                let on = w.0 != 0;
                if let Some(st) = WINDOWS.lock().unwrap().get_mut(&(hwnd.0 as isize)) {
                    st.topmost = on;
                }
                let after = if on { HWND_TOPMOST } else { HWND_NOTOPMOST };
                let _ = SetWindowPos(hwnd, Some(after), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE);
                LRESULT(0)
            }
            WM_KEYDOWN if w.0 == KEY_F11 => {
                fullscreen(hwnd, 2);
                LRESULT(0)
            }
            WM_KEYDOWN if w.0 == KEY_F3 => {
                // F3 the badge, Shift+F3 the detailed stats.
                let shift = windows::Win32::UI::Input::KeyboardAndMouse::GetKeyState(0x10) < 0;
                let map = WINDOWS.lock().unwrap();
                let (badge, overlay) = map.get(&(hwnd.0 as isize)).map(|st| (st.badge, st.overlay)).unwrap_or_default();
                drop(map);
                if shift {
                    set_overlay_all(!overlay);
                } else {
                    set_badge_all(!badge);
                }
                LRESULT(0)
            }
            // L: the app's offer of a longer delay (said over the video, fullscreen too) taken.
            WM_KEYDOWN if w.0 == 0x4C => {
                if (l.0 >> 30) & 1 == 0 {
                    if let Some(st) = WINDOWS.lock().unwrap().get(&(hwnd.0 as isize)) {
                        st.stats.offer_keys.fetch_add(1, Ordering::Relaxed);
                    }
                }
                LRESULT(0)
            }
            // T: the app's theater mode (it reads the count).
            // Not a key held down (its repeats), and only inside the app's window: popped out or
            // full screen, the app's theater would show a stream that is not in it.
            WM_KEYDOWN if w.0 == 0x54 => {
                // STREAMER_DEBUG_T_REPEATS: repeats counted too (the spoiled variant).
                let repeat = (l.0 >> 30) & 1 != 0 && std::env::var_os("STREAMER_DEBUG_T_REPEATS").is_none();
                if let Some(st) = WINDOWS.lock().unwrap().get(&(hwnd.0 as isize)).filter(|st| !repeat && st.parent != 0 && !st.popped && !st.hidden && st.fullscreen.is_none()) {
                    st.stats.theater_keys.fetch_add(1, Ordering::Relaxed);
                }
                LRESULT(0)
            }
            // A file playing: Space pauses and plays, Left and Right go 5 s back and on (in
            // fullscreen too, where the app's own player bar is hidden).
            WM_KEYDOWN if matches!(w.0, 0x20 | 0x25 | 0x27) && file_key(hwnd, w.0) => LRESULT(0),
            WM_KEYDOWN if w.0 == KEY_ESCAPE => {
                fullscreen(hwnd, 0);
                LRESULT(0)
            }
            WM_PAINT => {
                paint_status(hwnd);
                LRESULT(0)
            }

            WM_LBUTTONDBLCLK => {
                fullscreen(hwnd, 2);
                LRESULT(0)
            }
            _ => DefWindowProcW(hwnd, msg, w, l),
        }
    }
}

pub fn start() -> Renderer {
    let closed = Arc::new(AtomicBool::new(false));
    let (ready_tx, ready_rx) = mpsc::channel();
    let (frames_tx, frames_rx) = mpsc::channel::<(gst_app::AppSink, gst::Element)>();
    let stats = Arc::new(RenderStats::default());
    let (s, c) = (stats.clone(), closed.clone());
    std::thread::Builder::new()
        .name("present".into())
        .spawn(move || unsafe { run(ready_tx, frames_rx, s, c) })
        .unwrap();
    let Send_((context, hwnd)) = ready_rx.recv().expect("present thread failed to start");
    Renderer { context, frames: frames_tx, closed, stats, window: Window { hwnd } }
}

/// The adapter that drives a display, so presenting needs no cross-adapter copy.
unsafe fn display_adapter(factory: &IDXGIFactory6) -> IDXGIAdapter1 {
    let mut i = 0;
    while let Ok(adapter) = factory.EnumAdapters1(i) {
        if adapter.EnumOutputs(0).is_ok() {
            return adapter;
        }
        i += 1;
    }
    panic!("no adapter with a display output");
}

/// One BGRA texture seen from both devices, handed over with a keyed mutex:
/// key 0 = the decoder side may write, key 1 = the presentation side may read.
struct Shared {
    dec: ID3D11Texture2D,
    km_dec: IDXGIKeyedMutex,
    present: ID3D11Texture2D,
    km_present: IDXGIKeyedMutex,
}

impl Shared {
    unsafe fn new(dec_device: &ID3D11Device, present_device: &ID3D11Device, size: (u32, u32)) -> Self {
        let desc = D3D11_TEXTURE2D_DESC {
            Width: size.0,
            Height: size.1,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32,
            CPUAccessFlags: 0,
            MiscFlags: D3D11_RESOURCE_MISC_SHARED_KEYEDMUTEX.0 as u32,
        };
        let mut dec = None;
        dec_device.CreateTexture2D(&desc, None, Some(&mut dec)).unwrap();
        let dec: ID3D11Texture2D = dec.unwrap();
        let handle = dec.cast::<IDXGIResource>().unwrap().GetSharedHandle().unwrap();
        let mut present: Option<ID3D11Texture2D> = None;
        present_device.OpenSharedResource(handle, &mut present).unwrap();
        let present = present.unwrap();
        Shared {
            km_dec: dec.cast().unwrap(),
            km_present: present.cast().unwrap(),
            dec,
            present,
        }
    }
}

/// Probe only: STREAMER_DEBUG_HW_CRASH_AFTER=N raises a real integer divide by zero (the
/// exception the NVIDIA driver raised on 2026-11-22) on this thread at the N-th frame shown.
fn debug_crash(shown: u64) {
    // Only the first STREAMER_DEBUG_HW_CRASH_RUNS (default 1) video processes of a watch
    // (STREAMER_VIDEO_RUN counts them from 0), so a restart can be seen to work.
    static AT: std::sync::OnceLock<Option<u64>> = std::sync::OnceLock::new();
    let num = |k: &str| std::env::var(k).ok().and_then(|v| v.parse::<u64>().ok());
    let at = *AT.get_or_init(|| num("STREAMER_DEBUG_HW_CRASH_AFTER").filter(|_| num("STREAMER_VIDEO_RUN").unwrap_or(0) < num("STREAMER_DEBUG_HW_CRASH_RUNS").unwrap_or(1)));
    if at == Some(shown) {
        #[link(name = "kernel32")]
        extern "system" {
            fn SetErrorMode(mode: u32) -> u32;
        }
        // No "stopped working" box (SEM_NOGPFAULTERRORBOX): the probe runs unattended.
        // SAFETY: deliberately faults; the process dies with EXCEPTION_INT_DIVIDE_BY_ZERO.
        unsafe { SetErrorMode(0x0002) };
        unsafe { std::arch::asm!("xor edx, edx", "xor ecx, ecx", "div ecx", out("eax") _, out("ecx") _, out("edx") _) };
    }
}

fn frame_size(sample: &gst::SampleRef) -> Option<(u32, u32)> {
    let s = sample.caps()?.structure(0)?;
    Some((s.get::<i32>("width").ok()? as u32, s.get::<i32>("height").ok()? as u32))
}

unsafe fn run(
    ready: mpsc::Sender<Send_<(gst::Context, isize)>>,
    frames: mpsc::Receiver<(gst_app::AppSink, gst::Element)>,
    stats: Arc<RenderStats>,
    closed: Arc<AtomicBool>,
) {
    let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    let factory: IDXGIFactory6 = CreateDXGIFactory2(DXGI_CREATE_FACTORY_FLAGS(0)).unwrap();
    let adapter = display_adapter(&factory);
    let (mut device, mut context) = (None, None);
    D3D11CreateDevice(
        &adapter,
        D3D_DRIVER_TYPE_UNKNOWN,
        Default::default(),
        D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_VIDEO_SUPPORT,
        None,
        D3D11_SDK_VERSION,
        Some(&mut device),
        None,
        Some(&mut context),
    )
    .unwrap();
    let device: ID3D11Device = device.unwrap();
    let context: ID3D11DeviceContext = context.unwrap();
    let gst_device = gst_d3d11_device_new_wrapped(device.as_raw());
    assert!(!gst_device.is_null(), "gst_d3d11_device_new_wrapped failed");
    let gst_context: gst::Context = gst::glib::translate::from_glib_full(gst_d3d11_context_new(gst_device));

    // A second device only for presentation. DWM throttles partly covered windows and
    // Present then blocks for whole refreshes while holding its device's lock; on a shared
    // device that stalled the decoder (stage 3: 30 fps, latency growing to tens of seconds).
    // Frames cross over through a shared texture guarded by a keyed mutex.
    let (mut pdevice, mut pcontext) = (None, None);
    D3D11CreateDevice(
        &adapter,
        D3D_DRIVER_TYPE_UNKNOWN,
        Default::default(),
        D3D11_CREATE_DEVICE_BGRA_SUPPORT,
        None,
        D3D11_SDK_VERSION,
        Some(&mut pdevice),
        None,
        Some(&mut pcontext),
    )
    .unwrap();
    let pdevice: ID3D11Device = pdevice.unwrap();
    let pcontext: ID3D11DeviceContext = pcontext.unwrap();

    let mut allow = windows::core::BOOL(0);
    let tearing = factory
        .CheckFeatureSupport(
            DXGI_FEATURE_PRESENT_ALLOW_TEARING,
            &mut allow as *mut _ as *mut c_void,
            std::mem::size_of_val(&allow) as u32,
        )
        .is_ok()
        && allow.as_bool();

    let instance = GetModuleHandleW(None).unwrap();
    RegisterClassW(&WNDCLASSW {
        lpfnWndProc: Some(wndproc),
        hInstance: instance.into(),
        lpszClassName: w!("streamer_viewer"),
        // Double click toggles fullscreen.
        style: CS_DBLCLKS,
        hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
        // The app's icon (resource 1 of backseat.exe, which runs the video process too) for a
        // popped-out window's title bar, the taskbar and Alt-Tab; none in the test programs.
        hIcon: LoadIconW(Some(instance.into()), windows::core::PCWSTR(1 as *const u16)).unwrap_or_default(),
        // Black until the first frame; the default was white, which looked like a fault.
        hbrBackground: windows::Win32::Graphics::Gdi::HBRUSH(windows::Win32::Graphics::Gdi::GetStockObject(windows::Win32::Graphics::Gdi::BLACK_BRUSH).0),
        ..Default::default()
    });
    // Inside the app's main window when it has one (hidden until the UI gives it a
    // place); else a window of its own.
    let parent = default_parent();
    let hwnd = if parent != 0 {
        // NOPARENTNOTIFY: creating and closing a child otherwise sends WM_PARENTNOTIFY to
        // the main window and waits for its thread; when that thread waits for us (a
        // command run on it), the app freezes.
        CreateWindowExW(
            WS_EX_NOPARENTNOTIFY,
            w!("streamer_viewer"),
            w!("Stream"),
            WS_CHILD | WS_CLIPSIBLINGS,
            0,
            0,
            16,
            9,
            Some(HWND(parent as *mut c_void)),
            None,
            Some(instance.into()),
            None,
        )
        .unwrap()
    } else {
        CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("streamer_viewer"),
            w!("Stream"),
            WS_OVERLAPPEDWINDOW | WS_VISIBLE,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            1280,
            720,
            None,
            None,
            Some(instance.into()),
            None,
        )
        .unwrap()
    };
    // A message every 500 ms even inside a modal move/resize loop (see `TICKS`).
    // STREAMER_DEBUG_NO_TICK_TIMER: none (the spoiled variant).
    if std::env::var_os("STREAMER_DEBUG_NO_TICK_TIMER").is_none() {
        SetTimer(Some(hwnd), TICK_TIMER, 500, None);
    }
    // STREAMER_OVERLAY=1: windows open with the overlay on (diagnosis and tests).
    let overlay_on = std::env::var_os("STREAMER_OVERLAY").is_some() || OVERLAY.load(Ordering::Relaxed);
    WINDOWS.lock().unwrap().insert(
        hwnd.0 as isize,
        WinState {
            closed,
            stats: stats.clone(),
            last_move: None,
            fullscreen: None,
            topmost: false,
            overlay: overlay_on,
            overlay_text: String::new(),
            overlay_version: 0,
            badge: BADGE.load(Ordering::Relaxed),
            badge_text: String::new(),
            badge_ok: true,
            notice: String::new(),
            chat: Vec::new(),
            status: String::new(),
            video: false,
            parent,
            slot: None,
            under: false,
            popped: false,
            hidden: false,
            fs_from_embedded: false,
            audio: None,
            keys: None,
            controls_until: None,
            over: Default::default(),
            dragging: false,
            zoom: Default::default(),
            pan: None,
        },
    );

    // Context calls from this thread and from GStreamer are then serialized by D3D11 itself,
    // so Present can run without holding GStreamer's device lock.
    if let Ok(mt) = context.cast::<ID3D11Multithread>() {
        let _ = mt.SetMultithreadProtected(true);
    }

    ready.send(Send_((gst_context, hwnd.0 as isize))).unwrap();

    // Debug knobs for the isolation gate: a slow Present outside the lock must not reach the
    // decoder; the same delay inside the lock is the spoiled variant that must.
    let slow_ms: u64 = std::env::var("STREAMER_DEBUG_SLOW_PRESENT_MS").ok().and_then(|v| v.parse().ok()).unwrap_or(0);
    let slow_in_lock = std::env::var_os("STREAMER_DEBUG_SLOW_IN_LOCK").is_some();

    let swap_flags = DXGI_SWAP_CHAIN_FLAG_FRAME_LATENCY_WAITABLE_OBJECT.0 as u32
        | if tearing { DXGI_SWAP_CHAIN_FLAG_ALLOW_TEARING.0 as u32 } else { 0 };
    // DO_NOT_WAIT: DWM throttles partly covered windows and Present then blocks for whole
    // refreshes while D3D11 holds the device lock the decoder needs (stage 3: 33 ms per
    // frame, decoder at 30 fps, latency growing without bound). Busy means skip instead.
    let present_flags = DXGI_PRESENT_DO_NOT_WAIT | if tearing { DXGI_PRESENT_ALLOW_TEARING } else { DXGI_PRESENT(0) };
    let mut swapchain: Option<IDXGISwapChain1> = None;
    let mut shared: Option<Shared> = None;
    let mut waitable = windows::Win32::Foundation::HANDLE::default();
    let mut size = (0u32, 0u32);
    let mut sink: Option<gst_app::AppSink> = None;
    let mut fit: Option<gst::Element> = None;
    // Frames come at the window's client size, with black borders where the aspect ratios
    // differ. Stretching the stream's own frame to the window distorted 16:9 on a 21:9
    // monitor. A new size waits until it holds for a moment, so dragging the border does not
    // renegotiate on every pixel.
    let mut applied = (0u32, 0u32);
    let mut zoomed_fit = false;
    let mut pending = ((0u32, 0u32), std::time::Instant::now());
    let mut overlay: Option<crate::overlay::Overlay> = None;
    let mut badge: Option<crate::badge::Badge> = None;
    let mut notice: Option<crate::badge::Badge> = None;
    let mut chat_over: Option<crate::chatover::ChatOver> = None;
    // The chat lines as last drawn (see `drawn_notice`).
    let mut drawn_chat: Vec<(String, String)> = Vec::new();
    let mut controls: Option<crate::controls::Controls> = None;
    let mut drawn_look: Option<crate::controls::Look> = None;
    // The notice as last drawn: one changed with no frame coming is drawn over the last frame
    // (else a notice cleared while the stream stood still stayed on its last picture).
    let mut drawn_notice: Option<(String, u32)> = None;
    // Before the first frame: the loader, redrawn every 90 ms.
    let mut first_frame = false;
    let mut loader_ui: Option<crate::loader::Loader> = None;
    let loader_started = std::time::Instant::now();
    let mut loader_at = loader_started;
    // The last frame: the controls are drawn again on it without a new frame, and a resized
    // window gets it at once, scaled (`crate::scaler`). Its size, and the shared texture's.
    let mut last: Option<ID3D11Texture2D> = None;
    let mut last_size = (0u32, 0u32);
    let mut shared_size = (0u32, 0u32);
    let mut scaler: Option<crate::scaler::Scaler> = None;
    let mut msg = MSG::default();
    let mut stall = Stall::default();
    // Tests only: STREAMER_DEBUG_VP_WINDOW_HANG_AFTER=N hangs this thread (window and drawing)
    // for good N s in, in the first video process of a watch, as a call stuck in the driver.
    let hang_at = std::env::var("STREAMER_DEBUG_VP_WINDOW_HANG_AFTER").ok().and_then(|v| v.parse::<u64>().ok()).filter(|_| std::env::var("STREAMER_VIDEO_RUN").map_or(true, |r| r == "0"));
    // Tests only: STREAMER_DEBUG_VP_SLOW_SWAPCHAIN_MS: the first new size of the swapchain takes
    // that long, in the first video process of a watch, as a driver short of time;
    // STREAMER_DEBUG_VP_SLOW_AFTER_SWAPCHAIN_MS: the rest of that turn is slow too. (Not its
    // making: nothing is reported before that.)
    let first_run = std::env::var("STREAMER_VIDEO_RUN").map_or(true, |r| r == "0");
    let ms = |k: &str| std::env::var(k).ok().and_then(|v| v.parse::<u64>().ok()).filter(|_| first_run);
    // STREAMER_DEBUG_VP_SLOW_DRAW_MS: drawing the first frame is slow.
    let (mut slow_resize, mut slow_after) = (ms("STREAMER_DEBUG_VP_SLOW_SWAPCHAIN_MS"), ms("STREAMER_DEBUG_VP_SLOW_AFTER_SWAPCHAIN_MS"));
    let mut slow_draw = ms("STREAMER_DEBUG_VP_SLOW_DRAW_MS");
    let t0 = std::time::Instant::now();
    loop {
        if hang_at.is_some_and(|n| t0.elapsed().as_secs() >= n) {
            eprintln!("present: test hang of the window thread");
            at("a test's hang");
            loop {
                std::thread::sleep(std::time::Duration::from_secs(3600));
            }
        }
        stats.loops.fetch_add(1, Ordering::Relaxed);
        at(MESSAGES);
        while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
            if msg.message == WM_QUIT {
                return;
            }
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        if let Ok((s, f)) = frames.try_recv() {
            sink = Some(s);
            fit = Some(f);
            applied = (0, 0);
        }
        at("the frames' size");
        if let Some(f) = &fit {
            let mut rc = RECT::default();
            let _ = GetClientRect(hwnd, &mut rc);
            let client = ((rc.right - rc.left).max(0) as u32, (rc.bottom - rc.top).max(0) as u32);
            // Zoomed in: the stream's own size (the view is cut from it, `draw_zoomed`), at once
            // both ways. Else the window's.
            let full = if zoom_old() || zoom_of(hwnd).is_none() { None } else { video_size(f) };
            let want = full.unwrap_or(client);
            let zoom_switch = full.is_some() != zoomed_fit;
            zoomed_fit = full.is_some();
            if want.0 > 0 && want.1 > 0 && want != applied {
                let now = FIT_NOW.swap(false, Ordering::SeqCst) || zoom_switch;
                if want != pending.0 && !now {
                    pending = (want, std::time::Instant::now());
                } else if now || applied == (0, 0) || pending.1.elapsed() > std::time::Duration::from_millis(120) {
                    pending = (want, pending.1);
                    let caps = gst::Caps::builder("video/x-raw")
                        .features(["memory:D3D11Memory"])
                        .field("format", "BGRA")
                        .field("width", want.0 as i32)
                        .field("height", want.1 as i32)
                        .field("pixel-aspect-ratio", gst::Fraction::new(1, 1))
                        .build();
                    gst::prelude::ObjectExt::set_property(f, "caps", &caps);
                    applied = want;
                }
            }
        }
        if !first_frame && (loader_at == loader_started || loader_at.elapsed() >= std::time::Duration::from_millis(90)) {
            loader_at = std::time::Instant::now();
            let mut rc = RECT::default();
            let _ = GetClientRect(hwnd, &mut rc);
            let want = (((rc.right - rc.left).max(16)) as u32, ((rc.bottom - rc.top).max(16)) as u32);
            at(LOADER_SWAPCHAIN);
            match &swapchain {
                None => {
                    let (sc, w) = make_swapchain(&factory, &pdevice, hwnd, want, swap_flags);
                    swapchain = Some(sc);
                    waitable = w;
                    size = want;
                }
                Some(sc) if size != want => {
                    // The same: the loader's context lets go of the buffers first.
                    loader_ui = None;
                    slow_once(&mut slow_resize);
                    let _ = sc.ResizeBuffers(0, want.0, want.1, DXGI_FORMAT_UNKNOWN, DXGI_SWAP_CHAIN_FLAG(swap_flags as i32));
                    size = want;
                }
                _ => {}
            }
            out_of_driver("the loader");
            if slow_resize.is_none() {
                slow_once(&mut slow_after);
            }
            let free = waitable.is_invalid() || windows::Win32::System::Threading::WaitForSingleObjectEx(waitable, 0, false) == windows::Win32::Foundation::WAIT_OBJECT_0;
            if let (Some(sc), true) = (&swapchain, free) {
                let scale = GetDpiForWindow(hwnd).max(96) as f32 / 96.0;
                if loader_ui.as_ref().is_some_and(|l| l.scale() != scale) {
                    loader_ui = None;
                }
                if loader_ui.is_none() {
                    at(DRAWING[0]);
                    loader_ui = crate::loader::Loader::new(&pdevice, scale).map_err(|e| eprintln!("loader: {e}")).ok();
                }
                at(DRAWING[1]);
                if let Some(l) = loader_ui.as_mut() {
                    let status = WINDOWS.lock().unwrap().get(&(hwnd.0 as isize)).map(|s| s.status.clone()).unwrap_or_default();
                    let step = (loader_started.elapsed().as_millis() / 90 % 8) as u32;
                    let back: ID3D11Texture2D = sc.GetBuffer(0).unwrap();
                    if l.draw(&back, size, step, &status).is_ok() {
                        drop(back);
                        at(DRAWING[2]);
                        let _ = sc.Present(0, present_flags);
                    }
                }
            }
        }
        out_of_driver("waiting for a frame");
        let Some(appsink) = &sink else {
            std::thread::sleep(std::time::Duration::from_millis(5));
            continue;
        };
        // Latest frame wins: the appsink holds one buffer and drops older ones. While the
        // controls show, a short wait: the loop also takes the mouse and redraws them.
        let active = controls_of(hwnd).is_some() || drawn_look.is_some();
        let wait = if active { 4 } else { 20 };
        let Some(sample) = appsink.try_pull_sample(gst::ClockTime::from_mseconds(wait)) else {
            at(DRAWING[3]);
            // No new frame, but the controls changed (a click, the volume, hiding): the last
            // frame again with them. Drawn only with frames, they lagged a frame or more (30
            // fps: p90 33 ms, max 59) and stood still while the stream did.
            let look = controls_of(hwnd);
            let client = client_size(hwnd);
            let resized = first_frame && client.0 > 0 && client.1 > 0 && client != size;
            let note = notice_of(hwnd);
            let chat = chat_of(hwnd);
            if (look != drawn_look) || resized || note != drawn_notice || chat != drawn_chat {
                if let (Some(sc), Some(prev)) = (&swapchain, &last) {
                    if resized {
                        at(SWAPCHAIN_SIZE);
                        if let Err(e) = sc.ResizeBuffers(0, client.0, client.1, DXGI_FORMAT_UNKNOWN, DXGI_SWAP_CHAIN_FLAG(swap_flags as i32)) {
                            eprintln!("present: resizing the swapchain to {}x{} failed: {e}", client.0, client.1);
                        }
                        size = client;
                        out_of_driver(DRAWING[3]);
                    }
                    let free = waitable.is_invalid() || windows::Win32::System::Threading::WaitForSingleObjectEx(waitable, 0, false) == windows::Win32::Foundation::WAIT_OBJECT_0;
                    if free {
                        let back: ID3D11Texture2D = sc.GetBuffer(0).unwrap();
                        match zoom_of(hwnd) {
                            Some(z) => draw_zoomed(&pdevice, &pcontext, &mut scaler, &back, size, prev, last_size, z, video_aspect(&fit)),
                            None => blit(&pdevice, &pcontext, &mut scaler, &back, size, prev, last_size, video_aspect(&fit)),
                        }
                        if let (Some((version, text)), Some(o)) = (overlay_of(hwnd), overlay.as_mut()) {
                            o.draw(&pcontext, &back, size, version, &text);
                        }
                        if let (Some((text, ok)), Some(b)) = (badge_of(hwnd), badge.as_mut()) {
                            let _ = b.draw(&back, size, &text, ok);
                        }
                        if let Some((text, row)) = &note {
                            let scale = GetDpiForWindow(hwnd).max(96) as f32 / 96.0;
                            if notice.as_ref().is_none_or(|b| b.scale() != scale) {
                                notice = crate::badge::Badge::new(&pdevice, scale).map_err(|e| eprintln!("notice: {e}")).ok();
                            }
                            if let Some(n) = notice.as_mut() {
                                let _ = n.draw_row(&back, size, text, false, *row, true);
                            }
                        }
                        if !chat.is_empty() {
                            let scale = GetDpiForWindow(hwnd).max(96) as f32 / 96.0;
                            if chat_over.as_ref().is_none_or(|c| c.scale() != scale) {
                                chat_over = crate::chatover::ChatOver::new(&pdevice, scale).map_err(|e| eprintln!("chat over: {e}")).ok();
                            }
                            if let Some(c) = chat_over.as_mut() {
                                let _ = c.draw(&back, size, &chat);
                            }
                        }
                        if let (Some(l), Some(c)) = (look, controls.as_mut()) {
                            let _ = c.draw(&back, size, l);
                        }
                        drop(back);
                        if sc.Present(0, present_flags) != DXGI_ERROR_WAS_STILL_DRAWING {
                            drawn_look = look;
                            drawn_notice = note;
                            if drawn_chat.len() != chat.len() {
                                eprintln!("video: chat over the picture, {} lines", chat.len());
                            }
                            drawn_chat = chat;
                        }
                    }
                }
            }
            continue;
        };
        let (Some(buffer), Some(frame)) = (sample.buffer(), frame_size(&sample)) else { continue };
        stats.pulled.fetch_add(1, Ordering::Relaxed);
        let shown_pts = buffer.pts().map(|p| p.nseconds());
        // The loader is done: its Direct2D context still refers to the swapchain's buffers,
        // and ResizeBuffers fails while anything does (the video stayed black).
        if !first_frame {
            loader_ui = None;
        }
        // Also when the loader's swapchain already has the frame's size: the shared texture for
        // the frames does not exist yet (the thread fell over on it, the video stayed black).
        // The swapchain takes the window's size; frames of another size (the window changed,
        // fitted frames not here yet) are scaled into it. Without fitting (or the old way),
        // the frame's size, stretched by the swapchain.
        let client = client_size(hwnd);
        let target = if first_frame && fit.is_some() && client.0 > 0 && client.1 > 0 { client } else { frame };
        if shared.is_none() || shared_size != frame {
            at("the decoder's lock for a new texture");
            gst_d3d11_device_lock(gst_device);
            at(SHARED_TEXTURE);
            shared = Some(Shared::new(&device, &pdevice, frame));
            gst_d3d11_device_unlock(gst_device);
            out_of_driver("a new texture");
            shared_size = frame;
        }
        if swapchain.is_none() || target != size {
            at(SWAPCHAIN_SIZE);
            match &swapchain {
                Some(sc) => {
                    slow_once(&mut slow_resize);
                    if let Err(e) = sc.ResizeBuffers(0, target.0, target.1, DXGI_FORMAT_UNKNOWN, DXGI_SWAP_CHAIN_FLAG(swap_flags as i32)) {
                        eprintln!("present: resizing the swapchain to {}x{} failed: {e}", target.0, target.1);
                    }
                }
                None => {
                    let (sc, w) = make_swapchain(&factory, &pdevice, hwnd, target, swap_flags);
                    swapchain = Some(sc);
                    waitable = w;
                }
            }
            size = target;
            out_of_driver("a new swapchain size");
            if slow_resize.is_none() {
                slow_once(&mut slow_after);
            }
        }
        // The first frame: a window of its own takes the video's size (once; the loader's
        // swapchain was the window's size).
        if !first_frame {
            first_frame = true;
            let mut r = RECT { left: 0, top: 0, right: frame.0 as i32, bottom: frame.1 as i32 };
            if parent == 0 && AdjustWindowRect(&mut r, WS_OVERLAPPEDWINDOW, false).is_ok() {
                let _ = SetWindowPos(hwnd, None, 0, 0, r.right - r.left, r.bottom - r.top, SWP_NOMOVE | SWP_NOZORDER);
            }
        }
        let sc = swapchain.as_ref().unwrap();
        let sh = shared.as_ref().unwrap();

        if !waitable.is_invalid()
            && windows::Win32::System::Threading::WaitForSingleObjectEx(waitable, 0, false)
                != windows::Win32::Foundation::WAIT_OBJECT_0
        {
            stats.skipped.fetch_add(1, Ordering::Relaxed);
            stall.queue_full(hwnd, size);
            continue;
        }

        let mem = buffer.peek_memory(0).as_mut_ptr();
        if gst_is_d3d11_memory(mem) == 0 {
            continue;
        }
        let mut info = std::mem::MaybeUninit::<gst::ffi::GstMapInfo>::zeroed();
        at("the frame's map");
        // The D3D11 map waits for the decoder's pending GPU work on this texture.
        if gst::ffi::gst_memory_map(mem, info.as_mut_ptr(), gst::ffi::GST_MAP_READ | GST_MAP_D3D11) == 0 {
            continue;
        }
        let raw = gst_d3d11_memory_get_resource_handle(mem as *mut c_void);
        let sub = gst_d3d11_memory_get_subresource_index(mem as *mut c_void);
        let src = ID3D11Resource::from_raw_borrowed(&raw).unwrap();
        let src_box = D3D11_BOX { left: 0, top: 0, front: 0, right: frame.0, bottom: frame.1, back: 1 };
        // On the decoder's device only the copy into the shared texture happens, under
        // GStreamer's lock (stage 1: holding it during Present grew latency without bound).
        let locked = std::time::Instant::now();
        at("the decoder's lock for a frame");
        gst_d3d11_device_lock(gst_device);
        at("copying a frame");
        let _ = sh.km_dec.AcquireSync(0, 100);
        context.CopySubresourceRegion(&sh.dec, 0, 0, 0, 0, src, sub, Some(&src_box));
        let _ = sh.km_dec.ReleaseSync(1);
        if slow_in_lock && slow_ms > 0 {
            std::thread::sleep(std::time::Duration::from_millis(slow_ms));
        }
        gst_d3d11_device_unlock(gst_device);
        stats.max_lock_us.fetch_max(locked.elapsed().as_micros() as u64, Ordering::Relaxed);
        gst::ffi::gst_memory_unmap(mem, info.as_mut_ptr());

        // Everything below runs on the presentation device and cannot stall the decoder.
        at(DRAWING[4]);
        slow_once(&mut slow_draw);
        let back: ID3D11Texture2D = sc.GetBuffer(0).unwrap();
        let _ = sh.km_present.AcquireSync(1, 100);
        let zoom = zoom_of(hwnd);
        if frame == size && zoom.is_none() {
            pcontext.CopyResource(&back, &sh.present);
        }
        // Kept: the controls are redrawn on it, a resized window gets it scaled.
        if last.is_none() || last_size != frame {
            let mut d = D3D11_TEXTURE2D_DESC::default();
            sh.present.GetDesc(&mut d);
            d.MiscFlags = 0;
            d.BindFlags = (D3D11_BIND_SHADER_RESOURCE.0 | D3D11_BIND_RENDER_TARGET.0) as u32;
            let mut t = None;
            last = pdevice.CreateTexture2D(&d, None, Some(&mut t)).ok().and(t);
            last_size = frame;
        }
        if let Some(t) = &last {
            pcontext.CopyResource(t, &sh.present);
        }
        let _ = sh.km_present.ReleaseSync(0);
        if let (Some(z), Some(t)) = (zoom, &last) {
            draw_zoomed(&pdevice, &pcontext, &mut scaler, &back, size, t, frame, z, video_aspect(&fit));
        } else if frame != size {
            if let Some(t) = &last {
                blit(&pdevice, &pcontext, &mut scaler, &back, size, t, frame, video_aspect(&fit));
            }
        }
        if let Some((version, text)) = overlay_of(hwnd) {
            let scale = GetDpiForWindow(hwnd).max(96) as f32 / 96.0;
            if overlay.as_ref().is_some_and(|o| o.scale() != scale) {
                overlay = None;
            }
            if overlay.is_none() {
                overlay = crate::overlay::Overlay::new(&pdevice, scale).map_err(|e| eprintln!("overlay: {e}")).ok();
            }
            if let Some(o) = overlay.as_mut() {
                o.draw(&pcontext, &back, size, version, &text);
            }
        }
        if let Some((text, ok)) = badge_of(hwnd) {
            let scale = GetDpiForWindow(hwnd).max(96) as f32 / 96.0;
            if badge.as_ref().is_some_and(|b| b.scale() != scale) {
                badge = None;
            }
            if badge.is_none() {
                badge = crate::badge::Badge::new(&pdevice, scale).map_err(|e| eprintln!("badge: {e}")).ok();
            }
            if let Some(b) = badge.as_mut() {
                let _ = b.draw(&back, size, &text, ok);
            }
        }
        let frame_notice = notice_of(hwnd);
        if let Some((text, row)) = frame_notice.clone() {
            let scale = GetDpiForWindow(hwnd).max(96) as f32 / 96.0;
            if notice.as_ref().is_some_and(|b| b.scale() != scale) {
                notice = None;
            }
            if notice.is_none() {
                notice = crate::badge::Badge::new(&pdevice, scale).map_err(|e| eprintln!("notice: {e}")).ok();
            }
            if let Some(n) = notice.as_mut() {
                // Logged once each time it comes, when really drawn (tests: on the picture).
                if n.draw_row(&back, size, &text, false, row, true).unwrap_or(false) && drawn_notice.as_ref().is_none_or(|(t, _)| t.is_empty()) {
                    eprintln!("video: notice drawn in {}x{} row {row}", size.0, size.1);
                }
            }
        }
        let frame_chat = chat_of(hwnd);
        if !frame_chat.is_empty() {
            let scale = GetDpiForWindow(hwnd).max(96) as f32 / 96.0;
            if chat_over.as_ref().is_none_or(|c| c.scale() != scale) {
                chat_over = crate::chatover::ChatOver::new(&pdevice, scale).map_err(|e| eprintln!("chat over: {e}")).ok();
            }
            if let Some(c) = chat_over.as_mut() {
                let _ = c.draw(&back, size, &frame_chat);
            }
        }
        let frame_look = controls_of(hwnd);
        if let Some(look) = frame_look {
            let scale = GetDpiForWindow(hwnd).max(96) as f32 / 96.0;
            if controls.as_ref().is_some_and(|c| c.scale() != scale) {
                controls = None;
            }
            if controls.is_none() {
                controls = crate::controls::Controls::new(&pdevice, scale).map_err(|e| eprintln!("controls: {e}")).ok();
            }
            if let Some(c) = controls.as_mut() {
                let _ = c.draw(&back, size, look);
            }
        }
        debug_shot(&pdevice, &pcontext, &back);
        drop(back);

        let presenting = std::time::Instant::now();
        at(DRAWING[5]);
        let hr = sc.Present(0, present_flags);
        if hr != DXGI_ERROR_WAS_STILL_DRAWING {
            drawn_notice = frame_notice;
            if drawn_chat.len() != frame_chat.len() {
                eprintln!("video: chat over the picture, {} lines", frame_chat.len());
            }
            drawn_chat = frame_chat;
        }
        if hr != DXGI_ERROR_WAS_STILL_DRAWING && frame_look != drawn_look {
            drawn_look = frame_look;
        }
        if !slow_in_lock && slow_ms > 0 {
            std::thread::sleep(std::time::Duration::from_millis(slow_ms));
        }
        stats.max_present_us.fetch_max(presenting.elapsed().as_micros() as u64, Ordering::Relaxed);
        stall.presented(hwnd, hr, size);
        if hr == DXGI_ERROR_WAS_STILL_DRAWING {
            stats.skipped.fetch_add(1, Ordering::Relaxed);
            stats.still_drawing.fetch_add(1, Ordering::Relaxed);
        } else {
            let n = stats.presented.fetch_add(1, Ordering::Relaxed) + 1;
            if let Some(p) = shown_pts {
                let mut s = stats.shown.lock().unwrap();
                if s.len() < SHOWN_KEPT {
                    s.push((p, crate::platform::qpc_ns()));
                }
            }
            debug_crash(n);
            if let Some(st) = WINDOWS.lock().unwrap().get_mut(&(hwnd.0 as isize)) {
                st.video = true;
            }
        }
    }
}

#[cfg(test)]
mod standing_tests {
    use super::Standing;
    use std::time::{Duration, Instant};

    #[test]
    fn a_window_that_stands_still_is_said_once_and_when_it_goes_on() {
        let t = Instant::now();
        let ms = |n: u64| t + Duration::from_millis(n);
        let mut s = Standing::new(t);
        let at = || "a step".to_string();
        assert_eq!(s.check(1, at, ms(100)), None);
        assert_eq!(s.check(2, at, ms(200)), None);
        assert_eq!(s.check(2, at, ms(900)), None, "a dragged window has a sign of life every 500 ms");
        assert_eq!(s.check(2, at, ms(1000)).as_deref(), Some("present: the window stands still at a step, 0.2 s after the start"));
        assert_eq!(s.check(2, at, ms(1500)), None, "said once");
        assert_eq!(s.check(3, || "another".into(), ms(1700)).as_deref(), Some("present: the window goes on after 1.5 s at a step"));
        assert_eq!(s.check(4, at, ms(1800)), None);
    }
}
