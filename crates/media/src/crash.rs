//! Crash records. A fault nobody handles (an access violation in native code, say), a C
//! `abort()` or a panic ends the process; the log thread (`logfile`) reads stderr through a
//! pipe and dies with it, so the last words were lost, and Windows' own reports may be off.
//! `install` writes a line straight into the log file first (stderr when there is none: the
//! video process, whose stderr is the app's log) and, for a fault or an abort, a small
//! minidump into `%LOCALAPPDATA%\Backseat\crashes` (the newest `KEEP` kept;
//! STREAMER_CRASH_DIR elsewhere, for tests). Dumps hold the process's memory (room codes,
//! connection texts): they stay on this machine unless the user sends one.
//!
//! The record of a fault or an abort is written by a thread of its own (a full stack: the
//! faulting one may have overflowed its own; a timeout of `WRITE_WAIT`: a lock the crash left
//! held could stall it, and the process must still end). The dump itself is written by a process
//! of its own, this program started for that alone (`write_if_asked`): MiniDumpWriteDump stops
//! every other thread of the process it is of, and loads DLLs in the one it runs in. In the
//! crashed process it waited for ever for a loader lock whose holder it had stopped: an empty
//! dump and a process that never ended (2026-12-26). Not recorded: Rust's own aborts
//! (`std::process::abort`, out of memory, a panic while panicking, a panic out of a callback
//! that cannot unwind) go through `__fastfail`, which passes no filter (a panic still leaves
//! its line first); nor do the C runtime's own fast fails (`/GS`, CFG, heap corruption).
//! Reading a dump needs the PDB of that exact build.

use std::path::Path;

/// Dumps kept, the newest.
pub const KEEP: usize = 3;

/// Starts the records: `log` the log file (None: stderr), `who` names the dumps.
/// STREAMER_DEBUG_NO_CRASH_RECORD (the spoiled variant): none. STREAMER_DEBUG_CRASH_AFTER=SECS
/// (tests): a thread named "crash-test" faults after SECS seconds; =abort:SECS calls the C
/// abort(); =panic:SECS panics (and the process ends, as for a panic on the main thread);
/// =overflow:SECS overflows its stack; =two:SECS: two threads fault at once; =loader:SECS
/// faults while another thread loads DLLs all the time (holds Windows' loader lock).
/// STREAMER_DEBUG_DUMP_INSIDE (the spoiled variant): the crashed process writes its dump itself.
pub fn install(log: Option<&Path>, who: &'static str) {
    if std::env::var_os("STREAMER_DEBUG_NO_CRASH_RECORD").is_none() {
        imp::install(log, who);
    }
    if let Ok(v) = std::env::var("STREAMER_DEBUG_CRASH_AFTER") {
        let (how, secs) = v.split_once(':').unwrap_or(("fault", v.as_str()));
        let (how, secs) = (how.to_string(), secs.parse::<u64>().unwrap_or(3));
        let _ = std::thread::Builder::new().name("crash-test".into()).spawn(move || {
            std::thread::sleep(std::time::Duration::from_secs(secs));
            eprintln!("crash test: {how} now");
            match how.as_str() {
                "abort" => imp::c_abort(),
                "panic" => {
                    let r = std::panic::catch_unwind(|| panic!("crash test panic"));
                    if r.is_err() {
                        std::process::exit(101);
                    }
                }
                "overflow" => {
                    eprintln!("crash test: {}", deep(0));
                }
                "two" => {
                    let other = std::thread::Builder::new().name("crash-test-2".into()).spawn(fault);
                    fault();
                    let _ = other.map(|h| h.join());
                }
                "loader" => {
                    imp::load_all_the_time();
                    fault();
                }
                _ => fault(),
            }
        });
    }
}

/// Becomes the process that writes a crashed one's dump and never returns when the command line
/// asks for it; else returns at once. First thing in `main` of every program that calls
/// `install`, or its dumps are not written.
pub fn write_if_asked() {
    #[cfg(windows)]
    if let Some(a) = std::env::args().skip(1).find_map(|a| a.strip_prefix(imp::SWITCH).map(str::to_string)) {
        std::process::exit(imp::write_for(&a));
    }
}

/// Tests only: the dump of a running process of ours that hangs (or of this one) to `path`, by a
/// process of its own; waits for it. One that takes too long ends the process it is of.
#[cfg(windows)]
pub fn dump_running(pid: u32, path: &Path) -> Result<(), String> {
    imp::dump_from_outside(pid, 0, 0, path)
}

