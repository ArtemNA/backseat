//! Rooms anyone may make (STREAMER_OPEN_ROOMS), on a server that otherwise opens only its owner's.
//!
//! The server makes the code and signs it (`TempKey::make_open`), so it keeps nothing of a room
//! nobody is in, and a made-up code opens none. What one address may take of the server is limited:
//! rooms made, codes tried, connections held.

use axum::http::{HeaderMap, HeaderName};
use std::collections::HashMap;
use std::net::{IpAddr, Ipv6Addr};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Rooms one address may make in an hour.
pub const MADE_PER_HOUR: u32 = 20;
/// The task before a room is made (`protocol::make`): so many zero bits, about 130,000 tries.
pub const TASK_BITS: u32 = 17;
/// One bit more, twice the work, after each so many rooms the address made in the hour.
const HARDER_EVERY: u32 = 5;
/// The pages rooms are made from, unless the settings name others.
pub const SITES: &str = "https://artemna.github.io";
/// Codes that open nothing, from one address in a minute; then none of its codes is looked at until
/// the minute is over.
pub const WRONG_PER_MINUTE: u32 = 60;
/// A wrong password counts as so many wrong codes: ten of them in a minute.
pub(crate) const WRONG_PASSWORD: u32 = 6;
/// Connections one address may hold, and lines of them (`many`): a tenth of all.
pub const HELD: usize = crate::MAX_CONNECTIONS / 10;
pub const HELD_LINES: usize = crate::MAX_LINES_IN_ALL / 10;
/// Addresses kept count of; those with nothing left to count go first.
const MAX_ADDRESSES: usize = 20_000;

#[derive(Clone, Copy)]
struct Count {
    since: Instant,
    n: u32,
}

impl Count {
    fn now(&mut self, now: Instant, per: Duration) -> &mut u32 {
        if now.duration_since(self.since) >= per {
            *self = Self { since: now, n: 0 };
        }
        &mut self.n
    }
}

const HOUR: Duration = Duration::from_secs(3600);
const MINUTE: Duration = Duration::from_secs(60);

struct Seen {
    made: Count,
    wrong: Count,
    /// Connections, and lines of them.
    held: [usize; 2],
}

pub struct Open {
    /// The header in which the proxy in front of us names who asks.
    header: Option<HeaderName>,
    /// Origins of the pages rooms are made from.
    sites: Vec<String>,
    pub(crate) home: u8,
    seen: Mutex<HashMap<IpAddr, Seen>>,
}

impl Open {
    /// `header`: only one that the proxy sets itself, whatever the client sent; else anyone gets
    /// around the limits. None for a name that is no header's.
    pub fn new(header: Option<&str>) -> Option<Self> {
        let header = match header {
            Some(h) => Some(h.parse().ok()?),
            None => None,
        };
        Some(Self { header, sites: Self::read_sites(SITES), home: 0, seen: Mutex::default() })
    }

    fn read_sites(sites: &str) -> Vec<String> {
        sites.split(',').map(|s| s.trim().trim_end_matches('/').to_ascii_lowercase()).filter(|s| !s.is_empty()).collect()
    }

    /// `sites`: origins (`https://host`), comma-separated.
    pub fn with_sites(self, sites: &str) -> Self {
        Self { sites: Self::read_sites(sites), ..self }
    }

    /// This server's number among those that share a secret: the codes made here carry it. None: too big.
    pub fn with_home(self, home: u8) -> Option<Self> {
        (home <= protocol::temp::MAX_HOME).then_some(Self { home, ..self })
    }

    /// Whether who asks is no browser, or one on a page of ours: a browser always names the page.
    /// Another program can name what it likes; this only keeps other sites' visitors from it.
    pub(crate) fn from_ours(&self, headers: &HeaderMap) -> bool {
        headers.get(axum::http::header::ORIGIN).is_none_or(|o| o.to_str().is_ok_and(|o| self.sites.iter().any(|s| s.eq_ignore_ascii_case(o))))
    }

