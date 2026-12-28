//! Coming back to what we were doing: voice, the streams we watch and our own stream, after
//! the connection to the server was gone for longer than it keeps our place (the room is
//! joined again as a new member, everyone's ids change), and after the app itself went down
//! (a crash, an update) and was started again soon. Leaving on purpose, or quitting, ends it.
//!
//! Once a second a thread notes what we do in the one room we do it in, and starts again what
//! is missing. Only the user's own ways out (and the streamer's Stop) take a thing off the
//! list, so whatever breaks it is brought back. After a restart our own stream is not: a
//! capture never starts by itself in an app just started.

use super::{App, GoLive};
use media::session::{Session, RELAY_NO_STREAM};
use media::since::{self, Began, Ms};
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// A connection gone for longer than this: the room may come back, what we did there does not.
pub(crate) const OUTAGE: Duration = Duration::from_secs(600);
/// A stream that a relay does not take waits this long for a direct way: the first tries of one
/// are over in 2 minutes, the next is 10 minutes later (`media::chat::relay`).
const DIRECT_WAY: Duration = Duration::from_secs(1200);
/// An app started again later than this after it went down starts as usual.
const RESTART: Duration = Duration::from_secs(300);
/// The file is written at least this often while we do something: its time is how long ago
/// the app went down.
const HEARTBEAT: Duration = Duration::from_secs(15);
/// A run that came back and went down again within this: the next start does not come back
/// (what was brought back may be what crashes it).
const CRASH_LOOP: u64 = 60;
/// Tries of one thing before it is given up (a microphone unplugged, a window closed).
const TRIES: u32 = 3;
const BETWEEN_TRIES: Duration = Duration::from_secs(5);
/// Missing for this long before it is started again: the news that it was ended on purpose
/// comes only after its pipeline stopped.
const SETTLE: Duration = Duration::from_secs(3);

/// A stream we watch: by the person's chat key, or by name when it is not known (0.2, tools).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Watched {
    key: Option<String>,
    name: String,
    quality: Option<String>,
}

/// What we were doing, as saved for a next start.
#[derive(Clone, Debug, PartialEq, Default, Serialize, Deserialize)]
struct Doing {
    /// The room's place ("server|room|name").
    place: String,
    voice: bool,
    /// Microphone off, sound off: a voice brought back is as quiet as it was.
    mic_off: bool,
    sound_off: bool,
    watches: Vec<Watched>,
}

#[derive(Serialize, Deserialize)]
struct Saved {
    /// Unix time the app was last known to run.
    at: u64,
    /// When this run brought something back, if it did.
    came_back: Option<u64>,
    /// Unix time since when we were in voice, and since when anyone was.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    voice_since: Option<(u64, Option<u64>)>,
    doing: Doing,
}

/// `Saved::voice_since` for this run, at unix time `unix`.
fn from_unix((mine, room): (u64, Option<u64>), unix: u64) -> Began {
    let here = |at: u64| since::now() - unix.saturating_sub(at) as Ms * 1000;
    Began { mine: here(mine), room: room.map(here) }
}

fn to_unix(began: Began, unix: u64) -> (u64, Option<u64>) {
    let at = |at: Ms| unix.saturating_sub(super::secs_since(at));
    (at(began.mine), began.room.map(at))
}

/// One thing on the list and how bringing it back goes.
struct Want<T> {
    what: T,
    /// Missing since (None: running).
    missing: Option<Instant>,
    tries: u32,
    last_try: Option<Instant>,
    /// Missing for longer than this: given up.
    patience: Duration,
}

impl<T> Want<T> {
    fn running(what: T) -> Self {
        Self { what, missing: None, tries: 0, last_try: None, patience: OUTAGE }
    }
    fn lost(what: T) -> Self {
        Self { what, missing: Some(Instant::now()), tries: 0, last_try: None, patience: OUTAGE }
    }
    fn seen(&mut self) {
        (self.missing, self.tries, self.last_try, self.patience) = (None, 0, None, OUTAGE);
    }
    /// Missing for too long, or tried in vain too often.
    fn over(&self) -> bool {
        self.missing.is_some_and(|t| t.elapsed() > self.patience) || self.tries >= TRIES && self.last_try.is_some_and(|t| t.elapsed() > BETWEEN_TRIES)
    }
    fn due(&self) -> bool {
        self.missing.is_some_and(|t| t.elapsed() >= SETTLE) && self.tries < TRIES && self.last_try.is_none_or(|t| t.elapsed() > BETWEEN_TRIES)
    }
    fn tried(&mut self) {
        self.tries += 1;
        self.last_try = Some(Instant::now());
    }
}

