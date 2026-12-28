//! One person with one profile on a PC and a phone (`chat::Engine::devices`). The two meet in a
//! room of their own on the same server (`chat::handover::devices_room`), whichever rooms each
//! is in: there they give each other the chats' history and say which of them is in voice or
//! watching. The last to start stays; the other leaves and says why. Only for who has ever given
//! or taken a profile: nobody else opens a second place on the server.

use crate::{chats, state_load, state_update, App};
use media::session::{Event, Session};
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, Once, Weak};
use std::time::{Duration, Instant};

/// Set once the profile went to another device or came from one.
const STATE: &str = "devices";
/// The name in that room: who it is, only the key says.
const NAME: &str = "device";
const FIRST_RETRY: Duration = Duration::from_secs(10);
const LAST_RETRY: Duration = Duration::from_secs(600);

/// This profile is on another device too, from now on.
pub fn mark() {
    if on() {
        return;
    }
    state_update(|st| {
        st.insert(STATE.into(), true.into());
    });
}

fn on() -> bool {
    state_load().get(STATE).and_then(|v| v.as_bool()).unwrap_or(false)
}

/// Whether `room` is the one our devices meet in: no room to show.
pub(crate) fn is_ours(room: &str) -> bool {
    MEETING.lock().unwrap().values().any(|m| m.room == room)
}

/// The place in the devices' room on one server.
struct Meeting {
    room: String,
    session: Option<Arc<Session>>,
    /// The session's connection is gone for good (`Event::Lost`): `Session::left` does not say it.
    lost: Arc<AtomicBool>,
    /// Not tried again before; the wait after the next failure.
    next: Instant,
    wait: Duration,
}

static MEETING: Mutex<std::collections::BTreeMap<String, Meeting>> = Mutex::new(std::collections::BTreeMap::new());

/// Since when we are in voice or watching (ms).
static BUSY: Mutex<Option<i64>> = Mutex::new(None);

/// When what is brought back now was lost (ms, `coming_back`).
static LOST: Mutex<Option<i64>> = Mutex::new(None);

/// Voice or watching is brought back by itself, with nobody asked (`come_back`): it counts from
/// when it was `lost`, so what the person started on another device meanwhile stays. None: it
/// did not come back.
pub(crate) fn coming_back(lost: Option<i64>) {
    *LOST.lock().unwrap() = lost;
}

/// Since when we are busy, being so now or not: from `lost` when that came back by itself.
fn begun(before: Option<i64>, busy: bool, lost: &mut Option<i64>, now: i64) -> Option<i64> {
    // Taken by whatever begins next, and by nothing after it.
    busy.then(|| lost.take().filter(|_| before.is_none()).or(before).unwrap_or(now))
}

/// Looks after it all on a thread of its own.
pub(crate) fn start(app: &Arc<App>) {
    static STARTED: Once = Once::new();
    let app = Arc::downgrade(app);
    STARTED.call_once(|| {
        let spawned = std::thread::Builder::new().name("devices".into()).spawn(move || run(app));
        if let Err(e) = spawned {
            eprintln!("devices: no thread: {e}");
        }
    });
}

fn run(app: Weak<App>) {
    let (mut n, mut used) = (0u32, false);
    loop {
        std::thread::sleep(Duration::from_secs(1));
        let Some(app) = app.upgrade() else { return };
        tell_busy(&app);
        look(&app);
        crate::hidden::tend(&app);
        // The state file is read now and then only.
        if n % 10 == 0 {
            used = used || on();
            if used && !app.quitting.load(std::sync::atomic::Ordering::SeqCst) {
                meet(&app);
            }
        }
        n = n.wrapping_add(1);
    }
}

pub(crate) fn sessions(app: &App) -> Vec<Arc<Session>> {
    let mut all: Vec<Arc<Session>> = app.background.lock().unwrap().iter().map(|(_, s)| s.clone()).collect();
    all.extend(app.session.lock().unwrap().clone());
    all
}

