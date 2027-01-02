//! Platform choices: timer resolution, encoders, decoders, audio devices.

use crate::config::Codec;

pub mod process;
pub(crate) mod wait;

/// Windows timers tick at ~15.6 ms by default; receive timers then fire late, which in
/// stage 0 cost +4.5 ms of latency, 31 ms frame gaps and hundreds of false NACKs.
pub fn init_timer() {
    #[cfg(windows)]
    unsafe {
        windows::Win32::Media::timeBeginPeriod(1);
    }
}

/// Experiment for the host: raise this process's GPU scheduling priority so that other GPU
/// work (for example a viewer starting to decode) delays capture and encoding less.
/// STREAMER_GPU_PRIORITY=high|above|normal; returns a description of what happened.
pub fn set_gpu_priority_from_env() -> Option<String> {
    let want = std::env::var("STREAMER_GPU_PRIORITY").ok()?;
    #[cfg(windows)]
    {
        use windows::Wdk::Graphics::Direct3D::*;
        let class = match want.as_str() {
            "high" => D3DKMT_SCHEDULINGPRIORITYCLASS_HIGH,
            "above" => D3DKMT_SCHEDULINGPRIORITYCLASS_ABOVE_NORMAL,
            _ => D3DKMT_SCHEDULINGPRIORITYCLASS_NORMAL,
        };
        let status = unsafe {
            D3DKMTSetProcessSchedulingPriorityClass(windows::Win32::System::Threading::GetCurrentProcess(), class)
        };
        Some(format!("GPU scheduling priority {want}: NTSTATUS {:#x}", status.0))
    }
    #[cfg(not(windows))]
    Some(format!("GPU priority {want} is not supported on this platform"))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EncoderKind {
    Nvenc,
    Amf,
    Qsv,
}

/// Hardware encoders in preference order, by element factory name.
pub fn encoder_candidates(codec: Codec) -> Vec<(String, EncoderKind)> {
    let c = codec.short();
    vec![
        (format!("nvd3d11{c}enc"), EncoderKind::Nvenc),
        (format!("amf{c}enc"), EncoderKind::Amf),
        (format!("qsv{c}enc"), EncoderKind::Qsv),
    ]
}

/// What is known of the encoders, by element name (`encoder_works`): whether they really encode
/// here, None for one that has not answered (a busy computer, a stuck driver), and since when.
static WORKS: std::sync::LazyLock<std::sync::Mutex<std::collections::HashMap<String, (Option<bool>, std::time::Instant)>>> = std::sync::LazyLock::new(Default::default);

fn known(name: &str) -> Option<bool> {
    WORKS.lock().unwrap().get(name).and_then(|w| w.0)
}

/// Whether this encoder really encodes here: a few frames of a small test picture through
/// it, once per run (cached), and again as a stream starts (`codec_now`). The element existing
/// is not enough: on an AMD laptop with a 2021 driver amfh265enc is there but fails to start
/// ("Failed to set bit depth"). One without an answer yet does not count, and is not waited for
/// again here: a viewer is added on the thread that serves them all.
pub fn encoder_works(name: &str, kind: EncoderKind, codec: Codec) -> bool {
    if let Some(&(ok, _)) = WORKS.lock().unwrap().get(name) {
        return ok == Some(true);
    }
    let ok = try_within(name, kind, codec);
    match ok {
        Some(true) => {}
        Some(false) if gst::ElementFactory::find(name).is_none() => {}
        Some(false) => eprintln!("encoder {name} is installed but does not work here; not offered"),
        None => eprintln!("encoder {name} has not answered in {} s", TRY_WITHIN.as_secs()),
    }
    ok == Some(true)
}

/// One that failed is tried again for the list of codecs after so long: it may have been only
/// busy, and was gone from the list until the app was started again.
const TRY_AGAIN: std::time::Duration = std::time::Duration::from_secs(10);

fn to_try_again(tried: Option<(Option<bool>, std::time::Instant)>, now: std::time::Instant) -> bool {
    tried.is_some_and(|(ok, at)| ok != Some(true) && now.saturating_duration_since(at) >= TRY_AGAIN)
}

/// Whether an encoder known not to work does now. Not for `encoder_works` (see there).
fn works_again(name: &str, kind: EncoderKind, codec: Codec) -> bool {
    let tried = WORKS.lock().unwrap().get(name).copied();
    if !to_try_again(tried, std::time::Instant::now()) {
        return false;
    }
    let ok = try_within(name, kind, codec) == Some(true);
    if ok {
        eprintln!("encoder {name} works again");
    }
    ok
}

/// Keeps what a try said, also one that nobody waits for any more. No answer takes nothing back.
fn keep_answer(name: &str, answer: Option<bool>) {
    let mut works = WORKS.lock().unwrap();
    let before = works.get(name).map(|w| w.0);
    if before == Some(None) && answer == Some(true) {
        eprintln!("encoder {name} works: it only took long to answer");
    }
    works.insert(name.to_string(), (answer.or(before.flatten()), std::time::Instant::now()));
}

/// The longest a try is waited for. On a loaded machine starting an encoder alone took longer,
/// and the driver was seen to stand still for good (2026-12-27): the try goes on without us.
const TRY_WITHIN: std::time::Duration = std::time::Duration::from_secs(6);
/// One without an answer for so long is stuck: not waited for again.
const STUCK_AFTER: std::time::Duration = std::time::Duration::from_secs(30);

/// Encoders being tried, and since when: one try at a time each, whoever asks waits for that.
static TRYING: std::sync::LazyLock<std::sync::Mutex<std::collections::HashMap<String, std::time::Instant>>> = std::sync::LazyLock::new(Default::default);
static TRIED: std::sync::Condvar = std::sync::Condvar::new();

/// Tests only: STREAMER_DEBUG_CODECS_NO_LIMIT: tries are waited for without an end.
fn no_limit() -> bool {
    std::env::var_os("STREAMER_DEBUG_CODECS_NO_LIMIT").is_some()
}

/// Whether the encoder works now. None: no answer in `TRY_WITHIN`.
fn try_within(name: &str, kind: EncoderKind, codec: Codec) -> Option<bool> {
    let n = name.to_string();
    shared_try(name, TRY_WITHIN, move || try_encoder(&n, kind, codec))
}

/// `work` on a thread of its own, which a stuck driver keeps, or the one going on for `name`.
fn shared_try(name: &str, limit: std::time::Duration, work: impl FnOnce() -> Option<bool> + Send + 'static) -> Option<bool> {
    // STREAMER_DEBUG_NO_ANSWER_IS_NO: one too slow to answer does not work (the spoiled variant).
    let late_is_no = std::env::var_os("STREAMER_DEBUG_NO_ANSWER_IS_NO").is_some();
    let mut trying = TRYING.lock().unwrap();
    match trying.get(name) {
        Some(since) if since.elapsed() >= STUCK_AFTER && !no_limit() => return None,
        Some(_) => {}
        None => {
            trying.insert(name.to_string(), std::time::Instant::now());
            let n = name.to_string();
            std::thread::spawn(move || {
                let at = std::time::Instant::now();
                let answer = work();
                if !late_is_no || at.elapsed() < limit {
                    keep_answer(&n, answer);
                }
                TRYING.lock().unwrap().remove(&n);
                TRIED.notify_all();
            });
        }
    }
    let until = std::time::Instant::now() + limit;
    while trying.contains_key(name) {
        let left = until.saturating_duration_since(std::time::Instant::now());
        if left.is_zero() && !no_limit() {
            drop(trying);
            WORKS.lock().unwrap().entry(name.to_string()).or_insert((late_is_no.then_some(false), std::time::Instant::now()));
            return None;
        }
        trying = TRIED.wait_timeout(trying, left.max(std::time::Duration::from_millis(50))).unwrap().0;
    }
    drop(trying);
    known(name)
}

/// What `work` answers, on a thread of its own; None: nothing in that time.
fn answer_within<T: Send + 'static>(limit: std::time::Duration, work: impl FnOnce() -> T + Send + 'static) -> Option<T> {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(work());
    });
    if no_limit() {
        return rx.recv().ok();
    }
    rx.recv_timeout(limit).ok()
}

