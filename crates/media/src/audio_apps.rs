//! The programs that have sound sessions on any output device, for capturing "all sound" one
//! program at a time. Windows can capture one program's sound (with its child processes), or
//! everything but one program; a sound router (SteelSeries Sonar, Voicemeeter) plays other
//! programs' sound, ours included, as its own, so "everything but Backseat" still took in our
//! voice chat through it.

/// A program with a sound session.
#[derive(Clone, Debug, PartialEq)]
pub struct AudioApp {
    pub pid: u32,
    /// Executable file name ("game.exe"); empty when it cannot be read.
    pub exe: String,
    /// Some session of it is playing now.
    pub active: bool,
    /// Loudest of its sessions' meters right now, 0..1 (what it plays, as Windows sees it).
    pub peak: f32,
}

/// Whether `pid` is `root` or one of its descendants, by `parents`.
pub fn under(parents: &std::collections::HashMap<u32, u32>, pid: u32, root: u32) -> bool {
    let mut p = pid;
    for _ in 0..64 {
        if p == root {
            return true;
        }
        match parents.get(&p) {
            Some(&q) if q != p && q != 0 => p = q,
            _ => return false,
        }
    }
    false
}

/// The loudest meter among `root`'s sessions and those of its descendants: what a capture
/// of its process tree should hear.
pub fn tree_peak(all: &[AudioApp], parents: &std::collections::HashMap<u32, u32>, root: u32) -> f32 {
    all.iter().filter(|a| under(parents, a.pid, root)).map(|a| a.peak).fold(0.0, f32::max)
}

/// Programs that play other programs' sound as their own (virtual devices, mixers). Their
/// sound is the others' over again, Backseat's included: never captured.
const ROUTERS: [&str; 11] = [
    "steelseriessonar",
    "steelseriesgg",
    "steelseriesengine",
    "voicemeeter",
    "vbvmaux",
    "nahimic",
    "sonicstudio",
    "fxsound",
    "equalizerapo",
    "goxlr",
    "wavelink",
];

/// Whether a program is a sound router (by its executable's name).
pub fn is_router(exe: &str) -> bool {
    let e = exe.to_ascii_lowercase();
    ROUTERS.iter().any(|r| e.starts_with(r))
}

#[cfg(windows)]
pub fn exe_name(pid: u32) -> String {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Threading::{OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION};
    unsafe {
        let Ok(p) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else { return String::new() };
        let mut path = [0u16; 520];
        let mut len = path.len() as u32;
        let mut exe = String::new();
        if QueryFullProcessImageNameW(p, PROCESS_NAME_WIN32, windows::core::PWSTR(path.as_mut_ptr()), &mut len).is_ok() {
            let full = String::from_utf16_lossy(&path[..len as usize]);
            exe = full.rsplit(['\\', '/']).next().unwrap_or("").to_string();
        }
        let _ = CloseHandle(p);
        exe
    }
}

