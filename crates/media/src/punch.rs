//! Hole punching for peers whose direct connection failed (ICE failed): one side's NAT keeps
//! the same public port for every destination ("easy"), the other's gives a new random port
//! to each destination ("hard": a provider's CGNAT; 2026-11-28 a friend's provider moved them
//! behind one and every connection failed). The "birthday" trick (as Tailscale does): the
//! hard side opens many sockets and sends from each to the easy side's address (many random
//! mappings, all waiting for it); the easy side sends to random ports of the hard side's
//! address until one lands in such a mapping (measured: 267 probes, 0.5 s). Two easy sides
//! just send to each other. Two hard sides cannot be helped.
//!
//! The winning socket is closed and its local port handed to the connection's ICE agent
//! (`IceConfig::pinned`): the NAT keeps the hole (it never learns the socket closed), and the
//! agent is told the other side's punched address as one more candidate.
//!
//! The two sides talk through the server like for everything else ("p/" signals): each sends
//! "info <kind> <address>" for a slot (`SLOT`), then both punch.

use std::collections::HashMap;
use std::net::{Ipv4Addr, SocketAddr, ToSocketAddrs, UdpSocket};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub type PeerId = u64;

/// Where a punched connection's ICE agent must sit, and whom it reaches there.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Pinned {
    /// Our local UDP port (the NAT's hole is on it).
    pub port: u16,
    /// The other side's public address through the hole.
    pub peer: SocketAddr,
}

/// What a NAT does with a socket's outgoing packets.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// The same public address for every destination: `addr` is this socket's.
    Easy(SocketAddr),
    /// A new public port for each destination: only the IP is known.
    Hard(Ipv4Addr),
}

const STUN_SERVERS: [&str; 2] = ["stun.l.google.com:19302", "stun.cloudflare.com:3478"];
/// The hard side's sockets. Fewer outside Windows: a macOS app may have only 256 file
/// descriptors in all.
const SOCKETS: usize = if cfg!(windows) { 256 } else { 128 };
/// What is punched for: the pair's one connection (messages for other slots, 0.4's own voice and
/// stream connections, are ignored).
pub const SLOT: &str = "chat";
/// How long a punch may take before it is given up.
const PUNCH_FOR: Duration = Duration::from_secs(15);
/// Probes the easy side sends in a round at most. Each is an entry in its router's NAT table
/// (a cheap router has a few thousand); against 256 of the hard side's ports 3,000 random
/// ones miss all of them with odds of e^(-3000*256/64512), about 1 in 150,000 (128 sockets
/// outside Windows: 1 in 400). Then it only listens for an answer till the round ends.
const MAX_PROBES: u64 = 3000;
/// How long to wait for the other side's "info".
const INFO_WAIT: Duration = Duration::from_secs(6);

struct Rng(u64);
impl Rng {
    fn new() -> Self {
        let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos() as u64).unwrap_or(1);
        Self(t ^ 0x9e37_79b9_7f4a_7c15 | 1)
    }
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
}

/// Tests only: STREAMER_DEBUG_PUNCH_LOCAL: no STUN; the "public" address is this machine's
/// own LAN address and the local port (the ICE agent leaves loopback out), and the kind is
/// STREAMER_DEBUG_PUNCH_KIND ("easy" or "hard", default easy).
fn local_test() -> Option<&'static str> {
    std::env::var_os("STREAMER_DEBUG_PUNCH_LOCAL")?;
    Some(if std::env::var("STREAMER_DEBUG_PUNCH_KIND").ok().as_deref() == Some("hard") { "hard" } else { "easy" })
}

fn bind() -> std::io::Result<UdpSocket> {
    let s = UdpSocket::bind("0.0.0.0:0")?;
    s.set_nonblocking(true)?;
    Ok(s)
}

/// `sock`'s public address as `server` sees it (STUN binding, XOR-MAPPED-ADDRESS).
fn stun(sock: &UdpSocket, server: &str, rng: &mut Rng) -> Option<SocketAddr> {
    let server = server.to_socket_addrs().ok()?.find(|a| a.is_ipv4())?;
    let mut req = vec![0u8, 1, 0, 0, 0x21, 0x12, 0xA4, 0x42];
    let id: Vec<u8> = (0..12).map(|_| rng.next() as u8).collect();
    req.extend(&id);
    let mut buf = [0u8; 512];
    for _ in 0..4 {
        let _ = sock.send_to(&req, server);
        let until = Instant::now() + Duration::from_millis(500);
        while Instant::now() < until {
            match sock.recv_from(&mut buf) {
                Ok((n, from)) if from == server && n >= 20 && buf[8..20] == id[..] => return mapped(&buf[..n]),
                Ok(_) => {}
                Err(_) => std::thread::sleep(Duration::from_millis(5)),
            }
        }
    }
    None
}

fn mapped(m: &[u8]) -> Option<SocketAddr> {
    let mut i = 20;
    while i + 4 <= m.len() {
        let (t, l) = (u16::from_be_bytes([m[i], m[i + 1]]), u16::from_be_bytes([m[i + 2], m[i + 3]]) as usize);
        if t == 0x0020 && l >= 8 && i + 12 <= m.len() && m[i + 5] == 1 {
            let port = u16::from_be_bytes([m[i + 6], m[i + 7]]) ^ 0x2112;
            let ip = Ipv4Addr::new(m[i + 8] ^ 0x21, m[i + 9] ^ 0x12, m[i + 10] ^ 0xA4, m[i + 11] ^ 0x42);
            return Some(SocketAddr::new(ip.into(), port));
        }
        i += 4 + l.div_ceil(4) * 4;
    }
    None
}

/// The NAT's kind for `sock` (two STUN servers: the same port for both is easy).
fn kind_of(sock: &UdpSocket, rng: &mut Rng) -> Option<Kind> {
    if let Some(k) = local_test() {
        let port = sock.local_addr().ok()?.port();
        // The address a packet to the internet would leave from (nothing is sent).
        let probe = UdpSocket::bind("0.0.0.0:0").ok()?;
        probe.connect("192.0.2.1:9").ok()?;
        let std::net::IpAddr::V4(ip) = probe.local_addr().ok()?.ip() else { return None };
        return Some(if k == "hard" { Kind::Hard(ip) } else { Kind::Easy(SocketAddr::new(ip.into(), port)) });
    }
    // The unit tests ask nobody on the internet. While a punch waits for the servers' answer (10 s
    // and more where a name is slow to resolve) a link that lost a message is not made anew, and
    // the tests of that failed now and then for nothing of ours.
    if cfg!(test) {
        return None;
    }
    let a = stun(sock, STUN_SERVERS[0], rng)?;
    let b = stun(sock, STUN_SERVERS[1], rng);
    let std::net::IpAddr::V4(ip) = a.ip() else { return None };
    // Without the second answer the kind cannot be told: a provider's NAT taken for an easy
    // one costs a round of probing for nothing.
    let b = b?;
    Some(if b != a { Kind::Hard(ip) } else { Kind::Easy(a) })
}

