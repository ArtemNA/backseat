//! The place for a server that takes a stream (or a voice) once from who sends it and gives it to
//! all who take it (an SFU). None is here yet, no server says that it has one, and no app asks:
//! until then all of this may change freely.
//!
//! Apps talk to us alone, so what stands behind `Sfu` can be another one with no new version of
//! them. All servers of a group reach the same one and tell each other nothing of it: who sent
//! something holds a signed ticket for it, which any of them takes.

use crate::Server;
use protocol::{temp, PeerId};
use std::sync::Arc;

/// An SFU. The calls block (they go over the network).
pub trait Sfu: Send + Sync {
    /// Takes `offer` (an SDP) of who sends; its id there, and the answer.
    fn publish(&self, offer: &str) -> Result<(String, String), String>;
    /// For one who takes `id`: the SFU's own offer or answer. `offer`: theirs, where the SFU lets them begin.
    fn watch(&self, id: &str, offer: Option<&str>) -> Result<String, String>;
    fn close(&self, id: &str) -> Result<(), String>;
}

/// A ticket lasts at most so long: a stream longer than that is sent anew.
const VALID_FOR: u64 = 24 * 3600;

impl Server {
    /// Once, before `serve`. Works only with a secret (`TempKey`), which signs the tickets.
    pub fn set_sfu(&self, sfu: Arc<dyn Sfu>) {
        let _ = self.sfu.set(sfu);
    }

    /// What `Welcome` says of it.
    pub(crate) fn sfu_rules(&self) -> Option<protocol::Sfu> {
        self.sfu.get().zip(self.temp.as_ref()).map(|_| protocol::Sfu { publish: true })
    }

    /// `id` in `room` sends its `what` ("stream", "voice"); the ticket for it, and the SFU's answer.
    pub fn sfu_publish(&self, room: &str, id: PeerId, what: &str, offer: &str) -> Result<(String, String), String> {
        let (sfu, key) = self.sfu.get().zip(self.temp.as_ref()).ok_or("no SFU here")?;
        if what.is_empty() || !what.bytes().all(|b| b.is_ascii_lowercase()) {
            return Err("what is it?".into());
        }
        let (there, answer) = sfu.publish(offer)?;
        let said = format!("{}.{what}.{id}.{}", temp::now(), hex(&there));
        let mac = key.sign(&Self::sfu_signed(&said, room));
        Ok((format!("{said}.{mac}"), answer))
    }

    /// Someone in `room` takes what `ticket` is for: of whom, what, and the SFU's word.
    pub fn sfu_watch(&self, room: &str, ticket: &str, offer: Option<&str>) -> Result<(PeerId, String, String), String> {
        let (sfu, id, what, there) = self.sfu_ticket(room, ticket)?;
        Ok((id, what, sfu.watch(&there, offer)?))
    }

    /// Who sent it (`id`) ends it.
    pub fn sfu_close(&self, room: &str, id: PeerId, ticket: &str) -> Result<(), String> {
        let (sfu, whose, _, there) = self.sfu_ticket(room, ticket)?;
        if whose != id {
            return Err("not yours".into());
        }
        sfu.close(&there)
    }

    fn sfu_signed<'a>(said: &'a str, room: &'a str) -> [&'a [u8]; 4] {
        [b"sfu:", said.as_bytes(), b":", room.as_bytes()]
    }

    fn sfu_ticket(&self, room: &str, ticket: &str) -> Result<(&Arc<dyn Sfu>, PeerId, String, String), String> {
        const BAD: &str = "no such ticket";
        let (sfu, key) = self.sfu.get().zip(self.temp.as_ref()).ok_or("no SFU here")?;
        let (said, mac) = ticket.rsplit_once('.').ok_or(BAD)?;
        if !key.signed(&Self::sfu_signed(said, room), mac) {
            return Err(BAD.into());
        }
        let mut parts = said.split('.');
        let mut next = || parts.next().ok_or(BAD);
        let (at, what, id, there) = (next()?, next()?, next()?, next()?);
        if at.parse::<u64>().map_or(true, |at| temp::now().saturating_sub(at) > VALID_FOR) {
            return Err("the ticket is too old".into());
        }
        let there = crate::push::unhex(there).and_then(|b| String::from_utf8(b).ok()).ok_or(BAD)?;
        Ok((sfu, id.parse().map_err(|_| BAD)?, what.into(), there))
    }
}