/// Parent of each running process.
#[cfg(windows)]
pub fn parents() -> std::collections::HashMap<u32, u32> {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Diagnostics::ToolHelp::{CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS};
    let mut out = std::collections::HashMap::new();
    unsafe {
        let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else { return out };
        let mut e = PROCESSENTRY32W { dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
        if Process32FirstW(snap, &mut e).is_ok() {
            loop {
                out.insert(e.th32ProcessID, e.th32ParentProcessID);
                if Process32NextW(snap, &mut e).is_err() {
                    break;
                }
            }
        }
        let _ = CloseHandle(snap);
    }
    out
}

/// Every program with a sound session on an active output device (not the system sounds).
#[cfg(windows)]
pub fn audio_apps() -> Vec<AudioApp> {
    use windows::core::Interface;
    use windows::Win32::Media::Audio::*;
    use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CLSCTX_ALL, COINIT_MULTITHREADED};
    let mut out: Vec<AudioApp> = Vec::new();
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let Ok(e) = CoCreateInstance::<_, IMMDeviceEnumerator>(&MMDeviceEnumerator, None, CLSCTX_ALL) else { return out };
        let Ok(devices) = e.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE) else { return out };
        let n = devices.GetCount().unwrap_or(0);
        for i in 0..n {
            let Ok(dev) = devices.Item(i) else { continue };
            let Ok(mgr) = dev.Activate::<IAudioSessionManager2>(CLSCTX_ALL, None) else { continue };
            let Ok(sessions) = mgr.GetSessionEnumerator() else { continue };
            for j in 0..sessions.GetCount().unwrap_or(0) {
                let Ok(ctl) = sessions.GetSession(j) else { continue };
                let Ok(ctl2) = ctl.cast::<IAudioSessionControl2>() else { continue };
                if ctl2.IsSystemSoundsSession() == windows::Win32::Foundation::S_OK {
                    continue;
                }
                let Ok(pid) = ctl2.GetProcessId() else { continue };
                if pid == 0 {
                    continue;
                }
                let active = ctl.GetState().is_ok_and(|s| s == AudioSessionStateActive);
                let mut peak = ctl.cast::<windows::Win32::Media::Audio::Endpoints::IAudioMeterInformation>().ok().and_then(|m| m.GetPeakValue().ok()).unwrap_or(0.0);
                // Muted (or at zero) in the Windows volume mixer: nothing to hear. A lower
                // volume is left as it is: the meter may already show it.
                if let Ok(v) = ctl.cast::<ISimpleAudioVolume>() {
                    if v.GetMute().is_ok_and(|m| m.as_bool()) || v.GetMasterVolume().is_ok_and(|l| l < 0.01) {
                        peak = 0.0;
                    }
                }
                match out.iter_mut().find(|a| a.pid == pid) {
                    Some(a) => {
                        a.active |= active;
                        a.peak = a.peak.max(peak);
                    }
                    None => out.push(AudioApp { pid, exe: exe_name(pid), active, peak }),
                }
            }
        }
    }
    out
}

