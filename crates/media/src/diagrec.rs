//! A diagnostic recording of what we play, for a crackle heard on one machine (2026-12-05: a
//! listener heard ~2 ms of near silence every 10 ms; our path did not show it on another
//! machine). Three taps at once, `SECS` long, mono 48 kHz WAVs in `dir()`:
//!   mixer   what our mixer hands to the speakers' branch (before conversion and the device),
//!   process what this process gave Windows (process loopback),
//!   device  what the speakers' device plays in all (endpoint loopback: every program's sound).
//! The first tap with the holes shows where they come from. Each file's 10 ms fold (`fold`)
//! is said in the log too, so the log alone tells it.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use gst::prelude::*;

pub const SECS: u64 = 30;
const RATE: u32 = 48_000;

/// Where the recordings go: next to the logs, in `diag` (sent with them: `logfile::bundle`).
pub fn dir() -> PathBuf {
    crate::logfile::dir().parent().map(|p| p.join("diag")).unwrap_or_else(|| PathBuf::from("diag"))
}

static RUNNING: Mutex<Option<Instant>> = Mutex::new(None);
static LAST: Mutex<Option<Result<String, String>>> = Mutex::new(None);

/// Seconds left of a recording running now, if any.
pub fn running() -> Option<u64> {
    RUNNING.lock().unwrap().map(|t| SECS.saturating_sub(t.elapsed().as_secs()))
}

/// How the last recording in this run ended, if one did.
pub fn last() -> Option<Result<String, String>> {
    LAST.lock().unwrap().clone()
}

/// Clears `RUNNING` however the recording ends (a panic in it too: the button stayed off).
struct RunningGuard;

impl Drop for RunningGuard {
    fn drop(&mut self) {
        if let Ok(mut r) = RUNNING.lock() {
            *r = None;
        }
    }
}

/// Starts the three recordings (returns at once); `done` gets the result line when they end.
/// A failure to start is kept as the last result too (the settings show it).
pub fn start(done: impl FnOnce(Result<String, String>) + Send + 'static) -> Result<(), String> {
    {
        let mut r = RUNNING.lock().unwrap();
        if r.is_some() {
            return Err("a recording runs already".into());
        }
        *r = Some(Instant::now());
    }
    let guard = RunningGuard;
    let failed = |e: String| {
        *LAST.lock().unwrap() = Some(Err(e.clone()));
        Err(e)
    };
    let stamp = chrono_stamp();
    let d = dir();
    if let Err(e) = std::fs::create_dir_all(&d) {
        return failed(e.to_string());
    }
    // Only the newest recording is kept: each holds 30 s of all the speakers played (review
    // 2026-12-05: older ones stayed for good and went with any later bundle of the logs).
    for e in std::fs::read_dir(&d).into_iter().flatten().flatten() {
        if e.file_name().to_string_lossy().starts_with("diag-") {
            let _ = std::fs::remove_file(e.path());
        }
    }
    let spawned = std::thread::Builder::new().name("diag-record".into()).spawn(move || {
        let _guard = guard;
        let r = record_all(&d, &stamp);
        match &r {
            Ok(s) => eprintln!("diag recording: {s}"),
            Err(e) => eprintln!("diag recording: failed: {e}"),
        }
        *LAST.lock().unwrap() = Some(r.clone());
        drop(_guard);
        done(r);
    });
    match spawned {
        Ok(_) => Ok(()),
        // The guard went with the closure and is dropped: RUNNING is clear.
        Err(e) => failed(e.to_string()),
    }
}