fn info_text(k: Kind) -> String {
    match k {
        Kind::Easy(a) => format!("easy {a}"),
        Kind::Hard(ip) => format!("hard {ip}"),
    }
}

fn parse_info(s: &str) -> Option<Kind> {
    let (k, a) = s.split_once(' ')?;
    // An address a member gives us is one we will send probes to: not ours, not everyone's,
    // not a low port.
    // A public address only (one on our own network needs no punching; a test plays NATs
    // with this machine's LAN address).
    let usable = |ip: Ipv4Addr| {
        let o = ip.octets();
        let local = ip.is_private() || ip.is_link_local() || ip.is_loopback() || (o[0] == 100 && (64..128).contains(&o[1]));
        !(ip.is_unspecified() || ip.is_multicast() || ip.is_broadcast() || (local && local_test().is_none() && !cfg!(test)))
    };
    match k {
        "easy" => a.parse::<SocketAddr>().ok().filter(|a| a.port() >= 1024 && matches!(a.ip(), std::net::IpAddr::V4(ip) if usable(ip))).map(Kind::Easy),
        "hard" => a.parse::<Ipv4Addr>().ok().filter(|ip| usable(*ip)).map(Kind::Hard),
        _ => None,
    }
}

const PROBE: &[u8] = b"BSP1-probe";
const OK: &[u8] = b"BSP1-ok";

/// Tests only: the played NATs of all tests on a machine share its one address, and two pairs that
/// punch at once now and then took each other's probes for the other side's (2026-12-25).
/// STREAMER_DEBUG_PUNCH_LOCAL=<name>: the probes carry the name, and others are not taken.
/// "1": plain probes, as with a build that does not know this.
fn named(word: &[u8]) -> Vec<u8> {
    static NAME: std::sync::OnceLock<Vec<u8>> = std::sync::OnceLock::new();
    let name = NAME.get_or_init(|| std::env::var("STREAMER_DEBUG_PUNCH_LOCAL").ok().filter(|v| v != "1").map(|v| format!(" {}", v.chars().take(40).collect::<String>()).into_bytes()).unwrap_or_default());
    [word, name].concat()
}

/// A packet of the other side's punch.
fn is_probe(b: &[u8]) -> bool {
    b == named(PROBE)
}

/// The other side's answer to ours.
fn is_ok(b: &[u8]) -> bool {
    b == named(OK)
}

/// A frame of a control link over the hole (`crate::udplink`): the other side has its hole
/// and went on (its answers may all have been lost).
fn link_frame(b: &[u8]) -> bool {
    b.starts_with(b"BSL1")
}

/// What a socket lets in. Behind a real NAT that filters by port (most home routers), only
/// packets from addresses it sent to; tests (STREAMER_DEBUG_PUNCH_LOCAL) play that filter
/// here, or the hard side's probes would come straight in and hide how it really goes: the
/// easy side hears the hard side's answer, not its probe (round 1 of review: the easy side
/// took only probes and missed every answer).
struct Filter {
    strict: bool,
    /// Where we sent, and when last: a router keeps the way open for a while (`WAY_KEPT`).
    sent: HashMap<SocketAddr, Instant>,
}

/// How long a played NAT lets answers in after a packet out. Real ones: 30 to 120 s.
const WAY_KEPT: Duration = Duration::from_secs(60);

impl Filter {
    fn new() -> Self {
        Self { strict: local_test().is_some(), sent: Default::default() }
    }
    fn sent(&mut self, to: SocketAddr) {
        if self.strict {
            self.sent.insert(to, Instant::now());
        }
    }
    fn lets_in(&self, from: SocketAddr) -> bool {
        (!self.strict || self.sent.get(&from).is_some_and(|t| t.elapsed() < WAY_KEPT)) && !deaf()
    }
}

/// Tests only: STREAMER_DEBUG_PUNCH_DEAF=<from>-<to>: between those seconds after the first
/// punch nothing that comes in is heard on the easy side: a path that loses one side's packets
/// (2026-12-23: the friend heard our probes each time, we heard none of his answers).
fn deaf() -> bool {
    static AT: std::sync::OnceLock<Option<(Instant, f64, f64)>> = std::sync::OnceLock::new();
    AT.get_or_init(|| {
        let v = std::env::var("STREAMER_DEBUG_PUNCH_DEAF").ok()?;
        let (a, b) = v.split_once('-')?;
        Some((Instant::now(), a.parse().ok()?, b.parse().ok()?))
    })
    .is_some_and(|(t, a, b)| (a..b).contains(&t.elapsed().as_secs_f64()))
}

