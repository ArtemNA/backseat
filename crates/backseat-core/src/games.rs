//! Which windows are games: for the source list (games first, the main game picked) and the
//! API's `{"kind": "game"}` source (a Stream Deck key streams the game being played).
//!
//! A window is a game when its user marked the program so, else when the program is
//! installed in a game library (Steam, Epic, GOG...), else when it runs borderless over its
//! whole monitor (how games run full screen) and is not a known non-game (a browser or a
//! video player full screen). A program marked "not a game" never is. A game the user hid is
//! still a game (first in the list, streamed by the button), only never shown to the others.
//! The main game is the first game in the list, which Windows keeps in the order the windows
//! were last active: the game in front, else the one left last.

use media::platform::WindowInfo;

/// Path parts of game libraries (lower case, backslashes).
const LIBRARIES: [&str; 12] = [
    "\\steamapps\\common\\",
    "\\epic games\\",
    "\\gog galaxy\\games\\",
    "\\gog games\\",
    "\\riot games\\",
    "\\xboxgames\\",
    "\\ea games\\",
    "\\electronic arts\\",
    "\\ubisoft game launcher\\games\\",
    "\\battle.net\\",
    "\\rockstar games\\",
    "\\games\\",
];

/// Launchers and helpers that live in those libraries but are no games.
const NOT_GAMES: [&str; 22] = [
    "steam.exe", "steamwebhelper.exe", "epicgameslauncher.exe", "epicwebhelper.exe", "galaxyclient.exe",
    "riotclientservices.exe", "riotclientux.exe", "riotclientuxrender.exe", "battle.net.exe", "eadesktop.exe",
    "eabackgroundservice.exe", "upc.exe", "ubisoftconnect.exe", "launcher.exe", "rockstarlauncher.exe", "socialclubhelper.exe",
    // Full screen but not games.
    "chrome.exe", "msedge.exe", "firefox.exe", "vlc.exe", "mpv.exe", "explorer.exe",
];
const NOT_GAMES_FULLSCREEN: [&str; 8] = ["opera.exe", "brave.exe", "vivaldi.exe", "wmplayer.exe", "mpc-hc64.exe", "potplayermini64.exe", "powerpnt.exe", "applicationframehost.exe"];

/// Programs the user marked, by executable name in lower case.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Marks {
    pub yes: Vec<String>,
    pub no: Vec<String>,
    /// Games never shown to the others.
    pub hidden: Vec<String>,
}

impl Marks {
    /// From the settings' `"games": {"yes": [...], "no": [...], "hidden": [...]}`.
    pub fn from_settings(settings: &serde_json::Map<String, serde_json::Value>) -> Marks {
        let list = |k: &str| -> Vec<String> {
            settings.get("games").and_then(|g| g.get(k)).and_then(|v| v.as_array()).map(|a| a.iter().filter_map(|x| x.as_str()).map(|x| x.to_lowercase()).collect()).unwrap_or_default()
        };
        Marks { yes: list("yes"), no: list("no"), hidden: list("hidden") }
    }

    /// The settings' value with `exe` marked a game (true), not a game (false) or unmarked;
    /// hidden no more either way.
    pub fn with(&self, exe: &str, game: Option<bool>) -> serde_json::Value {
        let exe = exe.to_lowercase();
        let mut m = self.clone();
        m.yes.retain(|x| *x != exe);
        m.no.retain(|x| *x != exe);
        m.hidden.retain(|x| *x != exe);
        match game {
            Some(true) => m.yes.push(exe),
            Some(false) => m.no.push(exe),
            None => {}
        }
        m.value()
    }

    /// The settings' value with `exe` never shown to the others; a game it stays.
    pub fn hide(&self, exe: &str) -> serde_json::Value {
        let exe = exe.to_lowercase();
        let mut m = self.clone();
        if !m.hidden.contains(&exe) {
            m.hidden.push(exe);
        }
        m.value()
    }

    /// The settings' value with `exe` a game that may be shown: one found in a library needs no
    /// mark for that, any other is marked.
    pub fn show(&self, exe: &str, library: bool) -> serde_json::Value {
        self.with(exe, (!library).then_some(true))
    }

