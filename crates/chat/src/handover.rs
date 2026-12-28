//! Giving this profile to another device of the same person, by a QR code on this one's screen:
//! the code has the server and a key made for this once; both meet in a room named by that key,
//! and the profile goes over their direct link, sealed with it. The server sees two members in a
//! room and nothing else. The other device's side is web/src/signin.js.
//!
//! The profile goes only once the person here said yes. Who else read the code is noticed: a
//! second device with the key ends it before anything is given.

use crate::pq::{hkdf, open, seal, NONCE};
use base64::engine::general_purpose::URL_SAFE_NO_PAD as B64;
use base64::Engine as _;
use protocol::service::{DEVICES, HANDOVER};
use serde::{Deserialize, Serialize};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// How long the code is good for.
pub const GOOD_FOR: Duration = Duration::from_secs(120);
/// How long the other device may take to say it has it all, with nothing more to send.
const ANSWER_WITHIN: Duration = Duration::from_secs(30);
const MARK: &str = "BACKSEAT-ADD:1:";
const PIECE: usize = 48 * 1024;
/// What waits in the link at most.
const QUEUED: u64 = 1 << 20;
const MAX_NAME: usize = 40;

/// Twelve symbols from `bytes`.
fn code(bytes: &[u8; 32]) -> String {
    bytes[..12].iter().map(|b| protocol::temp::ABC[(b & 31) as usize] as char).collect()
}

/// The room where the devices with this secret key (hex) meet, whichever rooms they are in:
/// nobody without the key knows it, and it says nothing of whose it is.
pub fn devices_room(secret_hex: &str) -> String {
    format!("{DEVICES}{}", code(&hkdf(b"backseat devices v1", secret_hex.trim().as_bytes(), b"room")))
}

/// One code.
#[derive(Clone)]
pub struct Invite {
    key: [u8; 32],
    pub server: String,
}

impl Invite {
    pub fn new(server: &str) -> Result<Self, String> {
        let mut key = [0u8; 32];
        getrandom::getrandom(&mut key).map_err(|e| e.to_string())?;
        Ok(Self { key, server: server.into() })
    }

    /// What the QR code says.
    pub fn text(&self) -> String {
        format!("{MARK}{}:{}", B64.encode(self.key), self.server)
    }

    /// The room to meet in.
    pub fn room(&self) -> String {
        format!("{HANDOVER}{}", code(&self.derive("room")))
    }

    fn derive(&self, what: &str) -> [u8; 32] {
        hkdf(b"backseat handover v1", &self.key, what.as_bytes())
    }
}

/// Never the same one twice with a key: the pieces' numbers, or the other side's words'.
fn nonce(n: u32) -> [u8; NONCE] {
    let mut out = [0; NONCE];
    out[NONCE - 4..].copy_from_slice(&n.to_be_bytes());
    out
}

/// The other device's words (sealed, base64url), by their number.
#[derive(Serialize, Deserialize)]
struct Word {
    n: u32,
    b: String,
}

#[derive(Deserialize)]
struct Plain {
    #[serde(default)]
    device: String,
    #[serde(default)]
    done: bool,
}

/// How far it is, for the person here.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Step {
    /// Nobody read the code yet.
    Waiting,
    /// This device wants the profile: `Giver::answer`.
    Asked(String),
    /// Per cent.
    Sending(u8),
    Done,
    /// "expired", "refused", "twice" (two devices read the code), "gone" (it did not say it has
    /// it all), "lost" (our connection to the server broke), or an error's words.
    Failed(String),
}

/// The link with the other device.
pub trait Link: Send + Sync {
    /// Sends on the files' channel; false when it is not open.
    fn send_data(&self, peer: u64, data: Vec<u8>) -> bool;
    /// What waits there to go; None when it is not open.
    fn buffered(&self, peer: u64) -> Option<u64>;
}

struct State {
    step: Step,
    peer: Option<u64>,
    since: Instant,
    /// A new sending ends the one before (the link was made anew).
    run: u32,
}

/// The side that has the profile.
pub struct Giver {
    invite: Invite,
    link: Box<dyn Link>,
    /// The profile's file, made once it is to go.
    profile: Box<dyn Fn() -> Result<Vec<u8>, String> + Send + Sync>,
    state: Mutex<State>,
    ready: Mutex<Option<Arc<Vec<u8>>>>,
}

