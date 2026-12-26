//! A direct connection asked for in a private chat (0.5). The invite and the answer texts of
//! the direct connection (the same as pasted by hand) go over the room's chat link with that
//! person (`chat::Engine::send_direct`), not through a messenger; the room stays connected in
//! the background meanwhile (`go_direct`) and opens again when the connection ends.
//!
//! Steps (each a `Frame::Direct`): "invite" (with our invite text) → the other sees a card,
//! "Accept" sends "answer" (their answer text) and connects; "decline"; "cancel" (the inviter
//! took it back). An invite stands `INVITE_SECS`. Older versions ignore the frames: the
//! inviter then hears nothing (the UI says they may need to update).

use crate::App;
use media::config::IceConfig;
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::{Duration, Instant};

/// How long an invite stands, seconds.
pub const INVITE_SECS: u64 = 120;
/// How long making an invite or an answer text may take (gathering the connection's ways).
const MAKE: Duration = Duration::from_secs(8);

/// How long the other side of an invite may be gone from the room's chat before the invite goes
/// too. Longer than a broken link takes to be made again: a direct try and a punch take up to 30 s,
/// and the invite is still good then.
const AWAY: Duration = Duration::from_secs(45);

// Why a step did not go, for the UI to say in the person's language.
pub const ALREADY: &str = "already in a direct connection";
pub const WAITING: &str = "an invite is waiting already";
pub const BUSY: &str = "busy";
pub const NO_CHAT: &str = "no chat in this room";
pub const OFFLINE: &str = "offline";
pub const GONE: &str = "the invite is gone";
pub const EXPIRING: &str = "the invite is about to expire; ask them to send it again";
pub const TAKEN_BACK: &str = "they took the invite back";
pub const LEFT: &str = "left meanwhile";

struct Outgoing {
    id: String,
    room: String,
    key: String,
    name: String,
    my_name: String,
    control: Arc<media::direct::Control>,
    since: Instant,
    /// Since when they are gone from the room's chat (`gone`).
    away: Option<Instant>,
}

#[derive(Clone)]
struct Incoming {
    id: String,
    room: String,
    key: String,
    name: String,
    text: String,
    since: Instant,
    /// As in `Outgoing`.
    away: Option<Instant>,
}

#[derive(Default)]
struct State {
    out: Option<Outgoing>,
    inc: Vec<Incoming>,
    /// An invite or an answer being made (seconds): one at a time.
    making: bool,
    /// What happened last, for the UI: "declined", "expired", "left", "failed:<why>"; taken when read.
    news: Option<(String, String)>,
    /// The invite accepted last, theirs by us or ours by them (id, their key, our connection for
    /// it): their "cancel" for it before the connection is up closes that connection (they did
    /// not go on); its session then ends as any lost one does, the room coming back. Only ever
    /// that one.
    accepted: Option<(String, String, Arc<media::direct::Control>)>,
    /// The connection their "cancel" closed: the news says why, so its end is not said again.
    told: Weak<media::direct::Control>,
}

/// What the UI shows.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct View {
    /// Our invite waiting: (their key, their name, seconds it has waited).
    pub outgoing: Option<(String, String, u64)>,
    /// An invite or an answer is being made.
    pub making: bool,
    /// Invites to us: (id, their key, their name, room, seconds left).
    pub incoming: Vec<(String, String, String, String, u64)>,
}

fn st() -> &'static Mutex<State> {
    static S: OnceLock<Mutex<State>> = OnceLock::new();
    S.get_or_init(Default::default)
}

static APP: OnceLock<Weak<App>> = OnceLock::new();

pub(crate) fn set_app(app: &Arc<App>) {
    let _ = APP.set(Arc::downgrade(app));
}

pub(crate) fn app() -> Option<Arc<App>> {
    APP.get()?.upgrade()
}

fn expired(since: Instant) -> bool {
    since.elapsed() > Duration::from_secs(INVITE_SECS)
}

/// Closes a direct connection's control off the calling thread (its pipeline's teardown).
fn close_later(c: Arc<media::direct::Control>) {
    std::thread::spawn(move || c.close());
}

fn changed() {
    crate::chats::bump();
}

/// The direct connection ended: the one we accepted is let go (its stopped pipeline kept
/// in memory until the next accept, review round 5).
pub(crate) fn forget_accepted() {
    st().lock().unwrap().accepted = None;
}

/// `control` did not go on: no longer the accepted one, if it was.
pub(crate) fn forget(control: &Arc<media::direct::Control>) {
    st().lock().unwrap().accepted.take_if(|(_, _, c)| Arc::ptr_eq(c, control));
}