/// After a hole: tells the other side for a moment, so one lost packet does not leave it
/// without (the other side stops probing once it has its hole).
fn confirm(sock: &UdpSocket, peer: SocketAddr) {
    let ok = named(OK);
    for _ in 0..10 {
        let _ = sock.send_to(&ok, peer);
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Easy side, the other easy: both send to each other's address until one gets through.
fn punch_easy_easy(sock: &UdpSocket, peer: SocketAddr, until: Instant) -> Option<Pinned> {
    let probe = named(PROBE);
    let mut buf = [0u8; 64];
    let mut next = Instant::now();
    let mut filter = Filter::new();
    while Instant::now() < until {
        if Instant::now() >= next {
            let _ = sock.send_to(&probe, peer);
            filter.sent(peer);
            next += Duration::from_millis(50);
        }
        match sock.recv_from(&mut buf) {
            Ok((n, from)) if from == peer && filter.lets_in(from) && (is_probe(&buf[..n]) || is_ok(&buf[..n]) || link_frame(&buf[..n])) => {
                confirm(sock, peer);
                return Some(Pinned { port: sock.local_addr().ok()?.port(), peer });
            }
            Ok(_) => {}
            Err(_) => std::thread::sleep(Duration::from_millis(1)),
        }
    }
    None
}

/// Easy side, the other hard: probes random ports of `ip` (~500 a second; a late wake sends
/// what it missed, up to 10 at once) until the hard side's probe or answer comes in through
/// one of them.
fn punch_easy_hard(sock: &UdpSocket, ip: Ipv4Addr, until: Instant, rng: &mut Rng) -> Option<Pinned> {
    punch_easy_hard_while(sock, ip, until, rng, &mut Filter::new(), &mut 0, &|| true)
}

/// Hard-side punches running at once, at most.
const HARD_AT_ONCE: usize = 2;
static HARD_RUNNING: Mutex<usize> = Mutex::new(0);
static HARD_FREED: std::sync::Condvar = std::sync::Condvar::new();

/// A turn among the hard-side punches (`HARD_AT_ONCE`), given back when dropped.
struct HardTurn;

impl HardTurn {
    /// A turn, waited for until `by` at the latest (`None` then).
    fn take(by: Instant) -> Option<Self> {
        let mut n = HARD_RUNNING.lock().unwrap();
        while *n >= HARD_AT_ONCE {
            let left = by.checked_duration_since(Instant::now()).filter(|d| !d.is_zero())?;
            n = HARD_FREED.wait_timeout(n, left).unwrap().0;
        }
        *n += 1;
        Some(HardTurn)
    }
}

impl Drop for HardTurn {
    fn drop(&mut self) {
        *HARD_RUNNING.lock().unwrap() -= 1;
        // All: one woken waiter may be just giving up at its deadline.
        HARD_FREED.notify_all();
    }
}

/// An address for the log with its last part hidden (logs are sent in bug reports).
pub(crate) fn masked(a: SocketAddr) -> String {
    match a.ip() {
        std::net::IpAddr::V4(ip) => {
            let o = ip.octets();
            format!("{}.{}.x.x:{}", o[0], o[1], a.port())
        }
        std::net::IpAddr::V6(ip) => format!("{:x}:{:x}:…:{}", ip.segments()[0], ip.segments()[1], a.port()),
    }
}

/// `to` is `sock`'s own port on an address of this computer.
fn is_own(sock: &UdpSocket, to: SocketAddr) -> bool {
    sock.local_addr().is_ok_and(|me| me.port() == to.port()) && (to.ip().is_loopback() || UdpSocket::bind((to.ip(), 0)).is_ok())
}

/// `punch_easy_hard`, given up when `go()` says no.
fn punch_easy_hard_while(sock: &UdpSocket, ip: Ipv4Addr, until: Instant, rng: &mut Rng, filter: &mut Filter, sent: &mut u64, go: &dyn Fn() -> bool) -> Option<Pinned> {
    let probe = named(PROBE);
    let mut buf = [0u8; 64];
    let mut next = Instant::now();
    while Instant::now() < until && go() {
        let mut burst = 0;
        while *sent < MAX_PROBES && Instant::now() >= next && burst < 10 {
            let to = SocketAddr::new(ip.into(), 1024 + (rng.next() % (65536 - 1024)) as u16);
            // Not our own port: with both sides on one address (tests; one network) a probe
            // to it came back to us and read as the other side's (we punched to ourselves).
            if is_own(sock, to) {
                continue;
            }
            let _ = sock.send_to(&probe, to);
            filter.sent(to);
            next += Duration::from_millis(2);
            burst += 1;
            *sent += 1;
        }
        if burst == 10 {
            next = Instant::now();
        }
        match sock.recv_from(&mut buf) {
            // STREAMER_DEBUG_PUNCH_EASY_NO_OK: the hard side's answer is not taken (the spoiled
            // variant: as in the first beta).
            Ok((n, from)) if from.ip() == std::net::IpAddr::V4(ip) && filter.lets_in(from) && (is_probe(&buf[..n]) || ((is_ok(&buf[..n]) || link_frame(&buf[..n])) && std::env::var_os("STREAMER_DEBUG_PUNCH_EASY_NO_OK").is_none())) => {
                eprintln!("punch: in after {sent} probes");
                confirm(sock, from);
                return Some(Pinned { port: sock.local_addr().ok()?.port(), peer: from });
            }
            Ok(_) => {}
            // Only listening once all probes are out: no need to wake so often.
            Err(_) => std::thread::sleep(Duration::from_micros(if *sent < MAX_PROBES { 300 } else { 5000 })),
        }
    }
    eprintln!("punch: {sent} probes, none answered");
    None
}

/// Hard side: sends from each of its sockets to the easy side every 200 ms until one gets a
/// probe or an answer back; that socket's port is the hole.
fn punch_hard(socks: &[UdpSocket], peer: SocketAddr, until: Instant) -> Option<Pinned> {
    let i = punch_hard_while(socks, peer, until, Duration::from_millis(200), &|| true)?;
    Some(Pinned { port: socks[i].local_addr().ok()?.port(), peer })
}

/// `punch_hard` sending every `every`, given up when `go()` says no; the hole's socket index.
fn punch_hard_while(socks: &[UdpSocket], peer: SocketAddr, until: Instant, every: Duration, go: &dyn Fn() -> bool) -> Option<usize> {
    let probe = named(PROBE);
    let mut buf = [0u8; 64];
    let mut round = Instant::now().checked_sub(Duration::from_secs(60)).unwrap_or_else(Instant::now);
    while Instant::now() < until && go() {
        if round.elapsed() >= every {
            round = Instant::now();
            for s in socks {
                let _ = s.send_to(&probe, peer);
            }
        }
        let mut any = false;
        for (i, s) in socks.iter().enumerate() {
            if let Ok((n, from)) = s.recv_from(&mut buf) {
                any = true;
                if from == peer && (is_probe(&buf[..n]) || is_ok(&buf[..n]) || link_frame(&buf[..n])) {
                    eprintln!("punch: in on socket {i} of {}", socks.len());
                    confirm(s, peer);
                    return Some(i);
                }
            }
        }
        if !any {
            // 256 sockets a round: not more often than this (CPU); a slow round (a direct
            // connection waiting minutes) more seldom still.
            std::thread::sleep(Duration::from_millis(if every >= Duration::from_secs(1) { 50 } else { 3 }));
        }
    }
    None
}

/// Direct connections (no server, two texts swapped by hand): our NAT kind for our text,
/// found once (STUN, about a second), and for an easy NAT the socket it was found on (kept:
/// its address is what our text names). The two sides paste each other's text at different
/// times, minutes apart maybe: each punches from its paste on for up to a window, waiting for
/// the other (the hard side sends once a second; the easy side sends one round of `MAX_PROBES`,
/// then `TRICKLE_PER_SEC` a second, so its router keeps ways open for a late start).
pub struct DirectNat {
    kind: Kind,
    sock: Option<UdpSocket>,
    /// Stops the keepalive of the easy side's socket (`find`).
    keep: Arc<AtomicBool>,
    filter: Filter,
    /// Probes of the easy side's first round (`MAX_PROBES`) that are out: the trickle after them.
    sent: u64,
}

impl Drop for DirectNat {
    fn drop(&mut self) {
        self.keep.store(false, Ordering::SeqCst);
    }
}

/// Probes a second on the easy side once its first round is out, while it waits for the other
/// side. 50 a second kept ~3,000 unanswered entries in a cheap router's table for 5 minutes
/// (~15,000 probes in all); 20 keep ~1,200 (~8,700 in all), and a side that starts late waits
/// ~12 s on average for a hit instead of ~5 (each probe hits one of the hard side's 256 ports
/// with odds of 256 / 64,512).
const TRICKLE_PER_SEC: u64 = 20;

/// How long one side punches for the other to paste its text and start.
pub const DIRECT_WINDOW: Duration = Duration::from_secs(300);

impl DirectNat {
    /// For unit tests: this machine alone, `easy` or not.
    #[cfg(test)]
    pub fn on_loopback(easy: bool) -> Self {
        let sock = UdpSocket::bind("127.0.0.1:0").unwrap();
        sock.set_nonblocking(true).unwrap();
        let kind = if easy { Kind::Easy(sock.local_addr().unwrap()) } else { Kind::Hard(Ipv4Addr::LOCALHOST) };
        Self { kind, sock: easy.then_some(sock), keep: Arc::default(), filter: Filter::new(), sent: 0 }
    }

    /// None: no answer from the STUN servers (no punching then).
    pub fn find() -> Option<Self> {
        let sock = bind().ok()?;
        let kind = kind_of(&sock, &mut Rng::new())?;
        eprintln!("punch: direct: our NAT is {}", kind_name(kind));
        let keep = Arc::new(AtomicBool::new(true));
        // The easy side's address is in our text; the other side may start minutes later. A
        // router forgets an idle mapping in 30-120 s and may give another port then: a STUN
        // query every 15 s keeps it (and says if it moved).
        if let (Kind::Easy(named), None, Ok(clone)) = (kind, local_test(), sock.try_clone()) {
            let k = keep.clone();
            std::thread::spawn(move || {
                let mut rng = Rng::new();
                let mut last = Instant::now();
                while k.load(Ordering::SeqCst) {
                    std::thread::sleep(Duration::from_millis(250));
                    if last.elapsed() < Duration::from_secs(15) || !k.load(Ordering::SeqCst) {
                        continue;
                    }
                    last = Instant::now();
                    match stun(&clone, STUN_SERVERS[0], &mut rng) {
                        Some(a) if a != named => eprintln!("punch: direct: our mapped address moved from {} to {}; the other side will not find us", masked(named), masked(a)),
                        _ => {}
                    }
                }
            });
        }
        let sock = matches!(kind, Kind::Easy(_)).then_some(sock);
        Some(Self { kind, sock, keep, filter: Filter::new(), sent: 0 })
    }

    /// What our connection text carries.
    pub fn text(&self) -> String {
        info_text(self.kind)
    }

    /// Whether `theirs` (the other side's text) and ours make a pair worth punching for: one
    /// NAT keeps ports, the other changes them (a direct connection between those almost
    /// never comes up); else the direct try alone.
    pub fn worth(&self, theirs: &str) -> bool {
        matches!((self.kind, parse_info(theirs)), (Kind::Easy(_), Some(Kind::Hard(_))) | (Kind::Hard(_), Some(Kind::Easy(_))))
    }

    /// Punches to the other side named by `theirs` until `until`, while `go()`: the hole's
    /// socket (nonblocking) and the other side's address there. Called again when nobody was
    /// heard through that hole.
    pub fn punch(&mut self, theirs: &str, until: Instant, go: impl Fn() -> bool) -> Option<(UdpSocket, SocketAddr)> {
        self.keep.store(false, Ordering::SeqCst);
        let theirs = parse_info(theirs)?;
        eprintln!("punch: direct: {} to {}, up to {} s", kind_name(self.kind), kind_name(theirs), until.saturating_duration_since(Instant::now()).as_secs_f64().round());
        let sock = self.sock.as_ref().and_then(|s| s.try_clone().ok());
        // A link that was let go left it waiting in each read (`UdpLink::start`): the probes
        // went out several times slower.
        if let Some(s) = &sock {
            let _ = s.set_nonblocking(true);
        }
        match (self.kind, theirs, sock) {
            (Kind::Easy(_), Kind::Hard(ip), Some(sock)) => {
                let mut rng = Rng::new();
                // A first round as in a room (the other side may be punching already), then a
                // trickle while it may still start: each probe leaves a way in for that port
                // in our router for a minute or two, and the hard side, once it starts, sends
                // from all its ports once a second, so a trickled probe soon meets one.
                if self.sent < MAX_PROBES {
                    let first = (Instant::now() + Duration::from_secs(20)).min(until);
                    if let Some(p) = punch_easy_hard_while(&sock, ip, first, &mut rng, &mut self.filter, &mut self.sent, &go) {
                        eprintln!("punch: direct: through, local port {}", p.port);
                        return Some((sock, p.peer));
                    }
                    self.sent = MAX_PROBES;
                }
                let peer = punch_easy_trickle(&sock, ip, until, &mut rng, &mut self.filter, &go)?;
                eprintln!("punch: direct: through (trickle), local port {}", sock.local_addr().ok()?.port());
                Some((sock, peer))
            }
            (Kind::Hard(_), Kind::Easy(peer), _) => {
                let mut socks: Vec<UdpSocket> = (0..SOCKETS).filter_map(|_| bind().ok()).collect();
                let i = punch_hard_while(&socks, peer, until, Duration::from_secs(1), &go)?;
                eprintln!("punch: direct: through on socket {i}");
                Some((socks.swap_remove(i), peer))
            }
            _ => None,
        }
    }
}

/// Easy side waiting for the hard side to start: `TRICKLE_PER_SEC` probes a second to random
/// ports of `ip` until its probe or answer comes in through one of them.
fn punch_easy_trickle(sock: &UdpSocket, ip: Ipv4Addr, until: Instant, rng: &mut Rng, filter: &mut Filter, go: &dyn Fn() -> bool) -> Option<SocketAddr> {
    let probe = named(PROBE);
    let mut buf = [0u8; 2048];
    let mut next = Instant::now();
    let every = Duration::from_millis(1000 / TRICKLE_PER_SEC);
    while Instant::now() < until && go() {
        if Instant::now() >= next {
            let to = SocketAddr::new(ip.into(), 1024 + (rng.next() % (65536 - 1024)) as u16);
            // Not our own port: with both sides on one address (tests; one network) a probe
            // to it came back to us and read as the other side's (we punched to ourselves).
            if is_own(sock, to) {
                continue;
            }
            let _ = sock.send_to(&probe, to);
            filter.sent(to);
            next = Instant::now() + every;
        }
        match sock.recv_from(&mut buf) {
            Ok((n, from)) if from.ip() == std::net::IpAddr::V4(ip) && filter.lets_in(from) && (is_probe(&buf[..n]) || is_ok(&buf[..n]) || link_frame(&buf[..n])) => {
                confirm(sock, from);
                return Some(from);
            }
            Ok(_) => {}
            Err(_) => std::thread::sleep(Duration::from_millis(5)),
        }
    }
    None
}

/// Sends "p/<kind>" messages to a peer: `(to, kind, payload)`.
pub type Send = Arc<dyn Fn(PeerId, &str, &str) + std::marker::Send + Sync>;

/// A punch with this peer for this slot is running already (the caller leaves it to that one).
#[derive(Debug, PartialEq)]
pub struct Busy;

/// STREAMER_DEBUG_PUNCH_OLD_RETRY: 0.5.3's retries (the spoiled variant): 180 s without a punch
/// after two that did not come through, a direct try after every one.
pub fn old_retry() -> bool {
    std::env::var_os("STREAMER_DEBUG_PUNCH_OLD_RETRY").is_some()
}

/// The pause after `fails` punches in a row with a peer that did not come through (each costs
/// up to 3000 probes): none after the first, then longer each time, a minute at most. It was
/// 180 s at once after two: a path that lost one side's packets for 2 to 4 minutes (2026-12-23,
/// four times in 20 minutes) was back before the next punch.
fn pause_after(fails: u32) -> Duration {
    if old_retry() {
        return Duration::from_secs(if fails >= 2 { 180 } else { 0 });
    }
    Duration::from_secs(match fails {
        0 | 1 => 0,
        2 => 10,
        3 => 20,
        4 => 40,
        _ => 60,
    })
}

/// The longest pause when the other side has started a punch meanwhile (we join it): short at
/// first, then a little longer (each round leaves up to 3000 entries in our router's table).
fn pause_when_asked(fails: u32) -> Duration {
    Duration::from_secs(if fails <= 3 { 10 } else { 20 })
}

/// How a punch ended (`Puncher::punch_told`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Punched {
    Hole(Pinned),
    /// Probed, and nothing came through.
    Nothing,
    /// No probing: the other side (or the STUN servers) did not answer.
    Unanswered,
    /// No hole can be made between these two (one public address, or both NATs change ports).
    NoWay,
}

/// One session's punching: talks to the others through `send`, hears them through
/// `on_message`.
pub struct Puncher {
    send: Send,
    /// What came from each peer: ("info:<slot>" or "done:<slot>") -> (payload, when).
    heard: Mutex<HashMap<(PeerId, String), (String, Instant)>>,
    heard_cv: std::sync::Condvar,
    /// When the info each peer's last probing went by came (its key as in `heard`).
    used: Mutex<HashMap<(PeerId, String), Instant>>,
    /// Punches that did not come through, in a row, per peer.
    failed: Mutex<HashMap<PeerId, (u32, Instant)>>,
    /// Punches running now: (peer, slot).
    running: Mutex<std::collections::HashSet<(PeerId, String)>>,
    /// Of those, the early ones; and a failure info that came meanwhile (joined after).
    early_running: Mutex<std::collections::HashSet<(PeerId, String)>>,
    join_after: Mutex<std::collections::HashSet<(PeerId, String)>>,
    /// Of those, the ones probing now (past the NAT kind query).
    probing: Mutex<std::collections::HashSet<(PeerId, String)>>,
    /// Told when a peer's "info" comes and no punch with it for that slot is running: the
    /// other side's connection failed first, and ours may start punching now instead of
    /// waiting for its own failure (more than INFO_WAIT apart, neither side punched).
    on_info: Mutex<Option<InfoHook>>,
}

type InfoHook = Arc<dyn Fn(PeerId) + std::marker::Send + Sync>;

/// Takes a running punch off the set however it ends.
struct Running<'a>(&'a Puncher, (PeerId, String));
impl Drop for Running<'_> {
    fn drop(&mut self) {
        self.0.running.lock().unwrap().remove(&self.1);
    }
}

