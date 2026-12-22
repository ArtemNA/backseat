//! Updates from the project's GitHub releases: the latest release names a version, an
//! installer `backseat-setup-X.Y.Z.exe` and `SHA256SUMS.txt`. With betas on, the newest of
//! the recent releases counts, pre-releases ("0.2.27-beta.1") included. Installing downloads the
//! installer, checks its SHA-256 against the sums, runs it silently and starts the app
//! again when it is done; the running app quits right away so its files can be replaced.
//!
//! When GitHub does not answer, or its files do not come, the same files are taken from the
//! mirror on SourceForge (tools/publish-mirror.sh). A stable release's sums must be signed
//! with the release key wherever they come from, so a mirror cannot change the installer;
//! betas come from GitHub only, unsigned (they are built by hand).

use serde::Serialize;
use sha2::{Digest, Sha256};
use std::io::Read;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

const LATEST: &str = "https://api.github.com/repos/ArtemNA/backseat/releases/latest";
/// The recent releases, pre-releases included (for betas).
const RECENT: &str = "https://api.github.com/repos/ArtemNA/backseat/releases?per_page=30";
/// The releases as a feed: not the API, so not under its limit of 60 requests an hour for
/// everyone behind one address (a friend's check got 403 there, 2026-12-11).
const ATOM: &str = "https://github.com/ArtemNA/backseat/releases.atom";
/// Where a release's files are: DOWNLOAD/<tag>/<file>.
const DOWNLOAD: &str = "https://github.com/ArtemNA/backseat/releases/download";
/// Every release with its notes ("what's new"), for the settings' link.
pub const RELEASES_PAGE: &str = "https://github.com/ArtemNA/backseat/releases";
/// The mirror: MIRROR/latest.json names the version, its files are at MIRROR/v<version>/<file>.
const MIRROR: &str = "https://downloads.sourceforge.net/project/backseat";
/// A release's files on the mirror, for people.
const MIRROR_PAGE: &str = "https://sourceforge.net/projects/backseat/files";
/// The public half of the key stable releases are signed with (tools/update-key.ps1 makes it;
/// the release workflow signs and checks against this very file).
#[cfg_attr(test, allow(dead_code))]
const PUBLIC_KEY: &str = include_str!("../update-key.pub");
/// A small file (a version, the sums) that has not come by then is asked elsewhere.
const ANSWER: Duration = Duration::from_secs(if cfg!(test) { 1 } else { 10 });
/// A download is looked at this often. One that brought less than FAIR (25 KB/s) goes on from
/// the next place; when every place is that slow, one that brings at least LEAST is waited
/// for (more than the 16-20 KB after which some networks cut a blocked download).
const WINDOW: Duration = Duration::from_secs(if cfg!(test) { 1 } else { 10 });
const FAIR: u64 = 256 * 1024;
const LEAST: u64 = 32 * 1024;
const AGENT: &str = concat!("Backseat/", env!("CARGO_PKG_VERSION"));

#[derive(Clone, Debug, Default, Serialize)]
pub struct Release {
    pub current: String,
    pub latest: String,
    pub newer: bool,
    pub notes: String,
    pub page: String,
    #[serde(skip)]
    installer: Option<(String, String)>,
    #[serde(skip)]
    sums: Option<String>,
}

/// Where to ask. STREAMER_UPDATE_*_URL point elsewhere (tests).
struct Places {
    latest: String,
    recent: String,
    atom: String,
    download: String,
    mirror: String,
    /// STREAMER_DEBUG_UPDATE_NO_FEED: the API only (a spoiled variant).
    no_feed: bool,
    /// STREAMER_DEBUG_UPDATE_NO_MIRROR: GitHub only, as before (a spoiled variant).
    no_mirror: bool,
}

impl Places {
    fn new() -> Self {
        let url = |name: &str, real: &str| std::env::var(name).unwrap_or_else(|_| real.to_string());
        let on = |name: &str| std::env::var_os(name).is_some();
        Self {
            latest: url("STREAMER_UPDATE_URL", LATEST),
            recent: url("STREAMER_UPDATE_LIST_URL", RECENT),
            atom: url("STREAMER_UPDATE_ATOM_URL", ATOM),
            download: url("STREAMER_UPDATE_DOWNLOAD_URL", DOWNLOAD),
            mirror: url("STREAMER_UPDATE_MIRROR_URL", MIRROR),
            no_feed: on("STREAMER_DEBUG_UPDATE_NO_FEED"),
            no_mirror: on("STREAMER_DEBUG_UPDATE_NO_MIRROR"),
        }
    }
}