impl Giver {
    pub fn new(invite: Invite, link: impl Link + 'static, profile: impl Fn() -> Result<Vec<u8>, String> + Send + Sync + 'static) -> Arc<Self> {
        let state = State { step: Step::Waiting, peer: None, since: Instant::now(), run: 0 };
        Arc::new(Self { invite, link: Box::new(link), profile: Box::new(profile), state: Mutex::new(state), ready: Mutex::default() })
    }

    /// How far it is now.
    pub fn step(&self) -> Step {
        let mut s = self.state.lock().unwrap();
        if matches!(s.step, Step::Waiting | Step::Asked(_)) && s.since.elapsed() >= GOOD_FOR {
            s.step = Step::Failed("expired".into());
        }
        s.step.clone()
    }

    /// It is over, one way or the other.
    pub fn over(&self) -> bool {
        matches!(self.step(), Step::Done | Step::Failed(_))
    }

    /// Nobody can come any more (`why`, as in `Step::Failed`): it is over if nobody has. One who is
    /// here has a link of their own.
    pub fn nobody_comes(&self, why: &str) {
        let mut s = self.state.lock().unwrap();
        if s.step == Step::Waiting {
            s.run += 1;
            s.step = Step::Failed(why.into());
        }
    }

    /// The person here says whether the device that asks gets the profile.
    pub fn answer(self: &Arc<Self>, yes: bool) {
        if !matches!(self.step(), Step::Asked(_)) {
            return;
        }
        {
            let mut s = self.state.lock().unwrap();
            s.step = if yes { Step::Sending(0) } else { Step::Failed("refused".into()) };
        }
        if yes {
            self.start();
        }
    }

    /// Text from `peer`'s link.
    pub fn on_text(self: &Arc<Self>, peer: u64, text: &str) {
        let Some(word) = self.read(text) else { return };
        let _ = self.step();
        let again = {
            let mut s = self.state.lock().unwrap();
            if matches!(s.step, Step::Done | Step::Failed(_)) {
                return;
            }
            if s.peer.is_some_and(|p| p != peer) {
                s.run += 1;
                s.step = Step::Failed("twice".into());
                return;
            }
            s.peer = Some(peer);
            match (&s.step, word.done) {
                (Step::Sending(100), true) => s.step = Step::Done,
                (Step::Waiting, false) => s.step = Step::Asked(crate::files::shown_name(&word.device).chars().take(MAX_NAME).collect()),
                _ => {}
            }
            // Its link was made anew meanwhile: from the start.
            matches!(s.step, Step::Sending(_)) && !word.done
        };
        if again {
            self.start();
        }
    }

    fn read(&self, text: &str) -> Option<Plain> {
        let w: Word = serde_json::from_str(text).ok()?;
        let plain = open(&self.invite.derive("asks"), &nonce(w.n), &B64.decode(w.b).ok()?).ok()?;
        serde_json::from_slice(&plain).ok()
    }

    /// Sends it all on a thread of its own.
    fn start(self: &Arc<Self>) {
        let (peer, run) = {
            let mut s = self.state.lock().unwrap();
            s.run += 1;
            // `waits` counts from here, not from when the code was made or the last link broke.
            s.since = Instant::now();
            let Some(peer) = s.peer else { return };
            (peer, s.run)
        };
        let me = self.clone();
        let spawned = std::thread::Builder::new().name("handover".into()).spawn(move || {
            if let Err(e) = me.send(peer, run) {
                me.set(run, Step::Failed(e));
            }
        });
        if let Err(e) = spawned {
            self.set(run, Step::Failed(e.to_string()));
        }
    }

    /// False: another sending took over, or it is over.
    fn set(&self, run: u32, step: Step) -> bool {
        let mut s = self.state.lock().unwrap();
        let ours = s.run == run && matches!(s.step, Step::Sending(_));
        if ours {
            s.step = step;
        }
        ours
    }

