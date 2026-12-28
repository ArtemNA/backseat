//! A small reliable message channel over one UDP socket and one peer: the control
//! connection of a direct session when it comes through a punched hole only (`crate::direct`).
//! Messages (text) arrive whole, in order, once. Each piece of up to `CHUNK` bytes is sent
//! with a sequence number and sent again every `RESEND` until acknowledged; a ping every
//! `PING` keeps the hole open; nothing heard for `DEAD` ends the link (as does "bye").
//!
//! Frames: `MAGIC`, the link's 16-byte tag (which link it is), a kind byte, a big-endian u32
//! sequence number, for data a flag byte (1: the last piece of a message) and the piece, then
//! `MAC_LEN` bytes of HMAC-SHA256 over all before, keyed with the link's key. The key comes
//! from the two connection texts and never goes on the wire, so only the two people who
//! swapped them can make a frame; anyone else's (one on the path included) is dropped. The
//! tag is a hash of the key, so it gives nothing of it away.

use std::collections::{BTreeMap, HashMap};
use std::net::{SocketAddr, UdpSocket};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use hmac::{Mac, SimpleHmac};
use sha2::{Digest, Sha256};

const MAGIC: &[u8] = b"BSL1";
pub const TAG_LEN: usize = 16;
/// The link's secret: both sides make it from the two connection texts.
pub type Key = [u8; 32];
/// Bytes of the signature at a frame's end (HMAC-SHA256, its first half).
const MAC_LEN: usize = 16;
/// Magic, tag, kind, sequence number.
const HEAD: usize = 4 + TAG_LEN + 5;
const DATA: u8 = 1;
const ACK: u8 = 2;
const PING: u8 = 3;
const BYE: u8 = 4;
/// Piece size: well under any path's MTU (no IP fragments through NATs).
const CHUNK: usize = 1000;
const RESEND: Duration = Duration::from_millis(300);
const PING_EVERY: Duration = Duration::from_secs(3);
const DEAD: Duration = Duration::from_secs(30);
/// Pieces in flight at most (a sender ahead of a stalled peer waits).
const WINDOW: usize = 512;
/// Pieces sent again per pass at most (a stalled peer gets no burst of the whole window).
const RESEND_BATCH: usize = 32;
/// A message longer than this (pieces with no last one) is dropped.
const MAX_MESSAGE: usize = 1 << 20;

type Handler = Arc<dyn Fn(String) + Send + Sync>;

/// Messages for the handler: kept until one is set, and given on their own thread (a handler
/// that sends must not hold up the receiving thread, which takes the acks).
#[derive(Default)]
struct Inbox {
    handler: Option<Handler>,
    waiting: Vec<String>,
}

#[derive(Default)]
struct Out {
    next: u32,
    /// Sent and not acknowledged yet: the frame and when it last went.
    unacked: BTreeMap<u32, (Vec<u8>, Instant)>,
}

#[derive(Default)]
struct In {
    next: u32,
    /// Pieces that came ahead of `next`: (last piece, bytes).
    early: HashMap<u32, (bool, Vec<u8>)>,
    /// The message being put together.
    partial: Vec<u8>,
    /// The message being put together went over `MAX_MESSAGE`: its pieces are dropped up to
    /// its last one.
    dropping: bool,
}

pub struct UdpLink {
    /// Tests only: every n-th frame we send is lost (0: none).
    #[cfg(test)]
    lose_every: std::sync::atomic::AtomicU32,
    #[cfg(test)]
    sent: std::sync::atomic::AtomicU32,
    sock: UdpSocket,
    /// The other side: its address on the hole. Its port follows the first frame from its IP
    /// on another port (each side may have locked onto another port of the hole).
    peer: Mutex<SocketAddr>,
    /// A frame came from the other side (the link works both ways).
    heard: AtomicBool,
    on_heard: Mutex<Option<Arc<dyn Fn() + Send + Sync>>>,
    tag: [u8; TAG_LEN],
    key: Key,
    out: Mutex<Out>,
    /// One message's pieces go out together (two senders would interleave them).
    sending: Mutex<()>,
    inbox: Arc<Mutex<Inbox>>,
    /// To the delivering thread: a message, or None when the handler is set.
    deliver: std::sync::mpsc::Sender<Option<String>>,
    on_close: Mutex<Option<Arc<dyn Fn() + Send + Sync>>>,
    closed: AtomicBool,
}