impl Release {
    /// Tests only: a newer release with nothing to download.
    pub fn for_test(latest: &str) -> Self {
        Self { latest: latest.into(), newer: true, ..Default::default() }
    }
}

/// A version for ordering, as semantic versions order: "v0.1.10" -> [0, 1, 10], no
/// pre-release; "0.2.27-beta.1" -> [0, 2, 27] and ["beta", 1]. A release comes after its
/// pre-releases (0.2.27 is newer than 0.2.27-beta.3).
#[derive(PartialEq, Eq, PartialOrd, Ord, Debug)]
struct Version {
    core: Vec<u64>,
    /// None (a release) orders after Some (a pre-release).
    pre: PreRelease,
}

#[derive(PartialEq, Eq, Debug)]
struct PreRelease(Option<Vec<Ident>>);

impl PartialOrd for PreRelease {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for PreRelease {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        use std::cmp::Ordering::*;
        match (&self.0, &other.0) {
            (None, None) => Equal,
            (None, Some(_)) => Greater,
            (Some(_), None) => Less,
            (Some(a), Some(b)) => a.cmp(b),
        }
    }
}

/// A pre-release part: numbers order before words, numbers by value, words by text.
#[derive(PartialEq, Eq, PartialOrd, Ord, Debug)]
enum Ident {
    Num(u64),
    Word(String),
}

fn version(v: &str) -> Version {
    let v = v.trim().trim_start_matches(['v', 'V']);
    let v = v.split('+').next().unwrap_or(v);
    let (core, pre) = match v.split_once('-') {
        Some((c, p)) => (c, Some(p)),
        None => (v, None),
    };
    let mut core: Vec<u64> = core.split('.').map(|p| p.chars().take_while(|c| c.is_ascii_digit()).collect::<String>().parse().unwrap_or(0)).collect();
    // "0.2" and "0.2.0" are the same version.
    while core.len() < 3 {
        core.push(0);
    }
    let pre = pre.map(|p| p.split('.').map(|i| i.parse().map(Ident::Num).unwrap_or_else(|_| Ident::Word(i.to_string()))).collect());
    Version { core, pre: PreRelease(pre) }
}

pub fn is_newer(latest: &str, current: &str) -> bool {
    version(latest) > version(current)
}

/// A pre-release version ("0.2.27-beta.1").
pub fn is_beta(v: &str) -> bool {
    version(v).pre.0.is_some()
}

/// For small files: the whole answer within ANSWER.
fn agent() -> ureq::Agent {
    ureq::Agent::config_builder().timeout_global(Some(ANSWER)).build().into()
}

fn get_bytes(url: &str) -> Result<Vec<u8>, String> {
    let mut r = agent().get(url).header("User-Agent", AGENT).header("Accept", "application/vnd.github+json, */*").call().map_err(|e| format!("{url}: {e}"))?;
    r.body_mut().read_to_vec().map_err(|e| format!("{url}: {e}"))
}

fn get_text(url: &str) -> Result<String, String> {
    String::from_utf8(get_bytes(url)?).map_err(|_| format!("{url}: not text"))
}

/// The latest release; with `betas`, the newest of the recent releases with an installer,
/// pre-releases included. From GitHub's API; when that fails (403: its hourly limit for an
/// address, which many people may share), from the releases feed (`check_feed`); when GitHub
/// does not answer at all, from the mirror (`check_mirror`). The first proper answer counts.
pub fn check(betas: bool) -> Result<Release, String> {
    check_at(&Places::new(), betas)
}

fn check_at(p: &Places, betas: bool) -> Result<Release, String> {
    let mut e = match check_api(p, betas) {
        Ok(r) => return Ok(r),
        Err(e) => e,
    };
    if !p.no_feed {
        eprintln!("update: GitHub's API failed ({e}); the releases feed instead");
        match check_feed(p, betas) {
            Ok(r) => return Ok(r),
            Err(f) => e = format!("{e}; the releases feed: {f}"),
        }
    }
    if !p.no_mirror {
        eprintln!("update: GitHub failed ({e}); the mirror instead");
        match check_mirror(p) {
            Ok(r) => return Ok(r),
            Err(f) => e = format!("{e}; the mirror: {f}"),
        }
    }
    Err(e)
}

