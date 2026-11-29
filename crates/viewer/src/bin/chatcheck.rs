//! The chat links from the command line, for the gates: joins a room, starts its chat links,
//! sends each other member a numbered text every half second, and prints once a second how
//! each link stands and how many texts came from each member. No windows, no sound.

use media::chat::LinkState;
use media::config::IceConfig;
use media::session::Session;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const USAGE: &str = "usage: chatcheck --server ws://HOST:PORT/ws [--room NAME] [--name NAME] [--stun stun://HOST:PORT|none] [--seconds 30] [--leave-after 0]";

fn main() {
    media::init();
    let (mut server, mut room, mut name) = (None::<String>, "default".to_string(), "chat".to_string());
    let mut ice = IceConfig::default();
    let (mut seconds, mut leave_after) = (30u64, 0u64);
    let argv: Vec<String> = std::env::args().skip(1).collect();
    let mut i = 0;
    while i < argv.len() {
        let (key, val) = (argv[i].as_str(), argv.get(i + 1).cloned().unwrap_or_default());
        match key {
            "--server" => server = Some(val),
            "--room" => room = val,
            "--name" => name = val,
            "--stun" => ice = IceConfig { stun: (val != "none").then_some(val), turn: None, pinned: None },
            "--seconds" => seconds = val.parse().unwrap_or(30),
            "--leave-after" => leave_after = val.parse().unwrap_or(0),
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
    {
        let got = got.clone();
        chat.on_text(move |from, t| {
            if t.starts_with('m') {
                *got.lock().unwrap().entry(from).or_default() += 1;
            }
        });
    }
    let t0 = Instant::now();
    let mut n = 0u64;
    let mut next_print = Duration::from_secs(1);
    loop {
        std::thread::sleep(Duration::from_millis(500));
        let el = t0.elapsed();
        if leave_after > 0 && el >= Duration::from_secs(leave_after) {
            println!("chatcheck: leaving");
            s.leave_and_wait(Duration::from_secs(2));
            return;
        }
        if seconds > 0 && el >= Duration::from_secs(seconds) {
            break;
        }
        n += 1;
        for (id, _) in chat.states() {
            chat.send_text(id, &format!("m{n}"));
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
    s.leave_and_wait(Duration::from_secs(2));
}