fn record_all(d: &std::path::Path, stamp: &str) -> Result<String, String> {
    let until = Instant::now() + Duration::from_secs(SECS);
    let mixer = crate::playback::tap_mixer(Duration::from_secs(SECS));
    let process = loopback(Some(std::process::id()));
    let device = loopback(None);
    let mut lines = vec![];
    let mut files = 0;
    // A file that cannot be written is said, and the rest still end and are written (an early
    // return left the loopbacks running, review 2026-12-05).
    let mut write = |name: &str, samples: &[i16], lines: &mut Vec<String>| {
        let p = d.join(format!("diag-{stamp}-{name}.wav"));
        match write_wav(&p, samples) {
            Ok(()) => {
                files += 1;
                let (n, longest) = dropouts(samples);
                lines.push(format!("{name} {}, dropouts {n} (longest {:.1} ms)", fold(samples), longest as f64 / 48.0));
            }
            Err(e) => lines.push(format!("{name}: not written: {e}")),
        }
    };
    // The mixer tap: in memory (stereo S16 -> left), written here; no longer than the others.
    match mixer {
        Ok(rx) => match rx.recv_timeout(until.saturating_duration_since(Instant::now()) + Duration::from_secs(2)) {
            Ok(samples) => write("mixer", &samples, &mut lines),
            Err(_) => lines.push("mixer: nothing came".into()),
        },
        Err(e) => lines.push(format!("mixer: {e}")),
    }
    for (name, r) in [("process", process), ("device", device)] {
        match r.and_then(|h| h.finish(until)) {
            Ok((samples, what)) => {
                write(name, &samples, &mut lines);
                if let Some(w) = what {
                    lines.push(format!("{name} was {w}"));
                }
            }
            Err(e) => lines.push(format!("{name}: {e}")),
        }
    }
    let line = lines.join("; ");
    if files == 0 {
        return Err(line);
    }
    Ok(format!("{files} files in {} ({line})", d.display()))
}

/// A loopback capture (`pid`: that process tree; None: the default speakers' whole mix) running
/// for `SECS`, mono S16 48 kHz.
struct Capture {
    pipeline: gst::Pipeline,
    samples: Arc<Mutex<Vec<i16>>>,
    /// What it records, for the log (the device's name).
    what: Option<String>,
}

impl Capture {
    /// Ends at `until` (all three taps end together: each waiting its own `SECS` after the
    /// mixer's took 90 s in all, review of the gate 2026-12-05).
    fn finish(self, until: Instant) -> Result<(Vec<i16>, Option<String>), String> {
        std::thread::sleep(until.saturating_duration_since(Instant::now()));
        let _ = self.pipeline.set_state(gst::State::Null);
        let s = std::mem::take(&mut *self.samples.lock().unwrap());
        if s.is_empty() {
            return Err("no sound captured".into());
        }
        Ok((s, self.what.clone()))
    }
}

impl Drop for Capture {
    /// Never left playing (an error before `finish`).
    fn drop(&mut self) {
        let _ = self.pipeline.set_state(gst::State::Null);
    }
}