/// The latest stable release as the mirror names it.
fn check_mirror(p: &Places) -> Result<Release, String> {
    let json: serde_json::Value = serde_json::from_str(&get_text(&format!("{}/latest.json", p.mirror))?).map_err(|e| e.to_string())?;
    let latest = json["version"].as_str().ok_or("no version in latest.json")?.to_string();
    // It becomes a part of addresses and of a file name: digits and dots only (no betas there).
    if latest.is_empty() || !latest.chars().all(|c| c.is_ascii_digit() || c == '.') {
        return Err(format!("not a stable version: {latest:?}"));
    }
    let current = env!("CARGO_PKG_VERSION").to_string();
    let name = format!("backseat-setup-{latest}.exe");
    Ok(Release {
        newer: is_newer(&latest, &current),
        current,
        notes: json["notes"].as_str().unwrap_or("").chars().take(4000).collect(),
        page: format!("{MIRROR_PAGE}/v{latest}/"),
        installer: Some((name.clone(), format!("{}/v{latest}/{name}", p.mirror))),
        sums: Some(format!("{}/v{latest}/SHA256SUMS.txt", p.mirror)),
        latest,
    })
}

/// The newest release in the releases feed (betas only with `betas`: a tag with a pre-release
/// part, as ours are) whose installer is there. The feed names no files: they are where every
/// release has them (`DOWNLOAD`).
fn check_feed(p: &Places, betas: bool) -> Result<Release, String> {
    let base = &p.download;
    let mut entries: Vec<FeedEntry> = feed_entries(&get_text(&p.atom)?).into_iter().filter(|e| betas || !is_beta(&e.tag)).collect();
    entries.sort_by(|a, b| version(&b.tag).cmp(&version(&a.tag)));
    let current = env!("CARGO_PKG_VERSION").to_string();
    // A release may have no installer (yet): the next one down, a few at most.
    for e in entries.into_iter().take(3) {
        let latest = e.tag.trim_start_matches(['v', 'V']).to_string();
        let name = format!("backseat-setup-{latest}.exe");
        let link = format!("{base}/{}/{name}", e.tag);
        if !reachable(&link) {
            eprintln!("update: {} has no installer at {link}", e.tag);
            continue;
        }
        return Ok(Release {
            newer: is_newer(&latest, &current),
            current,
            latest,
            notes: e.notes.chars().take(4000).collect(),
            page: e.page,
            installer: Some((name, link)),
            sums: Some(format!("{base}/{}/SHA256SUMS.txt", e.tag)),
        });
    }
    Err("no release with an installer in the feed".into())
}

/// Whether a file answers (its headers only: the body is not read).
fn reachable(url: &str) -> bool {
    agent().get(url).header("User-Agent", AGENT).call().is_ok()
}

#[derive(Debug, PartialEq)]
struct FeedEntry {
    tag: String,
    page: String,
    notes: String,
}

/// The entries of GitHub's releases feed: the tag (the end of its id), the page, the notes as
/// text.
fn feed_entries(xml: &str) -> Vec<FeedEntry> {
    let between = |s: &str, a: &str, b: &str| -> Option<String> {
        let i = s.find(a)? + a.len();
        Some(s[i..i + s[i..].find(b)?].to_string())
    };
    xml.split("<entry>")
        .skip(1)
        .filter_map(|e| {
            let id = between(e, "<id>", "</id>")?;
            let tag = id.rsplit('/').next()?.trim().to_string();
            if tag.is_empty() {
                return None;
            }
            let page = between(e, "<link rel=\"alternate\" type=\"text/html\" href=\"", "\"").map(|h| unescape(&h)).unwrap_or_default();
            let notes = between(e, "<content type=\"html\">", "</content>").map(|c| html_text(&unescape(&c))).unwrap_or_default();
            Some(FeedEntry { tag: unescape(&tag), page, notes })
        })
        .collect()
}

fn unescape(s: &str) -> String {
    s.replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&#39;", "'").replace("&#x27;", "'").replace("&amp;", "&")
}

/// HTML notes as plain text: list items as "- ", paragraphs and items on lines of their own.
fn html_text(html: &str) -> String {
    let html = html.replace("<li>", "- ").replace("</li>", "\n").replace("</p>", "\n").replace("<br>", "\n");
    let mut out = String::new();
    let mut in_tag = false;
    for c in html.chars() {
        match c {
            '<' => in_tag = true,
            '>' if in_tag => in_tag = false,
            _ if !in_tag => out.push(c),
            _ => {}
        }
    }
    unescape(&out).lines().map(str::trim_end).filter(|l| !l.trim().is_empty()).collect::<Vec<_>>().join("\n")
}