fn tell_busy(app: &Arc<App>) {
    let now = busy(app);
    let (since, by_hand) = {
        let (mut b, mut lost) = (BUSY.lock().unwrap(), LOST.lock().unwrap());
        let begins = now && b.is_none();
        let was = *lost;
        *b = begun(*b, now, &mut lost, chat::now_ms());
        // Something else is coming back still: it counts from then too.
        if crate::come_back::starting(app) {
            *lost = was;
        }
        (*b, begins.then_some(was.is_none()))
    };
    // Another device spoke up while this was coming back. (What it says from here on meets
    // `BUSY`, in `on_busy`.)
    if by_hand == Some(false) && elsewhere(app).is_some() {
        return leave_here(app.clone());
    }
    // "Just now" once: a room joined later is told since when.
    chats::set_busy(since, by_hand == Some(true));
}

/// Whether we are in voice or watching.
pub(crate) fn busy(app: &App) -> bool {
    sessions(app).iter().any(|s| s.voice().is_some() || !s.watching().is_empty())
}

/// Whether we leave, when another device says since when it is in voice or watching: it started
/// just now, or both did while they had no link and it was later.
fn yields(ours: Option<i64>, theirs: Option<i64>, now: bool) -> bool {
    matches!((ours, theirs), (Some(o), Some(t)) if now || t > o)
}

/// Another device of ours says since when it is in voice or watching.
pub(crate) fn on_busy(since: Option<i64>, now: bool) {
    if !yields(*BUSY.lock().unwrap(), since, now) {
        return;
    }
    if let Some(app) = crate::dm_direct::app() {
        leave_here(app);
    }
}

/// Voice and watching end here: they go on at another device of ours.
fn leave_here(app: Arc<App>) {
    // Off the caller's thread: voice and streams take a moment to stop.
    std::thread::spawn(move || {
        eprintln!("devices: voice or watching started on another device of ours; leaving them here");
        let watched = sessions(&app).into_iter().flat_map(|s| s.watching().iter().map(|w| w.streamer).collect::<Vec<_>>().into_iter().map(move |id| (s.clone(), id)));
        for (s, id) in watched {
            crate::come_back::unwatched(&app, id);
            s.unwatch(id);
        }
        let _ = crate::leave_voice(&app).recv();
        {
            let (mut b, mut lost) = (BUSY.lock().unwrap(), LOST.lock().unwrap());
            // Something else may still be coming back (`come_back`), or just did: it gives way too.
            // (`tell_busy` may have seen us idle already, and taken `BUSY`.)
            *lost = b.take().or(*lost).filter(|_| crate::come_back::starting(&app) || busy(&app));
        }
        chats::set_busy(None, true);
        app.notify("other_device".into());
    });
}

/// What voice or watching here would end on another device of ours (`yields`). A stream it leads
/// goes on.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Elsewhere {
    Voice,
    /// Watching, or voice in a room that is not open here.
    Some,
}

/// Our other devices that said they are in voice or watching: (the room we meet in, their id
/// there).
#[derive(Default)]
struct Others(std::collections::BTreeSet<(String, u64)>);

impl Others {
    fn heard(&mut self, room: &str, peer: u64, busy: bool) {
        if busy {
            self.0.insert((room.to_string(), peer));
        } else {
            self.0.remove(&(room.to_string(), peer));
        }
    }

    /// Whether one of them is there still; `here`: a room's devices we have a link with.
    fn any(&mut self, here: impl Fn(&str) -> Vec<u64>) -> bool {
        self.0.retain(|(room, peer)| here(room).contains(peer));
        !self.0.is_empty()
    }
}

static OTHERS: Mutex<Others> = Mutex::new(Others(std::collections::BTreeSet::new()));

/// Another device of ours in `room` says whether it is in voice or watching.
pub(crate) fn heard(room: &str, peer: u64, busy: bool) {
    OTHERS.lock().unwrap().heard(room, peer, busy);
}