    fn value(&self) -> serde_json::Value {
        serde_json::json!({ "yes": self.yes, "no": self.no, "hidden": self.hidden })
    }
}

/// Why a window counts as a game: "marked", "library" or "fullscreen"; None: not a game.
pub fn reason(path: &str, exe: &str, fullscreen: bool, marks: &Marks) -> Option<&'static str> {
    let exe = exe.to_lowercase();
    if exe.is_empty() || marks.no.contains(&exe) {
        return None;
    }
    if marks.yes.contains(&exe) {
        return Some("marked");
    }
    if NOT_GAMES.contains(&exe.as_str()) {
        return None;
    }
    let path = path.to_lowercase().replace('/', "\\");
    if LIBRARIES.iter().any(|l| path.contains(l)) {
        return Some("library");
    }
    if fullscreen && !NOT_GAMES_FULLSCREEN.contains(&exe.as_str()) {
        return Some("fullscreen");
    }
    None
}

/// Marks the games and puts them first, each part in the order it came (the most recently
/// active first).
pub fn classify(windows: &mut Vec<WindowInfo>, marks: &Marks) {
    for w in windows.iter_mut() {
        w.game = reason(&w.path, &w.exe, w.fullscreen, marks).is_some();
        w.shown = shown_to_others(w, marks);
    }
    windows.sort_by_key(|w| !w.game);
}

/// The game being played: on screen first, and one the others may see (a library's or marked)
/// before a guess (a window over its whole monitor), else a minimized one the same way.
/// `windows` as `classify` left them. (Review 2026-12-04: a full-screen browser beside a
/// library game took its place, the status and the quick stream with it.)
pub fn main_game(windows: &[WindowInfo]) -> Option<&WindowInfo> {
    let first = |on_screen: bool, shown: bool| windows.iter().find(|w| w.game && (!on_screen || !w.minimized) && (!shown || w.shown));
    first(true, true).or_else(|| first(true, false)).or_else(|| first(false, true)).or_else(|| first(false, false))
}

/// Whether the game we play is shown to the others in `room`: the settings'
/// `"game_share": {"<room>": true|false}`, else yes, but not in a temporary room (it may be
/// open to anyone with the link).
pub fn shared_in(settings: &serde_json::Map<String, serde_json::Value>, room: &str) -> bool {
    settings.get("game_share").and_then(|m| m.get(room)).and_then(|v| v.as_bool()).unwrap_or_else(|| protocol::temp::ends(room).is_none())
}

/// Whether what we play is shown at all: the settings' `"game_status"` (on unless set off). Off,
/// nothing is told to any room, whatever each room's own choice (`shared_in`; the user's decision
/// 2026-12-04).
pub fn status_on(settings: &serde_json::Map<String, serde_json::Value>) -> bool {
    settings.get("game_status").and_then(|v| v.as_bool()).unwrap_or(true)
}

/// The name the others see: the game's folder in its library ("Elden Ring" for
/// `...\steamapps\common\Elden Ring\Game\eldenring.exe`), else the program's name without
/// ".exe". Not the window's title: it may be anything (a document's name in a full-screen
/// viewer), and some games put their frame rate in it, a new name every 2 s (review 2026-12-04).
pub fn name_of(w: &WindowInfo) -> String {
    let path = w.path.replace('/', "\\");
    let lower = path.to_ascii_lowercase();
    let from_library = LIBRARIES.iter().find_map(|l| lower.find(l).map(|i| i + l.len())).and_then(|start| path[start..].split_once('\\').map(|(dir, _)| dir)).map(str::trim).filter(|n| !n.is_empty());
    let name = match from_library {
        Some(n) => n.to_string(),
        None => {
            let exe = w.exe.trim();
            let lower = exe.to_ascii_lowercase();
            if lower.ends_with(".exe") { exe[..exe.len() - 4].to_string() } else { exe.to_string() }
        }
    };
    name.chars().take(80).collect()
}