fn loopback(pid: Option<u32>) -> Result<Capture, String> {
    let pipeline = gst::Pipeline::new();
    let src = gst::ElementFactory::make("wasapi2src").build().map_err(|e| format!("wasapi2src: {e}"))?;
    src.set_property("loopback", true);
    let mut what = None;
    if let Some(pid) = pid {
        if !src.has_property("loopback-mode") {
            return Err("process loopback not supported here".into());
        }
        src.set_property_from_str("loopback-mode", "include-process-tree");
        src.set_property("loopback-target-pid", pid);
    } else if let Some(id) = crate::playback::present_device(crate::playback::device()) {
        // The speakers we play on, when chosen (else the system's default ones).
        what = Some(crate::playback::devices(false).into_iter().find(|d| d.id == id).map(|d| d.name).unwrap_or_else(|| "the chosen speakers".into()));
        src.set_property("device", id);
    } else {
        what = Some("the system's default speakers".into());
    }
    let conv = gst::ElementFactory::make("audioconvert").build().map_err(|e| e.to_string())?;
    let res = gst::ElementFactory::make("audioresample").build().map_err(|e| e.to_string())?;
    let caps = gst::ElementFactory::make("capsfilter")
        .property("caps", gst::Caps::builder("audio/x-raw").field("format", "S16LE").field("rate", RATE as i32).field("channels", 1i32).build())
        .build()
        .map_err(|e| e.to_string())?;
    let sink = gst_app::AppSink::builder().sync(false).build();
    let samples: Arc<Mutex<Vec<i16>>> = Arc::default();
    let s2 = samples.clone();
    sink.set_callbacks(
        gst_app::AppSinkCallbacks::builder()
            .new_sample(move |a| {
                let smp = a.pull_sample().map_err(|_| gst::FlowError::Eos)?;
                if let Some(m) = smp.buffer().and_then(|b| b.map_readable().ok()) {
                    let mut v = s2.lock().unwrap();
                    if v.len() < (RATE as u64 * (SECS + 5)) as usize {
                        v.extend(m.as_slice().chunks_exact(2).map(|c| i16::from_le_bytes([c[0], c[1]])));
                    }
                }
                Ok(gst::FlowSuccess::Ok)
            })
            .build(),
    );
    pipeline.add_many([&src, &conv, &res, &caps, sink.upcast_ref()]).map_err(|e| e.to_string())?;
    gst::Element::link_many([&src, &conv, &res, &caps, sink.upcast_ref()]).map_err(|e| e.to_string())?;
    let cap = Capture { pipeline, samples, what };
    // Dropped (and stopped) on a failure to start.
    cap.pipeline.set_state(gst::State::Playing).map_err(|e| format!("cannot start: {e}"))?;
    Ok(cap)
}

/// `x` without its 50, 100 and 150 Hz: a hum there swings in step with the 10 ms fold, and the
/// places where it always crosses zero looked like holes. Taken out 200 ms at a time (the
/// mains are never at 50 Hz exactly).
fn no_hum(x: &[i16]) -> Vec<f64> {
    // Whole turns of 50 Hz in each part but the end's.
    const TURN: usize = RATE as usize / 50;
    let mut out: Vec<f64> = x.iter().map(|&s| s as f64).collect();
    for part in out.chunks_mut(TURN * 10) {
        let whole = part.len() / TURN * TURN;
        if whole == 0 {
            continue;
        }
        for hz in [50.0, 100.0, 150.0] {
            let w = 2.0 * std::f64::consts::PI * hz / RATE as f64;
            let (mut re, mut im) = (0.0, 0.0);
            for (i, s) in part[..whole].iter().enumerate() {
                let (sin, cos) = (w * i as f64).sin_cos();
                re += s * cos;
                im += s * sin;
            }
            let k = 2.0 / whole as f64;
            for (i, s) in part.iter_mut().enumerate() {
                let (sin, cos) = (w * i as f64).sin_cos();
                *s -= k * (re * cos + im * sin);
            }
        }
    }
    out
}