fn check_api(p: &Places, betas: bool) -> Result<Release, String> {
    let json = if betas {
        let list: serde_json::Value = serde_json::from_str(&get_text(&p.recent)?).map_err(|e| e.to_string())?;
        newest(&list).ok_or("no release with an installer")?
    } else {
        serde_json::from_str(&get_text(&p.latest)?).map_err(|e| e.to_string())?
    };
    from_json(&json)
}

/// Whether a release has an installer for us.
fn has_installer(r: &serde_json::Value) -> bool {
    r["assets"].as_array().into_iter().flatten().any(|a| a["name"].as_str().is_some_and(|n| {
        let n = n.to_ascii_lowercase();
        n.starts_with("backseat-setup-") && n.ends_with(".exe")
    }))
}

/// The newest published release in a list (GitHub's /releases), drafts and releases without
/// an installer left out.
fn newest(list: &serde_json::Value) -> Option<serde_json::Value> {
    list.as_array()?
        .iter()
        .filter(|r| !r["draft"].as_bool().unwrap_or(false) && has_installer(r))
        .filter_map(|r| r["tag_name"].as_str().map(|t| (version(t), r)))
        .max_by(|a, b| a.0.cmp(&b.0))
        .map(|(_, r)| r.clone())
}

fn from_json(json: &serde_json::Value) -> Result<Release, String> {
    let latest = json["tag_name"].as_str().ok_or("no tag_name in the release")?.trim_start_matches(['v', 'V']).to_string();
    let current = env!("CARGO_PKG_VERSION").to_string();
    let mut installer = None;
    let mut sums = None;
    for a in json["assets"].as_array().into_iter().flatten() {
        let (Some(name), Some(link)) = (a["name"].as_str(), a["browser_download_url"].as_str()) else { continue };
        let lower = name.to_ascii_lowercase();
        if lower.starts_with("backseat-setup-") && lower.ends_with(".exe") {
            installer = Some((name.to_string(), link.to_string()));
        } else if lower == "sha256sums.txt" {
            sums = Some(link.to_string());
        }
    }
    Ok(Release {
        newer: is_newer(&latest, &current) && installer.is_some(),
        current,
        latest,
        notes: json["body"].as_str().unwrap_or("").chars().take(4000).collect(),
        page: json["html_url"].as_str().unwrap_or("").to_string(),
        installer,
        sums,
    })
}

/// Downloads and checks the installer; returns its path.
pub fn download(r: &Release) -> Result<std::path::PathBuf, String> {
    download_at(&Places::new(), r)
}

/// Why a place was given up; `slow`: it did bring data, only slowly.
struct GivenUp {
    reason: String,
    slow: bool,
}

impl From<String> for GivenUp {
    fn from(reason: String) -> Self {
        Self { reason, slow: false }
    }
}

fn download_at(p: &Places, r: &Release) -> Result<std::path::PathBuf, String> {
    let (name, link) = r.installer.clone().ok_or("the release has no installer")?;
    let sums = r.sums.clone().ok_or("the release has no SHA256SUMS.txt")?;
    let mut places = vec![(link, sums)];
    // The same files at the other place; betas are on GitHub only.
    if !is_beta(&r.latest) && !p.no_mirror {
        for base in [&p.download, &p.mirror] {
            let sums = format!("{base}/v{}/SHA256SUMS.txt", r.latest);
            if places[0].1 != sums {
                places.push((format!("{base}/v{}/{name}", r.latest), sums));
            }
        }
    }
    let mut slow = vec![];
    let mut errors = vec![];
    let mut found = None;
    for (link, sums) in places {
        match download_from(&r.latest, &name, &link, &sums, FAIR) {
            Ok(b) => {
                found = Some(b);
                break;
            }
            Err(e) => {
                eprintln!("update: {link}: {}", e.reason);
                if e.slow { slow.push((link, sums)) } else { errors.push(format!("{link}: {}", e.reason)) }
            }
        }
    }
    // Slow everywhere it came from (the user's own line, then): waited for.
    if found.is_none() {
        for (link, sums) in slow {
            match download_from(&r.latest, &name, &link, &sums, LEAST) {
                Ok(b) => {
                    found = Some(b);
                    break;
                }
                Err(e) => errors.push(format!("{link}: {}", e.reason)),
            }
        }
    }
    let bytes = found.ok_or_else(|| errors.join("; "))?;
    let dir = std::env::temp_dir().join("backseat-update");
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let path = dir.join(&name);
    std::fs::write(&path, &bytes).map_err(|e| e.to_string())?;
    Ok(path)
}