/// Whether the game may be shown to the others: only one in a game library or marked a game
/// by its user, never a guess from a window over its whole monitor (a browser, a document, a
/// remote desktop full screen; user's decision 2026-12-04), and none the user hid.
pub fn shown_to_others(w: &WindowInfo, marks: &Marks) -> bool {
    if marks.hidden.contains(&w.exe.to_lowercase()) {
        return false;
    }
    let r = reason(&w.path, &w.exe, w.fullscreen, marks);
    matches!(r, Some("library" | "marked"))
}

/// Why Backseat itself takes a program for a game, whatever its user marked: `reason`'s
/// "library" or "fullscreen".
fn found(w: &WindowInfo) -> Option<&'static str> {
    reason(&w.path, &w.exe, w.fullscreen, &Marks::default())
}

/// Of two reasons for the same program the one that says more.
fn stronger(a: Option<&'static str>, b: Option<&'static str>) -> Option<&'static str> {
    [a, b].into_iter().flatten().max_by_key(|r| *r == "library")
}

/// A game that ran on this computer, kept in the state's `"games_seen"` so the settings can
/// list it while it does not run. Never leaves the computer.
#[derive(Clone, Debug, PartialEq)]
pub struct Seen {
    pub exe: String,
    pub name: String,
    pub found: Option<&'static str>,
}

/// How many games are kept, the ones started last.
const SEEN_MAX: usize = 60;

impl Seen {
    pub fn of(w: &WindowInfo) -> Seen {
        Seen { exe: w.exe.clone(), name: name_of(w), found: found(w) }
    }

    /// From the state's `"games_seen"`, the last started first.
    pub fn load(state: &serde_json::Map<String, serde_json::Value>) -> Vec<Seen> {
        let text = |v: &serde_json::Value, k: &str| v.get(k).and_then(|x| x.as_str()).unwrap_or_default().to_string();
        let one = |v: &serde_json::Value| Seen {
            exe: text(v, "exe"),
            name: text(v, "name"),
            found: ["library", "fullscreen"].into_iter().find(|f| v.get("found").and_then(|x| x.as_str()) == Some(f)),
        };
        state.get("games_seen").and_then(|v| v.as_array()).map(|a| a.iter().map(one).filter(|s| !s.exe.is_empty() && !s.name.is_empty()).collect()).unwrap_or_default()
    }

    pub fn value(list: &[Seen]) -> serde_json::Value {
        list.iter().map(|s| serde_json::json!({ "exe": s.exe, "name": s.name, "found": s.found })).collect()
    }
}

/// `seen` with the games that just `started` in front; None: nothing to change.
pub fn remember(seen: &[Seen], started: &[Seen]) -> Option<Vec<Seen>> {
    let mut list = seen.to_vec();
    for s in started.iter().rev() {
        let mut s = s.clone();
        while let Some(i) = list.iter().position(|x| x.exe.eq_ignore_ascii_case(&s.exe)) {
            // Seen in a library or full screen once: that stays known when it runs in a window.
            s.found = stronger(s.found, list.remove(i).found);
        }
        list.insert(0, s);
    }
    list.truncate(SEEN_MAX);
    (list != seen).then_some(list)
}

/// A program in the settings' list of games.
#[derive(Clone, Debug, PartialEq)]
pub struct Program {
    pub exe: String,
    pub name: String,
    pub running: bool,
    /// Why Backseat itself takes it for a game: "library", "fullscreen" or not at all.
    pub found: Option<&'static str>,
    /// What the user said: a game, not a game, nothing.
    pub mark: Option<bool>,
    /// The user hid it from the others.
    pub hidden: bool,
}

impl Program {
    pub fn game(&self) -> bool {
        self.mark.unwrap_or(self.found.is_some())
    }

    /// Whether the others may see it, where games are shown at all (as `shown_to_others`).
    pub fn shown(&self) -> bool {
        self.game() && !self.hidden && (self.mark == Some(true) || self.library())
    }

    pub fn library(&self) -> bool {
        self.found == Some("library")
    }

    /// The user chose something for it, so there is something to undo.
    pub fn changed(&self) -> bool {
        self.mark.is_some() || self.hidden
    }
}