/// Whether the person knows already why `control` ended (their "cancel" closed it).
pub(crate) fn told(control: &Arc<media::direct::Control>) -> bool {
    std::ptr::eq(st().lock().unwrap().told.as_ptr(), Arc::as_ptr(control))
}

/// Whether the other side of an invite has been gone from the room's chat for `AWAY`: `here` is
/// whether they are there `now`, `away` since when they are not.
fn gone(away: &mut Option<Instant>, here: bool, now: Instant) -> bool {
    if here {
        *away = None;
        return false;
    }
    now.duration_since(*away.get_or_insert(now)) >= AWAY
}

/// What the UI shows now (old invites left out). Cheap: only reads.
pub fn view() -> View {
    let s = st().lock().unwrap();
    View {
        outgoing: s.out.as_ref().filter(|o| !expired(o.since)).map(|o| (o.key.clone(), o.name.clone(), o.since.elapsed().as_secs())),
        making: s.making,
        // Shown while it can still be accepted (`ACCEPT_MARGIN_SECS` before it expires).
        incoming: s.inc.iter().filter(|i| i.since.elapsed().as_secs() + ACCEPT_MARGIN_SECS < INVITE_SECS).map(|i| (i.id.clone(), i.key.clone(), i.name.clone(), i.room.clone(), INVITE_SECS.saturating_sub(i.since.elapsed().as_secs() + ACCEPT_MARGIN_SECS))).collect(),
    }
}

/// Old invites go, and those whose other side is gone from the room (`gone`): ours is taken back
/// (the other side's card goes), theirs dropped. Run now and then off the UI thread (the chat's
/// ticker).
pub(crate) fn prune() {
    // Who is there, asked out of the lock.
    let sides: Vec<(String, String)> = {
        let s = st().lock().unwrap();
        s.out.iter().map(|o| (o.room.clone(), o.key.clone())).chain(s.inc.iter().map(|i| (i.room.clone(), i.key.clone()))).collect()
    };
    if sides.is_empty() {
        return;
    }
    let there: Vec<_> = sides.into_iter().filter(|(room, key)| crate::chats::chat_linked(room).iter().any(|(_, k, _)| k == key)).collect();
    let here = |room: &str, key: &str| there.iter().any(|(r, k)| r == room && k == key);
    let now = Instant::now();
    let (out, dropped) = {
        let mut s = st().lock().unwrap();
        let had = s.inc.len();
        s.inc.retain_mut(|i| !expired(i.since) && !gone(&mut i.away, here(&i.room, &i.key), now));
        let dropped = s.inc.len() < had;
        let mut what = "expired";
        let o = s.out.take_if(|o| {
            expired(o.since) || {
                what = "left";
                gone(&mut o.away, here(&o.room, &o.key), now)
            }
        });
        if let Some(o) = &o {
            s.news = Some((what.into(), o.name.clone()));
        }
        (o.map(|o| (o, what)), dropped)
    };
    if dropped {
        changed();
    }
    if let Some((o, what)) = out {
        eprintln!("direct: our invite to {} {}", crate::api::loggable(&o.name), if what == "left" { "went: they are gone" } else { "expired" });
        crate::chats::send_direct(&o.room, &o.key, "cancel", &o.id, "");
        close_later(o.control);
        changed();
    }
}

/// The last news ("declined", "expired", "failed:<why>"; the person's name), taken.
pub fn take_news() -> Option<(String, String)> {
    st().lock().unwrap().news.take()
}

/// One invite or answer made at a time: released when dropped.
struct Making;
impl Making {
    fn take() -> Result<Self, String> {
        let mut s = st().lock().unwrap();
        if s.making {
            return Err(BUSY.into());
        }
        s.making = true;
        changed();
        Ok(Making)
    }
}
impl Drop for Making {
    fn drop(&mut self) {
        st().lock().unwrap().making = false;
        changed();
    }
}

