//! The chat from the command line, for the gates: joins a room, starts its chat links,
//! sends each other member a numbered text every half second, and prints once a second how
//! each link stands and how many texts came from each member. With `--db` and `--key` it runs
//! the chat itself (`chat::Engine`): `--script` says what to send when, and every message,
//! delivery and member proven is printed. No windows, no sound.
//! STREAMER_DEBUG_SCRIPT_FROM_LINK: the script's seconds count from the first member proven, not
//! from the start: a text sent before anyone is there is refused, and on a slow machine the link
//! can take longer than the first steps.
//!
//! For the stream over the one connection (`media::link`): `--stream MODE` streams the test pattern;
//! `--watch NAME --cycles N [--on S --off S]` watches NAME's stream N times (headless), each
//! for S s, printing the frames each time; `--blast KB` sends that many KB a second of raw data
//! on each link's file channel beside the texts (received bytes are printed).
//!
//! `--stills DIR` (with `--db` and `--key`) asks every member for a picture of their stream every
//! 3 s; those that come are printed and written there as NUMBER.txt (a JPEG in base64).

use media::chat::LinkState;
use media::config::IceConfig;
use media::session::Session;
use std::collections::HashMap;
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

/// Pictures of streams that came (`--stills`).
static STILLS: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

const USAGE: &str = "usage: chatcheck --server ws://HOST:PORT/ws [--room NAME] [--name NAME] [--stun stun://HOST:PORT|none] [--seconds 30] [--leave-after 0] [--stream 720p30] [--watch NAME --cycles 20 --on 6 --off 3] [--blast KB] [--give PROFILE] [--db PATH --key PATH [--script \"T:room:TEXT;T:dm:NAME:TEXT\"] [--stills DIR]]";

/// One scripted step at `at` s: a text to the room (`to` None) or privately to the member
/// named; `kind` "share" (text: a file's path) or "getall" (download every file seen).
struct Step {
    at: u64,
    kind: &'static str,
    to: Option<String>,
    text: String,
    done: bool,
}

fn parse_script(s: &str) -> Vec<Step> {
    s.split(';')
        .filter_map(|x| {
            let mut p = x.splitn(3, ':');
            let at = p.next()?.trim().parse().ok()?;
            match p.next()? {
                // "\n" in a room text is a line break (code blocks in README pictures).
                "room" => Some(Step { at, kind: "text", to: None, text: p.next()?.replace("\\n", "\n"), done: false }),
                "share" => Some(Step { at, kind: "share", to: None, text: p.next()?.into(), done: false }),
                "getall" => Some(Step { at, kind: "getall", to: None, text: String::new(), done: false }),
                "dm" => {
                    let (name, text) = p.next()?.split_once(':')?;
                    Some(Step { at, kind: "text", to: Some(name.into()), text: text.into(), done: false })
                }
                _ => None,
            }
        })
        .collect()
}

