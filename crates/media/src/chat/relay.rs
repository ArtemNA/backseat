//! The relay (TURN) under the pair's one connection, and the way back from it.
//!
//! The server says whether there is one and what may go through it (`protocol::relay`). A pair
//! goes over it when neither a direct try nor a punched hole came through (`Order::DirectFirst`),
//! or at once (`Order::TurnFirst`). Such a link is relay only, so it is known which way it goes.
//! Each side tells the other with "m/relay" ("1": our next link goes over the relay, "0": not);
//! versions before it drop that message.
//!
//! Each side also says that it can look for a direct way beside the relay ("m/x-can", with "punch"
//! when it can punch holes). With a member that cannot (0.6.0-beta.1), a pair on the relay stays
//! there until its link is made anew, so the punching before that goes on longer (`relay_due`).
//! Where the relay does not open either, the punching goes on for as long again before the next
//! try over it: such a member gives a link 6 s, calls it failed and punches, and was offered the
//! relay again each time while its punches had no answer (2026-12-27).
//!
//! The way back (`DirectFirst`), for as long as the pair is on the relay: a second, direct link is
//! made beside it (the trial), a few times soon (QUICK) and then every `Rules::retry_secs`. The relay's link carries everything meanwhile. Once the trial is up
//! and has stayed up for SETTLE both sides take it, and the relay's link goes when the media has
//! moved. Its messages: "m/x-try" (the offering side starts: punch now), "m/x-offer",
//! "m/x-answer", "m/x-ice", "m/x-end" (given up); GO on the trial's own chat channel (take it).
//! A direct link found that way and lost again soon makes the next wait three times longer.

use super::*;
use protocol::relay::{Allow, Level, Login, Order, Rules};

/// How long a trial stays up before it is taken.
const SETTLE: Duration = Duration::from_secs(10);
/// The waits before the first trials of a pair that can punch: on the relay since the one punch that
/// failed, its way is often free again in seconds. Each is past the puncher's own pause.
const QUICK: [Duration; 4] = [Duration::from_secs(3), Duration::from_secs(15), Duration::from_secs(30), Duration::from_secs(60)];
/// How long without a link before the relay is due with a member that cannot look for a direct way
/// beside it; of a pair that had a punched hole: two punches at least.
const DUE: Duration = Duration::from_secs(20);
const DUE_HOLE: Duration = Duration::from_secs(40);
/// How long a trial has to open.
const TRIAL_OPEN_WITHIN: Duration = Duration::from_secs(20);
/// The answering side lets go of a trial that was not taken by then.
const TRIAL_FOR: Duration = Duration::from_secs(60);
/// On the trial's chat channel, before any chat frame: both take the trial.
pub(super) const GO: &str = "x-go";
/// The most the media waits on the old link for the proof on the new one.
const PROOF_WAIT: Duration = Duration::from_secs(15);
/// The old link goes this long after our media left it: the other side's may still come on it.
const OLD_LINK_FOR: Duration = Duration::from_millis(2500);
/// A login is asked for at most this often.
const ASK_EVERY: Duration = Duration::from_secs(5);
/// How long a link that needs the relay waits for the login asked for.
const LOGIN_WAIT: Duration = Duration::from_secs(5);
/// A login that ends sooner is not used for a new link.
const LOGIN_LEFT: Duration = Duration::from_secs(120);

type Ask = Arc<dyn Fn() + Send + Sync>;
type OnPath = Arc<dyn Fn(PeerId, Option<Allow>) + Send + Sync>;

#[derive(Default)]
pub(super) struct Relay {
    rules: Option<Rules>,
    login: Option<Login>,
    ask: Option<Ask>,
    asked: Option<Instant>,
    /// The server had no login for us the last time we asked.
    refused: bool,
    /// Members whose next link goes over the relay.
    via: std::collections::HashSet<PeerId>,
    /// Members the relay did not work with lately (`TurnFirst` tries them directly then).
    no_use: HashMap<PeerId, Instant>,
    back: HashMap<PeerId, Back>,
    /// Members that can look for a direct way beside the relay; true: and punch holes ("m/x-can").
    can: HashMap<PeerId, bool>,
    /// Members who are browsers, by their own word ("m/x-can" with "1").
    pages: std::collections::HashSet<PeerId>,
    /// Members neither a direct try nor a hole got through to while the relay was off for want of
    /// traffic (`ChatLinks::relay_missed`).
    missed: std::collections::HashSet<PeerId>,
    /// Members on a phone, by their own word (`protocol::relay::PHONE`).
    phones: std::collections::HashSet<PeerId>,
    on_path: Option<OnPath>,
}

/// The way back to a direct connection with one member.
#[derive(Default, Clone, Copy)]
struct Back {
    /// How long on the relay before the next try; None: `Rules::retry_secs`.
    wait: Option<Duration>,
    /// When that is; None: not on the relay now.
    due: Option<Instant>,
    trying: bool,
    /// The quick tries (QUICK) done since the pair left a direct connection.
    quick: usize,
    /// When the pair last came back to a direct connection.
    returned: Option<Instant>,
}

impl Back {
    /// A direct connection found beside the relay broke: the next wait, the usual one after the
    /// first such break and longer each time after it (the user's call, 2026-12-24). One that held
    /// for `retry_secs` starts over.
    fn broke(&mut self, rules: &Rules) {
        let Some(at) = self.returned.take() else { return };
        let (first, max) = waits(rules);
        self.wait = (at.elapsed() < first).then(|| self.wait.map_or(first, |w| (w * 3).min(max)));
        self.quick = 0;
    }