/// Asked of the person before voice or watching starts here by their hand. Of a device we have
/// no link with nothing is known.
pub fn elsewhere(app: &App) -> Option<Elsewhere> {
    let voice = sessions(app).iter().any(|s| {
        let ours = chats::our_devices(&s.room);
        s.voice_members().iter().any(|id| ours.contains(id))
    });
    let busy = OTHERS.lock().unwrap().any(chats::our_devices);
    if voice {
        Some(Elsewhere::Voice)
    } else {
        busy.then_some(Elsewhere::Some)
    }
}

/// The servers we are in a room on now (a place's key is "server|room|name").
fn servers(app: &App) -> Vec<String> {
    let mut keys: Vec<String> = app.background.lock().unwrap().iter().map(|(k, _)| k.clone()).collect();
    keys.extend(app.joined.lock().unwrap().clone());
    let mut out: Vec<String> = keys.iter().filter_map(|k| k.split('|').next()).filter(|s| !s.is_empty()).map(String::from).collect();
    out.sort();
    out.dedup();
    out
}

/// The codes of our rooms on `server`, open or saved: what opens the devices' room and a new
/// phone's there (`protocol::service`).
pub(crate) fn rooms_on(app: &App, server: &str) -> Vec<String> {
    let mut keys: Vec<String> = app.background.lock().unwrap().iter().map(|(k, _)| k.clone()).collect();
    keys.extend(app.joined.lock().unwrap().clone());
    keys.extend(app.kept.lock().unwrap().iter().map(|k| k.key()));
    rooms_in(&keys, server)
}

/// Of places' keys ("server|room|name").
fn rooms_in(keys: &[String], server: &str) -> Vec<String> {
    let mut out: Vec<String> = keys.iter().filter_map(|k| k.strip_prefix(server)?.strip_prefix('|')?.split('|').next()).map(String::from).collect();
    out.sort();
    out.dedup();
    out
}

/// Keeps a place in the devices' room on each server we are on.
fn meet(app: &App) {
    let Some(room) = chats::devices_room() else { return };
    let servers = servers(app);
    let mut gone = vec![];
    let mut join = vec![];
    {
        let mut all = MEETING.lock().unwrap();
        let old: Vec<String> = all.keys().filter(|s| !servers.contains(s)).cloned().collect();
        gone.extend(old.iter().filter_map(|s| all.remove(s)?.session));
        for server in servers {
            let m = all.entry(server.clone()).or_insert_with(|| Meeting { room: room.clone(), session: None, lost: Default::default(), next: Instant::now(), wait: FIRST_RETRY });
            if m.session.as_ref().is_some_and(|s| s.left() || m.lost.load(Ordering::SeqCst)) {
                gone.extend(m.session.take());
            }
            if m.session.is_none() && Instant::now() >= m.next {
                // Before the join: `is_ours` holds from its first event on.
                m.next = Instant::now() + m.wait;
                m.wait = (m.wait * 2).min(LAST_RETRY);
                join.push(server);
            }
        }
    }
    gone.iter().for_each(|s| s.leave());
    for server in join {
        match Session::join_service(&server, &room, NAME, rooms_on(app, &server)) {
            Ok((s, events)) => {
                chats::attach(&s, NAME);
                // Read so that they do not pile up, too.
                let lost = Arc::new(AtomicBool::new(false));
                let end = lost.clone();
                std::thread::spawn(move || {
                    if events.iter().any(|e| matches!(e, Event::Lost)) {
                        end.store(true, Ordering::SeqCst);
                    }
                    events.iter().for_each(drop);
                });
                let mut all = MEETING.lock().unwrap();
                if let Some(m) = all.get_mut(&server) {
                    (m.session, m.lost) = (Some(s), lost);
                    (m.next, m.wait) = (Instant::now() + FIRST_RETRY, FIRST_RETRY);
                }
            }
            // One that opens only its owner's rooms and is older than this, or none now.
            Err(e) => eprintln!("devices: no room for our devices on this server: {e}"),
        }
    }
}

