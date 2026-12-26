//! What the window asks of Windows. Only the modules in here call Windows; the rest of the app
//! calls these functions, which take and return plain values: a window is its handle as a
//! number (0: none). (`media::platform` is the same for what lies under the window.)

pub mod dialog;
pub mod picker;
pub mod screens;
pub mod startup;
pub mod tip;
pub mod window;

/// Fills `out` with random bytes fit for secrets. False: the system had none to give.
pub fn random(out: &mut [u8]) -> bool {
    use windows::Win32::Security::Cryptography::{BCryptGenRandom, BCRYPT_USE_SYSTEM_PREFERRED_RNG};
    unsafe { BCryptGenRandom(None, out, BCRYPT_USE_SYSTEM_PREFERRED_RNG) }.is_ok()
}

/// The user's display languages, the preferred first ("uk-UA"). Not the regional format.
pub fn languages() -> Vec<String> {
    use windows::Win32::Globalization::{GetUserPreferredUILanguages, MUI_LANGUAGE_NAME};
    let (mut count, mut len) = (0u32, 0u32);
    if unsafe { GetUserPreferredUILanguages(MUI_LANGUAGE_NAME, &mut count, None, &mut len) }.is_err() {
        return vec![];
    }
    let mut buf = vec![0u16; len as usize];
    if unsafe { GetUserPreferredUILanguages(MUI_LANGUAGE_NAME, &mut count, Some(windows::core::PWSTR(buf.as_mut_ptr())), &mut len) }.is_err() {
        return vec![];
    }
    String::from_utf16_lossy(&buf).split('\0').filter(|l| !l.is_empty()).map(String::from).collect()
}

/// A moment on the user's clock. `weekday` counts from Sunday, 0.
pub struct LocalTime {
    pub year: u16,
    pub month: u16,
    pub day: u16,
    pub weekday: u16,
    pub hour: u16,
    pub minute: u16,
}

/// `ms` since 1970 (UTC) on the user's clock.
pub fn local_time(ms: i64) -> Option<LocalTime> {
    use windows::Win32::Foundation::{FILETIME, SYSTEMTIME};
    use windows::Win32::System::Time::{FileTimeToSystemTime, SystemTimeToTzSpecificLocalTime};
    let ft = (ms as u64 + 11_644_473_600_000) * 10_000;
    let f = FILETIME { dwLowDateTime: ft as u32, dwHighDateTime: (ft >> 32) as u32 };
    let (mut utc, mut loc) = (SYSTEMTIME::default(), SYSTEMTIME::default());
    unsafe {
        FileTimeToSystemTime(&f, &mut utc).ok()?;
        SystemTimeToTzSpecificLocalTime(None, &utc, &mut loc).ok()?;
    }
    Some(LocalTime { year: loc.wYear, month: loc.wMonth, day: loc.wDay, weekday: loc.wDayOfWeek, hour: loc.wHour, minute: loc.wMinute })
}

#[cfg(test)]
mod tests {
    /// What calls Windows in `text` (comments aside).
    fn found(text: &str) -> Vec<&str> {
        text.lines().filter(|l| !l.trim_start().starts_with("//") && [concat!("windows", "::"), concat!("extern ", "\"system\"")].iter().any(|c| l.contains(c))).collect()
    }

    #[test]
    fn windows_is_called_in_here_only() {
        let (inside, outside): (Vec<_>, Vec<_>) = crate::sources().into_iter().partition(|(p, _)| p.ends_with("src/system.rs") || p.parent().is_some_and(|d| d.ends_with("system")));
        assert!(inside.iter().filter(|(_, text)| !found(text).is_empty()).count() > 5, "the search finds nothing where Windows is called");
        assert!(outside.len() > 20);
        for (path, text) in outside {
            assert_eq!(found(&text), Vec::<&str>::new(), "{}: Windows is called in system.rs and system/", path.display());
        }
    }

    #[test]
    fn a_moment_on_the_users_clock() {
        // Noon in UTC on Monday, 21 December 2026: that day anywhere from -12 to +11.
        let d = super::local_time(1_797_854_400_000).unwrap();
        assert_eq!((d.year, d.month, d.day, d.weekday), (2026, 12, 21, 1));
    }

    #[test]
    fn random_bytes_differ() {
        let (mut a, mut b) = ([0u8; 16], [0u8; 16]);
        assert!(super::random(&mut a) && super::random(&mut b));
        assert_ne!(a, b);
    }
}