    /// How long on the relay before the next try. `punches`: both sides punch holes.
    fn next(&self, rules: &Rules, punches: bool) -> Duration {
        let first = waits(rules).0;
        match self.wait {
            // It keeps breaking: no quick ones.
            Some(w) => w,
            None if punches => QUICK.get(self.quick).map_or(first, |q| (*q).min(first)),
            None => first,
        }
    }
}

fn waits(rules: &Rules) -> (Duration, Duration) {
    let first = Duration::from_secs(rules.retry_secs.max(5) as u64);
    (first, Duration::from_secs(rules.retry_max_secs as u64).max(first))
}

fn usable(login: &Login) -> bool {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
    login.ends.is_none_or(|e| Duration::from_secs(e) > now + LOGIN_LEFT) && !crate::ice::turn_urls(login).is_empty()
}

impl Relay {
    fn allow(&self) -> Option<Allow> {
        self.rules.as_ref().map(|r| r.allow).filter(|a| !a.nothing())
    }

    /// What may go through a link with `id` that is on the relay: a phone may get streams others may
    /// not, and then `phone_kbit` is its limit; 0 for anyone else.
    fn allow_for(&self, id: PeerId) -> Allow {
        let mut a = self.allow().unwrap_or_default();
        if !self.phones.contains(&id) {
            a.phone_kbit = 0;
        }
        a.stream |= a.phone_kbit > 0;
        a
    }

    /// Off because the month's traffic ran out, not by the server's ordinary rules.
    fn used_up(&self) -> bool {
        self.rules.as_ref().is_some_and(|r| r.allow.nothing() && r.level >= Level::Limited)
    }

    fn ready(&self) -> bool {
        self.allow().is_some() && self.login.as_ref().is_some_and(usable)
    }
}

/// A trial with one member (see the module's comment).
pub(super) struct Trial {
    pub(super) link: Link,
    /// Taken into use (GO seen): once.
    going: bool,
}

/// Whether a stream would reach nobody: everyone with a link (`stream_ways`; None: no link) is on
/// a relay that takes no streams. Alone, or with links still being made, one may start: whoever
/// comes next can have a direct one.
pub fn nobody_to_stream(ways: impl IntoIterator<Item = Option<bool>>) -> bool {
    let mut refused = false;
    for way in ways.into_iter().flatten() {
        if way {
            return false;
        }
        refused = true;
    }
    refused
}

impl ChatLinks {
    /// The relay as the server told at the join (none: this room has none), and how to ask for a
    /// login. Before `hello`.
    pub fn use_relay(&self, rules: Option<Rules>, ask: impl Fn() + Send + Sync + 'static) {
        let turn_first = {
            let mut r = self.relay.lock().unwrap();
            r.ask = Some(Arc::new(ask));
            r.rules = rules;
            r.rules.as_ref().is_some_and(|r| r.order == Order::TurnFirst)
        };
        if turn_first {
            self.ask_login();
        }
    }

    /// `f(member, limits)` when a member's link goes over the relay (what may go through) or not
    /// any more (None), and when the limits of one on it change.
    pub fn on_path(&self, f: impl Fn(PeerId, Option<Allow>) + Send + Sync + 'static) {
        self.relay.lock().unwrap().on_path = Some(Arc::new(f));
    }

    /// The server's rules now (its answer to our question, or a change), with a login if it gave
    /// one. Nothing allowed any more (the month's traffic ran out): the links on the relay go. The
    /// level when it got worse and someone here is on the relay: news for the user.
    pub fn relay_told(&self, rules: Option<Rules>, login: Option<Login>) -> Option<Level> {
        let level = rules.as_ref().map(|r| r.level).unwrap_or_default();
        let (off, worse) = {
            let mut r = self.relay.lock().unwrap();
            let worse = level > r.rules.as_ref().map(|x| x.level).unwrap_or_default();
            if r.rules != rules {
                match &rules {
                    Some(x) => eprintln!("chat: relay: {:?}, {:?}, {:?}, {:?}% used", x.order, x.level, x.allow, x.used_pct),
                    None => eprintln!("chat: relay: none here"),
                }
            }
            r.rules = rules;
            if login.is_some() {
                r.login = login;
            }
            let off = r.allow().is_none();
            if off {
                r.login = None;
                r.via.clear();
            } else {
                r.missed.clear();
            }
            (off, worse)
        };
        let on: Vec<(PeerId, gst::Element)> = self.links.lock().unwrap().iter().filter(|(_, l)| l.relayed.load(Ordering::SeqCst)).map(|(id, l)| (*id, l.webrtc.clone())).collect();
        let news = (worse && !on.is_empty()).then_some(level);
        for (id, w) in on {
            if off {
                eprintln!("chat: the relay is off now; the link with {id} leaves it");
                self.failed(id, w, Why::Broke);
            } else {
                self.path(id, true);
            }
        }
        news
    }

    /// Asks the server for a login unless a good one is here (`relay_told` brings it). Also while
    /// the traffic is used up: the server tells only those who asked when the relay is back.
    pub(super) fn ask_login(&self) {
        let ask = {
            let mut r = self.relay.lock().unwrap();
            if (r.allow().is_none() && !r.used_up()) || r.ready() || r.asked.is_some_and(|t| t.elapsed() < ASK_EVERY) {
                return;
            }
            r.asked = Some(Instant::now());
            r.refused = false;
            r.ask.clone()
        };
        if let Some(ask) = ask {
            ask();
        }
    }

    /// The server has no login for us now: nobody waits for one.
    pub fn relay_refused(&self) {
        self.relay.lock().unwrap().refused = true;
    }