/// The settings' list: the games running now, then those that ran before, then what is only
/// marked. Neither found nor marked: not in it (a program added by hand leaves it when undone).
pub fn programs(windows: &[WindowInfo], seen: &[Seen], marks: &Marks) -> Vec<Program> {
    let mut list: Vec<Program> = vec![];
    let mut add = |exe: &str, name: String, found: Option<&'static str>, running: bool| {
        if exe.is_empty() {
            return;
        }
        let key = exe.to_lowercase();
        if let Some(p) = list.iter_mut().find(|p| p.exe.to_lowercase() == key) {
            p.found = stronger(p.found, found);
            return;
        }
        let mark = if marks.no.contains(&key) { Some(false) } else { marks.yes.contains(&key).then_some(true) };
        list.push(Program { exe: exe.to_string(), name, running, found, mark, hidden: marks.hidden.contains(&key) });
    };
    for w in windows {
        add(&w.exe, name_of(w), found(w), true);
    }
    for s in seen {
        add(&s.exe, s.name.clone(), s.found, false);
    }
    for exe in marks.yes.iter().chain(&marks.no).chain(&marks.hidden) {
        add(exe, exe.strip_suffix(".exe").unwrap_or(exe).to_string(), None, false);
    }
    list.retain(|p| p.found.is_some() || p.changed());
    list
}

