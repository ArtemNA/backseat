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
/// Codes that open nothing, from one address in a minute; then none of its codes is looked at until
/// the minute is over.
pub const WRONG_PER_MINUTE: u32 = 60;
/// Connections one address may hold, each line of `many` too: a tenth of all.
pub const HELD: usize = crate::MAX_CONNECTIONS / 10;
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
    held: usize,
}

pub struct Open {
    /// The header in which the proxy in front of us names who asks.
    header: Option<HeaderName>,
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
        Some(Self { header, seen: Mutex::default() })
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
            seen.retain(|_, s| s.held > 0 || !over(&s.made, HOUR) || !over(&s.wrong, MINUTE));
            if seen.len() >= MAX_ADDRESSES {
                return None;
            }
        }
        let none = Count { since: now, n: 0 };
        Some(f(seen.entry(who).or_insert(Seen { made: none, wrong: none, held: 0 })))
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

    pub(crate) fn wrong(&self, who: Option<IpAddr>, now: Instant) {
        if let Some(who) = who {
            self.with(who, now, |s| *s.wrong.now(now, MINUTE) += 1);
        }
    }

    /// A place for one more connection of `who`, for as long as it is kept; None: it holds enough.
    pub(crate) fn hold(self: &Arc<Self>, who: Option<IpAddr>, now: Instant) -> Option<Held> {
        let Some(who) = who else { return Some(Held(None)) };
        let taken = self.with(who, now, |s| {
            let free = s.held < HELD;
            s.held += usize::from(free);
            free
        });
        match taken {
            Some(true) => Some(Held(Some((self.clone(), who)))),
            Some(false) => None,
            // Not counted.
            None => Some(Held(None)),
        }
    }
}

pub(crate) struct Held(Option<(Arc<Open>, IpAddr)>);

impl Drop for Held {
    fn drop(&mut self) {
        if let Some((open, who)) = &self.0 {
            if let Some(s) = open.seen.lock().unwrap().get_mut(who) {
                s.held -= 1;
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
        assert!(!o.make(a, t + MINUTE) && o.make(a, t + HOUR));

        (0..WRONG_PER_MINUTE).for_each(|_| o.wrong(a, t));
        assert!(!o.may_try(a, t) && o.may_try(b, t) && o.may_try(a, t + MINUTE));

        let mut held: Vec<Held> = (0..HELD).map(|_| o.hold(a, t).unwrap()).collect();
        assert!(o.hold(a, t).is_none() && o.hold(b, t).is_some());
        held.pop();
        assert!(o.hold(a, t).is_some());

        assert!((0..1000).all(|_| o.make(None, t) && o.hold(None, t).is_some()), "nobody known: no limit");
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
