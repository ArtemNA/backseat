//! Makes a temporary room's invite link. For the server's owner only: it needs the same
//! STREAMER_TEMP_SECRET the server has. The room ends after the given time; then nobody
//! joins it and everyone in it is dropped.
//!
//!   maketemp [--hours 24] [--minutes N] [--title "Friday games"] [--base https://host]
//!   maketemp --forever [--title ...]: a lasting room instead (no end), for a server with
//!   owner-only rooms on (STREAMER_OWNER_ROOMS): its link is /j/, as any room's.
//!
//! The link ends with a secret of the room, as the app's invites do (`chat::secret`): made here,
//! it is not known to the server, and who comes without it waits to be let in.

const DEFAULT_BASE: &str = "https://streamer-signaling.onrender.com";

/// 26 signs of the room codes' alphabet: 130 bits.
fn secret() -> String {
    let mut b = [0u8; 26];
    getrandom::getrandom(&mut b).expect("the system's random");
    b.iter().map(|x| b"0123456789ABCDEFGHJKMNPQRSTVWXYZ"[(x & 31) as usize] as char).collect()
}

fn usage() -> ! {
    eprintln!("usage: maketemp [--hours H] [--minutes M] [--forever] [--title TEXT] [--base URL]");
    eprintln!("  needs STREAMER_TEMP_SECRET (the server's); the room lasts 24 hours by default");
    std::process::exit(2);
}

fn main() {
    let mut args = std::env::args().skip(1);
    let (mut secs, mut title, mut base, mut forever) = (None::<u64>, None::<String>, DEFAULT_BASE.to_string(), false);
    while let Some(a) = args.next() {
        let mut value = || args.next().unwrap_or_else(|| usage());
        match a.as_str() {
            "--hours" => secs = Some(value().parse::<f64>().map(|h| (h * 3600.0) as u64).unwrap_or_else(|_| usage())),
            "--minutes" => secs = Some(value().parse::<f64>().map(|m| (m * 60.0) as u64).unwrap_or_else(|_| usage())),
            "--title" => title = Some(value()),
            "--base" => base = value().trim_end_matches('/').to_string(),
            "--forever" => forever = true,
            _ => usage(),
        }
    }
    let secs = secs.unwrap_or(24 * 3600);
    if secs == 0 {
        usage();
    }
    let key = match server::TempKey::from_env() {
        Ok(Some(k)) => k,
        Ok(None) => {
            eprintln!("maketemp: set STREAMER_TEMP_SECRET to the server's secret first");
            std::process::exit(1);
        }
        Err(e) => {
            eprintln!("maketemp: {e}");
            std::process::exit(1);
        }
    };
    let ends = if forever { protocol::temp::FOREVER } else { protocol::temp::now() + secs };
    let code = key.make(ends);
    let shown = code.as_bytes().chunks(4).map(|x| String::from_utf8_lossy(x).into_owned()).collect::<Vec<_>>().join("-");
    let title = title.map(|t| t.trim().chars().take(protocol::MAX_TITLE_LEN).collect::<String>()).filter(|t| !t.is_empty());
    let query = title.as_deref().map(|t| format!("?title={}", server::percent_encode(t))).unwrap_or_default();
    // ("&" before it: the title ends there also for apps that do not know of it.)
    let query = format!("{query}{}#k={}", if query.is_empty() { "" } else { "&" }, secret());
    if forever {
        println!("{base}/j/{shown}{query}");
        eprintln!("code {shown}, a lasting room (no end)");
    } else {
        println!("{base}/t/{shown}{query}");
        eprintln!("code {shown}, ends in {} h {} min (unix {ends})", secs / 3600, secs % 3600 / 60);
    }
}