/// A write through a null pointer: an access violation in our own code.
fn fault() {
    unsafe { std::ptr::write_volatile(std::ptr::null_mut::<u32>(), 1) }
}

/// Recursion with no end (a stack overflow), not optimised away.
#[allow(unconditional_recursion)]
#[inline(never)]
fn deep(n: u64) -> u64 {
    let pad = std::hint::black_box([n; 64]);
    deep(n + 1) + pad[n as usize % 64]
}

#[cfg(windows)]
mod imp {
    use std::ffi::c_void;
    use std::io::Write;
    use std::os::windows::io::AsRawHandle;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};
    use std::sync::{Mutex, OnceLock};
    use std::time::{Duration, Instant};

    /// How long the faulting thread waits for the record (then the process ends anyway).
    const WRITE_WAIT_MS: u32 = 20_000;
    /// How long the writing process takes at most: then it ends the crashed one, whose threads
    /// it may have stopped, and itself. Under WRITE_WAIT_MS, which those cannot see pass.
    const WRITER_LIMIT: Duration = Duration::from_secs(15);
    /// The writing process's argument: this, then "pid,thread,exception,path".
    pub const SWITCH: &str = "--write-crash-dump=";
    /// Panic lines written at most (caught panics repeat; the log has its own cap).
    const PANIC_BYTES_MAX: u64 = 256 * 1024;

    struct Where {
        log: Option<Mutex<std::fs::File>>,
        dumps: PathBuf,
        who: &'static str,
    }
    static WHERE: OnceLock<Where> = OnceLock::new();
    /// The filter that was there before ours: called after it.
    static BEFORE: AtomicUsize = AtomicUsize::new(0);
    /// One record per process: the first thread to crash claims it.
    static CLAIMED: AtomicBool = AtomicBool::new(false);
    /// The record is written (or given up): threads that crashed meanwhile may go on.
    static DONE: AtomicBool = AtomicBool::new(false);
    /// For the writing thread: the crashed thread and its exception (0: an abort).
    static CRASHED_THREAD: AtomicU32 = AtomicU32::new(0);
    static CRASHED_POINTERS: AtomicUsize = AtomicUsize::new(0);
    static PANIC_BYTES: AtomicU64 = AtomicU64::new(0);

    #[repr(C)]
    struct ExceptionRecord {
        code: u32,
        flags: u32,
        next: *mut ExceptionRecord,
        address: *mut c_void,
        params: u32,
        info: [usize; 15],
    }
    #[repr(C)]
    pub struct ExceptionPointers {
        record: *mut ExceptionRecord,
        context: *mut c_void,
    }
    /// MINIDUMP_EXCEPTION_INFORMATION (packed to 4 in the Windows headers).
    #[repr(C, packed(4))]
    struct DumpException {
        thread: u32,
        pointers: *mut ExceptionPointers,
        client: i32,
    }
    type Filter = unsafe extern "system" fn(*mut ExceptionPointers) -> i32;
    type ThreadStart = unsafe extern "system" fn(*mut c_void) -> u32;

    #[link(name = "kernel32")]
    extern "system" {
        fn SetUnhandledExceptionFilter(f: Option<Filter>) -> usize;
        fn GetCurrentProcess() -> isize;
        fn GetCurrentProcessId() -> u32;
        fn GetCurrentThreadId() -> u32;
        fn GetCurrentThread() -> isize;
        fn OpenThread(access: u32, inherit: i32, id: u32) -> isize;
        fn CreateThread(attrs: *const c_void, stack: usize, start: ThreadStart, param: *mut c_void, flags: u32, id: *mut u32) -> isize;
        fn WaitForSingleObject(h: isize, ms: u32) -> u32;
        fn CloseHandle(h: isize) -> i32;
        fn GetModuleHandleExW(flags: u32, addr: *const c_void, module: *mut isize) -> i32;
        fn GetModuleFileNameW(module: isize, name: *mut u16, size: u32) -> u32;
        fn GetThreadDescription(thread: isize, desc: *mut *mut u16) -> i32;
        fn LocalFree(p: *mut c_void) -> *mut c_void;
        fn OpenProcess(access: u32, inherit: i32, id: u32) -> isize;
        fn TerminateProcess(process: isize, code: u32) -> i32;
        fn GetModuleHandleA(name: *const u8) -> isize;
        fn GetProcAddress(module: isize, name: *const u8) -> *const c_void;
    }
    #[link(name = "dbghelp")]
    extern "system" {
        fn MiniDumpWriteDump(process: isize, pid: u32, file: isize, kind: u32, exc: *const DumpException, user: *const c_void, cb: *const c_void) -> i32;
    }
    extern "C" {
        fn signal(sig: i32, handler: usize) -> usize;
        fn abort() -> !;
    }
    const SIGABRT: i32 = 22;
    const THREAD_QUERY_LIMITED_INFORMATION: u32 = 0x0800;

    pub fn c_abort() -> ! {
        unsafe { abort() }
    }

    pub fn install(log: Option<&Path>, who: &'static str) {
        let dumps = crate::paths::crashes();
        let _ = std::fs::create_dir_all(&dumps);
        rotate(&dumps);
        let log = log.and_then(|p| std::fs::OpenOptions::new().append(true).open(p).ok()).map(Mutex::new);
        if WHERE.set(Where { log, dumps, who }).is_err() {
            return;
        }
        let before = unsafe { SetUnhandledExceptionFilter(Some(filter)) };
        BEFORE.store(before, Ordering::SeqCst);
        unsafe { signal(SIGABRT, on_abort as extern "C" fn(i32) as usize) };
        let default = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            let w = WHERE.get();
            let Some(Some(f)) = w.map(|w| w.log.as_ref()) else {
                default(info);
                return;
            };
            // Straight into the file (stderr's pipe may not be read before the end), masked
            // as the log is, and capped.
            let what = crate::logfile::redact(&info.to_string().replace(['\r', '\n'], " "));
            let line = format!("{} panic on thread '{}': {what}\n", crate::logfile::stamp(), thread_name(unsafe { GetCurrentThread() }, unsafe { GetCurrentThreadId() }));
            let before = PANIC_BYTES.fetch_add(line.len() as u64, Ordering::SeqCst);
            if before >= PANIC_BYTES_MAX {
                return;
            }
            if let Ok(mut f) = f.lock() {
                let _ = f.write_all(line.as_bytes());
                if before + line.len() as u64 >= PANIC_BYTES_MAX {
                    let _ = writeln!(f, "{} panic lines: limit reached, the rest are not written", crate::logfile::stamp());
                }
                let _ = f.flush();
            }
        }));
    }

    /// Deletes the oldest dumps so that, with one more, `KEEP` remain.
    fn rotate(dir: &Path) {
        let Ok(rd) = std::fs::read_dir(dir) else { return };
        let mut dumps: Vec<PathBuf> = rd.filter_map(|e| e.ok().map(|e| e.path())).filter(|p| p.extension().is_some_and(|x| x == "dmp")).collect();
        dumps.sort_by_key(|p| std::fs::metadata(p).and_then(|m| m.modified()).ok());
        let extra = dumps.len().saturating_sub(super::KEEP - 1);
        for p in dumps.into_iter().take(extra) {
            let _ = std::fs::remove_file(p);
        }
    }

    fn wide(s: &[u16]) -> String {
        String::from_utf16_lossy(s)
    }

    /// "name, id N" of the thread `handle` (with id `id`).
    fn thread_name(handle: isize, id: u32) -> String {
        let mut p: *mut u16 = std::ptr::null_mut();
        let hr = if handle == 0 { -1 } else { unsafe { GetThreadDescription(handle, &mut p) } };
        let mut name = String::new();
        if hr >= 0 && !p.is_null() {
            let mut n = 0;
            while unsafe { *p.add(n) } != 0 && n < 256 {
                n += 1;
            }
            name = wide(unsafe { std::slice::from_raw_parts(p, n) });
            unsafe { LocalFree(p.cast()) };
        }
        if name.is_empty() {
            name = "unnamed".into();
        }
        format!("{name}, id {id}")
    }

    /// "module.dll+0x1234" for a code address.
    fn place(addr: *const c_void) -> String {
        let mut m: isize = 0;
        // FROM_ADDRESS | UNCHANGED_REFCOUNT
        if unsafe { GetModuleHandleExW(0x4 | 0x2, addr, &mut m) } == 0 || m == 0 {
            return format!("{addr:p} (no module)");
        }
        let mut buf = [0u16; 520];
        let n = unsafe { GetModuleFileNameW(m, buf.as_mut_ptr(), buf.len() as u32) } as usize;
        let path = wide(&buf[..n.min(buf.len())]);
        let file = path.rsplit('\\').next().unwrap_or(&path).to_string();
        format!("{file}+0x{:x}", addr as usize - m as usize)
    }

    fn say(w: &Where, what: &str) {
        let line = format!("{} crash: {what}\n", crate::logfile::stamp());
        match &w.log {
            Some(f) => {
                // try_lock: the crash may have come while the panic hook held it.
                if let Ok(mut f) = f.try_lock() {
                    let _ = f.write_all(line.as_bytes());
                    let _ = f.flush();
                }
            }
            None => {
                let _ = std::io::stderr().write_all(line.as_bytes());
            }
        }
    }

    /// The writing thread: the line and the dump for `CRASHED_*`.
    unsafe extern "system" fn write_record(_: *mut c_void) -> u32 {
        let Some(w) = WHERE.get() else { return 0 };
        let tid = CRASHED_THREAD.load(Ordering::SeqCst);
        let p = CRASHED_POINTERS.load(Ordering::SeqCst) as *mut ExceptionPointers;
        let h = OpenThread(THREAD_QUERY_LIMITED_INFORMATION, 0, tid);
        let name = thread_name(h, tid);
        if h != 0 {
            CloseHandle(h);
        }
        if p.is_null() || (*p).record.is_null() {
            say(w, &format!("abort() on thread '{name}'; writing a dump"));
        } else {
            let r = &*(*p).record;
            let detail = match (r.code, r.params) {
                (0xC000_0005, n) if n >= 2 => {
                    let op = match r.info[0] {
                        0 => "reading",
                        1 => "writing",
                        8 => "executing",
                        _ => "touching",
                    };
                    format!(" ({op} 0x{:x})", r.info[1])
                }
                (0xC000_00FD, _) => " (stack overflow)".into(),
                _ => String::new(),
            };
            say(w, &format!("exception 0x{:08X}{detail} at {} on thread '{name}'; writing a dump", r.code, place(r.address)));
        }
        let d = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
        let path = w.dumps.join(format!("{}-{}-{}.dmp", w.who, d.as_secs(), GetCurrentProcessId()));
        let inside = std::env::var_os("STREAMER_DEBUG_DUMP_INSIDE").is_some();
        let done = if inside { write_dump(GetCurrentProcess(), GetCurrentProcessId(), tid, p as usize, false, &path) } else { dump_from_outside(GetCurrentProcessId(), tid, p as usize, &path) };
        match done {
            Ok(()) => say(w, &format!("dump {}", path.display())),
            Err(e) => {
                let _ = std::fs::remove_file(&path);
                say(w, &format!("dump not written ({e})"));
            }
        }
        0
    }

    /// The program that writes the dump (`write_if_asked`): this one.
    #[cfg(not(test))]
    fn writer(what: &str) -> std::io::Result<std::process::Command> {
        let mut c = std::process::Command::new(std::env::current_exe()?);
        c.arg(format!("{SWITCH}{what}"));
        Ok(c)
    }

    /// Has a process of its own write the dump of `pid` to `path`, and waits for it; `tid` and
    /// `pointers`: its exception's (0: none).
    pub fn dump_from_outside(pid: u32, tid: u32, pointers: usize, path: &Path) -> Result<(), String> {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let what = format!("{pid},{tid},{pointers},{}", path.display());
        // Nothing of ours goes to it: a video process's output is its link to the app.
        let mut child = writer(&what)
            .and_then(|mut c| c.stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null()).creation_flags(CREATE_NO_WINDOW).spawn())
            .map_err(|e| format!("its writer did not start: {e}"))?;
        unsafe { WaitForSingleObject(child.as_raw_handle() as isize, WRITE_WAIT_MS - 1000) };
        match child.try_wait() {
            Ok(Some(s)) if s.success() => Ok(()),
            Ok(Some(s)) => Err(format!("its writer ended with {s}")),
            _ => {
                let _ = child.kill();
                Err("its writer took too long".into())
            }
        }
    }

    /// The writing process: the dump of the process, thread and exception in `what`; its exit code.
    pub fn write_for(what: &str) -> i32 {
        let mut p = what.splitn(4, ',');
        let mut number = || p.next().and_then(|v| v.parse::<usize>().ok());
        let (Some(pid), Some(thread), Some(pointers)) = (number(), number(), number()) else { return 2 };
        let Some(path) = p.next() else { return 2 };
        // PROCESS_QUERY_INFORMATION | VM_READ | DUP_HANDLE | SUSPEND_RESUME | TERMINATE
        let process = unsafe { OpenProcess(0x0400 | 0x0010 | 0x0040 | 0x0800 | 0x0001, 0, pid as u32) };
        if process == 0 {
            return 3;
        }
        std::thread::spawn(move || {
            std::thread::sleep(WRITER_LIMIT);
            unsafe { TerminateProcess(process, 0xC000_0005) };
            std::process::exit(4);
        });
        match write_dump(process, pid as u32, thread as u32, pointers, true, Path::new(path)) {
            Ok(()) => 0,
            Err(_) => 5,
        }
    }

    /// The dump of `process` to `path`; `pointers`: its exception's (0: none), an address in the
    /// crashed process (`outside`: not the one running this).
    fn write_dump(process: isize, pid: u32, thread: u32, pointers: usize, outside: bool, path: &Path) -> Result<(), String> {
        let file = std::fs::File::create(path).map_err(|e| format!("no file: {e}"))?;
        let info = (pointers != 0).then(|| DumpException { thread, pointers: pointers as *mut ExceptionPointers, client: outside as i32 });
        let info_ptr = info.as_ref().map_or(std::ptr::null(), |i| i as *const DumpException);
        // MiniDumpWithIndirectlyReferencedMemory | WithUnloadedModules | WithThreadInfo
        let kind = 0x40 | 0x20 | 0x1000;
        let ok = unsafe { MiniDumpWriteDump(process, pid, file.as_raw_handle() as isize, kind, info_ptr, std::ptr::null(), std::ptr::null()) };
        (ok != 0).then_some(()).ok_or_else(|| "MiniDumpWriteDump failed".into())
    }

    /// Tests only: a thread that holds the loader lock nearly all the time from now on, letting
    /// go of it for moments, as one that loads many DLLs does.
    pub fn load_all_the_time() {
        type Lock = unsafe extern "system" fn(u32, *mut u32, *mut usize) -> i32;
        type Unlock = unsafe extern "system" fn(u32, usize) -> i32;
        let ntdll = unsafe { GetModuleHandleA(c"ntdll.dll".as_ptr().cast()) };
        let (lock, unlock) = unsafe { (GetProcAddress(ntdll, c"LdrLockLoaderLock".as_ptr().cast()), GetProcAddress(ntdll, c"LdrUnlockLoaderLock".as_ptr().cast())) };
        assert!(!lock.is_null() && !unlock.is_null(), "no loader lock to hold");
        let (lock, unlock): (Lock, Unlock) = unsafe { (std::mem::transmute(lock), std::mem::transmute(unlock)) };
        std::thread::spawn(move || loop {
            let mut cookie = 0;
            unsafe { lock(0, std::ptr::null_mut(), &mut cookie) };
            std::thread::sleep(Duration::from_millis(100));
            unsafe { unlock(0, cookie) };
            std::thread::sleep(Duration::from_millis(1));
        });
        std::thread::sleep(Duration::from_millis(300));
    }

    /// Records this crash (`p`: its exception; null: an abort) on a thread of its own and
    /// waits for it; a thread that crashes while another records waits for that one.
    fn record(p: *mut ExceptionPointers) {
        if WHERE.get().is_none() {
            return;
        }
        if CLAIMED.swap(true, Ordering::SeqCst) {
            let until = Instant::now() + Duration::from_millis(WRITE_WAIT_MS as u64 + 2000);
            while !DONE.load(Ordering::SeqCst) && Instant::now() < until {
                std::thread::sleep(Duration::from_millis(20));
            }
            return;
        }
        CRASHED_THREAD.store(unsafe { GetCurrentThreadId() }, Ordering::SeqCst);
        CRASHED_POINTERS.store(p as usize, Ordering::SeqCst);
        let h = unsafe { CreateThread(std::ptr::null(), 1 << 20, write_record, std::ptr::null_mut(), 0, std::ptr::null_mut()) };
        if h != 0 {
            unsafe {
                WaitForSingleObject(h, WRITE_WAIT_MS);
                CloseHandle(h);
            }
        }
        DONE.store(true, Ordering::SeqCst);
    }

    unsafe extern "system" fn filter(p: *mut ExceptionPointers) -> i32 {
        record(p);
        let before = BEFORE.load(Ordering::SeqCst);
        if before != 0 {
            let f: Filter = std::mem::transmute(before);
            return f(p);
        }
        0 // EXCEPTION_CONTINUE_SEARCH: the process ends as it would have
    }

    extern "C" fn on_abort(_sig: i32) {
        record(std::ptr::null_mut());
    }

    /// The tests' program is not ours: it is asked for `tests::writes_a_dump`, which finds the
    /// rest in a filter that fits no test.
    #[cfg(test)]
    fn writer(what: &str) -> std::io::Result<std::process::Command> {
        let mut c = std::process::Command::new(std::env::current_exe()?);
        c.args(["--ignored", "--exact", "crash::imp::tests::writes_a_dump", "--", &format!("{SWITCH}{what}")]);
        Ok(c)
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        #[ignore = "the process that writes a dump, for the tests below"]
        fn writes_a_dump() {
            crate::crash::write_if_asked();
        }

        #[test]
        #[ignore = "the process that crashes, for the tests below"]
        fn crashes() {
            // Set by the tests below only: `--include-ignored` runs this one too.
            if std::env::var_os("STREAMER_DEBUG_CRASH_AFTER").is_some() {
                crate::crash::install(None, "test");
                std::thread::sleep(Duration::from_secs(60));
            }
        }

        /// A process that crashes as `how` says: whether it ended by itself in time, and how big
        /// its dump is.
        fn crash(how: &str) -> (bool, Option<u64>) {
            let dir = std::env::temp_dir().join(format!("backseat-crash-{}-{how}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            let mut p = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--ignored", "--exact", "crash::imp::tests::crashes"])
                .env("STREAMER_DEBUG_CRASH_AFTER", format!("{how}:0"))
                .env("STREAMER_CRASH_DIR", &dir)
                .stdout(std::process::Stdio::null())
                .spawn()
                .unwrap();
            let t = Instant::now();
            let ended = loop {
                if p.try_wait().unwrap().is_some() {
                    break true;
                }
                if t.elapsed() > Duration::from_secs(45) {
                    let _ = p.kill();
                    let _ = p.wait();
                    break false;
                }
                std::thread::sleep(Duration::from_millis(50));
            };
            let size = std::fs::read_dir(&dir).ok().and_then(|d| d.flatten().find(|f| f.path().extension().is_some_and(|x| x == "dmp"))).and_then(|f| f.metadata().ok()).map(|m| m.len());
            let _ = std::fs::remove_dir_all(&dir);
            (ended, size)
        }

        /// The process ends and leaves a whole dump, also when another thread is just loading a
        /// DLL: written from inside, the dump waited for that thread, which it had stopped.
        #[test]
        fn a_crash_leaves_a_dump_and_ends() {
            for how in ["fault", "abort", "overflow", "loader"] {
                let (ended, size) = crash(how);
                assert!(ended, "{how}: did not end (dump {size:?})");
                assert!(size.is_some_and(|s| s > 10_000), "{how}: dump {size:?}");
            }
        }

        /// A process that only hangs leaves one too, and lives on.
        #[test]
        fn a_running_process_can_be_dumped() {
            let path = std::env::temp_dir().join(format!("backseat-running-{}.dmp", std::process::id()));
            let mut p = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--ignored", "--exact", "crash::imp::tests::crashes"])
                .env("STREAMER_DEBUG_CRASH_AFTER", "fault:600")
                .stdout(std::process::Stdio::null())
                .spawn()
                .unwrap();
            let done = crate::crash::dump_running(p.id(), &path);
            let size = std::fs::metadata(&path).map(|m| m.len());
            let lives = p.try_wait().unwrap().is_none();
            let _ = p.kill();
            let _ = p.wait();
            let _ = std::fs::remove_file(&path);
            assert!(done.is_ok() && lives && size.as_ref().is_ok_and(|s| *s > 10_000), "{done:?}, lives {lives}, dump {size:?}");
        }
    }
}

#[cfg(not(windows))]
mod imp {
    pub fn load_all_the_time() {}
    pub fn install(_log: Option<&std::path::Path>, _who: &'static str) {}
    pub fn c_abort() -> ! {
        std::process::abort()
    }
}
