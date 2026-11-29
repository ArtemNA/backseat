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
//! held could stall it, and the process must still end). Not recorded: Rust's own aborts
//! (`std::process::abort`, out of memory, a panic while panicking, a panic out of a callback
//! that cannot unwind) go through `__fastfail`, which passes no filter (a panic still leaves
//! its line first); nor do the C runtime's own fast fails (`/GS`, CFG, heap corruption).
//! Reading a dump needs the PDB of that exact build.

use std::path::{Path, PathBuf};

/// Dumps kept, the newest.
pub const KEEP: usize = 3;

pub fn dir() -> PathBuf {
    if let Some(d) = std::env::var_os("STREAMER_CRASH_DIR") {
        return PathBuf::from(d);
    }
    std::env::var_os("LOCALAPPDATA").map(PathBuf::from).unwrap_or_else(std::env::temp_dir).join("Backseat").join("crashes")
}

/// Starts the records: `log` the log file (None: stderr), `who` names the dumps.
/// STREAMER_DEBUG_NO_CRASH_RECORD (the spoiled variant): none. STREAMER_DEBUG_CRASH_AFTER=SECS
/// (tests): a thread named "crash-test" faults after SECS seconds; =abort:SECS calls the C
/// abort(); =panic:SECS panics (and the process ends, as for a panic on the main thread);
/// =overflow:SECS overflows its stack; =two:SECS: two threads fault at once.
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
                _ => fault(),
            }
        });
    }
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
    const WRITE_WAIT_MS: u32 = 10_000;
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
        let dumps = super::dir();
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
        let Ok(file) = std::fs::File::create(&path) else {
            say(w, "dump not written (no file)");
            return 0;
        };
        let info = (!p.is_null()).then(|| DumpException { thread: tid, pointers: p, client: 0 });
        let info_ptr = info.as_ref().map_or(std::ptr::null(), |i| i as *const DumpException);
        // MiniDumpWithIndirectlyReferencedMemory | WithUnloadedModules | WithThreadInfo
        let kind = 0x40 | 0x20 | 0x1000;
        let ok = MiniDumpWriteDump(GetCurrentProcess(), GetCurrentProcessId(), file.as_raw_handle() as isize, kind, info_ptr, std::ptr::null(), std::ptr::null());
        drop(file);
        if ok == 0 {
            let _ = std::fs::remove_file(&path);
            say(w, "dump not written");
        } else {
            say(w, &format!("dump {}", path.display()));
        }
        0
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
}

#[cfg(not(windows))]
mod imp {
    pub fn install(_log: Option<&std::path::Path>, _who: &'static str) {}
    pub fn c_abort() -> ! {
        std::process::abort()
    }
}
