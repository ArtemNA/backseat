//! Files in the chat of a page (crates/chat-web). A page reads and writes its storage only
//! later, never during a call, and has no threads: the bytes and the state of each transfer are
//! its own (web/src/files.js). Here is what must not differ from the app's (`files`): who may
//! have a file, the frames, the pieces and their sealing.

use crate::engine::{frame_ferr, frame_fget, frame_frate, frame_fstop, Engine, PeerId, SendError};
use crate::files::{mime_of, new_xfer, piece, DataLink, CLASH, HEADER, NOT_THERE};
use crate::model::{random_hex, FileRef, Message, MAX_FILES};

/// What a member's link says of files, for the page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FileCall {
    /// Wants a file they may have, from byte `offset`, at most `rate` bytes a second (0: any).
    Get { peer: PeerId, file_id: String, xfer: u64, offset: u64, rate: u64 },
    Rate { peer: PeerId, xfer: u64, rate: u64 },
    Stop { peer: PeerId, xfer: u64 },
    /// They do not send what we asked for as `xfer`.
    Refused { peer: PeerId, xfer: u64, why: String },
}

/// A file the page has: what its reference says.
pub struct PageFile {
    pub name: String,
    pub size: u64,
    pub sha256: String,
}

/// What came of asking for a file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Asked {
    /// This member, as this transfer; false: another device of ours, which may have fetched it.
    Of(PeerId, u64, bool),
    /// Nobody: it is too big for the relay the pair is on, and waits for a direct connection.
    NeedsDirect,
    /// No device of its owner's or of ours is here, but for those that do not have it.
    Nobody,
}

/// A piece that came.
pub struct Piece {
    pub xfer: u64,
    pub offset: u64,
    pub body: Vec<u8>,
}

impl Engine {
    /// From now on files are the page's: `f` is told what the members ask for and answer.
    pub fn set_file_page(&self, f: impl Fn(FileCall) + Send + Sync + 'static) {
        let _ = self.files.page.set(Box::new(f));
    }

    /// What the page's links let through (`DataLink::max_file`, `chat`); the pieces go by the page.
    pub fn set_page_limits(&self, limits: impl DataLink + 'static) {
        self.files.set_link(std::sync::Arc::new(limits));
    }

    /// Tells the page, if files are a page's; false: they are ours.
    pub(crate) fn to_file_page(&self, call: impl FnOnce() -> FileCall) -> bool {
        let page = self.files.page.get();
        if let Some(f) = page {
            f(call());
        }
        page.is_some()
    }

    /// Why the member with `key` may not have the file; None: they may.
    pub(crate) fn page_file_refused(&self, key: &str, file_id: &str) -> Option<&'static str> {
        match self.read(|s| s.file_message(file_id)).ok().flatten() {
            None => Some(NOT_THERE[0]),
            Some(m) if !self.allowed_conv(&m.conv, key) => Some("not yours to have"),
            Some(_) => None,
        }
    }

    /// Sends a message, with files the page keeps (their ids: in the message, in this order).
    /// `later`: also with nobody here to take it, they fetch it once they are.
    pub fn share_page_files(&self, conv: &str, text: &str, reply_to: Option<String>, files: Vec<PageFile>, later: bool) -> Result<Message, SendError> {
        if files.len() > MAX_FILES {
            return Err(SendError::TooBig);
        }
        let refs = files
            .into_iter()
            .map(|f| FileRef { file_id: random_hex(16), sha256: f.sha256, mime: mime_of(&f.name).into(), name: f.name.chars().take(200).collect(), size: f.size, owner: self.my_key().into(), thumb: None })
            .collect();
        self.send_full(conv, text, reply_to, vec![], refs, later)
    }

    /// Asks for a file from byte `offset`: another device of ours, which may have it already, else
    /// its owner's; but for those in `without` (they do not have it).
    pub fn ask_page_file(&self, file_id: &str, offset: u64, rate: u64, without: &[PeerId]) -> Result<Asked, String> {
        if self.read(|s| s.file_clash(file_id))? {
            return Err(CLASH.into());
        }
        let owner = self.file_owner(file_id).ok_or("no such file")?;
        let Some(m) = self.read(|s| s.file_message(file_id))? else { return Ok(Asked::Nobody) };
        let size = m.files.iter().find(|f| f.file_id == file_id).map_or(0, |f| f.size);
        let mut there: Vec<(bool, PeerId)> = self.proven().into_iter().filter(|(p, k, _)| (*k == owner && self.allowed_conv(&m.conv, k) || k == self.my_key()) && !without.contains(p)).map(|(p, k, _)| (k != self.my_key(), p)).collect();
        there.sort_unstable();
        let Some(&(others, peer)) = there.iter().find(|(_, p)| self.max_file(*p).is_none_or(|m| size <= m)) else {
            return Ok(if there.is_empty() { Asked::Nobody } else { Asked::NeedsDirect });
        };
        let xfer = new_xfer();
        self.send_frame(peer, &frame_fget(file_id, xfer, offset, rate));
        Ok(Asked::Of(peer, xfer, others || owner == self.my_key()))
    }

    /// Our limit for a transfer to us changed (bytes a second, 0: none).
    pub fn page_file_rate(&self, peer: PeerId, xfer: u64, rate: u64) {
        self.send_frame(peer, &frame_frate(xfer, rate));
    }

    /// We want no more of a transfer.
    pub fn stop_page_file(&self, peer: PeerId, xfer: u64) {
        self.send_frame(peer, &frame_fstop(xfer));
    }

    /// We do not send what they asked for.
    pub fn refuse_page_file(&self, peer: PeerId, xfer: u64, why: &str) {
        self.send_frame(peer, &frame_ferr(xfer, why));
    }

    /// A piece as it goes on `peer`'s files channel; empty: it could not be sealed, and must
    /// not go.
    pub fn page_piece(&self, peer: PeerId, xfer: u64, offset: u64, body: &[u8]) -> Vec<u8> {
        let whole = piece(xfer, offset, body);
        #[cfg(pq)]
        let whole = self.seal.seal_data(peer, whole);
        #[cfg(not(pq))]
        let _ = peer;
        whole
    }

    /// What came on `peer`'s files channel; None: not a piece of theirs.
    pub fn open_page_piece(&self, peer: PeerId, data: &[u8]) -> Option<Piece> {
        #[cfg(pq)]
        let opened = self.seal.open_data(peer, data)?;
        #[cfg(pq)]
        let data: &[u8] = &opened;
        #[cfg(not(pq))]
        let _ = peer;
        let (head, body) = (data.get(..HEADER)?, data.get(HEADER..)?);
        let number = |b: &[u8]| Some(u64::from_le_bytes(b.try_into().ok()?));
        Some(Piece { xfer: number(&head[..8])?, offset: number(&head[8..])?, body: body.to_vec() })
    }
}
