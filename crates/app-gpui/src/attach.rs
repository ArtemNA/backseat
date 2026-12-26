//! Files on their way to the message box: pasted, dropped or picked, they are looked at (and a
//! pasted picture saved) off the UI thread, which takes a moment, or long on a slow network
//! folder. An Enter meanwhile waits for those attached before it and sends them together.

use std::path::PathBuf;

/// A message sent while its files were still looked at.
#[derive(Debug, PartialEq)]
pub struct Send {
    pub room: String,
    pub conv: String,
    pub text: String,
    pub files: Vec<PathBuf>,
}

#[derive(Default)]
pub struct Attaching {
    last: u64,
    /// Looked at now, and for which chat.
    now: Vec<(u64, String)>,
    /// Messages, and the files each still waits for.
    sends: Vec<(Send, Vec<u64>)>,
}

/// What came of files looked at.
#[derive(Debug, Default, PartialEq)]
pub struct Found {
    /// The chat they are for, as it is called now.
    pub conv: String,
    /// For the box: no message waited for them.
    pub files: Vec<PathBuf>,
    /// Messages that waited only for them.
    pub ready: Vec<Send>,
}

impl Attaching {
    /// Files for chat `conv` are looked at from now on, until `done`.
    pub fn begin(&mut self, conv: &str) -> u64 {
        self.last += 1;
        self.now.push((self.last, conv.to_string()));
        self.last
    }

    /// The chat `from` turned out to be `to` (`Drafts::goes_on_as`): what waits goes there.
    pub fn goes_on_as(&mut self, from: &str, to: &str) {
        for (_, c) in self.now.iter_mut().filter(|(_, c)| c == from) {
            *c = to.to_string();
        }
        for (s, _) in self.sends.iter_mut().filter(|(s, _)| s.conv == from) {
            s.conv = to.to_string();
        }
    }

    pub fn any_for(&self, conv: &str) -> bool {
        self.now.iter().any(|(_, c)| c == conv)
    }

    /// Enter: it goes once the files of its chat looked at now are known.
    pub fn send(&mut self, s: Send) {
        let waits = self.now.iter().filter(|(_, c)| *c == s.conv).map(|(id, _)| *id).collect();
        self.sends.push((s, waits));
    }

    /// `files` are what `id` turned out to be (none: nothing to attach). They go with the first
    /// message that waited for them.
    pub fn done(&mut self, id: u64, mut files: Vec<PathBuf>) -> Found {
        let conv = self.now.iter().position(|(i, _)| *i == id).map(|i| self.now.remove(i).1).unwrap_or_default();
        for (s, waits) in self.sends.iter_mut().filter(|(_, w)| w.contains(&id)) {
            waits.retain(|i| *i != id);
            for f in std::mem::take(&mut files) {
                if !s.files.contains(&f) {
                    s.files.push(f);
                }
            }
        }
        let ready = self.sends.extract_if(.., |(_, waits)| waits.is_empty()).map(|(s, _)| s).collect();
        Found { conv, files, ready }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn send(conv: &str, text: &str, files: &[&str]) -> Send {
        Send { room: "R".into(), conv: conv.into(), text: text.into(), files: files.iter().map(PathBuf::from).collect() }
    }

    #[test]
    fn with_no_enter_they_go_to_the_box() {
        let mut a = Attaching::default();
        let id = a.begin("ann");
        assert!(a.any_for("ann") && !a.any_for("bob"));
        assert_eq!(a.done(id, vec!["a".into()]), Found { conv: "ann".into(), files: vec!["a".into()], ready: vec![] });
        assert!(!a.any_for("ann"));
    }

    /// Paste and Enter at once: the message has the picture.
    #[test]
    fn an_enter_waits_for_those_before_it() {
        let mut a = Attaching::default();
        let (one, bob, two) = (a.begin("ann"), a.begin("bob"), a.begin("ann"));
        a.send(send("ann", "look", &["was"]));
        let late = a.begin("ann");
        assert_eq!(a.done(two, vec!["b".into()]), Found { conv: "ann".into(), ..Default::default() }, "the first is not known yet");
        assert_eq!(a.done(late, vec!["c".into()]).files, [PathBuf::from("c")], "attached after Enter: for the next message");
        assert_eq!(a.done(bob, vec!["d".into()]).files, [PathBuf::from("d")], "another chat's");
        assert_eq!(a.done(one, vec!["a".into(), "was".into()]).ready, [send("ann", "look", &["was", "b", "a"])]);
    }

    #[test]
    fn two_enters_keep_their_order_and_files_go_once() {
        let mut a = Attaching::default();
        let id = a.begin("ann");
        a.send(send("ann", "one", &[]));
        a.send(send("ann", "two", &[]));
        assert_eq!(a.done(id, vec!["a".into()]).ready, [send("ann", "one", &["a"]), send("ann", "two", &[])]);
    }

    /// A direct connection's chat gets its person's name while a file is still looked at.
    #[test]
    fn a_chat_that_changes_its_name_keeps_its_files() {
        let mut a = Attaching::default();
        let (one, other) = (a.begin("room:D"), a.begin("room:E"));
        a.send(send("room:D", "look", &[]));
        a.goes_on_as("room:D", "dm:ann");
        assert!(a.any_for("dm:ann") && !a.any_for("room:D"), "Enter there waits for it");
        assert_eq!(a.done(one, vec!["a".into()]), Found { conv: "dm:ann".into(), files: vec![], ready: vec![send("dm:ann", "look", &["a"])] });
        assert_eq!(a.done(other, vec!["b".into()]).conv, "room:E");
    }
}