/// The 10 ms fold of `x` (mono 48 kHz): the loud 480-sample blocks (over -38 dBFS) averaged by
/// position; the deepest stretch under -10 dB of the median, its depth and where. A crackle of
/// near silence every 10 ms shows as one stretch some 90 samples long, 20 dB deep. Without the
/// hum of the mains (`no_hum`).
pub fn fold(x: &[i16]) -> String {
    const B: usize = 480;
    let clean = no_hum(x);
    let mut acc = vec![0f64; B];
    let mut n = 0usize;
    for (blk, clean) in x.chunks_exact(B).zip(clean.chunks_exact(B)) {
        let ms: f64 = blk.iter().map(|&s| (s as f64 / 32768.0).powi(2)).sum::<f64>() / B as f64;
        if 10.0 * ms.max(1e-12).log10() > -38.0 {
            for (a, &s) in acc.iter_mut().zip(clean) {
                *a += (s / 32768.0).powi(2);
            }
            n += 1;
        }
    }
    if n < 20 {
        return format!("too little sound to tell ({n} loud 10 ms blocks)");
    }
    let env: Vec<f64> = acc.iter().map(|a| (a / n as f64).sqrt()).collect();
    let mut sorted = env.clone();
    sorted.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let med = sorted[B / 2].max(1e-12);
    // Under -60 dBFS: nothing heard but the hum.
    if med < 0.001 {
        return format!("no 10 ms holes (nothing but a hum, {n} blocks)");
    }
    let db: Vec<f64> = env.iter().map(|e| 20.0 * (e / med).max(1e-6).log10()).collect();
    // The longest run under -10 dB (wrapping around the block's end).
    let (mut best, mut best_at, mut run, mut at) = (0usize, 0usize, 0usize, 0usize);
    for i in 0..2 * B {
        if db[i % B] < -10.0 {
            if run == 0 {
                at = i % B;
            }
            run += 1;
            if run > best && run <= B {
                best = run;
                best_at = at;
            }
        } else {
            run = 0;
        }
    }
    let deepest = db.iter().cloned().fold(f64::MAX, f64::min);
    if best >= 20 {
        format!("HOLES: {best} samples ({:.1} ms) every 10 ms at {best_at}, {deepest:.0} dB ({n} blocks)", best as f64 / 48.0)
    } else {
        format!("no 10 ms holes (deepest {deepest:.1} dB, {n} blocks)")
    }
}

/// Dropouts in `x` (mono 48 kHz): runs of 8 to 960 samples of (near) zero with loud sound
/// (over -40 dBFS) in the millisecond before and after: sound the output lost, which a voice
/// never has. A listener's recording (2026-12-09) had ~150 a minute in what the process gave
/// Windows and none in the mixer's, at no fixed place in 10 ms, so `fold` did not see them.
pub fn dropouts(x: &[i16]) -> (usize, usize) {
    const CTX: usize = 48;
    let loud = |s: &[i16]| {
        let ms: f64 = s.iter().map(|&v| (v as f64 / 32768.0).powi(2)).sum::<f64>() / s.len().max(1) as f64;
        10.0 * ms.max(1e-12).log10() > -40.0
    };
    let (mut n, mut longest, mut i) = (0usize, 0usize, 0usize);
    while i < x.len() {
        if x[i].unsigned_abs() > 2 {
            i += 1;
            continue;
        }
        let start = i;
        while i < x.len() && x[i].unsigned_abs() <= 2 {
            i += 1;
        }
        let len = i - start;
        if (8..=960).contains(&len) && start >= CTX && i + CTX <= x.len() && loud(&x[start - CTX..start]) && loud(&x[i..i + CTX]) {
            n += 1;
            longest = longest.max(len);
        }
    }
    (n, longest)
}

/// Written as `<p>.tmp`, then renamed: never a half-written WAV in a bundle of the logs.
fn write_wav(p: &std::path::Path, s: &[i16]) -> std::io::Result<()> {
    let tmp = p.with_extension("wav.tmp");
    write_wav_to(&tmp, s)?;
    std::fs::rename(&tmp, p)
}

fn write_wav_to(p: &std::path::Path, s: &[i16]) -> std::io::Result<()> {
    use std::io::Write;
    let mut f = std::io::BufWriter::new(std::fs::File::create(p)?);
    let data = (s.len() * 2) as u32;
    f.write_all(b"RIFF")?;
    f.write_all(&(36 + data).to_le_bytes())?;
    f.write_all(b"WAVEfmt ")?;
    f.write_all(&16u32.to_le_bytes())?;
    f.write_all(&1u16.to_le_bytes())?;
    f.write_all(&1u16.to_le_bytes())?;
    f.write_all(&RATE.to_le_bytes())?;
    f.write_all(&(RATE * 2).to_le_bytes())?;
    f.write_all(&2u16.to_le_bytes())?;
    f.write_all(&16u16.to_le_bytes())?;
    f.write_all(b"data")?;
    f.write_all(&data.to_le_bytes())?;
    for v in s {
        f.write_all(&v.to_le_bytes())?;
    }
    f.flush()
}