/// Invites the member with key `key` (online in room `room`'s chat) to a direct connection.
/// Blocks up to ~8 s (our invite text is made). Off the UI thread.
pub fn invite(room: &str, key: &str) -> Result<(), String> {
    let app = app().ok_or("no app")?;
    if app.direct.lock().unwrap().is_some() {
        return Err(ALREADY.into());
    }
    if st().lock().unwrap().out.is_some() {
        return Err(WAITING.into());
    }
    let _making = Making::take()?;
    let my_name = crate::chats::my_name_in(room).ok_or(NO_CHAT)?;
    let name = crate::chats::name_of(key).unwrap_or_else(|| key.chars().take(8).collect());
    let control = media::direct::Control::new(&IceConfig::default())?;
    let text = match control.invite(&my_name, MAKE) {
        Ok(t) => t,
        Err(e) => {
            close_later(control);
            return Err(e);
        }
    };
    let id = chat::model::random_id();
    if !crate::chats::send_direct(room, key, "invite", &id, &text) {
        close_later(control);
        return Err(OFFLINE.into());
    }
    eprintln!("direct: invited {} from a private chat", crate::api::loggable(&name));
    // Their invite may have come while ours was being made (seconds): crossed, as in
    // `on_step` (the lower key's stands on both sides).
    let mine = crate::chats::my_key().unwrap_or_default();
    let (decline_theirs, take_back) = {
        let mut s = st().lock().unwrap();
        // STREAMER_DEBUG_NO_CROSS_CHECK: not looked at here (the spoiled variant).
        // Theirs only while it can still be accepted (a hidden one past its margin does not
        // stand against ours, review round 3).
        let theirs = s.inc.iter().position(|i| i.key == key && i.since.elapsed().as_secs() + ACCEPT_MARGIN_SECS < INVITE_SECS).filter(|_| std::env::var_os("STREAMER_DEBUG_NO_CROSS_CHECK").is_none());
        if theirs.is_some() {
            eprintln!("direct: crossed while ours was made; {} stands", if mine.as_str() < key { "ours" } else { "theirs" });
        }
        match theirs {
            Some(p) if mine.as_str() < key => {
                let i = s.inc.remove(p);
                s.out = Some(Outgoing { id, room: room.into(), key: key.into(), name, my_name, control, since: Instant::now(), away: None });
                (Some(i), None)
            }
            Some(_) => (None, Some((id, control))),
            None => {
                s.out = Some(Outgoing { id, room: room.into(), key: key.into(), name, my_name, control, since: Instant::now(), away: None });
                (None, None)
            }
        }
    };
    if let Some(i) = decline_theirs {
        crate::chats::send_direct(&i.room, &i.key, "decline", &i.id, "crossed");
    }
    if let Some((id, control)) = take_back {
        crate::chats::send_direct(room, key, "cancel", &id, "");
        close_later(control);
    }
    changed();
    Ok(())
}

/// The least time an invite must have left to be accepted: our answer has to reach them
/// before it expires there (making it takes up to `MAKE`).
const ACCEPT_MARGIN_SECS: u64 = 15;

/// Takes our waiting invite back.
pub fn cancel() {
    let Some(o) = st().lock().unwrap().out.take() else { return };
    eprintln!("direct: our invite to {} taken back", crate::api::loggable(&o.name));
    crate::chats::send_direct(&o.room, &o.key, "cancel", &o.id, "");
    close_later(o.control);
    changed();
}

/// Declines invite `id`.
pub fn decline(id: &str) {
    let i = {
        let mut s = st().lock().unwrap();
        let i = s.inc.iter().position(|i| i.id == id).map(|p| s.inc.remove(p));
        i
    };
    if let Some(i) = i {
        eprintln!("direct: declined {}'s invite", crate::api::loggable(&i.name));
        crate::chats::send_direct(&i.room, &i.key, "decline", &i.id, "");
        changed();
    }
}

