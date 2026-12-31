//! Viewer-side estimate of the host's pipeline running time, from ping/pong over the link.
//! Within a sliding window the ping with the lowest round trip wins; its error is at most
//! half of that round trip. The window follows clock drift between the two machines, which
//! a single best-ever estimate does not (stage 1: ~1 ms per 30 s of apparent creep).

use std::collections::VecDeque;
use std::sync::atomic::{AtomicI64, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Pings sent every 200 ms, so this is about 10 s.
const WINDOW: usize = 50;

/// The pause between two pings.
pub const PING_EVERY: Duration = Duration::from_millis(200);
/// While the pair's own link answers, the signaling server carries a ping only this often, for its
/// own round trip in the stream's details: each one is two messages through it, and at every
/// `PING_EVERY` the viewers were most of a busy server's work.
const SERVER_PING_EVERY: Duration = Duration::from_secs(5);
/// The pair's own link counts as answering for this long after a pong over it.
const LINK_ANSWERS: Duration = Duration::from_secs(2);

#[derive(Clone)]
pub struct HostClock {
    base: Instant,
    offset_ns: Arc<AtomicI64>,
    best_rtt_ns: Arc<AtomicU64>,
    samples: Arc<Mutex<VecDeque<(u64, i64)>>>,
    /// The latest round trip of a ping through the signaling server (u64::MAX: none yet).
    server_rtt_ns: Arc<AtomicU64>,
    /// When the pair's own link last answered a ping (`local_ns`; u64::MAX: never).
    link_pong_ns: Arc<AtomicU64>,
}

impl Default for HostClock {
    fn default() -> Self {
        Self {
            base: Instant::now(),
            offset_ns: Arc::new(AtomicI64::new(0)),
            best_rtt_ns: Arc::new(AtomicU64::new(u64::MAX)),
            samples: Arc::default(),
            server_rtt_ns: Arc::new(AtomicU64::new(u64::MAX)),
            link_pong_ns: Arc::new(AtomicU64::new(u64::MAX)),
        }
    }
}

impl HostClock {
    pub fn local_ns(&self) -> u64 {
        self.base.elapsed().as_nanos() as u64
    }

    /// Host running time now, or None before the first pong.
    pub fn host_now(&self) -> Option<u64> {
        if self.best_rtt_ns.load(Ordering::Relaxed) == u64::MAX {
            return None;
        }
        Some((self.local_ns() as i64 + self.offset_ns.load(Ordering::Relaxed)) as u64)
    }

    /// Handles "pong <sent_local_ns> <host_running_ns>". Returns the round trip.
    pub fn on_pong(&self, payload: &str) -> Option<u64> {
        let now = self.local_ns();
        let (sent, host) = payload.split_once(' ')?;
        let (sent, host): (u64, u64) = (sent.parse().ok()?, host.parse().ok()?);
        let rtt = now.checked_sub(sent)?;
        let offset = host as i64 + rtt as i64 / 2 - now as i64;
        let mut s = self.samples.lock().unwrap();
        s.push_back((rtt, offset));
        if s.len() > WINDOW {
            s.pop_front();
        }
        let &(best_rtt, best_offset) = s.iter().min_by_key(|(r, _)| *r).unwrap();
        self.best_rtt_ns.store(best_rtt, Ordering::Relaxed);
        self.offset_ns.store(best_offset, Ordering::Relaxed);
        Some(rtt)
    }

    /// A pong over the pair's own link.
    pub fn on_link_pong(&self, payload: &str) {
        if self.on_pong(payload).is_some() {
            self.link_pong_ns.store(self.local_ns(), Ordering::Relaxed);
        }
    }

    /// Whether a ping is due through the signaling server too, `last` ago the one before: each
    /// time while the pair's own link does not answer, seldom while it does.
    pub fn server_ping_due(&self, last: Option<Duration>) -> bool {
        let answered = self.link_pong_ns.load(Ordering::Relaxed);
        let answers = answered != u64::MAX && self.local_ns().saturating_sub(answered) < LINK_ANSWERS.as_nanos() as u64;
        !answers || last.is_none_or(|l| l >= SERVER_PING_EVERY)
    }

    pub fn note_server_rtt(&self, rtt: u64) {
        self.server_rtt_ns.store(rtt, Ordering::Relaxed);
    }

    /// The latest round trip through the signaling server.
    pub fn server_rtt_ns(&self) -> Option<u64> {
        match self.server_rtt_ns.load(Ordering::Relaxed) {
            u64::MAX => None,
            v => Some(v),
        }
    }

    pub fn best_rtt_ns(&self) -> Option<u64> {
        match self.best_rtt_ns.load(Ordering::Relaxed) {
            u64::MAX => None,
            v => Some(v),
        }
    }
}

/// Host side: pipeline running time in ns.
pub fn running_time(pipeline: &gst::Pipeline) -> Option<u64> {
    use gst::prelude::*;
    Some(pipeline.clock()?.time().nseconds() - pipeline.base_time()?.nseconds())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_server_carries_few_pings_while_the_link_answers() {
        let c = HostClock::default();
        let ms = |n| Some(Duration::from_millis(n));
        // No word over the link yet, or a friend's app that never answers there: as ever.
        assert!(c.server_ping_due(None) && c.server_ping_due(ms(200)));
        // Not a pong: the link does not answer by that.
        c.on_link_pong("nonsense");
        assert!(c.server_ping_due(ms(200)));
        c.on_link_pong(&format!("{} 5000", c.local_ns()));
        assert_eq!(c.host_now().map(|n| n / 1_000_000_000), Some(0));
        assert!(!c.server_ping_due(ms(200)) && !c.server_ping_due(ms(4900)));
        assert!(c.server_ping_due(ms(5000)) && c.server_ping_due(None));
        // The link broke: the clock goes on by the server's pings.
        c.link_pong_ns.store(0, Ordering::Relaxed);
        let late = HostClock { base: Instant::now().checked_sub(Duration::from_secs(3)).unwrap(), ..c };
        assert!(late.server_ping_due(ms(200)));
    }
}