/// Our places there are given up (quitting).
pub(crate) fn leave() {
    let all = std::mem::take(&mut *MEETING.lock().unwrap());
    all.into_values().filter_map(|m| m.session).for_each(|s| s.leave());
}

/// What a member signed to say who they are (`chat::Engine::sign_member`), and the name shown for it.
#[derive(Clone, PartialEq, Debug)]
pub(crate) struct Signed {
    pub id: u64,
    pub name: String,
    pub sig: String,
}

/// Who has proven their key in a room, by the member's id: (name, key). A link that broke says
/// nothing of the key any more, while the server keeps a lost member's place for 20 s (a phone
/// whose app was closed): it is the same person until they have left, or go by another name.
#[derive(Default)]
struct Known {
    proven: HashMap<u64, (String, String)>,
    /// Those checked of the ones who only signed, and whose key it is, when it is a known one.
    signed: HashMap<u64, (Signed, Option<String>)>,
    /// The keys proven when the signatures were last looked at: with a new one, those that were
    /// of nobody known are checked again.
    with: std::collections::BTreeSet<String>,
}

impl Known {
    /// The members now, who of them is proven now and what they signed; gives what is to be
    /// checked (`checked`).
    fn look(&mut self, members: &[(u64, String)], proven: HashMap<u64, String>, sigs: &HashMap<u64, String>) -> Vec<Signed> {
        let here = |id: &u64, name: &String| members.iter().any(|(i, n)| i == id && n == name);
        self.proven.retain(|id, (name, _)| here(id, name));
        for (id, key) in proven {
            if let Some((_, name)) = members.iter().find(|(i, _)| *i == id) {
                self.proven.insert(id, (name.clone(), key));
            }
        }
        let with = self.proven.values().map(|(_, key)| key.clone()).collect();
        let new_key = self.with != with;
        self.with = with;
        self.signed.retain(|id, (s, key)| here(id, &s.name) && sigs.get(id) == Some(&s.sig) && (key.is_some() || !new_key));
        members
            .iter()
            .filter(|(id, _)| !self.proven.contains_key(id) && !self.signed.contains_key(id))
            .filter_map(|(id, name)| Some(Signed { id: *id, name: name.clone(), sig: sigs.get(id)?.clone() }))
            .collect()
    }

    fn checked(&mut self, of: Vec<(Signed, Option<String>)>) {
        self.signed.extend(of.into_iter().map(|(s, key)| (s.id, (s, key))));
    }

    /// Everyone's key known: what a link proved goes before what was signed.
    fn keys(&self) -> HashMap<u64, String> {
        let signed = self.signed.iter().filter_map(|(id, (_, key))| Some((*id, key.clone()?)));
        signed.chain(self.proven.iter().map(|(id, (_, key))| (*id, key.clone()))).collect()
    }
}

/// By room.
static KNOWN: Mutex<std::collections::BTreeMap<String, Known>> = Mutex::new(std::collections::BTreeMap::new());

/// The key of each member of the session's room who has proven it, or signed with one we know,
/// and who of them has proven it on a link: for what is shown only, it lets nobody in. Reads no
/// store (the window asks): a signature counts once `look` has checked it.
pub(crate) fn keys(s: &Session) -> (HashMap<u64, String>, HashSet<u64>) {
    let (members, proven, sigs) = now(s);
    let mut all = KNOWN.lock().unwrap();
    let known = all.entry(s.room.clone()).or_default();
    // What is to be checked is found again by `check`.
    known.look(&members, proven, &sigs);
    (known.keys(), known.proven.keys().copied().collect())
}

type Now = (Vec<(u64, String)>, HashMap<u64, String>, HashMap<u64, String>);