/// The tag that names the link with `key` (a hash: it tells nothing of the key).
fn tag_of(key: &Key) -> [u8; TAG_LEN] {
    let h = Sha256::new().chain_update(b"backseat link tag").chain_update(key).finalize();
    h[..TAG_LEN].try_into().unwrap()
}

fn mac(key: &Key, bytes: &[u8]) -> SimpleHmac<Sha256> {
    let mut m = SimpleHmac::<Sha256>::new_from_slice(key).expect("any key length");
    m.update(bytes);
    m
}

fn frame_signed(key: &Key, tag: &[u8; TAG_LEN], kind: u8, seq: u32, body: &[u8]) -> Vec<u8> {
    let mut f = Vec::with_capacity(HEAD + body.len() + MAC_LEN);
    f.extend_from_slice(MAGIC);
    f.extend_from_slice(tag);
    f.push(kind);
    f.extend_from_slice(&seq.to_be_bytes());
    f.extend_from_slice(body);
    let sig = mac(key, &f).finalize().into_bytes();
    f.extend_from_slice(&sig[..MAC_LEN]);
    f
}

/// The frame without its signature when `f` is ours and signed with `key`.
fn verified<'a>(key: &Key, tag: &[u8; TAG_LEN], f: &'a [u8]) -> Option<&'a [u8]> {
    if f.len() < HEAD + MAC_LEN || &f[..MAGIC.len()] != MAGIC || f[MAGIC.len()..MAGIC.len() + TAG_LEN] != tag[..] {
        return None;
    }
    let (frame, sig) = f.split_at(f.len() - MAC_LEN);
    // Constant time.
    mac(key, frame).verify_truncated_left(sig).ok()?;
    Some(frame)
}

