//! Signaling server binary. Listens on localhost by default; pass another address to expose
//! it on a network. A hosting service that sets PORT: then it listens on 0.0.0.0:PORT.

use std::time::Duration;

/// An address requested every few minutes (optional, for the deployment's own needs).
/// Empty: off. STREAMER_KEEP_ALIVE_URL overrides it.
const KEEP_ALIVE_URL: &str = "";
const KEEP_ALIVE_EVERY: Duration = Duration::from_secs(4 * 60);
/// A request that has no answer by then is given up, and the next one comes in its time.
const KEEP_ALIVE_WITHIN: Duration = Duration::from_secs(30);

/// One keep-alive request: the answer's status, or why there is none. The whole of it, from the
/// name lookup to the answer, takes at most `within`.
fn keep_alive_once(url: &str, within: Duration) -> Result<u16, String> {
    let config = ureq::Agent::config_builder().timeout_global(Some(within)).http_status_as_error(false).build();
    ureq::Agent::new_with_config(config).get(url).call().map(|r| r.status().as_u16()).map_err(|e| e.to_string())
}

fn keep_alive() {
    let url = std::env::var("STREAMER_KEEP_ALIVE_URL").unwrap_or_else(|_| KEEP_ALIVE_URL.to_string());
    if url.is_empty() {
        return;
    }
    // Tests only: a shorter interval.
    let every = std::env::var("STREAMER_KEEP_ALIVE_SECS").ok().and_then(|s| s.parse().ok()).map(Duration::from_secs).unwrap_or(KEEP_ALIVE_EVERY);
    println!("server: keep-alive request to {url} every {} s", every.as_secs());
    std::thread::spawn(move || loop {
        std::thread::sleep(every);
        match keep_alive_once(&url, KEEP_ALIVE_WITHIN) {
            Ok(200..=299) => println!("server: keep-alive ok"),
            Ok(status) => eprintln!("server: keep-alive got {status}"),
            Err(e) => eprintln!("server: keep-alive failed: {e}"),
        }
    });
}

/// How long a stopping server looks for the one that takes its members over; the hosting service
/// ends the process 30 s after asking it to stop.
const HAND_OVER_WITHIN: Duration = Duration::from_secs(20);

/// So long it gives its rooms to the others of its group, when no server took them over before that.
const LEAVE_WITHIN: Duration = Duration::from_secs(7);

/// Where the server that replaces this one answers: this server's own public address
/// (`https://host`). Not set: off.
fn handoff_url() -> Option<String> {
    std::env::var("STREAMER_HANDOFF_URL").ok().filter(|u| !u.is_empty())
}

/// Returns when the hosting service asks the process to stop.
async fn asked_to_stop() {
    #[cfg(unix)]
    if let Ok(mut term) = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
        term.recv().await;
        return;
    }
    std::future::pending().await
}