/// Tries the encoder now. None: no picture out of it in 20 s (a busy computer).
/// STREAMER_DEBUG_ENCODER_STUCK=PART (tests): one with that in its name never answers;
/// STREAMER_DEBUG_ENCODER_SLOW=PART;SECS: its answer takes that much longer.
fn try_encoder(name: &str, kind: EncoderKind, codec: Codec) -> Option<bool> {
    use gst::prelude::*;
    if gst::ElementFactory::find(name).is_none() || debug_gone(name) {
        return Some(false);
    }
    if std::env::var("STREAMER_DEBUG_ENCODER_STUCK").is_ok_and(|part| name.contains(&part)) {
        eprintln!("encoder {name}: test, its try never ends");
        loop {
            std::thread::sleep(std::time::Duration::from_secs(3600));
        }
    }
    if let Some(secs) = std::env::var("STREAMER_DEBUG_ENCODER_SLOW").ok().and_then(|v| v.split_once(';').filter(|(part, _)| name.contains(part)).and_then(|(_, s)| s.parse().ok())) {
        std::thread::sleep(std::time::Duration::from_secs(secs));
    }
    let desc = format!(
        "videotestsrc num-buffers=5 ! video/x-raw,width=640,height=360,framerate=30/1 ! d3d11upload ! d3d11convert ! \
         video/x-raw(memory:D3D11Memory),format=NV12 ! {name} {} ! fakesink",
        encoder_properties(kind, codec, 2000, 30, 60)
    );
    let Ok(p) = gst::parse::launch(&desc) else { return Some(false) };
    let ok = if p.set_state(gst::State::Playing).is_err() {
        Some(false)
    } else {
        let end = p.bus().and_then(|bus| bus.timed_pop_filtered(gst::ClockTime::from_seconds(20), &[gst::MessageType::Eos, gst::MessageType::Error]));
        end.map(|m| m.type_() == gst::MessageType::Eos)
    };
    let _ = p.set_state(gst::State::Null);
    ok
}

/// Tests only: STREAMER_DEBUG_ENCODERS_GONE="av1,h265;8": from 8 s after the first look, the
/// encoders whose names hold one of these fail, as after the graphics card was changed; with a
/// third part ("h265;8;20") only until then, as when it was only busy.
fn debug_gone(name: &str) -> bool {
    use std::time::{Duration, Instant};
    static GONE: std::sync::LazyLock<Option<(Vec<String>, std::ops::Range<Duration>, Instant)>> = std::sync::LazyLock::new(|| {
        let v = std::env::var("STREAMER_DEBUG_ENCODERS_GONE").ok()?;
        let mut parts = v.split(';');
        let names = parts.next()?.split(',').map(String::from).collect();
        let from = Duration::from_secs(parts.next()?.parse().ok()?);
        let to = parts.next().and_then(|s| s.parse().ok()).map_or(Duration::MAX, Duration::from_secs);
        Some((names, from..to, Instant::now()))
    });
    GONE.as_ref().is_some_and(|(names, when, start)| when.contains(&start.elapsed()) && names.iter().any(|n| name.contains(n.as_str())))
}

/// How long a stream's start tries one codec, all its encoders together: the list of codecs was
/// waited for just before (`encodable_codecs_within`), and somebody has pressed the button.
const START_WITHIN: std::time::Duration = std::time::Duration::from_secs(4);

/// How much longer it waits if no encoder at all answered: all of a busy computer's took over
/// 4 s at once (2026-12-27), and then every one worked.
const START_LATE: std::time::Duration = std::time::Duration::from_secs(10);

/// The codec to start a stream in: `want` if an encoder for it works now, else another that
/// does; None: none works. Tried anew: what worked as the app started may be gone (the graphics
/// card or its driver changed). Blocks (each try
/// takes a moment); one with no answer counts as it did before.
pub fn codec_now(want: Codec) -> Option<Codec> {
    let order = codec_order(want);
    let one = order.iter().any(|c| {
        one_works_now(encoder_candidates(*c), START_WITHIN, |(name, kind), left| {
            let (n, kind, c) = (name.clone(), *kind, *c);
            shared_try(name, left, move || try_encoder(&n, kind, c))
        })
    });
    if !one {
        let all: Vec<String> = order.iter().flat_map(|c| encoder_candidates(*c)).map(|(name, _)| name).collect();
        wait_for_one(&all, START_LATE);
    }
    // Not the one found just now: one before it may have answered since.
    order.into_iter().find(|c| encoder_candidates(*c).iter().any(|(name, _)| known(name) == Some(true)))
}

/// Waits until one of these encoders is known to work, none is being tried any more, or `limit`.
fn wait_for_one(names: &[String], limit: std::time::Duration) {
    let until = std::time::Instant::now() + limit;
    let mut trying = TRYING.lock().unwrap();
    loop {
        let left = until.saturating_duration_since(std::time::Instant::now());
        let going_on = names.iter().any(|n| trying.get(n).is_some_and(|since| since.elapsed() < STUCK_AFTER));
        if left.is_zero() || !going_on || names.iter().any(|n| known(n) == Some(true)) {
            return;
        }
        trying = TRIED.wait_timeout(trying, left).unwrap().0;
    }
}

/// Whether one of these encoders works now, all tried within `limit`: `try_one` gets what is
/// left of it.
fn one_works_now(encoders: Vec<(String, EncoderKind)>, limit: std::time::Duration, try_one: impl Fn(&(String, EncoderKind), std::time::Duration) -> Option<bool>) -> bool {
    let until = std::time::Instant::now() + limit;
    encoders.into_iter().any(|e| {
        let was = known(&e.0);
        let now = try_one(&e, until.saturating_duration_since(std::time::Instant::now())).or(was);
        if let (Some(was), Some(now)) = (was, now) {
            if now != was {
                eprintln!("encoder {} {} now", e.0, if now { "works" } else { "does not work" });
                // Another card or driver: what was known of the others may be wrong too.
                let mut works = WORKS.lock().unwrap();
                works.clear();
                works.insert(e.0, (Some(now), std::time::Instant::now()));
            }
        }
        now == Some(true)
    })
}

/// `want` first, then the others, the ones most devices show first.
fn codec_order(want: Codec) -> Vec<Codec> {
    let others = [Codec::H265, Codec::H264, Codec::Av1].into_iter().filter(|c| *c != want);
    std::iter::once(want).chain(others).collect()
}

/// The first encoder for this codec that really works here.
pub fn working_encoder(codec: Codec) -> Option<(String, EncoderKind)> {
    encoder_candidates(codec).into_iter().find(|(name, kind)| encoder_works(name, *kind, codec))
}

/// `working_encoder` for a stream that starts: one that has not answered yet is waited for, up to
/// 10 s more. (A stream that comes back after a break does not go through `codec_now`.)
pub fn encoder_to_start(codec: Codec) -> Option<(String, EncoderKind)> {
    working_encoder(codec).or_else(|| {
        let silent: Vec<_> = encoder_candidates(codec).into_iter().filter(|(name, _)| known(name).is_none()).collect();
        let works = one_works_now(silent, START_LATE, |(name, kind), left| {
            let (n, kind) = (name.clone(), *kind);
            shared_try(name, left, move || try_encoder(&n, kind, codec))
        });
        works.then(|| working_encoder(codec)).flatten()
    })
}

/// Codecs this machine can stream: those with a hardware encoder that works, or that has not
/// answered (a stream's start tries it again). Blocks while one that failed is tried again.
pub fn encodable_codecs() -> Vec<Codec> {
    [Codec::Av1, Codec::H265, Codec::H264]
        .into_iter()
        .filter(|c| working_encoder(*c).is_some() || encoder_candidates(*c).into_iter().any(|(name, kind)| works_again(&name, kind, *c) || known(&name).is_none()))
        .collect()
}

/// `encodable_codecs`, but no longer than `limit`: then all but those known not to work, best
/// first, and the others go on being tried (a stream's start tries its own once more). A
/// stream's start waits for this.
pub fn encodable_codecs_within(limit: std::time::Duration) -> Vec<Codec> {
    answer_within(limit, encodable_codecs).unwrap_or_else(|| {
        let maybe = maybe_encodable(known);
        eprintln!("encoders: not all answered in {} s; going on with {maybe:?}", limit.as_secs());
        maybe
    })
}

/// The codecs with an encoder that works or has not answered yet; all of them if there is none.
fn maybe_encodable(known: impl Fn(&str) -> Option<bool>) -> Vec<Codec> {
    let all = [Codec::Av1, Codec::H265, Codec::H264];
    let maybe: Vec<Codec> = all.into_iter().filter(|c| encoder_candidates(*c).iter().any(|(name, _)| known(name) != Some(false))).collect();
    if maybe.is_empty() {
        all.to_vec()
    } else {
        maybe
    }
}

