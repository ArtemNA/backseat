//! Which windows are games: for the source list (games first, the main game picked) and the
//! API's `{"kind": "game"}` source (a Stream Deck key streams the game being played).
//!
//! A window is a game when its user marked the program so, else when the program is
//! installed in a game library (Steam, Epic, GOG...), else when it runs borderless over its
//! whole monitor (how games run full screen) and is not a known non-game (a browser or a
//! video player full screen). A program marked "not a game" never is.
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
}

impl Marks {
    /// From the settings' `"games": {"yes": [...], "no": [...]}`.
    pub fn from_settings(settings: &serde_json::Map<String, serde_json::Value>) -> Marks {
        let list = |k: &str| -> Vec<String> {
            settings.get("games").and_then(|g| g.get(k)).and_then(|v| v.as_array()).map(|a| a.iter().filter_map(|x| x.as_str()).map(|x| x.to_lowercase()).collect()).unwrap_or_default()
        };
        Marks { yes: list("yes"), no: list("no") }
    }

    /// The settings' value with `exe` marked a game (true), not a game (false) or unmarked.
    pub fn with(&self, exe: &str, game: Option<bool>) -> serde_json::Value {
        let exe = exe.to_lowercase();
        let mut m = self.clone();
        m.yes.retain(|x| *x != exe);
        m.no.retain(|x| *x != exe);
        match game {
            Some(true) => m.yes.push(exe),
            Some(false) => m.no.push(exe),
            None => {}
        }
        serde_json::json!({ "yes": m.yes, "no": m.no })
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

/// Whether what we play is shown at all: the settings' `"game_status"` (on unless set off).
/// Off, nothing is told to any room, whatever each room's own choice (`shared_in`; the user's
/// decision 2026-12-04). STREAMER_DEBUG_STATUS_IGNORED: always on (the spoiled variant).
pub fn status_on(settings: &serde_json::Map<String, serde_json::Value>) -> bool {
    std::env::var_os("STREAMER_DEBUG_STATUS_IGNORED").is_some() || settings.get("game_status").and_then(|v| v.as_bool()).unwrap_or(true)
}

/// The name the others see: the game's folder in its library ("Elden Ring" for
/// `...\steamapps\common\Elden Ring\Game\eldenring.exe`), else the program's name without
/// ".exe". Not the window's title: it may be anything (a document's name in a full-screen
/// viewer), and some games put their frame rate in it, a new name every 2 s (review 2026-12-04).
/// STREAMER_DEBUG_GAME_TITLE: the window's title and every game shown, the old way (the
/// spoiled variant for the game gate).
pub fn name_of(w: &WindowInfo) -> String {
    if std::env::var_os("STREAMER_DEBUG_GAME_TITLE").is_some() && !w.title.trim().is_empty() {
        return w.title.trim().chars().take(80).collect();
    }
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
/// remote desktop full screen; user's decision 2026-12-04).
pub fn shown_to_others(w: &WindowInfo, marks: &Marks) -> bool {
    let r = reason(&w.path, &w.exe, w.fullscreen, marks);
    if std::env::var_os("STREAMER_DEBUG_GAME_TITLE").is_some() {
        return r.is_some();
    }
    matches!(r, Some("library" | "marked"))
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
        let marked = Marks { yes: vec!["browser.exe".into()], no: vec![] };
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
        let m = Marks { yes: vec!["notes.exe".into()], no: vec!["eldenring.exe".into()] };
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
        assert_eq!(m, Marks { yes: vec!["notes.exe".into()], no: vec!["x.exe".into()] });
        assert_eq!(m.with("X.EXE", Some(true)), serde_json::json!({ "yes": ["notes.exe", "x.exe"], "no": [] }));
        assert_eq!(m.with("notes.exe", None), serde_json::json!({ "yes": [], "no": ["x.exe"] }));
        assert_eq!(Marks::from_settings(&serde_json::Map::new()), Marks::default());
    }
}