struct Seen {
    who: Watched,
    /// Their id while it runs, in the session it runs in (the news that it ended name it so).
    id: u64,
}

/// Our own stream and the process of its window (a handle may be another window's by now).
#[derive(Clone)]
struct Live {
    req: GoLive,
    pid: Option<u32>,
    since: Option<Ms>,
}

#[derive(Default)]
struct State {
    place: String,
    /// Since when we are in it.
    voice: Option<Want<Option<Began>>>,
    watches: Vec<Want<Seen>>,
    live: Option<Want<Live>>,
    came_back: Option<u64>,
    /// When the app went down (ms), until something runs again.
    down: Option<i64>,
    /// Sessions from before the computer slept for long: not looked at.
    stale: Vec<Weak<Session>>,
    written: Option<(Doing, Instant)>,
}

impl State {
    fn nothing(&self) -> bool {
        self.voice.is_none() && self.watches.is_empty() && self.live.is_none()
    }
    fn clear(&mut self) {
        self.place.clear();
        self.voice = None;
        self.watches.clear();
        self.live = None;
    }
    /// Voice and watching go on at another device of ours now: what is missing here is over.
    fn elsewhere(&mut self) {
        self.voice.take_if(|v| v.missing.is_some());
        self.watches.retain(|w| w.missing.is_none());
    }
    /// When what is missing `since` was lost (ms).
    fn lost_at(&self, since: Option<Instant>) -> i64 {
        self.down.unwrap_or_else(|| chat::now_ms() - since.map_or(0, |t| t.elapsed().as_millis() as i64))
    }
}

#[derive(Default)]
pub(crate) struct ComeBack {
    state: Mutex<State>,
    /// One thing is started at a time.
    voice_busy: AtomicBool,
    watch_busy: AtomicBool,
    live_busy: AtomicBool,
    /// The app quits to be updated: what it does is kept for the new version.
    updating: AtomicBool,
}

