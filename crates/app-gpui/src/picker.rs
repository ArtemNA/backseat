//! Windows' file picker for the chat's paperclip, our own instead of GPUI's: it opens in the
//! Downloads folder (not the last one used: a user's picker stayed hidden there, building its
//! view of that folder, with the app waiting on it), and a picker not shown within `WAIT` is
//! closed, so the app is never left locked behind an invisible one.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;
use windows::core::HSTRING;
use windows::Win32::Foundation::{ERROR_CANCELLED, HWND, LPARAM, WPARAM};
use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_ALL, COINIT_APARTMENTTHREADED};
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::Shell::{FileOpenDialog, FOLDERID_Downloads, IFileOpenDialog, IShellItem, SHCreateItemFromParsingName, SHGetKnownFolderPath, FOS_ALLOWMULTISELECT, FOS_FILEMUSTEXIST, FOS_FORCEFILESYSTEM, KF_FLAG_DEFAULT, SIGDN_FILESYSPATH};
use windows::Win32::UI::WindowsAndMessaging::{EnumThreadWindows, GetClassNameW, IsWindowVisible, PostMessageW, WM_CLOSE};

/// How long the picker may take to show itself.
pub const WAIT: Duration = Duration::from_secs(8);

pub enum Picked {
    Files(Vec<PathBuf>),
    Cancelled,
    /// It never showed (`WAIT`), and was closed.
    NotShown,
}

/// Shows the picker owned by `owner` (blocks: run it off the UI thread).
/// STREAMER_DEBUG_PICKER_STUCK: closed after `WAIT` even when shown (the gate's way to see the
/// closing work without a stuck folder).
pub fn pick(owner: isize, title: &str) -> Result<Picked, String> {
    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().map_err(|e| e.to_string())?;
        let r = show(owner, title);
        CoUninitialize();
        r
    }
}

unsafe fn show(owner: isize, title: &str) -> Result<Picked, String> {
    let dialog: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_ALL).map_err(|e| e.to_string())?;
    dialog.SetOptions(FOS_FILEMUSTEXIST | FOS_ALLOWMULTISELECT | FOS_FORCEFILESYSTEM).map_err(|e| e.to_string())?;
    let _ = dialog.SetTitle(&HSTRING::from(title));
    let _ = dialog.SetOkButtonLabel(&HSTRING::from(title));
    // Downloads, always (SetFolder wins over the folder remembered from last time).
    if let Ok(p) = SHGetKnownFolderPath(&FOLDERID_Downloads, KF_FLAG_DEFAULT, None) {
        let path = p.to_string().unwrap_or_default();
        CoTaskMemFree(Some(p.0 as _));
        if let Ok(item) = SHCreateItemFromParsingName::<_, _, IShellItem>(&HSTRING::from(path), None) {
            let _ = dialog.SetFolder(&item);
        }
    }
    // The watchdog: this thread's picker not visible after WAIT is closed.
    let done = Arc::new(AtomicBool::new(false));
    let timed_out = Arc::new(AtomicBool::new(false));
    let thread = GetCurrentThreadId();
    // STREAMER_DEBUG_NO_PICK_WATCHDOG: none (the gate's spoiled variant).
    if std::env::var_os("STREAMER_DEBUG_NO_PICK_WATCHDOG").is_none() {
        let (done, timed_out) = (done.clone(), timed_out.clone());
        std::thread::spawn(move || {
            std::thread::sleep(WAIT);
            if done.load(Ordering::SeqCst) {
                return;
            }
            let stuck = std::env::var_os("STREAMER_DEBUG_PICKER_STUCK").is_some();
            // Every dialog window of this thread (a helper one may come first), hidden ones only
            // unless forced; whether any was closed comes back through `l`.
            struct Ask {
                all: bool,
                closed: bool,
            }
            unsafe extern "system" fn close_hidden(h: HWND, l: LPARAM) -> windows::core::BOOL {
                let ask = &mut *(l.0 as *mut Ask);
                let mut class = [0u16; 32];
                let n = GetClassNameW(h, &mut class) as usize;
                if String::from_utf16_lossy(&class[..n]) == "#32770" && (ask.all || !IsWindowVisible(h).as_bool()) {
                    let _ = PostMessageW(Some(h), WM_CLOSE, WPARAM(0), LPARAM(0));
                    ask.closed = true;
                }
                windows::core::BOOL(1)
            }
            let mut ask = Ask { all: stuck, closed: false };
            let _ = EnumThreadWindows(thread, Some(close_hidden), LPARAM(&mut ask as *mut Ask as isize));
            if ask.closed {
                timed_out.store(true, Ordering::SeqCst);
                eprintln!("chat: the file picker did not show in {} s; closed", WAIT.as_secs());
            }
        });
    }
    let shown = dialog.Show(Some(HWND(owner as *mut _)));
    done.store(true, Ordering::SeqCst);
    if let Err(e) = shown {
        if timed_out.load(Ordering::SeqCst) {
            return Ok(Picked::NotShown);
        }
        if e.code() == ERROR_CANCELLED.to_hresult() {
            return Ok(Picked::Cancelled);
        }
        return Err(e.to_string());
    }
    let results = dialog.GetResults().map_err(|e| e.to_string())?;
    let n = results.GetCount().map_err(|e| e.to_string())?;
    let mut paths = vec![];
    for i in 0..n {
        let item = results.GetItemAt(i).map_err(|e| e.to_string())?;
        let name = item.GetDisplayName(SIGDN_FILESYSPATH).map_err(|e| e.to_string())?;
        paths.push(PathBuf::from(name.to_string().unwrap_or_default()));
        CoTaskMemFree(Some(name.0 as _));
    }
    Ok(if paths.is_empty() { Picked::Cancelled } else { Picked::Files(paths) })
}