impl UdpLink {
    /// Starts the link on `sock` (the hole) with `peer`; runs until closed.
    pub fn start(sock: UdpSocket, peer: SocketAddr, key: Key) -> Arc<Self> {
        let tag = tag_of(&key);
        let _ = sock.set_nonblocking(false);
        let _ = sock.set_read_timeout(Some(Duration::from_millis(100)));
        let (deliver, delivered) = std::sync::mpsc::channel::<Option<String>>();
        let inbox: Arc<Mutex<Inbox>> = Arc::default();
        let ib = inbox.clone();
        // Ends when the link goes (its sender with it).
        let _ = std::thread::Builder::new().name("udplink-deliver".into()).spawn(move || {
            for m in delivered {
                let (f, all) = {
                    let mut i = ib.lock().unwrap();
                    if let Some(t) = m {
                        i.waiting.push(t);
                    }
                    match i.handler.clone() {
                        Some(f) => (Some(f), std::mem::take(&mut i.waiting)),
                        None => (None, Vec::new()),
                    }
                };
                if let Some(f) = f {
                    for t in all {
                        f(t);
                    }
                }
            }
        });
        let link = Arc::new(Self {
            #[cfg(test)]
            lose_every: Default::default(),
            #[cfg(test)]
            sent: Default::default(),
            sock, peer: Mutex::new(peer), heard: AtomicBool::new(false), on_heard: Mutex::default(), tag, key, out: Mutex::default(), sending: Mutex::default(), inbox, deliver, on_close: Mutex::default(), closed: AtomicBool::new(false) });
        let weak = Arc::downgrade(&link);
        std::thread::Builder::new()
            .name("udplink".into())
            .spawn(move || {
                let mut inn = In::default();
                let mut heard = Instant::now();
                // A ping at once: the other side hears us (and uses the link) without waiting.
                // Before the first read, not after it: a read that ends by its time limit may lose
                // a datagram that comes just then (Windows), and with both sides started together
                // that was the other's first ping; the next one is `PING_EVERY` later.
                if let Some(l) = weak.upgrade() {
                    let _ = l.sock.send_to(&l.frame(PING, 0, &[]), l.peer());
                }
                let mut pinged = Instant::now();
                let mut buf = vec![0u8; 2048];
                loop {
                    let Some(l) = weak.upgrade() else { return };
                    if l.closed.load(Ordering::SeqCst) {
                        return;
                    }
                    if let Ok((n, from)) = l.sock.recv_from(&mut buf) {
                        let peer = l.peer();
                        let frame = if from.ip() == peer.ip() { verified(&l.key, &l.tag, &buf[..n]) } else { None };
                        if let Some(frame) = frame {
                            let kind = frame[MAGIC.len() + TAG_LEN];
                            let first = !l.heard.load(Ordering::SeqCst);
                            // Before the first frame: a "bye" is not theirs to give yet (an old
                            // link's), nor a reason to follow.
                            if first && kind == BYE {
                                continue;
                            }
                            if from != peer && first {
                                eprintln!("udplink: the other side is on {}, not {}; following it", crate::punch::masked(from), crate::punch::masked(peer));
                                *l.peer.lock().unwrap() = from;
                            }
                            if l.peer() == from {
                                heard = Instant::now();
                                if !l.heard.swap(true, Ordering::SeqCst) {
                                    let f = l.on_heard.lock().unwrap().clone();
                                    if let Some(f) = f {
                                        f();
                                    }
                                }
                                l.on_frame(frame, &mut inn);
                            }
                        }
                    }
                    if l.closed.load(Ordering::SeqCst) {
                        return;
                    }
                    if heard.elapsed() > DEAD {
                        eprintln!("udplink: nothing from {} for {} s; closed", l.peer(), DEAD.as_secs());
                        l.close();
                        return;
                    }
                    l.resend();
                    if pinged.elapsed() >= PING_EVERY {
                        pinged = Instant::now();
                        let _ = l.sock.send_to(&l.frame(PING, 0, &[]), l.peer());
                    }
                }
            })
            .expect("udplink thread");
        link
    }

    /// Sends a frame (tests may lose it on the way).
    fn put(&self, f: &[u8]) {
        #[cfg(test)]
        {
            let n = self.lose_every.load(Ordering::SeqCst);
            if n > 0 && self.sent.fetch_add(1, Ordering::SeqCst) % n == 0 {
                return;
            }
        }
        let _ = self.sock.send_to(f, self.peer());
    }

    fn peer(&self) -> SocketAddr {
        *self.peer.lock().unwrap()
    }

    /// A frame came from the other side: the link works both ways.
    pub fn heard(&self) -> bool {
        self.heard.load(Ordering::SeqCst)
    }

    fn frame(&self, kind: u8, seq: u32, body: &[u8]) -> Vec<u8> {
        frame_signed(&self.key, &self.tag, kind, seq, body)
    }

    /// `f()` when the first frame from the other side comes (it may already have); in a
    /// race with that frame it may run twice.
    pub fn on_heard(&self, f: impl Fn() + Send + Sync + 'static) {
        let f: Arc<dyn Fn() + Send + Sync> = Arc::new(f);
        *self.on_heard.lock().unwrap() = Some(f.clone());
        if self.heard() {
            f();
        }
    }

    /// `f(text)` for each message, on its own thread, in order; those that came before it
    /// was set too.
    pub fn on_message(&self, f: impl Fn(String) + Send + Sync + 'static) {
        self.inbox.lock().unwrap().handler = Some(Arc::new(f));
        let _ = self.deliver.send(None);
    }

