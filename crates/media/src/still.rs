//! One small picture of what a stream shows, for those who may watch it but do not yet. Taken by
//! a process of its own (the same executable with `--still-process`) with its own capture of the
//! stream's very source: a capture that hangs as it starts or stops leaves the stream that it
//! belongs to stuck (`Host::set_preview`), and here it costs only the picture.
//!
//! No picture is no picture: nothing else (the whole screen, say) is ever taken in its place.

use crate::config::Source;
use crate::platform::process;
use gst::prelude::*;
use std::io::Read;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// The command-line switch that makes the executable take a picture and end.
const SWITCH: &str = "--still-process";
pub const WIDTH: u32 = 320;
pub const HEIGHT: u32 = 180;
/// The GPU shrinks to this many times the size, and the rest is averaged here: shrunk at once,
/// most of a big screen's pixels would be skipped, and thin lines and text with them.
const FINER: u32 = 4;
/// The first pictures of a capture may come empty: this one counts.
const TAKE: usize = 3;
/// No picture after so long: the process is ended.
const LIMIT: Duration = Duration::from_secs(2);

/// `WIDTH`x`HEIGHT`, the source's shape kept with black bars, BGRA rows.
#[derive(Clone, PartialEq)]
pub struct Still(pub Vec<u8>);

/// The source as the process is told it. The others (tests' own) all show the test pattern.
fn told(source: &Source) -> [String; 2] {
    match source {
        Source::Window { hwnd } => ["window".into(), hwnd.to_string()],
        Source::Monitor { handle } => ["monitor".into(), handle.to_string()],
        Source::Capture { monitor } => ["output".into(), monitor.to_string()],
        Source::Bars | Source::Noise => ["bars".into(), "0".into()],
    }
}

/// None: not one of `told`'s.
fn heard(kind: &str, id: &str) -> Option<Source> {
    Some(match kind {
        "window" => Source::Window { hwnd: id.parse().ok()? },
        "monitor" => Source::Monitor { handle: id.parse().ok()? },
        "output" => Source::Capture { monitor: id.parse().ok()? },
        "bars" => Source::Bars,
        _ => return None,
    })
}

/// Takes a picture of `source`. Blocks, `LIMIT` at most.
pub(crate) fn take(source: &Source) -> Result<Still, String> {
    let mut cmd = Command::new(std::env::current_exe().map_err(|e| e.to_string())?);
    cmd.arg(SWITCH).args(told(source));
    run(cmd, LIMIT)
}

/// Runs `cmd`, which prints the picture's bytes, and ends it when that takes longer than `limit`.
fn run(mut cmd: Command, limit: Duration) -> Result<Still, String> {
    let began = Instant::now();
    process::no_console(&mut cmd);
    let mut proc = cmd.stdin(Stdio::null()).stdout(Stdio::piped()).spawn().map_err(|e| format!("cannot start: {e}"))?;
    if let Err(e) = process::end_with_us(&proc) {
        eprintln!("still: not tied to the app's life: {e}");
    }
    let out = proc.stdout.take().ok_or("no output")?;
    let size = (WIDTH * HEIGHT * 4) as usize;
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut px = Vec::with_capacity(size);
        // One byte more than a picture has: longer is as wrong as shorter.
        let _ = out.take(size as u64 + 1).read_to_end(&mut px);
        let _ = tx.send(px);
    });
    let px = rx.recv_timeout(limit.saturating_sub(began.elapsed()));
    // Not needed any more, whatever it still does. Waited for apart: one stuck in the driver may
    // not end at once.
    let _ = proc.kill();
    std::thread::spawn(move || proc.wait());
    match px {
        Ok(px) if px.len() == size => Ok(Still(px)),
        Ok(px) if px.is_empty() => Err("nothing was captured".into()),
        Ok(px) => Err(format!("{} bytes in place of a picture", px.len())),
        Err(_) => Err(format!("no picture in {} ms", limit.as_millis())),
    }
}

/// Started to take a picture (`SWITCH`): that and nothing else.
#[cfg(windows)]
pub fn run_if_asked() {
    let mut args = std::env::args().skip(1);
    if args.next().as_deref() != Some(SWITCH) {
        return;
    }
    process::no_fault_box();
    let mut out = process::take_stdout();
    // Tests only: STREAMER_DEBUG_STILL_HANGS: a capture that never gives a picture.
    if std::env::var_os("STREAMER_DEBUG_STILL_HANGS").is_some() {
        std::thread::sleep(Duration::from_secs(3600));
    }
    let (kind, id) = (args.next().unwrap_or_default(), args.next().unwrap_or_default());
    let taken = heard(&kind, &id).ok_or_else(|| "unknown source".to_string()).and_then(|source| {
        crate::init();
        capture(&source)
    });
    let code = match taken {
        Ok(px) => std::io::Write::write_all(&mut out, &px.0).map_or(1, |_| 0),
        Err(e) => {
            eprintln!("still process: {e}");
            1
        }
    };
    // At once: stopping the capture is what may hang.
    std::process::exit(code);
}