/// Every program's sound sessions on the active output devices, for the log, one entry per
/// program: whether a capture of `captured` (process roots) takes it in, how many sessions it
/// has, the devices where one is active (by number, `*` the default device), its loudest meter
/// now, and any mute or lowered volume in the Windows mixer. Device names are left out (they
/// can carry a person's name); idle system sounds too.
#[cfg(windows)]
pub fn sessions_report(captured: &[u32]) -> String {
    use windows::core::Interface;
    use windows::Win32::Media::Audio::*;
    use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CLSCTX_ALL, COINIT_MULTITHREADED};
    struct Row {
        name: String,
        taken: &'static str,
        sessions: u32,
        active: Vec<String>,
        peak: f32,
        muted: bool,
        vol: f32,
    }
    let parents = parents();
    let mut rows: Vec<Row> = Vec::new();
    let mut default_no = None;
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let Ok(e) = CoCreateInstance::<_, IMMDeviceEnumerator>(&MMDeviceEnumerator, None, CLSCTX_ALL) else { return "no device enumerator".into() };
        let default = e.GetDefaultAudioEndpoint(eRender, eConsole).ok().and_then(|d| d.GetId().ok()).and_then(|p| p.to_string().ok());
        let Ok(devices) = e.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE) else { return "no devices".into() };
        for i in 0..devices.GetCount().unwrap_or(0) {
            let Ok(dev) = devices.Item(i) else { continue };
            let is_default = default.is_some() && dev.GetId().ok().and_then(|p| p.to_string().ok()) == default;
            if is_default {
                default_no = Some(i);
            }
            let Ok(mgr) = dev.Activate::<IAudioSessionManager2>(CLSCTX_ALL, None) else { continue };
            let Ok(sessions) = mgr.GetSessionEnumerator() else { continue };
            for j in 0..sessions.GetCount().unwrap_or(0) {
                let Ok(ctl) = sessions.GetSession(j) else { continue };
                let Ok(ctl2) = ctl.cast::<IAudioSessionControl2>() else { continue };
                let system = ctl2.IsSystemSoundsSession() == windows::Win32::Foundation::S_OK;
                let pid = ctl2.GetProcessId().unwrap_or(0);
                let active = ctl.GetState().is_ok_and(|s| s == AudioSessionStateActive);
                if system && !active {
                    continue;
                }
                let peak = ctl.cast::<windows::Win32::Media::Audio::Endpoints::IAudioMeterInformation>().ok().and_then(|m| m.GetPeakValue().ok()).unwrap_or(0.0);
                let (muted, vol) = match ctl.cast::<ISimpleAudioVolume>() {
                    Ok(v) => (v.GetMute().is_ok_and(|m| m.as_bool()), v.GetMasterVolume().unwrap_or(1.0)),
                    Err(_) => (false, 1.0),
                };
                let name = if system {
                    "system sounds".to_string()
                } else {
                    let exe = exe_name(pid);
                    if exe.is_empty() { format!("pid {pid}") } else { exe }
                };
                let taken = if system || pid == 0 { "" } else if captured.iter().any(|r| under(&parents, pid, *r)) { " captured" } else { " NOT captured" };
                let k = match rows.iter().position(|r| r.name == name && r.taken == taken) {
                    Some(k) => k,
                    None => {
                        rows.push(Row { name, taken, sessions: 0, active: Vec::new(), peak: 0.0, muted: false, vol: 1.0 });
                        rows.len() - 1
                    }
                };
                let r = &mut rows[k];
                r.sessions += 1;
                if active {
                    r.active.push(format!("dev{i}{}", if is_default { "*" } else { "" }));
                }
                r.peak = r.peak.max(peak);
                r.muted |= muted;
                r.vol = r.vol.min(vol);
            }
        }
    }
    let mut out = match default_no {
        Some(d) => format!("default dev{d}"),
        None => "no default device".to_string(),
    };
    for r in rows {
        out.push_str(&format!(
            "; {}{}: {} session{}, {}, meter {:.0} dB{}{}",
            r.name,
            r.taken,
            r.sessions,
            if r.sessions == 1 { "" } else { "s" },
            if r.active.is_empty() { "none active".to_string() } else { format!("active on {}", r.active.join(" ")) },
            20.0 * (r.peak as f64).max(1e-9).log10(),
            if r.muted { ", muted" } else { "" },
            if r.vol < 0.995 { format!(", volume {:.0}%", r.vol * 100.0) } else { String::new() },
        ));
    }
    out
}

/// What "all sound" captures, one program each: every program with sound but Backseat (and
/// its children), the routers, and programs whose parent is already in the list (a program's
/// capture takes in its children). STREAMER_DEBUG_CAPTURE_ROUTERS keeps the routers (the
/// spoiled variant).
#[cfg(windows)]
pub fn to_capture(apps: &[AudioApp]) -> Vec<AudioApp> {
    let me = std::process::id();
    let parents = parents();
    let under = |pid: u32, root: u32| under(&parents, pid, root);
    let routers = std::env::var_os("STREAMER_DEBUG_CAPTURE_ROUTERS").is_none();
    // Another copy of this app (by its file name) is Backseat too.
    let own = std::env::current_exe().ok().and_then(|p| p.file_name().map(|n| n.to_string_lossy().to_ascii_lowercase())).unwrap_or_default();
    let ours = |a: &AudioApp| under(a.pid, me) || (!own.is_empty() && a.exe.eq_ignore_ascii_case(&own)) || a.exe.eq_ignore_ascii_case("backseat.exe")
        // Windows' own sound engine: never a program to take sound from.
        || a.exe.eq_ignore_ascii_case("audiodg.exe");
    let keep: Vec<AudioApp> = apps.iter().filter(|a| !ours(a) && !(routers && is_router(&a.exe))).cloned().collect();
    keep.iter().filter(|a| !keep.iter().any(|b| b.pid != a.pid && under(a.pid, b.pid))).cloned().collect()
}

#[cfg(test)]
mod tests {
    #[test]
    fn routers_by_name() {
        assert!(super::is_router("SteelSeriesSonar.exe"));
        assert!(super::is_router("voicemeeter8x64.exe"));
        assert!(!super::is_router("game.exe"));
        assert!(!super::is_router("chrome.exe"));
    }
}
