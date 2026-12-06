//! Log file for the installed app. Started from a shortcut, the app has no stderr, so its
//! messages and GStreamer's warnings would be lost. `start` points stderr at a pipe whose
//! reader writes lines, with a time stamp, to `%LOCALAPPDATA%\Backseat\logs`. The newest
//! few files are kept, each is capped, and credentials in URLs (`user:pass@`) are masked.

use std::path::PathBuf;

/// Files kept, the new one included.
pub const KEEP: usize = 5;
/// Bytes written to one file at most; the rest of that run is dropped.
pub const MAX_BYTES: u64 = 20 * 1024 * 1024;

pub fn dir() -> PathBuf {
    std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
        .join("Backseat")
        .join("logs")
}

/// The newest log files and crash records in one `.tar.gz` at `out`, to send to someone on
/// purpose (Settings, developer mode): `logs/` (the newest 3) and `crashes/` (the newest 5).
/// Its size. STREAMER_DEBUG_LOGS_EMPTY: nothing in it (the gate's spoiled variant).
pub fn bundle(out: &std::path::Path) -> std::io::Result<u64> {
    fn add<W: std::io::Write>(tar: &mut tar::Builder<W>, dir: PathBuf, prefix: &str, newest: usize) -> std::io::Result<()> {
        // Finished files only (a diagnostic recording is written as .tmp, then renamed).
        let mut files: Vec<std::fs::DirEntry> = std::fs::read_dir(dir).into_iter().flatten().flatten().filter(|e| e.path().is_file() && e.path().extension().is_none_or(|x| x != "tmp")).collect();
        files.sort_by_key(|e| std::cmp::Reverse(e.metadata().and_then(|m| m.modified()).ok()));
        for e in files.into_iter().take(newest) {
            let r = tar.append_path_with_name(e.path(), format!("{prefix}/{}", e.file_name().to_string_lossy()));
            // A recording deleted meanwhile (a new one started) is left out, not the whole bundle
            // (review 2026-12-05); the logs and crash records stop it as before.
            if r.is_err() && prefix != "diag" {
                r?;
            }
        }
        Ok(())
    }
    if let Some(d) = out.parent() {
        std::fs::create_dir_all(d)?;
    }
    let gz = flate2::write::GzEncoder::new(std::fs::File::create(out)?, flate2::Compression::default());
    let mut tar = tar::Builder::new(gz);
    if std::env::var_os("STREAMER_DEBUG_LOGS_EMPTY").is_none() {
        add(&mut tar, dir(), "logs", 3)?;
        add(&mut tar, crate::crash::dir(), "crashes", 5)?;
        // The last diagnostic recording (its files: `diagrec`, which keeps only the newest), only
        // when made within a day: it holds all the speakers played, and older ones went out with
        // any later bundle (review 2026-12-05).
        let fresh = std::fs::read_dir(crate::diagrec::dir())
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|e| e.metadata().and_then(|m| m.modified()).ok())
            .any(|t| t.elapsed().is_ok_and(|a| a < std::time::Duration::from_secs(24 * 3600)));
        if fresh {
            add(&mut tar, crate::diagrec::dir(), "diag", 3)?;
        }
    }
    tar.into_inner()?.finish()?;
    Ok(std::fs::metadata(out)?.len())
}

/// Masks the user and password in every `scheme://user:pass@host`.
pub fn redact(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut rest = line;
    while let Some(i) = rest.find("://") {
        let (head, tail) = rest.split_at(i + 3);
        out.push_str(head);
        let end = tail.find(|c: char| c.is_whitespace() || c == '/' || c == '"' || c == '\'').unwrap_or(tail.len());
        match tail[..end].rfind('@') {
            Some(at) if at > 0 => {
                out.push_str("***");
                rest = &tail[at..];
            }
            _ => rest = tail,
        }
    }
    out.push_str(rest);
    out
}

