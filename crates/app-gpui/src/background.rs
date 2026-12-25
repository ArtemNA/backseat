//! Work off the UI thread that may break on what others sent (pictures, links). GPUI does not
//! catch a panic in a background task, and on Windows it ends the whole app: here it ends only
//! that task, as an error.

use std::future::{poll_fn, Future};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::task::Poll;

/// `work`'s result, or an error when it panicked (what and where is in the log: the panic hook
/// writes it). A lock held at the panic stays poisoned: only for work that holds none for long.
/// STREAMER_DEBUG_PANICS_THROUGH: not caught (the spoiled variant).
pub async fn caught<T>(what: &str, work: impl Future<Output = T>) -> Result<T, String> {
    let mut work = Box::pin(work);
    let through = std::env::var_os("STREAMER_DEBUG_PANICS_THROUGH").is_some();
    poll_fn(|cx| {
        if through {
            return work.as_mut().poll(cx).map(Ok);
        }
        match catch_unwind(AssertUnwindSafe(|| work.as_mut().poll(cx))) {
            Ok(p) => p.map(Ok),
            Err(_) => {
                eprintln!("background: {what} panicked; going on");
                Poll::Ready(Err(format!("{what}: internal error")))
            }
        }
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::task::{Context, Waker};

    fn run<T>(f: impl Future<Output = T>) -> T {
        let mut f = Box::pin(f);
        loop {
            if let Poll::Ready(r) = f.as_mut().poll(&mut Context::from_waker(Waker::noop())) {
                return r;
            }
        }
    }

    #[test]
    fn a_panic_is_an_error() {
        assert_eq!(run(caught("work", async { 7 })), Ok(7));
        let r: Result<(), String> = run(caught("work", async { panic!("a test's own") }));
        assert_eq!(r, Err("work: internal error".into()));
        // Not only at its first step.
        let mut asked = false;
        let later = poll_fn(move |_| if std::mem::replace(&mut asked, true) { panic!("a test's own") } else { Poll::<()>::Pending });
        assert!(run(caught("work", later)).is_err());
    }
}