impl Puncher {
    pub fn new(send: Send) -> Arc<Self> {
        Arc::new(Self { send, heard: Mutex::default(), heard_cv: std::sync::Condvar::new(), used: Mutex::default(), failed: Mutex::default(), running: Mutex::default(), early_running: Mutex::default(), join_after: Mutex::default(), probing: Mutex::default(), on_info: Mutex::default() })
    }

    /// `f(peer)` when a peer's "info" comes while we are not punching with it.
    pub fn on_info(&self, f: impl Fn(PeerId) + std::marker::Send + Sync + 'static) {
        *self.on_info.lock().unwrap() = Some(Arc::new(f));
    }

    /// A "p/" message from `from` (the "p/" taken off `kind`): "info:<slot>" or "done:<slot>".
    pub fn on_message(&self, from: PeerId, kind: &str, payload: &str) {
        // "early:<slot>": the info of a punch at the start of a connection (`punch_early`),
        // its own kind: nobody joins it (only "info", a failure, is joined), an early punch
        // takes only it, and older versions drop it.
        let known = kind.split_once(':').is_some_and(|(k, slot)| (k == "info" || k == "done" || k == "early") && slot == SLOT);
        if !known || payload.len() > 100 {
            return;
        }
        let mut h = self.heard.lock().unwrap();
        // A member's messages only for their own keys; a few slots each at most.
        if h.len() > 256 {
            h.retain(|_, (_, at)| at.elapsed() < Duration::from_secs(60));
        }
        h.insert((from, kind.to_string()), (payload.to_string(), Instant::now()));
        self.heard_cv.notify_all();
        drop(h);
        if let Some(slot) = kind.strip_prefix("info:") {
            let hook = self.on_info.lock().unwrap().clone();
            // STREAMER_DEBUG_PUNCH_NO_JOIN: we wait for our own failure (the spoiled variant).
            let join = std::env::var_os("STREAMER_DEBUG_PUNCH_NO_JOIN").is_none();
            let key = (from, slot.to_string());
            if self.busy(from, slot) {
                // Our early punch for it runs: the other side's direct try failed; join it
                // once ours ends without a hole.
                if self.early_running.lock().unwrap().contains(&key) {
                    self.join_after.lock().unwrap().insert(key);
                }
            } else if let (Some(f), true) = (hook, join) {
                f(from);
            }
        }
    }

