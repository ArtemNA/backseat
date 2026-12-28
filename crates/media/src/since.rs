//! Since when each member is in voice or streams, and since when there is someone in voice at
//! all. The server knows nothing of voice and no times, so the members tell each other for how
//! long already (not at what hour: their clocks differ), and whoever comes later is told too.
//! A version that tells no times: known only when we saw it begin.

use protocol::PeerId;
use std::collections::HashMap;

/// Times are ms on `now`'s scale; they may be before its zero.
pub type Ms = i64;

/// The longest time taken from another member.
const MAX_SECS: i64 = 30 * 24 * 3600;
/// Who joins voice before hearing who is in it takes it for empty; those in it answer within this.
const HEARING: Ms = 5000;

/// Ms since this process first asked. Not an `Instant`: on Windows one cannot be earlier than the
/// computer's start, and a friend may be in voice for longer than ours is on.
pub fn now() -> Ms {
    static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    START.get_or_init(std::time::Instant::now).elapsed().as_millis() as Ms
}

/// Since when we are in voice, to go on from there (`Session::join_voice_since`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Began {
    pub mine: Ms,
    /// Since when there was someone in voice, if known.
    pub room: Option<Ms>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Room {
    #[default]
    Nobody,
    Since(Ms),
    /// Someone is, for we do not know how long.
    Unknown,
}

/// The times of one room.
#[derive(Default)]
pub struct Times {
    mine: Option<Ms>,
    /// The others in voice; None: not known since when.
    others: HashMap<PeerId, Option<Ms>>,
    room: Room,
    my_stream: Option<Ms>,
    streams: HashMap<PeerId, Ms>,
}

impl Times {
    /// We joined voice, going on from `began` when it was only interrupted.
    pub fn joined(&mut self, began: Option<Began>, now: Ms) {
        let mine = began.map_or(now, |b| b.mine);
        self.mine = Some(mine);
        let before = began.and_then(|b| b.room);
        self.room = match self.room {
            Room::Nobody => Room::Since(before.unwrap_or(mine).min(mine)),
            Room::Since(at) => Room::Since(before.unwrap_or(at).min(at)),
            Room::Unknown => before.map_or(Room::Unknown, Room::Since),
        };
    }

    pub fn left(&mut self) {
        self.mine = None;
        self.look();
    }

    /// `id` is in voice; `fresh`: joined just now.
    pub fn entered(&mut self, id: PeerId, fresh: bool, now: Ms) {
        if self.others.contains_key(&id) {
            return;
        }
        self.others.insert(id, fresh.then_some(now));
        self.room = match self.room {
            Room::Nobody if fresh => Room::Since(now),
            // They were in before us, though we took it for empty.
            Room::Since(at) if fresh || now - at > HEARING => Room::Since(at),
            _ => Room::Unknown,
        };
    }

    pub fn gone(&mut self, id: PeerId) {
        self.others.remove(&id);
        self.look();
    }

    fn look(&mut self) {
        if self.mine.is_none() && self.others.is_empty() {
            self.room = Room::Nobody;
        }
    }

    /// What we tell of voice: our seconds in it, and the room's if known.
    pub fn say_voice(&self, now: Ms) -> Option<String> {
        let secs = |at: Ms| (now - at).max(0) / 1000;
        let mine = secs(self.mine?);
        Some(match self.room {
            Room::Since(at) => format!("{mine} {}", secs(at)),
            _ => mine.to_string(),
        })
    }

    /// `id` told its times (`say_voice`).
    pub fn told_voice(&mut self, id: PeerId, said: &str, now: Ms) {
        let mut said = said.split(' ').map(|s| ago(s, now));
        let (Some(Some(theirs)), Some(at)) = (said.next(), self.others.get_mut(&id)) else { return };
        *at = Some(theirs);
        // Whoever knows of the longest is right.
        if let Some(room) = said.next().flatten() {
            self.room = Room::Since(match self.room {
                Room::Since(at) => at.min(room),
                _ => room,
            });
        }
    }

    pub fn stream(&mut self, since: Option<Ms>) {
        self.my_stream = since;
    }

    pub fn say_stream(&self, now: Ms) -> Option<String> {
        self.my_stream.map(|at| ((now - at).max(0) / 1000).to_string())
    }

    /// `id` streams, or no more; `was`: it did before this news.
    pub fn streams(&mut self, id: PeerId, on: bool, was: bool, now: Ms) {
        if !on {
            self.streams.remove(&id);
        } else if !was {
            self.streams.insert(id, now);
        }
    }

    pub fn told_stream(&mut self, id: PeerId, said: &str, now: Ms) {
        if let Some(at) = ago(said, now) {
            self.streams.insert(id, at);
        }
    }