#[tokio::main]
async fn main() {
    let listen = std::env::args()
        .nth(1)
        .or_else(|| std::env::var("PORT").ok().map(|p| format!("0.0.0.0:{p}")))
        .unwrap_or_else(|| "127.0.0.1:7800".into());
    let temp = match server::TempKey::from_env() {
        Ok(k) => k,
        Err(e) => {
            eprintln!("server: {e}; temporary rooms are off");
            None
        }
    };
    println!("server: temporary rooms {}", if temp.is_some() { "on" } else { "off (no STREAMER_TEMP_SECRET; nor do people get their places back if the server goes down)" });
    // A public server: only rooms its owner made (signed codes, `maketemp --forever`) and
    // the rooms listed in STREAMER_ALLOWED_ROOMS (codes, comma-separated) open.
    let owner_only = std::env::var("STREAMER_OWNER_ROOMS").ok().filter(|v| matches!(v.trim(), "1" | "on" | "true")).map(|_| {
        std::env::var("STREAMER_ALLOWED_ROOMS").unwrap_or_default().split(',').map(|c| c.trim().replace('-', "").to_ascii_uppercase()).filter(|c| !c.is_empty()).collect::<std::collections::HashSet<String>>()
    });
    // Beside those, rooms anyone makes in the app, by codes this server signs.
    let open = std::env::var("STREAMER_OPEN_ROOMS").ok().filter(|v| matches!(v.trim(), "1" | "on" | "true")).and_then(|_| {
        if temp.is_none() || owner_only.is_none() {
            eprintln!("server: STREAMER_OPEN_ROOMS needs STREAMER_TEMP_SECRET and STREAMER_OWNER_ROOMS=1; it is off");
            return None;
        }
        let header = std::env::var("STREAMER_ADDRESS_HEADER").ok().map(|h| h.trim().to_string()).filter(|h| !h.is_empty());
        let sites = std::env::var("STREAMER_SITES").ok().filter(|s| !s.trim().is_empty());
        let open = server::open::Open::new(header.as_deref()).map(|o| match &sites {
            Some(s) => o.with_sites(s),
            None => o,
        });
        match &open {
            None => eprintln!("server: STREAMER_ADDRESS_HEADER is not a header's name; making rooms is off"),
            Some(_) => println!("server: anyone may make rooms; who asks is known by {}", header.as_deref().unwrap_or("their address (behind a proxy set STREAMER_ADDRESS_HEADER, or nobody is limited)")),
        }
        open
    });
    if let Some(allow) = &owner_only {
        println!("server: owner-only rooms: signed codes and {} listed room(s)", allow.len());
        if temp.is_none() {
            eprintln!("server: owner-only rooms without STREAMER_TEMP_SECRET: only the listed rooms open");
        }
    }
    // The relay (TURN), off unless STREAMER_TURN is set. A mistake in its settings leaves it off
    // and the server running: rooms and direct connections need none of it.
    let relay = match server::turn::Config::from_env() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("server: {e}; the relay is off");
            None
        }
    };
    match &relay {
        None => println!("server: relay off"),
        Some(c) => println!("server: relay on: {:?}, {:?}, a month's limit {}", c.order, protocol::relay::Allow { phone_kbit: c.phone.kbit, ..c.allow }, c.budget.as_ref().map_or("none".into(), |b| format!("{} GB", b.bytes / server::turn::GB))),
    }
    if relay.as_ref().is_some_and(|c| matches!(&c.rooms, server::turn::Rooms::Some { codes, signed: false, open: false } if codes.is_empty())) {
        eprintln!("server: relay on, but STREAMER_TURN_ROOMS names no room: none may use it");
    }
    let smooth = temp.is_some();
    let server = server::Server::with_relay(server::Config::default(), temp, owner_only, relay);
    if let Some(Err(e)) = std::env::var("STREAMER_SOURCE_URL").ok().filter(|u| !u.is_empty()).map(|u| server.set_source(u.trim())) {
        eprintln!("server: STREAMER_SOURCE_URL: {e}; the pages link to Backseat's own code");
    }
    if let Some(open) = open {
        server.set_open(open);
    }
    // Several servers of one owner as one: STREAMER_GROUP names all of them, `0=https://a.example,1=https://b.example`,
    // STREAMER_NUMBER which of them this is.
    if let Some(members) = std::env::var("STREAMER_GROUP").ok().filter(|v| !v.trim().is_empty()) {
        let n = std::env::var("STREAMER_NUMBER").ok().and_then(|n| n.trim().parse().ok());
        let done = n.ok_or("STREAMER_GROUP needs this server's number in STREAMER_NUMBER".into()).and_then(|n| server.set_group(n, &members, Default::default()));
        if let Err(e) = done {
            eprintln!("server: {e}; the group is off");
        }
    }
    // The owner's page, off without a password.
    match std::env::var("STREAMER_ADMIN_PASSWORD").ok().map(|p| p.trim().to_string()).filter(|p| !p.is_empty()) {
        None => println!("server: admin page off (no STREAMER_ADMIN_PASSWORD)"),
        Some(p) => match server::admin::Admin::new(&p, smooth && handoff_url().is_some()) {
            Some(a) => {
                server.set_admin(a);
                println!("server: admin page on, at /admin");
            }
            None => eprintln!("server: STREAMER_ADMIN_PASSWORD is shorter than {} characters; the admin page is off", server::admin::MIN_PASSWORD),
        },
    }
    // Also without the page: rooms deleted there stay deleted.
    match server::list::Store::from_env() {
        Ok(Some(s)) => server.set_store(s),
        Ok(None) => {}
        Err(e) => eprintln!("server: {e}; the list of rooms is not kept over a restart"),
    }
    let listener = match tokio::net::TcpListener::bind(&listen).await {
        Ok(l) => l,
        Err(e) => {
            eprintln!("server: cannot listen on {listen}: {e}");
            std::process::exit(1);
        }
    };
    println!("server: listening on ws://{listen}/ws");
    keep_alive();
    let s = server.clone();
    tokio::spawn(async move {
        let mut last = 0;
        loop {
            tokio::time::sleep(Duration::from_secs(30)).await;
            let now = s.bytes_in.load(std::sync::atomic::Ordering::Relaxed);
            println!("server: {} peers, {} bytes received in the last 30 s", s.peer_count(), now - last);
            last = now;
        }
    });
    // Still serving while it hands over: until then nobody's connection breaks.
    tokio::select! {
        r = tokio::spawn(server::serve(listener, server.clone())) => eprintln!("server: {r:?}"),
        _ = asked_to_stop() => {
            println!("server: asked to stop, {} peers", server.peer_count());
            if let Some(url) = handoff_url() {
                // The new server has them all now, and perhaps newer ones.
                if server.hand_over(&url, HAND_OVER_WITHIN).await {
                    std::process::exit(0);
                }
            }
            if server.leave_group(if handoff_url().is_some() { LEAVE_WITHIN } else { HAND_OVER_WITHIN }).await {
                println!("server: every room is on another server");
            }
            server.save_locks().await;
        }
    }
    // Not a return: that would wait for requests still running.
    std::process::exit(0);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Without a limit the thread waits for good and asks no more.
    #[test]
    fn a_keep_alive_request_that_hangs_is_given_up() {
        // Takes the connection (the system does, before accept) and never answers.
        let silent = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/", silent.local_addr().unwrap());
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || tx.send(keep_alive_once(&url, Duration::from_millis(300))));
        let answer = rx.recv_timeout(Duration::from_secs(10)).expect("still waiting after 10 s");
        assert!(answer.is_err(), "{answer:?}");
    }
}