/// Low-latency CBR settings without B-frames, per encoder family.
pub fn encoder_properties(kind: EncoderKind, codec: Codec, kbit: u32, fps: u32, gop: u32) -> String {
    match kind {
        // Sunshine-like: ultra-low-latency, CBR, no reordering. VBV of 8 frames, not one: with
        // one frame every periodic keyframe got almost no bits (PSNR-Y 33.6 -> 26.1 dB at
        // 6 Mbit/s, blur every 2 s for 30+ frames) and H.265 overshot its rate by 13-34%.
        // 8 frames: +0.2 dB H.265, +0.5 dB AV1 at equal rate, rate on target, encoder
        // latency unchanged; keyframes grow to ~0.7 Mbit (docs/research/quality-low-bitrate.md).
        // STREAMER_DEBUG_VBV_FRAMES overrides it (1: the old setting, for A/B runs).
        // The element multiplies its kbit value by 1024, so convert to get 1000-based kbit/s.
        EncoderKind::Nvenc => {
            let k = (kbit as u64 * 1000 / 1024) as u32;
            let vbv_frames: u32 = std::env::var("STREAMER_DEBUG_VBV_FRAMES").ok().and_then(|v| v.parse().ok()).unwrap_or(8);
            // AV1 repeats its sequence header with every key frame and has no AUDs.
            let h26x = if codec == Codec::Av1 { "" } else { " repeat-sequence-header=true aud=false" };
            format!(
                "preset=p4 tune=ultra-low-latency rc-mode=cbr bitrate={k} vbv-buffer-size={} gop-size={gop} \
                 bframes=0 zerolatency=true{h26x}",
                k * vbv_frames / fps
            )
        }
        // On an AMD Vega laptop (driver 31.0.21925) amfh265enc in ultra-low-latency ignores the
        // bitrate (13.4 Mbit/s for 8, 46 for 20); low-latency keeps it (8.2).
        // Measured on the Vega laptop, 1080p60 6 Mbit/s (docs/research/quality-low-bitrate.md):
        // H.265 low-latency has no keyframe dip; preset=quality adds 0.46 dB PSNR-Y at the same
        // rate with the same latency (20.3-20.5 vs 20.3-21.0 ms). H.264 in ultra-low-latency
        // starves keyframes (26.9 dB for 30 frames after one vs 29.4, worst 24.3) and
        // low-latency fixes that, but live it went 49% over the rate (8.95 Mbit/s for 6), so
        // H.264 stays in ultra-low-latency. The GStreamer element has no buffer-size setting.
        EncoderKind::Amf => {
            let (usage, preset) = if codec == Codec::H265 { ("low-latency", " preset=quality") } else { ("ultra-low-latency", "") };
            format!("usage={usage} rate-control=cbr bitrate={kbit} gop-size={gop}{preset}")
        }
        EncoderKind::Qsv => format!("low-latency=true rate-control=cbr bitrate={kbit} gop-size={gop}"),
    }
}

pub fn video_decoder(codec: Codec) -> String {
    // AV1: on the GPU when it can (the element exists only then), else dav1d on the CPU.
    if codec == Codec::Av1 && !cfg!(target_os = "macos") && gst::ElementFactory::find("d3d11av1dec").is_none() {
        return "dav1ddec".into();
    }
    if cfg!(target_os = "macos") {
        // Note: vtdec holds 16 frames on H.265 (stage 0), so macOS viewers want H.264.
        "vtdec_hw".into()
    } else {
        format!("d3d11{}dec", codec.short())
    }
}

pub fn audio_sink() -> &'static str {
    if cfg!(windows) {
        "wasapi2sink"
    } else if cfg!(target_os = "macos") {
        "osxaudiosink"
    } else {
        "autoaudiosink"
    }
}

/// The output device with this id is there and switched on.
#[cfg(windows)]
pub fn speaker_active(id: &str) -> bool {
    use windows::Win32::Media::Audio::{IMMDeviceEnumerator, MMDeviceEnumerator, DEVICE_STATE_ACTIVE};
    use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CLSCTX_ALL, COINIT_MULTITHREADED};
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        // Cannot ask: trust the choice.
        let Ok(e) = CoCreateInstance::<_, IMMDeviceEnumerator>(&MMDeviceEnumerator, None, CLSCTX_ALL) else { return true };
        let wide: Vec<u16> = id.encode_utf16().chain(std::iter::once(0)).collect();
        e.GetDevice(windows::core::PCWSTR(wide.as_ptr())).and_then(|d| d.GetState()).is_ok_and(|s| s == DEVICE_STATE_ACTIVE)
    }
}

#[cfg(not(windows))]
pub fn speaker_active(_: &str) -> bool {
    true
}

/// A clock both processes share: the performance counter, in ns.
#[cfg(windows)]
pub fn qpc_ns() -> u64 {
    #[link(name = "kernel32")]
    extern "system" {
        fn QueryPerformanceCounter(c: *mut i64) -> i32;
        fn QueryPerformanceFrequency(f: *mut i64) -> i32;
    }
    static FREQ: std::sync::OnceLock<i64> = std::sync::OnceLock::new();
    let f = *FREQ.get_or_init(|| {
        let mut f = 0;
        unsafe { QueryPerformanceFrequency(&mut f) };
        f.max(1)
    });
    let mut c = 0;
    unsafe { QueryPerformanceCounter(&mut c) };
    (c as i128 * 1_000_000_000 / f as i128) as u64
}

#[cfg(not(windows))]
pub fn qpc_ns() -> u64 {
    static BASE: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    BASE.get_or_init(std::time::Instant::now).elapsed().as_nanos() as u64
}

/// Whether a key or mouse button (a Windows virtual-key code) is held down now, whichever
/// window has the focus: push-to-talk while a game runs. Only reads the key's state.
#[cfg(windows)]
pub fn key_down(vk: i32) -> bool {
    unsafe { windows::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState(vk) as u16 & 0x8000 != 0 }
}

#[cfg(not(windows))]
pub fn key_down(_vk: i32) -> bool {
    false
}

/// A monitor a host can stream, for a source picker.
#[derive(Clone, Debug, serde::Serialize)]
pub struct MonitorInfo {
    /// HMONITOR, for `Source::Monitor`.
    pub handle: u64,
    pub name: String,
    pub width: i32,
    pub height: i32,
    pub primary: bool,
    /// Top-left corner on the desktop (the primary monitor's is 0,0), for the picker's layout.
    pub x: i32,
    pub y: i32,
}

/// A window a host can stream, for a source picker.
#[derive(Clone, Debug, serde::Serialize)]
pub struct WindowInfo {
    /// HWND, for `Source::Window`.
    pub hwnd: u64,
    pub title: String,
    /// Owning process, for capturing that program's audio.
    pub pid: u32,
    /// The program's file name, e.g. "eldenring.exe".
    pub exe: String,
    /// The program's full path, to tell games by where they are installed.
    pub path: String,
    /// Borderless (no caption, not maximized) and covering its whole monitor: how games run
    /// full screen. Maximized programs keep their caption and do not count.
    pub fullscreen: bool,
    /// Set by the caller that classifies windows (backseat-core's `games`); false here.
    pub game: bool,
    /// A game the others may see (in a library or marked; not a full-screen guess). Set with
    /// `game`; not in the API's JSON.
    #[serde(skip)]
    pub shown: bool,
    pub minimized: bool,
    /// Client area in pixels (0 while minimized), to suggest a streaming resolution.
    pub width: u32,
    pub height: u32,
}

#[cfg(windows)]
pub fn monitors() -> Vec<MonitorInfo> {
    use windows::core::BOOL;
    use windows::Win32::Foundation::{LPARAM, RECT};
    use windows::Win32::Graphics::Gdi::{EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITORINFOEXW};
    unsafe extern "system" fn each(m: HMONITOR, _: HDC, _: *mut RECT, data: LPARAM) -> BOOL {
        let out = &mut *(data.0 as *mut Vec<MonitorInfo>);
        let mut info = MONITORINFOEXW::default();
        info.monitorInfo.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;
        if GetMonitorInfoW(m, &mut info as *mut MONITORINFOEXW as *mut _).as_bool() {
            let r = info.monitorInfo.rcMonitor;
            let len = info.szDevice.iter().position(|&c| c == 0).unwrap_or(info.szDevice.len());
            out.push(MonitorInfo {
                handle: m.0 as u64,
                name: String::from_utf16_lossy(&info.szDevice[..len]),
                width: r.right - r.left,
                height: r.bottom - r.top,
                primary: info.monitorInfo.dwFlags & 1 != 0,
                x: r.left,
                y: r.top,
            });
        }
        true.into()
    }
    let mut out: Vec<MonitorInfo> = Vec::new();
    unsafe {
        let _ = EnumDisplayMonitors(None, None, Some(each), LPARAM(&mut out as *mut _ as isize));
    }
    out
}

