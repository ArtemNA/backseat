//! What is written and not sent yet, for each chat: the message box is one for every chat, so
//! as another chat comes on screen, what is in it is put aside for its own chat and what was put
//! aside for the new one comes back. A text for one person must not go to a room on Enter.
//! In memory only: gone when the app closes.

use std::collections::HashMap;
use std::path::PathBuf;

/// What a chat's message box holds.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Draft {
    pub text: String,
    /// Where the cursor is in it (bytes).
    pub cursor: usize,
    /// Files waiting to go with it.
    pub files: Vec<PathBuf>,
}

impl Draft {
    fn is_empty(&self) -> bool {
        self.text.is_empty() && self.files.is_empty()
    }
}

#[derive(Default)]
pub struct Drafts {
    /// The chat whose text is in the box.
    shown: String,
    kept: HashMap<String, Draft>,
    /// The chat in the box goes on under this name (`goes_on_as`).
    renamed: Option<String>,
}

impl Drafts {
    /// The box holds what was written in chat `conv`.
    pub fn is_for(&self, conv: &str) -> bool {
        self.shown == conv
    }

    /// The chat `from` turned out to be `to`: a direct connection's, once it is known who is
    /// there. What is in the box stays in it.
    pub fn goes_on_as(&mut self, from: &str, to: &str) {
        if self.shown == from {
            self.renamed = Some(to.to_string());
        }
    }

    /// Chat `conv` is on screen, and the box holds `now`. What to put in the box instead, or
    /// None: it stays as it is.
    pub fn turn(&mut self, conv: &str, now: impl FnOnce() -> Draft) -> Option<Draft> {
        let renamed = self.renamed.take();
        if self.shown == conv {
            return None;
        }
        let left = std::mem::replace(&mut self.shown, conv.to_string());
        // STREAMER_DEBUG_ONE_DRAFT: one for every chat, the old way (the spoiled variant).
        if std::env::var_os("STREAMER_DEBUG_ONE_DRAFT").is_some() {
            return None;
        }
        let now = now();
        let mut back = self.kept.remove(conv).unwrap_or_default();
        if renamed.as_deref() == Some(conv) {
            // The same chat: what was put aside for it goes before what is in the box.
            if back.is_empty() {
                return None;
            }
            if !now.text.is_empty() {
                if !back.text.is_empty() && !back.text.ends_with('\n') {
                    back.text.push('\n');
                }
                back.cursor = back.text.len() + now.cursor;
                back.text.push_str(&now.text);
            }
            for f in now.files {
                if !back.files.contains(&f) {
                    back.files.push(f);
                }
            }
            return Some(back);
        }
        if now.is_empty() && back.is_empty() {
            return None;
        }
        if !now.is_empty() {
            self.kept.insert(left, now);
        }
        Some(back)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn draft(text: &str, files: &[&str]) -> Draft {
        Draft { text: text.into(), cursor: text.len(), files: files.iter().map(PathBuf::from).collect() }
    }

    /// The box over a few changes of the chat, as the window does it.
    fn go(d: &mut Drafts, in_box: &mut Draft, conv: &str) {
        if let Some(new) = d.turn(conv, || in_box.clone()) {
            *in_box = new;
        }
    }

    #[test]
    fn each_chat_has_its_own() {
        let (mut d, mut b) = (Drafts::default(), Draft::default());
        go(&mut d, &mut b, "dm:ann");
        b = Draft { cursor: 3, ..draft("for ann", &["a.png"]) };
        go(&mut d, &mut b, "room:X");
        assert_eq!(b, Draft::default(), "nothing of the private chat in the room's box");
        b = draft("for all", &[]);
        go(&mut d, &mut b, "dm:bob");
        assert_eq!(b, Draft::default());
        go(&mut d, &mut b, "dm:ann");
        assert_eq!(b, Draft { cursor: 3, ..draft("for ann", &["a.png"]) }, "the text, the cursor and the files");
        go(&mut d, &mut b, "room:X");
        assert_eq!(b, draft("for all", &[]));
    }

    #[test]
    fn what_was_sent_or_erased_does_not_come_back() {
        let (mut d, mut b) = (Drafts::default(), Draft::default());
        go(&mut d, &mut b, "dm:ann");
        b = draft("one", &[]);
        go(&mut d, &mut b, "room:X");
        go(&mut d, &mut b, "dm:ann");
        b = Draft::default();
        go(&mut d, &mut b, "room:X");
        go(&mut d, &mut b, "dm:ann");
        assert_eq!(b, Draft::default());
    }

    #[test]
    fn the_same_chat_again_leaves_the_box_alone() {
        let mut d = Drafts::default();
        d.turn("dm:ann", Draft::default);
        assert!(d.is_for("dm:ann") && !d.is_for("room:X"));
        assert_eq!(d.turn("dm:ann", || panic!("not read")), None);
    }

    #[test]
    fn a_direct_connection_becomes_the_private_chat_with_its_text() {
        let (mut d, mut b) = (Drafts::default(), Draft::default());
        go(&mut d, &mut b, "room:D");
        b = draft("hi", &["b.png"]);
        d.goes_on_as("room:D", "dm:ann");
        go(&mut d, &mut b, "dm:ann");
        assert_eq!(b, draft("hi", &["b.png"]));
        // Something put aside for that person before: both are kept.
        go(&mut d, &mut b, "room:E");
        assert_eq!(b, Draft::default());
        b = draft("new", &["b.png", "c.png"]);
        d.goes_on_as("room:E", "dm:ann");
        go(&mut d, &mut b, "dm:ann");
        assert_eq!(b, draft("hi\nnew", &["b.png", "c.png"]));
        go(&mut d, &mut b, "room:E");
        assert_eq!(b, Draft::default());
        // Another chat is in the box: the name is not its.
        d.goes_on_as("room:D", "dm:ann");
        go(&mut d, &mut b, "dm:ann");
        assert_eq!(b, draft("hi\nnew", &["b.png", "c.png"]));
    }
}
