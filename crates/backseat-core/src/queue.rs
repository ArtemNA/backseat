//! Slower actions, off the UI thread, each in the queue of what it changes (`Group`): two that
//! change one thing never overtake each other, wherever they are asked from, and a slow one
//! holds up only its own queue.
//!
//! A queue has a thread while it has something to do. An action never waits for another queue
//! (two could block each other for good), so `wait` and `settle` refuse to run inside one.

use std::cell::Cell;
use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError};
use std::sync::{Condvar, Mutex};
use std::time::{Duration, Instant};

/// What an action changes.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Group {
    /// Our voice, its settings, and the microphone test.
    Voice,
    /// Our stream.
    Stream,
    /// Pictures of our stream for those who ask (`stills`).
    Still,
    /// The file with the settings and rooms (`state_update`).
    Settings,
    /// What we send to one chat ("room:..." or "dm:...", `chat::model`).
    Chat(String),
    /// Whose files come by themselves (`file_rights`).
    FileRights,
    /// Whose security code was compared (`chats::set_verified`).
    Compared,
    /// A test's own.
    #[cfg(test)]
    Test(&'static str),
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
    kind: Kind,
    job: Job,
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Plain,
    /// `latest`: a newer one of the same name replaces it.
    Latest(&'static str),
    /// `add_brief`.
    Brief,
}

#[derive(Default)]
struct Queues {
    ids: u64,
    /// The actions still waiting. A group is here as long as its thread runs.
    waiting: HashMap<Group, VecDeque<Action>>,
    /// The groups whose action running now is a brief one.
    brief: Vec<Group>,
}

static QUEUES: Mutex<Option<Queues>> = Mutex::new(None);
/// A brief action ended.
static BRIEF_ENDED: Condvar = Condvar::new();
/// `run_brief` was asked for.
static APP_ENDS: AtomicBool = AtomicBool::new(false);

thread_local! {
    static INSIDE: Cell<bool> = const { Cell::new(false) };
    static ENDING: Cell<bool> = const { Cell::new(false) };
}

fn queues<R>(f: impl FnOnce(&mut Queues) -> R) -> R {
    f(QUEUES.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert_default())
}

/// Runs `f` after everything asked of `group` before. The answer comes on the channel, or an
/// error if `f` panicked.
pub fn add<R: Send + 'static>(group: Group, f: impl FnOnce() -> R + Send + 'static) -> Receiver<R> {
    put(group, Kind::Plain, f).1
}

/// As `add`, for an action that as the app ends must not be lost to a long one before it: then
/// it goes without waiting for those (`run_brief`).
pub fn add_brief<R: Send + 'static>(group: Group, f: impl FnOnce() -> R + Send + 'static) -> Receiver<R> {
    put(group, Kind::Brief, f).1
}

/// The app ends: runs the waiting brief actions of every queue now, each queue's in its order,
/// after the brief ones already running (for half of `limit` at most: one that hangs must not
/// cost the ones behind it). Waits for them at most `limit`.
pub fn run_brief(limit: Duration) {
    APP_ENDS.store(true, Ordering::SeqCst);
    // (A test's own queues are its own to end.)
    #[cfg(test)]
    let of = |g: &Group| !matches!(g, Group::Test(_));
    #[cfg(not(test))]
    let of = |_: &Group| true;
    run_brief_of(limit, of);
}

fn run_brief_of(limit: Duration, of: impl Fn(&Group) -> bool) {
    // Asked twice (the window closed as an update ends the app): the second waits for the first.
    static ONE: Mutex<()> = Mutex::new(());
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    let until = Instant::now() + limit;
    let mut brief = vec![];
    queues(|q| {
        for w in q.waiting.iter_mut().filter(|(g, _)| of(g)).map(|(_, w)| w) {
            let (now, stay) = std::mem::take(w).into_iter().partition(|a| a.kind == Kind::Brief);
            let now: VecDeque<Action> = now;
            brief.extend(now);
            *w = stay;
        }
    });
    let all = QUEUES.lock().unwrap_or_else(|e| e.into_inner());
    let running = |q: &mut Option<Queues>| q.as_ref().is_some_and(|q| q.brief.iter().any(&of));
    // Nothing behind them: all of the time is theirs.
    let theirs = if brief.is_empty() { limit } else { limit / 2 };
    drop(BRIEF_ENDED.wait_timeout_while(all, theirs, running));
    if brief.is_empty() {
        return;
    }
    eprintln!("queue: {} waiting go now, the app ends", brief.len());
    let (tx, done) = channel::<()>();
    let started = std::thread::Builder::new().name("queue-end".into()).spawn(move || {
        INSIDE.set(true);
        ENDING.set(true);
        brief.into_iter().for_each(perform);
        drop(tx);
    });
    match started {
        Ok(_) if done.recv_timeout(until.saturating_duration_since(Instant::now())) == Err(RecvTimeoutError::Timeout) => eprintln!("queue: they did not end in {} ms", limit.as_millis()),
        Ok(_) => {}
        Err(e) => eprintln!("queue: no thread for them: {e}"),
    }
}