/// The installer from one place, checked against that place's sums (signed, unless a beta).
fn download_from(version: &str, name: &str, link: &str, sums_url: &str, least: u64) -> Result<Vec<u8>, GivenUp> {
    let sums = get_bytes(sums_url)?;
    if !is_beta(version) {
        let sig = get_text(&format!("{sums_url}.sig")).map_err(|e| format!("no signature: {e}"))?;
        check_signature(&public_key()?, &sums, &sig)?;
    }
    // The name carries the version, so an older signed release cannot stand in for this one.
    let want = String::from_utf8_lossy(&sums)
        .lines()
        .find_map(|l| {
            let mut it = l.split_whitespace();
            let (hash, file) = (it.next()?, it.next()?.trim_start_matches('*'));
            file.eq_ignore_ascii_case(name).then(|| hash.to_ascii_lowercase())
        })
        .ok_or_else(|| format!("{name} is not in SHA256SUMS.txt"))?;
    let bytes = while_moving(link, least)?;
    let got = Sha256::digest(&bytes).iter().map(|b| format!("{b:02x}")).collect::<String>();
    if got != want {
        return Err(format!("{name}: SHA-256 {got} does not match {want}").into());
    }
    eprintln!("update: {name}: {} bytes from {link}", bytes.len());
    Ok(bytes)
}

/// A file, given up when less than `least` bytes came within WINDOW (no limit on the whole:
/// a slow line may take long). Read on a thread of its own: a read that stands still cannot be
/// interrupted, so that thread is left behind and ends with its connection.
fn while_moving(url: &str, least: u64) -> Result<Vec<u8>, GivenUp> {
    let (got, stop) = (Arc::new(AtomicU64::new(0)), Arc::new(AtomicBool::new(false)));
    let (tx, rx) = std::sync::mpsc::channel();
    let (url, got2, stop2) = (url.to_string(), got.clone(), stop.clone());
    std::thread::Builder::new()
        .name("update-download".into())
        .spawn(move || {
            let read = || -> Result<Vec<u8>, String> {
                let agent: ureq::Agent = ureq::Agent::config_builder().timeout_global(Some(Duration::from_secs(6 * 3600))).build().into();
                let mut body = agent.get(&url).header("User-Agent", AGENT).call().map_err(|e| e.to_string())?;
                let mut from = body.body_mut().with_config().limit(200 * 1024 * 1024).reader();
                let (mut bytes, mut part) = (Vec::new(), [0u8; 64 * 1024]);
                while !stop2.load(Ordering::Relaxed) {
                    let n = from.read(&mut part).map_err(|e| e.to_string())?;
                    if n == 0 {
                        return Ok(bytes);
                    }
                    bytes.extend_from_slice(&part[..n]);
                    got2.fetch_add(n as u64, Ordering::Relaxed);
                }
                Err("given up".into())
            };
            let _ = tx.send(read());
        })
        .map_err(|e| e.to_string())?;
    let mut before = 0;
    loop {
        match rx.recv_timeout(WINDOW) {
            Ok(r) => return r.map_err(GivenUp::from),
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => return Err("the download's thread ended".to_string().into()),
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                let now = got.load(Ordering::Relaxed);
                if now - before < least {
                    stop.store(true, Ordering::Relaxed);
                    let slow = now - before >= LEAST.min(least);
                    return Err(GivenUp { reason: format!("{} at {now} bytes", if slow { "too slow" } else { "stopped" }), slow });
                }
                before = now;
            }
        }
    }
}

/// The key releases are signed with (tests: one of their own).
fn public_key() -> Result<ed25519_dalek::VerifyingKey, String> {
    #[cfg(test)]
    return Ok(tests::signing_key().verifying_key());
    #[cfg(not(test))]
    read_public_key(PUBLIC_KEY)
}

/// A public key as openssl writes it (PEM): for Ed25519, 12 fixed bytes and the key.
fn read_public_key(pem: &str) -> Result<ed25519_dalek::VerifyingKey, String> {
    use base64::Engine;
    const BAD: &str = "this build has no release key";
    let text: String = pem.lines().filter(|l| !l.starts_with("-----")).map(str::trim).collect();
    let der = base64::engine::general_purpose::STANDARD.decode(text).map_err(|_| BAD)?;
    let key = der.strip_prefix(&[0x30, 0x2a, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x03, 0x21, 0x00]).ok_or(BAD)?;
    ed25519_dalek::VerifyingKey::from_bytes(key.try_into().map_err(|_| BAD)?).map_err(|_| BAD.into())
}

