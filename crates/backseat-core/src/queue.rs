//! Slower actions, off the UI thread, each in the queue of what it changes (`Group`): two that
//! change one thing never overtake each other, wherever they are asked from, and a slow one
//! holds up only its own queue.
//!
//! A queue has a thread while it has something to do. An action never waits for another queue
//! (two could block each other for good), so `wait` and `settle` refuse to run inside one.

use std::cell::Cell;
use std::collections::{HashMap, VecDeque};
use std::sync::mpsc::{channel, Receiver};
use std::sync::Mutex;
use std::time::Duration;

/// What an action changes.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Group {
    /// Our voice, its settings, and the microphone test.
    Voice,
    /// Our stream.
    Stream,
    /// The file with the settings and rooms (`state_update`).
    Settings,
}

/// Why an action asked with `wait` gave no answer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refused {
    /// Those before it did not end in time: it was taken back and will not run.
    Busy,
    /// It panicked (the log says where).
    Broke,
    /// Asked from inside a queue.
    Inside,
}

type Job = Box<dyn FnOnce() + Send>;

struct Action {
    id: u64,
    /// `latest`: what a newer one of the same kind replaces.
    kind: Option<&'static str>,
    job: Job,
}

#[derive(Default)]
struct Queues {
    ids: u64,
    /// The actions still waiting. A group is here as long as its thread runs.
    waiting: HashMap<Group, VecDeque<Action>>,
}

static QUEUES: Mutex<Option<Queues>> = Mutex::new(None);

thread_local! {
    static INSIDE: Cell<bool> = const { Cell::new(false) };
}

fn queues<R>(f: impl FnOnce(&mut Queues) -> R) -> R {
    f(QUEUES.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert_default())
}

/// Runs `f` after everything asked of `group` before. The answer comes on the channel, or an
/// error if `f` panicked.
pub fn add<R: Send + 'static>(group: Group, f: impl FnOnce() -> R + Send + 'static) -> Receiver<R> {
    put(group, None, f).1
}

/// As `add`, for an action that says the state wanted ("on", never "the other one"): one of the
/// same `kind` still waiting is dropped (its channel gives an error), those of other kinds stay.
pub fn latest<R: Send + 'static>(group: Group, kind: &'static str, f: impl FnOnce() -> R + Send + 'static) -> Receiver<R> {
    put(group, Some(kind), f).1
}

/// As `add`, and waits for the answer. An action that could not begin within `limit` is taken
/// back. Blocks: off the UI thread.
pub fn wait<R: Send + 'static>(group: Group, limit: Duration, f: impl FnOnce() -> R + Send + 'static) -> Result<R, Refused> {
    if INSIDE.get() {
        eprintln!("queue: {group:?} was to be waited for inside a queue; refused");
        return Err(Refused::Inside);
    }
    let (id, rx) = put(group.clone(), None, f);
    if let Ok(r) = rx.recv_timeout(limit) {
        return Ok(r);
    }
    let taken_back = queues(|q| {
        let w = q.waiting.get_mut(&group)?;
        let i = w.iter().position(|a| a.id == id)?;
        w.remove(i)
    });
    if taken_back.is_some() {
        eprintln!("queue: what was asked of {group:?} before did not end in {} ms", limit.as_millis());
        return Err(Refused::Busy);
    }
    rx.recv().map_err(|_| Refused::Broke)
}

/// Waits at most `limit` until everything asked of `group` before this call has run.
pub fn settle(group: Group, limit: Duration) -> Result<(), Refused> {
    if !INSIDE.get() && queues(|q| !q.waiting.contains_key(&group)) {
        return Ok(());
    }
    wait(group, limit, || ())
}

