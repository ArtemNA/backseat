//! Where signaling messages for another member go.

/// Sends one member's signaling messages (through the server, or a direct connection).
pub trait Outbox: Send + Sync {
    fn send(&self, kind: &str, payload: &str);
}