/// The program a window belongs to: its process, and when that started (process numbers are given
/// out again too).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct WindowOwner {
    pid: u32,
    started: u64,
}

/// None: no such window (any more).
#[cfg(windows)]
pub fn window_owner(hwnd: u64) -> Option<WindowOwner> {
    use windows::Win32::Foundation::{CloseHandle, FILETIME, HWND};
    use windows::Win32::System::Threading::{GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};
    use windows::Win32::UI::WindowsAndMessaging::GetWindowThreadProcessId;
    let mut pid = 0u32;
    unsafe {
        if GetWindowThreadProcessId(HWND(hwnd as *mut _), Some(&mut pid)) == 0 {
            return None;
        }
        let mut t = [FILETIME::default(); 4];
        // (A program that lets nobody ask: by its number alone.)
        if let Ok(p) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) {
            let [made, exit, kernel, user] = &mut t;
            let _ = GetProcessTimes(p, made, exit, kernel, user);
            let _ = CloseHandle(p);
        }
        Some(WindowOwner { pid, started: (t[0].dwHighDateTime as u64) << 32 | t[0].dwLowDateTime as u64 })
    }
}

#[cfg(not(windows))]
pub fn window_owner(_hwnd: u64) -> Option<WindowOwner> {
    None
}

#[cfg(windows)]
pub fn window_minimized(hwnd: u64) -> bool {
    unsafe { windows::Win32::UI::WindowsAndMessaging::IsIconic(windows::Win32::Foundation::HWND(hwnd as *mut _)) }.as_bool()
}

#[cfg(not(windows))]
pub fn window_minimized(_hwnd: u64) -> bool {
    false
}

#[cfg(windows)]
pub fn windows() -> Vec<WindowInfo> {
    use windows::core::BOOL;
    use windows::Win32::Foundation::{CloseHandle, HWND, LPARAM};
    use windows::Win32::System::Threading::{OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION};
    use windows::Win32::UI::WindowsAndMessaging::*;
    unsafe extern "system" fn each(h: HWND, data: LPARAM) -> BOOL {
        let out = &mut *(data.0 as *mut Vec<WindowInfo>);
        if !IsWindowVisible(h).as_bool() || GetWindow(h, GW_OWNER).is_ok_and(|o| !o.is_invalid()) {
            return true.into();
        }
        if GetWindowLongW(h, GWL_EXSTYLE) as u32 & WS_EX_TOOLWINDOW.0 != 0 {
            return true.into();
        }
        // "Visible" but not on screen: Windows cloaks the windows of suspended store apps
        // (Settings, the text input host, ApplicationFrameHost) and of other virtual desktops.
        let mut cloaked = 0u32;
        let got = windows::Win32::Graphics::Dwm::DwmGetWindowAttribute(
            h,
            windows::Win32::Graphics::Dwm::DWMWA_CLOAKED,
            &mut cloaked as *mut u32 as *mut core::ffi::c_void,
            std::mem::size_of::<u32>() as u32,
        );
        if got.is_ok() && cloaked != 0 {
            return true.into();
        }
        // Our own windows first, before their titles: GetWindowTextW sends WM_GETTEXT to a
        // window of this process and waits for its thread. Listed from another thread (the
        // local API's) while the UI thread waited on that thread (the game's cache lock), the
        // app hung for good (0.4.0-beta.2, 2026-12-04). Other processes' titles are read
        // without a message. STREAMER_DEBUG_OWN_TITLE_FIRST: the title first, as before.
        let mut pid = 0u32;
        GetWindowThreadProcessId(h, Some(&mut pid));
        let own_first = std::env::var_os("STREAMER_DEBUG_OWN_TITLE_FIRST").is_none();
        if own_first && pid == std::process::id() {
            return true.into();
        }
        let mut buf = [0u16; 256];
        let n = GetWindowTextW(h, &mut buf);
        if n <= 0 || pid == std::process::id() {
            return true.into();
        }
        // Our video windows live in video processes of their own now (`crate::videoproc`): a
        // popped-out or fullscreen one is no source to stream (fourth review 2026-11-22).
        let mut class = [0u16; 64];
        let cn = windows::Win32::UI::WindowsAndMessaging::GetClassNameW(h, &mut class);
        // STREAMER_DEBUG_LIST_VIDEO_WINDOWS: listed anyway (the spoiled variant).
        if cn > 0 && String::from_utf16_lossy(&class[..cn as usize]) == "streamer_viewer" && std::env::var_os("STREAMER_DEBUG_LIST_VIDEO_WINDOWS").is_none() {
            return true.into();
        }
        let mut exe = String::new();
        let mut full_path = String::new();
        if let Ok(p) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) {
            let mut path = [0u16; 520];
            let mut len = path.len() as u32;
            if QueryFullProcessImageNameW(p, PROCESS_NAME_WIN32, windows::core::PWSTR(path.as_mut_ptr()), &mut len).is_ok() {
                let full = String::from_utf16_lossy(&path[..len as usize]);
                exe = full.rsplit(['\\', '/']).next().unwrap_or("").to_string();
                full_path = full;
            }
            let _ = CloseHandle(p);
        }
        let mut rc = windows::Win32::Foundation::RECT::default();
        let _ = GetClientRect(h, &mut rc);
        let minimized = IsIconic(h).as_bool();
        out.push(WindowInfo {
            hwnd: h.0 as u64,
            title: String::from_utf16_lossy(&buf[..n as usize]),
            pid,
            exe,
            path: full_path,
            fullscreen: !minimized && covers_monitor(h),
            game: false,
            shown: false,
            minimized,
            width: (rc.right - rc.left).max(0) as u32,
            height: (rc.bottom - rc.top).max(0) as u32,
        });
        true.into()
    }
    // Borderless, not maximized, and the window's rectangle covers its monitor's.
    unsafe fn covers_monitor(h: HWND) -> bool {
        use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MonitorFromWindow, MONITORINFO, MONITOR_DEFAULTTONEAREST};
        if IsZoomed(h).as_bool() || GetWindowLongW(h, GWL_STYLE) as u32 & WS_CAPTION.0 == WS_CAPTION.0 {
            return false;
        }
        let mut r = windows::Win32::Foundation::RECT::default();
        if GetWindowRect(h, &mut r).is_err() {
            return false;
        }
        let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        if !GetMonitorInfoW(MonitorFromWindow(h, MONITOR_DEFAULTTONEAREST), &mut mi).as_bool() {
            return false;
        }
        let m = mi.rcMonitor;
        r.left <= m.left && r.top <= m.top && r.right >= m.right && r.bottom >= m.bottom
    }
    // Windows lists them top to bottom: the most recently active first.
    let mut out: Vec<WindowInfo> = Vec::new();
    unsafe {
        let _ = EnumWindows(Some(each), LPARAM(&mut out as *mut _ as isize));
    }
    out
}

#[cfg(not(windows))]
pub fn monitors() -> Vec<MonitorInfo> {
    Vec::new()
}

#[cfg(not(windows))]
pub fn windows() -> Vec<WindowInfo> {
    Vec::new()
}

/// The process of a window (None: no such window).
#[cfg(windows)]
pub fn window_pid(hwnd: u64) -> Option<u32> {
    use windows::Win32::UI::WindowsAndMessaging::GetWindowThreadProcessId;
    let mut pid = 0u32;
    unsafe { GetWindowThreadProcessId(windows::Win32::Foundation::HWND(hwnd as usize as *mut core::ffi::c_void), Some(&mut pid)) };
    (pid != 0).then_some(pid)
}

#[cfg(not(windows))]
pub fn window_pid(_hwnd: u64) -> Option<u32> {
    None
}

