//! Where Backseat keeps its files: every folder and file of its own is named here, and the rest
//! of the code asks. A run started by a test (STREAMER_APP_* variables) stays away from the
//! person's own files.

use std::ffi::OsString;
use std::path::PathBuf;

/// The logs of the app's runs.
pub fn logs() -> PathBuf {
    Env::now().own_or_temp("logs")
}

/// Crash records (STREAMER_CRASH_DIR: elsewhere, for tests).
pub fn crashes() -> PathBuf {
    Env::now().crashes()
}

/// Diagnostic recordings.
pub fn diagnostics() -> PathBuf {
    Env::now().own_or_temp("diag")
}

/// Logs packed to be sent to someone.
pub fn reports() -> PathBuf {
    Env::now().own_or_temp("reports")
}

/// What GStreamer remembers of its plugins, for this version of the app.
pub fn gst_registry() -> PathBuf {
    Env::now().own_or_temp(&format!("gst-registry-{}.bin", env!("CARGO_PKG_VERSION")))
}

/// Pictures pasted into the chat: they stay while others download them.
pub fn pasted() -> Option<PathBuf> {
    Env::now().own("pasted")
}

/// The saved rooms and settings.
pub fn state() -> Option<PathBuf> {
    Env::now().state()
}

/// Whose files come by themselves.
pub fn file_rights() -> Option<PathBuf> {
    Some(state()?.parent()?.join("file-rights.json"))
}

/// The folder of the chat: its messages (chat.db) and this install's key (chat.key).
pub fn chat() -> Option<PathBuf> {
    Env::now().chat()
}

/// The places held on servers (`protocol::Resume`).
pub fn places() -> Option<PathBuf> {
    Env::now().places()
}

/// What the app did when it went down, to be brought back.
pub fn come_back() -> Option<PathBuf> {
    Env::now().come_back()
}

/// Files downloaded in the chat, a folder for each room under it.
pub fn downloads() -> PathBuf {
    std::env::var_os("STREAMER_CHAT_DOWNLOADS")
        .map(PathBuf::from)
        .or_else(|| crate::platform::downloads_dir().map(|d| d.join("Backseat")))
        .or_else(|| chat().map(|d| d.join("Downloads")))
        .unwrap_or_else(|| ".".into())
}

/// An update's installer, downloaded.
pub fn updates() -> PathBuf {
    std::env::temp_dir().join("backseat-update")
}

/// The variables that say where files are.
struct Env {
    get: Box<dyn Fn(&str) -> Option<OsString>>,
    /// Those that a test run was started with (STREAMER_APP_*).
    test: Vec<String>,
}

impl Env {
    fn now() -> Self {
        Env { get: Box::new(|k| std::env::var_os(k)), test: std::env::vars_os().filter_map(|(k, _)| k.into_string().ok()).filter(|k| k.starts_with("STREAMER_APP_")).collect() }
    }

    fn path(&self, var: &str) -> Option<PathBuf> {
        (self.get)(var).map(PathBuf::from)
    }

    /// `name` in the app's own folder.
    fn own(&self, name: &str) -> Option<PathBuf> {
        Some(self.path("LOCALAPPDATA")?.join("Backseat").join(name))
    }

    fn own_or_temp(&self, name: &str) -> PathBuf {
        self.own(name).unwrap_or_else(|| std::env::temp_dir().join("Backseat").join(name))
    }

    /// A test run that did not ask for the usual place with `asks`.
    fn kept_apart(&self, asks: &str) -> bool {
        !self.test.is_empty() && !self.test.iter().any(|k| k == asks)
    }

    fn crashes(&self) -> PathBuf {
        self.path("STREAMER_CRASH_DIR").unwrap_or_else(|| self.own_or_temp("crashes"))
    }

    fn state(&self) -> Option<PathBuf> {
        // Test runs keep their data in the folder WEBVIEW2_USER_DATA_FOLDER names (the gates'
        // name for it): runs that share it share the file. The state gate
        // (STREAMER_APP_TEST_STATE) uses the usual place under its own LOCALAPPDATA.
        if self.kept_apart("STREAMER_APP_TEST_STATE") {
            return Some(self.path("WEBVIEW2_USER_DATA_FOLDER").unwrap_or_else(|| std::env::temp_dir().join("backseat-test-webview")).join("state.json"));
        }
        self.own("state.json")
    }

    fn chat(&self) -> Option<PathBuf> {
        // As the state file: a test run keeps its chat (and its key) next to its own state.
        self.path("STREAMER_CHAT_DIR").or_else(|| Some(self.state()?.parent()?.to_path_buf()))
    }