    /// The peer's `kind` message that came after `since`, waiting up to `wait` for it.
    fn wait_for(&self, peer: PeerId, kind: &str, since: Instant, wait: Duration) -> Option<(String, Instant)> {
        let key = (peer, kind.to_string());
        let until = Instant::now() + wait;
        let mut h = self.heard.lock().unwrap();
        loop {
            if let Some((p, at)) = h.get(&key) {
                if *at >= since {
                    return Some((p.clone(), *at));
                }
            }
            let now = Instant::now();
            if now >= until {
                return None;
            }
            h = self.heard_cv.wait_timeout(h, until - now).unwrap().0;
        }
    }

    /// Whether `peer` started a punch after a failure for `slot` since `since` (its "info"):
    /// its connection failed and it got no hole of its own. What ends a wait after our early
    /// hole (not our own failure: one for an easy + hard pair is expected meanwhile).
    pub fn failure_info_since(&self, peer: PeerId, slot: &str, since: Instant) -> bool {
        self.heard.lock().unwrap().get(&(peer, format!("info:{slot}"))).is_some_and(|(_, at)| *at >= since)
    }

    /// Whether a punch with `peer` for `slot` is probing now (what the UI shows as punching).
    pub fn probing(&self, peer: PeerId, slot: &str) -> bool {
        self.probing.lock().unwrap().contains(&(peer, slot.to_string()))
    }