/// The open programs that are not in the settings' list, one window of each, to add by hand.
pub fn others<'a>(windows: &'a [WindowInfo], list: &[Program]) -> Vec<&'a WindowInfo> {
    let mut out: Vec<&WindowInfo> = vec![];
    for w in windows {
        let same = |exe: &str| exe.to_lowercase() == w.exe.to_lowercase();
        if !w.exe.is_empty() && !list.iter().any(|p| same(&p.exe)) && !out.iter().any(|x| same(&x.exe)) {
            out.push(w);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn win(hwnd: u64, exe: &str, path: &str, fullscreen: bool, minimized: bool) -> WindowInfo {
        WindowInfo { hwnd, title: exe.into(), pid: 1, exe: exe.into(), path: path.into(), fullscreen, game: false, shown: false, minimized, width: 1920, height: 1080 }
    }

    #[test]
    fn names_from_the_library_folder_or_the_program() {
        let mut w = win(1, "eldenring.exe", r"D:\SteamLibrary\steamapps\common\ELDEN RING\Game\eldenring.exe", false, false);
        w.title = "ELDEN RING™ 144 FPS".into();
        assert_eq!(name_of(&w), "ELDEN RING");
        let w = win(2, "Dolphin.EXE", r"C:\Emu\Dolphin\Dolphin.EXE", true, false);
        assert_eq!(name_of(&w), "Dolphin");
        // A library entry without a folder after it: the program.
        let w = win(3, "game.exe", r"C:\Games\game.exe", false, false);
        assert_eq!(name_of(&w), "game");
        // Dots in the folder's name are kept.
        let w = win(4, "stalker2.exe", r"D:\SteamLibrary\steamapps\common\S.T.A.L.K.E.R. 2\stalker2.exe", false, false);
        assert_eq!(name_of(&w), "S.T.A.L.K.E.R. 2");
    }

    #[test]
    fn only_library_or_marked_games_are_shown() {
        let none = Marks::default();
        assert!(shown_to_others(&win(1, "eldenring.exe", r"D:\SteamLibrary\steamapps\common\Elden Ring\eldenring.exe", false, false), &none));
        // A guess from full screen: streamed first, never shown to others.
        assert!(!shown_to_others(&win(2, "browser.exe", r"C:\Apps\Yandexrowser.exe", true, false), &none));
        let marked = Marks { yes: vec!["browser.exe".into()], ..Default::default() };
        assert!(shown_to_others(&win(2, "browser.exe", r"C:\Apps\Yandexrowser.exe", true, false), &marked));
    }

    #[test]
    fn libraries_fullscreen_and_marks() {
        let none = Marks::default();
        assert_eq!(reason(r"D:\SteamLibrary\steamapps\common\Elden Ring\Game\eldenring.exe", "eldenring.exe", false, &none), Some("library"));
        assert_eq!(reason(r"C:\Program Files\Epic Games\Fortnite\FortniteClient-Win64-Shipping.exe", "FortniteClient-Win64-Shipping.exe", false, &none), Some("library"));
        assert_eq!(reason(r"C:\XboxGames\Starfield\Content\Starfield.exe", "Starfield.exe", false, &none), Some("library"));
        // Launchers in the same folders are not games.
        assert_eq!(reason(r"C:\Program Files (x86)\Steam\steam.exe", "steam.exe", false, &none), None);
        assert_eq!(reason(r"C:\Program Files (x86)\Epic Games\Launcher\Portal\Binaries\Win64\EpicGamesLauncher.exe", "EpicGamesLauncher.exe", false, &none), None);
        // Tools a streamer has open: no game, windowed or maximized.
        assert_eq!(reason(r"C:\Program Files\WindowsApps\Microsoft.WindowsTerminal_1.0\WindowsTerminal.exe", "WindowsTerminal.exe", false, &none), None);
        assert_eq!(reason(r"C:\Users\u\AppData\Local\AnthropicClaude\app-1.0\claude.exe", "claude.exe", false, &none), None);
        assert_eq!(reason(r"C:\Users\u\AppData\Local\Programs\Microsoft VS Code\Code.exe", "Code.exe", false, &none), None);
        // A game outside the libraries, borderless over the whole monitor.
        assert_eq!(reason(r"C:\Indie\game.exe", "game.exe", true, &none), Some("fullscreen"));
        // A browser or player full screen is no game.
        assert_eq!(reason(r"C:\Program Files\Google\Chrome\Application\chrome.exe", "chrome.exe", true, &none), None);
        assert_eq!(reason(r"C:\Program Files\VideoLAN\VLC\vlc.exe", "vlc.exe", true, &none), None);
        // The user's marks win, in any case of letters.
        let m = Marks { yes: vec!["notes.exe".into()], no: vec!["eldenring.exe".into()], ..Default::default() };
        assert_eq!(reason(r"C:\Apps\Notes.exe", "Notes.exe", false, &m), Some("marked"));
        assert_eq!(reason(r"D:\steamapps\common\ER\eldenring.exe", "EldenRing.exe", true, &m), None);
        assert_eq!(reason("", "", true, &none), None);
    }

    #[test]
    fn games_first_and_the_main_game() {
        let none = Marks::default();
        let mut v = vec![
            win(1, "WindowsTerminal.exe", r"C:\WT\WindowsTerminal.exe", false, false),
            win(2, "old.exe", r"D:\steamapps\common\Old\old.exe", false, true),
            win(3, "claude.exe", r"C:\AnthropicClaude\claude.exe", false, false),
            win(4, "game.exe", r"D:\steamapps\common\G\game.exe", false, false),
        ];
        classify(&mut v, &none);
        assert_eq!(v.iter().map(|w| w.hwnd).collect::<Vec<_>>(), vec![2, 4, 1, 3]);
        assert!(v[0].game && v[1].game && !v[2].game && !v[3].game);
        // A minimized game is passed over for one on screen.
        assert_eq!(main_game(&v).map(|w| w.hwnd), Some(4));
        // Only minimized games: the most recently active one.
        let mut v = vec![win(5, "a.exe", r"D:\games\a.exe", false, true), win(6, "b.exe", r"D:\games\b.exe", false, true)];
        classify(&mut v, &none);
        assert_eq!(main_game(&v).map(|w| w.hwnd), Some(5));
        // A library game before a full-screen guess, both on screen; a guess on screen before
        // a minimized library game.
        let mut v = vec![win(8, "browser.exe", r"C:\Apps\browser.exe", true, false), win(9, "g.exe", r"D:\steamapps\common\G\g.exe", false, false)];
        classify(&mut v, &none);
        assert_eq!(main_game(&v).map(|w| w.hwnd), Some(9));
        v[1].minimized = true;
        assert_eq!(main_game(&v).map(|w| w.hwnd), Some(8));
        let mut v = vec![win(7, "Code.exe", r"C:\VS Code\Code.exe", false, false)];
        classify(&mut v, &none);
        assert!(main_game(&v).is_none());
    }

    #[test]
    fn the_status_switch_and_temporary_rooms() {
        let mut s = serde_json::Map::new();
        assert!(status_on(&s));
        s.insert("game_status".into(), serde_json::json!(false));
        assert!(!status_on(&s));
        // A temporary room (it may be open to anyone with the link): not shared unless chosen.
        let until = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() + 3600;
        let temp = protocol::temp::encode(protocol::temp::Parts { nonce: 7, ends: until, mac: 1 });
        assert!(protocol::temp::ends(&temp).is_some(), "{temp} is not a temporary code");
        assert!(!shared_in(&serde_json::Map::new(), &temp));
        assert!(shared_in(&serde_json::Map::new(), "K7M2Q9XR4TBA"));
        // A lasting signed room (the owner's, as the public one): ordinary, shared.
        let lasting = protocol::temp::encode(protocol::temp::Parts { nonce: 7, ends: protocol::temp::FOREVER, mac: 1 });
        assert!(shared_in(&serde_json::Map::new(), &lasting));
    }

    #[test]
    fn sharing_per_room_and_the_name() {
        let mut s = serde_json::Map::new();
        assert!(shared_in(&s, "K7M2Q9XR4TBA"));
        s.insert("game_share".into(), serde_json::json!({ "K7M2Q9XR4TBA": false, "other": true }));
        assert!(!shared_in(&s, "K7M2Q9XR4TBA"));
        assert!(shared_in(&s, "other"));
        // The program, never the window's title.
        let mut w = win(1, "hunger.exe", "", false, false);
        w.title = "  HUNGER  ".into();
        assert_eq!(name_of(&w), "hunger");
    }

    #[test]
    fn marks_in_the_settings() {
        let mut s = serde_json::Map::new();
        s.insert("games".into(), serde_json::json!({ "yes": ["Notes.exe"], "no": ["x.exe"] }));
        let m = Marks::from_settings(&s);
        assert_eq!(m, Marks { yes: vec!["notes.exe".into()], no: vec!["x.exe".into()], hidden: vec![] });
        assert_eq!(m.with("X.EXE", Some(true)), serde_json::json!({ "yes": ["notes.exe", "x.exe"], "no": [], "hidden": [] }));
        assert_eq!(m.with("notes.exe", None), serde_json::json!({ "yes": [], "no": ["x.exe"], "hidden": [] }));
        assert_eq!(Marks::from_settings(&serde_json::Map::new()), Marks::default());
    }

    fn marks(v: serde_json::Value) -> Marks {
        Marks::from_settings(&serde_json::Map::from_iter([("games".to_string(), v)]))
    }

    #[test]
    fn a_hidden_game_is_a_game_nobody_sees() {
        let lib = win(1, "Hades.exe", r"D:\steamapps\common\Hades\Hades.exe", false, false);
        let m = marks(Marks::default().hide("HADES.exe"));
        assert_eq!(m.hidden, ["hades.exe"]);
        assert_eq!(marks(m.hide("hades.exe")), m);
        let mut v = vec![win(2, "Code.exe", r"C:\VS Code\Code.exe", false, false), lib.clone()];
        classify(&mut v, &m);
        assert!(v[0].game && !v[0].shown);
        assert_eq!(main_game(&v).map(|w| w.hwnd), Some(1));
        // Shown again without a mark (a library's), a program marked by hand with one.
        assert_eq!(marks(m.show("Hades.exe", true)), Marks::default());
        let m = marks(marks(Marks::default().with("tool.exe", Some(true))).hide("tool.exe"));
        assert_eq!((m.yes.len(), m.hidden.len()), (1, 1));
        assert!(!shown_to_others(&win(3, "tool.exe", "", false, false), &m));
        let m = marks(m.show("tool.exe", false));
        assert!(shown_to_others(&win(3, "tool.exe", "", false, false), &m));
        // Undone, or no game: nothing stays hidden. Another program's choice is not touched.
        let m = marks(marks(Marks::default().hide("a.exe")).hide("b.exe"));
        assert_eq!(marks(m.with("a.exe", None)).hidden, ["b.exe"]);
        assert_eq!(marks(m.with("a.exe", Some(false))).hidden, ["b.exe"]);
    }

    #[test]
    fn games_that_ran_are_remembered() {
        let seen = |exe: &str, found| Seen { exe: exe.into(), name: exe.trim_end_matches(".exe").into(), found };
        let a = seen("a.exe", Some("library"));
        let list = remember(&[], &[a.clone(), seen("b.exe", Some("fullscreen"))]).unwrap();
        assert_eq!(list.iter().map(|s| s.exe.as_str()).collect::<Vec<_>>(), ["a.exe", "b.exe"]);
        // Kept in the state and read back; the same one started again changes nothing.
        let state = serde_json::Map::from_iter([("games_seen".to_string(), Seen::value(&list))]);
        assert_eq!(Seen::load(&state), list);
        assert_eq!(remember(&list, &[a]), None);
        // Another one started comes first, and stays known as full screen when it is in a window.
        let list = remember(&list, &[seen("B.exe", None)]).unwrap();
        assert_eq!((list[0].exe.as_str(), list[0].found, list.len()), ("B.exe", Some("fullscreen"), 2));
        let many: Vec<Seen> = (0..80).map(|i| seen(&format!("{i}.exe"), None)).collect();
        let list = remember(&list, &many).unwrap();
        assert_eq!((list.len(), list[0].exe.as_str()), (SEEN_MAX, "0.exe"));
        // A state from elsewhere with something else in it: no games.
        assert!(Seen::load(&serde_json::Map::from_iter([("games_seen".to_string(), serde_json::json!([1, {"exe": "x.exe"}, {"name": "x"}]))])).is_empty());
    }

    #[test]
    fn the_settings_list() {
        let windows = [
            win(1, "Code.exe", r"C:\VS Code\Code.exe", false, false),
            win(2, "Hades.exe", r"D:\steamapps\common\Hades\Hades.exe", false, false),
            win(3, "tool.exe", r"C:\Tool\tool.exe", false, false),
            win(4, "code.exe", r"C:\VS Code\Code.exe", false, false),
        ];
        let seen = [Seen { exe: "HADES.exe".into(), name: "Hades".into(), found: Some("library") }, Seen { exe: "dolphin.exe".into(), name: "Dolphin".into(), found: Some("fullscreen") }, Seen { exe: "old.exe".into(), name: "Old".into(), found: None }];
        let m = Marks { yes: vec!["tool.exe".into()], no: vec!["paper.exe".into()], hidden: vec!["hades.exe".into()] };
        let list = programs(&windows, &seen, &m);
        let row = |p: &Program| (p.name.clone(), p.running, p.game(), p.shown(), p.changed());
        assert_eq!(
            list.iter().map(row).collect::<Vec<_>>(),
            [("Hades".into(), true, true, false, true), ("tool".into(), true, true, true, true), ("Dolphin".into(), false, true, false, false), ("paper".into(), false, false, false, true)]
        );
        assert_eq!(others(&windows, &list).iter().map(|w| w.hwnd).collect::<Vec<_>>(), [1]);
        // All undone: the tool added by hand is one of the others again.
        let list = programs(&windows, &seen, &Marks::default());
        assert_eq!(list.iter().map(row).collect::<Vec<_>>(), [("Hades".into(), true, true, true, false), ("Dolphin".into(), false, true, false, false)]);
        assert_eq!(others(&windows, &list).iter().map(|w| w.hwnd).collect::<Vec<_>>(), [1, 3]);
        // What the list says of a running program is what the others get.
        for m in [Marks::default(), m] {
            for w in &windows {
                let listed = programs(std::slice::from_ref(w), &[], &m).iter().any(|p| p.exe == w.exe && p.shown());
                assert_eq!(listed, shown_to_others(w, &m), "{}", w.exe);
            }
        }
    }
}