    pub fn on_close(&self, f: impl Fn() + Send + Sync + 'static) {
        *self.on_close.lock().unwrap() = Some(Arc::new(f));
    }

    pub fn is_open(&self) -> bool {
        !self.closed.load(Ordering::SeqCst)
    }

    /// Sends `text`, whole and in order (or not at all if the link closes first).
    pub fn send(&self, text: &str) {
        let bytes = text.as_bytes();
        let pieces: Vec<&[u8]> = if bytes.is_empty() { vec![&[][..]] } else { bytes.chunks(CHUNK).collect() };
        let last = pieces.len() - 1;
        let _one = self.sending.lock().unwrap();
        for (i, p) in pieces.into_iter().enumerate() {
            // A stalled peer: wait for room (the link ends after `DEAD` of silence anyway).
            loop {
                if self.closed.load(Ordering::SeqCst) {
                    return;
                }
                if self.out.lock().unwrap().unacked.len() < WINDOW {
                    break;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            let mut body = Vec::with_capacity(p.len() + 1);
            body.push(u8::from(i == last));
            body.extend_from_slice(p);
            let mut out = self.out.lock().unwrap();
            let seq = out.next;
            out.next = out.next.wrapping_add(1);
            let f = self.frame(DATA, seq, &body);
            self.put(&f);
            out.unacked.insert(seq, (f, Instant::now()));
        }
    }

    /// Ends the link (tells the other side); `on_close` runs once.
    pub fn close(&self) {
        if self.closed.swap(true, Ordering::SeqCst) {
            return;
        }
        for _ in 0..3 {
            let _ = self.sock.send_to(&self.frame(BYE, 0, &[]), self.peer());
        }
        let f = self.on_close.lock().unwrap().clone();
        if let Some(f) = f {
            f();
        }
    }

    /// Lets the link go without a word: not a "bye", which would end the other side's link if
    /// that one hears us, and no `on_close`.
    pub fn abandon(&self) {
        self.closed.store(true, Ordering::SeqCst);
    }

    /// Sends again what was not acknowledged in time.
    fn resend(&self) {
        let due: Vec<Vec<u8>> = {
            let mut out = self.out.lock().unwrap();
            out.unacked
                .values_mut()
                .filter(|(_, at)| at.elapsed() >= RESEND)
                .take(RESEND_BATCH)
                .map(|(f, at)| {
                    *at = Instant::now();
                    f.clone()
                })
                .collect()
        };
        for f in &due {
            self.put(f);
        }
    }

    fn on_frame(&self, f: &[u8], inn: &mut In) {
        let kind = f[MAGIC.len() + TAG_LEN];
        let seq = u32::from_be_bytes(f[MAGIC.len() + TAG_LEN + 1..HEAD].try_into().unwrap());
        let body = &f[HEAD..];
        match kind {
            ACK => {
                self.out.lock().unwrap().unacked.remove(&seq);
            }
            BYE => {
                eprintln!("udplink: {} said bye", self.peer());
                self.close();
            }
            DATA if !body.is_empty() => {
                // Ahead of what we wait for: keep it (a bounded number); behind: a resend of
                // one we have (its ack was lost). Too far ahead: not kept, so not acked (the
                // sender sends it again).
                let ahead = seq.wrapping_sub(inn.next);
                if ahead >= WINDOW as u32 * 2 && ahead < 1 << 31 {
                    return;
                }
                self.put(&self.frame(ACK, seq, &[]));
                if ahead == 0 {
                    self.take(inn, body[0] == 1, &body[1..]);
                    while let Some((last, bytes)) = inn.early.remove(&inn.next) {
                        self.take(inn, last, &bytes);
                    }
                } else if ahead < WINDOW as u32 * 2 {
                    inn.early.insert(seq, (body[0] == 1, body[1..].to_vec()));
                }
            }
            _ => {}
        }
    }

    fn take(&self, inn: &mut In, last: bool, piece: &[u8]) {
        inn.next = inn.next.wrapping_add(1);
        if inn.dropping {
            inn.dropping = !last;
            return;
        }
        inn.partial.extend_from_slice(piece);
        if inn.partial.len() > MAX_MESSAGE {
            eprintln!("udplink: a message over {MAX_MESSAGE} bytes; dropped");
            inn.partial.clear();
            inn.dropping = !last;
            return;
        }
        if last {
            let bytes = std::mem::take(&mut inn.partial);
            let text = String::from_utf8_lossy(&bytes).into_owned();
            let _ = self.deliver.send(Some(text));
        }
    }
}

impl Drop for UdpLink {
    fn drop(&mut self) {
        self.close();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Frames someone else made are dropped: one with a byte changed on the way, one signed
    /// with another key (an on-path stranger who saw the tag).
    #[test]
    fn frames_not_signed_with_the_key_are_dropped() {
        let a = UdpSocket::bind("127.0.0.1:0").unwrap();
        let b = UdpSocket::bind("127.0.0.1:0").unwrap();
        let (pa, pb) = (a.local_addr().unwrap(), b.local_addr().unwrap());
        let key = [9u8; 32];
        let lb = UdpLink::start(b, pa, key);
        let got = Arc::new(Mutex::new(Vec::<String>::new()));
        let g = got.clone();
        lb.on_message(move |t| g.lock().unwrap().push(t));
        let tag = tag_of(&key);
        // One signed with the key, then changed (its text, the signature kept).
        let mut changed = frame_signed(&key, &tag, DATA, 0, b"\x01hello");
        changed[HEAD + 1] = b'j';
        a.send_to(&changed, pb).unwrap();
        // Another key, the right tag.
        a.send_to(&frame_signed(&[8u8; 32], &tag, DATA, 0, b"\x01howdy"), pb).unwrap();
        std::thread::sleep(Duration::from_millis(500));
        assert!(got.lock().unwrap().is_empty(), "a frame not signed with the key got through: {:?}", got.lock().unwrap());
        assert!(!lb.heard(), "a stranger's frame counted as the other side");
        // The real one does.
        // Sent again until it is taken, as the other side does: a read that ends by its time
        // limit may lose a datagram that comes just then (Windows). It is given once all the same.
        let t = Instant::now();
        while got.lock().unwrap().is_empty() && t.elapsed() < Duration::from_secs(20) {
            a.send_to(&frame_signed(&key, &tag, DATA, 0, b"\x01hello"), pb).unwrap();
            std::thread::sleep(RESEND);
        }
        assert_eq!(*got.lock().unwrap(), vec!["hello".to_string()]);
    }

    #[test]
    fn messages_arrive_whole_in_order() {
        let a = UdpSocket::bind("127.0.0.1:0").unwrap();
        let b = UdpSocket::bind("127.0.0.1:0").unwrap();
        let (pa, pb) = (a.local_addr().unwrap(), b.local_addr().unwrap());
        let la = UdpLink::start(a, pb, [7; 32]);
        let lb = UdpLink::start(b, pa, [7; 32]);
        let got = Arc::new(Mutex::new(Vec::<String>::new()));
        let g = got.clone();
        lb.on_message(move |t| g.lock().unwrap().push(t));
        let big = "x".repeat(5000) + "end";
        for i in 0..50 {
            la.send(&format!("m{i}"));
        }
        la.send(&big);
        la.send("");
        let t = Instant::now();
        while got.lock().unwrap().len() < 52 && t.elapsed() < Duration::from_secs(5) {
            std::thread::sleep(Duration::from_millis(20));
        }
        let got = got.lock().unwrap();
        assert_eq!(got.len(), 52);
        assert!((0..50).all(|i| got[i] == format!("m{i}")));
        assert_eq!(got[50], big);
        assert_eq!(got[51], "");
    }

    #[test]
    fn lost_pieces_are_sent_again() {
        let a = UdpSocket::bind("127.0.0.1:0").unwrap();
        let b = UdpSocket::bind("127.0.0.1:0").unwrap();
        let (pa, pb) = (a.local_addr().unwrap(), b.local_addr().unwrap());
        let la = UdpLink::start(a, pb, [7; 32]);
        let lb = UdpLink::start(b, pa, [7; 32]);
        la.lose_every.store(3, Ordering::SeqCst);
        lb.lose_every.store(4, Ordering::SeqCst);
        let got = Arc::new(Mutex::new(Vec::<String>::new()));
        let g = got.clone();
        lb.on_message(move |t| g.lock().unwrap().push(t));
        let big = "y".repeat(8000);
        for i in 0..30 {
            la.send(&format!("m{i}"));
        }
        la.send(&big);
        let t = Instant::now();
        while got.lock().unwrap().len() < 31 && t.elapsed() < Duration::from_secs(10) {
            std::thread::sleep(Duration::from_millis(20));
        }
        let got = got.lock().unwrap();
        assert_eq!(got.len(), 31);
        assert!((0..30).all(|i| got[i] == format!("m{i}")));
        assert_eq!(got[30], big);
    }

    #[test]
    fn the_other_sides_port_is_followed() {
        let a = UdpSocket::bind("127.0.0.1:0").unwrap();
        let b = UdpSocket::bind("127.0.0.1:0").unwrap();
        let wrong = UdpSocket::bind("127.0.0.1:0").unwrap();
        let (pa, pw) = (a.local_addr().unwrap(), wrong.local_addr().unwrap());
        // A locked onto another port of B's address (as two sides of a hole may).
        let la = UdpLink::start(a, pw, [7; 32]);
        let lb = UdpLink::start(b, pa, [7; 32]);
        let (got_a, got_b) = (Arc::new(Mutex::new(Vec::<String>::new())), Arc::new(Mutex::new(Vec::<String>::new())));
        let (ga, gb) = (got_a.clone(), got_b.clone());
        la.on_message(move |t| ga.lock().unwrap().push(t));
        lb.on_message(move |t| gb.lock().unwrap().push(t));
        lb.send("from b");
        let t = Instant::now();
        while got_a.lock().unwrap().is_empty() && t.elapsed() < Duration::from_secs(3) {
            std::thread::sleep(Duration::from_millis(20));
        }
        la.send("from a");
        while got_b.lock().unwrap().is_empty() && t.elapsed() < Duration::from_secs(6) {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(*got_a.lock().unwrap(), vec!["from b".to_string()]);
        assert_eq!(*got_b.lock().unwrap(), vec!["from a".to_string()]);
        assert!(la.heard() && lb.heard());
        drop(wrong);
    }

    #[test]
    fn bye_closes_the_other_side() {
        let a = UdpSocket::bind("127.0.0.1:0").unwrap();
        let b = UdpSocket::bind("127.0.0.1:0").unwrap();
        let (pa, pb) = (a.local_addr().unwrap(), b.local_addr().unwrap());
        let la = UdpLink::start(a, pb, [7; 32]);
        let lb = UdpLink::start(b, pa, [7; 32]);
        let closed = Arc::new(AtomicBool::new(false));
        let c = closed.clone();
        lb.on_close(move || c.store(true, Ordering::SeqCst));
        // A bye counts once the two have heard each other (an early one is not theirs).
        let t = Instant::now();
        while !(la.heard() && lb.heard()) && t.elapsed() < Duration::from_secs(3) {
            std::thread::sleep(Duration::from_millis(20));
        }
        la.close();
        let t = Instant::now();
        while !closed.load(Ordering::SeqCst) && t.elapsed() < Duration::from_secs(3) {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(closed.load(Ordering::SeqCst) && !lb.is_open());
    }
}