    /// Whether a punch with `peer` for `slot` is running.
    pub fn busy(&self, peer: PeerId, slot: &str) -> bool {
        self.running.lock().unwrap().contains(&(peer, slot.to_string()))
    }

    /// Tells `peer` our hole for `slot` is ready (the side that does not reconnect).
    pub fn send_done(&self, peer: PeerId, slot: &str) {
        (self.send)(peer, &format!("done:{slot}"), "1");
    }

    /// Waits for `peer` to say its hole for `slot` is ready (sent after `since`).
    pub fn wait_done(&self, peer: PeerId, slot: &str, since: Instant, wait: Duration) -> bool {
        self.wait_for(peer, &format!("done:{slot}"), since, wait).is_some()
    }

    /// Punches a hole to `peer` for `slot` (both sides call this for the same slot after
    /// their connection failed). Blocks up to ~25 s; None when it did not work, Busy when one
    /// is running already. The sockets are closed on return, the port is free for the ICE agent.
    pub fn punch(&self, peer: PeerId, slot: &str) -> Result<Option<Pinned>, Busy> {
        self.punch_told(peer, slot).map(hole)
    }

    /// `punch`, telling why there is no hole.
    pub fn punch_told(&self, peer: PeerId, slot: &str) -> Result<Punched, Busy> {
        self.punch_with(peer, slot, false)
    }

    /// How long until a punch with `peer` may run again (`pause_after`; at most
    /// `pause_when_asked` since the last one when they started one for `slot` after it).
    pub fn pause_left(&self, peer: PeerId, slot: &str) -> Duration {
        let Some((n, at)) = self.failed.lock().unwrap().get(&peer).copied() else { return Duration::ZERO };
        let mut pause = pause_after(n);
        if !old_retry() && self.failure_info_since(peer, slot, at) {
            pause = pause.min(pause_when_asked(n));
        }
        pause.saturating_sub(at.elapsed())
    }

    /// Whether `peer` started a punch for `slot` so lately that one of ours now would meet it.
    pub fn asked_lately(&self, peer: PeerId, slot: &str) -> bool {
        Instant::now().checked_sub(INFO_WAIT).is_some_and(|t| self.failure_info_since(peer, slot, t))
    }

    /// `asked_lately`, and after `met`: our last hole with them. The word that hole came of stays
    /// fresh for a while, and a punch of ours for it would meet nobody.
    pub fn asked_after(&self, peer: PeerId, slot: &str, met: Option<Instant>) -> bool {
        self.asked_lately(peer, slot) && met.is_none_or(|t| self.failure_info_since(peer, slot, t))
    }

    /// A punch at the start of a connection, beside the direct try: the two sides tell each
    /// other their NAT kinds (a STUN query, about a second) and punch at once only when one
    /// keeps ports and the other changes them (a direct connection between those almost never
    /// comes up); else None at once, and the direct try goes on (a punch after it fails is
    /// still the fallback). Fresh each time: a NAT that became easier gets a direct try.
    /// STREAMER_DEBUG_PUNCH_NO_EARLY: never (the spoiled variant).
    pub fn punch_early(&self, peer: PeerId, slot: &str) -> Result<Option<Pinned>, Busy> {
        if std::env::var_os("STREAMER_DEBUG_PUNCH_NO_EARLY").is_some() {
            return Ok(None);
        }
        self.punch_with(peer, slot, true).map(hole)
    }

    fn punch_with(&self, peer: PeerId, slot: &str, early: bool) -> Result<Punched, Busy> {
        let key = (peer, slot.to_string());
        if !self.running.lock().unwrap().insert(key.clone()) {
            return Err(Busy);
        }
        let guard = Running(self, key.clone());
        if !self.pause_left(peer, slot).is_zero() {
            let n = self.failed.lock().unwrap().get(&peer).map_or(0, |f| f.0);
            eprintln!("punch: {slot} with {peer}: not again yet ({n} in a row did not come through)");
            return Ok(Punched::Nothing);
        }
        if early {
            self.early_running.lock().unwrap().insert(key.clone());
            self.join_after.lock().unwrap().remove(&key);
        }
        let got = self.punch_once(peer, slot, early);
        // `running` first: an info coming after this is joined at once (not busy); one that
        // came while it ran was marked in `join_after`.
        drop(guard);
        let join = early && {
            self.early_running.lock().unwrap().remove(&key);
            self.join_after.lock().unwrap().remove(&key)
        };
        // A failure info that came while our early punch ran: join it now (on its own thread:
        // the hook starts the failure handling, which waits for our caller to give the
        // connection back). With a hole of ours too: the other side has none, and the hook
        // notes that, so our wait for its new connection ends at once.
        if join && std::env::var_os("STREAMER_DEBUG_PUNCH_NO_JOIN").is_none() {
            if let Some(f) = self.on_info.lock().unwrap().clone() {
                std::thread::spawn(move || f(peer));
            }
        }
        let mut f = self.failed.lock().unwrap();
        match got {
            Punched::Hole(_) => {
                f.remove(&peer);
            }
            // Only probing that came to nothing counts (not a STUN server or a peer that did
            // not answer: those say nothing about whether a hole can be made).
            // An early punch does not count: the punch after the failure that may follow is
            // the real try (else one failed connection would stop punching with this peer).
            Punched::Nothing if !early => {
                let e = f.entry(peer).or_insert((0, Instant::now()));
                *e = (e.0 + 1, Instant::now());
            }
            _ => {}
        }
        Ok(got)
    }

