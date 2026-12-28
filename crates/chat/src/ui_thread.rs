//! The thread that draws the window does no disk work: a slow disk, an antivirus or a sleeping
//! network drive would freeze the window. Code that goes to the disk says so (`disk`), and doing
//! it on that thread is written to the log, once for each such place.

use std::cell::Cell;
use std::sync::Mutex;

thread_local! {
    static DRAWS: Cell<bool> = const { Cell::new(false) };
}

/// Where the disk was used on the drawing thread so far.
static CAUGHT: Mutex<Vec<&'static str>> = Mutex::new(Vec::new());

/// From now on the calling thread is the one that draws the window.
pub fn starts_here() {
    DRAWS.with(|d| d.set(true));
}

/// The disk is about to be used, for `what`.
pub fn disk(what: &'static str) {
    if !DRAWS.with(Cell::get) {
        return;
    }
    let mut caught = CAUGHT.lock().unwrap_or_else(|e| e.into_inner());
    if !caught.contains(&what) {
        caught.push(what);
        eprintln!("ui: disk work on the window's thread: {what}");
    }
}

/// The places caught so far (tests).
pub fn caught() -> Vec<&'static str> {
    CAUGHT.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

#[cfg(test)]
mod tests {
    #[test]
    fn only_the_drawing_thread_is_told() {
        super::disk("a test in the background");
        std::thread::spawn(|| {
            super::starts_here();
            super::disk("a test in the window");
            super::disk("a test in the window");
        })
        .join()
        .unwrap();
        let caught: Vec<_> = super::caught().into_iter().filter(|w| w.starts_with("a test in")).collect();
        assert_eq!(caught, ["a test in the window"]);
    }

    /// The chat's store is not read or written there unnoticed.
    #[test]
    fn the_chat_store_is_the_disk() {
        std::thread::spawn(|| {
            let e = crate::Engine::new(crate::Identity::generate(), "A", crate::room_conv("r"), Box::new(crate::SqliteStore::memory().unwrap()), |_, _| {}, |_| {});
            super::starts_here();
            assert!(!super::caught().contains(&"reading the chat"));
            e.history(&crate::room_conv("r"), None, 1);
            assert!(super::caught().contains(&"reading the chat"));
        })
        .join()
        .unwrap();
    }
}