/// Accepts invite `id`: our answer goes back and the direct connection starts (the room into
/// the background). Blocks up to ~8 s. Off the UI thread.
pub fn accept(id: &str) -> Result<(), String> {
    let app = app().ok_or("no app")?;
    // One direct connection at a time (a card left from before, accepted later, tore the one
    // running down and lost the room, review 2026-12-07).
    if app.direct.lock().unwrap().is_some() {
        return Err(ALREADY.into());
    }
    let i = {
        let mut s = st().lock().unwrap();
        s.inc.retain(|i| !expired(i.since));
        s.inc.iter().find(|i| i.id == id).cloned().ok_or(GONE)?
    };
    if i.since.elapsed() + Duration::from_secs(ACCEPT_MARGIN_SECS) > Duration::from_secs(INVITE_SECS) {
        return Err(EXPIRING.into());
    }
    let _making = Making::take()?;
    let my_name = crate::chats::my_name_in(&i.room).ok_or(NO_CHAT)?;
    let control = media::direct::Control::new(&IceConfig::default())?;
    let (answer, other) = match control.answer(&i.text, &my_name, MAKE) {
        Ok(x) => x,
        Err(e) => {
            close_later(control);
            return Err(e);
        }
    };
    // In one step (review round 6: their cancel between two looks found neither): the card
    // still there (taken back by them meanwhile: no answer to it, review round 3; ours to anyone
    // then stays, round 4), marked as accepted before the answer goes (their "cancel" may come
    // back at once, round 4), and ours to anyone taken back now that the answer is made (a
    // failure above keeps it, round 3; an answer to it from here on is not taken).
    let out = {
        let mut s = st().lock().unwrap();
        if !s.inc.iter().any(|x| x.id == i.id) {
            drop(s);
            close_later(control);
            return Err(TAKEN_BACK.into());
        }
        s.accepted = Some((i.id.clone(), i.key.clone(), control.clone()));
        s.out.take()
    };
    if let Some(o) = out {
        crate::chats::send_direct(&o.room, &o.key, "cancel", &o.id, "");
        close_later(o.control);
        changed();
    }
    // A direct connection that began meanwhile (an answer to ours that came while this one was
    // made, or a pasted text): this one does not go on (it tore the other down, review round 2).
    if app.direct.lock().unwrap().is_some() {
        st().lock().unwrap().accepted = None;
        close_later(control);
        return Err(ALREADY.into());
    }
    if !crate::chats::send_direct(&i.room, &i.key, "answer", &i.id, &answer) {
        st().lock().unwrap().accepted = None;
        close_later(control);
        return Err(OFFLINE.into());
    }
    // The other cards go: one direct connection.
    let rest = std::mem::take(&mut st().lock().unwrap().inc);
    for r in rest.into_iter().filter(|r| r.id != i.id) {
        crate::chats::send_direct(&r.room, &r.key, "decline", &r.id, "");
    }
    eprintln!("direct: accepted {}'s invite", crate::api::loggable(&i.name));
    changed();
    // Not started (it closed the connection): nothing of it kept (review round 6).
    // Named as their chat proved them (the invite text's own name is theirs to choose: a
    // member could have come as anyone there, round 9 of the review).
    let _ = other;
    let r = crate::go_direct(&app, control.clone(), &my_name, &i.name, false);
    let Err(e) = r else { return Ok(()) };
    forget(&control);
    // They took it back: said already.
    if told(&control) {
        return Ok(());
    }
    // They are told, not left waiting for a connection.
    crate::chats::send_direct(&i.room, &i.key, "cancel", &i.id, if e == ALREADY { "busy" } else { "failed" });
    Err(e)
}

/// A step from a member (`chats` hands it over, out of its lock).
/// Invites waiting for an answer here at once, at most.
const MAX_INCOMING: usize = 4;