    /// `punch`, but when one with `peer` for `slot` is running already (for a connection
    /// before this one) it waits for that to end (40 s at most) and punches then, while
    /// `still()` (this connection is still the one). None: not wanted any more.
    pub fn punch_waiting(&self, peer: PeerId, slot: &str, still: impl Fn() -> bool) -> Option<Punched> {
        loop {
            match self.punch_told(peer, slot) {
                Ok(got) => return Some(got),
                Err(Busy) => {
                    let t = Instant::now();
                    while self.busy(peer, slot) && t.elapsed() < Duration::from_secs(40) {
                        std::thread::sleep(Duration::from_millis(200));
                    }
                    if !still() || self.busy(peer, slot) {
                        return None;
                    }
                }
            }
        }
    }

    /// The other side's info (`kind`: "info:<slot>" or "early:<slot>") for a punch that starts
    /// now, and when it came. It counts if it came lately: they may have started a moment before
    /// us. Not one that we probed by already: it named a socket closed since, and a punch right
    /// after one that ended soon probed that for its whole time.
    fn their_info(&self, peer: PeerId, kind: &str, wait: Duration) -> Option<(Kind, Instant)> {
        let lately = Instant::now().checked_sub(INFO_WAIT).unwrap_or_else(Instant::now);
        let used = self.used.lock().unwrap().get(&(peer, kind.to_string())).map(|t| *t + Duration::from_nanos(1));
        let (text, at) = self.wait_for(peer, kind, used.map_or(lately, |t| t.max(lately)), wait)?;
        Some((parse_info(&text)?, at))
    }

    fn punch_once(&self, peer: PeerId, slot: &str, early: bool) -> Punched {
        let mut rng = Rng::new();
        let Ok(first) = bind() else { return Punched::Unanswered };
        let Some(mine) = kind_of(&first, &mut rng) else {
            eprintln!("punch: {slot} with {peer}: no answer from the STUN servers");
            return Punched::Unanswered;
        };
        let kind = format!("{}:{slot}", if early { "early" } else { "info" });
        (self.send)(peer, &kind, &info_text(mine));
        // Each kind waits for its own: a punch after a failure never takes an early info (it
        // named a socket of an early punch, closed since), nor the other way round.
        let Some((theirs, came)) = self.their_info(peer, &kind, INFO_WAIT) else {
            eprintln!("punch: {slot} with {peer}: the other side did not answer");
            return Punched::Unanswered;
        };
        let ip = |k: Kind| match k {
            Kind::Easy(a) => a.ip(),
            Kind::Hard(ip) => ip.into(),
        };
        if ip(mine) == ip(theirs) && local_test().is_none() {
            eprintln!("punch: {slot} with {peer}: the same public address (one network); no hole to punch");
            return Punched::NoWay;
        }
        let pair = matches!((mine, theirs), (Kind::Easy(_), Kind::Hard(_)) | (Kind::Hard(_), Kind::Easy(_)));
        if early && !pair {
            eprintln!("punch: {slot} with {peer}: {} to {}: a direct connection may work; punching only if it fails", kind_name(mine), kind_name(theirs));
            return Punched::Unanswered;
        }
        if early {
            eprintln!("punch: {slot} with {peer}: {} to {}: punching at once", kind_name(mine), kind_name(theirs));
            // Tests only: STREAMER_DEBUG_PUNCH_EARLY_SLOW: probing starts 10 s late (the direct
            // try fails meanwhile; the early hole must still be used).
            if std::env::var_os("STREAMER_DEBUG_PUNCH_EARLY_SLOW").is_some() {
                std::thread::sleep(Duration::from_secs(10));
            }
            // Tests only: STREAMER_DEBUG_PUNCH_EARLY_FAIL: an early punch that takes 12 s and
            // brings nothing (the direct try fails meanwhile; the fallback must follow).
            if std::env::var_os("STREAMER_DEBUG_PUNCH_EARLY_FAIL").is_some() {
                std::thread::sleep(Duration::from_secs(12));
                eprintln!("punch: {slot} with {peer}: early punch failed (test)");
                return Punched::Unanswered;
            }
        }
        self.used.lock().unwrap().insert((peer, kind), came);
        let key = (peer, slot.to_string());
        self.probing.lock().unwrap().insert(key.clone());
        struct Probing<'a>(&'a Puncher, (PeerId, String));
        impl Drop for Probing<'_> {
            fn drop(&mut self) {
                self.0.probing.lock().unwrap().remove(&self.1);
            }
        }
        let _probing = Probing(self, key);
        let until = Instant::now() + PUNCH_FOR;
        let t0 = Instant::now();
        let got = match (mine, theirs) {
            (Kind::Easy(_), Kind::Easy(a)) => punch_easy_easy(&first, a, until),
            (Kind::Easy(_), Kind::Hard(ip)) => punch_easy_hard(&first, ip, until, &mut rng),
            (Kind::Hard(_), Kind::Easy(a)) => {
                // At most `HARD_AT_ONCE` hard-side punches at a time (voice and streams with
                // several people would else open some 256 sockets each at once, and a
                // provider's NAT may cap the mappings one subscriber holds); the others
                // wait their turn (most punches take about a second). The other side punches
                // until its own window ends, about when ours does: with under a second of it
                // left there is no point, and the punch counts as not tried (the one after a
                // failed direct try may still follow).
                let Some(_turn) = HardTurn::take(until - Duration::from_secs(1)) else {
                    eprintln!("punch: {slot} with {peer}: no turn among the hard-side punches in time; skipped");
                    return Punched::Unanswered;
                };
                let mut socks = vec![first];
                socks.extend((1..SOCKETS).filter_map(|_| bind().ok()));
                if socks.len() < SOCKETS {
                    eprintln!("punch: only {} sockets could be opened", socks.len());
                }
                punch_hard(&socks, a, until)
            }
            (Kind::Hard(_), Kind::Hard(_)) => {
                eprintln!("punch: {slot} with {peer}: both sides behind a NAT that changes ports; cannot punch");
                return Punched::NoWay;
            }
        };
        // Tests only: STREAMER_DEBUG_PUNCH_EARLY_DROP: an early hole is dropped here (one side's
        // early punch came through, ours not).
        let got = got.filter(|_| !(early && std::env::var_os("STREAMER_DEBUG_PUNCH_EARLY_DROP").is_some()));
        match got {
            Some(p) => eprintln!("punch: {slot} with {peer}: through in {} ms ({:?} to {:?}), local port {}", t0.elapsed().as_millis(), kind_name(mine), kind_name(theirs), p.port),
            None => eprintln!("punch: {slot} with {peer}: nothing came through in {} s ({:?} to {:?})", PUNCH_FOR.as_secs(), kind_name(mine), kind_name(theirs)),
        }
        got.map_or(Punched::Nothing, Punched::Hole)
    }
}

