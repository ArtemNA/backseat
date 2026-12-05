//! Voice chat from the command line, for the gates: joins a room, joins its voice, and prints
//! once a second how loud each other member arrives.

use media::config::IceConfig;
use media::session::Session;
use media::voice::VoiceConfig;
use std::time::{Duration, Instant};

const USAGE: &str = "usage: voicechat --server ws://HOST:PORT/ws [--room NAME] [--name NAME] [--tone HZ] [--silent] [--stun stun://HOST:PORT|none] [--seconds 0] [--leave-after 0] [--direct invite|answer DIR [--accept-delay SECS]]";

fn main() {
    media::init();
    let (mut server, mut room, mut name) = (None::<String>, "default".to_string(), "voice".to_string());
    // A direct session (no server): the two texts go through files in DIR (a messenger
    // stands in); the inviter takes the answer `accept_delay` seconds after it comes.
    let (mut direct, mut direct_dir, mut accept_delay) = (None::<String>, None::<String>, 0u64);
    let mut cfg = VoiceConfig::default();
    let (mut seconds, mut leave_after, mut rejoin_at) = (0u64, 0u64, 0u64);
    let mut rejoined = false;
    // Also watch this streamer (no window, sound to the shared output).
    let mut watch = None::<String>;
    // Tests only (O6, direct sessions): stream the test pattern in this mode ("720p30").
    let mut stream = None::<String>;
    // Watch for this many seconds before joining voice (the echo probe has played that long).
    let mut voice_after = 0u64;
    let mut stream_echo = false;
    // Voice activity threshold, dBFS.
    let mut threshold = None::<f64>;
    let mut double = false;
    let argv: Vec<String> = std::env::args().skip(1).collect();
    let mut i = 0;
    while i < argv.len() {
        let key = argv[i].as_str();
        // An echo bot: sends back what it hears, a second later, plays nothing.
        if key == "--echo" {
            std::env::set_var("STREAMER_DEBUG_VOICE_ROOM", "1000:1");
            std::env::set_var("STREAMER_DEBUG_VOICE_NO_AEC", "1");
            cfg.silent = true;
            i += 1;
            continue;
        }
        // How long listing the sound devices takes (the settings list them).
        if key == "--list-devices" {
            for input in [true, false] {
                let t = Instant::now();
                let d = media::playback::devices(input);
                println!("{} devices: {} in {} ms", if input { "input" } else { "output" }, d.len(), t.elapsed().as_millis());
            }
            return;
        }
        // The watched stream's sound through the shared output (for the echo canceller).
        if key == "--stream-echo" {
            stream_echo = true;
            i += 1;
            continue;
        }
        // Joins voice from two threads at once (a double click).
        if key == "--double-join" {
            double = true;
            i += 1;
            continue;
        }
        if key == "--silent" {
            cfg.silent = true;
            i += 1;
            continue;
        }
        let Some(val) = argv.get(i + 1).cloned() else {
            eprintln!("missing value for {key}\n{USAGE}");
            std::process::exit(2);
        };
        match key {
            "--server" => server = Some(val),
            "--direct" => {
                direct = Some(val);
                direct_dir = argv.get(i + 2).cloned();
                i += 1;
            }
            "--accept-delay" => accept_delay = val.parse().unwrap_or(0),
            "--room" => room = val,
            "--name" => name = val,
            "--tone" => cfg.test_tone = val.parse().ok(),
            "--watch" => watch = Some(val),
            "--stream" => stream = Some(val),
            "--voice-after" => voice_after = val.parse().unwrap_or(0),
            "--threshold" => threshold = val.parse().ok(),
            "--seconds" => seconds = val.parse().unwrap_or(0),
            "--leave-after" => leave_after = val.parse().unwrap_or(0),
            "--rejoin-at" => rejoin_at = val.parse().unwrap_or(0),
            "--stun" => cfg.ice = IceConfig { stun: (val != "none").then_some(val), turn: None, pinned: None },
            // The microphone's processing, as the app's settings set it: a comma list of
            // "echo", "agc", "dfn", "ns=<level>" (on), the rest off; "none": all off.
            "--dsp" => {
                let on: Vec<&str> = val.split(',').map(str::trim).collect();
                cfg.dsp.echo_cancel = on.contains(&"echo");
                cfg.dsp.auto_gain = on.contains(&"agc");
                cfg.dsp.deepfilter = on.contains(&"dfn");
                cfg.dsp.noise = on.iter().find_map(|x| x.strip_prefix("ns=")).map(str::to_string);
            }
            _ => {
                eprintln!("unknown {key}\n{USAGE}");
                std::process::exit(2);
            }
        }
        i += 2;
    }
    // Tests only: STREAMER_DEBUG_VOICE_OUTPUT=<part of a device name>: plays on that output
    // device (a silent virtual one, so a process loopback can record our output unheard).
    if let Ok(want) = std::env::var("STREAMER_DEBUG_VOICE_OUTPUT") {
        let want = want.to_lowercase();
        match media::playback::devices(false).into_iter().find(|d| d.name.to_lowercase().contains(&want)) {
            Some(d) => {
                eprintln!("voicechat: test: output {}", d.name);
                media::playback::set_device(Some(d.id));
            }
            None => eprintln!("voicechat: test: no output named like {want}"),
        }
    }
    // Tests only: STREAMER_DEBUG_DIAG_RECORD_AT=<s>: the diagnostic recording starts that long
    // after the start (as the settings' button does).
    if let Some(at) = std::env::var("STREAMER_DEBUG_DIAG_RECORD_AT").ok().and_then(|v| v.parse::<u64>().ok()) {
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_secs(at));
            if let Err(e) = media::diagrec::start(|r| eprintln!("test: diag recording ended: {}", if r.is_ok() { "ok" } else { "failed" })) {
                eprintln!("test: diag recording: {e}");
            }
        });
    }
    let joined = match (direct.as_deref(), direct_dir.as_deref(), server.as_deref()) {
        (Some(role), Some(dir), _) => direct_session(role, std::path::Path::new(dir), &name, &cfg.ice, accept_delay),
        (None, _, Some(server)) => Session::join(server, &room, &name),
        _ => {
            eprintln!("{USAGE}");
            std::process::exit(2);
        }
    };
    let (session, _events) = joined.unwrap_or_else(|e| {
        eprintln!("cannot join: {e}");
        std::process::exit(1);
    });
    // Tests only: STREAMER_TEST_CHAT: the chat links run beside voice, as in the app.
    let _chat = std::env::var_os("STREAMER_TEST_CHAT").and_then(|_| session.start_chat(cfg.ice.clone()));
    if let Some(mode) = &stream {
        let hc = media::config::HostConfig {
            mode: media::config::VideoMode::parse(mode).expect("mode"),
            kbit: 3000,
            codec: media::config::Codec::parse("h264").expect("codec"),
            keyframe_secs: 2,
            audio: true,
            audio_pid: None,
            audio_exclude: Vec::new(),
            source: media::config::Source::Bars,
            ice: cfg.ice.clone(),
        };
        match session.start_streaming(hc) {
            Ok(_) => println!("voice: streaming {mode}"),
            Err(e) => eprintln!("voice: cannot stream: {e}"),
        }
    }
    let mut watching = false;
    let mut watched: Option<std::sync::Arc<media::session::Watch>> = None;
    if voice_after > 0 {
        let t = Instant::now();
        while t.elapsed() < Duration::from_secs(voice_after) {
            std::thread::sleep(Duration::from_millis(500));
            if let (Some(w), false) = (&watch, watching) {
                if let Some(p) = session.peers().iter().find(|p| p.streaming && &p.name == w) {
                    if cfg.silent {
                        media::playback::set_silent();
                    }
                    let vc = media::config::ViewerConfig { headless: true, shared_audio: stream_echo, ..Default::default() };
                    match session.watch(p.id, vc, None) {
                        Ok(_) => println!("voice: watching {w} before voice"),
                        Err(e) => eprintln!("voice: cannot watch {w}: {e}"),
                    }
                    watching = true;
                }
            }
        }
    }
    if double {
        let (s2, c2) = (session.clone(), cfg.clone());
        let other = std::thread::spawn(move || s2.join_voice(c2).map(|_| ()));
        let mine = session.join_voice(cfg.clone()).map(|_| ());
        println!("voice: double join: {:?} / {:?}", mine, other.join().unwrap());
    }
    let rejoin_cfg = cfg.clone();
    let mut voice = session.join_voice(cfg).unwrap_or_else(|e| {
        eprintln!("cannot join voice: {e}");
        std::process::exit(1);
    });
    voice.set_threshold(threshold);
    // What goes to the speakers (the shared output), loudest 10 ms per second: the voices of
    // the others must arrive there, not only at the receiver.
    let out_max = std::sync::Arc::new(std::sync::Mutex::new(-100f64));
    {
        let m = out_max.clone();
        let _ = media::playback::get().and_then(|p| {
            p.tap(move |b| {
                let Ok(map) = b.map_readable() else { return };
                let x = map.as_slice();
                let n = x.len() / 2;
                let sum: f64 = x.chunks_exact(2).map(|c| { let v = i16::from_le_bytes([c[0], c[1]]) as f64 / 32768.0; v * v }).sum();
                let db = if n > 0 { 20.0 * (sum / n as f64).sqrt().max(1e-5).log10() } else { -100.0 };
                let mut g = m.lock().unwrap();
                if db > *g {
                    *g = db;
                }
            })
        });
    }
    println!("voice: in room {room} as {name} (id {})", session.id);
    let t0 = Instant::now();
    let mut last_links = std::collections::HashMap::new();
    // A watchdog for this loop: the step it is in, told when it stands still for 5 s.
    let step = std::sync::Arc::new(std::sync::Mutex::new(("start", Instant::now())));
    {
        let step = step.clone();
        std::thread::spawn(move || {
            let mut told = "";
            loop {
                std::thread::sleep(Duration::from_secs(1));
                let (name, since) = *step.lock().unwrap();
                if since.elapsed() > Duration::from_secs(5) && told != name {
                    eprintln!("watchdog: the loop stands in \"{name}\" for {} s", since.elapsed().as_secs());
                    told = name;
                }
            }
        });
    }
    let at = |name: &'static str| *step.lock().unwrap() = (name, Instant::now());
    let mut mute_done = false;
    loop {
        at("sleep");
        std::thread::sleep(Duration::from_secs(1));
        at("peers");
        let s = t0.elapsed().as_secs();
        if leave_after > 0 && s >= leave_after {
            session.leave_voice();
            println!("voice: left at {s} s");
            std::thread::sleep(Duration::from_secs(2));
            break;
        }
        // Tests only (review 2026-12-03): leave voice and join again at once, as the app does
        // when the microphone settings change; the levels below are the new voice's.
        if rejoin_at > 0 && s >= rejoin_at && !rejoined {
            rejoined = true;
            session.leave_voice();
            match session.join_voice(rejoin_cfg.clone()) {
                Ok(v) => {
                    v.set_threshold(threshold);
                    voice = v;
                    println!("voice: rejoined at {s} s");
                }
                Err(e) => eprintln!("voice: cannot rejoin: {e}"),
            }
        }
        let peers = session.peers();
        if let (Some(w), false) = (&watch, watching) {
            if let Some(p) = peers.iter().find(|p| p.streaming && &p.name == w) {
                let cfg = media::config::ViewerConfig { headless: true, shared_audio: stream_echo, ..Default::default() };
                match session.watch(p.id, cfg, None) {
                    Ok(w) => {
                        println!("voice: watching {w_name}", w_name = w.streamer);
                        watched = Some(w);
                    }
                    Err(e) => eprintln!("voice: cannot watch {w}: {e}"),
                }
                watching = true;
            }
        }
        // Frames so far and whether over the pair's one connection.
        if let Some(w) = &watched {
            println!("watch at {s} s frames {} link {}", w.viewer.stats.frames.load(std::sync::atomic::Ordering::Relaxed), w.viewer.on_link());
        }
        at("out level");
        let out = std::mem::replace(&mut *out_max.lock().unwrap(), -100.0);
        at("output latency");
        if s % 5 == 0 {
            if let Ok(p) = media::playback::get() {
                eprintln!("shared output latency {} ms", p.render_latency().mseconds());
                use gst::prelude::*;
                for pad in p.mixer().sink_pads() {
                    let mut q = gst::query::Latency::new();
                    let ok = pad.peer_query(&mut q);
                    let (live, min, max) = q.result();
                    let up = pad.peer().and_then(|x| x.parent_element()).map(|e| e.name().to_string()).unwrap_or_default();
                    eprintln!("  mixer input {} from {up}: ok {ok} live {live} min {} ms max {:?}", pad.name(), min.mseconds(), max.map(|m| m.mseconds()));
                }
            }
        }
        at("links");
        for (id, l) in voice.links() {
            if last_links.insert(id, l) != Some(l) {
                eprintln!("link: {id} {l:?}");
            }
        }
        at("levels");
        let mut line = format!("t {s:>3} mic {:>6.1} max {:>6.1} raw {:>6.1} out {out:>6.1}", voice.mic_db(), voice.mic_max_db(), voice.raw_max_db());
        let mut levels = voice.peer_db();
        levels.sort_by_key(|(id, _)| *id);
        for (id, db) in levels {
            let n = peers.iter().find(|p| p.id == id).map(|p| p.name.clone()).unwrap_or_else(|| id.to_string());
            line += &format!(" | {n} {db:>6.1}");
        }
        at("print");
        println!("{line}");
        at("latency");
        // Every other second: mouth to ear with each member, in parts (`peer_latency`).
        if s % 2 == 0 {
            for p in &peers {
                if let Some(l) = voice.peer_latency(p.id) {
                    let ms = |v: Option<f64>| v.map(|v| format!("{v:.0}")).unwrap_or_else(|| "?".into());
                    println!("lat {} total {:.0} theirs {} network {} buffer {:.0} output {:.0}", p.name, l.total(), ms(l.theirs), ms(l.network), l.buffer, l.output);
                }
            }
        }
        // Tests only: STREAMER_DEBUG_MUTE_PEERS="<from s>-<to s>": every member muted for us in
        // that span (as the member's menu does), their volume left as it is.
        if let Some((a, b)) = std::env::var("STREAMER_DEBUG_MUTE_PEERS").ok().and_then(|v| v.split_once('-').map(|(a, b)| (a.parse::<u64>().ok(), b.parse::<u64>().ok()))).and_then(|(a, b)| Some((a?, b?))) {
            // By the second reached (a pass of this loop may take over a second).
            let want = s >= a && s < b;
            if want != mute_done {
                mute_done = want;
                for p in &peers {
                    voice.set_peer_muted(p.id, want);
                }
                eprintln!("test: members {} at {s} s", if want { "muted" } else { "unmuted" });
            }
        }
        if seconds > 0 && s >= seconds {
            break;
        }
    }
    session.leave_and_wait(Duration::from_secs(1));
}

