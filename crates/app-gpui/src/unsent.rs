//! What could not be sent, kept until the chat it was for is on screen: the message box holds
//! the open chat's text (`drafts`), and sending takes a while (a link's preview, files hashed), so another chat
//! may be open when it fails. A text for one person must not land in the box of another chat.

use std::path::PathBuf;

/// A message that was not sent: its text, its files and why.
pub struct Unsent {
    pub conv: String,
    pub text: String,
    pub files: Vec<PathBuf>,
    pub error: String,
}

#[derive(Default)]
pub struct List(Vec<Unsent>);

/// What goes back into the chat on screen.
#[derive(Debug, Default, PartialEq)]
pub struct Back {
    pub error: Option<String>,
    pub text: Option<String>,
    pub files: Vec<PathBuf>,
}

impl List {
    pub fn add(&mut self, u: Unsent) {
        self.0.push(u);
    }

    /// The chat `from` turned out to be `to` (`Drafts::goes_on_as`).
    pub fn goes_on_as(&mut self, from: &str, to: &str) {
        for u in self.0.iter_mut().filter(|u| u.conv == from) {
            u.conv = to.to_string();
        }
    }

    /// Takes out what is for chat `conv`, now on screen. A text waits until the box is free
    /// (something new typed there stays), one at a time.
    pub fn take(&mut self, conv: &str, box_free: bool) -> Back {
        // STREAMER_DEBUG_UNSENT_ANYWHERE: into whatever chat is open, the old way (the spoiled variant).
        let anywhere = !self.0.is_empty() && std::env::var_os("STREAMER_DEBUG_UNSENT_ANYWHERE").is_some();
        let mut back = Back::default();
        for u in self.0.iter_mut().filter(|u| u.conv == conv || anywhere) {
            if !u.error.is_empty() {
                back.error = Some(std::mem::take(&mut u.error));
            }
            back.files.append(&mut u.files);
            if box_free && back.text.is_none() && !u.text.is_empty() {
                back.text = Some(std::mem::take(&mut u.text));
            }
        }
        self.0.retain(|u| !(u.text.is_empty() && u.error.is_empty() && u.files.is_empty()));
        back
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unsent(conv: &str, text: &str) -> Unsent {
        Unsent { conv: conv.into(), text: text.into(), files: vec!["a.png".into()], error: "nobody".into() }
    }

    #[test]
    fn it_waits_for_its_own_chat() {
        let mut l = List::default();
        l.add(unsent("ann", "for ann"));
        assert_eq!(l.take("bob", true), Back::default());
        assert_eq!(l.take("ann", true), Back { error: Some("nobody".into()), text: Some("for ann".into()), files: vec!["a.png".into()] });
        assert_eq!(l.take("ann", true), Back::default(), "given back once");
    }

    #[test]
    fn nothing_typed_is_written_over_and_nothing_is_lost() {
        let mut l = List::default();
        l.add(unsent("ann", "one"));
        l.add(unsent("ann", "two"));
        let b = l.take("ann", false);
        assert_eq!((b.error.as_deref(), b.text), (Some("nobody"), None));
        assert_eq!(l.take("ann", true).text.as_deref(), Some("one"));
        assert_eq!(l.take("ann", false), Back::default());
        assert_eq!(l.take("ann", true).text.as_deref(), Some("two"));
    }

    #[test]
    fn it_follows_its_chat_to_a_new_name() {
        let mut l = List::default();
        l.add(unsent("room:D", "hi"));
        l.goes_on_as("room:D", "dm:ann");
        assert_eq!(l.take("room:D", true), Back::default());
        assert_eq!(l.take("dm:ann", true).text.as_deref(), Some("hi"));
    }
}