/// `--give FILE`: gives that profile to who reads the code printed (`chat::handover`), as the
/// app's "Add a phone" does, saying yes by itself. (Elsewhere the chat has no libcrypto.)
#[cfg(windows)]
fn give_profile(server: &str, file: &str, pass: Vec<String>) {
    use chat::handover::{Giver, Invite, Link, Step};
    struct Files(Weak<media::chat::ChatLinks>);
    impl Link for Files {
        fn send_data(&self, peer: u64, data: Vec<u8>) -> bool {
            self.0.upgrade().is_some_and(|l| l.send_data(peer, data))
        }
        fn buffered(&self, peer: u64) -> Option<u64> {
            self.0.upgrade()?.buffered(peer)
        }
    }
    let invite = Invite::new(server).expect("a key");
    println!("give: {}", invite.text());
    let (s, _events) = Session::join_service(server, &invite.room(), "pc", pass).expect("joined");
    let links = s.start_chat(IceConfig { stun: None, pinned: None, ..Default::default() }).expect("chat links");
    let file = file.to_string();
    let giver = Giver::new(invite, Files(Arc::downgrade(&links)), move || std::fs::read(&file).map_err(|e| e.to_string()));
    let g = giver.clone();
    links.on_text(move |peer, t| g.on_text(peer, &t));
    while !giver.over() {
        if let Step::Asked(who) = giver.step() {
            println!("give: asked by {who}");
            giver.answer(true);
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    println!("give: {:?}", giver.step());
    s.leave_and_wait(Duration::from_secs(1));
}

fn main() {
    media::init();
    let (mut server, mut room, mut name) = (None::<String>, "default".to_string(), "chat".to_string());
    let mut ice = IceConfig::default();
    let (mut seconds, mut leave_after) = (30u64, 0u64);
    let (mut db, mut key, mut script, mut downloads) = (None::<String>, None::<String>, String::new(), None::<String>);
    let mut caps: Vec<u64> = vec![];
    let (mut stream, mut watch, mut cycles, mut on, mut off, mut blast) = (None::<String>, None::<String>, 20u32, 6u64, 3u64, 0usize);
    // Voice: in it all along with a tone (`--voice HZ`).
    let mut voice_tone = None::<f64>;
    let mut stream_kbit = 3000u32;
    let mut stills = None::<String>;
    #[cfg(windows)]
    let mut give = None::<String>;
    // Media waits for the chat's link proof, as in the app (`--prove 1`, with --db and --key).
    let mut prove = false;
    let argv: Vec<String> = std::env::args().skip(1).collect();
    let mut i = 0;
    while i < argv.len() {
        let (k, val) = (argv[i].as_str(), argv.get(i + 1).cloned().unwrap_or_default());
        match k {
            "--server" => server = Some(val),
            "--room" => room = val,
            "--name" => name = val,
            "--stun" => ice = IceConfig { stun: (val != "none").then_some(val), ..IceConfig::default() },
            "--seconds" => seconds = val.parse().unwrap_or(30),
            "--leave-after" => leave_after = val.parse().unwrap_or(0),
            "--db" => db = Some(val),
            "--key" => key = Some(val),
            "--script" => script = val,
            #[cfg(windows)]
            "--give" => give = Some(val),
            "--downloads" => downloads = Some(val),
            "--stills" => stills = Some(val),
            // File limits as the app sets them while live or in voice: "UP DOWN" bytes a second.
            "--stream" => stream = Some(val),
            "--watch" => watch = Some(val),
            "--cycles" => cycles = val.parse().unwrap_or(20),
            "--on" => on = val.parse().unwrap_or(6),
            "--off" => off = val.parse().unwrap_or(3),
            "--blast" => blast = val.parse().unwrap_or(0),
            "--voice" => voice_tone = val.parse().ok(),
            "--prove" => prove = val == "1",
            "--kbit" => stream_kbit = val.parse().unwrap_or(3000),
            "--caps" => caps = val.split([',', ' ']).filter_map(|x| x.parse().ok()).collect(),
            _ => {
                eprintln!("{USAGE}");
                std::process::exit(2);
            }
        }
        i += 2;
    }
    let Some(server) = server else {
        eprintln!("{USAGE}");
        std::process::exit(2);
    };
    #[cfg(windows)]
    if let Some(file) = give {
        return give_profile(&server, &file, vec![room]);
    }
    let started = Instant::now();
    // Tests only: STREAMER_DEBUG_NET_BLACKOUT and the like put this member's one connections
    // through the test relay (none when nothing is asked: `Impairment::active`).
    media::netsim::set_link_impairment(media::netsim::Impairment::default());
    let (s, _events) = match Session::join(&server, &room, &name) {
        Ok(x) => x,
        Err(e) => {
            eprintln!("chatcheck: cannot join: {e}");
            std::process::exit(1);
        }
    };
    println!("chatcheck: joined as {}", s.id);
    let chat = s.start_chat(ice).expect("chat links");
    if let Some(mode) = &stream {
        let cfg = media::config::HostConfig {
            mode: media::config::VideoMode::parse(mode).expect("mode"),
            kbit: stream_kbit,
            codec: media::config::Codec::parse("h264").expect("codec"),
            keyframe_secs: 2,
            audio: true,
            audio_pid: None,
            audio_exclude: Vec::new(),
            source: media::config::Source::Bars,
        };
        match s.start_streaming(cfg) {
            Ok(_) => println!("chatcheck: streaming {mode} h264"),
            Err(e) => {
                eprintln!("chatcheck: cannot stream: {e}");
                std::process::exit(1);
            }
        }
    }
    if let Some(name) = watch.clone() {
        let (s, chat) = (s.clone(), chat.clone());
        std::thread::spawn(move || {
            for k in 1..=cycles {
                let t = Instant::now();
                let id = loop {
                    if let Some(p) = s.peers().into_iter().find(|p| p.streaming && p.name == name && p.id != s.id) {
                        break Some(p.id);
                    }
                    if t.elapsed() > Duration::from_secs(20) {
                        break None;
                    }
                    std::thread::sleep(Duration::from_millis(100));
                };
                let Some(id) = id else {
                    println!("cycle {k} no stream of {name}");
                    return;
                };
                while t.elapsed() < Duration::from_secs(20) && !chat.peer(id).is_some_and(|p| p.up()) {
                    std::thread::sleep(Duration::from_millis(100));
                }
                println!("cycle {k} start");
                let cfg = media::config::ViewerConfig { headless: true, ..Default::default() };
                match s.watch(id, cfg, None) {
                    Ok(w) => {
                        std::thread::sleep(Duration::from_secs(1));
                        let f0 = w.viewer.stats.frames.load(std::sync::atomic::Ordering::Relaxed);
                        // Frames so far each second (a break of the pair's connection shows here).
                        let until = Instant::now() + Duration::from_secs(on.saturating_sub(1).max(1));
                        while Instant::now() < until {
                            std::thread::sleep(Duration::from_secs(1).min(until.saturating_duration_since(Instant::now())));
                            println!("watch {k} at {} s frames {} link true", started.elapsed().as_secs(), w.viewer.stats.frames.load(std::sync::atomic::Ordering::Relaxed) - f0);
                        }
                        let f1 = w.viewer.stats.frames.load(std::sync::atomic::Ordering::Relaxed);
                        println!("cycle {k} frames {} in {} s, over the one connection true", f1 - f0, on.saturating_sub(1).max(1));
                    }
                    Err(e) => println!("cycle {k} watch failed: {e}"),
                }
                s.unwatch(id);
                std::thread::sleep(Duration::from_secs(off));
            }
            println!("cycles done");
        });
    }
    if let Some(tone) = voice_tone {
        let s = s.clone();
        let cfg = media::voice::VoiceConfig { test_tone: Some(tone), silent: true, ..Default::default() };
        std::thread::spawn(move || {
            let v = match s.join_voice(cfg) {
                Ok(v) => v,
                Err(e) => {
                    println!("voice: cannot join: {e}");
                    return;
                }
            };
            // Each second: each peer's loudest of the last moments ("true": over the pair's
            // one connection, as every voice is; the gates read it).
            loop {
                std::thread::sleep(Duration::from_secs(1));
                let heard: Vec<String> = v.peer_db().iter().map(|(id, db)| format!("{id}:{db:.0}:true")).collect();
                println!("voice at {} s heard [{}]", started.elapsed().as_secs(), heard.join(" "));
            }
        });
    }
    let data_in = Arc::new(std::sync::atomic::AtomicU64::new(0));
    let mut data_out = 0u64;
    let got: Arc<Mutex<HashMap<u64, u64>>> = Arc::default();
    // The chat itself, when asked for.
    let engine: Option<Arc<chat::Engine>> = match (db, key) {
        (Some(db), Some(key)) => {
            let me = chat::Identity::load_or_create(std::path::Path::new(&key)).expect("chat key");
            let store = chat::SqliteStore::open(std::path::Path::new(&db)).expect("chat store");
            let links: Weak<media::chat::ChatLinks> = Arc::downgrade(&chat);
            let proofs = links.clone();
            let stills_to = stills.clone();
            if prove {
                chat.require_proof();
            }
            let e = Arc::new(chat::Engine::new(
                me,
                &name,
                chat::room_conv(&room),
                Box::new(store),
                move |to, f| {
                    if let Some(l) = links.upgrade() {
                        l.send_text(to, f);
                    }
                },
                move |ev| match ev {
                    chat::Event::Message { msg, live } => {
                        let conv = if msg.conv.starts_with("dm:") { "dm" } else { "room" };
                        println!("chatmsg {} {conv} {} {}", if live { "live" } else { "sync" }, msg.name, msg.text);
                    }
                    chat::Event::Delivered { id, count } => println!("chatdelivered {id} {count}"),
                    chat::Event::Peer { peer, name, .. } => {
                        println!("chatpeer {peer} {name}");
                        if let (Some(l), Some(on)) = (proofs.upgrade(), media::chat::current_link()) {
                            l.proven_on(peer, &on);
                        }
                    }
                    chat::Event::Invited { peer, name, .. } => println!("chatinvited {peer} {name}"),
                    chat::Event::PeerGone { peer } => println!("chatpeergone {peer}"),
                    chat::Event::File { file_id, state } => match state {
                        chat::FileState::Done { path } => println!("chatfile {} done {}", &file_id[..8], path.display()),
                        chat::FileState::Failed { why } => println!("chatfile {} failed {why}", &file_id[..8]),
                        chat::FileState::Waiting { received } => println!("chatfile {} waiting {received}", &file_id[..8]),
                        chat::FileState::Downloading { received, size, bps, limited } => println!("chatfile {} at {received} of {size} ({} KB/s{})", &file_id[..8], bps / 1024, if limited { ", limited" } else { "" }),
                        chat::FileState::Remote => {}
                    },
                    chat::Event::Upload { file_id, peer, sent, size } => {
                        if sent == size {
                            println!("chatupload {} to {peer} done {size}", &file_id[..8]);
                        }
                    }
                    chat::Event::Cancelled { id } => println!("chatcancelled {id}"),
                    chat::Event::Read => println!("chatread"),
                    chat::Event::Folded { .. } => println!("chatfolded"),
                    chat::Event::Busy { peer, since, now } => println!("chatbusy {peer} {since:?} {now}"),
                    chat::Event::Hidden { rooms } => println!("chathidden {}", rooms.iter().filter(|r| r.on).count()),
                    chat::Event::Direct { name, what, .. } => println!("chatdirect {what} from {name}"),
                    chat::Event::StillAsked { peer } => println!("chatstillasked {peer}"),
                    chat::Event::Still { peer, ms, jpeg } => {
                        let n = STILLS.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                        println!("chatstill {n} from {peer} taken {ms} ms ago, {} long", jpeg.len());
                        if let Some(dir) = &stills_to {
                            let _ = std::fs::write(std::path::Path::new(dir).join(format!("{n}.txt")), jpeg);
                        }
                    }
                    chat::Event::KeyChanged { name, .. } => println!("chatkeychanged {name}"),
                    chat::Event::TooOld { peer } => println!("chattooold {peer}"),
                    chat::Event::InBetween { name, .. } => println!("chatinbetween {name}"),
                },
            ));
            println!("chatcheck: chat as {}", &e.my_key()[..12]);
            // Link proofs name their link (both DTLS fingerprints), as the app's.
            let wl = Arc::downgrade(&chat);
            e.set_binding(move |id| wl.upgrade().and_then(|c| c.binding(id)));
            let w = Arc::downgrade(&e);
            chat.on_link(move |id, open| {
                if let Some(e) = w.upgrade() {
                    if open {
                        e.link_open(id)
                    } else {
                        e.link_closed(id)
                    }
                }
            });
            if let Some(d) = &downloads {
                struct L(Weak<media::chat::ChatLinks>);
                impl chat::DataLink for L {
                    fn send_data(&self, peer: u64, data: Vec<u8>) -> bool {
                        self.0.upgrade().is_some_and(|l| l.send_data(peer, data))
                    }
                    fn buffered(&self, peer: u64) -> Option<u64> {
                        self.0.upgrade()?.buffered(peer)
                    }
                    fn max_file(&self, peer: u64) -> Option<u64> {
                        self.0.upgrade()?.relay_limits(peer).map(|a| a.max_file)
                    }
                    fn chat(&self, peer: u64) -> bool {
                        self.0.upgrade().and_then(|l| l.relay_limits(peer)).is_none_or(|a| a.chat)
                    }
                }
                e.attach_files(Arc::new(L(Arc::downgrade(&chat))), d.into());
                if caps.len() == 2 {
                    e.set_file_caps(caps[0], caps[1]);
                }
                let w = Arc::downgrade(&e);
                chat.on_data(move |peer, data| {
                    if let Some(e) = w.upgrade() {
                        e.on_data(peer, &data);
                    }
                });
            }
            Some(e)
        }
        _ => None,
    };
    if engine.is_none() {
        let d = data_in.clone();
        chat.on_data(move |_, data| {
            d.fetch_add(data.len() as u64, std::sync::atomic::Ordering::Relaxed);
        });
    }
    {
        let (got, engine) = (got.clone(), engine.clone());
        chat.on_text(move |from, t| {
            if t.starts_with('m') {
                *got.lock().unwrap().entry(from).or_default() += 1;
            } else if let Some(e) = &engine {
                e.on_frame(from, &t);
            }
        });
    }
    let mut steps = parse_script(&script);
    let t0 = Instant::now();
    // Since when the script runs; None: nobody is there yet.
    let mut script_t0 = std::env::var_os("STREAMER_DEBUG_SCRIPT_FROM_LINK").is_none().then_some(t0);
    let mut n = 0u64;
    let mut next_still = Duration::ZERO;
    let mut next_print = Duration::from_secs(1);
    loop {
        std::thread::sleep(Duration::from_millis(500));
        let el = t0.elapsed();
        if let Some(e) = &engine {
            e.tick();
            if stills.is_some() && el >= next_still {
                next_still = el + Duration::from_secs(3);
                for (peer, _, _) in e.peers() {
                    println!("chatstill asked {peer} {}", e.ask_still(peer));
                }
            }
            if script_t0.is_none() && !e.peers().is_empty() {
                script_t0 = Some(Instant::now());
                println!("chatcheck: the script starts, {:.1} s after the start", el.as_secs_f64());
            }
            for st in steps.iter_mut().filter(|st| !st.done && script_t0.is_some_and(|t| t.elapsed().as_secs() >= st.at)) {
                st.done = true;
                if st.kind == "share" {
                    // Hashing a big file takes a while: off this loop.
                    let (e2, path) = (e.clone(), st.text.clone());
                    std::thread::spawn(move || match e2.share(e2.room(), "", &[path.clone().into()]) {
                        Ok(m) => println!("chatshared {} {} {path}", &m.files[0].file_id[..8], m.files[0].size),
                        Err(err) => println!("chatshared err:{err:?} {path}"),
                    });
                    continue;
                }
                if st.kind == "getall" {
                    for m in e.history(e.room(), None, 1000) {
                        for f in m.files {
                            match e.download(&f.file_id) {
                                Ok(()) => println!("chatget {} {}", &f.file_id[..8], f.name),
                                Err(err) => println!("chatget err {err}"),
                            }
                        }
                    }
                    continue;
                }
                let conv = match &st.to {
                    None => e.room().to_string(),
                    Some(who) => match e.peers().into_iter().find(|(_, _, n)| n == who) {
                        Some((_, k, _)) => chat::dm_conv(e.my_key(), &k),
                        None => {
                            println!("chatsent err:NoSuchMember dm {}", st.text);
                            continue;
                        }
                    },
                };
                match e.send(&conv, &st.text, None) {
                    Ok(m) => println!("chatsent ok {} {} {}", if st.to.is_some() { "dm" } else { "room" }, m.id, st.text),
                    Err(err) => println!("chatsent err:{err:?} {} {}", if st.to.is_some() { "dm" } else { "room" }, st.text),
                }
            }
        }
        if leave_after > 0 && el >= Duration::from_secs(leave_after) {
            println!("chatcheck: leaving");
            break;
        }
        if seconds > 0 && el >= Duration::from_secs(seconds) {
            break;
        }
        if engine.is_none() {
            n += 1;
            for (id, st) in chat.states() {
                chat.send_text(id, &format!("m{n}"));
                // Raw data on the file channel, half a second's worth, while little waits.
                if blast > 0 && matches!(st, LinkState::Open) && chat.buffered(id).unwrap_or(u64::MAX) < 1_000_000 {
                    for _ in 0..(blast / 2 / 16).max(1) {
                        if chat.send_data(id, vec![0x5a; 16 * 1024]) {
                            data_out += 16 * 1024;
                        }
                    }
                }
            }
        }
        if el >= next_print {
            next_print += Duration::from_secs(1);
            let states: Vec<String> = chat
                .states()
                .iter()
                .map(|(id, st)| format!("{id}:{}", match st {
                    LinkState::Open => "open",
                    LinkState::Punching => "punching",
                    LinkState::Connecting => "connecting",
                }))
                .collect();
            let g = got.lock().unwrap();
            let mut counts: Vec<String> = g.iter().map(|(id, c)| format!("{id}:{c}")).collect();
            counts.sort();
            let mut away: Vec<u64> = s.away_peers().into_iter().collect();
            away.sort();
            let away: Vec<String> = away.iter().map(|x| x.to_string()).collect();
            let mut indirect: Vec<u64> = s.direct_peers().into_iter().collect();
            indirect.sort();
            let indirect: Vec<String> = indirect.iter().map(|x| x.to_string()).collect();
            let peers: Vec<String> = s.peers().iter().filter(|p| p.id != s.id).map(|p| format!("{}={}", p.id, p.name)).collect();
            let relayed: Vec<String> = chat.states().iter().filter(|(id, _)| chat.relay_limits(*id).is_some()).map(|(id, _)| id.to_string()).collect();
            let mut ways: Vec<String> = chat.stream_ways().iter().map(|(id, ok)| format!("{id}:{}", if *ok { "yes" } else { "no" })).collect();
            ways.sort();
            println!("chat: t {} links [{}] got [{}] away [{}] peers [{}] direct [{}] relay [{}] data out {} KB in {} KB streams [{}]", el.as_secs(), states.join(" "), counts.join(" "), away.join(" "), peers.join(" "), indirect.join(" "), relayed.join(" "), data_out / 1024, data_in.load(std::sync::atomic::Ordering::Relaxed) / 1024, ways.join(" "));
        }
    }
    if let Some(e) = &engine {
        let texts = |conv: &str| e.history(conv, None, 1000).iter().map(|m| m.text.clone()).collect::<Vec<_>>().join(",");
        println!("history room [{}]", texts(e.room()));
        let mut dms: Vec<String> = e.history_convs().into_iter().filter(|c| c.starts_with("dm:")).map(|c| texts(&c)).collect();
        dms.sort();
        println!("history dm [{}]", dms.join(","));
    }
    s.leave_and_wait(Duration::from_secs(2));
}