/// Addresses of virtual machine and container adapters (Hyper-V and WSL, VirtualBox,
/// VMware, Docker): a direct connection's text leaves them out, as the other person can
/// never reach them. VPN adapters (Radmin, Hamachi, ZeroTier, Tailscale) stay: two friends
/// on the same VPN connect through it.
#[cfg(windows)]
pub fn virtual_adapter_addresses() -> Vec<std::net::IpAddr> {
    use windows::Win32::NetworkManagement::IpHelper::*;
    use windows::Win32::Networking::WinSock::*;
    const KEYS: &[&str] = &["hyper-v", "vethernet", "virtualbox", "vmware", "docker", "wsl"];
    let flags = GAA_FLAG_SKIP_ANYCAST | GAA_FLAG_SKIP_MULTICAST | GAA_FLAG_SKIP_DNS_SERVER;
    let mut size = 64 * 1024u32;
    // u64 words: the structures Windows writes here need 8-byte alignment.
    let mut buf = vec![0u64; size as usize / 8];
    let mut r = unsafe { GetAdaptersAddresses(AF_UNSPEC.0 as u32, flags, None, Some(buf.as_mut_ptr() as *mut IP_ADAPTER_ADDRESSES_LH), &mut size) };
    if r == 111 {
        // ERROR_BUFFER_OVERFLOW: `size` now says how much is needed.
        buf.resize(size as usize / 8 + 1, 0);
        r = unsafe { GetAdaptersAddresses(AF_UNSPEC.0 as u32, flags, None, Some(buf.as_mut_ptr() as *mut IP_ADAPTER_ADDRESSES_LH), &mut size) };
    }
    let mut out = Vec::new();
    if r != 0 {
        return out;
    }
    let mut p = buf.as_ptr() as *const IP_ADAPTER_ADDRESSES_LH;
    while !p.is_null() {
        let a = unsafe { &*p };
        let text = unsafe { format!("{} {}", a.Description.to_string().unwrap_or_default(), a.FriendlyName.to_string().unwrap_or_default()) }.to_lowercase();
        if KEYS.iter().any(|k| text.contains(k)) {
            let mut u = a.FirstUnicastAddress;
            while !u.is_null() {
                let ua = unsafe { &*u };
                let sa = ua.Address.lpSockaddr;
                if !sa.is_null() {
                    unsafe {
                        match (*sa).sa_family {
                            AF_INET => out.push(std::net::IpAddr::V4(std::net::Ipv4Addr::from(u32::from_be((*(sa as *const SOCKADDR_IN)).sin_addr.S_un.S_addr)))),
                            AF_INET6 => out.push(std::net::IpAddr::V6(std::net::Ipv6Addr::from((*(sa as *const SOCKADDR_IN6)).sin6_addr.u.Byte))),
                            _ => {}
                        }
                    }
                }
                u = ua.Next;
            }
        }
        p = a.Next;
    }
    out
}

#[cfg(not(windows))]
pub fn virtual_adapter_addresses() -> Vec<std::net::IpAddr> {
    Vec::new()
}

/// The network adapters that are up, for the log: kind and link speed only (no names or
/// addresses; virtual and tunnel adapters left out). "Ethernet 1000 Mbit/s, Wi-Fi 866 Mbit/s".
#[cfg(windows)]
pub fn adapters_report() -> String {
    use windows::Win32::NetworkManagement::IpHelper::*;
    use windows::Win32::Networking::WinSock::AF_UNSPEC;
    const KEYS: &[&str] = &["hyper-v", "vethernet", "virtualbox", "vmware", "docker", "wsl"];
    let flags = GAA_FLAG_SKIP_ANYCAST | GAA_FLAG_SKIP_MULTICAST | GAA_FLAG_SKIP_DNS_SERVER | GAA_FLAG_SKIP_UNICAST;
    let mut size = 64 * 1024u32;
    let mut buf = vec![0u64; size as usize / 8];
    let mut r = unsafe { GetAdaptersAddresses(AF_UNSPEC.0 as u32, flags, None, Some(buf.as_mut_ptr() as *mut IP_ADAPTER_ADDRESSES_LH), &mut size) };
    if r == 111 {
        buf.resize(size as usize / 8 + 1, 0);
        r = unsafe { GetAdaptersAddresses(AF_UNSPEC.0 as u32, flags, None, Some(buf.as_mut_ptr() as *mut IP_ADAPTER_ADDRESSES_LH), &mut size) };
    }
    if r != 0 {
        return format!("unknown (error {r})");
    }
    let mut out = Vec::new();
    let mut p = buf.as_ptr() as *const IP_ADAPTER_ADDRESSES_LH;
    while !p.is_null() {
        let a = unsafe { &*p };
        p = a.Next;
        // 1: up. 24: loopback, 131: tunnel.
        if a.OperStatus.0 != 1 || a.IfType == 24 || a.IfType == 131 {
            continue;
        }
        let text = unsafe { format!("{} {}", a.Description.to_string().unwrap_or_default(), a.FriendlyName.to_string().unwrap_or_default()) }.to_lowercase();
        if KEYS.iter().any(|k| text.contains(k)) {
            continue;
        }
        let kind = match a.IfType {
            6 => "Ethernet".to_string(),
            71 => "Wi-Fi".to_string(),
            243 | 244 => "mobile".to_string(),
            t => format!("type {t}"),
        };
        out.push(format!("{kind} {} Mbit/s", a.TransmitLinkSpeed / 1_000_000));
    }
    if out.is_empty() { "none".into() } else { out.join(", ") }
}

#[cfg(not(windows))]
pub fn adapters_report() -> String {
    "unknown".into()
}

/// The calling thread's MMCSS registration: its handle (0: none), whether a try failed (not
/// tried again until the thread leaves its task), and whether it was logged once.
#[cfg(windows)]
mod mmcss_state {
    use std::cell::Cell;
    thread_local! {
        pub static HANDLE: Cell<isize> = const { Cell::new(0) };
        pub static FAILED: Cell<bool> = const { Cell::new(false) };
        pub static LOGGED: Cell<bool> = const { Cell::new(false) };
    }
}

/// Puts the calling thread in Windows' "Pro Audio" class (MMCSS), as voice apps do: the
/// scheduler runs it ahead of ordinary threads (a game's), so sound is not starved when the
/// machine is busy. Once per thread until `pro_audio_leave`; logged once per thread with `what`.
/// Returns true when it was put in the class just now.
#[cfg(windows)]
pub fn pro_audio_thread(what: &str) -> bool {
    use mmcss_state::*;
    if HANDLE.with(|h| h.get()) != 0 || FAILED.with(|f| f.get()) {
        return false;
    }
    let mut index = 0u32;
    let r = unsafe { windows::Win32::System::Threading::AvSetMmThreadCharacteristicsW(windows::core::w!("Pro Audio"), &mut index) };
    let log = !LOGGED.with(|l| l.replace(true));
    let name = || std::thread::current().name().map(str::to_owned).unwrap_or_else(|| format!("{:?}", std::thread::current().id()));
    match r {
        Ok(h) => {
            HANDLE.with(|c| c.set(h.0 as isize));
            if log {
                eprintln!("mmcss: {what} ({}) runs as Pro Audio (task {index})", name());
            }
            true
        }
        Err(e) => {
            FAILED.with(|f| f.set(true));
            if log {
                eprintln!("mmcss: {what} ({}) not put in Pro Audio: {e}", name());
            }
            false
        }
    }
}

#[cfg(not(windows))]
pub fn pro_audio_thread(_what: &str) -> bool {
    false
}

/// Takes the calling thread out of the Pro Audio class again. GStreamer's task threads are
/// pooled: one that ran a sound task may run the video's next (a link made anew), and must not
/// take a game's time for it (review 2026-12-05).
#[cfg(windows)]
pub fn pro_audio_leave() {
    use mmcss_state::*;
    FAILED.with(|f| f.set(false));
    let h = HANDLE.with(|c| c.replace(0));
    if h != 0 {
        let _ = unsafe { windows::Win32::System::Threading::AvRevertMmThreadCharacteristics(windows::Win32::Foundation::HANDLE(h as *mut std::ffi::c_void)) };
    }
}

#[cfg(not(windows))]
pub fn pro_audio_leave() {}