/// The answer of `f`, which an action can do without: None as soon as the app ends (`f` is left
/// to itself then), so that the action itself is still done.
pub fn unless_app_ends<R: Send + 'static>(f: impl FnOnce() -> R + Send + 'static) -> Option<R> {
    unless(|| APP_ENDS.load(Ordering::SeqCst), f)
}

fn unless<R: Send + 'static>(ends: impl Fn() -> bool, f: impl FnOnce() -> R + Send + 'static) -> Option<R> {
    let (tx, rx) = channel();
    let work = std::thread::Builder::new().name("queue-extra".into()).spawn(move || drop(tx.send(f())));
    work.inspect_err(|e| eprintln!("queue: no thread for an extra: {e}")).ok()?;
    loop {
        match rx.recv_timeout(Duration::from_millis(50)) {
            Ok(r) => return Some(r),
            Err(RecvTimeoutError::Timeout) if !ends() => {}
            Err(_) => return None,
        }
    }
}

/// Inside an action run by `run_brief`: only what cannot be left out.
pub fn ending() -> bool {
    ENDING.get()
}

/// As `add`, for an action that says the state wanted ("on", never "the other one"): when the
/// last one still waiting is of the same `kind`, it is dropped (its channel gives an error).
/// One further back stays: what was asked after it counts on it.
pub fn latest<R: Send + 'static>(group: Group, kind: &'static str, f: impl FnOnce() -> R + Send + 'static) -> Receiver<R> {
    put(group, Kind::Latest(kind), f).1
}

/// As `add`, and waits for the answer. An action that could not begin within `limit` is taken
/// back. Blocks: off the UI thread.
pub fn wait<R: Send + 'static>(group: Group, limit: Duration, f: impl FnOnce() -> R + Send + 'static) -> Result<R, Refused> {
    if INSIDE.get() {
        eprintln!("queue: {group:?} was to be waited for inside a queue; refused");
        return Err(Refused::Inside);
    }
    let (id, rx) = put(group.clone(), Kind::Plain, f);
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

fn put<R: Send + 'static>(group: Group, kind: Kind, f: impl FnOnce() -> R + Send + 'static) -> (u64, Receiver<R>) {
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
        let old = matches!(kind, Kind::Latest(_)).then(|| w.pop_back_if(|a| a.kind == kind)).flatten();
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
            match &next {
                None => drop(q.waiting.remove(group)),
                Some(a) if a.kind == Kind::Brief => q.brief.push(group.clone()),
                Some(_) => {}
            }
            next
        });
        let Some(a) = next else { break };
        let brief = a.kind == Kind::Brief;
        perform(a);
        if brief {
            queues(|q| q.brief.retain(|g| g != group));
            BRIEF_ENDED.notify_all();
        }
    }
    INSIDE.set(was);
}

/// Runs one action. One that panics ends only itself: its queue goes on.
fn perform(a: Action) {
    if std::panic::catch_unwind(std::panic::AssertUnwindSafe(a.job)).is_err() {
        eprintln!("queue: an action panicked; going on");
    }
}

/// How many actions wait in `group`, the running one not counted.
#[cfg(test)]
pub(crate) fn waiting(group: &Group) -> usize {
    queues(|q| q.waiting.get(group).map_or(0, |w| w.len()))
}

#[cfg(test)]
mod tests {
    use super::Group::Test;
    use super::*;
    use std::sync::mpsc::Sender;
    use std::sync::Arc;

