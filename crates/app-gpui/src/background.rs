//! Work off the UI thread. GPUI does not catch a panic in a background task, and on Windows it
//! ends the whole app: here it ends only that task, as an error. So background work starts here
//! (`run`, `start`), or goes through `caught`; a test looks for any that does not.

use std::future::{poll_fn, Future};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::task::Poll;

use gpui_kit::{App, Task};

/// Runs `work` off the UI thread; a panic in it is an error like any other of its own.
pub fn run<T: Send + 'static>(cx: &App, what: &'static str, work: impl FnOnce() -> Result<T, String> + Send + 'static) -> Task<Result<T, String>> {
    cx.background_executor().spawn(async move { guarded(what, work).and_then(|r| r) })
}

/// As `run`, for work that cannot fail otherwise.
pub fn start<T: Send + 'static>(cx: &App, what: &'static str, work: impl FnOnce() -> T + Send + 'static) -> Task<Result<T, String>> {
    cx.background_executor().spawn(async move { guarded(what, work) })
}

/// `work`'s result, or an error when it panicked (what and where is in the log: the panic hook
/// writes it). A lock held at the panic stays poisoned: the next `lock().unwrap()` on it panics.
/// STREAMER_DEBUG_PANICS_THROUGH: not caught (the spoiled variant).
pub fn guarded<T>(what: &str, work: impl FnOnce() -> T) -> Result<T, String> {
    if std::env::var_os("STREAMER_DEBUG_PANICS_THROUGH").is_some() {
        return Ok(work());
    }
    catch_unwind(AssertUnwindSafe(work)).map_err(|_| {
        eprintln!("background: {what} panicked; going on");
        format!("{what}: internal error")
    })
}

/// As `guarded`, for work that waits on the way.
pub async fn caught<T>(what: &str, work: impl Future<Output = T>) -> Result<T, String> {
    let mut work = Box::pin(work);
    poll_fn(|cx| match guarded(what, || work.as_mut().poll(cx)) {
        Ok(p) => p.map(Ok),
        Err(e) => Poll::Ready(Err(e)),
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::task::{Context, Waker};

    fn finish<T>(f: impl Future<Output = T>) -> T {
        let mut f = Box::pin(f);
        loop {
            if let Poll::Ready(r) = f.as_mut().poll(&mut Context::from_waker(Waker::noop())) {
                return r;
            }
        }
    }

    #[test]
    fn a_panic_is_an_error() {
        assert_eq!(finish(caught("work", async { 7 })), Ok(7));
        let r: Result<(), String> = finish(caught("work", async { panic!("a test's own") }));
        assert_eq!(r, Err("work: internal error".into()));
        // Not only at its first step.
        let mut asked = false;
        let later = poll_fn(move |_| if std::mem::replace(&mut asked, true) { panic!("a test's own") } else { Poll::<()>::Pending });
        assert!(finish(caught("work", later)).is_err());
    }

    #[test]
    fn a_panic_in_plain_work_is_an_error() {
        assert_eq!(guarded("work", || 7), Ok(7));
        assert_eq!(guarded("work", || -> () { panic!("a test's own") }), Err("work: internal error".into()));
    }

    /// All background work of this crate goes through this module.
    #[test]
    fn nothing_starts_background_work_past_the_guard() {
        let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut files = 0;
        for f in std::fs::read_dir(src).unwrap().flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == "rs")) {
            files += 1;
            let code: String = std::fs::read_to_string(&f).unwrap().split_whitespace().collect();
            let own = f.ends_with("background.rs");
            for start in ["background_executor().spawn(", "background_spawn("].map(|s| s.to_string()) {
                for (at, _) in code.match_indices(&start).filter(|_| !own) {
                    // The one kind allowed: the work itself in `caught`.
                    let end = code[at..].find(".detach()").map_or(code.len(), |e| at + e);
                    assert!(code[at..end].contains("caught("), "{}: use background::run or background::start", f.display());
                }
            }
        }
        assert!(files > 10, "the sources were not found");
    }
}
