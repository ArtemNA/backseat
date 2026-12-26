//! Start with Windows: a value under HKCU\...\Run that starts the app. On by default; the
//! setting "autostart" false turns it off. Such a start opens the window, or stays hidden in the
//! tray with the setting "autostart_window" false. Only the installed app (backseat.exe)
//! writes it: dev builds and test runs never touch the registry, they log what they would do.

use crate::system::startup;

/// The value's name.
const VALUE: &str = "Backseat";
/// The argument the Run value passes: this start is Windows', not the user's.
pub const ARG: &str = "--autostart";

/// This start came from Windows' autostart.
pub fn started_by_windows() -> bool {
    std::env::args().skip(1).any(|a| a.eq_ignore_ascii_case(ARG))
}

/// Whether the setting is on (the default).
pub fn wanted() -> bool {
    crate::settings().get("autostart").and_then(|v| v.as_bool()) != Some(false)
}

/// Whether a start with Windows opens the window (the default) or stays in the tray.
pub fn opens_window() -> bool {
    window_setting(&crate::settings())
}

fn window_setting(settings: &serde_json::Map<String, serde_json::Value>) -> bool {
    settings.get("autostart_window").and_then(|v| v.as_bool()) != Some(false)
}

/// The Run value's command for `exe`.
fn command(exe: &std::path::Path) -> String {
    format!("\"{}\" {ARG}", exe.display())
}

/// Brings the Run value in line with the setting: on writes it (with this exe's path, so a
/// move or reinstall elsewhere follows), off deletes it.
pub fn sync() {
    let on = wanted();
    let Ok(exe) = std::env::current_exe() else { return };
    let installed = exe.file_name().is_some_and(|n| n.eq_ignore_ascii_case("backseat.exe"));
    if !installed || backseat_core::testing() {
        eprintln!("autostart: {} (not written: {})", if on { command(&exe) } else { "off".into() }, if installed { "test run" } else { "not the installed app" });
        return;
    }
    let r = if on { startup::set(VALUE, &command(&exe)) } else { startup::remove(VALUE) };
    match r {
        Ok(()) => eprintln!("autostart: {}", if on { "on" } else { "off" }),
        Err(e) => eprintln!("autostart: {e}"),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn command_quotes_the_path() {
        let c = super::command(std::path::Path::new(r"C:\Program Files\Backseat\backseat.exe"));
        assert_eq!(c, r#""C:\Program Files\Backseat\backseat.exe" --autostart"#);
    }

    #[test]
    fn the_window_opens_unless_turned_off() {
        let with = |key: &str, on: bool| super::window_setting(&serde_json::Map::from_iter([(key.to_string(), on.into())]));
        // Settings from before this choice have no value: the window opens for them too.
        assert!(with("autostart", true));
        assert!(with("autostart_window", true));
        assert!(!with("autostart_window", false));
    }
}
