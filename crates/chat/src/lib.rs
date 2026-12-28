//! The room chat's messages: signed records (`model`), where they are kept (`store`: the
//! `ChatStore` trait, SQLite one implementation of it), and the exchange with the other
//! members over the chat links (`engine`: delivery, acks, catching up on what one missed).
//! Nothing here knows the transport: the engine gets text frames in and hands text frames
//! out, so the links (media::chat) and a test harness drive it the same way.

pub mod engine;
pub mod files;
pub mod files_page;
pub mod markup;
pub mod model;
/// The post-quantum layer's primitives (0.5; Windows, where libcrypto comes with GStreamer).
#[cfg(all(pq, not(target_arch = "wasm32")))]
pub mod pq;
/// The same in a browser.
#[cfg(target_arch = "wasm32")]
#[path = "pq_web.rs"]
pub mod pq;
/// Notifications for members' phones.
#[cfg(all(pq, not(target_arch = "wasm32")))]
pub mod handover;
pub mod push;
/// What members know each other by: a room's secret, a security code.
pub mod secret;
/// The post-quantum layer on a chat link (handshake parts, sealed frames and pieces).
#[cfg(pq)]
pub mod seal;
pub mod store;
#[doc(hidden)]
pub mod test_folder;
pub mod ui_thread;
/// The request that takes a notification to a push service (a page makes its own).
#[cfg(all(pq, not(target_arch = "wasm32")))]
mod webpush;

/// The clocks: a browser has its own (std's panic there).
pub(crate) mod time {
    #[cfg(not(target_arch = "wasm32"))]
    pub use std::time::{Instant, SystemTime, UNIX_EPOCH};
    #[cfg(target_arch = "wasm32")]
    pub use web_time::{Instant, SystemTime, UNIX_EPOCH};
}

pub use engine::{CancelError, Engine, Event, HiddenRoom, SendError, MAX_HIDDEN_ROOMS, MAX_STILL};
pub use files::{DataLink, FileState};
pub use model::{dm_conv, dm_keys, pair_id, room_conv, Embed, FileKey, FileRef, Identity, Message, MAX_FILES};
pub use store::{ChatStore, DaySum, LocalFile, Search, SqliteStore, HAS_CODE, HAS_FILE, HAS_IMAGE, HAS_LINK};

/// Messages are kept this long; older ones are pruned (here and by every member).
pub const KEEP_DAYS: i64 = 30;
pub const DAY_MS: i64 = 86_400_000;

/// Milliseconds since 1970 (UTC).
pub fn now_ms() -> i64 {
    time::SystemTime::now().duration_since(time::UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

pub fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

pub(crate) fn unhex(s: &str) -> Option<Vec<u8>> {
    if s.len() % 2 != 0 {
        return None;
    }
    (0..s.len()).step_by(2).map(|i| u8::from_str_radix(s.get(i..i + 2)?, 16).ok()).collect()
}