#[cfg(windows)]
fn capture(source: &Source) -> Result<Still, String> {
    let (w, h) = (WIDTH * FINER, HEIGHT * FINER);
    let desc = format!(
        "{} ! d3d11convert ! capsfilter caps=\"video/x-raw(memory:D3D11Memory),format=BGRA,width={w},height={h},pixel-aspect-ratio=1/1\" ! \
         d3d11download ! capsfilter caps=\"video/x-raw,format=BGRA\" ! appsink name=out sync=false max-buffers=1",
        crate::host::capture_of(source, crate::config::VideoMode { width: 1280, height: 720, fps: 60 })
    );
    let pipeline = gst::parse::launch(&desc).map_err(|e| e.to_string())?.downcast::<gst::Pipeline>().map_err(|_| "no pipeline")?;
    let sink = pipeline.by_name("out").and_then(|e| e.downcast::<gst_app::AppSink>().ok()).ok_or("no sink")?;
    pipeline.set_state(gst::State::Playing).map_err(|e| e.to_string())?;
    let mut last = None;
    for _ in 0..TAKE {
        last = Some(sink.pull_sample().map_err(|_| "the capture ended")?);
    }
    let sample = last.ok_or("no picture")?;
    let map = sample.buffer().ok_or("an empty picture")?.map_readable().map_err(|e| e.to_string())?;
    shrink(&map, w as usize, h as usize).ok_or_else(|| "a picture of another size".into())
}

/// `w`x`h` BGRA rows, each `FINER` by `FINER` pixels of them averaged into one.
fn shrink(px: &[u8], w: usize, h: usize) -> Option<Still> {
    let n = FINER as usize;
    let stride = px.len().checked_div(h)?;
    if stride < w * 4 {
        return None;
    }
    let mut out = Vec::with_capacity(w / n * (h / n) * 4);
    for y in 0..h / n {
        for x in 0..w / n {
            for c in 0..3 {
                let sum: usize = (0..n * n).map(|i| px[(y * n + i / n) * stride + (x * n + i % n) * 4 + c] as usize).sum();
                out.push(((sum + n * n / 2) / (n * n)) as u8);
            }
            out.push(255);
        }
    }
    Some(Still(out))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_process_is_told_the_streams_own_source() {
        for s in [Source::Window { hwnd: 0x1_0002 }, Source::Monitor { handle: 65537 }, Source::Capture { monitor: -1 }, Source::Bars] {
            let [kind, id] = told(&s);
            assert_eq!(heard(&kind, &id), Some(s));
        }
        assert_eq!(heard("window", ""), None, "never the whole screen instead");
        assert_eq!(heard("", "1"), None);
    }

    /// Every pixel counts: lines one pixel wide come out grey, not all or nothing.
    #[test]
    fn thin_lines_are_averaged() {
        let (w, h) = (8, 4);
        // Rows longer than the picture, as a GPU gives them.
        let stride = w * 4 + 16;
        let mut px = vec![9u8; stride * h];
        for y in 0..h {
            for x in 0..w {
                let v = if x < 4 { [255, 255, 255, 0] } else if x % 2 == 0 { [0, 0, 200, 0] } else { [0, 0, 0, 0] };
                px[y * stride + x * 4..][..4].copy_from_slice(&v);
            }
        }
        assert_eq!(shrink(&px, w, h).unwrap().0, [255, 255, 255, 255, 0, 0, 100, 255]);
        assert!(shrink(&px[..40], w, h).is_none());
    }

    /// One that never answers is ended in time; one that prints something else gives no picture.
    #[test]
    fn a_hung_process_costs_only_the_picture() {
        let mut hung = Command::new(if cfg!(windows) { "ping" } else { "sleep" });
        hung.args(if cfg!(windows) { &["-n", "30", "127.0.0.1"][..] } else { &["30"][..] });
        let t = Instant::now();
        assert!(run(hung, Duration::from_millis(300)).is_err());
        assert!(t.elapsed() < Duration::from_secs(5), "{:?}", t.elapsed());
        let mut other = Command::new(if cfg!(windows) { "cmd" } else { "echo" });
        other.args(if cfg!(windows) { &["/c", "echo", "no"][..] } else { &["no"][..] });
        assert!(run(other, Duration::from_secs(20)).is_err_and(|e| e.contains("in place of a picture")));
    }
}
