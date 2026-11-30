//! The chat from the command line, for the gates: joins a room, starts its chat links,
//! sends each other member a numbered text every half second, and prints once a second how
//! each link stands and how many texts came from each member. With `--db` and `--key` it runs
//! the chat itself (`chat::Engine`): `--script` says what to send when, and every message,
//! delivery and member proven is printed. No windows, no sound.

use media::chat::LinkState;
use media::config::IceConfig;
use media::session::Session;
use std::collections::HashMap;
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

const USAGE: &str = "usage: chatcheck --server ws://HOST:PORT/ws [--room NAME] [--name NAME] [--stun stun://HOST:PORT|none] [--seconds 30] [--leave-after 0] [--db PATH --key PATH [--script \"T:room:TEXT;T:dm:NAME:TEXT\"]]";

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
                "room" => Some(Step { at, kind: "text", to: None, text: p.next()?.into(), done: false }),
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

fn main() {
    media::init();
    let (mut server, mut room, mut name) = (None::<String>, "default".to_string(), "chat".to_string());
    let mut ice = IceConfig::default();
    let (mut seconds, mut leave_after) = (30u64, 0u64);
    let (mut db, mut key, mut script, mut downloads) = (None::<String>, None::<String>, String::new(), None::<String>);
    let mut caps: Vec<u64> = vec![];
    let argv: Vec<String> = std::env::args().skip(1).collect();
    let mut i = 0;
    while i < argv.len() {
        let (k, val) = (argv[i].as_str(), argv.get(i + 1).cloned().unwrap_or_default());
        match k {
            "--server" => server = Some(val),
            "--room" => room = val,
            "--name" => name = val,
            "--stun" => ice = IceConfig { stun: (val != "none").then_some(val), turn: None, pinned: None },
            "--seconds" => seconds = val.parse().unwrap_or(30),
            "--leave-after" => leave_after = val.parse().unwrap_or(0),
            "--db" => db = Some(val),
            "--key" => key = Some(val),
            "--script" => script = val,
            "--downloads" => downloads = Some(val),
            // File limits as the app sets them while live or in voice: "UP DOWN" bytes a second.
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
    let (s, _events) = match Session::join(&server, &room, &name) {
        Ok(x) => x,
        Err(e) => {
            eprintln!("chatcheck: cannot join: {e}");
            std::process::exit(1);
        }
    };
    println!("chatcheck: joined as {}", s.id);
    let chat = s.start_chat(ice).expect("chat links");
    let got: Arc<Mutex<HashMap<u64, u64>>> = Arc::default();
    // The chat itself, when asked for.
    let engine: Option<Arc<chat::Engine>> = match (db, key) {
        (Some(db), Some(key)) => {
            let me = chat::Identity::load_or_create(std::path::Path::new(&key)).expect("chat key");
            let store = chat::SqliteStore::open(std::path::Path::new(&db)).expect("chat store");
            let links: Weak<media::chat::ChatLinks> = Arc::downgrade(&chat);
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
                |ev| match ev {
                    chat::Event::Message { msg, live } => {
                        let conv = if msg.conv.starts_with("dm:") { "dm" } else { "room" };
                        println!("chatmsg {} {conv} {} {}", if live { "live" } else { "sync" }, msg.name, msg.text);
                    }
                    chat::Event::Delivered { id, count } => println!("chatdelivered {id} {count}"),
                    chat::Event::Peer { peer, name, .. } => println!("chatpeer {peer} {name}"),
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
                },
            ));
            println!("chatcheck: chat as {}", &e.my_key()[..12]);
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
    let mut n = 0u64;
    let mut next_print = Duration::from_secs(1);
    loop {
        std::thread::sleep(Duration::from_millis(500));
        let el = t0.elapsed();
        if let Some(e) = &engine {
            e.tick();
            for st in steps.iter_mut().filter(|st| !st.done && el.as_secs() >= st.at) {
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
            for (id, _) in chat.states() {
                chat.send_text(id, &format!("m{n}"));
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
            let peers: Vec<String> = s.peers().iter().filter(|p| p.id != s.id).map(|p| format!("{}={}", p.id, p.name)).collect();
            println!("chat: t {} links [{}] got [{}] away [{}] peers [{}]", el.as_secs(), states.join(" "), counts.join(" "), away.join(" "), peers.join(" "));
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