/// The members of the session's room, the keys proven there and what was signed.
fn now(s: &Session) -> Now {
    let members: Vec<_> = s.peers().into_iter().map(|p| (p.id, p.name)).collect();
    let proven = chats::keys_in(&s.room);
    let mut sigs = s.signed_peers();
    chats::held_in(&s.room).iter().for_each(|id| drop(sigs.remove(id)));
    (members, proven, sigs)
}

/// Checks what members of the session's room signed. Reads the store: never for the window.
fn check(s: &Session) {
    let (members, proven, sigs) = now(s);
    let (said, with) = {
        let mut all = KNOWN.lock().unwrap();
        let known = all.entry(s.room.clone()).or_default();
        (known.look(&members, proven, &sigs), known.with.clone())
    };
    // The engine is asked outside the lock.
    let checked = if said.is_empty() { None } else { chats::signed_in(&s.room, s.id, said) };
    let mut all = KNOWN.lock().unwrap();
    let known = all.entry(s.room.clone()).or_default();
    // A key proven meanwhile may be theirs: checked anew at the next look.
    if known.with == with {
        known.checked(checked.unwrap_or_default());
    }
}

/// The key of a member of `room` who is not another device of ours (`keys`).
pub fn person(room: &str, id: u64) -> Option<String> {
    KNOWN.lock().unwrap().get(room)?.keys().remove(&id).filter(|k| chats::my_key().as_ref() != Some(k))
}

/// As `person`, for how they are heard here: also one held for the user (`chats::held_keys`) and
/// one whose link has just proven the key. Without it, a volume or mute set for someone held
/// would be kept under a name they may share with a friend.
pub fn heard_as(room: &str, id: u64) -> Option<String> {
    let just_proven = || chats::keys_in(room).remove(&id);
    let held = || chats::held_keys().into_iter().find(|h| h.room == room && h.peer == id).map(|h| h.key);
    person(room, id).or_else(just_proven).or_else(held).filter(|k| chats::my_key().as_ref() != Some(k))
}

/// Keeps `keys` of every room we are in, the ones in the background too.
fn look(app: &App) {
    let all = sessions(app);
    KNOWN.lock().unwrap().retain(|room, _| all.iter().any(|s| s.room == *room));
    all.iter().for_each(|s| check(s));
}

/// Whether a member may be another device of ours whose key is not here yet: by our name. It
/// may be a stranger as well, so it is shown, only not as one more of us.
pub(crate) fn may_be_ours(me: &str, id: u64, name: &str, keys: &HashMap<u64, String>, no_link: bool) -> bool {
    no_link && name == me && !keys.contains_key(&id)
}

/// Members to leave out of a list: of one person's devices (`keys`: each member's proven key)
/// those with nothing going on, but one. `on`: we, or one that speaks, streams or is watched;
/// `here`: at the device. One we have a link with (`linked`) stays before one that only signed:
/// what can be done with a person (their pictures, a direct connection) goes over that link.
pub(crate) fn doubles(members: &[(u64, bool, bool)], keys: &HashMap<u64, String>, linked: &HashSet<u64>) -> Vec<u64> {
    let mut by_key: HashMap<&str, Vec<&(u64, bool, bool)>> = HashMap::new();
    for m in members {
        if let Some(k) = keys.get(&m.0) {
            by_key.entry(k).or_default().push(m);
        }
    }
    let mut out = vec![];
    for mut of in by_key.into_values().filter(|v| v.len() > 1) {
        of.sort_by_key(|(id, on, here)| (!on, !linked.contains(id), !here, *id));
        out.extend(of.iter().skip(1).filter(|(_, on, _)| !on).map(|m| m.0));
    }
    out
}