/// "HH:MM:SS.mmm" UTC.
pub(crate) fn stamp() -> String {
    let d = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
    let s = d.as_secs();
    format!("{:02}:{:02}:{:02}.{:03}", s / 3600 % 24, s / 60 % 60, s % 60, d.subsec_millis())
}

/// "YYYYMMDD-HHMMSS" UTC, sortable.
fn file_stamp() -> String {
    let s = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_secs() as i64;
    let (days, secs) = (s.div_euclid(86_400), s.rem_euclid(86_400));
    // Civil date from days since 1970-01-01 (Howard Hinnant's algorithm).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!("{year:04}{month:02}{day:02}-{:02}{:02}{:02}", secs / 3600, secs / 60 % 60, secs % 60)
}

/// Deletes the oldest log files so that, with the one about to be made, `KEEP` remain.
fn rotate(dir: &std::path::Path) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    let mut logs: Vec<PathBuf> = rd
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.starts_with("backseat-") && n.ends_with(".log")))
        .collect();
    logs.sort();
    let extra = logs.len().saturating_sub(KEEP - 1);
    for p in logs.into_iter().take(extra) {
        let _ = std::fs::remove_file(p);
    }
}

/// Starts the log file when stderr goes nowhere (or `STREAMER_LOG_TO_FILE` is set) and
/// returns its path. Call first thing in `main`, before other threads start.
#[cfg(windows)]
pub fn start() -> Option<PathBuf> {
    use std::io::{Read, Write};
    use std::os::windows::io::FromRawHandle;
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::System::Console::{GetStdHandle, SetStdHandle, STD_ERROR_HANDLE, STD_OUTPUT_HANDLE};
    use windows::Win32::System::Pipes::CreatePipe;

    let attached = unsafe { GetStdHandle(STD_ERROR_HANDLE) }.is_ok_and(|h| !h.is_invalid() && !h.0.is_null());
    if attached && std::env::var_os("STREAMER_LOG_TO_FILE").is_none() {
        return None;
    }
    let dir = dir();
    std::fs::create_dir_all(&dir).ok()?;
    rotate(&dir);
    let path = dir.join(format!("backseat-{}.log", file_stamp()));
    // Appending: a crash record (`crash`) writes to the end through its own handle.
    let mut file = std::fs::OpenOptions::new().create(true).append(true).open(&path).ok()?;
    let (mut r, mut w) = (HANDLE::default(), HANDLE::default());
    unsafe { CreatePipe(&mut r, &mut w, None, 64 * 1024) }.ok()?;
    unsafe {
        SetStdHandle(STD_ERROR_HANDLE, w).ok()?;
        let _ = SetStdHandle(STD_OUTPUT_HANDLE, w);
    }
    let mut pipe = unsafe { std::fs::File::from_raw_handle(r.0) };
    let _ = writeln!(file, "Backseat {} log, times UTC, started {}", env!("CARGO_PKG_VERSION"), file_stamp());
    std::thread::Builder::new()
        .name("logfile".into())
        .spawn(move || {
            let mut written = 0u64;
            let mut pending = Vec::new();
            let mut buf = [0u8; 8192];
            loop {
                let n = match pipe.read(&mut buf) {
                    Ok(0) | Err(_) => return,
                    Ok(n) => n,
                };
                pending.extend_from_slice(&buf[..n]);
                while let Some(i) = pending.iter().position(|&b| b == b'\n') {
                    let raw: Vec<u8> = pending.drain(..=i).collect();
                    if written >= MAX_BYTES {
                        continue;
                    }
                    let text = String::from_utf8_lossy(&raw);
                    let line = format!("{} {}\n", stamp(), redact(text.trim_end()));
                    written += line.len() as u64;
                    if written >= MAX_BYTES {
                        let _ = writeln!(file, "{} log limit of {} MB reached; the rest of this run is not written", stamp(), MAX_BYTES >> 20);
                    } else {
                        let _ = file.write_all(line.as_bytes());
                    }
                }
                let _ = file.flush();
            }
        })
        .ok()?;
    Some(path)
}

#[cfg(not(windows))]
pub fn start() -> Option<PathBuf> {
    None
}

