//! "Invisible here": rooms the user stays connected to without being shown to the others
//! (`protocol::PeerInfo::hidden`, `media::session::Session::set_hide`). The choice is the
//! person's: kept in the state file, and the same on all their devices (`chat::HiddenRoom`).

use crate::{chats, state_load, state_update, App};
use chat::HiddenRoom;
use media::session::{Hiding, Session};
use std::sync::{Arc, Mutex};

const STATE: &str = "hiddenRooms";

/// The choices as kept; None: not read yet.
static ROOMS: Mutex<Option<Vec<HiddenRoom>>> = Mutex::new(None);

fn with<R>(f: impl FnOnce(&mut Vec<HiddenRoom>) -> R) -> R {
    let mut rooms = ROOMS.lock().unwrap_or_else(|e| e.into_inner());
    f(rooms.get_or_insert_with(|| state_load().get(STATE).and_then(|v| serde_json::from_value(v.clone()).ok()).unwrap_or_default()))
}

fn keep() {
    state_update(|st| {
        st.insert(STATE.into(), with(|r| serde_json::to_value(&*r).unwrap_or_default()));
    });
}

/// Another person uses the app here now: where the one before was hidden is not theirs. Before
/// the choices are read.
pub(crate) fn forget() {
    state_update(|st| {
        st.remove(STATE);
    });
}

/// Whether the user wants to be hidden in `room` (its code).
pub fn wanted(room: &str) -> bool {
    with(|all| all.iter().any(|r| r.room == room && r.on))
}

/// The later choice for each room; true when that changes ours.
fn merge(ours: &mut Vec<HiddenRoom>, theirs: Vec<HiddenRoom>) -> bool {
    let mut changed = false;
    for t in theirs {
        match ours.iter_mut().find(|o| o.room == t.room) {
            // Of two made at once: hidden.
            Some(o) if (t.at, t.on) > (o.at, o.on) => *o = t,
            Some(_) => continue,
            None => ours.push(t),
        }
        changed = true;
    }
    if changed {
        // The same order on every device; the oldest go when there are too many.
        ours.sort_by(|a, b| b.at.cmp(&a.at).then_with(|| a.room.cmp(&b.room)));
        ours.truncate(chat::MAX_HIDDEN_ROOMS);
    }
    changed
}

/// The user's choice for `room`. Later than any other for it, whatever our devices' clocks say.
pub fn set(app: &Arc<App>, room: &str, on: bool) {
    with(|all| {
        let last = all.iter().find(|r| r.room == room).map_or(0, |r| r.at);
        merge(all, vec![HiddenRoom { room: room.into(), on, at: chat::now_ms().max(last + 1) }])
    });
    eprintln!("rooms: {room}: {}", if on { "hidden from now on" } else { "shown from now on" });
    take_up(app.clone());
}

/// Another device of ours says where we are hidden.
pub(crate) fn heard(rooms: Vec<HiddenRoom>) {
    if with(|all| merge(all, rooms)) {
        if let Some(app) = crate::dm_direct::app() {
            take_up(app);
        }
    }
}

/// Off the caller's thread: links close with a hiding, and the state file is written.
fn take_up(app: Arc<App>) {
    std::thread::spawn(move || {
        keep();
        tend(&app);
        chats::bump();
    });
}

/// Every room as the user wants it, and the chats as the rooms are. Every second (`devices`).
pub(crate) fn tend(app: &App) {
    let mut waits = vec![];
    for s in crate::devices::sessions(app) {
        let want = wanted(&s.room);
        if s.hiding().wanted != want {
            s.set_hide(want);
        }
        s.tend_hidden();
        look(&s);
        let names = waiting(&s);
        if !names.is_empty() {
            waits.push((s.room.clone(), names));
        }
    }
    chats::set_waiting(&waits);
    chats::set_hidden_rooms(&with(|r| r.clone()));
}

/// Tells the room's chat which members are not shown, to not tell of them itself.
pub(crate) fn look(s: &Session) {
    let peers = s.peers();
    let listed = peers.iter().map(|p| p.id).collect();
    chats::set_hidden(&s.room, peers.iter().filter(|p| p.hidden && p.id != s.id).map(|p| p.id).collect(), &listed);
}

/// How it is in the room `room` of ours now; None: not connected there.
pub fn state(app: &App, room: &str) -> Option<Hiding> {
    crate::devices::sessions(app).iter().find(|s| s.room == room).map(|s| Hiding { wanted: wanted(room), ..s.hiding() })
}

/// Who in the room of `s` has an app that knows of no hidden members: the chat with them waits
/// while we are hidden, and we hear nothing of their voice or game. Empty when we are not.
pub(crate) fn waiting(s: &Session) -> Vec<String> {
    if !s.hiding().now {
        return vec![];
    }
    let peers = s.peers();
    // (Under our own name: most likely a device of ours that is not updated yet.)
    let me = peers.iter().find(|p| p.id == s.id).map(|p| p.name.clone());
    peers.into_iter().filter(|p| p.id != s.id && !p.meets_hidden && Some(&p.name) != me.as_ref()).map(|p| p.name).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_later_choice_holds_on_every_device() {
        let r = |room: &str, on, at| HiddenRoom { room: room.into(), on, at };
        let (mut pc, mut phone) = (vec![r("a", true, 5)], vec![r("a", false, 7), r("b", true, 1)]);
        assert!(!merge(&mut phone, pc.clone()), "an earlier one changes nothing");
        assert!(merge(&mut pc, phone.clone()));
        assert_eq!(pc, phone);
        assert!(!merge(&mut pc, phone.clone()), "said back: no end of it otherwise");
        // At once: hidden, on both.
        let (mut x, mut y) = (vec![r("a", true, 9)], vec![r("a", false, 9)]);
        merge(&mut x, y.clone());
        merge(&mut y, x.clone());
        assert_eq!((&x, &y), (&vec![r("a", true, 9)], &vec![r("a", true, 9)]));
        merge(&mut x, (0..500).map(|i| r(&format!("n{i}"), true, i)).collect());
        assert_eq!((x.len(), x.iter().map(|r| r.at).min()), (chat::MAX_HIDDEN_ROOMS, Some(300)));
    }
}