/// The members whose person is at one of their devices here: none of them is shown as away
/// (the device in the list may be another one).
pub(crate) fn at_hand(members: &[(u64, bool, bool)], keys: &HashMap<u64, String>) -> HashSet<u64> {
    let here: HashSet<&String> = members.iter().filter(|(_, _, here)| *here).filter_map(|(id, _, _)| keys.get(id)).collect();
    keys.iter().filter(|(_, k)| here.contains(k)).map(|(id, _)| *id).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_last_to_start_stays() {
        assert!(yields(Some(9), Some(5), true), "started just now, whatever its clock says");
        assert!(yields(Some(5), Some(9), false));
        assert!(!yields(Some(9), Some(5), false));
        assert!(!yields(None, Some(5), true) && !yields(Some(5), None, true));
    }

    #[test]
    fn what_comes_back_by_itself_leaves_the_other_device_alone() {
        let mut lost = Some(5);
        let ours = begun(None, true, &mut lost, 20);
        assert_eq!((ours, lost), (Some(5), None));
        assert!(yields(ours, Some(9), false) && !yields(Some(9), ours, false), "begun there meanwhile");
        assert_eq!(begun(ours, true, &mut lost, 30), Some(5));
        assert_eq!(begun(ours, false, &mut lost, 30), None);
        assert_eq!(begun(None, true, &mut lost, 30), Some(30), "by hand");
    }

    #[test]
    fn a_device_is_asked_of_while_it_is_busy_and_there() {
        let mut o = Others::default();
        let here = |room: &str| if room == "A" { vec![1, 2] } else { vec![] };
        assert!(!o.any(here), "nobody said a thing");
        o.heard("A", 1, true);
        assert!(o.any(here));
        o.heard("A", 1, false);
        assert!(!o.any(here), "it left voice");
        o.heard("A", 3, true);
        o.heard("B", 1, true);
        assert!(!o.any(here), "gone, or another member by the same number in another room");
        o.heard("B", 1, true);
        assert!(!o.any(here) && !o.any(|_| vec![1, 3]), "and forgotten, whoever comes by that number");
    }

    #[test]
    fn the_rooms_of_one_server() {
        let keys = ["ws://a/ws|TWO|me", "ws://a/ws|ONE|me", "ws://a/ws|ONE|other", "ws://a/ws2|NOT|me", "ws://b/ws|NOT|me", "|NOT|me"].map(String::from);
        assert_eq!(rooms_in(&keys, "ws://a/ws"), ["ONE", "TWO"]);
    }

    fn of(m: &[(u64, &str)]) -> Vec<(u64, String)> {
        m.iter().map(|(i, n)| (*i, n.to_string())).collect()
    }

    fn key(i: u64, k: &str) -> HashMap<u64, String> {
        HashMap::from([(i, k.to_string())])
    }

    #[test]
    fn a_key_is_known_until_the_member_leaves() {
        let mut known = Known::default();
        let mut now = |m: &[(u64, &str)], proven| {
            assert!(known.look(&of(m), proven, &HashMap::new()).is_empty(), "nothing signed");
            known.keys()
        };
        assert!(now(&[(1, "Ann"), (2, "Ann")], HashMap::new()).is_empty(), "the name proves nothing");
        assert_eq!(now(&[(1, "Ann"), (2, "Ann")], key(2, "ann")), key(2, "ann"));
        assert_eq!(now(&[(1, "Ann"), (2, "Ann")], HashMap::new()), key(2, "ann"), "the link broke, the place is kept");
        assert_eq!(now(&[(1, "Ann"), (2, "Ann")], key(2, "eve")), key(2, "eve"), "what is proven now goes first");
        assert!(now(&[(1, "Ann"), (2, "Bob")], HashMap::new()).is_empty(), "another name");
        now(&[(2, "Bob")], key(2, "bob"));
        assert!(now(&[(1, "Ann")], HashMap::new()).is_empty(), "gone");
        assert!(now(&[(1, "Ann"), (2, "Bob")], HashMap::new()).is_empty(), "and come anew");
    }

    #[test]
    fn who_signed_is_known_before_any_link() {
        let mut known = Known::default();
        let (both, sigs) = (of(&[(1, "Ann"), (2, "Ann")]), HashMap::from([(1, "s1".to_string()), (2, "s2".to_string())]));
        let say = |s: Vec<Signed>, who: Option<&str>| s.into_iter().map(|s| (s, who.map(String::from))).collect::<Vec<_>>();
        let said = known.look(&both, HashMap::new(), &sigs);
        assert_eq!(said.len(), 2);
        // Nobody known yet: not asked again and again, only with a new key.
        known.checked(say(said, None));
        assert!(known.keys().is_empty() && known.look(&both, HashMap::new(), &sigs).is_empty());
        let said = known.look(&both, key(1, "ann"), &sigs);
        assert_eq!(said.iter().map(|s| s.id).collect::<Vec<_>>(), [2], "who is proven is not asked of");
        known.checked(say(said, Some("ann")));
        assert_eq!(known.keys(), HashMap::from([(1, "ann".to_string()), (2, "ann".to_string())]));
        assert_eq!(doubles(&[(1, false, true), (2, false, true)], &known.keys(), &HashSet::new()), [2], "one row");
        // A link says more than a signature.
        known.look(&both, key(2, "eve"), &sigs);
        assert_eq!(known.keys()[&2], "eve");
        // Another signature, another name or none (held for the user): not theirs any more.
        let mut known = Known::default();
        let said = known.look(&both, HashMap::new(), &sigs);
        known.checked(say(said, Some("ann")));
        assert_eq!(known.look(&of(&[(1, "Bob"), (2, "Ann")]), HashMap::new(), &sigs).len(), 1, "to be checked under that name");
        assert_eq!(known.keys(), key(2, "ann"));
        known.look(&of(&[(1, "Bob"), (2, "Ann")]), HashMap::new(), &key(1, "s1"));
        assert!(known.keys().is_empty());
    }

    #[test]
    fn who_goes_by_our_name_is_shown_until_proven() {
        let keys = HashMap::from([(3, "eve".to_string())]);
        assert!(may_be_ours("Ann", 2, "Ann", &keys, true));
        assert!(!may_be_ours("Ann", 2, "Bob", &keys, true));
        assert!(!may_be_ours("Ann", 3, "Ann", &keys, true), "proven, and not ours");
        assert!(!may_be_ours("Ann", 2, "Ann", &keys, false), "a link is there: whoever it is, they came");
    }

    #[test]
    fn one_person_is_one_row() {
        let keys: HashMap<u64, String> = [(1, "me"), (2, "ann"), (3, "ann"), (4, "bob"), (5, "me"), (6, "ann")].map(|(i, k)| (i, k.to_string())).into();
        let out = |m: &[(u64, bool, bool)]| {
            let mut v = doubles(m, &keys, &HashSet::from([2, 3, 4, 5, 6]));
            v.sort();
            v
        };
        assert_eq!(out(&[(1, true, true), (5, false, true), (4, false, true), (7, false, true), (8, false, true)]), [5], "ours, and nobody unknown");
        assert_eq!(out(&[(2, false, false), (3, false, true)]), [2], "the one they are at");
        assert_eq!(out(&[(2, false, true), (3, true, false)]), [2], "the one that speaks");
        assert_eq!(out(&[(2, true, true), (3, true, true), (6, false, true)]), [6], "a stream from one, voice from the other");
        assert!(out(&[(2, false, true), (4, false, true)]).is_empty());
        // The PC has the link, the phone in their hands only signed: the PC's row, not as away.
        let two = [(2, false, true), (3, false, false), (4, false, false)];
        assert_eq!(doubles(&two, &keys, &HashSet::from([3, 4])), [2]);
        assert_eq!(doubles(&[(2, true, true), (3, false, false)], &keys, &HashSet::from([3])), [3], "but what goes on goes first");
        let hand = at_hand(&two, &keys);
        assert!(hand.contains(&3) && hand.contains(&2) && !hand.contains(&4));
    }
}