fn put<R: Send + 'static>(group: Group, kind: Option<&'static str>, f: impl FnOnce() -> R + Send + 'static) -> (u64, Receiver<R>) {
    let (tx, rx) = channel();
    // STREAMER_DEBUG_IN_ORDER_SLOW_MS=<ms>: each action takes that much longer (tests), but not
    // the settings', which every test's end would wait for.
    let may_be_slow = group != Group::Settings;
    let job: Job = Box::new(move || {
        if let Some(ms) = std::env::var("STREAMER_DEBUG_IN_ORDER_SLOW_MS").ok().filter(|_| may_be_slow).and_then(|v| v.parse().ok()) {
            std::thread::sleep(Duration::from_millis(ms));
        }
        let _ = tx.send(f());
    });
    // STREAMER_DEBUG_IN_ORDER_SYNC: on the calling thread (the spoiled variant).
    if std::env::var_os("STREAMER_DEBUG_IN_ORDER_SYNC").is_some() {
        job();
        return (0, rx);
    }
    // Dropped outside the lock: what an action holds may do anything when it goes.
    let (id, start, _replaced) = queues(|q| {
        q.ids += 1;
        let id = q.ids;
        let start = !q.waiting.contains_key(&group);
        let w = q.waiting.entry(group.clone()).or_default();
        let old = kind.and_then(|k| w.iter().position(|a| a.kind == Some(k))).and_then(|i| w.remove(i));
        w.push_back(Action { id, kind, job });
        (id, start, old)
    });
    if start {
        let g = group.clone();
        if let Err(e) = std::thread::Builder::new().name("queue".into()).spawn(move || run(&g)) {
            eprintln!("queue: no thread for {group:?}: {e}");
            run(&group);
        }
    }
    (id, rx)
}

/// Runs what waits in `group` until nothing does.
fn run(group: &Group) {
    let was = INSIDE.replace(true);
    loop {
        let next = queues(|q| {
            let next = q.waiting.get_mut(group).and_then(|w| w.pop_front());
            if next.is_none() {
                q.waiting.remove(group);
            }
            next
        });
        let Some(a) = next else { break };
        // One that panics ends only itself: the queue goes on.
        if std::panic::catch_unwind(std::panic::AssertUnwindSafe(a.job)).is_err() {
            eprintln!("queue: an action of {group:?} panicked; going on");
        }
    }
    INSIDE.set(was);
}