    pub fn my_stream(&self) -> Option<Ms> {
        self.my_stream
    }

    pub fn stream_of(&self, id: PeerId) -> Option<Ms> {
        self.streams.get(&id).copied()
    }

    pub fn voice_of(&self, id: PeerId) -> Option<Ms> {
        self.others.get(&id).copied().flatten()
    }

    pub fn began(&self) -> Option<Began> {
        self.mine.map(|mine| Began { mine, room: self.room() })
    }

    /// Since when there is someone in voice; None: nobody, or not known.
    pub fn room(&self) -> Option<Ms> {
        match self.room {
            Room::Since(at) => Some(at),
            _ => None,
        }
    }
}

fn ago(secs: &str, now: Ms) -> Option<Ms> {
    secs.parse::<u32>().ok().map(|s| now - i64::from(s).min(MAX_SECS) * 1000)
}

#[cfg(test)]
mod tests {
    use super::*;

    const MIN: Ms = 60_000;

    /// The first one leaves, and one who comes after that still learns since when voice goes on.
    #[test]
    fn the_rooms_time_outlives_who_began_it() {
        let (mut b, mut c) = (Times::default(), Times::default());
        b.entered(1, true, 0);
        b.joined(None, 10 * MIN);
        b.gone(1);
        assert_eq!((b.room(), b.began().unwrap().mine), (Some(0), 10 * MIN));
        // The newcomer's scale is another: their computers do not agree on the time.
        let (theirs, ours) = (30 * MIN, 5 * MIN);
        c.entered(2, false, ours);
        assert_eq!((c.voice_of(2), c.room()), (None, None));
        c.told_voice(2, &b.say_voice(theirs).unwrap(), ours);
        assert_eq!((c.voice_of(2), c.room()), (Some(ours - 20 * MIN), Some(ours - 30 * MIN)));
        c.gone(2);
        assert_eq!(c.room(), None);
        c.joined(None, 6 * MIN);
        assert_eq!(c.room(), Some(6 * MIN), "nobody was left: from the start");
    }

    #[test]
    fn an_interrupted_voice_goes_on() {
        let (mut a, mut b) = (Times::default(), Times::default());
        a.joined(None, 0);
        let began = a.began();
        a.left();
        assert_eq!(a.began(), None);
        a.joined(began, 3 * MIN);
        b.entered(1, true, 3 * MIN);
        assert_eq!(b.voice_of(1), Some(3 * MIN));
        b.told_voice(1, &a.say_voice(3 * MIN).unwrap(), 3 * MIN);
        assert_eq!((b.voice_of(1), b.room()), (Some(0), Some(0)));
    }

    /// Beside an older version, which tells nothing.
    #[test]
    fn what_nobody_told_is_not_made_up() {
        let mut t = Times::default();
        // Joined at once on coming in, before the answer of who sat there.
        t.joined(None, 0);
        t.entered(1, false, 300);
        assert_eq!((t.voice_of(1), t.room(), t.say_voice(2000).as_deref()), (None, None, Some("2")));
        // Seen to join: known.
        t.entered(2, true, MIN);
        assert_eq!((t.voice_of(2), t.room()), (Some(MIN), None));
        t.told_voice(2, "40 900", 2 * MIN);
        assert_eq!(t.room(), Some(2 * MIN - 900_000));
        // One we only missed the joining of, in a break: ours stays known.
        let mut t = Times::default();
        t.joined(None, 0);
        t.entered(1, false, MIN);
        assert_eq!((t.voice_of(1), t.room()), (None, Some(0)));
    }

    #[test]
    fn nonsense_is_not_taken() {
        let mut t = Times::default();
        t.told_voice(1, "5 5", 0);
        assert_eq!((t.voice_of(1), t.room()), (None, None), "not in voice");
        t.entered(1, true, 0);
        for said in ["", "-5", "x 7", "1e9"] {
            t.told_voice(1, said, MIN);
        }
        assert_eq!((t.voice_of(1), t.room()), (Some(0), Some(0)));
        t.told_voice(1, "4000000000", 0);
        assert_eq!(t.voice_of(1), Some(-MAX_SECS * 1000));
    }

    #[test]
    fn a_stream_counts_from_its_start() {
        let mut t = Times::default();
        t.streams(1, true, false, MIN);
        t.streams(1, true, true, 2 * MIN);
        assert_eq!(t.stream_of(1), Some(MIN));
        t.told_stream(1, "120", 2 * MIN);
        assert_eq!(t.stream_of(1), Some(0));
        t.streams(1, false, true, 3 * MIN);
        assert_eq!(t.stream_of(1), None);
        t.streams(2, true, true, MIN);
        assert_eq!(t.stream_of(2), None, "it streamed before we came, and did not say since when");
    }
}