/// STREAMER_DEBUG_NO_COME_BACK: nothing comes back, as before (the spoiled variant).
fn off() -> bool {
    std::env::var_os("STREAMER_DEBUG_NO_COME_BACK").is_some()
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// Whether what was saved is still to be brought back at `now`.
fn fresh(s: &Saved, now: u64) -> bool {
    // A clock set back meanwhile: not known how long ago, so not.
    let recent = now.checked_sub(s.at).is_some_and(|d| d <= RESTART.as_secs());
    let looping = s.came_back.is_some_and(|c| s.at.saturating_sub(c) < CRASH_LOOP);
    recent && !looping && (s.doing.voice || !s.doing.watches.is_empty())
}

/// Reads what the app did before it went down (once, after the settings are in place, before
/// any room is open) and starts the thread.
pub fn start(app: &Arc<App>) {
    if off() {
        return;
    }
    if let Some(path) = crate::paths::come_back() {
        let saved = std::fs::read_to_string(&path).ok().and_then(|t| serde_json::from_str::<Saved>(&t).ok());
        let _ = std::fs::remove_file(&path);
        if let Some(s) = saved {
            if fresh(&s, now()) {
                let began = s.voice_since.map(|at| from_unix(at, now()));
                let d = s.doing;
                eprintln!("come back: the app went down {} s ago; voice {}, {} streams", now().saturating_sub(s.at), d.voice, d.watches.len());
                if d.voice {
                    *app.voice_prefs.lock().unwrap() = (d.mic_off, d.sound_off);
                }
                let mut st = app.come_back.state.lock().unwrap();
                st.place = d.place;
                st.voice = d.voice.then(|| Want::lost(began));
                st.watches = d.watches.into_iter().map(|who| Want::lost(Seen { who, id: 0 })).collect();
                st.came_back = Some(now());
                st.down = Some(s.at as i64 * 1000);
            } else {
                eprintln!("come back: too long ago, or it went down right after coming back; not this time");
            }
        }
    }
    let weak = Arc::downgrade(app);
    let _ = std::thread::Builder::new().name("come-back".into()).spawn(move || {
        let mut last = SystemTime::now();
        loop {
            std::thread::sleep(Duration::from_secs(1));
            let Some(a) = weak.upgrade() else { return };
            if a.quitting.load(Ordering::SeqCst) {
                return;
            }
            // The computer slept for longer than an outage may last: what was going on is
            // over, though the sessions do not know yet.
            let gap = last.elapsed().unwrap_or_default();
            last = SystemTime::now();
            if gap > OUTAGE {
                eprintln!("come back: {} min asleep; nothing comes back", gap.as_secs() / 60);
                let old = sessions(&a).into_iter().map(|(_, s)| Arc::downgrade(&s)).collect();
                let mut st = a.come_back.state.lock().unwrap();
                st.clear();
                st.stale = old;
            }
            tick(&a);
        }
    });
}

/// The rooms we are in (the open one first), by place. No direct connection: it has none.
fn sessions(app: &App) -> Vec<(String, Arc<Session>)> {
    let open = {
        let s = app.session.lock().unwrap();
        s.clone().zip(app.joined.lock().unwrap().clone()).map(|(s, k)| (k, s))
    };
    let bg = app.background.lock().unwrap().clone();
    open.into_iter().chain(bg).filter(|(_, s)| !s.direct).collect()
}

fn tick(app: &Arc<App>) {
    let all = sessions(app);
    let prefs = *app.voice_prefs.lock().unwrap();
    let cb = &app.come_back;
    let elsewhere = super::devices::elsewhere(app).is_some();
    let mut lost = None;
    let mut start_voice = None;
    let mut start_watch = None;
    let mut start_live = None;
    {
        // The keys are read before the lock below is taken.
        let keys: Vec<Vec<(u64, String, String)>> = all.iter().map(|(_, s)| super::chats::chat_linked(&s.room)).collect();
        let ways: Vec<_> = all.iter().map(|(_, s)| s.chat().map(|c| c.stream_ways()).unwrap_or_default()).collect();
        let mut st = cb.state.lock().unwrap();
        // Set before `quit` takes the lock: nothing is noted or written after it.
        if app.quitting.load(Ordering::SeqCst) {
            return;
        }
        st.stale.retain(|w| w.strong_count() > 0);
        // What runs now. Read under the lock: the news that a thing ended comes after it is
        // off the session's list, so it is never put back here after it.
        for ((place, s), keys) in all.iter().zip(&keys) {
            if !s.busy() || st.stale.iter().any(|w| w.as_ptr() == Arc::as_ptr(s)) {
                continue;
            }
            st.down = None;
            // Busy in another room now: that is what we do.
            if st.place != *place {
                st.clear();
                st.place = place.clone();
            }
            if s.voice().is_some() {
                let v = st.voice.get_or_insert_with(|| Want::running(None));
                v.what = s.voice_began().or(v.what);
                v.seen();
            }
            let peers = s.peers();
            for w in s.watching() {
                let Some(name) = peers.iter().find(|p| p.id == w.streamer).map(|p| p.name.clone()) else { continue };
                let key = keys.iter().find(|(id, ..)| *id == w.streamer).map(|(_, k, _)| k.clone());
                let quality = w.quality.lock().unwrap().clone();
                let same = |x: &Want<Seen>| x.what.id == w.streamer && x.missing.is_none() || (x.missing.is_some() && is_them(&x.what.who, key.as_deref(), &name));
                match st.watches.iter_mut().find(|x| same(x)) {
                    Some(x) => {
                        x.what.id = w.streamer;
                        x.what.who = Watched { key: key.or(x.what.who.key.take()), name, quality };
                        x.seen();
                    }
                    None => st.watches.push(Want::running(Seen { who: Watched { key, name, quality }, id: w.streamer })),
                }
            }
            if let Some(req) = super::golive_of(s) {
                // The window's process is looked up once per window.
                let pid = match &st.live {
                    Some(l) if l.what.req.kind == req.kind && l.what.req.id == req.id => l.what.pid,
                    _ => window_pid(&req),
                };
                st.live = Some(Want::running(Live { req, pid, since: s.live_since(s.id) }));
            }
        }
        // What of it is missing.
        let here = all.iter().find(|(k, _)| *k == st.place).map(|(_, s)| s.clone());
        let here = here.filter(|s| !st.stale.iter().any(|w| w.as_ptr() == Arc::as_ptr(s)));
        let watching: Vec<u64> = here.iter().flat_map(|s| s.watching()).map(|w| w.streamer).collect();
        if let Some(v) = &mut st.voice {
            if here.as_ref().is_none_or(|s| s.voice().is_none()) {
                v.missing.get_or_insert_with(Instant::now);
            }
        }
        for w in &mut st.watches {
            if !watching.contains(&w.what.id) {
                w.missing.get_or_insert_with(Instant::now);
            }
        }
        if let Some(l) = &mut st.live {
            if here.as_ref().is_none_or(|s| s.host().is_none()) {
                l.missing.get_or_insert_with(Instant::now);
            }
        }
        // With nobody asked, it would end them there (`devices`).
        if elsewhere {
            st.elsewhere();
        }
        // Not while a try of it still runs: how that ends counts.
        if st.voice.as_ref().is_some_and(Want::over) && !cb.voice_busy.load(Ordering::SeqCst) {
            eprintln!("come back: voice given up");
            st.voice = None;
        }
        if !cb.watch_busy.load(Ordering::SeqCst) {
            st.watches.retain(|w| {
                if w.over() {
                    eprintln!("come back: a stream given up");
                }
                !w.over()
            });
        }
        if st.live.as_ref().is_some_and(Want::over) && !cb.live_busy.load(Ordering::SeqCst) {
            eprintln!("come back: our stream given up");
            st.live = None;
        }
        // Started again once the room is there (not one whose connection is down right now).
        if let Some(s) = here.filter(|s| !s.reconnecting()) {
            // Our settings change rejoins the voice by itself.
            let settings = app.voice_rejoining.lock().unwrap().is_some() || !app.voice_joining.lock().unwrap().is_empty();
            if let Some(v) = st.voice.as_mut().filter(|v| v.due() && !settings) {
                if !cb.voice_busy.swap(true, Ordering::SeqCst) {
                    v.tried();
                    let since = v.missing;
                    start_voice = Some((s.clone(), v.what));
                    lost = Some(st.lost_at(since));
                }
            }
            let at = all.iter().position(|(_, x)| Arc::ptr_eq(x, &s));
            let (keys, ways) = (at.map(|i| &keys[i]), at.map(|i| &ways[i]));
            let live_now: Vec<_> = s.peers().into_iter().filter(|p| p.streaming && p.id != s.id).collect();
            let mut watch_lost = None;
            for w in st.watches.iter_mut().filter(|w| w.due()) {
                let them = live_now.iter().filter(|p| {
                    let key = keys.and_then(|k| k.iter().find(|(id, ..)| *id == p.id)).map(|(_, k, _)| k.as_str());
                    is_them(&w.what.who, key, &p.name)
                });
                // The newest of them: an older one may be a place of theirs still kept.
                let Some(p) = them.max_by_key(|p| p.id) else { continue };
                // On a relay that takes no streams: it waits for a direct way, and is not tried in vain.
                if ways.and_then(|w| w.get(&p.id)) == Some(&false) {
                    w.patience = DIRECT_WAY;
                    continue;
                }
                if cb.watch_busy.swap(true, Ordering::SeqCst) {
                    break;
                }
                w.tried();
                watch_lost = w.missing;
                start_watch = Some((s.clone(), p.id, w.what.who.quality.clone()));
                break;
            }
            if start_watch.is_some() {
                lost = lost.or(Some(st.lost_at(watch_lost)));
            }
            if let Some(l) = st.live.as_mut().filter(|l| l.due()) {
                if !cb.live_busy.swap(true, Ordering::SeqCst) {
                    l.tried();
                    start_live = Some((s.clone(), l.what.clone()));
                }
            }
        }
        write(&mut st, prefs, false);
    }
    if lost.is_some() {
        super::devices::coming_back(lost);
    }
    if let Some((s, began)) = start_voice {
        run(app, |a| &a.come_back.voice_busy, move |a| {
            eprintln!("come back: joining voice in {} again", s.room);
            super::join_voice_of(a, s, began)
        });
    }
    if let Some((s, id, quality)) = start_watch {
        run(app, |a| &a.come_back.watch_busy, move |a| {
            eprintln!("come back: watching {id} in {} again", s.room);
            s.watch(id, super::viewer_config(a), quality)?;
            // A room in the background shows no video.
            if !super::is_open_session(a, &Arc::downgrade(&s)) {
                super::set_videos_hidden(&s, true);
            }
            Ok(())
        });
    }
    if let Some((s, l)) = start_live {
        run(app, |a| &a.come_back.live_busy, move |_| {
            if window_pid(&l.req) != l.pid {
                return Err("the window we streamed is gone".into());
            }
            eprintln!("come back: streaming in {} again", s.room);
            s.start_streaming_since(super::live_config(&l.req)?, l.since).map(|_| ())
        });
    }
}

/// Runs `f` on a thread of its own, with `busy` (set by the caller) cleared after it.
fn run(app: &Arc<App>, busy: fn(&App) -> &AtomicBool, f: impl FnOnce(&Arc<App>) -> Result<(), String> + Send + 'static) {
    struct Done(Arc<App>, fn(&App) -> &AtomicBool);
    impl Drop for Done {
        fn drop(&mut self) {
            (self.1)(&self.0).store(false, Ordering::SeqCst);
        }
    }
    let done = Done(app.clone(), busy);
    let _ = std::thread::Builder::new().name("come-back-one".into()).spawn(move || {
        let app = done.0.clone();
        let r = f(&app);
        drop(done);
        if let Err(e) = r {
            eprintln!("come back: {e}");
        }
        // Nothing came back (or it was left meanwhile): what the person starts next is no return.
        if !starting(&app) && !super::devices::busy(&app) {
            super::devices::coming_back(None);
        }
    });
}

/// Whether a member with this key and name is the one we watched. A known key decides alone:
/// a name can be anyone's.
fn is_them(who: &Watched, key: Option<&str>, name: &str) -> bool {
    match &who.key {
        Some(k) => key == Some(k.as_str()),
        None => who.name == name,
    }
}

fn window_pid(req: &GoLive) -> Option<u32> {
    if req.kind == "window" { media::platform::window_pid(req.id) } else { None }
}

/// Saves what we do for a next start, when it changed or the last time is old.
fn write(st: &mut State, prefs: (bool, bool), force: bool) {
    let Some(path) = crate::paths::come_back() else { return };
    let doing = Doing { place: st.place.clone(), voice: st.voice.is_some(), mic_off: prefs.0, sound_off: prefs.1, watches: st.watches.iter().map(|w| w.what.who.clone()).collect() };
    if !doing.voice && doing.watches.is_empty() {
        if st.written.take().is_some() {
            let _ = std::fs::remove_file(&path);
        }
        return;
    }
    if !force && st.written.as_ref().is_some_and(|(d, t)| *d == doing && t.elapsed() < HEARTBEAT) {
        return;
    }
    let saved = Saved { at: now(), came_back: st.came_back, voice_since: st.voice.as_ref().and_then(|v| v.what).map(|b| to_unix(b, now())), doing };
    let tmp = path.with_extension("json.tmp");
    let r = serde_json::to_string(&saved).map_err(|e| e.to_string()).and_then(|t| std::fs::write(&tmp, t).and_then(|_| std::fs::rename(&tmp, &path)).map_err(|e| e.to_string()));
    if let Err(e) = r {
        eprintln!("come back: not saved: {e}");
    }
    // Noted in any case: a disk that refuses is not asked every second.
    st.written = Some((saved.doing, Instant::now()));
}

/// Whether voice or a watch is being brought back right now.
pub(crate) fn starting(app: &App) -> bool {
    [&app.come_back.voice_busy, &app.come_back.watch_busy].iter().any(|b| b.load(Ordering::SeqCst))
}

/// The voice was left on purpose.
pub(crate) fn voice_left(app: &App) {
    app.come_back.state.lock().unwrap().voice = None;
}

/// Our stream was stopped on purpose, or its source is gone.
pub(crate) fn live_ended(app: &App) {
    app.come_back.state.lock().unwrap().live = None;
}

/// We stopped watching `streamer` in the open room (told before its pipeline stops).
pub(crate) fn unwatched(app: &App, streamer: u64) {
    app.come_back.state.lock().unwrap().watches.retain(|w| w.what.id != streamer);
}

/// Whether a watch that ended for this `reason` is over. Not when the streamer dropped out of the
/// room, the room went with its watches, or the pair is on a relay that takes no streams until it
/// finds a direct way again.
fn for_good(reason: &str) -> bool {
    !matches!(reason, "the streamer left" | "left the room" | RELAY_NO_STREAM)
}

/// A watch of `streamer` in the room of `s` ended: after our Stop or theirs it does not come back.
pub(crate) fn watch_ended(app: &App, s: Option<&Session>, streamer: u64, reason: &str) {
    if !for_good(reason) {
        return;
    }
    let mut st = app.come_back.state.lock().unwrap();
    // Told late (its pipeline stopped first): watched again meanwhile, it stays.
    if s.is_some_and(|s| s.watching().iter().any(|w| w.streamer == streamer)) {
        return;
    }
    if s.is_some_and(|s| st.place.split('|').nth(1) == Some(s.room.as_str())) {
        st.watches.retain(|w| w.what.id != streamer);
    }
}

/// The room of `place` was left on purpose.
pub(crate) fn left(app: &App, place: &str) {
    let mut st = app.come_back.state.lock().unwrap();
    if st.place == place {
        st.clear();
    }
}

/// The room with this code was left on purpose.
pub(crate) fn left_room(app: &App, room: &str) {
    let mut st = app.come_back.state.lock().unwrap();
    if st.place.split('|').nth(1) == Some(room) {
        st.clear();
    }
}

/// We start something in the room open now: what we did in another one is over.
pub(crate) fn active_here(app: &App) {
    let open = app.joined.lock().unwrap().clone();
    let mut st = app.come_back.state.lock().unwrap();
    if open.as_deref() != Some(st.place.as_str()) {
        st.clear();
    }
}

/// Whether something is to come back in the room of `place` (its join is tried more often).
pub(crate) fn waits_for(app: &App, place: &str) -> bool {
    let st = app.come_back.state.lock().unwrap();
    st.place == place && !st.nothing()
}

/// The app quits to be updated and starts again by itself.
pub(crate) fn updating(app: &App) {
    app.come_back.updating.store(true, Ordering::SeqCst);
}

/// The app quits (`quitting` is set): nothing is kept, except for an update.
pub(crate) fn quit(app: &App) {
    if off() {
        return;
    }
    let prefs = *app.voice_prefs.lock().unwrap();
    let mut st = app.come_back.state.lock().unwrap();
    if app.come_back.updating.load(Ordering::SeqCst) {
        write(&mut st, prefs, true);
    } else if let Some(path) = crate::paths::come_back() {
        let _ = std::fs::remove_file(path);
        st.written = None;
    }
    st.clear();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn saved(at: u64, came_back: Option<u64>) -> Saved {
        Saved { at, came_back, voice_since: None, doing: Doing { voice: true, ..Default::default() } }
    }

    #[test]
    fn only_a_recent_restart_comes_back() {
        assert!(fresh(&saved(1000, None), 1000));
        assert!(fresh(&saved(1000, None), 1300));
        assert!(!fresh(&saved(1000, None), 1301));
        assert!(!fresh(&saved(1000, None), 900), "a clock set back");
        assert!(!fresh(&Saved { at: 1000, came_back: None, voice_since: None, doing: Doing::default() }, 1000), "nothing was going on");
    }

    /// The app was down for 90 s: they count too.
    #[test]
    fn the_time_in_voice_goes_on_after_a_restart() {
        let began = Began { mine: since::now() - 600_500, room: Some(since::now() - 7_200_500) };
        let kept = to_unix(began, 1_000_000);
        assert_eq!(kept, (999_400, Some(992_800)));
        let again = from_unix(kept, 1_000_090);
        assert_eq!((super::super::secs_since(again.mine), super::super::secs_since(again.room.unwrap())), (690, 7290));
        let old = r#"{"at":1,"came_back":null,"doing":{"place":"","voice":true,"mic_off":false,"sound_off":false,"watches":[]}}"#;
        assert_eq!(serde_json::from_str::<Saved>(old).unwrap().voice_since, None, "saved by a version before");
    }

    #[test]
    fn a_run_that_died_right_after_coming_back_is_not_repeated() {
        assert!(!fresh(&saved(1059, Some(1000)), 1060));
        assert!(fresh(&saved(1060, Some(1000)), 1061));
    }

    #[test]
    fn what_goes_on_at_another_device_does_not_come_back() {
        let seen = |id| Seen { who: Watched { key: None, name: "Taras".into(), quality: None }, id };
        let mut st = State { voice: Some(Want::lost(None)), watches: vec![Want::lost(seen(1)), Want::running(seen(2))], ..Default::default() };
        st.elsewhere();
        assert!(st.voice.is_none());
        assert_eq!(st.watches.iter().map(|w| w.what.id).collect::<Vec<_>>(), [2], "what runs is not ended here");
        st.voice = Some(Want::running(None));
        st.elsewhere();
        assert!(st.voice.is_some());
        assert!((chat::now_ms() - st.lost_at(None)).abs() < 1000);
        st.down = Some(7);
        assert_eq!(st.lost_at(Some(Instant::now())), 7, "since the app went down, not since its start");
    }

    #[test]
    fn a_watch_ended_by_the_way_there_comes_back() {
        for reason in ["the streamer left", "left the room", RELAY_NO_STREAM] {
            assert!(!for_good(reason), "{reason}");
        }
        assert!(for_good("stopped") && for_good("the streamer stopped"));
    }

    #[test]
    fn a_known_key_is_not_replaced_by_a_name() {
        let w = |key: Option<&str>| Watched { key: key.map(String::from), name: "Taras".into(), quality: None };
        assert!(is_them(&w(Some("k1")), Some("k1"), "Renamed"));
        assert!(!is_them(&w(Some("k1")), Some("k2"), "Taras"));
        assert!(!is_them(&w(Some("k1")), None, "Taras"));
        assert!(is_them(&w(None), Some("k2"), "Taras"));
    }

    #[test]
    fn given_up_after_three_tries() {
        let mut w = Want::lost(());
        assert!(!w.due(), "not before it settled");
        w.missing = Instant::now().checked_sub(SETTLE);
        assert!(w.due() && !w.over());
        for _ in 0..TRIES {
            w.tried();
        }
        assert!(!w.due() && !w.over(), "the last try still runs its time");
        w.last_try = Instant::now().checked_sub(BETWEEN_TRIES + Duration::from_secs(1));
        assert!(w.over());
        w.seen();
        assert!(!w.over() && !w.due());
    }

    #[test]
    fn a_watch_waits_for_a_direct_way_longer_than_for_a_room() {
        let ago = |s| Instant::now().checked_sub(Duration::from_secs(s));
        let mut w = Want::lost(());
        w.missing = ago(740);
        assert!(w.over());
        w.patience = DIRECT_WAY;
        assert!(!w.over() && w.due(), "the direct try 10 minutes after the first ones found a way");
        w.missing = ago(1201);
        assert!(w.over());
        w.seen();
        w.missing = ago(740);
        assert!(w.over(), "the next break is a new one");
    }

    /// An update quits as Quit does, but what went on is kept for the new version.
    #[test]
    fn an_update_keeps_it_a_quit_does_not() {
        let dir = chat::test_folder::Folder::new("come-back");
        let path = dir.join("comeback.json");
        std::env::set_var("STREAMER_APP_TEST_COME_BACK", &path);
        for update in [true, false] {
            let app = App::default();
            {
                let mut st = app.come_back.state.lock().unwrap();
                st.place = "s|r|n".into();
                st.voice = Some(Want::running(None));
                write(&mut st, (true, false), true);
            }
            assert!(path.exists());
            if update {
                updating(&app);
            }
            quit(&app);
            assert_eq!(path.exists(), update);
        }
        std::env::remove_var("STREAMER_APP_TEST_COME_BACK");
    }
}
