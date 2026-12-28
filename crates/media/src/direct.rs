//! Direct connection without a signaling server (beta). Two people swap one text each (an
//! invite, then an answer) through any messenger. The texts set up a control connection:
//! WebRTC with only a data channel. It then carries what the server would, for these two
//! only (see `Session::direct`): who streams, requests to watch, the opening of each stream
//! and everything after it. Media goes over the pair's one connection, as in a room.
//!
//! When the two NATs are one that keeps ports and one that changes them (a provider's CGNAT),
//! the direct try fails as a rule: each text also names its side's NAT kind, and from its
//! paste on each side punches a hole (`crate::punch::DirectNat`, waiting up to
//! `DIRECT_WINDOW` for the other to paste); the control messages then go over the hole
//! (`crate::udplink`) if the WebRTC channel does not open. Voice and streams punch their own
//! holes through those messages, as in a room.

use crate::config::IceConfig;
use base64::Engine;
use gst::prelude::*;
use gst_webrtc::{WebRTCDataChannel, WebRTCDataChannelState, WebRTCSDPType, WebRTCSessionDescription};
use std::io::{Read, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Marks a text as ours, and its format.
const PREFIX: &str = "BACKSEAT1.";

type Handler = Arc<dyn Fn(String) + Send + Sync>;

/// The control connection to the other person.
pub struct Control {
    pipeline: gst::Pipeline,
    webrtc: gst::Element,
    /// What goes into our text: the SDP and our ICE candidates, as they come.
    opening: Arc<Mutex<Vec<(String, String)>>>,
    last: Arc<Mutex<Option<Instant>>>,
    channel: Arc<Mutex<Option<WebRTCDataChannel>>>,
    /// Sent before the channel opened; sent when it does.
    pending: Arc<Mutex<Vec<String>>>,
    on_message: Arc<Mutex<Option<Handler>>>,
    on_close: Arc<Mutex<Option<Arc<dyn Fn() + Send + Sync>>>>,
    open: Arc<AtomicBool>,
    closed: Arc<AtomicBool>,
    /// Our NAT kind for our text (until a punch takes it).
    nat: Mutex<Option<crate::punch::DirectNat>>,
    /// The control messages over a punched hole, when the WebRTC channel did not open. Once
    /// there, they stay on it (switching would let older ones overtake newer ones).
    link: Arc<Mutex<Option<Arc<crate::udplink::UdpLink>>>>,
    /// The WebRTC channel opened (at some point).
    channel_opened: Arc<AtomicBool>,
    /// A punch runs (or waits for the other side); one ended without a hole.
    punching: Arc<AtomicBool>,
    punch_failed: AtomicBool,
    /// The WebRTC channel closed before ever opening (its try failed).
    channel_dead: Arc<AtomicBool>,
    /// Which way our messages go, once chosen: 0 not yet, 1 the channel, 2 the link. They
    /// stay on it (switching would let older ones overtake newer ones).
    via: Arc<std::sync::atomic::AtomicU8>,
    /// Ourselves, for the channel's handlers.
    me: std::sync::OnceLock<std::sync::Weak<Control>>,
    /// Our random token in our text; the link's tag is made from both sides' tokens.
    token: String,
    inviter: AtomicBool,
}

const VIA_CHANNEL: u8 = 1;
const VIA_LINK: u8 = 2;

/// 16 random bytes as hex (unguessable from outside: the texts are only between the two).
fn random_token() -> String {
    use std::hash::{BuildHasher, Hasher};
    let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    (0..2)
        .map(|i| {
            let mut h = std::collections::hash_map::RandomState::new().build_hasher();
            h.write_u128(t ^ (i as u128) << 64);
            h.write_usize(std::process::id() as usize);
            format!("{:016x}", h.finish())
        })
        .collect()
}

/// The link's key from the inviter's and the answerer's tokens (both 32 hex digits).
fn link_key(inviter: &str, answerer: &str) -> Option<crate::udplink::Key> {
    use sha2::{Digest, Sha256};
    let ok = |t: &str| t.len() == 32 && t.bytes().all(|b| b.is_ascii_hexdigit());
    if !ok(inviter) || !ok(answerer) {
        return None;
    }
    Some(Sha256::new().chain_update(b"backseat direct link").chain_update(inviter.to_ascii_lowercase()).chain_update(answerer.to_ascii_lowercase()).finalize().into())
}

/// A hole through which the other side is not heard in this time is no way to them: a stranger's
/// packet passed for theirs, or only one side got through. Its first frame comes within a
/// second or two of the hole.
const HOLE_HEARD_WITHIN: Duration = Duration::from_secs(if cfg!(test) { 2 } else { 10 });

/// Nobody was heard through `link` for `within`, while `go()`.
fn silent(link: &crate::udplink::UdpLink, within: Duration, go: &dyn Fn() -> bool) -> bool {
    let t = Instant::now();
    while t.elapsed() < within {
        if link.heard() || !link.is_open() || !go() {
            return false;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    !link.heard()
}

impl Control {
    pub fn new(ice: &IceConfig) -> Result<Arc<Self>, String> {
        let pipeline = gst::Pipeline::with_name("direct-control");
        crate::keep_sctp_up();
        let webrtc = gst::ElementFactory::make("webrtcbin").build().map_err(|e| format!("webrtcbin: {e}"))?;
        webrtc.set_property_from_str("bundle-policy", "max-bundle");
        crate::ice::configure(&webrtc, ice);
        pipeline.add(&webrtc).map_err(|e| e.to_string())?;
        let checked = webrtc.clone();
        let c = Arc::new(Self {
            pipeline,
            webrtc: webrtc.clone(),
            opening: Arc::default(),
            last: Arc::default(),
            channel: Arc::default(),
            pending: Arc::default(),
            on_message: Arc::default(),
            on_close: Arc::default(),
            open: Arc::default(),
            closed: Arc::default(),
            nat: Mutex::default(),
            link: Arc::default(),
            channel_opened: Arc::default(),
            punching: Arc::default(),
            punch_failed: AtomicBool::new(false),
            channel_dead: Arc::default(),
            via: Arc::default(),
            me: std::sync::OnceLock::new(),
            token: random_token(),
            inviter: AtomicBool::new(false),
        });
        let _ = c.me.set(Arc::downgrade(&c));
        let (o, l) = (c.opening.clone(), c.last.clone());
        webrtc.connect("on-ice-candidate", false, move |v| {
            let mline = v[1].get::<u32>().unwrap_or(0);
            let cand = v[2].get::<String>().unwrap_or_default();
            o.lock().unwrap().push(("ice".into(), format!("{mline} {cand}")));
            *l.lock().unwrap() = Some(Instant::now());
            None
        });
        let me = Arc::downgrade(&c);
        webrtc.connect("on-data-channel", false, move |v| {
            if let (Some(me), Ok(ch)) = (me.upgrade(), v[1].get::<WebRTCDataChannel>()) {
                me.attach(ch);
            }
            None
        });
        // Their DTLS certificate not the one their text named: someone is in between; the
        // direct session ends (round 3 of the 0.5 review).
        {
            let me = Arc::downgrade(&c);
            crate::ice::check_dtls(&checked, "the direct connection".into(), |_, _| {}, move || {
                if let Some(me) = me.upgrade() {
                    me.end();
                }
            });
        }
        // Losing the control connection after it worked ends the direct session.
        let me = Arc::downgrade(&c);
        webrtc.connect_notify(Some("ice-connection-state"), move |w, _| {
            use gst_webrtc::WebRTCICEConnectionState as S;
            if w.property::<S>("ice-connection-state") == S::Failed {
                if let Some(me) = me.upgrade().filter(|m| m.open.load(Ordering::SeqCst) && m.via.load(Ordering::SeqCst) != VIA_LINK) {
                    // Our messages went through the channel: they move to the link if it works.
                    // `end()`, not `close()`: this runs on webrtcbin's thread, which stopping
                    // the pipeline would wait for (the owner closes on the session's end).
                    if !me.move_off(VIA_CHANNEL) && !me.link_open() {
                        me.end();
                    }
                } else if let Some(me) = me.upgrade().filter(|m| m.punch_failed.load(Ordering::SeqCst) && !m.is_open()) {
                    eprintln!("direct: the WebRTC try failed too; giving up");
                    me.end();
                }
            }
        });
        crate::drain_bus(&c.pipeline, "direct");
        c.pipeline.set_state(gst::State::Playing).map_err(|e| format!("control connection: {e}"))?;
        Ok(c)
    }

    fn attach(&self, ch: WebRTCDataChannel) {
        let h = self.on_message.clone();
        ch.connect("on-message-string", false, move |v| {
            if let Ok(Some(text)) = v[1].get::<Option<String>>() {
                let f = h.lock().unwrap().clone();
                if let Some(f) = f {
                    f(text);
                }
            }
            None
        });
        let (pending, open, opened, via) = (self.pending.clone(), self.open.clone(), self.channel_opened.clone(), self.via.clone());
        let me = self.me.get().cloned().unwrap_or_default();
        ch.connect("on-open", false, move |v| {
            open.store(true, Ordering::SeqCst);
            opened.store(true, Ordering::SeqCst);
            if let Some(c) = me.upgrade() {
                c.punch_failed.store(false, Ordering::SeqCst);
            }
            if let Ok(ch) = v[0].get::<WebRTCDataChannel>() {
                // Unless our messages go through the link already: then they stay there.
                let mut p = pending.lock().unwrap();
                if via.compare_exchange(0, VIA_CHANNEL, Ordering::SeqCst, Ordering::SeqCst).is_ok() || via.load(Ordering::SeqCst) == VIA_CHANNEL {
                    for t in p.drain(..) {
                        ch.emit_by_name::<()>("send-string", &[&Some(t.as_str())]);
                    }
                }
            }
            None
        });
        let me = self.me.get().cloned().unwrap_or_default();
        ch.connect("on-close", false, move |_| {
            let Some(c) = me.upgrade() else { return None };
            if !c.channel_opened.load(Ordering::SeqCst) {
                c.channel_dead.store(true, Ordering::SeqCst);
            }
            // Our messages went through the channel: they move to the link if it works.
            if c.move_off(VIA_CHANNEL) {
                return None;
            }
            // Not the end while the messages go (or may go) through a punched hole, nor while
            // a punch may still bring one (the WebRTC try failed before it ever opened).
            let on_link = c.link_open();
            let may_punch = !c.channel_opened.load(Ordering::SeqCst) && c.punching.load(Ordering::SeqCst);
            if on_link || may_punch {
                eprintln!("direct: the WebRTC channel closed; {}", if on_link { "the punched hole carries on" } else { "a punch may still bring a hole" });
                return None;
            }
            // Not `close()`: this runs on a GStreamer thread, which must not stop the pipeline.
            c.end();
            None
        });
        // The channel may already be open by the time this runs (the other side's).
        if ch.ready_state() == WebRTCDataChannelState::Open {
            self.open.store(true, Ordering::SeqCst);
        }
        *self.channel.lock().unwrap() = Some(ch);
    }

    /// The WebRTC data channel is open.
    fn channel_open(&self) -> bool {
        self.channel.lock().unwrap().as_ref().is_some_and(|c| c.ready_state() == WebRTCDataChannelState::Open)
    }

    fn link_open(&self) -> bool {
        self.link.lock().unwrap().as_ref().is_some_and(|l| l.is_open())
    }

    /// The channel is open and its ICE has not failed.
    fn channel_usable(&self) -> bool {
        use gst_webrtc::WebRTCICEConnectionState as S;
        self.channel_open() && self.webrtc.property::<S>("ice-connection-state") != S::Failed
    }

    /// The way our messages went (`lost`) is gone: they move to the other one when it works
    /// (the link once it heard the other side), those waiting first. False when they did not
    /// go that way or the other one does not work.
    fn move_off(&self, lost: u8) -> bool {
        // Asked before `pending` is taken: webrtcbin answers under its own lock, and it holds that
        // one while its "channel closed" comes here for `pending`.
        let usable = lost != VIA_CHANNEL && self.channel_usable();
        let mut p = self.pending.lock().unwrap();
        if self.closed.load(Ordering::SeqCst) || self.via.load(Ordering::SeqCst) != lost {
            return false;
        }
        if lost == VIA_CHANNEL {
            let Some(l) = self.link.lock().unwrap().clone().filter(|l| l.is_open() && l.heard()) else { return false };
            self.via.store(VIA_LINK, Ordering::SeqCst);
            for t in p.drain(..) {
                l.send(&t);
            }
            eprintln!("direct: the WebRTC channel is gone; the control messages move to the punched hole");
        } else {
            if !usable {
                return false;
            }
            let Some(c) = self.channel.lock().unwrap().clone() else { return false };
            self.via.store(VIA_CHANNEL, Ordering::SeqCst);
            for t in p.drain(..) {
                c.emit_by_name::<()>("send-string", &[&Some(t.as_str())]);
            }
            eprintln!("direct: the punched hole is gone; the control messages move to the WebRTC channel");
        }
        true
    }

    /// The session ends: `on_close` runs once (the owner then closes the connection).
    fn end(&self) {
        if !self.closed.swap(true, Ordering::SeqCst) {
            let f = self.on_close.lock().unwrap().clone();
            if let Some(f) = f {
                f();
            }
        }
    }

    /// The other person was connected at some point (the session may have ended since).
    pub fn was_open(&self) -> bool {
        self.open.load(Ordering::SeqCst)
    }

    /// Finds our NAT kind for our text (STUN, about a second). STREAMER_DEBUG_DIRECT_NO_PUNCH
    /// (tests, the spoiled variant): none, so no punching.
    fn find_nat(&self) {
        if std::env::var_os("STREAMER_DEBUG_DIRECT_NO_PUNCH").is_none() {
            *self.nat.lock().unwrap() = crate::punch::DirectNat::find();
        }
    }

    /// Punches to the other side (its text's NAT kind `theirs`) when the two kinds call for
    /// it, beside the WebRTC try: on a thread, until the channel opens or the window ends.
    fn punch(self: &Arc<Self>, theirs: Option<String>, their_token: Option<String>) {
        // Taken first: unused (an older other side), its socket and keepalive go.
        let nat = self.nat.lock().unwrap().take();
        let Some(theirs) = theirs else { return };
        // The link's tag: the inviter's token first.
        let inviter = self.inviter.load(Ordering::SeqCst);
        let tag = their_token.and_then(|t| if inviter { link_key(&self.token, &t) } else { link_key(&t, &self.token) });
        let Some(tag) = tag else { return };
        let Some(mut nat) = nat.filter(|n| n.worth(&theirs)) else { return };
        self.punching.store(true, Ordering::SeqCst);
        let me = Arc::downgrade(self);
        std::thread::spawn(move || {
            let go = || me.upgrade().is_some_and(|c| !c.channel_open() && !c.closed.load(Ordering::SeqCst));
            let until = Instant::now() + crate::punch::DIRECT_WINDOW;
            while let Some((sock, peer)) = nat.punch(&theirs, until, go) {
                let Some(c) = me.upgrade() else { return };
                eprintln!("direct: a hole is punched; the control messages go through it once the other side is heard");
                let link = crate::udplink::UdpLink::start(sock, peer, tag);
                c.use_link(link.clone());
                drop(c);
                if !silent(&link, HOLE_HEARD_WITHIN, &go) || !me.upgrade().is_some_and(|c| c.let_go(&link)) {
                    if let Some(c) = me.upgrade() {
                        c.punching.store(false, Ordering::SeqCst);
                    }
                    return;
                }
                eprintln!("direct: nobody is heard through the hole; punching on");
            }
            let Some(c) = me.upgrade() else { return };
            c.punching.store(false, Ordering::SeqCst);
            eprintln!("direct: no hole punched");
            if !c.channel_open() && !c.closed.load(Ordering::SeqCst) {
                c.punch_failed.store(true, Ordering::SeqCst);
                // The WebRTC try failed too (its channel closed, or ICE failed): nothing
                // more will come, the session ends. Else it may still work (IPv6, a late
                // answer): it is left to it.
                use gst_webrtc::WebRTCICEConnectionState as S;
                let ice_failed = c.webrtc.property::<S>("ice-connection-state") == S::Failed;
                if c.channel_dead.load(Ordering::SeqCst) || ice_failed {
                    c.close();
                }
            }
        });
    }

    /// The link through a hole that nobody was heard through goes; false when it is in use
    /// after all.
    fn let_go(&self, link: &Arc<crate::udplink::UdpLink>) -> bool {
        // Under the lock that `use_link` chooses the messages' way under.
        let _p = self.pending.lock().unwrap();
        let mut l = self.link.lock().unwrap();
        if link.heard() || !l.as_ref().is_some_and(|l| Arc::ptr_eq(l, link)) {
            return false;
        }
        link.abandon();
        *l = None;
        true
    }

    /// The control messages over `link` (a punched hole): theirs come in as the channel's
    /// would, ours go out through it while the channel is not open.
    fn use_link(self: &Arc<Self>, link: Arc<crate::udplink::UdpLink>) {
        let h = self.on_message.clone();
        link.on_message(move |text| {
            let f = h.lock().unwrap().clone();
            if let Some(f) = f {
                f(text);
            }
        });
        // The link gone: our messages move to the channel if they went through the link and
        // it works; without the channel the session ends, as when the channel closes.
        let me = Arc::downgrade(self);
        link.on_close(move || {
            let Some(c) = me.upgrade() else { return };
            if c.closed.load(Ordering::SeqCst) || c.move_off(VIA_LINK) {
                return;
            }
            let via = c.via.load(Ordering::SeqCst);
            if via != VIA_LINK && c.channel_usable() {
                // The channel carries on; the closed link (and its socket) goes.
                *c.link.lock().unwrap() = None;
                return;
            }
            let heard = c.link.lock().unwrap().as_ref().is_some_and(|l| l.heard());
            if via == 0 && !heard {
                // A hole only one side got: it never worked. The WebRTC try may still come
                // up; the session ends only when it has failed too.
                *c.link.lock().unwrap() = None;
                c.punch_failed.store(true, Ordering::SeqCst);
                use gst_webrtc::WebRTCICEConnectionState as S;
                let ice_failed = c.webrtc.property::<S>("ice-connection-state") == S::Failed;
                if !c.channel_dead.load(Ordering::SeqCst) && !ice_failed {
                    eprintln!("direct: the punched hole never heard the other side; waiting for the WebRTC try");
                    return;
                }
            }
            c.end();
        });
        *self.link.lock().unwrap() = Some(link.clone());
        // Messages go on it once the other side is heard (a hole one side only got, or a
        // channel that opened meanwhile, would leave them unheard): then those waiting go.
        let me = Arc::downgrade(self);
        // On its own thread: sending may wait for acks, which the link's thread takes.
        link.on_heard(move || {
            let me = me.clone();
            std::thread::spawn(move || {
                let Some(c) = me.upgrade() else { return };
                let mut p = c.pending.lock().unwrap();
                // Let go just before (`let_go`): the messages wait for the next hole.
                if c.link.lock().unwrap().is_none() {
                    return;
                }
                if c.via.compare_exchange(0, VIA_LINK, Ordering::SeqCst, Ordering::SeqCst).is_ok() || c.via.load(Ordering::SeqCst) == VIA_LINK {
                    let l = c.link.lock().unwrap().clone();
                    if let Some(l) = l {
                        for t in p.drain(..) {
                            l.send(&t);
                        }
                    }
                    eprintln!("direct: the control messages go through the punched hole");
                    drop(p);
                } else {
                    drop(p);
                    if !c.channel_usable() {
                        // They went through a channel that is gone meanwhile.
                        c.move_off(VIA_CHANNEL);
                    }
                }
                c.open.store(true, Ordering::SeqCst);
            });
        });
        // Closed meanwhile: the link goes too.
        if self.closed.load(Ordering::SeqCst) {
            link.close();
        }
    }

    /// A punch ended without a hole (the session ended for it, or the WebRTC try may still
    /// work).
    pub fn punch_failed(&self) -> bool {
        self.punch_failed.load(Ordering::SeqCst)
    }

    /// For the UI: "connected", "punching" (a punch runs or waits for the other side),
    /// "failed" (it ended without a hole) or "waiting".
    pub fn status(&self) -> &'static str {
        if self.is_open() {
            "connected"
        } else if self.punching.load(Ordering::SeqCst) {
            "punching"
        } else if self.punch_failed.load(Ordering::SeqCst) {
            "failed"
        } else {
            "waiting"
        }
    }

    /// Whether the other person is connected.
    pub fn is_open(&self) -> bool {
        self.open.load(Ordering::SeqCst) && !self.closed.load(Ordering::SeqCst)
    }

    pub fn on_message(&self, f: impl Fn(String) + Send + Sync + 'static) {
        *self.on_message.lock().unwrap() = Some(Arc::new(f));
    }

    /// What runs when it closes; at once if it closed already (a direct connection taken back
    /// while its session was being made never ended that session, review round 4). May run
    /// twice in a race with `close` (callers take what they close: twice is the same).
    pub fn on_close(&self, f: impl Fn() + Send + Sync + 'static) {
        let f: Arc<dyn Fn() + Send + Sync> = Arc::new(f);
        *self.on_close.lock().unwrap() = Some(f.clone());
        // STREAMER_DEBUG_ON_CLOSE_NOT_AT_ONCE: not run when set after the close, as before
        // (the spoiled variant).
        if self.closed.load(Ordering::SeqCst) && std::env::var_os("STREAMER_DEBUG_ON_CLOSE_NOT_AT_ONCE").is_none() {
            f();
        }
    }

    /// Sends a text to the other person; kept until the channel (or a link through a punched
    /// hole) opens.
    pub fn send(&self, text: &str) {
        let mut p = self.pending.lock().unwrap();
        let link = self.link.lock().unwrap().clone().filter(|l| l.is_open() && l.heard());
        let ch = self.channel.lock().unwrap().clone().filter(|c| c.ready_state() == WebRTCDataChannelState::Open);
        // The way chosen first stays (else older messages could be overtaken); a link only
        // once it heard the other side.
        let via = self.via.load(Ordering::SeqCst);
        let use_link = match via {
            VIA_LINK => link.is_some(),
            VIA_CHANNEL => false,
            _ => ch.is_none() && link.is_some(),
        };
        // Those waiting go first (the way may have come up a moment before its handler sent
        // them), all under the lock.
        match (use_link, link, ch) {
            (true, Some(l), _) => {
                self.via.store(VIA_LINK, Ordering::SeqCst);
                for t in p.drain(..) {
                    l.send(&t);
                }
                l.send(text);
            }
            (false, _, Some(c)) if via != VIA_LINK => {
                self.via.store(VIA_CHANNEL, Ordering::SeqCst);
                for t in p.drain(..) {
                    c.emit_by_name::<()>("send-string", &[&Some(t.as_str())]);
                }
                c.emit_by_name::<()>("send-string", &[&Some(text)]);
            }
            _ => {
                p.push(text.to_string());
                let extra = p.len().saturating_sub(256);
                p.drain(..extra);
            }
        }
    }

    /// Ends the connection; `on_close` runs once.
    pub fn close(&self) {
        // Closed first: a link that comes meanwhile sees it and closes itself (`use_link`).
        let first = !self.closed.swap(true, Ordering::SeqCst);
        if let Some(ch) = self.channel.lock().unwrap().as_ref() {
            ch.close();
        }
        let link = self.link.lock().unwrap().take();
        if let Some(l) = link {
            l.close();
        }
        if first {
            let f = self.on_close.lock().unwrap().clone();
            if let Some(f) = f {
                f();
            }
        }
        let _ = self.pipeline.set_state(gst::State::Null);
    }

    /// Our text, once the SDP is set and ICE gathering went quiet (or `wait` passed).
    fn text(&self, name: &str, wait: Duration) -> Result<String, String> {
        let until = Instant::now() + wait;
        loop {
            let has_sdp = self.opening.lock().unwrap().iter().any(|(k, _)| k == "offer" || k == "answer");
            let quiet = self.last.lock().unwrap().is_some_and(|t| t.elapsed() > Duration::from_millis(1200));
            if has_sdp && (quiet || Instant::now() > until) {
                break;
            }
            if Instant::now() > until + Duration::from_secs(5) {
                return Err("the connection text could not be made".into());
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        let mut msgs = vec![("name".to_string(), name.to_string())];
        if let Some(n) = self.nat.lock().unwrap().as_ref() {
            msgs.push(("nat".to_string(), n.text()));
            msgs.push(("tok".to_string(), self.token.clone()));
        }
        let skip = crate::platform::virtual_adapter_addresses();
        // Tests only: STREAMER_DEBUG_ICE_NO_CANDIDATES: no candidates in the text (the direct
        // try fails, as between two NATs that block each other).
        let no_ice = std::env::var_os("STREAMER_DEBUG_ICE_NO_CANDIDATES").is_some();
        msgs.extend(self.opening.lock().unwrap().iter().filter(|(k, v)| k != "ice" || (!no_ice && useful(v, &skip))).cloned());
        Ok(pack(&msgs))
    }

    fn describe(&self, kind: WebRTCSDPType, sdp: &str) -> Result<(), String> {
        let sdp = gst_sdp::SDPMessage::parse_buffer(sdp.as_bytes()).map_err(|_| "the text is damaged (SDP)")?;
        let d = WebRTCSessionDescription::new(kind, sdp);
        self.webrtc.emit_by_name::<()>("set-remote-description", &[&d, &None::<gst::Promise>]);
        Ok(())
    }

    /// Makes our local description with `create` ("create-offer" or "create-answer").
    fn make(&self, create: &str, kind: &'static str) {
        let (w, o) = (self.webrtc.clone(), self.opening.clone());
        let promise = gst::Promise::with_change_func(move |reply| {
            let Ok(Some(reply)) = reply else { return };
            let Ok(desc) = reply.get::<WebRTCSessionDescription>(kind) else { return };
            w.emit_by_name::<()>("set-local-description", &[&desc, &None::<gst::Promise>]);
            o.lock().unwrap().insert(0, (kind.to_string(), crate::ice::sdp_out(desc.sdp().as_text().unwrap_or_default())));
        });
        self.webrtc.emit_by_name::<()>(create, &[&None::<gst::Structure>, &promise]);
    }

    fn apply_ice(&self, msgs: &[(String, String)]) {
        for (_, c) in msgs.iter().filter(|(k, _)| k == "ice") {
            crate::host::add_ice(&self.webrtc, c);
        }
    }

    /// The inviting side: our invite text.
    pub fn invite(&self, name: &str, wait: Duration) -> Result<String, String> {
        self.inviter.store(true, Ordering::SeqCst);
        self.find_nat();
        let ch = self
            .webrtc
            .emit_by_name::<Option<WebRTCDataChannel>>("create-data-channel", &[&"backseat", &None::<gst::Structure>])
            .ok_or("no data channel")?;
        self.attach(ch);
        self.make("create-offer", "offer");
        self.text(name, wait)
    }

    /// The invited side: takes the invite, returns our answer text and their name.
    pub fn answer(self: &Arc<Self>, invite: &str, name: &str, wait: Duration) -> Result<(String, String), String> {
        let msgs = unpack(invite)?;
        let offer = msgs.iter().find(|(k, _)| k == "offer").ok_or("this is not an invite")?;
        self.find_nat();
        self.describe(WebRTCSDPType::Offer, &offer.1)?;
        self.apply_ice(&msgs);
        self.make("create-answer", "answer");
        let text = self.text(name, wait)?;
        // From now on: the inviter starts when it takes our answer, maybe minutes later.
        self.punch(entry(&msgs, "nat"), entry(&msgs, "tok"));
        Ok((text, name_of(&msgs)))
    }

    /// The inviting side: takes the answer; returns their name. Connects in a moment.
    pub fn accept(self: &Arc<Self>, answer: &str) -> Result<String, String> {
        let msgs = unpack(answer)?;
        let a = msgs.iter().find(|(k, _)| k == "answer").ok_or("this is not an answer")?;
        self.describe(WebRTCSDPType::Answer, &a.1)?;
        self.apply_ice(&msgs);
        self.punch(entry(&msgs, "nat"), entry(&msgs, "tok"));
        Ok(name_of(&msgs))
    }
}

impl Drop for Control {
    fn drop(&mut self) {
        crate::chat::drop_data(&self.pipeline);
        let _ = self.pipeline.set_state(gst::State::Null);
    }
}

/// Whether an ICE candidate ("MLINE candidate:F C PROTO PRIO ADDR PORT typ TYPE ...") is
/// worth a place in the text. Left out: IPv6 link-local addresses (one cable or Wi-Fi only;
/// the home IPv4 address covers that case) and addresses of virtual machine adapters
/// (`skip`), which the other person cannot reach. Everything else stays, TCP included.
fn useful(candidate: &str, skip: &[std::net::IpAddr]) -> bool {
    let Some(addr) = candidate.split_whitespace().nth(5) else { return true };
    let Ok(ip) = addr.parse::<std::net::IpAddr>() else { return true };
    match ip {
        std::net::IpAddr::V6(v6) if (v6.segments()[0] & 0xffc0) == 0xfe80 => false,
        _ => !skip.contains(&ip),
    }
}

/// An entry of a text: "nat" (its NAT kind), "tok" (its token); newer versions only.
fn entry(msgs: &[(String, String)], key: &str) -> Option<String> {
    msgs.iter().find(|(k, _)| k == key).map(|(_, v)| v.clone())
}

fn name_of(msgs: &[(String, String)]) -> String {
    msgs.iter().find(|(k, _)| k == "name").map(|(_, v)| protocol::clean_name(v, protocol::MAX_NAME_LEN)).unwrap_or_else(|| "?".into())
}

/// Messages as text: JSON, deflated, base64url, with a prefix.
pub fn pack(msgs: &[(String, String)]) -> String {
    let json = serde_json::to_vec(msgs).expect("serializable");
    let mut z = flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::best());
    z.write_all(&json).expect("in memory");
    let bytes = z.finish().expect("in memory");
    format!("{PREFIX}{}", base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes))
}

/// The messages in a text from `pack`. Whitespace (a messenger's line breaks) is ignored.
pub fn unpack(text: &str) -> Result<Vec<(String, String)>, String> {
    let clean: String = text.chars().filter(|c| !c.is_whitespace()).collect();
    let body = clean.strip_prefix(PREFIX).ok_or("not a Backseat connection text")?;
    let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(body).map_err(|_| "the text is damaged (not base64)")?;
    let mut json = Vec::new();
    flate2::read::DeflateDecoder::new(&bytes[..]).take(1 << 20).read_to_end(&mut json).map_err(|_| "the text is damaged")?;
    serde_json::from_slice(&json).map_err(|_| "the text is damaged".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn round_trip_and_line_breaks() {
        let m = vec![("offer".to_string(), "v=0\r\n".to_string()), ("ice".into(), "0 candidate:1 1 UDP 1 1.2.3.4 5 typ host".into())];
        let t = pack(&m);
        let broken = format!("{}\n{}", &t[..20], &t[20..]);
        assert_eq!(unpack(&broken).unwrap(), m);
        assert!(unpack("hello").is_err());
    }

    /// Someone else's probe taken for the other side's (another pair behind the same address):
    /// nobody is heard through that hole, and the punch goes on until the two meet.
    #[test]
    fn a_strangers_probe_does_not_end_the_punch() {
        gst::init().unwrap();
        let ice = crate::config::IceConfig { stun: None, ..Default::default() };
        let (a, b) = (Control::new(&ice).unwrap(), Control::new(&ice).unwrap());
        a.inviter.store(true, Ordering::SeqCst);
        let nat = crate::punch::DirectNat::on_loopback(true);
        let easy = nat.text();
        let to = easy.strip_prefix("easy ").unwrap().to_string();
        *a.nat.lock().unwrap() = Some(nat);
        *b.nat.lock().unwrap() = Some(crate::punch::DirectNat::on_loopback(false));
        let stranger = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        a.punch(Some("hard 127.0.0.1".into()), Some(b.token.clone()));
        let t = Instant::now();
        while a.link.lock().unwrap().is_none() && t.elapsed() < Duration::from_secs(20) {
            stranger.send_to(b"BSP1-probe", &to).unwrap();
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(a.link.lock().unwrap().is_some(), "the stranger's probe was not taken: nothing is tested");
        a.send("hello");
        b.punch(Some(easy), Some(a.token.clone()));
        let got = Arc::new(Mutex::new(Vec::<String>::new()));
        let g = got.clone();
        b.on_message(move |m| g.lock().unwrap().push(m));
        let t = Instant::now();
        while (got.lock().unwrap().is_empty() || !a.is_open() || !b.is_open()) && t.elapsed() < Duration::from_secs(60) {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(*got.lock().unwrap(), vec!["hello".to_string()]);
        assert!(a.is_open() && b.is_open());
        a.close();
        b.close();
    }

    #[test]
    fn useful_candidates() {
        let vm: Vec<std::net::IpAddr> = vec!["172.30.1.1".parse().unwrap()];
        assert!(useful("0 candidate:1 1 UDP 2015363327 192.168.1.5 57451 typ host", &vm));
        assert!(useful("0 candidate:13 1 UDP 1679819007 203.0.113.7 57451 typ srflx raddr 192.168.1.5 rport 57451", &vm));
        assert!(useful("0 candidate:2 1 TCP 1015021823 192.168.1.5 9 typ host tcptype active", &vm));
        assert!(useful("0 candidate:4 1 UDP 2015363583 2001:db8::5 57452 typ host", &vm));
        assert!(!useful("0 candidate:4 1 UDP 2015363583 fe80::1234:5678 57452 typ host", &vm));
        assert!(!useful("0 candidate:10 1 UDP 2015364607 172.30.1.1 57454 typ host", &vm));
    }
}