    /// Who asks. None: not known, so not limited; a private address is a proxy's, and all who come
    /// through it would share one limit.
    pub(crate) fn who(&self, headers: &HeaderMap, socket: Option<IpAddr>) -> Option<IpAddr> {
        let ip = match &self.header {
            Some(h) => headers.get(h)?.to_str().ok()?.trim().parse().ok()?,
            None => socket.filter(|ip| !inner(ip.to_canonical()))?,
        };
        Some(match ip.to_canonical() {
            // One home has a whole /64.
            IpAddr::V6(v6) => {
                let s = v6.segments();
                Ipv6Addr::new(s[0], s[1], s[2], s[3], 0, 0, 0, 0).into()
            }
            v4 => v4,
        })
    }

    fn with<R>(&self, who: IpAddr, now: Instant, f: impl FnOnce(&mut Seen) -> R) -> Option<R> {
        let mut seen = self.seen.lock().unwrap();
        if seen.len() >= MAX_ADDRESSES && !seen.contains_key(&who) {
            let over = |c: &Count, per| c.n == 0 || now.duration_since(c.since) >= per;
            seen.retain(|_, s| s.held != [0, 0] || !over(&s.made, HOUR) || !over(&s.wrong, MINUTE));
            if seen.len() >= MAX_ADDRESSES {
                return None;
            }
        }
        let none = Count { since: now, n: 0 };
        Some(f(seen.entry(who).or_insert(Seen { made: none, wrong: none, held: [0, 0] })))
    }

    /// The task for `who`'s next room, in bits; None: no more rooms for now.
    pub(crate) fn task(&self, who: Option<IpAddr>, now: Instant) -> Option<u32> {
        let made = who.map_or(Some(0), |who| self.with(who, now, |s| *s.made.now(now, HOUR)))?;
        (made < MADE_PER_HOUR).then_some(TASK_BITS + made / HARDER_EVERY)
    }

    /// Whether `who` may make one more room; counts it.
    pub(crate) fn make(&self, who: Option<IpAddr>, now: Instant) -> bool {
        let Some(who) = who else { return true };
        self.with(who, now, |s| {
            let n = s.made.now(now, HOUR);
            *n += u32::from(*n < MADE_PER_HOUR + 1);
            *n <= MADE_PER_HOUR
        })
        .unwrap_or(false)
    }

    pub(crate) fn may_try(&self, who: Option<IpAddr>, now: Instant) -> bool {
        who.is_none_or(|who| self.with(who, now, |s| *s.wrong.now(now, MINUTE) < WRONG_PER_MINUTE).unwrap_or(true))
    }

    /// `by`: how many wrong codes it counts for.
    pub(crate) fn wrong(&self, who: Option<IpAddr>, now: Instant, by: u32) {
        if let Some(who) = who {
            self.with(who, now, |s| *s.wrong.now(now, MINUTE) += by);
        }
    }

    /// A place for one more connection of `who`, or `line` of one, for as long as it is kept; None:
    /// it holds enough.
    pub(crate) fn hold(self: &Arc<Self>, who: Option<IpAddr>, line: bool, now: Instant) -> Option<Held> {
        let Some(who) = who else { return Some(Held(None)) };
        let taken = self.with(who, now, |s| {
            let held = &mut s.held[line as usize];
            let free = *held < if line { HELD_LINES } else { HELD };
            *held += usize::from(free);
            free
        });
        match taken {
            Some(true) => Some(Held(Some((self.clone(), who, line)))),
            Some(false) => None,
            // Not counted.
            None => Some(Held(None)),
        }
    }
}

pub(crate) struct Held(Option<(Arc<Open>, IpAddr, bool)>);

impl Drop for Held {
    fn drop(&mut self) {
        if let Some((open, who, line)) = &self.0 {
            if let Some(s) = open.seen.lock().unwrap().get_mut(who) {
                s.held[*line as usize] -= 1;
            }
        }
    }
}

