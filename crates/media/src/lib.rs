//! Media core shared by the host and viewer binaries: GStreamer pipelines, the direct
//! signaling link, clock sync for latency measurement, and platform specifics.

pub mod group;
pub mod catchup;
pub mod chat;
pub mod clock;
pub mod config;
pub mod crash;
pub mod host;
pub mod ice;
pub mod link;
pub mod instance;
mod lines;
pub mod logfile;
pub mod playout;
pub mod marker;
pub mod netsim;
pub mod paths;
pub mod platform;
pub mod playback;
pub mod server_client;
pub mod session;
pub mod sounds;
pub mod direct;
pub mod signal;
pub mod since;
pub mod stats;
pub mod still;
pub mod thumbs;
pub mod viewer;
pub mod videolink;
pub mod voice;
pub mod mictest;
pub mod denoise;
pub mod diag;
pub mod diagrec;
pub mod fec;
pub mod punch;
pub mod udplink;
pub mod audio_apps;

#[cfg(windows)]
mod controls;
#[cfg(windows)]
mod loader;
#[cfg(windows)]
mod badge;
#[cfg(windows)]
mod chatover;
#[cfg(windows)]
mod scaler;
#[cfg(windows)]
mod overlay;
#[cfg(windows)]
pub mod present;
#[cfg(windows)]
pub mod videoproc;

pub fn init() {
    platform::init_timer();
    use_bundled_plugins();
    gst::init().expect("GStreamer init failed");
    find_lost_plugins();
}

/// What a link with a member is made of.
const LINK_PLUGINS: [&str; 9] = ["coreelements", "app", "webrtc", "rtpmanager", "rtp", "nice", "dtls", "srtp", "sctp"];

/// GStreamer goes through its plugin folder at each start, and a folder it cannot list at that
/// moment is to it one without plugins: the program ran on with no way to link with anyone, and
/// the list on disk was emptied too (once in some hundreds of starts of the tests' programs, on
/// a busy PC). So it looks again when the plugins every link needs are missing. True: all there.
fn find_lost_plugins() -> bool {
    let lost = || LINK_PLUGINS.into_iter().filter(|p| gst::Registry::get().find_plugin(p).is_none()).collect::<Vec<_>>();
    for wait in [0, 100, 400, 1000, 2000] {
        let names = lost();
        if names.is_empty() {
            return true;
        }
        eprintln!("GStreamer started without {}: looking again", names.join(", "));
        std::thread::sleep(std::time::Duration::from_millis(wait));
        // Safety: GStreamer is started. (The bindings leave this call out.)
        unsafe { gst::ffi::gst_update_registry() };
    }
    lost().is_empty()
}

/// Loads the plugins a link with a member is made of. Loaded by the first link instead, they
/// waited up to 400 ms while the encoders were tried (Windows seems to load one DLL at a time),
/// and the room's messages waited with them. Blocks: call it off the threads that must answer.
pub fn load_link_plugins() {
    for name in LINK_PLUGINS {
        if let Err(e) = gst::Plugin::load_by_name(name) {
            eprintln!("plugin {name}: {e}");
        }
    }
}

/// Keeps GStreamer's SCTP library (usrsctp, under the data channels) up for as long as the
/// program runs; called before each link is made, works once. gstsctp starts it with the first
/// association of the process and takes it down with the last one, and its locks went while
/// another thread of a closing link still used them: the program crashed (0xc0000005) in about
/// 2 of 100 runs of the chat link tests. An association of our own, never connected, is never
/// the last. True: it is held.
pub(crate) fn keep_sctp_up() -> bool {
    use gst::prelude::ElementExt;
    static KEPT: std::sync::OnceLock<Option<gst::Element>> = std::sync::OnceLock::new();
    KEPT.get_or_init(|| {
        // webrtcbin takes ids from 0 up.
        let made = gst::ElementFactory::make("sctpdec").property("sctp-association-id", 65535u32).build();
        let e = made.inspect_err(|e| eprintln!("sctpdec: {e}")).ok()?;
        if let Err(err) = e.set_state(gst::State::Paused) {
            eprintln!("sctpdec does not start: {err}");
            let _ = e.set_state(gst::State::Null);
            return None;
        }
        Some(e)
    })
    .is_some()
}

#[cfg(test)]
mod sctp_tests {
    #[test]
    fn an_association_is_held() {
        super::init();
        assert!(super::keep_sctp_up());
    }
}

#[cfg(test)]
mod lost_plugin_tests {
    use std::path::Path;

    /// In a process of its own (started by the test below): GStreamer starts while its plugin
    /// folder shows nothing, and the plugins are there after that.
    #[test]
    fn child_starts_without_plugins() {
        let Some(dir) = std::env::var_os("BACKSEAT_TEST_LOST_PLUGINS") else { return };
        let dir = Path::new(&dir);
        gst::init().unwrap();
        assert!(gst::ElementFactory::find("webrtcbin").is_none(), "the folder was to be empty");
        for f in std::fs::read_dir(dir.join("aside")).unwrap() {
            let f = f.unwrap();
            std::fs::rename(f.path(), dir.join("plugins").join(f.file_name())).unwrap();
        }
        assert!(super::find_lost_plugins());
        assert!(gst::ElementFactory::find("webrtcbin").is_some());
    }