    fn places(&self) -> Option<PathBuf> {
        // Test runs start several apps on purpose; they would take each other's places. The
        // restart gate turns it on with STREAMER_APP_TEST_RESUME (its own file: a name.json).
        if self.kept_apart("STREAMER_APP_TEST_RESUME") {
            return None;
        }
        let own = (self.get)("STREAMER_APP_TEST_RESUME").and_then(|v| v.into_string().ok()).filter(|v| v.ends_with(".json"));
        self.own(own.as_deref().unwrap_or("places.json"))
    }

    fn come_back(&self) -> Option<PathBuf> {
        // Test runs start several apps: only with a file of their own.
        if !self.test.is_empty() {
            return self.path("STREAMER_APP_TEST_COME_BACK");
        }
        self.own("comeback.json")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env(vars: &[(&str, &str)]) -> Env {
        let vars: Vec<(String, OsString)> = vars.iter().map(|(k, v)| (k.to_string(), v.into())).collect();
        let test = vars.iter().map(|v| v.0.clone()).filter(|k| k.starts_with("STREAMER_APP_")).collect();
        Env { get: Box::new(move |k| vars.iter().find(|v| v.0 == k).map(|v| v.1.clone())), test }
    }

    fn own(name: &str) -> Option<PathBuf> {
        Some(PathBuf::from("L").join("Backseat").join(name))
    }

    #[test]
    fn a_persons_run() {
        let e = env(&[("LOCALAPPDATA", "L"), ("WEBVIEW2_USER_DATA_FOLDER", "W")]);
        assert_eq!(e.state(), own("state.json"));
        assert_eq!(e.chat(), Some(PathBuf::from("L").join("Backseat")));
        assert_eq!(e.places(), own("places.json"));
        assert_eq!(e.come_back(), own("comeback.json"));
        assert_eq!(Some(e.crashes()), own("crashes"));
        assert_eq!(Some(e.own_or_temp("logs")), own("logs"));
    }

    /// A test run never finds the person's own rooms, chat, key or places.
    #[test]
    fn a_test_run_stays_away_from_them() {
        let e = env(&[("LOCALAPPDATA", "L"), ("STREAMER_APP_TEST_GPUI", "1"), ("WEBVIEW2_USER_DATA_FOLDER", "W")]);
        assert_eq!(e.state(), Some(PathBuf::from("W").join("state.json")));
        assert_eq!(e.chat(), Some("W".into()));
        assert_eq!((e.places(), e.come_back()), (None, None));
        let e = env(&[("LOCALAPPDATA", "L"), ("STREAMER_APP_TEST_GPUI", "1")]);
        assert_eq!(e.chat(), Some(std::env::temp_dir().join("backseat-test-webview")));
    }

    #[test]
    fn a_test_run_can_ask_for_a_place() {
        let e = env(&[("LOCALAPPDATA", "L"), ("STREAMER_APP_TEST_STATE", "1"), ("STREAMER_APP_TEST_RESUME", "mine.json"), ("STREAMER_APP_TEST_COME_BACK", "C"), ("STREAMER_CHAT_DIR", "D"), ("STREAMER_CRASH_DIR", "R")]);
        assert_eq!(e.state(), own("state.json"));
        assert_eq!(e.places(), own("mine.json"));
        assert_eq!((e.come_back(), e.chat(), e.crashes()), (Some("C".into()), Some("D".into()), "R".into()));
        assert_eq!(env(&[("LOCALAPPDATA", "L"), ("STREAMER_APP_TEST_RESUME", "1")]).places(), own("places.json"));
    }

    #[test]
    fn with_no_such_folder_only_what_can_be_elsewhere_is() {
        let e = env(&[]);
        assert_eq!((e.state(), e.chat(), e.places(), e.come_back()), (None, None, None, None));
        assert_eq!(e.crashes(), std::env::temp_dir().join("Backseat").join("crashes"));
    }

    /// No other module puts a path together from the app's folder.
    #[test]
    fn the_folder_is_named_only_here() {
        let crates = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
        let mut seen = 0;
        let mut look = vec![crates.to_path_buf()];
        while let Some(dir) = look.pop() {
            for p in std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().path()) {
                if p.is_dir() {
                    look.push(p);
                } else if p.extension().is_some_and(|x| x == "rs") && !p.ends_with("paths.rs") {
                    seen += 1;
                    let text = std::fs::read_to_string(&p).unwrap();
                    let line = text.lines().find(|l| l.contains("LOCALAPPDATA") && !l.trim_start().starts_with("//"));
                    assert_eq!(line, None, "{}: ask `media::paths`", p.display());
                }
            }
        }
        assert!(seen > 60, "the sources were not found: {seen}");
    }
}
