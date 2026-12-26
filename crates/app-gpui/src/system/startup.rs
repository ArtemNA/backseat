//! What Windows starts with the user's session: values under HKCU\...\Run.

const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn open() -> Result<windows::Win32::System::Registry::HKEY, String> {
    use windows::Win32::System::Registry::*;
    let key = wide(RUN_KEY);
    let mut h = HKEY::default();
    let e = unsafe { RegCreateKeyExW(HKEY_CURRENT_USER, windows::core::PCWSTR(key.as_ptr()), None, None, REG_OPTION_NON_VOLATILE, KEY_SET_VALUE, None, &mut h, None) };
    if e.is_err() {
        return Err(format!("open Run: {e:?}"));
    }
    Ok(h)
}

/// Has Windows run `cmd` when the user signs in.
pub fn set(value: &str, cmd: &str) -> Result<(), String> {
    use windows::Win32::System::Registry::*;
    let h = open()?;
    let name = wide(value);
    let data = wide(cmd);
    let bytes = unsafe { std::slice::from_raw_parts(data.as_ptr() as *const u8, data.len() * 2) };
    let e = unsafe { RegSetValueExW(h, windows::core::PCWSTR(name.as_ptr()), None, REG_SZ, Some(bytes)) };
    unsafe {
        let _ = RegCloseKey(h);
    }
    if e.is_err() {
        return Err(format!("write: {e:?}"));
    }
    Ok(())
}

/// No longer. Already gone is fine.
pub fn remove(value: &str) -> Result<(), String> {
    use windows::Win32::System::Registry::*;
    let h = open()?;
    let name = wide(value);
    let e = unsafe { RegDeleteValueW(h, windows::core::PCWSTR(name.as_ptr())) };
    unsafe {
        let _ = RegCloseKey(h);
    }
    if e.is_err() && e != windows::Win32::Foundation::ERROR_FILE_NOT_FOUND {
        return Err(format!("delete: {e:?}"));
    }
    Ok(())
}
