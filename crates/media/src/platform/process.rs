//! This process, the ones it starts, and what they print.

use std::path::Path;
use std::process::{Child, Command};

/// `cmd` gets no console window.
pub fn no_console(cmd: &mut Command) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    #[cfg(not(windows))]
    let _ = cmd;
}

/// Runs a line of the system's shell with no window, on its own: it goes on after we end.
#[cfg(windows)]
pub fn run_line(line: &str) -> std::io::Result<()> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    const DETACHED_PROCESS: u32 = 0x0000_0008;
    Command::new("cmd").arg("/c").raw_arg(line).creation_flags(CREATE_NO_WINDOW | DETACHED_PROCESS).spawn().map(|_| ())
}

/// Shows a file in Explorer (selected), never opens it.
pub fn show_in_folder(path: &Path) -> std::io::Result<()> {
    let mut cmd = Command::new("explorer.exe");
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.raw_arg(select_arg(path));
    }
    #[cfg(not(windows))]
    cmd.arg(path);
    cmd.spawn().map(|_| ())
}

/// Explorer's argument to show `path` selected: `/select,"<path>"`, the quotes around the path
/// only. Given as one argument with a space in the path, it was quoted whole
/// (`"/select,...Recording 2026...mp3"`), which Explorer does not take: it opened Documents
/// instead (2026-12-05).
#[cfg(windows)]
fn select_arg(path: &std::path::Path) -> String {
    format!("/select,\"{}\"", path.display())
}

/// Ends `proc` when we end, however that comes. The job it is put in is never closed by us;
/// our end closes it.
#[cfg(windows)]
pub fn end_with_us(proc: &Child) -> Result<(), String> {
    use std::os::windows::io::AsRawHandle;
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::System::JobObjects::*;
    static JOB: std::sync::OnceLock<Option<isize>> = std::sync::OnceLock::new();
    let job = *JOB.get_or_init(|| unsafe {
        let j = CreateJobObjectW(None, None).ok()?;
        let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        SetInformationJobObject(j, JobObjectExtendedLimitInformation, &info as *const _ as *const std::ffi::c_void, std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32).ok()?;
        Some(j.0 as isize)
    });
    let job = job.ok_or("no job")?;
    unsafe { AssignProcessToJobObject(HANDLE(job as *mut std::ffi::c_void), HANDLE(proc.as_raw_handle())) }.map_err(|e| e.to_string())
}

#[cfg(not(windows))]
pub fn end_with_us(_: &Child) -> Result<(), String> {
    Ok(())
}

/// This process one step above ordinary programs, or back to normal.
#[cfg(windows)]
pub fn above_normal(on: bool) -> Result<(), String> {
    use windows::Win32::System::Threading::{GetCurrentProcess, SetPriorityClass, ABOVE_NORMAL_PRIORITY_CLASS, NORMAL_PRIORITY_CLASS};
    unsafe { SetPriorityClass(GetCurrentProcess(), if on { ABOVE_NORMAL_PRIORITY_CLASS } else { NORMAL_PRIORITY_CLASS }) }.map_err(|e| e.to_string())
}

/// A fault ends this process quietly: no "stopped working" box.
#[cfg(windows)]
pub fn no_fault_box() {
    #[link(name = "kernel32")]
    extern "system" {
        fn SetErrorMode(mode: u32) -> u32;
    }
    unsafe { SetErrorMode(0x0001 | 0x0002) };
}

/// Stderr goes somewhere: false in an app started from a shortcut.
#[cfg(windows)]
pub fn has_stderr() -> bool {
    use windows::Win32::System::Console::{GetStdHandle, STD_ERROR_HANDLE};
    unsafe { GetStdHandle(STD_ERROR_HANDLE) }.is_ok_and(|h| !h.is_invalid() && !h.0.is_null())
}