    const LONG: Duration = Duration::from_secs(20);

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
        let log = Log::default();
        for i in 0..200 {
            add(Test("order"), note(&log, i.to_string()));
        }
        settle(Test("order"), LONG).unwrap();
        assert_eq!(noted(&log), (0..200).map(|i| i.to_string()).collect::<Vec<_>>());
    }

    #[test]
    fn a_slow_action_holds_up_only_its_own_queue() {
        let _held = hold(Test("slow"));
        let voice = add(Test("slow"), || ());
        assert_eq!(add(Test("another than slow"), || 7).recv_timeout(LONG), Ok(7));
        assert!(voice.try_recv().is_err(), "it waits for the one before it");
    }

    #[test]
    fn the_latest_replaces_only_the_one_right_before_it() {
        let log = Log::default();
        let held = hold(Test("latest"));
        latest(Test("latest"), "settings", note(&log, "settings 1"));
        // It counts on those settings.
        add(Test("latest"), note(&log, "join"));
        let old = latest(Test("latest"), "settings", note(&log, "settings 2"));
        latest(Test("latest"), "settings", note(&log, "settings 3"));
        latest(Test("latest"), "test", note(&log, "test on"));
        assert!(old.recv_timeout(LONG).is_err(), "told that it will not run");
        drop(held);
        settle(Test("latest"), LONG).unwrap();
        assert_eq!(noted(&log), ["settings 1", "join", "settings 3", "test on"]);
    }

    /// The app ends while something long runs: the brief ones behind it go all the same, in
    /// their order, and only once.
    #[test]
    fn brief_ones_do_not_wait_at_the_end() {
        let log = Log::default();
        let held = hold(Test("brief"));
        let one = add_brief(Test("brief"), || ending());
        add(Test("brief"), note(&log, "long"));
        add_brief(Test("brief"), || panic!("a test's own"));
        add_brief(Test("brief"), note(&log, "two"));
        add_brief(Test("brief"), note(&log, "three"));
        run_brief_of(LONG, |g| *g == Test("brief"));
        assert_eq!(noted(&log), ["two", "three"]);
        assert_eq!(one.try_recv(), Ok(true));
        drop(held);
        settle(Test("brief"), LONG).unwrap();
        assert_eq!(noted(&log), ["two", "three", "long"]);
        assert_eq!(add_brief(Test("brief"), || ending()).recv_timeout(LONG), Ok(false));
    }

    /// The app ends while a brief one runs: it is waited for, and the next goes after it.
    #[test]
    fn a_brief_one_that_runs_is_let_end() {
        let log = Log::default();
        let (began, begun) = channel();
        let slow = |text: &'static str| {
            let (log, began) = (log.clone(), began.clone());
            move || {
                began.send(()).unwrap();
                std::thread::sleep(Duration::from_millis(100));
                log.lock().unwrap().push(text.into());
            }
        };
        add_brief(Test("running"), slow("one"));
        add_brief(Test("running"), note(&log, "two"));
        begun.recv_timeout(LONG).unwrap();
        run_brief_of(LONG, |g| *g == Test("running"));
        assert_eq!(noted(&log), ["one", "two"]);
        add_brief(Test("running"), slow("alone"));
        begun.recv_timeout(LONG).unwrap();
        run_brief_of(LONG, |g| *g == Test("running"));
        assert_eq!(noted(&log), ["one", "two", "alone"]);
        // One that does not end takes no more than half of the time from those behind it.
        let (go, held) = channel::<()>();
        add_brief(Test("running"), move || {
            began.send(()).unwrap();
            let _ = held.recv();
        });
        add_brief(Test("running"), note(&log, "behind"));
        begun.recv_timeout(LONG).unwrap();
        run_brief_of(Duration::from_millis(600), |g| *g == Test("running"));
        assert_eq!(noted(&log).last().unwrap(), "behind");
        drop(go);
    }

    #[test]
    fn an_extra_is_done_without_as_the_app_ends() {
        assert_eq!(unless(|| false, || 7), Some(7));
        assert_eq!(unless(|| false, || panic!("a test's own")), None::<()>);
        let (go, held) = channel::<()>();
        let (ended, end) = channel();
        std::thread::spawn(move || ended.send(unless(|| true, move || held.recv().is_ok())));
        assert_eq!(end.recv_timeout(LONG), Ok(None));
        drop(go);
    }

    #[test]
    fn one_that_waited_too_long_does_not_run_later() {
        let log = Log::default();
        let held = hold(Test("late"));
        assert_eq!(wait(Test("late"), Duration::from_millis(50), note(&log, "late")), Err(Refused::Busy));
        assert_eq!(settle(Test("late"), Duration::from_millis(50)), Err(Refused::Busy));
        drop(held);
        settle(Test("late"), LONG).unwrap();
        assert!(noted(&log).is_empty());
    }

    #[test]
    fn one_that_began_is_waited_for_past_the_limit() {
        let (began, begun) = channel();
        let (go, held) = channel::<()>();
        let asked = std::thread::spawn(move || {
            wait(Test("began"), Duration::from_millis(50), move || {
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
        // Also one that holds a lock.
        static HELD: Mutex<()> = Mutex::new(());
        let broke = add(Test("panic"), || {
            let _held = HELD.lock().unwrap_or_else(|e| e.into_inner());
            panic!("a test's own")
        });
        assert_eq!(add(Test("panic"), || 7).recv_timeout(LONG), Ok(7));
        assert!(broke.recv_timeout(LONG).is_err());
        assert_eq!(wait(Test("panic"), LONG, || panic!("a test's own")), Err::<(), _>(Refused::Broke));
        assert_eq!(wait(Test("panic"), LONG, || 7), Ok(7));
    }

    #[test]
    fn a_queue_is_not_waited_for_inside_a_queue() {
        let inside = add(Test("inside"), || (wait(Test("another than inside"), LONG, || ()), settle(Test("inside"), LONG)));
        assert_eq!(inside.recv_timeout(LONG), Ok((Err(Refused::Inside), Err(Refused::Inside))));
    }

    #[test]
    fn actions_asked_from_many_threads_all_run() {
        let log = Log::default();
        std::thread::scope(|s| {
            for t in 0..8 {
                let log = &log;
                s.spawn(move || (0..100).for_each(|i| drop(add(Test("threads"), note(log, format!("{t} {i}"))))));
            }
        });
        settle(Test("threads"), LONG).unwrap();
        let log = noted(&log);
        assert_eq!(log.len(), 800);
        for t in 0..8 {
            let own: Vec<_> = log.iter().filter(|x| x.starts_with(&format!("{t} "))).cloned().collect();
            assert_eq!(own, (0..100).map(|i| format!("{t} {i}")).collect::<Vec<_>>());
        }
    }
}