/// How many actions wait in `group`, the running one not counted.
#[cfg(test)]
pub(crate) fn waiting(group: &Group) -> usize {
    queues(|q| q.waiting.get(group).map_or(0, |w| w.len()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::Sender;
    use std::sync::{Arc, MutexGuard};

    const LONG: Duration = Duration::from_secs(20);

    /// One test at a time: they share the groups.
    fn alone() -> MutexGuard<'static, ()> {
        static ONE: Mutex<()> = Mutex::new(());
        ONE.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// An action that runs until the returned sender is used or dropped; running once this returns.
    fn hold(group: Group) -> Sender<()> {
        let ((go, wait), (began, begun)) = (channel::<()>(), channel());
        add(group, move || {
            let _ = began.send(());
            let _ = wait.recv();
        });
        begun.recv_timeout(LONG).expect("begun");
        go
    }

    type Log = Arc<Mutex<Vec<String>>>;

    fn note(log: &Log, what: impl Into<String>) -> impl FnOnce() + Send + 'static {
        let (log, what) = (log.clone(), what.into());
        move || log.lock().unwrap().push(what)
    }

    fn noted(log: &Log) -> Vec<String> {
        log.lock().unwrap().clone()
    }

    #[test]
    fn every_action_runs_in_the_order_asked() {
        let _one = alone();
        let log = Log::default();
        for i in 0..200 {
            add(Group::Voice, note(&log, i.to_string()));
        }
        settle(Group::Voice, LONG).unwrap();
        assert_eq!(noted(&log), (0..200).map(|i| i.to_string()).collect::<Vec<_>>());
    }

    #[test]
    fn a_slow_action_holds_up_only_its_own_queue() {
        let _one = alone();
        let _held = hold(Group::Voice);
        let voice = add(Group::Voice, || ());
        assert_eq!(add(Group::Stream, || 7).recv_timeout(LONG), Ok(7));
        assert!(voice.try_recv().is_err(), "it waits for the one before it");
    }

    #[test]
    fn the_latest_replaces_only_its_own_kind() {
        let _one = alone();
        let log = Log::default();
        let held = hold(Group::Voice);
        add(Group::Voice, note(&log, "join"));
        let old = latest(Group::Voice, "settings", note(&log, "settings 1"));
        latest(Group::Voice, "test", note(&log, "test on"));
        latest(Group::Voice, "settings", note(&log, "settings 2"));
        latest(Group::Voice, "settings", note(&log, "settings 3"));
        assert!(old.recv_timeout(LONG).is_err(), "told that it will not run");
        drop(held);
        settle(Group::Voice, LONG).unwrap();
        assert_eq!(noted(&log), ["join", "test on", "settings 3"]);
    }

    #[test]
    fn one_that_waited_too_long_does_not_run_later() {
        let _one = alone();
        let log = Log::default();
        let held = hold(Group::Stream);
        assert_eq!(wait(Group::Stream, Duration::from_millis(50), note(&log, "late")), Err(Refused::Busy));
        assert_eq!(settle(Group::Stream, Duration::from_millis(50)), Err(Refused::Busy));
        drop(held);
        settle(Group::Stream, LONG).unwrap();
        assert!(noted(&log).is_empty());
    }

    #[test]
    fn one_that_began_is_waited_for_past_the_limit() {
        let _one = alone();
        let (began, begun) = channel();
        let (go, held) = channel::<()>();
        let asked = std::thread::spawn(move || {
            wait(Group::Stream, Duration::from_millis(50), move || {
                began.send(()).unwrap();
                let _ = held.recv();
                7
            })
        });
        begun.recv_timeout(LONG).unwrap();
        std::thread::sleep(Duration::from_millis(150));
        assert!(!asked.is_finished());
        drop(go);
        assert_eq!(asked.join().unwrap(), Ok(7));
    }

    #[test]
    fn a_panic_ends_only_its_own_action() {
        let _one = alone();
        // Also one that holds a lock.
        static HELD: Mutex<()> = Mutex::new(());
        let broke = add(Group::Voice, || {
            let _held = HELD.lock().unwrap_or_else(|e| e.into_inner());
            panic!("a test's own")
        });
        assert_eq!(add(Group::Voice, || 7).recv_timeout(LONG), Ok(7));
        assert!(broke.recv_timeout(LONG).is_err());
        assert_eq!(wait(Group::Voice, LONG, || panic!("a test's own")), Err::<(), _>(Refused::Broke));
        assert_eq!(wait(Group::Voice, LONG, || 7), Ok(7));
    }

    #[test]
    fn a_queue_is_not_waited_for_inside_a_queue() {
        let _one = alone();
        let inside = add(Group::Voice, || (wait(Group::Stream, LONG, || ()), settle(Group::Voice, LONG)));
        assert_eq!(inside.recv_timeout(LONG), Ok((Err(Refused::Inside), Err(Refused::Inside))));
    }

    #[test]
    fn actions_asked_from_many_threads_all_run() {
        let _one = alone();
        let log = Log::default();
        std::thread::scope(|s| {
            for t in 0..8 {
                let log = &log;
                s.spawn(move || (0..100).for_each(|i| drop(add(Group::Voice, note(log, format!("{t} {i}"))))));
            }
        });
        settle(Group::Voice, LONG).unwrap();
        let log = noted(&log);
        assert_eq!(log.len(), 800);
        for t in 0..8 {
            let own: Vec<_> = log.iter().filter(|x| x.starts_with(&format!("{t} "))).cloned().collect();
            assert_eq!(own, (0..100).map(|i| format!("{t} {i}")).collect::<Vec<_>>());
        }
    }
}