/// "YYYYMMDD-HHMMSS" UTC.
fn chrono_stamp() -> String {
    let s = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_secs();
    let (days, rem) = (s / 86_400, s % 86_400);
    // Civil date from days since 1970-01-01 (Howard Hinnant's algorithm).
    let z = days as i64 + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    format!("{y:04}{m:02}{d:02}-{:02}{:02}{:02}", rem / 3600, rem / 60 % 60, rem % 60)
}

#[cfg(test)]
mod tests {
    use super::fold;

    /// Tests only: STREAMER_FOLD_FILE=<raw S16 stereo 48 kHz>: its fold, printed (run with
    /// --ignored --nocapture; the listener's recording and our clean outputs, 2026-12-05).
    #[test]
    #[ignore]
    fn fold_of_a_file() {
        let Ok(p) = std::env::var("STREAMER_FOLD_FILE") else { return };
        let b = std::fs::read(p).unwrap();
        let left: Vec<i16> = b.chunks_exact(4).map(|c| i16::from_le_bytes([c[0], c[1]])).collect();
        eprintln!("fold: {}", fold(&left));
    }

    fn tone(n: usize) -> Vec<i16> {
        (0..n).map(|i| ((i as f64 * 2.0 * std::f64::consts::PI * 217.0 / 48_000.0).sin() * 8000.0) as i16).collect()
    }

    /// Clean sound: no holes; the listener's crackle (94 samples, -23 dB, every 480): found.
    #[test]
    fn fold_finds_the_holes() {
        let clean = tone(48_000 * 3);
        assert!(fold(&clean).starts_with("no 10 ms holes"), "{}", fold(&clean));
        let mut holed = clean.clone();
        for (i, s) in holed.iter_mut().enumerate() {
            if (92..=185).contains(&(i % 480)) {
                *s = (*s as f64 * 0.07) as i16;
            }
        }
        let f = fold(&holed);
        assert!(f.starts_with("HOLES: 94 samples") && f.contains("at 92"), "{f}");
    }

    /// A hum of the mains is no holes, alone or under other sound, and does not hide real ones.
    #[test]
    fn a_hum_is_no_holes() {
        for hz in [50.0, 49.97, 100.0, 150.0] {
            let hum: Vec<i16> = (0..48_000 * 5).map(|i| ((i as f64 * 2.0 * std::f64::consts::PI * hz / 48_000.0 + 0.4).sin() * 8000.0) as i16).collect();
            assert!(fold(&hum).starts_with("no 10 ms holes"), "{hz} Hz: {}", fold(&hum));
            let voice: Vec<i16> = tone(hum.len()).iter().map(|s| s / 8).collect();
            let both: Vec<i16> = hum.iter().zip(&voice).map(|(a, b)| a + b).collect();
            assert!(fold(&both).starts_with("no 10 ms holes"), "{hz} Hz and a tone: {}", fold(&both));
            let holed: Vec<i16> = hum.iter().zip(&voice).enumerate().map(|(i, (a, b))| if (92..=185).contains(&(i % 480)) { *a } else { a + b }).collect();
            assert!(fold(&holed).starts_with("HOLES: "), "{hz} Hz over holes: {}", fold(&holed));
        }
    }

    /// Clean sound: no dropouts; 40 zeroed samples here and there in loud sound: each counted.
    #[test]
    fn dropouts_are_counted() {
        let clean = tone(48_000 * 3);
        assert_eq!(super::dropouts(&clean), (0, 0));
        let mut cut = clean.clone();
        for at in [1_000usize, 7_777, 30_001, 100_000] {
            for s in &mut cut[at..at + 40] {
                *s = 0;
            }
        }
        assert_eq!(super::dropouts(&cut), (4, 40));
        // Silence is not a dropout.
        assert_eq!(super::dropouts(&vec![0i16; 48_000]), (0, 0));
    }
}