/// `pro_audio_thread` for whichever threads push buffers through `pad` (one probe per pad,
/// however often it is asked for). The thread is taken out of the class when its task leaves
/// it (the pipeline's "stream-status" leave, posted from that thread: `leave_on_bus`).
pub fn pro_audio_pad(pad: &gst::Pad, what: &'static str) {
    use gst::prelude::*;
    const MARK: &str = "backseat-pro-audio";
    // SAFETY: the mark is only ever set and read as `bool` here.
    if unsafe { pad.data::<bool>(MARK) }.is_some() {
        return;
    }
    unsafe { pad.set_data(MARK, true) };
    pad.add_probe(gst::PadProbeType::BUFFER | gst::PadProbeType::BUFFER_LIST, move |pad, _| {
        if pro_audio_thread(what) {
            leave_on_bus(pad);
        }
        gst::PadProbeReturn::Ok
    });
}

/// Hooks the bus of the pipeline `pad` is in, once: a task leaving its thread there takes the
/// thread out of the Pro Audio class (a sync handler runs in the thread that posts).
fn leave_on_bus(pad: &gst::Pad) {
    use gst::prelude::*;
    const MARK: &str = "backseat-pro-audio-leave";
    let Some(mut top) = pad.parent_element() else { return };
    while let Some(p) = top.parent().and_then(|p| p.downcast::<gst::Element>().ok()) {
        top = p;
    }
    let Some(bus) = top.bus() else { return };
    // SAFETY: the mark is only ever set and read as `bool` here.
    if unsafe { bus.data::<bool>(MARK) }.is_some() {
        return;
    }
    unsafe { bus.set_data(MARK, true) };
    bus.set_sync_handler(|_, msg| {
        if let gst::MessageView::StreamStatus(s) = msg.view() {
            if s.get().0 == gst::StreamStatusType::Leave {
                pro_audio_leave();
            }
        }
        gst::BusSyncReply::Pass
    });
}

/// CPU time so far, in 100 ns units: this process's (kernel + user), and the whole machine's
/// busy and total (all cores). Only read.
#[cfg(windows)]
pub fn cpu_times() -> Option<(u64, u64, u64)> {
    use windows::Win32::Foundation::FILETIME;
    use windows::Win32::System::Threading::{GetCurrentProcess, GetProcessTimes, GetSystemTimes};
    let v = |f: FILETIME| (u64::from(f.dwHighDateTime) << 32) | u64::from(f.dwLowDateTime);
    let (mut c, mut e, mut k, mut u) = Default::default();
    let (mut si, mut sk, mut su) = Default::default();
    unsafe {
        GetProcessTimes(GetCurrentProcess(), &mut c, &mut e, &mut k, &mut u).ok()?;
        GetSystemTimes(Some(&mut si), Some(&mut sk), Some(&mut su)).ok()?;
    }
    // The system's kernel time includes its idle time.
    let total = v(sk) + v(su);
    Some((v(k) + v(u), total.saturating_sub(v(si)), total))
}

#[cfg(not(windows))]
pub fn cpu_times() -> Option<(u64, u64, u64)> {
    None
}

/// A connected Wi-Fi link's state, for the log: band by channel, standard, signal quality and
/// link rates; no network name or address. None without a connected Wi-Fi adapter. wlanapi.dll
/// is loaded when asked (it is missing on some Windows editions), and only read: nothing about
/// the link is changed.
#[cfg(windows)]
pub fn wifi_report() -> Option<String> {
    use windows::core::{GUID, PCSTR, w};
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::NetworkManagement::WiFi::*;
    use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
    type Open = unsafe extern "system" fn(u32, *const core::ffi::c_void, *mut u32, *mut HANDLE) -> u32;
    type Enum = unsafe extern "system" fn(HANDLE, *const core::ffi::c_void, *mut *mut WLAN_INTERFACE_INFO_LIST) -> u32;
    type Query = unsafe extern "system" fn(HANDLE, *const GUID, WLAN_INTF_OPCODE, *const core::ffi::c_void, *mut u32, *mut *mut core::ffi::c_void, *mut WLAN_OPCODE_VALUE_TYPE) -> u32;
    type Free = unsafe extern "system" fn(*const core::ffi::c_void);
    type Close = unsafe extern "system" fn(HANDLE, *const core::ffi::c_void) -> u32;
    unsafe {
        // Loaded once for the process (each load would add to its reference count).
        static LIB: std::sync::OnceLock<Option<usize>> = std::sync::OnceLock::new();
        let lib = windows::Win32::Foundation::HMODULE((*LIB.get_or_init(|| LoadLibraryW(w!("wlanapi.dll")).ok().map(|m| m.0 as usize)))? as *mut core::ffi::c_void);
        let f = |n: &[u8]| GetProcAddress(lib, PCSTR(n.as_ptr()));
        let open: Open = std::mem::transmute(f(b"WlanOpenHandle\0")?);
        let enum_: Enum = std::mem::transmute(f(b"WlanEnumInterfaces\0")?);
        let query: Query = std::mem::transmute(f(b"WlanQueryInterface\0")?);
        let free: Free = std::mem::transmute(f(b"WlanFreeMemory\0")?);
        let close: Close = std::mem::transmute(f(b"WlanCloseHandle\0")?);
        let (mut ver, mut h) = (0u32, HANDLE::default());
        if open(2, std::ptr::null(), &mut ver, &mut h) != 0 {
            return None;
        }
        let mut list: *mut WLAN_INTERFACE_INFO_LIST = std::ptr::null_mut();
        let mut out = Vec::new();
        if enum_(h, std::ptr::null(), &mut list) == 0 && !list.is_null() {
            let n = (*list).dwNumberOfItems as usize;
            let items = std::slice::from_raw_parts((*list).InterfaceInfo.as_ptr(), n);
            for it in items.iter().filter(|i| i.isState == wlan_interface_state_connected) {
                let (mut size, mut data) = (0u32, std::ptr::null_mut());
                if query(h, &it.InterfaceGuid, wlan_intf_opcode_current_connection, std::ptr::null(), &mut size, &mut data, std::ptr::null_mut()) != 0 || data.is_null() {
                    continue;
                }
                let a = &(*(data as *const WLAN_CONNECTION_ATTRIBUTES)).wlanAssociationAttributes;
                let (q, rx, tx, phy) = (a.wlanSignalQuality, a.ulRxRate / 1000, a.ulTxRate / 1000, a.dot11PhyType.0);
                free(data);
                let (mut size, mut data) = (0u32, std::ptr::null_mut());
                let channel = if query(h, &it.InterfaceGuid, wlan_intf_opcode_channel_number, std::ptr::null(), &mut size, &mut data, std::ptr::null_mut()) == 0 && !data.is_null() {
                    let c = *(data as *const u32);
                    free(data);
                    Some(c)
                } else {
                    None
                };
                let standard = match phy {
                    4 => "802.11a",
                    5 => "802.11b",
                    6 => "802.11g",
                    7 => "802.11n",
                    8 => "802.11ac",
                    10 => "802.11ax",
                    11 => "802.11be",
                    _ => "802.11",
                };
                let band = match channel {
                    Some(c) if c <= 14 => format!("2.4 GHz channel {c}"),
                    Some(c) => format!("5/6 GHz channel {c}"),
                    None => "band ?".into(),
                };
                out.push(format!("Wi-Fi {band}, {standard}, signal {q}%, link {rx} Mbit/s down, {tx} Mbit/s up"));
            }
            free(list as *const _);
        }
        close(h, std::ptr::null());
        (!out.is_empty()).then(|| out.join("; "))
    }
}

#[cfg(not(windows))]
pub fn wifi_report() -> Option<String> {
    None
}

/// While held (a stream, a watch, voice), connected Wi-Fi adapters are asked for Windows'
/// media streaming mode: the driver's low-latency hint (fewer background scans off the channel,
/// which held packets ~130 ms both ways every ~5 min on a viewer's Wi-Fi, 2026-11-29). As
/// Sunshine does: set on our own WLAN handle, so it ends when the last holder goes and the
/// handle closes (Windows undoes it then, also if the app crashes). Set again once a minute
/// (`wifi_refresh`): Windows drops it when the adapter reconnects. Nothing happens without a
/// connected Wi-Fi adapter. STREAMER_NO_WIFI_STREAMING_MODE: never.
pub struct WifiGuard(());

impl WifiGuard {
    pub fn hold() -> Self {
        let mut g = WIFI.lock().unwrap();
        g.0 += 1;
        if g.0 == 1 {
            g.1 = wifi_streaming_open();
        }
        WifiGuard(())
    }
}