fn hole(p: Punched) -> Option<Pinned> {
    match p {
        Punched::Hole(h) => Some(h),
        _ => None,
    }
}

fn kind_name(k: Kind) -> &'static str {
    match k {
        Kind::Easy(_) => "easy",
        Kind::Hard(_) => "hard",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The second punch over a socket that a link had: no read waits.
    #[test]
    fn a_punch_after_a_link_waits_in_no_read() {
        let mut nat = DirectNat::on_loopback(true);
        let sock = nat.sock.as_ref().unwrap().try_clone().unwrap();
        sock.set_nonblocking(false).unwrap();
        sock.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
        nat.sent = MAX_PROBES;
        let t = Instant::now();
        assert!(nat.punch("hard 127.0.0.1", Instant::now() + Duration::from_millis(200), || true).is_none());
        assert!(t.elapsed() < Duration::from_secs(15), "{:?}", t.elapsed());
    }

    #[test]
    fn slots_are_checked() {
        let p = Puncher::new(Arc::new(|_, _, _| {}));
        for kind in ["info:chat", "info:voice", "info:w1", "done:chat", "done:w2", "early:chat", "x:chat", "chat"] {
            p.on_message(7, kind, "hard 5.6.7.8");
        }
        let mut heard: Vec<String> = p.heard.lock().unwrap().keys().map(|(_, k)| k.clone()).collect();
        heard.sort();
        assert_eq!(heard, ["done:chat", "early:chat", "info:chat"]);
    }

    #[test]
    fn a_second_punch_is_busy() {
        let p = Puncher::new(Arc::new(|_, _, _| {}));
        p.running.lock().unwrap().insert((7, "chat".to_string()));
        assert_eq!(p.punch(7, "chat"), Err(Busy));
        assert!(p.busy(7, "chat"));
        // Given up on: told as no hole, and the slot is free again after.
        p.running.lock().unwrap().clear();
        p.failed.lock().unwrap().insert(7, (2, Instant::now()));
        assert_eq!(p.punch(7, "chat"), Ok(None));
        assert!(!p.busy(7, "chat"));
    }

    #[test]
    fn pauses_grow_and_a_peer_that_punches_is_joined() {
        let p = Puncher::new(Arc::new(|_, _, _| {}));
        let left = |n: u32, ago: u64| {
            p.failed.lock().unwrap().insert(7, (n, Instant::now() - Duration::from_secs(ago)));
            p.pause_left(7, "chat").as_secs_f64().ceil() as u64
        };
        assert_eq!((left(1, 0), left(2, 0), left(3, 0), left(4, 0), left(5, 0), left(50, 0)), (0, 10, 20, 40, 60, 60));
        assert_eq!(left(5, 45), 15);
        // They started one after our last: no longer than 20 s since that one.
        left(5, 4);
        p.on_message(7, "info:chat", "hard 5.6.7.8");
        assert!(p.asked_lately(7, "chat"));
        assert_eq!(p.pause_left(7, "chat").as_secs_f64().ceil() as u64, 16);
        // One from before it changes nothing.
        assert_eq!(left(5, 0), 60);
    }

    #[test]
    fn a_punch_that_gave_a_hole_is_not_met_again() {
        let p = Puncher::new(Arc::new(|_, _, _| {}));
        p.on_message(7, "info:chat", "hard 5.6.7.8");
        assert!(p.asked_after(7, "chat", None));
        std::thread::sleep(Duration::from_millis(5));
        let met = Some(Instant::now());
        assert!(p.asked_lately(7, "chat") && !p.asked_after(7, "chat", met));
        std::thread::sleep(Duration::from_millis(5));
        p.on_message(7, "info:chat", "hard 5.6.7.8");
        assert!(p.asked_after(7, "chat", met), "a new punch of theirs");
    }

    /// A punch right after an ended one waits for the other side's new info: the last one, lately
    /// come as it is, names a socket closed since.
    #[test]
    fn an_info_is_probed_by_once() {
        let p = Puncher::new(Arc::new(|_, _, _| {}));
        let (short, old, new) = (Duration::from_millis(20), Kind::Hard(Ipv4Addr::new(5, 6, 7, 8)), Kind::Hard(Ipv4Addr::new(5, 6, 7, 9)));
        p.on_message(7, "info:chat", "hard 5.6.7.8");
        // Came a moment before us: it counts, also when the punch before did not get to probing.
        let (got, came) = p.their_info(7, "info:chat", short).unwrap();
        assert_eq!((got, p.their_info(7, "info:chat", short)), (old, Some((old, came))));
        p.used.lock().unwrap().insert((7, "info:chat".to_string()), came);
        assert_eq!(p.their_info(7, "info:chat", short), None);
        // Each peer and each kind for itself.
        p.on_message(8, "info:chat", "hard 5.6.7.8");
        p.on_message(7, "early:chat", "hard 5.6.7.8");
        assert!(p.their_info(8, "info:chat", short).is_some() && p.their_info(7, "early:chat", short).is_some());
        // Their next one counts, and "they asked lately" goes by every info as before.
        assert!(p.asked_lately(7, "chat"));
        std::thread::sleep(Duration::from_millis(5));
        p.on_message(7, "info:chat", "hard 5.6.7.9");
        assert_eq!(p.their_info(7, "info:chat", short).map(|x| x.0), Some(new));
    }

    #[test]
    fn info_round_trips() {
        let e = Kind::Easy("1.2.3.4:5678".parse().unwrap());
        let h = Kind::Hard(Ipv4Addr::new(5, 6, 7, 8));
        assert_eq!(parse_info(&info_text(e)), Some(e));
        assert_eq!(parse_info(&info_text(h)), Some(h));
        assert_eq!(parse_info("bogus 1"), None);
    }

    #[test]
    fn mapped_address_is_read() {
        // A STUN success response with XOR-MAPPED-ADDRESS 1.2.3.4:5678.
        let mut m = vec![1u8, 1, 0, 12, 0x21, 0x12, 0xA4, 0x42];
        m.extend([0u8; 12]);
        m.extend([0, 0x20, 0, 8, 0, 1]);
        m.extend((5678u16 ^ 0x2112).to_be_bytes());
        m.extend([1 ^ 0x21, 2 ^ 0x12, 3 ^ 0xA4, 4 ^ 0x42]);
        assert_eq!(mapped(&m), Some("1.2.3.4:5678".parse().unwrap()));
    }
}