/// All this process prints goes to a pipe from now on: its reading end.
#[cfg(windows)]
pub fn output_to_pipe() -> Option<std::fs::File> {
    use std::os::windows::io::FromRawHandle;
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::System::Console::{SetStdHandle, STD_ERROR_HANDLE, STD_OUTPUT_HANDLE};
    use windows::Win32::System::Pipes::CreatePipe;
    let (mut r, mut w) = (HANDLE::default(), HANDLE::default());
    unsafe {
        CreatePipe(&mut r, &mut w, None, 64 * 1024).ok()?;
        SetStdHandle(STD_ERROR_HANDLE, w).ok()?;
        let _ = SetStdHandle(STD_OUTPUT_HANDLE, w);
        Some(std::fs::File::from_raw_handle(r.0))
    }
}

/// What stdout led to, for us alone; anything printed goes to stderr from now on.
/// C code (GStreamer, plugins, drivers) prints through the C runtime's descriptor 1, which
/// still is the old stdout: we take a copy of it, and descriptor 1 becomes stderr (review
/// 2026-11-22: a stray printf would have broken the video process's link).
#[cfg(windows)]
pub fn take_stdout() -> std::fs::File {
    use std::os::windows::io::FromRawHandle;
    use windows::Win32::System::Console::{GetStdHandle, SetStdHandle, STD_ERROR_HANDLE, STD_OUTPUT_HANDLE};
    extern "C" {
        fn _dup(fd: i32) -> i32;
        fn _dup2(from: i32, to: i32) -> i32;
        fn _get_osfhandle(fd: i32) -> isize;
    }
    unsafe {
        let own = _dup(1);
        let h = if own >= 0 { _get_osfhandle(own) } else { -1 };
        let h = if h != -1 && h != -2 { windows::Win32::Foundation::HANDLE(h as *mut std::ffi::c_void) } else { GetStdHandle(STD_OUTPUT_HANDLE).expect("stdout") };
        let _ = _dup2(2, 1);
        if let Ok(e) = GetStdHandle(STD_ERROR_HANDLE) {
            let _ = SetStdHandle(STD_OUTPUT_HANDLE, e);
        }
        std::fs::File::from_raw_handle(h.0)
    }
}

/// The window `hwnd` does not answer within 300 ms: its thread is busy, and a
/// video window inside it may wait for it. 0 (none): never.
#[cfg(windows)]
pub fn window_busy(hwnd: isize) -> bool {
    use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
    use windows::Win32::UI::WindowsAndMessaging::{SendMessageTimeoutW, SMTO_ABORTIFHUNG};
    if hwnd == 0 || !unsafe { windows::Win32::UI::WindowsAndMessaging::IsWindow(Some(HWND(hwnd as *mut std::ffi::c_void))) }.as_bool() {
        return false;
    }
    let mut r = 0usize;
    let ok = unsafe { SendMessageTimeoutW(HWND(hwnd as *mut std::ffi::c_void), 0, WPARAM(0), LPARAM(0), SMTO_ABORTIFHUNG, 300, Some(&mut r)) };
    ok.0 == 0
}

#[cfg(not(windows))]
pub fn window_busy(_hwnd: isize) -> bool {
    false
}

/// Lets process `pid` bring its window to the front.
#[cfg(windows)]
pub fn allow_foreground(pid: u32) {
    let _ = unsafe { windows::Win32::UI::WindowsAndMessaging::AllowSetForegroundWindow(pid) };
}

#[cfg(not(windows))]
pub fn allow_foreground(_pid: u32) {}

#[cfg(all(test, windows))]
mod reveal_tests {
    /// The quotes go around the path only, so a name with spaces is selected, not Documents.
    #[test]
    fn select_quotes_the_path_only() {
        let p = std::path::Path::new(r"C:\Users\x\Downloads\Backseat\ROOM\My clip 01.mp3");
        assert_eq!(super::select_arg(p), r#"/select,"C:\Users\x\Downloads\Backseat\ROOM\My clip 01.mp3""#);
    }
}