/// An address inside someone's network.
fn inner(ip: IpAddr) -> bool {
    match ip {
        // 100.64.0.0/10: shared by a provider's customers, or a hosting service's own network.
        IpAddr::V4(a) => a.is_loopback() || a.is_private() || a.is_link_local() || (a.octets()[0] == 100 && a.octets()[1] & 0xc0 == 64),
        IpAddr::V6(a) => a.is_loopback() || a.is_unique_local() || a.is_unicast_link_local(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ip(s: &str) -> Option<IpAddr> {
        Some(s.parse().unwrap())
    }

    #[test]
    fn who_asks() {
        let headers = HeaderMap::from_iter([("x-real".parse().unwrap(), "203.0.113.7".parse().unwrap())]);
        let by = |header, socket| Open::new(header).unwrap().who(&headers, ip(socket));
        assert_eq!(by(Some("x-real"), "10.0.0.1"), ip("203.0.113.7"));
        assert_eq!(by(Some("x-other"), "198.51.100.1"), None, "the proxy did not say");
        assert_eq!(by(None, "198.51.100.1"), ip("198.51.100.1"), "a header nobody vouches for is not believed");
        for proxy in ["127.0.0.1", "10.1.2.3", "100.64.0.9", "::1", "fd00::1", "::ffff:10.0.0.1"] {
            assert_eq!(by(None, proxy), None, "{proxy}");
        }
        assert_eq!(by(None, "2001:db8:1:2:3:4:5:6"), by(None, "2001:db8:1:2:ffff::1"), "one home");
        assert_ne!(by(None, "2001:db8:1:2::1"), by(None, "2001:db8:1:3::1"));
        assert!(Open::new(Some("not a header")).is_none());
    }

    #[test]
    fn limits_are_each_addresss_own_and_pass() {
        let (o, t) = (Arc::new(Open::new(None).unwrap()), Instant::now());
        let (a, b) = (ip("198.51.100.1"), ip("198.51.100.2"));
        assert!((0..MADE_PER_HOUR).all(|_| o.make(a, t)));
        assert!(!o.make(a, t) && o.make(b, t));
        assert_eq!((o.task(a, t), o.task(b, t), o.task(None, t)), (None, Some(TASK_BITS), Some(TASK_BITS)));
        (1..HARDER_EVERY).for_each(|_| assert!(o.make(b, t)));
        assert_eq!(o.task(b, t), Some(TASK_BITS + 1));
        assert!(!o.make(a, t + MINUTE) && o.make(a, t + HOUR));

        (0..WRONG_PER_MINUTE).for_each(|_| o.wrong(a, t, 1));
        assert!(!o.may_try(a, t) && o.may_try(b, t) && o.may_try(a, t + MINUTE));

        let mut held: Vec<Held> = (0..HELD).map(|_| o.hold(a, false, t).unwrap()).collect();
        assert!(o.hold(a, false, t).is_none() && o.hold(b, false, t).is_some());
        assert!((0..HELD_LINES).all(|_| o.hold(a, true, t).map(|h| held.push(h)).is_some()) && o.hold(a, true, t).is_none(), "lines have their own");
        assert!(o.hold(a, false, t).is_none() && o.hold(b, true, t).is_some());
        held.clear();
        assert!(o.hold(a, false, t).is_some() && o.hold(a, true, t).is_some());

        assert!((0..1000).all(|_| o.make(None, t) && o.hold(None, false, t).is_some()), "nobody known: no limit");
    }

    #[test]
    fn a_browser_makes_rooms_on_our_pages_only() {
        let o = Open::new(None).unwrap();
        let from = |o: &Open, origin: &str| o.from_ours(&HeaderMap::from_iter([(axum::http::header::ORIGIN, origin.parse().unwrap())]));
        assert!(o.from_ours(&HeaderMap::new()), "the app names none");
        assert!(from(&o, "https://artemna.github.io") && !from(&o, "https://artemna.github.io.example.org") && !from(&o, "null"));
        let o = o.with_sites("https://a.example/, http://localhost:8000");
        assert!(from(&o, "https://a.example") && from(&o, "http://localhost:8000") && !from(&o, "https://artemna.github.io"));
    }

    #[test]
    fn counts_do_not_grow_without_end() {
        let (o, t) = (Arc::new(Open::new(None).unwrap()), Instant::now());
        let nth = |i: usize| Some(IpAddr::V4((0x0100_0000 + i as u32).into()));
        (0..MAX_ADDRESSES).for_each(|i| assert!(o.make(nth(i), t)));
        assert!(!o.make(nth(MAX_ADDRESSES), t), "too many to count: no more rooms for now");
        assert!(o.make(nth(0), t), "those counted go on");
        assert!(o.make(nth(MAX_ADDRESSES), t + HOUR));
        assert_eq!(o.seen.lock().unwrap().len(), 1);
    }
}