impl Drop for WifiGuard {
    fn drop(&mut self) {
        let mut g = WIFI.lock().unwrap();
        g.0 = g.0.saturating_sub(1);
        if g.0 == 0 {
            if let Some(h) = g.1.take() {
                wifi_streaming_close(h);
            }
        }
    }
}

/// Holders, and the WLAN handle the mode is set on (as a number).
static WIFI: std::sync::Mutex<(u32, Option<usize>)> = std::sync::Mutex::new((0, None));

/// Sets the mode again on our handle while anyone holds it (after a reconnect Windows dropped
/// it). Called from the minute logs.
pub fn wifi_refresh() {
    let g = WIFI.lock().unwrap();
    if let Some(h) = g.1 {
        wifi_streaming_set(h, false);
    }
}

#[cfg(windows)]
mod wlan {
    use windows::core::{GUID, PCSTR, w};
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::NetworkManagement::WiFi::*;
    use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
    pub type Open = unsafe extern "system" fn(u32, *const core::ffi::c_void, *mut u32, *mut HANDLE) -> u32;
    pub type Enum = unsafe extern "system" fn(HANDLE, *const core::ffi::c_void, *mut *mut WLAN_INTERFACE_INFO_LIST) -> u32;
    pub type Set = unsafe extern "system" fn(HANDLE, *const GUID, WLAN_INTF_OPCODE, u32, *const core::ffi::c_void, *const core::ffi::c_void) -> u32;
    pub type Free = unsafe extern "system" fn(*const core::ffi::c_void);
    pub type Close = unsafe extern "system" fn(HANDLE, *const core::ffi::c_void) -> u32;
    pub struct Api {
        pub open: Open,
        pub enum_: Enum,
        pub set: Set,
        pub free: Free,
        pub close: Close,
    }
    /// wlanapi.dll's functions, loaded once (it is missing on some Windows editions).
    pub fn api() -> Option<&'static Api> {
        static API: std::sync::OnceLock<Option<Api>> = std::sync::OnceLock::new();
        API.get_or_init(|| unsafe {
            let lib = LoadLibraryW(w!("wlanapi.dll")).ok()?;
            let f = |n: &[u8]| GetProcAddress(lib, PCSTR(n.as_ptr()));
            Some(Api {
                open: std::mem::transmute(f(b"WlanOpenHandle\0")?),
                enum_: std::mem::transmute(f(b"WlanEnumInterfaces\0")?),
                set: std::mem::transmute(f(b"WlanSetInterface\0")?),
                free: std::mem::transmute(f(b"WlanFreeMemory\0")?),
                close: std::mem::transmute(f(b"WlanCloseHandle\0")?),
            })
        })
        .as_ref()
    }
    /// Connected interfaces' ids.
    pub fn connected(a: &Api, h: HANDLE) -> Vec<GUID> {
        let mut out = Vec::new();
        unsafe {
            let mut list: *mut WLAN_INTERFACE_INFO_LIST = std::ptr::null_mut();
            if (a.enum_)(h, std::ptr::null(), &mut list) == 0 && !list.is_null() {
                let n = (*list).dwNumberOfItems as usize;
                for it in std::slice::from_raw_parts((*list).InterfaceInfo.as_ptr(), n) {
                    if it.isState == wlan_interface_state_connected {
                        out.push(it.InterfaceGuid);
                    }
                }
                (a.free)(list as *const _);
            }
        }
        out
    }
}

/// Opens our WLAN handle and sets the mode on connected adapters; None when there is nothing
/// to do (switched off, no wlanapi, no connected Wi-Fi: then no handle is kept).
#[cfg(windows)]
fn wifi_streaming_open() -> Option<usize> {
    if std::env::var_os("STREAMER_NO_WIFI_STREAMING_MODE").is_some() {
        return None;
    }
    let a = wlan::api()?;
    let (mut ver, mut h) = (0u32, windows::Win32::Foundation::HANDLE::default());
    if unsafe { (a.open)(2, std::ptr::null(), &mut ver, &mut h) } != 0 {
        return None;
    }
    if wlan::connected(a, h).is_empty() {
        unsafe { (a.close)(h, std::ptr::null()) };
        return None;
    }
    let n = h.0 as usize;
    wifi_streaming_set(n, true);
    Some(n)
}

#[cfg(windows)]
fn wifi_streaming_set(h: usize, log: bool) {
    use windows::Win32::NetworkManagement::WiFi::wlan_intf_opcode_media_streaming_mode;
    let Some(a) = wlan::api() else { return };
    let h = windows::Win32::Foundation::HANDLE(h as *mut core::ffi::c_void);
    let on: u32 = 1;
    for id in wlan::connected(a, h) {
        let r = unsafe { (a.set)(h, &id, wlan_intf_opcode_media_streaming_mode, 4, &on as *const u32 as *const _, std::ptr::null()) };
        if log {
            if r == 0 {
                eprintln!("net: Wi-Fi media streaming mode on (low latency, fewer background scans)");
            } else {
                eprintln!("net: Wi-Fi media streaming mode refused (error {r})");
            }
        }
    }
}

#[cfg(windows)]
fn wifi_streaming_close(h: usize) {
    if let Some(a) = wlan::api() {
        unsafe { (a.close)(windows::Win32::Foundation::HANDLE(h as *mut core::ffi::c_void), std::ptr::null()) };
        eprintln!("net: Wi-Fi media streaming mode off (handle closed)");
    }
}

#[cfg(not(windows))]
fn wifi_streaming_open() -> Option<usize> {
    None
}

#[cfg(not(windows))]
fn wifi_streaming_set(_: usize, _: bool) {}

#[cfg(not(windows))]
fn wifi_streaming_close(_: usize) {}

#[cfg(all(test, windows))]
mod adapter_tests {
    #[test]
    fn lists_virtual_adapters_without_crashing() {
        let t = std::time::Instant::now();
        let a = super::virtual_adapter_addresses();
        eprintln!("virtual adapter addresses: {a:?} in {:?}", t.elapsed());
    }
}

/// The user's Downloads folder (where they moved it, if they did).
#[cfg(windows)]
pub fn downloads_dir() -> Option<std::path::PathBuf> {
    use windows::Win32::UI::Shell::{FOLDERID_Downloads, SHGetKnownFolderPath, KF_FLAG_DEFAULT};
    unsafe {
        let p = SHGetKnownFolderPath(&FOLDERID_Downloads, KF_FLAG_DEFAULT, None).ok()?;
        let s = p.to_string().ok();
        windows::Win32::System::Com::CoTaskMemFree(Some(p.0 as *const _));
        s.map(Into::into)
    }
}

#[cfg(not(windows))]
pub fn downloads_dir() -> Option<std::path::PathBuf> {
    Some(std::path::PathBuf::from(std::env::var_os("HOME")?).join("Downloads"))
}

/// How long ago the last key or mouse input was, in the whole of Windows.
#[cfg(windows)]
pub fn since_input() -> std::time::Duration {
    use windows::Win32::System::SystemInformation::GetTickCount;
    use windows::Win32::UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO};
    let mut i = LASTINPUTINFO { cbSize: std::mem::size_of::<LASTINPUTINFO>() as u32, dwTime: 0 };
    unsafe {
        if !GetLastInputInfo(&mut i).as_bool() {
            return std::time::Duration::ZERO;
        }
        // Both wrap every 49.7 days.
        std::time::Duration::from_millis(GetTickCount().wrapping_sub(i.dwTime) as u64)
    }
}

/// The window in front is one of this program's.
#[cfg(windows)]
pub fn in_front() -> bool {
    use windows::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId};
    let mut pid = 0;
    unsafe { GetWindowThreadProcessId(GetForegroundWindow(), Some(&mut pid)) };
    pid == std::process::id()
}

/// The screen is locked (Win+L).
#[cfg(windows)]
pub fn screen_locked() -> bool {
    use windows::Win32::System::RemoteDesktop::*;
    let mut buf = windows::core::PWSTR::null();
    let mut len = 0u32;
    unsafe {
        if WTSQuerySessionInformationW(None, WTS_CURRENT_SESSION, WTSSessionInfoEx, &mut buf, &mut len).is_err() || buf.is_null() {
            return false;
        }
        let locked = len as usize >= std::mem::size_of::<WTSINFOEXW>() && {
            let info = &*(buf.0 as *const WTSINFOEXW);
            info.Level == 1 && info.Data.WTSInfoExLevel1.SessionFlags as u32 == WTS_SESSIONSTATE_LOCK
        };
        WTSFreeMemory(buf.0 as _);
        locked
    }
}