/// GStreamer prints its own messages with the C runtime, which has no stderr in a
/// windowed app. Unless GST_DEBUG asks for something else, route its warnings and errors
/// through ours. Call after `media::init`.
pub fn gst_warnings() {
    if std::env::var_os("GST_DEBUG").is_some() {
        return;
    }
    gst::log::remove_default_log_function();
    gst::log::set_default_threshold(gst::DebugLevel::Warning);
    HOOKED.store(true, std::sync::atomic::Ordering::Relaxed);
    let all = std::env::var_os("STREAMER_LOG_ALL").is_some();
    gst::log::add_log_function(move |cat, level, _file, _func, _line, obj, msg| {
        if level > gst::DebugLevel::Warning {
            return;
        }
        let what = obj.map(|o| o.to_string()).unwrap_or_default();
        let text = msg.get().map(|m| m.to_string()).unwrap_or_default();
        // Counted before any limit: the sound output's breaks, told once a minute by the viewer.
        if text.starts_with("Unexpected discontinuity in audio timestamps") {
            OUT_RESYNCS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        } else if text.starts_with("encountered timestamp discontinuity") {
            RESAMPLE_BREAKS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }
        if !all && known_harmless(cat.name(), &text) {
            let n = HIDDEN.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
            // A count now and then, so the log still says they happened.
            if n == 1 || n % 100 == 0 {
                eprintln!("gst: {n} known harmless warnings hidden so far (STREAMER_LOG_ALL=1 shows them)");
            }
            return;
        }
        if limited(cat.name(), &text) {
            return;
        }
        eprintln!("gst {level:?} {} {what}: {text}", cat.name());
    });
}

static HIDDEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static OUT_RESYNCS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static RESAMPLE_BREAKS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static HOOKED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Since the last call, in the whole process: how often a sound output resynced on a jump in
/// its timestamps, and how often a resampler before one broke its timing (each a cut).
/// Counted only where our GStreamer warning hook runs (the app), else None.
pub fn take_output_breaks() -> Option<(u64, u64)> {
    use std::sync::atomic::Ordering::Relaxed;
    HOOKED.load(Relaxed).then(|| (OUT_RESYNCS.swap(0, Relaxed), RESAMPLE_BREAKS.swap(0, Relaxed)))
}

/// At most 3 lines a minute of one warning (was 10: an AV1 stream's loss warnings were most of a log) (its category and first 40 characters with the
/// numbers left out: a drift or skew value changes every time); the rest are counted and the
/// count is told with the first line of the next minute. STREAMER_DEBUG_LIMIT_BY_TEXT: the
/// whole text as it is, numbers too (the spoiled variant: nothing was limited).
fn limited(category: &str, text: &str) -> bool {
    use std::collections::HashMap;
    static SEEN: std::sync::Mutex<Option<HashMap<String, (std::time::Instant, u32, u64)>>> = std::sync::Mutex::new(None);
    let words: String = if std::env::var_os("STREAMER_DEBUG_LIMIT_BY_TEXT").is_some() {
        text.to_string()
    } else {
        text.chars().filter(|c| !c.is_ascii_digit() && !"+-:.".contains(*c)).take(40).collect()
    };
    let key = format!("{category} {words}");
    let mut g = SEEN.lock().unwrap();
    let map = g.get_or_insert_with(HashMap::new);
    // Many different warnings over a long run: those quiet for a minute go.
    if map.len() > 256 {
        map.retain(|_, v| v.0.elapsed() < std::time::Duration::from_secs(60));
    }
    let e = map.entry(key.clone()).or_insert((std::time::Instant::now(), 0, 0));
    if e.0.elapsed() >= std::time::Duration::from_secs(60) {
        if e.2 > 0 {
            eprintln!("gst: {} more of \"{key}\" in the last minute, not shown", e.2);
        }
        *e = (std::time::Instant::now(), 0, 0);
    }
    e.1 += 1;
    if e.1 > 3 {
        e.2 += 1;
        return true;
    }
    false
}