    fn send(&self, peer: u64, run: u32) -> Result<(), String> {
        // The same bytes each time: the pieces' nonces are their numbers.
        let all = {
            let mut ready = self.ready.lock().unwrap();
            match &*ready {
                Some(all) => all.clone(),
                None => ready.insert(Arc::new((self.profile)()?)).clone(),
            }
        };
        let key = self.invite.derive("profile");
        let size = serde_json::json!({ "size": all.len() }).to_string().into_bytes();
        let pieces = std::iter::once(&size[..]).chain(all.chunks(PIECE));
        let mut sent = 0;
        for (n, plain) in pieces.enumerate() {
            let n = u32::try_from(n).map_err(|_| "too big")?;
            let piece = [&n.to_be_bytes()[..], &seal(&key, &nonce(n), plain)?].concat();
            loop {
                // The link broke: the other device asks again on the next one (`on_text`).
                let room = self.link.buffered(peer).is_some_and(|b| b < QUEUED);
                if room && self.link.send_data(peer, piece.clone()) {
                    break;
                }
                if !self.waits(run) {
                    return Ok(());
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            sent += plain.len();
            // Not 100 before the last one went: then its "done" is taken.
            let percent = if sent >= all.len() + size.len() { 100 } else { (sent * 99 / all.len().max(1)).min(99) };
            if !self.set(run, Step::Sending(percent as u8)) {
                return Ok(());
            }
            self.state.lock().unwrap().since = Instant::now();
        }
        while self.waits(run) {
            std::thread::sleep(Duration::from_millis(100));
        }
        Ok(())
    }

    /// Whether this sending still goes on; one that got nowhere for long fails.
    fn waits(&self, run: u32) -> bool {
        let late = self.state.lock().unwrap().since.elapsed() >= GOOD_FOR.min(ANSWER_WITHIN);
        !(late && self.set(run, Step::Failed("gone".into()))) && {
            let s = self.state.lock().unwrap();
            s.run == run && matches!(s.step, Step::Sending(_))
        }
    }
}

#[cfg(all(test, pq))]
mod tests {
    use super::*;

    /// The other device: what came to it.
    #[derive(Clone, Default)]
    struct Phone(Arc<Mutex<Vec<(u64, Vec<u8>)>>>, Arc<std::sync::atomic::AtomicBool>);

    impl Link for Phone {
        fn send_data(&self, peer: u64, data: Vec<u8>) -> bool {
            self.0.lock().unwrap().push((peer, data));
            true
        }
        fn buffered(&self, _: u64) -> Option<u64> {
            (!self.1.load(std::sync::atomic::Ordering::SeqCst)).then_some(0)
        }
    }

    fn word(i: &Invite, n: u32, plain: &str) -> String {
        serde_json::json!({ "n": n, "b": B64.encode(seal(&i.derive("asks"), &nonce(n), plain.as_bytes()).unwrap()) }).to_string()
    }

    fn wait(g: &Giver, step: Step) {
        let t = Instant::now();
        while g.step() != step {
            assert!(t.elapsed() < Duration::from_secs(5), "{:?} and not {step:?}", g.step());
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn giver(profile: Vec<u8>) -> (Invite, Phone, Arc<Giver>) {
        let (i, phone) = (Invite::new("wss://example.com/ws").unwrap(), Phone::default());
        let g = Giver::new(i.clone(), phone.clone(), move || Ok(profile.clone()));
        (i, phone, g)
    }

    fn got(i: &Invite, phone: &Phone) -> Vec<u8> {
        let pieces = phone.0.lock().unwrap().clone();
        let mut out = vec![];
        for (n, (_, p)) in pieces.iter().enumerate() {
            let n = n as u32;
            assert_eq!(nonce(n)[8..], n.to_be_bytes(), "never the same one twice");
            assert_eq!(p[..4], n.to_be_bytes());
            assert!(p.len() <= 64 * 1024, "what the channel takes");
            out.extend(open(&i.derive("profile"), &nonce(n), &p[4..]).unwrap());
        }
        out
    }

    #[test]
    fn the_profile_goes_after_a_yes() {
        let profile: Vec<u8> = (0..200_000u32).map(|n| n as u8).collect();
        let (i, phone, g) = giver(profile.clone());
        assert_eq!(protocol::service::kind(&i.room()), Some(protocol::service::Kind::Handover));
        g.on_text(7, "{\"n\":0,\"b\":\"AAAA\"}");
        g.on_text(7, &word(&Invite::new("x").unwrap(), 0, "{\"device\":\"no\"}"));
        assert_eq!(g.step(), Step::Waiting, "without the key");
        g.on_text(7, &word(&i, 0, "{\"device\":\"iPhone\"}"));
        assert_eq!(g.step(), Step::Asked("iPhone".into()));
        g.on_text(7, &word(&i, 1, "{\"done\":true}"));
        std::thread::sleep(Duration::from_millis(50));
        assert!(phone.0.lock().unwrap().is_empty() && !g.over(), "nothing before the yes");
        g.answer(true);
        wait(&g, Step::Sending(100));
        let all = got(&i, &phone);
        assert_eq!(all[..15], *b"{\"size\":200000}");
        assert_eq!(all[15..], profile);
        g.on_text(7, &word(&i, 1, "{\"done\":true}"));
        assert_eq!(g.step(), Step::Done);
    }

    #[test]
    fn a_link_made_anew_starts_it_again() {
        let (i, phone, g) = giver(vec![9; 100_000]);
        g.on_text(7, &word(&i, 0, "{\"device\":\"a\"}"));
        phone.1.store(true, std::sync::atomic::Ordering::SeqCst);
        g.answer(true);
        std::thread::sleep(Duration::from_millis(50));
        assert!(phone.0.lock().unwrap().is_empty());
        g.on_text(7, &word(&i, 1, "{\"done\":true}"));
        assert_eq!(g.step(), Step::Sending(0), "it cannot have it all yet");
        phone.1.store(false, std::sync::atomic::Ordering::SeqCst);
        wait(&g, Step::Sending(100));
        let first = got(&i, &phone);
        phone.0.lock().unwrap().clear();
        g.on_text(7, &word(&i, 0, "{\"device\":\"a\"}"));
        let t = Instant::now();
        while phone.0.lock().unwrap().len() < 4 && t.elapsed() < Duration::from_secs(5) {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(got(&i, &phone), first);
    }

    #[test]
    fn a_late_yes_has_its_whole_time() {
        let (i, phone, g) = giver(vec![9; 1000]);
        g.on_text(7, &word(&i, 0, "{\"device\":\"a\"}"));
        // The phone was locked for a moment just then.
        phone.1.store(true, std::sync::atomic::Ordering::SeqCst);
        g.state.lock().unwrap().since = Instant::now().checked_sub(ANSWER_WITHIN * 2).unwrap();
        g.answer(true);
        std::thread::sleep(Duration::from_millis(100));
        assert_eq!(g.step(), Step::Sending(0));
        phone.1.store(false, std::sync::atomic::Ordering::SeqCst);
        wait(&g, Step::Sending(100));
    }

    #[test]
    fn a_second_device_or_a_no_ends_it() {
        let (i, phone, g) = giver(vec![1]);
        g.on_text(7, &word(&i, 0, "{\"device\":\"a\"}"));
        g.on_text(8, &word(&i, 0, "{\"device\":\"b\"}"));
        assert_eq!(g.step(), Step::Failed("twice".into()));
        g.answer(true);
        let (i, second, g) = giver(vec![1]);
        g.on_text(7, &word(&i, 0, "{\"device\":\"a\"}"));
        g.answer(false);
        g.answer(true);
        assert_eq!(g.step(), Step::Failed("refused".into()));
        g.nobody_comes("lost");
        assert_eq!(g.step(), Step::Failed("refused".into()), "over already");
        let (_, _, g) = giver(vec![1]);
        g.nobody_comes("lost");
        assert_eq!(g.step(), Step::Failed("lost".into()));
        let (i, _, g) = giver(vec![1]);
        g.on_text(7, &word(&i, 0, "{\"device\":\"a\"}"));
        g.nobody_comes("lost");
        assert!(matches!(g.step(), Step::Asked(_)), "the device is here already");
        let (i, third, g) = giver(vec![1]);
        g.state.lock().unwrap().since = Instant::now().checked_sub(GOOD_FOR).unwrap();
        g.on_text(7, &word(&i, 0, "{\"device\":\"a\"}"));
        assert_eq!(g.step(), Step::Failed("expired".into()));
        std::thread::sleep(Duration::from_millis(50));
        assert!([phone, second, third].iter().all(|p| p.0.lock().unwrap().is_empty()));
    }

    #[test]
    fn the_devices_room_is_the_keys_own() {
        let (a, b) = (devices_room(&"11".repeat(32)), devices_room(&"12".repeat(32)));
        assert!(a != b && protocol::service::kind(&a) == Some(protocol::service::Kind::Devices));
        assert_eq!(a, devices_room(&format!("{}\n", "11".repeat(32))));
        // As the page makes them (web/test/signin.test.js).
        let key = std::array::from_fn(|i| i as u8);
        assert_eq!((a.as_str(), Invite { key, server: String::new() }.room().as_str()), ("devices-GT7GSGEHZY96", "handover-5EKP0X62F4ET"));
    }
}