fn hex(s: &str) -> String {
    s.bytes().map(|b| format!("{b:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Config, TempKey};
    use std::sync::Mutex;

    /// Keeps what was sent to it; several servers may share it, as they would a real one.
    #[derive(Default)]
    struct Fake(Mutex<Vec<Option<String>>>);

    impl Sfu for Fake {
        fn publish(&self, offer: &str) -> Result<(String, String), String> {
            let mut all = self.0.lock().unwrap();
            all.push(Some(offer.into()));
            Ok((format!("session.{}", all.len() - 1), format!("answer to {offer}")))
        }
        fn watch(&self, id: &str, offer: Option<&str>) -> Result<String, String> {
            let n: usize = id.strip_prefix("session.").and_then(|n| n.parse().ok()).ok_or("what id is this?")?;
            let of = self.0.lock().unwrap()[n].clone().ok_or("it is over")?;
            Ok(format!("{of} for {}", offer.unwrap_or("who waits for an offer")))
        }
        fn close(&self, id: &str) -> Result<(), String> {
            self.0.lock().unwrap()[id[8..].parse::<usize>().unwrap()] = None;
            Ok(())
        }
    }

    #[test]
    fn what_was_sent_through_one_server_is_taken_and_ended_through_another() {
        let secret = |s: &[u8]| TempKey::new(s);
        let fake = Arc::new(Fake::default());
        let [a, b, other] = [b"0123456789abcdef-one", b"0123456789abcdef-one", b"0123456789abcdef-two"].map(|s| {
            let s = Server::with_temp(Config::default(), secret(s));
            s.set_sfu(fake.clone());
            s
        });
        let (stream, answer) = a.sfu_publish("room", 7, "stream", "picture").unwrap();
        assert_eq!(answer, "answer to picture");
        let (voice, _) = a.sfu_publish("room", 7, "voice", "words").unwrap();
        assert_eq!(b.sfu_watch("room", &stream, None), Ok((7, "stream".into(), "picture for who waits for an offer".into())));
        assert_eq!(b.sfu_watch("room", &voice, Some("Bob")), Ok((7, "voice".into(), "words for Bob".into())));
        // Neither from another room, nor changed, nor of a stranger's server; and ended only by who sent it.
        assert!(b.sfu_watch("other", &stream, None).is_err());
        assert!(b.sfu_watch("room", &stream.replacen(".7.", ".8.", 1), None).is_err());
        assert!(other.sfu_watch("room", &stream, None).is_err());
        assert!(b.sfu_close("room", 8, &stream).is_err() && b.sfu_watch("room", &stream, None).is_ok());
        assert_eq!(b.sfu_close("room", 7, &stream), Ok(()));
        assert!(a.sfu_watch("room", &stream, None).is_err() && a.sfu_watch("room", &voice, None).is_ok());
    }

    #[test]
    fn a_server_with_none_says_so_by_silence() {
        let s = Server::with_temp(Config::default(), TempKey::new(b"0123456789abcdef-one"));
        assert_eq!(s.sfu_rules(), None);
        assert!(s.sfu_publish("room", 1, "stream", "x").is_err());
        s.set_sfu(Arc::new(Fake::default()));
        assert_eq!(s.sfu_rules(), Some(protocol::Sfu { publish: true }));
        // Without a secret there is nobody to sign a ticket.
        let bare = Server::new(Config::default());
        bare.set_sfu(Arc::new(Fake::default()));
        assert_eq!(bare.sfu_rules(), None);
    }
}