/// GStreamer warnings that come with normal operation and say nothing about a fault: start-up
/// probes, a WebRTC session before its first packet, live sources settling. Seen in every
/// healthy session's log (2026-11-07), hundreds of lines a day; hidden so real ones stand out.
fn known_harmless(category: &str, text: &str) -> bool {
    const KNOWN: &[(&str, &str)] = &[
        // Device probes at start: no CUDA runtime compiler, no D3D11 video interface on a
        // presentation-only device.
        ("cudanvrtc", "Could not open nvrtc library"),
        ("d3d11device", "No such interface supported"),
        // A WebRTC session before media flows.
        ("webrtctransportsendbin", "did not really configure latency"),
        ("webrtcbin", "failed to match fec decoder"),
        ("rtpsession", "without knowing configured latency"),
        ("rtpsession", "can not generate RTCP"),
        ("rtpsession", "generated empty RTCP messages"),
        ("rtpsession", "Don't have a clock yet"),
        ("rtpsource", "running time not set"),
        ("GST_PADS", "could not send sticky events"),
        // A window that did not change for a while. (The jitter buffer's skew resets and the
        // audio device's drift corrections and discontinuities are shown since 0.2.23: they
        // may be what makes sound crackle; repeats are limited by `limited`.)
        ("d3d11screencapturesrc", "Got expected error, try again"),
        ("d3d11screencapturesrc", "No frame available"),
        // Loopback capture has no per-session volume control (it is not a microphone).
        ("wasapi2ringbuffer", "ISimpleAudioVolume"),
        ("wasapi2ringbuffer", "WASAPI call failed"),
        ("wasapi2", "WASAPI call failed"),
    ];
    KNOWN.iter().any(|(c, t)| category == *c && text.contains(t))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn masks_credentials_only() {
        assert_eq!(redact("turn://alice:s3cret@turn.example.org:3478 x"), "turn://***@turn.example.org:3478 x");
        assert_eq!(redact("wss://host.example/ws?a=b"), "wss://host.example/ws?a=b");
        assert_eq!(redact("a ws://u:p@h/ws and turns://x:y@z:5349"), "a ws://***@h/ws and turns://***@z:5349");
        assert_eq!(redact("mail me@example.org"), "mail me@example.org");
        assert_eq!(redact("ws://h/path@x"), "ws://h/path@x");
    }

    #[test]
    fn harmless_list_matches_category_and_text() {
        assert!(known_harmless("d3d11screencapturesrc", "Got expected error, try again"));
        assert!(!known_harmless("d3d11screencapturesrc", "something else"));
        assert!(!known_harmless("rtpbasedepay2", "Got expected error, try again"));
        // Shown since 0.2.23: they may be what makes sound crackle.
        assert!(!known_harmless("rtpjitterbuffer", "delta - skew: 0:00:02.6 too big, reset skew"));
        assert!(!known_harmless("audiobasesink", "correct clock skew 0:00:00.020 > 0:00:00.020"));
        assert!(!known_harmless("audiobasesink", "Unexpected discontinuity in audio timestamps of +0:00:00.040"));
    }

    /// The 4th line of one warning within a minute is held back, a different one is not.
    #[test]
    fn repeats_are_limited() {
        for _ in 0..3 {
            assert!(!limited("testcat", "the same warning"));
        }
        assert!(limited("testcat", "the same warning"));
        assert!(!limited("testcat", "another warning"));
        // A changing number is the same warning. Spoiled: STREAMER_DEBUG_LIMIT_BY_TEXT.
        for i in 0..3 {
            assert!(!limited("skewcat", &format!("correct clock skew +0:00:00.0{i}0 > 0:00:00.020")));
        }
        assert!(limited("skewcat", "correct clock skew +0:00:00.093 > 0:00:00.020"), "a new number escaped the limit");
    }

    #[test]
    fn file_stamp_is_a_date() {
        let s = file_stamp();
        assert_eq!(s.len(), 15, "{s}");
        assert!(s.starts_with("20"), "{s}");
    }
}