/// A gamepad's button, trigger or stick is held right now (Windows does not count gamepads as
/// input). Sticks past a wide dead zone only: a worn one that drifts is nobody playing. Xbox
/// gamepads and those that act as one; others are not seen.
#[cfg(windows)]
pub fn gamepad_in_use() -> bool {
    use windows::Win32::UI::Input::XboxController::*;
    (0..4).any(|i| {
        let mut s = XINPUT_STATE::default();
        if unsafe { XInputGetState(i, &mut s) } != 0 {
            return false;
        }
        let g = s.Gamepad;
        let stick = |v: i16| (v as i32).abs() > 12000;
        g.wButtons.0 != 0 || g.bLeftTrigger > 60 || g.bRightTrigger > 60 || [g.sThumbLX, g.sThumbLY, g.sThumbRX, g.sThumbRY].into_iter().any(stick)
    })
}

#[cfg(not(windows))]
pub fn since_input() -> std::time::Duration {
    std::time::Duration::ZERO
}
#[cfg(not(windows))]
pub fn in_front() -> bool {
    true
}
#[cfg(not(windows))]
pub fn screen_locked() -> bool {
    false
}
#[cfg(not(windows))]
pub fn gamepad_in_use() -> bool {
    false
}

#[cfg(all(test, windows))]
mod idle_tests {
    /// By hand, at an unlocked computer: what Windows really says, and how long asking takes.
    #[test]
    #[ignore]
    fn real_idle() {
        let at = std::time::Instant::now();
        let (input, locked, pad) = (super::since_input(), super::screen_locked(), super::gamepad_in_use());
        println!("input {input:?} ago, locked {locked}, gamepad {pad}, asked in {:?}", at.elapsed());
        assert!(!locked);
    }
}

#[cfg(test)]
mod encoder_tests {
    use super::*;

    #[test]
    fn only_a_failed_encoder_is_tried_again_and_not_at_once() {
        let at = std::time::Instant::now();
        let later = at + TRY_AGAIN;
        assert!(to_try_again(Some((Some(false), at)), later));
        assert!(!to_try_again(Some((Some(false), at)), at + TRY_AGAIN / 2));
        assert!(!to_try_again(Some((Some(true), at)), later));
        assert!(to_try_again(Some((None, at)), later));
        assert!(!to_try_again(None, later));
    }

    #[test]
    fn a_codec_not_tried_yet_stays_on_offer() {
        // AV1 works, no encoder does H.265, H.264's second one has not answered.
        let known = |name: &str| match name {
            "nvd3d11av1enc" => Some(true),
            "amfh264enc" | "qsvh264enc" | "amfav1enc" | "qsvav1enc" => None,
            _ => Some(false),
        };
        assert_eq!(maybe_encodable(known), [Codec::Av1, Codec::H264]);
        assert_eq!(maybe_encodable(|_| Some(false)).len(), 3);
    }

    #[test]
    fn a_try_without_an_answer_takes_nothing_back() {
        let name = "test-kept-enc";
        keep_answer(name, None);
        assert_eq!(known(name), None);
        keep_answer(name, Some(true));
        keep_answer(name, None);
        assert_eq!(known(name), Some(true));
        keep_answer(name, Some(false));
        assert_eq!(known(name), Some(false));
    }

    #[test]
    fn a_slow_encoder_is_not_one_that_does_not_work() {
        let name = "test-slow-enc";
        let short = std::time::Duration::from_millis(50);
        let long = std::time::Duration::from_secs(60);
        let (go, wait) = std::sync::mpsc::channel::<()>();
        assert_eq!(shared_try(name, short, move || wait.recv().ok().map(|_| true)), None, "not answered yet");
        assert_eq!(WORKS.lock().unwrap().get(name).map(|w| w.0), Some(None), "and nothing else is said of it");
        // Whoever asks next waits for the same try.
        let next = std::thread::spawn(move || shared_try("test-slow-enc", long, || unreachable!("a second try")));
        std::thread::sleep(short);
        go.send(()).unwrap();
        assert_eq!(next.join().unwrap(), Some(true));
        assert_eq!(known(name), Some(true));
    }

    #[test]
    fn stuck_encoders_of_a_codec_cost_a_stream_s_start_one_wait() {
        let limit = std::time::Duration::from_millis(50);
        let waited = std::cell::Cell::new(std::time::Duration::ZERO);
        let encoders = ["test-stuck-1-enc", "test-stuck-2-enc"].map(|n| (n.to_string(), EncoderKind::Nvenc)).to_vec();
        assert!(!one_works_now(encoders, limit, |_, left| {
            waited.set(waited.get() + left);
            std::thread::sleep(left);
            None
        }));
        assert!(waited.get() <= limit, "{:?}", waited.get());
    }

    #[test]
    fn a_late_encoder_is_waited_for_if_no_other_works() {
        let names = ["test-late-1-enc", "test-late-2-enc"].map(String::from);
        let long = std::time::Duration::from_secs(60);
        let (go, wait) = std::sync::mpsc::channel::<()>();
        let (_stuck, never) = std::sync::mpsc::channel::<()>();
        assert_eq!(shared_try(&names[0], std::time::Duration::ZERO, move || never.recv().ok().map(|_| true)), None);
        assert_eq!(shared_try(&names[1], std::time::Duration::ZERO, move || wait.recv().ok().map(|_| true)), None);
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(50));
            go.send(()).unwrap();
        });
        let at = std::time::Instant::now();
        wait_for_one(&names, long);
        assert_eq!(known(&names[1]), Some(true));
        assert!(at.elapsed() < long, "not longer than that one takes");
        // Nothing is being tried: no wait at all.
        wait_for_one(&["test-never-tried-enc".to_string()], long);
        assert!(at.elapsed() < long);
    }

    #[test]
    fn work_that_never_ends_is_not_waited_for() {
        let (_keep, stuck) = std::sync::mpsc::channel::<()>();
        let at = std::time::Instant::now();
        assert_eq!(answer_within(std::time::Duration::from_millis(100), move || stuck.recv().is_ok()), None);
        assert!(at.elapsed() < std::time::Duration::from_secs(60));
        assert_eq!(answer_within(std::time::Duration::from_secs(60), || 7), Some(7));
    }
}

#[cfg(test)]
mod calls_tests {
    /// The modules made for calls into Windows: asking it for things, and drawing the video.
    const MADE_FOR_IT: [&str; 14] = ["platform.rs", "process.rs", "wait.rs", "audio_apps.rs", "crash.rs", "instance.rs", "thumbs.rs", "present.rs", "overlay.rs", "badge.rs", "chatover.rs", "controls.rs", "loader.rs", "scaler.rs"];

    /// What calls Windows in `text`, but comments and lines marked as a test's own.
    fn found(text: &str) -> Vec<&str> {
        let calls = [concat!("windows", "::"), concat!("extern ", "\"system\"")];
        text.lines().filter(|l| !l.trim_start().starts_with("//") && !l.ends_with("// windows: a test's own") && calls.iter().any(|c| l.contains(c))).collect()
    }

    #[test]
    fn windows_is_called_in_its_own_modules_only() {
        let crates = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
        // (`app-gpui` has a test of its own.)
        let mut look: Vec<_> = std::fs::read_dir(crates).unwrap().map(|e| e.unwrap().path().join("src")).filter(|p| p.is_dir() && !p.starts_with(crates.join("app-gpui"))).collect();
        let (mut others, mut made) = (0, 0);
        while let Some(dir) = look.pop() {
            for p in std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().path()) {
                if p.is_dir() {
                    look.push(p);
                } else if p.extension().is_some_and(|x| x == "rs") {
                    let text = std::fs::read_to_string(&p).unwrap();
                    if p.starts_with(crates.join("media")) && MADE_FOR_IT.iter().any(|m| p.ends_with(m)) {
                        made += 1;
                        assert!(!found(&text).is_empty(), "{} calls Windows no more: off the list", p.display());
                    } else {
                        others += 1;
                        assert_eq!(found(&text), Vec::<&str>::new(), "{}: ask through media::platform", p.display());
                    }
                }
            }
        }
        assert_eq!(made, MADE_FOR_IT.len());
        assert!(others > 40);
    }
}