/// A direct session through text files in `dir`: "invite" writes invite.txt and takes
/// answer.txt; "answer" takes invite.txt and writes answer.txt.
fn direct_session(role: &str, dir: &std::path::Path, name: &str, ice: &IceConfig, accept_delay: u64) -> Result<(std::sync::Arc<Session>, std::sync::mpsc::Receiver<media::session::Event>), String> {
    let wait_for = |file: &str| -> String {
        let p = dir.join(file);
        loop {
            if let Ok(t) = std::fs::read_to_string(&p) {
                if !t.trim().is_empty() {
                    return t;
                }
            }
            std::thread::sleep(Duration::from_millis(200));
        }
    };
    let control = media::direct::Control::new(ice)?;
    if role == "invite" {
        let text = control.invite(name, Duration::from_secs(8))?;
        std::fs::write(dir.join("invite.txt.tmp"), &text).map_err(|e| e.to_string())?;
        std::fs::rename(dir.join("invite.txt.tmp"), dir.join("invite.txt")).map_err(|e| e.to_string())?;
        let answer = wait_for("answer.txt");
        if accept_delay > 0 {
            eprintln!("direct: taking the answer {accept_delay} s late");
            std::thread::sleep(Duration::from_secs(accept_delay));
        }
        let other = control.accept(&answer)?;
        println!("direct: connected as inviter with {other}");
        Session::direct(control, name, &other, true)
    } else {
        let invite = wait_for("invite.txt");
        let (answer, other) = control.answer(&invite, name, Duration::from_secs(8))?;
        std::fs::write(dir.join("answer.txt.tmp"), &answer).map_err(|e| e.to_string())?;
        std::fs::rename(dir.join("answer.txt.tmp"), dir.join("answer.txt")).map_err(|e| e.to_string())?;
        println!("direct: answered {other}");
        Session::direct(control, name, &other, false)
    }
}