    #[test]
    fn a_start_that_saw_no_plugins_finds_them() {
        super::init();
        let dir = std::env::temp_dir().join(format!("backseat-lost-plugins-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("plugins")).unwrap();
        std::fs::create_dir_all(dir.join("aside")).unwrap();
        for p in super::LINK_PLUGINS {
            let file = gst::Registry::get().find_plugin(p).unwrap().filename().unwrap();
            std::fs::copy(&file, dir.join("aside").join(file.file_name().unwrap())).unwrap();
        }
        let out = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "lost_plugin_tests::child_starts_without_plugins", "--nocapture"])
            .env("BACKSEAT_TEST_LOST_PLUGINS", &dir)
            .env("GST_REGISTRY_1_0", dir.join("registry.bin"))
            .env("GST_PLUGIN_SYSTEM_PATH_1_0", dir.join("plugins"))
            .env_remove("GST_PLUGIN_PATH_1_0")
            .env_remove("GST_PLUGIN_PATH")
            .env_remove("GST_REGISTRY_UPDATE")
            .output()
            .unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        let said = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
        assert!(out.status.success() && said.contains("1 passed"), "{said}");
    }
}

/// An installed copy carries its own plugins in `gstreamer-1.0` next to the executable
/// (the libraries themselves sit next to it, so Windows finds them first). Point
/// GStreamer at that folder only, so a GStreamer installed elsewhere on the machine is
/// never mixed in, and keep the plugin registry in the user's local app data. Without
/// that folder (a developer build) nothing changes.
fn use_bundled_plugins() {
    let Some(dir) = std::env::current_exe().ok().and_then(|e| e.parent().map(|p| p.join("gstreamer-1.0"))) else { return };
    if !dir.is_dir() {
        return;
    }
    let registry = paths::gst_registry();
    if let Some(parent) = registry.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    // Runs before GStreamer or any other thread of ours starts.
    std::env::set_var("GST_PLUGIN_SYSTEM_PATH_1_0", &dir);
    std::env::set_var("GST_PLUGIN_SYSTEM_PATH", &dir);
    std::env::remove_var("GST_PLUGIN_PATH_1_0");
    std::env::remove_var("GST_PLUGIN_PATH");
    std::env::set_var("GST_REGISTRY_1_0", &registry);
    std::env::set_var("GST_REGISTRY", &registry);
    // Scan in-process: no separate scanner executable to ship.
    std::env::set_var("GST_REGISTRY_FORK", "no");
}

/// Drains a pipeline's bus on its own thread, printing errors and warnings. Undrained
/// messages hold references to their source elements, so removed elements were never
/// freed (stage 3: ~0.6 MB and 2 handles per viewer that left).
pub(crate) fn drain_bus(pipeline: &gst::Pipeline, label: &'static str) {
    drain_bus_with(pipeline, label, None)
}

/// As `drain_bus`, and `on_error` is told each error and the object it came from.
pub(crate) type OnError = Box<dyn Fn(String, Option<gst::Object>) + Send>;

pub(crate) fn drain_bus_with(pipeline: &gst::Pipeline, label: &'static str, on_error: Option<OnError>) {
    use gst::prelude::*;
    let bus = pipeline.bus().expect("pipeline has a bus");
    let weak = pipeline.downgrade();
    std::thread::Builder::new()
        .name(format!("{label}-bus"))
        .spawn(move || {
            // Ends once the pipeline is gone: waiting on its bus for good kept a thread (and
            // its handle and stack) per pipeline ever made, one per voice join (~0.1 MB each).
            loop {
                let wait: Option<gst::ClockTime> = Some(gst::ClockTime::from_mseconds(500));
                let Some(msg) = bus.timed_pop(wait) else {
                    if weak.upgrade().is_none() {
                        return;
                    }
                    continue;
                };
                match msg.view() {
                    // Branches added at runtime change the latency. Without recalculating
                    // it, rtpsession cannot map packets to running time, sends no sender
                    // reports, and the viewers' receiver reports carry no round-trip time.
                    gst::MessageView::Latency(_) => {
                        if let Some(p) = weak.upgrade() {
                            let _ = p.recalculate_latency();
                        }
                    }
                    gst::MessageView::Error(e) => {
                        eprintln!("{label}: error from {:?}: {} ({:?})", e.src().map(|s| s.name()), e.error(), e.debug());
                        if let Some(f) = &on_error {
                            f(e.error().to_string(), e.src().cloned());
                        }
                    }
                    gst::MessageView::Warning(w) => {
                        eprintln!("{label}: warning from {:?}: {}", w.src().map(|s| s.name()), w.error())
                    }
                    _ => {}
                }
            }
        })
        .expect("bus thread");
}