pub(crate) fn on_step(room: &str, key: &str, name: &str, what: &str, id: &str, text: &str) {
    match what {
        "invite" => {
            let Some(app) = app() else { return };
            // Busy with one already: said so at once.
            if app.direct.lock().unwrap().is_some() {
                crate::chats::send_direct(room, key, "decline", id, "busy");
                return;
            }
            let mine = crate::chats::my_key().unwrap_or_default();
            let mut s = st().lock().unwrap();
            // Ours dropped in a crossing: taken back once the lock is let go (review round 6).
            let mut dropped = None;
            // Both invited each other: the lower key's invite stands, the other goes.
            if s.out.as_ref().is_some_and(|o| o.key == key) {
                // Ours stands only while it can still be accepted there (review round 4).
                let ours_alive = s.out.as_ref().is_some_and(|o| o.since.elapsed().as_secs() + ACCEPT_MARGIN_SECS < INVITE_SECS);
                let ours_stands = mine.as_str() < key && ours_alive;
                eprintln!("direct: crossed; {} stands", if ours_stands { "ours" } else { "theirs" });
                if ours_stands {
                    drop(s);
                    crate::chats::send_direct(room, key, "decline", id, "crossed");
                    return;
                }
                // Ours goes, and they are told: their card for it goes too (the two sides can
                // judge the margin apart by the network's delay, review round 5).
                dropped = s.out.take();
            }
            // Sent again by the same person: the card is replaced, the sound plays once.
            let again = s.inc.iter().any(|i| i.key == key);
            // A few cards at most (round 1 of the 0.5 review: no bound before); more are busy.
            if !again && s.inc.len() >= MAX_INCOMING {
                drop(s);
                crate::chats::send_direct(room, key, "decline", id, "busy");
                return;
            }
            s.inc.retain(|i| i.key != key);
            s.inc.push(Incoming { id: id.into(), room: room.into(), key: key.into(), name: name.into(), text: text.into(), since: Instant::now(), away: None });
            drop(s);
            if let Some(o) = dropped {
                crate::chats::send_direct(&o.room, &o.key, "cancel", &o.id, "");
                close_later(o.control);
            }
            eprintln!("direct: {} invites us from a private chat", crate::api::loggable(&name));
            if !again && crate::chats::sounds() {
                media::sounds::play(media::sounds::Cue::Message);
            }
        }
        "answer" => {
            let o = {
                let mut s = st().lock().unwrap();
                if !s.out.as_ref().is_some_and(|o| o.id == id && o.key == key && !expired(o.since)) {
                    return;
                }
                let o = s.out.take().unwrap();
                // Their "cancel" (it did not start there) may come back at once.
                s.accepted = Some((o.id.clone(), o.key.clone(), o.control.clone()));
                o
            };
            let Some(app) = app() else { return };
            let text = text.to_string();
            // Connecting takes a moment: not on the chat link's thread.
            std::thread::spawn(move || {
                let r = o.control.accept(&text).and_then(|_| crate::go_direct(&app, o.control.clone(), &o.my_name, &o.name, true));
                let stopped = told(&o.control);
                // Not going on: they are told, not left waiting for a connection (review round 3).
                if let (Err(e), false) = (&r, stopped) {
                    crate::chats::send_direct(&o.room, &o.key, "cancel", &o.id, if e == ALREADY { "busy" } else { "failed" });
                }
                match r {
                    Ok(()) => {
                        eprintln!("direct: {} accepted; connecting", crate::api::loggable(&o.name));
                        // Invites to us meanwhile go (one direct connection), as on accepting.
                        let rest = std::mem::take(&mut st().lock().unwrap().inc);
                        for r in rest {
                            crate::chats::send_direct(&r.room, &r.key, "decline", &r.id, "busy");
                        }
                    }
                    Err(e) => {
                        eprintln!("direct: {} accepted, but: {e}", crate::api::loggable(&o.name));
                        forget(&o.control);
                        close_later(o.control.clone());
                        if !stopped {
                            st().lock().unwrap().news = Some((format!("failed:{e}"), o.name.clone()));
                        }
                    }
                }
                changed();
            });
        }
        "decline" => {
            let o = {
                let mut s = st().lock().unwrap();
                if !s.out.as_ref().is_some_and(|o| o.id == id && o.key == key) {
                    return;
                }
                let o = s.out.take().unwrap();
                // Crossed invites: theirs stands, no news.
                if text != "crossed" {
                    s.news = Some((if text == "busy" { "busy".into() } else { "declined".into() }, o.name.clone()));
                }
                o
            };
            eprintln!("direct: {} declined ({})", crate::api::loggable(&o.name), if text.is_empty() { "-".to_string() } else { crate::api::loggable(text) });
            close_later(o.control);
        }
        "cancel" => {
            let ours = {
                let mut s = st().lock().unwrap();
                s.inc.retain(|i| !(i.id == id && i.key == key));
                s.accepted.as_ref().filter(|(a, k, _)| a == id && k == key).map(|(_, _, c)| c.clone())
            };
            // The one accepted, taken back before it connected: that connection closes
            // (not left waiting, review round 3). Its session ends as a lost one does, the
            // room coming back; one not made yet fails to start and comes back the same way
            // (`go_direct`). Nothing else is touched (review round 4: a leave from here raced
            // the session being made and lost the room).
            if ours.as_ref().is_some_and(|c| !c.was_open()) {
                eprintln!("direct: {} did not go on", crate::api::loggable(&name));
            }
            // STREAMER_DEBUG_NO_CANCEL_CLOSE: not closed (the spoiled variant).
            if let Some(c) = ours.filter(|c| !c.was_open()).filter(|_| std::env::var_os("STREAMER_DEBUG_NO_CANCEL_CLOSE").is_none()) {
                eprintln!("direct: ours closes");
                {
                    let mut s = st().lock().unwrap();
                    s.told = Arc::downgrade(&c);
                    s.news = Some((match text { "busy" => "busy", "failed" => "their_failed", _ => "taken_back" }.into(), name.to_string()));
                }
                close_later(c);
            }
        }
        _ => return,
    }
    changed();
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An invite goes once its other side has been away `AWAY`, not for a link made again.
    #[test]
    fn an_invite_goes_with_its_other_side() {
        let t0 = Instant::now();
        let at = |s: u64| t0 + Duration::from_secs(s);
        let mut away = None;
        assert!(!gone(&mut away, true, at(0)));
        assert!(!gone(&mut away, false, at(5)));
        assert!(!gone(&mut away, false, at(36)), "a link is made again for up to 30 s");
        assert!(!gone(&mut away, true, at(37)), "back in time");
        assert!(!gone(&mut away, false, at(40)), "counted anew");
        assert!(!gone(&mut away, false, at(84)));
        assert!(gone(&mut away, false, at(85)));
    }
}