    /// Whether a link may be made over the relay now; a login asked for just now is waited for.
    pub(super) fn relay_ready(&self) -> bool {
        self.ask_login();
        loop {
            {
                let r = self.relay.lock().unwrap();
                if r.ready() {
                    return true;
                }
                if r.allow().is_none() || r.refused || r.asked.is_none_or(|t| t.elapsed() >= LOGIN_WAIT) || self.stopped.load(Ordering::SeqCst) {
                    return false;
                }
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    /// The next link with `id` goes over the relay, or not; the other side is told.
    pub(super) fn go_via(&self, id: PeerId, on: bool) {
        {
            let mut r = self.relay.lock().unwrap();
            if on {
                r.via.insert(id);
            } else {
                r.via.remove(&id);
                r.no_use.insert(id, Instant::now());
            }
        }
        self.out(id).send("relay", if on { "1" } else { "0" });
    }

    /// The other side's word on it ("m/relay").
    pub(super) fn relay_word(&self, id: PeerId, on: bool) {
        {
            let mut r = self.relay.lock().unwrap();
            if r.rules.is_none() {
                return;
            }
            if on {
                r.via.insert(id);
            } else {
                r.via.remove(&id);
                r.no_use.insert(id, Instant::now());
            }
        }
        if on {
            self.ask_login();
            // Said about the link being made too: theirs goes over the relay, so ours does.
            let unopened = self.links.lock().unwrap().get(&id).is_some_and(|l| !l.was_open.load(Ordering::SeqCst) && !l.relayed.swap(true, Ordering::SeqCst));
            if unopened {
                self.path(id, true);
            }
        }
    }

    /// The version `id` told says whether it is a phone.
    pub(super) fn heard_version(&self, id: PeerId, version: &str) {
        let phone = version.split_whitespace().skip(1).any(|w| w == protocol::relay::PHONE);
        let new = {
            let mut r = self.relay.lock().unwrap();
            if phone { r.phones.insert(id) } else { r.phones.remove(&id) }
        };
        if new && self.relay_limits(id).is_some() {
            self.path(id, true);
        }
    }

    pub(super) fn is_via(&self, id: PeerId) -> bool {
        self.relay.lock().unwrap().via.contains(&id)
    }

    /// For the link with `id` being made: None: a direct one; else the relay's addresses (empty:
    /// no login here, the other side's relay alone carries it).
    pub(super) fn relay_for(&self, id: PeerId) -> Option<Vec<String>> {
        let turn_first = {
            let r = self.relay.lock().unwrap();
            let lately = r.rules.as_ref().map(|x| waits(x).1).is_some_and(|max| r.no_use.get(&id).is_some_and(|t| t.elapsed() < max));
            r.allow().is_some() && r.rules.as_ref().is_some_and(|x| x.order == Order::TurnFirst) && !lately
        };
        if !turn_first && !self.is_via(id) {
            return None;
        }
        let ready = self.relay_ready();
        if !ready && !self.is_via(id) {
            return None;
        }
        let r = self.relay.lock().unwrap();
        Some(r.login.as_ref().filter(|_| ready).map(crate::ice::turn_urls).unwrap_or_default())
    }

    /// The link with `id` goes over the relay now, or not: its media's limits, and `on_path`.
    pub(super) fn path(&self, id: PeerId, relayed: bool) {
        let (allow, f) = {
            let r = self.relay.lock().unwrap();
            (relayed.then(|| r.allow_for(id)), r.on_path.clone())
        };
        self.media_peer(id).set_relay(allow);
        // On its own thread: called while a link is made, and it may end streams.
        if let Some(f) = f {
            std::thread::spawn(move || f(id, allow));
        }
    }

    /// What may go to `id`: None: anything (its link is direct, or there is none).
    pub fn relay_limits(&self, id: PeerId) -> Option<Allow> {
        // The link's own word, not its media's (`link::Peer::relay`), which moves a little later.
        let relayed = self.links.lock().unwrap().get(&id).is_some_and(|l| l.relayed.load(Ordering::SeqCst));
        relayed.then(|| self.relay.lock().unwrap().allow_for(id))
    }

    /// Who has a link open now, and whether our stream may go over it (not over a relay that
    /// takes none).
    pub fn stream_ways(&self) -> HashMap<PeerId, bool> {
        let open: Vec<PeerId> = self.links.lock().unwrap().iter().filter(|(_, l)| l.chat_open()).map(|(id, _)| *id).collect();
        open.into_iter().map(|id| (id, self.relay_limits(id).is_none_or(|a| a.stream))).collect()
    }

    /// A link with `id` broke that had been up: whether the next one goes over the relay at once.
    /// One that was on it, or a direct one found beside it lately.
    pub(super) fn relay_next(&self, id: PeerId, relayed: bool) -> bool {
        let again = {
            let mut r = self.relay.lock().unwrap();
            let Some(rules) = r.rules.clone() else { return false };
            let b = r.back.entry(id).or_default();
            let lately = b.returned.is_some_and(|t| t.elapsed() < waits(&rules).0);
            b.broke(&rules);
            b.due = None;
            if !relayed {
                b.quick = 0;
            }
            relayed || lately
        };
        again && self.relay_ready()
    }

    /// Neither a direct try nor a hole got through to `id`, and there is no relay to go over.
    pub(super) fn no_way(&self, id: PeerId) {
        let mut r = self.relay.lock().unwrap();
        if r.used_up() && r.missed.insert(id) {
            eprintln!("chat: no direct way to {id}, and the relay's traffic is used up");
        }
    }

    /// Members with no connection only because the relay's traffic is used up; until a link with
    /// them opens or the relay is back.
    pub fn relay_missed(&self) -> Vec<PeerId> {
        let open: Vec<PeerId> = self.links.lock().unwrap().iter().filter(|(_, l)| l.chat_open()).map(|(id, _)| *id).collect();
        let mut r = self.relay.lock().unwrap();
        r.missed.retain(|id| !open.contains(id));
        r.missed.iter().copied().collect()
    }

    pub(super) fn relay_gone(&self, id: PeerId) {
        let mut r = self.relay.lock().unwrap();
        r.missed.remove(&id);
        r.phones.remove(&id);
        r.via.remove(&id);
        r.no_use.remove(&id);
        r.back.remove(&id);
        r.can.remove(&id);
        r.pages.remove(&id);
    }

    /// Tells `id` that we can look for a direct way beside the relay; older versions drop it.
    /// Tests only: STREAMER_DEBUG_RELAY_NO_CAN: not told (as a version before it).
    pub(super) fn tell_back(&self, id: PeerId) {
        if std::env::var_os("STREAMER_DEBUG_RELAY_NO_CAN").is_none() {
            self.out(id).send("x-can", "punch");
        }
    }

    /// What `kind` from `id` says about it: "x-can", and any message of the relay's or of a trial.
    /// True: there is nothing more in it.
    pub(crate) fn note_back(&self, id: PeerId, kind: &str, payload: &str) -> bool {
        let said = kind == "x-can";
        if said || kind == "relay" || kind.starts_with("x-") {
            let mut r = self.relay.lock().unwrap();
            let can = r.can.entry(id).or_default();
            *can |= said && payload == "punch";
            if said && payload == "1" {
                r.pages.insert(id);
            }
        }
        said
    }

    /// Whether `id` is a browser.
    pub(crate) fn is_page(&self, id: PeerId) -> bool {
        self.relay.lock().unwrap().pages.contains(&id)
    }

    /// Whether a direct way to `id`, on the relay now, is looked for beside it.
    pub fn relay_looks(&self, id: PeerId) -> bool {
        let r = self.relay.lock().unwrap();
        r.can.contains_key(&id) && r.rules.as_ref().is_some_and(|x| x.order == Order::DirectFirst)
    }

    /// Whether `id` is one to whom the relay is offered last (`relay_due`) and that says nothing of
    /// the relay itself (versions before 0.6.0-beta.2).
    pub(super) fn knows_no_relay(&self, id: PeerId) -> bool {
        let r = self.relay.lock().unwrap();
        !r.can.contains_key(&id) && r.rules.as_ref().is_some_and(|x| x.order == Order::DirectFirst)
    }

    /// Whether the link with `id`, for which a punch came to nothing, goes over the relay now: at
    /// once where a direct way is looked for beside it, else (there is no way back while it holds)
    /// after DUE without a link, and after DUE since the relay did not work either.
    /// Asked again and again while punching, so a login is not waited for here: the other side's
    /// punch must be met in time.
    pub(super) fn relay_due(&self, id: PeerId) -> bool {
        self.ask_login();
        if !self.relay.lock().unwrap().ready() {
            return false;
        }
        let most = if self.needs_hole.lock().unwrap().contains(&id) { DUE_HOLE } else { DUE };
        let (turn_first, failed) = {
            let r = self.relay.lock().unwrap();
            (r.rules.as_ref().is_some_and(|x| x.order == Order::TurnFirst), r.no_use.get(&id).is_some_and(|t| t.elapsed() < most))
        };
        turn_first || self.relay_looks(id) || (!failed && self.down.lock().unwrap().get(&id).is_none_or(|t| t.elapsed() >= most))
    }

    /// Whether `l`, our link with `id` over the relay, did not open for them by their own word (a
    /// punch, or "again"). Not one just made: that word may be about
    /// the link before it.
    pub(super) fn relay_no_good(&self, id: PeerId, l: &Link) -> bool {
        l.relayed.load(Ordering::SeqCst) && !l.was_open.load(Ordering::SeqCst) && l.made.elapsed() >= AGAIN_AFTER && self.knows_no_relay(id)
    }

    /// A hole for the next link with `id` after all: it does not go over the relay.
    pub(super) fn not_via(&self, id: PeerId) {
        if self.relay.lock().unwrap().via.remove(&id) {
            self.out(id).send("relay", "0");
        }
    }

    // The way back.

    /// Each keepalive round: a trial for each pair long enough on the relay, the trials'
    /// keepalives, and trials nobody took let go.
    pub(super) fn tick_trials(&self) {
        let on: Vec<PeerId> = self.links.lock().unwrap().iter().filter(|(_, l)| l.offerer && l.relayed.load(Ordering::SeqCst) && l.chat_open()).map(|(id, _)| *id).collect();
        let mut start = vec![];
        {
            let mut r = self.relay.lock().unwrap();
            if let Some(rules) = r.rules.clone().filter(|x| x.order == Order::DirectFirst) {
                for id in on {
                    // One that cannot join it: the punch would only disturb their link.
                    let Some(punches) = r.can.get(&id).copied() else { continue };
                    let b = r.back.entry(id).or_default();
                    let wait = b.next(&rules, punches);
                    let due = *b.due.get_or_insert_with(|| Instant::now() + wait);
                    if !b.trying && Instant::now() >= due {
                        b.trying = true;
                        start.push(id);
                    }
                }
            }
        }
        for id in start {
            let me = self.me_weak.get().cloned().unwrap_or_default();
            std::thread::spawn(move || {
                let taken = me.upgrade().is_some_and(|c| c.try_direct(id));
                let Some(c) = me.upgrade() else { return };
                if !taken {
                    c.drop_trial(id);
                    c.out(id).send("x-end", "");
                }
                let mut r = c.relay.lock().unwrap();
                let b = r.back.entry(id).or_default();
                b.trying = false;
                b.due = None;
                b.quick = if taken { 0 } else { b.quick + 1 };
            });
        }
        let mut old = vec![];
        for (id, t) in self.trials.lock().unwrap().iter() {
            let l = &t.link;
            if l.made.elapsed() >= TRIAL_FOR {
                old.push(*id);
            } else if l.chat_open() && l.sent.lock().unwrap().elapsed() >= KEEPALIVE {
                *l.sent.lock().unwrap() = Instant::now();
                if let Some(ch) = l.chat.lock().unwrap().clone() {
                    ch.emit_by_name::<()>("send-string", &[&Some(KA)]);
                }
            }
        }
        for id in old {
            self.drop_trial(id);
        }
    }

    /// The link now with `id`, if it is up and on the relay.
    fn on_relay(&self, id: PeerId) -> Option<gst::Element> {
        self.links.lock().unwrap().get(&id).filter(|l| l.relayed.load(Ordering::SeqCst) && l.chat_open()).map(|l| l.webrtc.clone())
    }

    /// The offering side's try for a direct connection beside the relay's. True: taken.
    fn try_direct(&self, id: PeerId) -> bool {
        let Some(old) = self.on_relay(id) else { return false };
        let current = || !self.stopped.load(Ordering::SeqCst) && self.on_relay(id).as_ref() == Some(&old);
        eprintln!("chat: {id} is on the relay; trying a direct connection beside it");
        self.out(id).send("x-try", "");
        let started = Instant::now();
        let mut hole = self.trial_punch(id);
        if hole.is_some() && !self.puncher.wait_done(id, "chat", started, Duration::from_secs(8)) {
            hole = None;
        }
        // Without a hole too: a plain direct try costs nothing here.
        if !current() {
            return false;
        }
        if let Err(e) = self.add_trial(id, hole) {
            eprintln!("chat: no direct try with {id}: {e}");
            return false;
        }
        let made = Instant::now();
        let mut up: Option<Instant> = None;
        loop {
            std::thread::sleep(Duration::from_millis(200));
            if !current() {
                return false;
            }
            let good = {
                let t = self.trials.lock().unwrap();
                let Some(l) = t.get(&id).map(|t| &t.link) else {
                    eprintln!("chat: {id} gave up the direct try; the relay goes on");
                    return false;
                };
                l.chat_open() && l.bind.lock().unwrap().is_some() && l.heard.lock().unwrap().elapsed() < KEEPALIVE * 2
            };
            match (good, up) {
                (true, None) => up = Some(Instant::now()),
                (true, Some(t)) if t.elapsed() >= SETTLE => break,
                (true, _) => {}
                // Up and quiet again: not a connection to move to.
                (false, Some(_)) => {
                    eprintln!("chat: the direct try with {id} did not hold; the relay goes on");
                    return false;
                }
                (false, None) if made.elapsed() >= TRIAL_OPEN_WITHIN => {
                    eprintln!("chat: no direct connection with {id} yet; the relay goes on");
                    return false;
                }
                _ => {}
            }
        }
        self.adopt(id, true)
    }

    fn trial_punch(&self, id: PeerId) -> Option<Pinned> {
        if std::env::var_os("STREAMER_DEBUG_PUNCH_OFF").is_some() {
            return None;
        }
        self.puncher.punch(id, "chat").ok().flatten()
    }

    fn add_trial(&self, id: PeerId, hole: Option<Pinned>) -> Result<(), String> {
        self.drop_trial(id);
        let (link, _) = self.build(id, Some(hole))?;
        self.trials.lock().unwrap().insert(id, Trial { link, going: false });
        // Left the room meanwhile: `stop` may have looked before it was in.
        if self.stopped.load(Ordering::SeqCst) {
            self.drop_trial(id);
        }
        Ok(())
    }

    pub(super) fn drop_trial(&self, id: PeerId) {
        self.trial_holes.lock().unwrap().remove(&id);
        let t = self.trials.lock().unwrap().remove(&id);
        if let Some(t) = t {
            t.link.alive.store(false, Ordering::SeqCst);
            // Not waited for: this may be the thread the room's messages come on.
            std::thread::spawn(move || {
                t.link.stop();
                t.link.forget();
            });
        }
    }

    /// A trial's message ("x-" taken off).
    pub(super) fn handle_trial(&self, from: PeerId, kind: &str, payload: &str) {
        match kind {
            "try" => {
                if self.on_relay(from).is_none() {
                    self.out(from).send("x-end", "");
                    return;
                }
                let me = self.me_weak.get().cloned().unwrap_or_default();
                std::thread::spawn(move || {
                    let Some(c) = me.upgrade() else { return };
                    if let Some(h) = c.trial_punch(from) {
                        c.trial_holes.lock().unwrap().insert(from, (h, Instant::now()));
                        c.puncher.send_done(from, "chat");
                    }
                });
            }
            "offer" => {
                if self.on_relay(from).is_none() {
                    self.out(from).send("x-end", "");
                    return;
                }
                let hole = self.trial_holes.lock().unwrap().remove(&from).filter(|(_, at)| at.elapsed() < Duration::from_secs(15)).map(|(h, _)| h);
                if let Err(e) = self.add_trial(from, hole) {
                    eprintln!("chat: no direct try with {from}: {e}");
                    self.out(from).send("x-end", "");
                    return;
                }
                self.take_offer(from, payload, true);
            }
            "answer" => self.take_answer(from, payload, true),
            "ice" => {
                let w = self.trials.lock().unwrap().get(&from).map(|t| t.link.webrtc.clone());
                if let Some(w) = w {
                    crate::host::add_ice(&w, payload);
                }
            }
            "end" => self.drop_trial(from),
            _ => {}
        }
    }

    /// GO came on the trial with `id` (on webrtcbin's thread: taken on another).
    pub(super) fn go(&self, id: PeerId) {
        let me = self.me_weak.get().cloned().unwrap_or_default();
        std::thread::spawn(move || {
            if let Some(c) = me.upgrade() {
                c.adopt(id, false);
            }
        });
    }

    /// The trial with `id` becomes the pair's link; the relay's goes once the media has moved.
    fn adopt(&self, id: PeerId, tell: bool) -> bool {
        // The one in use says it is closed before the new one says it is open; nothing is sent
        // for the chat in between.
        let old = {
            let mut trials = self.trials.lock().unwrap();
            let Some(t) = trials.get_mut(&id).filter(|t| !t.going && t.link.chat_open()) else { return false };
            let links = self.links.lock().unwrap();
            let Some(l) = links.get(&id).filter(|l| l.relayed.load(Ordering::SeqCst) && !l.handled.swap(true, Ordering::SeqCst)) else { return false };
            t.going = true;
            (l.webrtc.clone(), l.alive.clone())
        };
        old.1.store(false, Ordering::SeqCst);
        let hook = self.on_link.lock().unwrap().clone();
        if let Some(f) = &hook {
            f(id, false);
        }
        let (new, (trial, alive), old_link) = {
            let mut trials = self.trials.lock().unwrap();
            let mut links = self.links.lock().unwrap();
            // The relay's link made anew, or the member gone, meanwhile: whoever did that goes on.
            if self.stopped.load(Ordering::SeqCst) || links.get(&id).is_none_or(|l| l.webrtc != old.0) {
                return false;
            }
            let Some(t) = trials.remove(&id) else {
                // Given up in that moment: the relay's link is made anew.
                drop((trials, links));
                if self.me < id {
                    self.reconnect(id);
                } else {
                    self.out(id).send("hi", "again");
                }
                return false;
            };
            *t.link.heard.lock().unwrap() = Instant::now();
            let kept = (t.link.webrtc.clone(), t.link.media.clone(), t.link.hole.is_some(), t.link.proven.clone(), t.link.chat.lock().unwrap().clone());
            (kept, (t.link.trial.clone(), t.link.alive.clone()), links.insert(id, t.link))
        };
        let (webrtc, media, on_hole, proven, chat) = new;
        {
            let mut r = self.relay.lock().unwrap();
            r.via.remove(&id);
            let b = r.back.entry(id).or_default();
            b.returned = Some(Instant::now());
            b.due = None;
        }
        eprintln!("chat: {id} is reached directly again; leaving the relay");
        if let (true, Some(ch)) = (tell, chat) {
            ch.emit_by_name::<()>("send-string", &[&Some(GO)]);
        }
        // Asked for again: one set since the old link was closed was not told of this one.
        self.tell_open(id, &alive);
        // Its chat frames wait for this (`Hooks::trial`).
        trial.store(false, Ordering::SeqCst);
        let Some(old_link) = old_link else { return true };
        let me = self.me_weak.get().cloned().unwrap_or_default();
        let peer = self.media_peer(id);
        std::thread::spawn(move || {
            // Our media stays on the relay's link until the other side proved itself on this one.
            let since = Instant::now();
            let here = |c: &ChatLinks| c.links.lock().unwrap().get(&id).is_some_and(|l| l.webrtc == webrtc);
            let ok = loop {
                let Some(c) = me.upgrade().filter(|c| !c.stopped.load(Ordering::SeqCst) && here(c)) else { break false };
                if proven.load(Ordering::SeqCst) || since.elapsed() >= PROOF_WAIT {
                    break true;
                }
                drop(c);
                std::thread::sleep(Duration::from_millis(20));
            };
            if ok {
                peer.attach(&webrtc, &media, on_hole, proven);
                match me.upgrade() {
                    // Made anew in that moment: the newer one's.
                    Some(c) if !here(&c) => peer.detach(&webrtc),
                    Some(c) => c.path(id, false),
                    None => {}
                }
                std::thread::sleep(OLD_LINK_FOR);
            }
            peer.detach(&old_link.webrtc);
            old_link.stop();
            old_link.forget();
            eprintln!("chat: the relay's link with {id} closed");
        });
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rules(order: Order) -> Rules {
        Rules { order, retry_secs: 600, retry_max_secs: 3600, allow: Allow { chat: true, voice: true, max_file: 50_000_000, ..Allow::default() }, ..Rules::default() }
    }

    fn login(ends: Option<u64>) -> Login {
        Login { urls: vec!["turn:192.0.2.1:3478?transport=udp".into()], username: "u".into(), credential: "c".into(), ends }
    }

    struct Quiet;
    impl Outbox for Quiet {
        fn send(&self, _: &str, _: &str) {}
    }

    fn links() -> Arc<ChatLinks> {
        ChatLinks::new(1, IceConfig { stun: None, ..Default::default() }, Puncher::new(Arc::new(|_, _, _| {})), |_| Arc::new(Quiet))
    }

    /// 10, 30, 60, 60 minutes while the direct connection keeps breaking; one that held for the
    /// first wait starts over.
    #[test]
    fn a_direct_connection_that_keeps_breaking_is_tried_less_often() {
        let r = rules(Order::DirectFirst);
        let mut b = Back::default();
        let mut got = vec![];
        for _ in 0..3 {
            b.returned = Some(Instant::now());
            b.broke(&r);
            got.push(b.wait.map(|w| w.as_secs() / 60));
        }
        assert_eq!(got, [Some(10), Some(30), Some(60)]);
        // A break of the relay itself changes nothing.
        b.broke(&r);
        assert_eq!(b.wait, Some(Duration::from_secs(3600)));
        let mut short = r.clone();
        short.retry_max_secs = 0;
        short.retry_secs = 0;
        b.returned = Instant::now().checked_sub(Duration::from_secs(5));
        b.broke(&short);
        assert_eq!(b.wait, None);
    }

    /// On the relay: soon and then every ten minutes, without end; without the quick ones for a
    /// pair that cannot punch, or that keeps breaking.
    #[test]
    fn a_direct_way_is_tried_soon_and_then_always() {
        let r = rules(Order::DirectFirst);
        let mut b = Back::default();
        let mut got = vec![];
        for n in 0..7 {
            b.quick = n;
            got.push(b.next(&r, true).as_secs());
        }
        assert_eq!(got, [3, 15, 30, 60, 600, 600, 600]);
        b.quick = 0;
        assert_eq!(b.next(&r, false).as_secs(), 600);
        b.returned = Some(Instant::now());
        b.broke(&r);
        assert_eq!(b.next(&r, true).as_secs(), 600);
        // Held for the first wait: quick again.
        let mut short = r.clone();
        (short.retry_secs, b.returned) = (5, Instant::now().checked_sub(Duration::from_secs(5)));
        b.broke(&short);
        assert_eq!(b.next(&short, true).as_secs(), 3);
    }

    /// The relay at once with a member that looks for a direct way beside it; with one that does
    /// not (0.6.0-beta.1) only after DUE, or DUE_HOLE for a pair that had a hole.
    #[test]
    fn punching_goes_on_longer_with_who_cannot_come_back() {
        let c = links();
        assert!(!c.relay_due(4), "no relay here");
        c.relay_told(Some(rules(Order::DirectFirst)), Some(login(None)));
        let since = |secs| c.down.lock().unwrap().insert(4, Instant::now().checked_sub(Duration::from_secs(secs)).unwrap());
        since(15);
        assert!(!c.relay_due(4) && !c.relay_looks(4));
        since(21);
        assert!(c.relay_due(4));
        c.needs_hole.lock().unwrap().insert(4);
        assert!(!c.relay_due(4));
        since(41);
        assert!(c.relay_due(4));
        // It did not open over the relay either: holes again, for as long as before.
        c.go_via(4, true);
        c.go_via(4, false);
        assert!(!c.relay_due(4), "the relay again at once, and no punch met in between");
        c.relay.lock().unwrap().no_use.insert(4, Instant::now().checked_sub(DUE_HOLE).unwrap());
        assert!(c.relay_due(4));
        c.go_via(4, false);
        since(1);
        assert!(c.note_back(4, "x-can", "punch"));
        assert!(c.relay_due(4) && c.relay_looks(4));
        c.relay_gone(4);
        assert!(!c.relay_looks(4));
        assert!(!c.note_back(4, "relay", "1") && c.relay_looks(4), "who speaks of the relay knows it");
        c.relay_told(Some(rules(Order::TurnFirst)), None);
        assert!(!c.relay_looks(4) && c.relay_due(4), "turn first: no way back, and no waiting");
        c.stop();
    }

    /// Direct first: a link goes over the relay only once told so; turn first: at once, but not
    /// where the relay did not work lately. Nothing allowed: never.
    #[test]
    fn which_links_go_over_the_relay() {
        let c = links();
        assert_eq!(c.relay_for(4), None, "no relay here");
        c.go_via(4, true);
        c.relay_told(Some(rules(Order::DirectFirst)), Some(login(None)));
        assert_eq!(c.relay_for(5), None);
        assert_eq!(c.relay_for(4).map(|u| u.len()), Some(1));
        c.go_via(4, false);
        assert_eq!(c.relay_for(4), None);
        c.relay_told(Some(rules(Order::TurnFirst)), None);
        assert_eq!(c.relay_for(5).map(|u| u.len()), Some(1), "the login is kept");
        assert_eq!(c.relay_for(4), None);
        c.go_via(5, true);
        c.relay_told(Some(Rules::default()), None);
        assert_eq!(c.relay_for(5), None);
        c.stop();
    }

    /// The month's traffic runs out: whoever is on the relay leaves it and the user hears; a level
    /// that did not get worse, or with nobody on the relay, is no news.
    #[test]
    fn links_leave_a_relay_that_is_off() {
        gst::init().unwrap();
        let c = links();
        let at = |level: Level, stream: bool| Some(Rules { level, allow: Allow { stream, ..rules(Order::DirectFirst).allow }, ..rules(Order::DirectFirst) });
        c.relay_told(at(Level::Normal, true), Some(login(None)));
        assert_eq!(c.relay_told(at(Level::Warn, true), None), None, "nobody is on it");
        c.relay_told(at(Level::Normal, true), None);
        c.go_via(4, true);
        c.connect(4);
        let on = |c: &ChatLinks| c.relay_limits(4).is_some();
        assert!(on(&c));
        let first = c.links.lock().unwrap().get(&4).map(|l| l.webrtc.clone()).unwrap();
        assert!(first.property_value("ice-transport-policy").transform::<String>().unwrap().get::<String>().unwrap().ends_with("RELAY"));
        let peer = c.media_peer(4);
        assert!(peer.allows(crate::link::Route::Video));
        // Nearly out: streams go no more, the voice does; said once.
        assert_eq!(c.relay_told(at(Level::Limited, false), None), Some(Level::Limited));
        assert_eq!(c.relay_told(at(Level::Limited, false), None), None);
        assert!(!peer.allows(crate::link::Route::Video) && !peer.allows(crate::link::Route::Sound) && peer.allows(crate::link::Route::Voice));
        assert_eq!(c.relay_told(Some(Rules { level: Level::Off, ..Rules::default() }), None), Some(Level::Off));
        let t = Instant::now();
        let direct = |c: &ChatLinks| c.links.lock().unwrap().get(&4).is_some_and(|l| !l.relayed.load(Ordering::SeqCst));
        while !direct(&c) && t.elapsed() < Duration::from_secs(10) {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(direct(&c), "a direct link instead");
        assert!(peer.allows(crate::link::Route::Video), "a direct link takes everything");
        c.stop();
    }

    /// Streams to phones only: to one that says it is a phone, at most at the rate told, and to
    /// nobody else on the relay. Said before or after its link is there; over when the server says
    /// so, or on a direct link.
    #[test]
    fn a_phone_gets_a_small_stream_over_the_relay() {
        gst::init().unwrap();
        let c = links();
        let told = |phone_kbit: u32| {
            let r = rules(Order::DirectFirst);
            c.relay_told(Some(Rules { allow: Allow { phone_kbit, ..r.allow }, ..r }), Some(login(None)));
        };
        told(4000);
        c.on_message(4, "v", "2 phone");
        for id in [4, 5] {
            c.go_via(id, true);
            c.connect(id);
        }
        let video = |id| (c.media_peer(id).allows(crate::link::Route::Video), c.media_peer(id).stream_most());
        assert_eq!((video(4), video(5)), ((true, Some(4000)), (false, None)));
        assert!(c.relay_limits(4).unwrap().stream && !c.relay_limits(5).unwrap().stream);
        c.on_message(5, "v", "2 phone");
        assert_eq!(video(5), (true, Some(4000)));
        c.on_message(5, "v", "2");
        assert_eq!(video(5), (false, None));
        told(0);
        assert_eq!(video(4), (false, None));
        told(2000);
        assert_eq!(video(4), (true, Some(2000)));
        c.path(4, false);
        assert_eq!(video(4), (true, None), "a direct link takes everything");
        c.relay_gone(4);
        assert!(c.relay.lock().unwrap().phones.is_empty());
        c.stop();
    }

    /// Leaving the room while a direct link is tried beside the relay's: it hung for good.
    #[test]
    fn leaving_the_room_ends_a_try() {
        gst::init().unwrap();
        let c = links();
        c.add_trial(4, None).unwrap();
        assert!(c.trials.lock().unwrap().contains_key(&4));
        let (tx, rx) = std::sync::mpsc::channel();
        let left = c.clone();
        std::thread::spawn(move || {
            left.stop();
            let _ = tx.send(());
        });
        assert!(rx.recv_timeout(Duration::from_secs(10)).is_ok(), "stop hangs");
        assert!(c.trials.lock().unwrap().is_empty());
    }

    /// No login to be had: whoever waits for one goes on at once, and the punching never waits.
    #[test]
    fn a_refused_login_is_not_waited_for() {
        let c = links();
        let weak = Arc::downgrade(&c);
        c.use_relay(Some(rules(Order::DirectFirst)), || {});
        let t = Instant::now();
        assert!(!c.relay_due(4));
        assert!(t.elapsed() < Duration::from_secs(1), "the punching waited");
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(200));
            weak.upgrade().unwrap().relay_refused();
        });
        assert!(!c.relay_ready());
        assert!(t.elapsed() < Duration::from_secs(2), "waited on after the refusal");
        c.relay_told(Some(rules(Order::DirectFirst)), Some(login(None)));
        assert!(c.relay_ready());
        c.stop();
    }

    /// A stream starts unless everyone connected is on a relay that takes none.
    #[test]
    fn when_a_stream_would_reach_nobody() {
        let (yes, no) = (Some(true), Some(false));
        for (ways, nobody) in [(vec![], false), (vec![None], false), (vec![no], true), (vec![no, None], true), (vec![no, no], true), (vec![no, yes], false), (vec![yes, no], false), (vec![yes], false)] {
            assert_eq!(nobody_to_stream(ways.clone()), nobody, "{ways:?}");
        }
    }

    /// The month's traffic is used up and nothing direct works: the member is named until the relay
    /// is back. Asked for even so, or the server would not tell us that it is. A relay that takes
    /// nothing by its ordinary rules, or none at all, is no reason to name anyone.
    #[test]
    fn who_waits_for_a_relay_that_is_used_up() {
        let c = links();
        c.no_way(4);
        assert!(c.relay_missed().is_empty(), "no relay here");
        c.relay_told(Some(rules(Order::DirectFirst)), None);
        c.no_way(4);
        c.relay_told(Some(Rules::default()), None);
        c.no_way(4);
        assert!(c.relay_missed().is_empty());
        let asked = Arc::new(std::sync::atomic::AtomicU32::new(0));
        let n = asked.clone();
        c.use_relay(Some(Rules { level: Level::Off, ..Rules::default() }), move || {
            n.fetch_add(1, Ordering::SeqCst);
        });
        assert!(!c.relay_ready());
        assert_eq!(asked.load(Ordering::SeqCst), 1);
        c.no_way(4);
        c.no_way(5);
        c.relay_gone(5);
        assert_eq!(c.relay_missed(), [4]);
        c.relay_told(Some(rules(Order::DirectFirst)), None);
        assert!(c.relay_missed().is_empty(), "the relay is back");
        c.stop();
    }

    /// The login is asked for once in a while, not again while a good one is here; one that ends
    /// soon is not good. Asked for and not come: no relay.
    #[test]
    fn a_login_is_asked_for_when_needed() {
        let c = links();
        let asked = Arc::new(std::sync::atomic::AtomicU32::new(0));
        let n = asked.clone();
        c.use_relay(Some(rules(Order::DirectFirst)), move || {
            n.fetch_add(1, Ordering::SeqCst);
        });
        assert_eq!(asked.load(Ordering::SeqCst), 0, "not before it is needed");
        c.ask_login();
        c.ask_login();
        assert_eq!(asked.load(Ordering::SeqCst), 1);
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
        c.relay_told(Some(rules(Order::DirectFirst)), Some(login(Some(now + 30))));
        assert!(!c.relay.lock().unwrap().ready());
        c.relay_told(Some(rules(Order::DirectFirst)), Some(login(Some(now + 3600))));
        assert!(c.relay_ready());
        c.stop();
    }
}