/// Checks an Ed25519 signature (base64) of the sums file, byte for byte.
fn check_signature(key: &ed25519_dalek::VerifyingKey, sums: &[u8], sig: &str) -> Result<(), String> {
    use base64::Engine;
    let sig = base64::engine::general_purpose::STANDARD.decode(sig.trim()).ok().and_then(|b| ed25519_dalek::Signature::from_slice(&b).ok()).ok_or("the signature cannot be read")?;
    key.verify_strict(sums, &sig).map_err(|_| "the signature of SHA256SUMS.txt is wrong; not installed".to_string())
}

/// Runs the installer silently in the background, then starts the app from where it runs
/// now. The caller quits right after. STREAMER_UPDATE_DRY prints the command instead.
pub fn run_installer(installer: &std::path::Path) -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    // cmd waits for the installer (start /wait), then starts the app again.
    let line = format!("start \"\" /wait \"{}\" /S & start \"\" \"{}\"", installer.display(), exe.display());
    if std::env::var_os("STREAMER_UPDATE_DRY").is_some() {
        eprintln!("update: would run: cmd /c {line}");
        return Ok(());
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        const DETACHED_PROCESS: u32 = 0x0000_0008;
        std::process::Command::new("cmd")
            .arg("/c")
            .raw_arg(&line)
            .creation_flags(CREATE_NO_WINDOW | DETACHED_PROCESS)
            .spawn()
            .map_err(|e| e.to_string())?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn versions() {
        assert!(is_newer("v0.1.10", "0.1.9"));
        assert!(is_newer("0.2.0", "0.1.99"));
        assert!(!is_newer("v0.1.2", "0.1.2"));
        assert!(!is_newer("0.1.1", "0.1.2"));
        // Pre-releases: a beta is newer than the release before, older than its own release.
        assert!(is_newer("0.2.27-beta.1", "0.2.26"));
        assert!(is_newer("0.2.27", "0.2.27-beta.3"));
        assert!(!is_newer("0.2.27-beta.1", "0.2.27"));
        assert!(is_newer("0.2.27-beta.2", "0.2.27-beta.1"));
        assert!(is_newer("0.2.27-beta.10", "0.2.27-beta.9"));
        assert!(!is_newer("0.2.27-beta.1", "0.2.27-beta.1"));
        assert!(is_newer("0.2.27-rc.1", "0.2.27-beta.5"));
        assert!(!is_newer("0.2.26", "0.2.27-beta.1"));
        assert!(!is_newer("0.2", "0.2.0") && !is_newer("0.2.0", "0.2"));
        assert!(is_beta("v0.2.27-beta.1") && !is_beta("0.2.27"));
    }

    #[test]
    fn the_newest_release_is_picked() {
        let rel = |tag: &str, draft: bool, installer: bool| {
            let assets = if installer { serde_json::json!([{ "name": format!("backseat-setup-{}.exe", tag.trim_start_matches('v')), "browser_download_url": "x" }]) } else { serde_json::json!([]) };
            serde_json::json!({ "tag_name": tag, "draft": draft, "prerelease": tag.contains('-'), "assets": assets })
        };
        let list = serde_json::json!([rel("v0.2.26", false, true), rel("v0.2.27-beta.2", false, true), rel("v0.2.27-beta.3", true, true), rel("v0.2.27-beta.4", false, false), rel("v0.2.25", false, true)]);
        assert_eq!(newest(&list).unwrap()["tag_name"], "v0.2.27-beta.2");
        let list = serde_json::json!([rel("v0.2.27-beta.2", false, true), rel("v0.2.27", false, true)]);
        assert_eq!(newest(&list).unwrap()["tag_name"], "v0.2.27");
        assert!(newest(&serde_json::json!([])).is_none());
    }

    /// A piece of GitHub's releases feed (as it was on 2026-12-11).
    const FEED: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<feed xmlns="http://www.w3.org/2005/Atom">
  <entry>
    <id>tag:github.com,2008:Repository/1448619232/v9.9.9-beta.1</id>
    <link rel="alternate" type="text/html" href="https://github.com/ArtemNA/backseat/releases/tag/v9.9.9-beta.1"/>
    <title>9.9.9-beta.1</title>
    <content type="html">&lt;ul&gt;
&lt;li&gt;&lt;strong&gt;Lost video is sent again.&lt;/strong&gt; The pair&#39;s connection &amp;amp; more.&lt;/li&gt;
&lt;/ul&gt;</content>
  </entry>
  <entry>
    <id>tag:github.com,2008:Repository/1448619232/v9.9.8</id>
    <link rel="alternate" type="text/html" href="https://github.com/ArtemNA/backseat/releases/tag/v9.9.8"/>
    <content type="html">&lt;p&gt;Stable.&lt;/p&gt;</content>
  </entry>
</feed>"#;

    #[test]
    fn feed_entries_read() {
        let e = feed_entries(FEED);
        assert_eq!(e.len(), 2);
        assert_eq!(e[0].tag, "v9.9.9-beta.1");
        assert_eq!(e[0].page, "https://github.com/ArtemNA/backseat/releases/tag/v9.9.9-beta.1");
        assert_eq!(e[0].notes, "- Lost video is sent again. The pair's connection & more.");
        assert_eq!(e[1].tag, "v9.9.8");
        assert_eq!(e[1].notes, "Stable.");
    }

    pub(super) fn signing_key() -> ed25519_dalek::SigningKey {
        ed25519_dalek::SigningKey::from_bytes(&[7; 32])
    }

    #[test]
    fn a_public_key_as_openssl_writes_it() {
        let pem = "-----BEGIN PUBLIC KEY-----\r\nMCowBQYDK2VwAyEAGb9ECWmEzf6FQbrBZ9w7lshQhqowtrbLDFw4rXAxZuE=\r\n-----END PUBLIC KEY-----\r\n";
        assert!(read_public_key(pem).is_ok());
        assert!(read_public_key("not set\n").is_err());
    }

    /// How a place gives the installer.
    #[derive(Clone, Copy, PartialEq)]
    enum Gives {
        All,
        /// 20 KB, then nothing more.
        Stops,
        /// About 80 KB a second.
        Slowly,
        /// The file changed, its sums too, the signature as it was.
        Forged,
        Unsigned,
        /// Not a word to anything.
        Silent,
        /// A page instead of every file.
        Html,
    }

    /// A place with v9.9.8 (signed) and v9.9.9-beta.1 (not): /api answers 403, /feed the feed,
    /// /latest.json as on the mirror.
    fn place(gives: Gives) -> String {
        use base64::Engine;
        use ed25519_dalek::Signer;
        use std::io::{BufRead, BufReader, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            for c in listener.incoming() {
                let Ok(mut c) = c else { continue };
                std::thread::spawn(move || {
                    let mut line = String::new();
                    let mut r = BufReader::new(c.try_clone().unwrap());
                    let _ = r.read_line(&mut line);
                    let mut h = String::new();
                    while r.read_line(&mut h).is_ok_and(|n| n > 2) {
                        h.clear();
                    }
                    if gives == Gives::Silent {
                        std::thread::sleep(Duration::from_secs(30));
                        return;
                    }
                    let path = line.split_whitespace().nth(1).unwrap_or("").to_string();
                    let sums = |forged: bool| {
                        let v = if path.contains("beta") { "9.9.9-beta.1" } else { "9.9.8" };
                        let hash = Sha256::digest(installer(forged)).iter().map(|b| format!("{b:02x}")).collect::<String>();
                        format!("{hash} *backseat-setup-{v}.exe\n")
                    };
                    let (status, body): (&str, Vec<u8>) = match path.as_str() {
                        _ if gives == Gives::Html => ("200 OK", b"<!doctype html><p>Blocked</p>".to_vec()),
                        "/feed" => ("200 OK", FEED.as_bytes().to_vec()),
                        "/latest.json" => ("200 OK", br#"{"version":"9.9.8","notes":"From the mirror."}"#.to_vec()),
                        p if p.ends_with(".sig") && (gives == Gives::Unsigned || p.contains("beta")) => ("404 Not Found", vec![]),
                        p if p.ends_with(".sig") => ("200 OK", base64::engine::general_purpose::STANDARD.encode(signing_key().sign(sums(false).as_bytes()).to_bytes()).into_bytes()),
                        p if p.ends_with("/SHA256SUMS.txt") => ("200 OK", sums(gives == Gives::Forged).into_bytes()),
                        p if p.ends_with("/backseat-setup-9.9.9-beta.1.exe") || p.ends_with("/backseat-setup-9.9.8.exe") => ("200 OK", installer(gives == Gives::Forged)),
                        p if p.starts_with("/api") => ("403 Forbidden", b"{\"message\":\"API rate limit exceeded\"}".to_vec()),
                        _ => ("404 Not Found", vec![]),
                    };
                    let _ = write!(c, "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
                    let exe = path.ends_with(".exe");
                    match gives {
                        Gives::Stops if exe => {
                            let _ = c.write_all(&body[..20 * 1024]);
                            std::thread::sleep(Duration::from_secs(30));
                        }
                        Gives::Slowly if exe => {
                            for part in body.chunks(8 * 1024) {
                                if c.write_all(part).is_err() {
                                    return;
                                }
                                std::thread::sleep(Duration::from_millis(100));
                            }
                        }
                        _ => {
                            let _ = c.write_all(&body);
                        }
                    }
                });
            }
        });
        base
    }

    fn installer(forged: bool) -> Vec<u8> {
        (0..300_000u32).map(|i| (i % 251) as u8 + forged as u8).collect()
    }

    fn places(github: Gives, mirror: Gives) -> Places {
        let (g, m) = (place(github), place(mirror));
        Places { latest: format!("{g}/api/latest"), recent: format!("{g}/api/list"), atom: format!("{g}/feed"), download: format!("{g}/dl"), mirror: m, no_feed: false, no_mirror: false }
    }

    /// Checked and downloaded: (the version, the installer or why not).
    fn update(p: &Places) -> (String, Result<Vec<u8>, String>) {
        let r = check_at(p, false).expect("a version");
        assert!(r.newer);
        // Each test's file is its own place's, never read after another test wrote it: the same
        // name, so read under a lock.
        static ONE: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
        (r.latest.clone(), download_at(p, &r).map(|f| std::fs::read(f).unwrap()))
    }

    /// The API answers 403 (its limit), the feed and the files are there. Betas on: the beta
    /// (unsigned), off: the release. Without the feed and the mirror (as before) it fails.
    #[test]
    fn feed_when_the_api_refuses() {
        let mut p = places(Gives::All, Gives::Silent);
        let r = check_at(&p, true).expect("the feed when the API refuses");
        assert_eq!(r.latest, "9.9.9-beta.1");
        assert!(r.newer);
        assert_eq!(r.page, "https://github.com/ArtemNA/backseat/releases/tag/v9.9.9-beta.1");
        assert_eq!(r.installer.as_ref().unwrap().1, format!("{}/v9.9.9-beta.1/backseat-setup-9.9.9-beta.1.exe", p.download));
        let path = download_at(&p, &r).expect("downloaded and checked");
        assert_eq!(std::fs::read(&path).unwrap(), installer(false));
        let _ = std::fs::remove_file(&path);
        assert_eq!(check_at(&p, false).unwrap().latest, "9.9.8");
        (p.no_feed, p.no_mirror) = (true, true);
        let e = check_at(&p, true).unwrap_err();
        assert!(e.contains("403"), "{e}");
    }

    #[test]
    fn github_silent_or_a_page_the_mirror_instead() {
        for github in [Gives::Silent, Gives::Html] {
            let mut p = places(github, Gives::All);
            let r = check_at(&p, false).expect("the mirror's version");
            assert_eq!((r.latest.as_str(), r.notes.as_str()), ("9.9.8", "From the mirror."));
            assert_eq!(update(&p).1.expect("the mirror's file"), installer(false));
            p.no_mirror = true;
            assert!(check_at(&p, false).is_err(), "GitHub only: nothing to answer");
        }
    }

    #[test]
    fn a_download_that_stops_goes_on_from_the_mirror() {
        let mut p = places(Gives::Stops, Gives::All);
        assert_eq!(update(&p).1.expect("the mirror's file"), installer(false));
        p.no_mirror = true;
        let e = update(&p).1.unwrap_err();
        assert!(e.contains("stopped at 20480 bytes"), "{e}");
    }

    #[test]
    fn slow_everywhere_is_waited_for() {
        assert_eq!(update(&places(Gives::Slowly, Gives::Slowly)).1.expect("slowly, but whole"), installer(false));
    }

    #[test]
    fn a_changed_or_unsigned_file_is_refused() {
        for bad in [Gives::Forged, Gives::Unsigned] {
            let e = update(&places(bad, bad)).1.unwrap_err();
            assert!(e.contains("signature"), "{e}");
            // The other place is right: taken from there.
            assert_eq!(update(&places(bad, Gives::All)).1.expect("the good place"), installer(false));
        }
    }

    /// The real feed and files (network; run by hand with --ignored): the API given as a
    /// broken address, so the feed answers.
    #[test]
    #[ignore]
    fn real_feed() {
        std::env::set_var("STREAMER_UPDATE_LIST_URL", "https://api.github.com/repos/ArtemNA/backseat/no-such-list");
        let r = check(true).expect("the real feed");
        eprintln!("real feed: latest {} newer {} page {} installer {:?} sums {:?}\nnotes: {}", r.latest, r.newer, r.page, r.installer, r.sums, r.notes);
        assert!(r.installer.is_some() && r.sums.is_some());
    }
}
