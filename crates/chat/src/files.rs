//! Files in the chat. Sharing one puts only its reference into the message (`FileRef`: id,
//! SHA-256, name, size, owner); the file stays where it is. Whoever wants it asks its owner
//! ("fget": the file, a transfer id, from which byte); the owner sends it in pieces on the
//! link's files channel (16-byte header: transfer id, offset), at a pace and never more than a
//! little queued, so the chat's text never waits behind it. The pieces go straight to disk
//! (`part_path`, in the downloads folder); once all are there the SHA-256 must match,
//! then the part is renamed. A link that breaks leaves the part: when the owner is back the
//! download goes on from where it stopped. Names from others are made safe (no folders, no
//! reserved names); nothing is ever opened by itself.

use crate::engine::{Engine, Event, PeerId, SendError};
use crate::files_page::FileCall;
use crate::model::{random_hex, FileKey, FileRef, Message};
use crate::store::LocalFile;
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use crate::time::Instant;
use std::time::Duration;

/// What carries the pieces: a link's files channel.
pub trait DataLink: Send + Sync {
    /// Sends one piece (at most 64 KB); false when the channel is not open.
    fn send_data(&self, peer: PeerId, data: Vec<u8>) -> bool;
    /// Bytes waiting to go out to `peer`; None when there is no open channel.
    fn buffered(&self, peer: PeerId) -> Option<u64>;
    /// The largest file that may go to or from `peer` now: a pair on a relay (TURN) has a limit,
    /// 0: no files. None: any.
    fn max_file(&self, _peer: PeerId) -> Option<u64> {
        None
    }
    /// Whether messages may go to `peer` now (a relay may take voice only). What was held back is
    /// caught up on the next link.
    fn chat(&self, _peer: PeerId) -> bool {
        true
    }
}

/// Tests only: STREAMER_DEBUG_CHAT_NO_CAPS: the limits are ignored (the spoiled variant).
fn no_caps() -> bool {
    std::env::var_os("STREAMER_DEBUG_CHAT_NO_CAPS").is_some()
}

/// Files up to this size go at full speed, limits or not (user's call 2026-12-05: "small ones
/// without a limit"; held to 512 KB/s, a screenshot took seconds): the receiver asks for no limit,
/// and the sender sends it past its own limit while the burst budget lasts (`BURST_BUDGET`).
pub const FULL_SPEED_UP_TO: u64 = 8 * 1024 * 1024;

/// What all our small-file uploads together may send past our limit in `BURST_WINDOW`; past it
/// they are held as any other (user's call 2026-12-05, review: one screenshot fetched by three
/// viewers at once sent 3 x 8 MB at full speed beside the stream). The receiver's side has no such
/// budget: its limit is for its own downlink.
pub const BURST_BUDGET: u64 = 8 * 1024 * 1024;
const BURST_WINDOW: Duration = Duration::from_secs(10);

impl Files {
    pub(crate) fn set_link(&self, link: Arc<dyn DataLink>) {
        *self.link.lock().unwrap() = Some(link);
    }

    /// Whether a file of `size` bytes is small (`FULL_SPEED_UP_TO`, or the test's own).
    fn small(&self, size: u64) -> bool {
        let v = self.full_up_to.load(Ordering::SeqCst);
        let up_to = if v == 0 { FULL_SPEED_UP_TO } else { v - 1 };
        size <= up_to
    }
}

/// The burst budget of our small-file uploads (`BURST_BUDGET` in `BURST_WINDOW`).
#[derive(Default)]
struct Burst {
    /// When this window began, and the small-file bytes sent past our limit in it.
    win: Mutex<(Option<Instant>, u64)>,
    /// Tests only: another budget, plus one (0: `BURST_BUDGET`).
    budget: AtomicU64,
}

impl Burst {
    /// Whether the budget has bytes left in this window.
    fn left(&self) -> bool {
        let v = self.budget.load(Ordering::SeqCst);
        let budget = if v == 0 { BURST_BUDGET } else { v - 1 };
        let mut w = self.win.lock().unwrap();
        if w.0.is_none_or(|t| t.elapsed() >= BURST_WINDOW) {
            *w = (Some(Instant::now()), 0);
        }
        w.1 < budget
    }

    /// `n` bytes of a small file went out at full speed.
    fn spent(&self, n: u64) {
        let mut w = self.win.lock().unwrap();
        if w.0.is_none() {
            w.0 = Some(Instant::now());
        }
        w.1 += n;
    }
}

/// A piece's file bytes.
pub const CHUNK: usize = 32 * 1024;
pub(crate) const HEADER: usize = 16;
/// No more than this waits in a channel (beyond it the sender waits): text keeps its place.
const HIGH: u64 = 256 * 1024;
/// Pictures up to this size come by themselves.
pub const AUTO_IMAGE: u64 = 5 * 1024 * 1024;
/// How often progress is told.
const TELL_EVERY: Duration = Duration::from_millis(250);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FileState {
    /// Not on this computer.
    Remote,
    /// Asked for, waiting for its owner (offline, or not answering yet); `received` so far.
    Waiting { received: u64 },
    /// `limited`: held to a lower speed while streaming, watching or in voice.
    Downloading { received: u64, size: u64, bps: u64, limited: bool },
    /// On this computer: downloaded, or ours.
    Done { path: PathBuf },
    Failed { why: String },
}

pub(crate) struct Down {
    file: FileRef,
    conv: String,
    /// The owner's link it comes on, while it does.
    peer: Option<PeerId>,
    xfer: u64,
    part: PathBuf,
    /// Its part file and hash: written out of the `downs` lock (`on_data`), so a piece's disk
    /// write (and the 1 MB buffer's flush) holds up no one reading a download's state.
    io: Arc<Mutex<DownIo>>,
    /// The bytes taken in order (a piece counts once taken, while it is still being written).
    received: u64,
    state: FileState,
    told: Instant,
    /// For the speed: when and at which byte this request started.
    since: (Instant, u64),
    /// The limit we asked its sender for (bytes a second, 0: none).
    asked: u64,
    /// Its owner was busy with others (`BUSY`): asked again from then on.
    retry_at: Option<Instant>,
    /// The owner's devices that do not have it.
    without: HashSet<PeerId>,
    /// Too big for the relay the pair is on: it waits for a direct connection.
    needs_direct: bool,
}

pub(crate) struct DownIo {
    out: Option<std::io::BufWriter<std::fs::File>>,
    hasher: Sha256,
}

struct Up {
    peer: PeerId,
    file: FileKey,
    stop: Arc<AtomicBool>,
    /// The asker's limit (bytes a second, 0: none).
    recv: Arc<AtomicU64>,
    /// Held under a limit now (ours or theirs).
    limited: Arc<AtomicBool>,
}

#[derive(Default)]
pub struct Files {
    link: Mutex<Option<Arc<dyn DataLink>>>,
    dir: Mutex<Option<PathBuf>>,
    downs: Mutex<HashMap<FileKey, Down>>,
    /// Uploads asked for, until they end (removed then: they stayed for good, review
    /// 2026-12-01).
    ups: Arc<Mutex<HashMap<u64, Up>>>,
    /// While streaming or in voice: all our uploads together, and each download, at most this
    /// many bytes a second (0: no limit). Set by the app (`set_file_caps`).
    caps: Arc<Mutex<(u64, u64)>>,
    /// Files sent or taken at full speed anyway (the user asked).
    forced: Arc<Mutex<HashSet<FileKey>>>,
    /// Uploads running now (our limit is shared among them).
    ups_live: Arc<AtomicU64>,
    /// Tests only: another size up to which files go at full speed, plus one (0: the default).
    full_up_to: AtomicU64,
    /// The burst budget of our small-file uploads.
    burst: Arc<Burst>,
    /// Uploads that ended short with the link still there (the file cut, taken away or not
    /// readable): their askers are told at the next tick (`files_retry`), not by the upload's
    /// own thread, which has no engine to seal and send through.
    short: Arc<Mutex<Vec<(PeerId, u64)>>>,
    /// Files are a page's own (`files_page`).
    pub(crate) page: std::sync::OnceLock<Box<dyn Fn(FileCall) + Send + Sync>>,
    /// Each piece of a download takes that much longer to write (a slow disk).
    #[cfg(test)]
    down_write_slow: std::sync::OnceLock<Duration>,
    /// `download` takes that much longer between its look at the file and its start.
    #[cfg(test)]
    down_start_slow: std::sync::OnceLock<Duration>,
    /// Downloads being started (`download`: the part hashed, seconds per GB): a second ask
    /// meanwhile (a double click) does not start it again.
    starting: Mutex<HashSet<FileKey>>,
}

/// Our uploads at once to one member, and to everyone (`on_fget`); past them the asker is told
/// `BUSY` and asks again a little later (`files_retry`).
const MAX_UPS_PER_PEER: usize = 16;
const MAX_UPS: usize = 64;
pub(crate) const BUSY: &str = "too many at once";
/// What a device says that does not have the file asked for (any more).
pub(crate) const NOT_THERE: [&str; 2] = ["not here", "gone or changed"];
/// How long a download told `BUSY` waits before asking again.
const BUSY_WAIT: Duration = Duration::from_secs(3);
/// What the asker is told when the file is too big for the relay the pair is on: it waits for a
/// direct connection, and asks again then, or this much later (the two may see it at different
/// moments).
pub(crate) const RELAY: &str = "too big for the relay";
const RELAY_WAIT: Duration = Duration::from_secs(60);

/// A file name from someone else, made safe to create in a folder: no folders in it, no
/// characters Windows refuses, not a reserved device name, not too long.
pub fn safe_name(name: &str) -> String {
    let base = name.rsplit(['/', '\\']).next().unwrap_or("");
    // Text-direction marks go too: "photo\u{202E}gpj.exe" shows as "photoexe.jpg" (0.5).
    let s: String = base.chars().filter(|c| !c.is_control() && !"<>:\"|?*".contains(*c) && !is_bidi(*c) && !is_invisible(*c) && !is_ignorable(*c)).collect();
    // Runs of spaces (any kind) as one: "invoice.pdf" and 200 spaces before ".exe" hid the
    // real ending past the card's edge (round 1 of the 0.5 review).
    let mut one = String::with_capacity(s.len());
    for c in s.chars() {
        let c = if c.is_whitespace() { ' ' } else { c };
        if !(c == ' ' && one.ends_with(' ')) {
            one.push(c);
        }
    }
    let mut s = one.trim().trim_end_matches(['.', ' ']).to_string();
    if s.is_empty() || s.chars().all(|c| c == '.') {
        s = "file".into();
    }
    let stem = s.split('.').next().unwrap_or("").trim().to_ascii_uppercase();
    // Superscript digits count too (COM¹, LPT³), and the console's own names.
    let num = |rest: &str| rest.chars().count() == 1 && rest.chars().all(|c| c.is_ascii_digit() || matches!(c, '¹' | '²' | '³'));
    let reserved = ["CON", "PRN", "AUX", "NUL", "CONIN$", "CONOUT$"].contains(&stem.as_str()) || stem.strip_prefix("COM").or_else(|| stem.strip_prefix("LPT")).is_some_and(num);
    if reserved {
        s = format!("_{s}");
    }
    if s.chars().count() > 120 {
        let (stem, ext) = match s.rsplit_once('.') {
            Some((a, b)) if b.chars().count() <= 10 => (a.to_string(), format!(".{b}")),
            _ => (s.clone(), String::new()),
        };
        s = stem.chars().take(120 - ext.chars().count()).collect::<String>().trim_end_matches(['.', ' ']).to_string() + &ext;
        s = s.trim_end_matches(['.', ' ']).to_string();
    }
    s
}

/// A member's name as shown: at most `MAX_NAME` characters, no control, invisible or
/// text-direction ones, runs of spaces as one (`protocol::clean_name`).
pub fn shown_name(name: &str) -> String {
    protocol::clean_name(name, crate::model::MAX_NAME)
}

/// A member's name as compared for the keys known with it: as shown, in lower case, letters
/// that look like Latin ones taken as those ("Bоb" with a Cyrillic "о" is "bob"): two names
/// that read the same are one (round 7 of the 0.5 review).
pub fn name_key(name: &str) -> String {
    let mark = |c: &char| matches!(c, '\u{0300}'..='\u{036F}' | '\u{1AB0}'..='\u{1AFF}' | '\u{1DC0}'..='\u{1DFF}' | '\u{20D0}'..='\u{20FF}' | '\u{FE20}'..='\u{FE2F}');
    // Unicode's confusable skeleton (UTS #39: what each character looks like) before and after
    // lower case (rounds 13-14), then our
    // own folds (case, I/l/1, O/0, marks) on top (round 9 of the review, the user's call).
    let shown = shown_name(name);
    let base: String = {
        // Both ways round, so neither a capital ("К" is "K" only before lower case) nor a small
        // letter ("m" is "rn" only after it) slips through (rounds 13-14 of the review).
        let first: String = unicode_security::skeleton(&shown).collect();
        unicode_security::skeleton(&first.to_lowercase()).collect()
    };
    base.chars()
        .map(|c| {
            let n = c as u32;
            match n {
                // Full-width forms: the ASCII ones.
                0xFF01..=0xFF5E => char::from_u32(n - 0xFEE0).unwrap_or(c),
                // Mathematical letters and digits (bold, italic, script...): the plain ones.
                0x1D400..=0x1D6A3 => {
                    let i = (n - 0x1D400) % 52;
                    char::from_u32(if i < 26 { 'A' as u32 + i } else { 'a' as u32 + i - 26 }).unwrap_or(c)
                }
                0x1D7CE..=0x1D7FF => char::from_u32('0' as u32 + (n - 0x1D7CE) % 10).unwrap_or(c),
                _ => c,
            }
        })
        .flat_map(char::to_lowercase)
        // Accents and other marks on a letter go, written apart or in one ("Zoë" is "zoe"
        // either way: round 9), after lower case ("İ" gives "i" and a mark).
        .filter(|c| !mark(c))
        .flat_map(|c| -> Vec<char> {
            match c {
                // Ligatures: their letters.
                'ﬀ' => vec!['f', 'f'],
                'ﬁ' => vec!['f', 'l'],
                'ﬂ' => vec!['f', 'l'],
                'ﬃ' => vec!['f', 'f', 'l'],
                'ﬄ' => vec!['f', 'f', 'l'],
                'ﬅ' | 'ﬆ' => vec!['s', 't'],
                c => vec![fold(c)],
            }
        })
        .collect::<String>()
        // "rn" reads as "m" (the skeleton's "m" is "rn"; a look-alike folded to "m" is "m"): one
        // form for both (round 13).
        .replace("rn", "m")
}

/// One letter as compared (`name_key`): one that looks like a Latin one (Cyrillic, Greek,
/// Cherokee, Armenian, small capitals, Roman numerals, letterlike symbols, accented letters),
/// as that one; "I", "l" and "1" alike, "O" and "0" alike.
fn fold(c: char) -> char {
    match c {
        'а' | 'α' | 'ɑ' | 'ᴀ' | 'à' | 'á' | 'â' | 'ã' | 'ä' | 'å' | 'ā' | 'ă' | 'ą' | 'ạ' | 'ꭺ' => 'a',
        'в' | 'β' | 'ʙ' | 'ℬ' | 'ꮟ' | 'ᏼ' | 'ꮴ' | 'ß' | 'ƅ' => 'b',
        'с' | 'ϲ' | 'ᴄ' | 'ⅽ' | 'ç' | 'ć' | 'č' | 'ℂ' | 'ꮯ' => 'c',
        'ԁ' | 'ᴅ' | 'ⅾ' | 'ď' | 'đ' | 'ꭰ' => 'd',
        'е' | 'ё' | 'ε' | 'ᴇ' | 'ꞓ' | 'è' | 'é' | 'ê' | 'ë' | 'ē' | 'ė' | 'ę' | 'ě' | 'ℯ' | 'ℰ' | 'ꭼ' => 'e',
        'ℱ' | 'ꜰ' => 'f',
        'ɡ' | 'ɢ' | 'ğ' | 'ℊ' => 'g',
        'һ' | 'н' | 'η' | 'ʜ' | 'հ' | 'ℎ' | 'ℋ' | 'ℌ' | 'ℍ' | 'ꮋ' => 'h',
        // "I" and "l" read alike in many fonts: one letter ("BiII" is "bill").
        'і' | 'ї' | 'ι' | 'ı' | 'ӏ' | 'i' | 'l' | '|' | '1' | 'ɪ' | 'ʟ' | 'ⅰ' | 'ⅼ' | 'ì' | 'í' | 'î' | 'ï' | 'ī' | 'į' | 'ĺ' | 'ľ' | 'ł' | 'ℐ' | 'ℑ' | 'ℒ' | 'ℓ' | 'լ' => 'l',
        'ј' | 'ᴊ' => 'j',
        'к' | 'κ' | 'ᴋ' | 'ķ' | 'ĸ' => 'k',
        'м' | 'ᴍ' | 'ⅿ' | 'ℳ' | 'ꮇ' | 'ʍ' => 'm',
        'ո' | 'π' | 'ɴ' | 'ñ' | 'ń' | 'ň' | 'ℕ' => 'n',
        'о' | 'ο' | 'օ' | '0' | 'ᴏ' | 'ò' | 'ó' | 'ô' | 'õ' | 'ö' | 'ø' | 'ō' | 'ő' | 'ọ' | 'ℴ' => 'o',
        'р' | 'ρ' | 'ᴘ' | 'ℙ' | 'ꮲ' => 'p',
        'ԛ' | 'ℚ' => 'q',
        'ʀ' | 'ŕ' | 'ř' | 'ℛ' | 'ℜ' | 'ℝ' | 'ꭱ' => 'r',
        'ѕ' | 'ꜱ' | 'ś' | 'š' | 'ş' | 'ꮪ' => 's',
        'т' | 'τ' | 'ᴛ' | 'ť' | 'ꭲ' => 't',
        'ս' | 'υ' | 'μ' | 'ᴜ' | 'ù' | 'ú' | 'û' | 'ü' | 'ū' | 'ů' | 'ű' | 'ų' => 'u',
        'ν' | 'ѵ' | 'ᴠ' | 'ⅴ' | 'ꮩ' => 'v',
        'ԝ' | 'ᴡ' | 'ꮃ' | 'ω' => 'w',
        'х' | 'χ' | 'ⅹ' => 'x',
        'у' | 'γ' | 'ү' | 'ʏ' | 'ý' | 'ÿ' => 'y',
        'ζ' | 'ᴢ' | 'ź' | 'ż' | 'ž' | 'ℤ' | 'ꮓ' => 'z',
        c => c,
    }
}

fn is_invisible(c: char) -> bool {
    protocol::is_invisible(c)
}

fn is_ignorable(c: char) -> bool {
    protocol::is_ignorable(c)
}

fn is_bidi(c: char) -> bool {
    protocol::is_bidi(c)
}

/// Types that run something when opened (programs, scripts, shortcuts, installers, Office
/// files with macros, disk images that open as drives).
const DANGEROUS: &[&str] = &[
    "exe", "msi", "msp", "bat", "cmd", "com", "scr", "pif", "cpl", "msc", "dll", "sys", "ps1", "psm1", "psd1", "vbs", "vbe", "js", "jse", "wsf", "wsh", "hta", "lnk", "url", "scf", "reg", "inf", "jar", "appx", "msix", "appinstaller", "application", "appref-ms", "gadget", "docm", "dotm", "xlsm", "xltm", "xlam", "pptm", "potm", "ppam", "sldm", "iso", "img", "vhd", "vhdx", "chm", "xll", "library-ms", "search-ms", "settingcontent-ms",
    // Round 1 of the 0.5 review: more that run or leak on open.
    "diagcab", "msu", "mst", "cab", "xbap", "website", "wsc", "sct", "ws", "ps1xml", "ps2", "ps2xml", "psc1", "psc2", "msh", "msh1", "msh2", "mshxml", "msh1xml", "msh2xml", "jnlp", "rdp", "theme", "themepack", "deskthemepack", "hlp", "mde", "accde", "adp", "py", "pyw", "pyz", "doc", "xls", "ppt", "dot", "xlt", "vb", "shs", "shb", "mad", "maf", "mag", "mam", "maq", "mar", "mas", "mat", "mau", "mav", "maw", "mda", "mdb", "mdt", "mdw", "mdz", "ins", "isp", "its", "crt", "der", "cer", "vsix", "xpi", "oxt", "msixbundle", "appxbundle", "wsb", "htm", "html", "xhtml", "mht", "mhtml", "svg", "svgz", "ade", "bas", "cnt", "fxp", "grp", "hpj", "mcf", "prf", "prg", "vsmacros", "vsw",
];

/// What the first bytes of a file say it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sniff {
    Image,
    /// A program (Windows' "MZ", ELF, Mach-O), a shortcut, a script with "#!".
    Program,
    Other,
}

/// What a file's first bytes say it is (16 bytes read).
pub fn sniff(path: &Path) -> Sniff {
    let mut b = [0u8; 16];
    let n = std::fs::File::open(path).and_then(|mut f| f.read(&mut b)).unwrap_or(0);
    sniff_bytes(&b[..n])
}

pub fn sniff_bytes(b: &[u8]) -> Sniff {
    let starts = |p: &[u8]| b.starts_with(p);
    if starts(b"\x89PNG\r\n\x1a\n") || starts(b"\xff\xd8\xff") || starts(b"GIF87a") || starts(b"GIF89a") || starts(b"BM") || (starts(b"RIFF") && b.len() >= 12 && &b[8..12] == b"WEBP") {
        return Sniff::Image;
    }
    if starts(b"MZ") || starts(b"\x7fELF") || starts(b"\xcf\xfa\xed\xfe") || starts(b"\xfe\xed\xfa\xcf") || starts(b"#!") || starts(b"L\x00\x00\x00\x01\x14\x02\x00") {
        return Sniff::Program;
    }
    Sniff::Other
}

/// A sound or video file by its name: what the player offers to play.
pub fn media_name(name: &str) -> Option<&'static str> {
    let n = safe_name(name).to_ascii_lowercase();
    match n.rsplit_once('.').map(|(_, e)| e).unwrap_or("") {
        "mp4" | "m4v" | "mov" | "webm" | "mkv" => Some("video"),
        "mp3" | "m4a" | "aac" | "ogg" | "oga" | "opus" | "wav" | "flac" => Some("audio"),
        _ => None,
    }
}

/// Whether what is inside is a sound or video container the player takes (MP4/MOV/M4A,
/// Matroska/WebM, Ogg, MP3, WAV, FLAC, ADTS AAC) - never by the name alone: a program named
/// "clip.mp4" is not played.
pub fn media_inside(b: &[u8]) -> bool {
    let at = |o: usize, p: &[u8]| b.len() >= o + p.len() && &b[o..o + p.len()] == p;
    at(4, b"ftyp")
        || at(0, b"\x1a\x45\xdf\xa3")
        || at(0, b"OggS")
        || at(0, b"ID3")
        || (b.len() >= 2 && b[0] == 0xff && (b[1] & 0xe0) == 0xe0)
        || (at(0, b"RIFF") && at(8, b"WAVE"))
        || at(0, b"fLaC")
}

/// `media_inside` for a file here (its first 16 bytes).
pub fn media_file(path: &Path) -> bool {
    let mut b = [0u8; 16];
    let n = std::fs::File::open(path).and_then(|mut f| f.read(&mut b)).unwrap_or(0);
    media_inside(&b[..n])
}

/// How safe a file from someone else looks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Assessment {
    /// It can run something (by its type, or by what is inside).
    pub dangerous: bool,
    /// Its name says a picture, but inside it is not one.
    pub mismatch: bool,
}

/// The most frames an animation may have (each is a picture of its own in GPUI, also when
/// tiny: 1x1 GIFs of a million frames fit in 16 MB; round 4 of the 0.5 review).
pub const MAX_FRAMES: u64 = 2000;

/// "gif" or "webp" by a file's first bytes.
pub fn sniff_kind(path: &Path) -> Option<&'static str> {
    use std::io::Read;
    let mut b = [0u8; 12];
    std::fs::File::open(path).ok()?.read_exact(&mut b).ok()?;
    if b.starts_with(b"GIF87a") || b.starts_with(b"GIF89a") {
        Some("gif")
    } else if b.starts_with(b"RIFF") && &b[8..12] == b"WEBP" {
        Some("webp")
    } else {
        None
    }
}

/// How many frames an animated GIF or WebP has, by walking its blocks (nothing is decoded);
/// 1 for a still one, None when it is neither or cut short. GPUI decodes every frame of one
/// to a full-size picture: a 5 MB GIF of 100000 one-pixel frames would fill the memory (round 1
/// of the 0.5 review).
pub fn animation_frames(path: &Path) -> Option<u64> {
    use std::io::{BufReader, Read, Seek, SeekFrom};
    let mut r = BufReader::new(std::fs::File::open(path).ok()?);
    let mut head = [0u8; 12];
    r.read_exact(&mut head).ok()?;
    let byte = |r: &mut BufReader<std::fs::File>| -> Option<u8> {
        let mut b = [0u8; 1];
        r.read_exact(&mut b).ok().map(|_| b[0])
    };
    if head.starts_with(b"GIF87a") || head.starts_with(b"GIF89a") {
        // The screen descriptor: 7 bytes (6 in `head` after the signature), its colour table.
        let (sw, sh) = (u16::from_le_bytes([head[6], head[7]]), u16::from_le_bytes([head[8], head[9]]));
        r.seek(SeekFrom::Start(10)).ok()?;
        let flags = byte(&mut r)?;
        r.seek_relative(2).ok()?;
        if flags & 0x80 != 0 {
            r.seek_relative(3 * (1i64 << ((flags & 7) + 1))).ok()?;
        }
        let skip_blocks = |r: &mut BufReader<std::fs::File>| -> Option<()> {
            loop {
                let mut n = [0u8; 1];
                r.read_exact(&mut n).ok()?;
                if n[0] == 0 {
                    return Some(());
                }
                r.seek_relative(n[0] as i64).ok()?;
            }
        };
        let mut frames = 0u64;
        loop {
            match byte(&mut r) {
                Some(0x21) => {
                    // Only the extensions GIF has: another one stops a decoder that then
                    // tries it again for ever (round 2 of the 0.5 review).
                    let label = byte(&mut r)?;
                    if !matches!(label, 0x01 | 0xF9 | 0xFE | 0xFF) {
                        return None;
                    }
                    // A graphic control block is 4 bytes and ends there (another size stops
                    // the decoder the same way: round 3).
                    if label == 0xF9 {
                        let mut g = [0u8; 6];
                        r.read_exact(&mut g).ok()?;
                        if g[0] != 4 || g[5] != 0 {
                            return None;
                        }
                        continue;
                    }
                    skip_blocks(&mut r)?;
                }
                Some(0x2C) => {
                    let mut d = [0u8; 9];
                    r.read_exact(&mut d).ok()?;
                    // Within the screen: a frame bigger than it is allocated whole by the
                    // decoder (65535x65535 in a 1x1 picture: 17 GB, round 3).
                    let (x, y, fw, fh) = (u16::from_le_bytes([d[0], d[1]]) as u32, u16::from_le_bytes([d[2], d[3]]) as u32, u16::from_le_bytes([d[4], d[5]]) as u32, u16::from_le_bytes([d[6], d[7]]) as u32);
                    if x + fw > sw as u32 || y + fh > sh as u32 {
                        return None;
                    }
                    if d[8] & 0x80 != 0 {
                        r.seek_relative(3 * (1i64 << ((d[8] & 7) + 1))).ok()?;
                    }
                    // The LZW code size a decoder takes (1 to 11; others stop it for ever).
                    if !(1..=11).contains(&byte(&mut r)?) {
                        return None;
                    }
                    skip_blocks(&mut r)?;
                    frames += 1;
                    if frames > MAX_FRAMES {
                        return None;
                    }
                }
                // Its end: only a whole file counts; anything else is not shown as a picture.
                Some(0x3B) => return (frames > 0).then_some(frames),
                _ => return None,
            }
        }
    }
    if head.starts_with(b"RIFF") && &head[8..12] == b"WEBP" {
        // Each picture's own size (its VP8 or VP8L header) must be the canvas's, or its
        // animation frame's: a 1x1 canvas over a 16383x16383 picture was decoded whole by GPUI
        // (about 400 MB) before it was refused (round 4 of the 0.5 review).
        fn u24(b: &[u8]) -> u32 {
            b[0] as u32 | (b[1] as u32) << 8 | (b[2] as u32) << 16
        }
        // A bitstream chunk's size: VP8 (lossy) or VP8L (lossless).
        fn dims(kind: &[u8], p: &[u8]) -> Option<(u32, u32)> {
            match kind {
                b"VP8 " if p.len() >= 10 && p[3..6] == [0x9d, 0x01, 0x2a] => Some((u16::from_le_bytes([p[6], p[7]]) as u32 & 0x3fff, u16::from_le_bytes([p[8], p[9]]) as u32 & 0x3fff)),
                b"VP8L" if p.len() >= 5 && p[0] == 0x2f => {
                    let b = u32::from_le_bytes([p[1], p[2], p[3], p[4]]);
                    Some(((b & 0x3fff) + 1, ((b >> 14) & 0x3fff) + 1))
                }
                _ => None,
            }
        }
        let chunk = |r: &mut BufReader<std::fs::File>| -> Option<([u8; 4], u32)> {
            let mut c = [0u8; 8];
            r.read_exact(&mut c).ok()?;
            Some(([c[0], c[1], c[2], c[3]], u32::from_le_bytes([c[4], c[5], c[6], c[7]])))
        };
        let mut canvas: Option<(u32, u32)> = None;
        let mut frames = 0u64;
        let mut first = true;
        while let Some((kind, size)) = chunk(&mut r) {
            // VP8X first and only once: a decoder takes the first one's canvas (a second one
            // here let a 16383x16383 picture pass for a 1x1 canvas, round 5 of the review).
            if &kind == b"VP8X" && (!first || canvas.is_some()) {
                return None;
            }
            first = false;
            let padded = size as i64 + (size & 1) as i64;
            match &kind {
                b"VP8X" => {
                    let mut p = [0u8; 10];
                    r.read_exact(&mut p).ok()?;
                    canvas = Some((u24(&p[4..7]) + 1, u24(&p[7..10]) + 1));
                    r.seek_relative(padded - 10).ok()?;
                }
                // A lossless picture is no picture of ours to show: its decoder allocates by its
                // Huffman groups, up to about 1.3 GB for a 1x1 one (round 6 of the review).
                b"VP8L" => return None,
                b"ALPH" => {
                    let mut b = [0u8; 1];
                    r.read_exact(&mut b).ok()?;
                    // Its alpha compressed losslessly: the same decoder.
                    if b[0] & 3 == 1 {
                        return None;
                    }
                    r.seek_relative(padded - 1).ok()?;
                }
                b"VP8 " => {
                    let mut p = [0u8; 10];
                    let n = (size as usize).min(10);
                    r.read_exact(&mut p[..n]).ok()?;
                    let d = dims(&kind, &p[..n])?;
                    if canvas.is_some_and(|c| c != d) {
                        return None;
                    }
                    r.seek_relative(padded - n as i64).ok()?;
                }
                b"ANMF" => {
                    frames += 1;
                    let (cw, ch) = canvas?;
                    if size < 16 {
                        return None;
                    }
                    let mut h = [0u8; 16];
                    r.read_exact(&mut h).ok()?;
                    let (x, y, fw, fh) = (u24(&h[0..3]) * 2, u24(&h[3..6]) * 2, u24(&h[6..9]) + 1, u24(&h[9..12]) + 1);
                    if x + fw > cw || y + fh > ch {
                        return None;
                    }
                    // Its own chunks: the picture's size must be the frame's.
                    let mut left = size as i64 - 16;
                    while left >= 8 {
                        let (k, sz) = chunk(&mut r)?;
                        let pad = sz as i64 + (sz & 1) as i64;
                        left -= 8 + pad;
                        // Its chunks within it, or it is no picture of ours.
                        if left < 0 {
                            return None;
                        }
                        if &k == b"VP8L" {
                            return None;
                        }
                        if &k == b"ALPH" {
                            let mut b = [0u8; 1];
                            r.read_exact(&mut b).ok()?;
                            if b[0] & 3 == 1 {
                                return None;
                            }
                            r.seek_relative(pad - 1).ok()?;
                            continue;
                        }
                        if &k == b"VP8 " || &k == b"VP8L" {
                            let mut p = [0u8; 10];
                            let n = (sz as usize).min(10);
                            r.read_exact(&mut p[..n]).ok()?;
                            if dims(&k, &p[..n])? != (fw, fh) {
                                return None;
                            }
                            r.seek_relative(pad - n as i64).ok()?;
                        } else {
                            r.seek_relative(pad).ok()?;
                        }
                    }
                    r.seek_relative(left.max(0) + (size & 1) as i64).ok()?;
                }
                _ => r.seek_relative(padded).ok()?,
            }
            if frames > MAX_FRAMES {
                return None;
            }
        }
        return Some(frames.max(1));
    }
    None
}

/// Said for a file whose id came with two different files.
pub const CLASH: &str = "two different files came with this id: not downloaded";

/// Whether the name alone says it can run something.
pub fn dangerous_name(name: &str) -> bool {
    let n = safe_name(name).to_ascii_lowercase();
    let ext = n.rsplit_once('.').map(|(_, e)| e).unwrap_or("");
    DANGEROUS.contains(&ext)
}

/// A file here: its name and what is inside (`path`).
pub fn assess(name: &str, path: &Path) -> Assessment {
    // STREAMER_DEBUG_NO_SNIFF: by the name only (the spoiled variant).
    if std::env::var_os("STREAMER_DEBUG_NO_SNIFF").is_some() {
        return Assessment { dangerous: dangerous_name(name), mismatch: false };
    }
    let inside = sniff(path);
    let picture = mime_of(&safe_name(name)).starts_with("image/");
    Assessment { dangerous: dangerous_name(name) || inside == Sniff::Program, mismatch: picture && inside != Sniff::Image }
}

/// Marks a downloaded file as from the internet (its Zone.Identifier stream, as browsers do):
/// Windows, SmartScreen and Office then treat it so. STREAMER_DEBUG_NO_MOTW: not (spoiled).
pub fn mark_from_internet(path: &Path) {
    if std::env::var_os("STREAMER_DEBUG_NO_MOTW").is_some() {
        return;
    }
    #[cfg(windows)]
    {
        let mut ads = path.as_os_str().to_owned();
        ads.push(":Zone.Identifier");
        if let Err(e) = std::fs::write(std::path::PathBuf::from(ads), "[ZoneTransfer]\r\nZoneId=3\r\n") {
            eprintln!("chat: the file not marked as from the internet: {e}");
        }
    }
    #[cfg(not(windows))]
    let _ = path;
}

/// Where a file named `name` is kept in `dir` while it comes: one of its own for each file, the
/// same in every run.
fn part_path(dir: &Path, name: &str, file: &FileKey) -> PathBuf {
    let of = crate::hex(&Sha256::digest(file.to_string())[..8]);
    dir.join(format!("{}.{of}.part", safe_name(name)))
}

/// `dir\name`, or `dir\name (1).ext` and so on when taken.
fn unique(dir: &Path, name: &str) -> PathBuf {
    let p = dir.join(name);
    if !p.exists() {
        return p;
    }
    let (stem, ext) = match name.rsplit_once('.') {
        Some((a, b)) if !a.is_empty() => (a.to_string(), format!(".{b}")),
        _ => (name.to_string(), String::new()),
    };
    (1..).map(|i| dir.join(format!("{stem} ({i}){ext}"))).find(|p| !p.exists()).unwrap()
}

/// A file's name as its message carries it: at most 200 characters, its ending kept (without it a
/// picture with a long name came as a file of no known kind).
pub(crate) fn short_name(name: &str) -> String {
    const MAX: usize = 200;
    if name.chars().count() <= MAX {
        return name.into();
    }
    let ending = name.rfind('.').map(|i| &name[i..]).filter(|e| e.chars().count() <= 20).unwrap_or("");
    name.chars().take(MAX - ending.chars().count()).chain(ending.chars()).collect()
}

/// A guess of the type from the name (for showing pictures; never for opening anything).
pub fn mime_of(name: &str) -> &'static str {
    match name.rsplit('.').next().unwrap_or("").to_ascii_lowercase().as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "bmp" => "image/bmp",
        "txt" | "log" => "text/plain",
        "zip" => "application/zip",
        "pdf" => "application/pdf",
        "mp4" => "video/mp4",
        _ => "application/octet-stream",
    }
}

fn sha256_file(path: &Path) -> std::io::Result<String> {
    let mut f = std::fs::File::open(path)?;
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(crate::hex(&h.finalize()))
}

pub(crate) fn piece(xfer: u64, offset: u64, data: &[u8]) -> Vec<u8> {
    let mut v = Vec::with_capacity(HEADER + data.len());
    v.extend_from_slice(&xfer.to_le_bytes());
    v.extend_from_slice(&offset.to_le_bytes());
    v.extend_from_slice(data);
    v
}

pub(crate) fn new_xfer() -> u64 {
    let mut b = [0u8; 8];
    getrandom::getrandom(&mut b).expect("system random");
    u64::from_le_bytes(b) | 1
}

impl Engine {
    /// Where downloads go and what carries the pieces.
    pub fn attach_files(&self, link: Arc<dyn DataLink>, dir: PathBuf) {
        self.files.set_link(link);
        *self.files.dir.lock().unwrap() = Some(dir);
    }

    /// Limits while streaming, watching or in voice (bytes a second, 0: none): `up` for all our
    /// uploads together, `down` for each download (asked of its sender).
    pub fn set_file_caps(&self, up: u64, down: u64) {
        let changed = {
            let mut c = self.files.caps.lock().unwrap();
            let changed = c.1 != down;
            *c = (up, down);
            changed
        };
        if changed {
            self.retell_down_caps();
        }
    }

    /// The limit to ask of a download's sender now (a file of `size` bytes).
    fn down_cap(&self, file: &FileKey, size: u64) -> u64 {
        if no_caps() || self.files.small(size) || self.files.forced.lock().unwrap().contains(file) {
            0
        } else {
            self.files.caps.lock().unwrap().1
        }
    }

    fn retell_down_caps(&self) {
        let mut tell = vec![];
        {
            let mut downs = self.files.downs.lock().unwrap();
            for (id, d) in downs.iter_mut() {
                let want = self.down_cap(id, d.file.size);
                if let (Some(p), true) = (d.peer, d.asked != want) {
                    d.asked = want;
                    tell.push((p, d.xfer, want));
                }
            }
        }
        for (p, xfer, rate) in tell {
            self.send_frame(p, &crate::engine::frame_frate(xfer, rate));
        }
    }

    /// Tests only: files up to n bytes go at full speed (instead of FULL_SPEED_UP_TO).
    #[cfg(test)]
    fn set_full_speed_up_to(&self, bytes: u64) {
        self.files.full_up_to.store(bytes.saturating_add(1), Ordering::SeqCst);
    }

    /// Tests only: another burst budget (instead of `BURST_BUDGET`).
    #[cfg(test)]
    fn set_burst_budget(&self, bytes: u64) {
        self.files.burst.budget.store(bytes.saturating_add(1), Ordering::SeqCst);
    }

    /// A file sent and taken at full speed, limits or not (the user's "full speed").
    pub fn force_file(&self, file: &FileKey) {
        self.files.forced.lock().unwrap().insert(file.clone());
        self.retell_down_caps();
        self.tell_file(file);
    }

    /// Whether our upload of a file is held under a limit now.
    pub fn upload_limited(&self, file: &FileKey) -> bool {
        self.files.ups.lock().unwrap().values().any(|u| u.file == *file && u.limited.load(Ordering::SeqCst))
    }

    /// Shares files (with `text`, which may be empty) in chat `conv`: each is hashed here
    /// (this takes a moment for a big one), kept where it is, and its reference sent.
    pub fn share(&self, conv: &str, text: &str, paths: &[PathBuf]) -> Result<Message, SendError> {
        let me = self.my_key().to_string();
        let mut refs = vec![];
        let mut locals = vec![];
        for p in paths.iter().take(crate::model::MAX_FILES) {
            let meta = std::fs::metadata(p).map_err(|e| SendError::Store(format!("{}: {e}", p.display())))?;
            if !meta.is_file() {
                return Err(SendError::Store(format!("{}: not a file", p.display())));
            }
            let sha256 = sha256_file(p).map_err(|e| SendError::Store(e.to_string()))?;
            let name = p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| "file".into());
            let file_id = random_hex(16);
            locals.push(LocalFile { file: FileKey { id: file_id.clone(), owner: me.clone() }, path: p.clone(), conv: conv.into(), size: meta.len(), mine: true });
            refs.push(FileRef { file_id, sha256, mime: mime_of(&name).into(), name: short_name(&name), size: meta.len(), owner: me.clone(), thumb: None });
        }
        self.write(|s| locals.iter().try_for_each(|l| s.set_local(l))).map_err(SendError::Store)?;
        // Not sent: they are not shared, and nothing would ever remove them.
        self.send_full(conv, text, None, vec![], refs, false).inspect_err(|_| {
            let _ = self.write(|s| locals.iter().try_for_each(|l| s.drop_local(&l.file)));
        })
    }

    /// How a file stands here.
    pub fn file_state(&self, file: &FileKey) -> FileState {
        if let Some(d) = self.files.downs.lock().unwrap().get(file) {
            return d.state.clone();
        }
        let local = self.read(|s| s.local(file)).ok().flatten();
        if !local.as_ref().is_some_and(|l| l.mine) && self.id_clash(file) {
            return FileState::Failed { why: CLASH.into() };
        }
        match local {
            Some(l) if l.path.exists() => FileState::Done { path: l.path },
            _ => FileState::Remote,
        }
    }

    /// Its owner sent two different files under this id (`ChatStore::file_clash`).
    fn id_clash(&self, file: &FileKey) -> bool {
        self.read(|s| s.file_clash(file)).unwrap_or(true)
    }

    /// Downloads a file (from where its part stopped, if there is one). Its owner offline:
    /// it waits and starts when they come.
    pub fn download(&self, file: &FileKey) -> Result<(), String> {
        if self.id_clash(file) {
            return Err(CLASH.into());
        }
        if matches!(self.file_state(file), FileState::Done { .. }) {
            return Ok(());
        }
        let msg = self.read(|s| s.file_message(file))?.ok_or("no such file")?;
        let shared = msg.files.into_iter().find(|f| f.file_id == file.id).ok_or("no such file")?;
        let dir = self.files.dir.lock().unwrap().clone().ok_or("no downloads folder")?;
        #[cfg(test)]
        if let Some(d) = self.files.down_start_slow.get() {
            std::thread::sleep(*d);
        }
        let old_io = {
            let downs = self.files.downs.lock().unwrap();
            if downs.get(file).is_some_and(|d| matches!(d.state, FileState::Downloading { .. } | FileState::Waiting { .. })) {
                return Ok(());
            }
            // Taken under `downs`, so this and the check above are one step for two askers.
            if !self.files.starting.lock().unwrap().insert(file.clone()) {
                return Ok(());
            }
            downs.get(file).map(|d| d.io.clone())
        };
        struct Starting<'a>(&'a Files, FileKey);
        impl Drop for Starting<'_> {
            fn drop(&mut self) {
                self.0.starting.lock().unwrap().remove(&self.1);
            }
        }
        let _starting = Starting(&self.files, file.clone());
        // It may have ended between the first look and the mark: then it is here.
        if matches!(self.file_state(file), FileState::Done { .. }) {
            return Ok(());
        }
        // A failed or cancelled one may still be writing its last piece or its buffer (out of
        // `downs`): that ends first, so the part's length read below is all of it.
        if let Some(io) = old_io {
            drop(io.lock().unwrap_or_else(|e| e.into_inner()));
        }
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        let part = part_path(&dir, &shared.name, file);
        // One begun by a version before 0.6.0-beta.7, which named it by the id alone.
        let old = dir.join(format!("{}.{}.part", safe_name(&shared.name), file.short()));
        if !part.exists() && old.exists() {
            let _ = std::fs::rename(&old, &part);
        }
        // What is there already counts (hashed again: the hash runs over the whole file).
        let mut received = std::fs::metadata(&part).map(|m| m.len()).unwrap_or(0);
        if received > shared.size || std::env::var_os("STREAMER_DEBUG_CHAT_NO_RESUME").is_some() {
            received = 0;
        }
        let mut hasher = Sha256::new();
        if received > 0 {
            let mut f = std::fs::File::open(&part).map_err(|e| e.to_string())?;
            let mut left = received;
            let mut buf = vec![0u8; 1 << 20];
            while left > 0 {
                let n = f.read(&mut buf[..(left.min(1 << 20)) as usize]).map_err(|e| e.to_string())?;
                if n == 0 {
                    break;
                }
                hasher.update(&buf[..n]);
                left -= n as u64;
            }
        }
        let mut out = std::fs::OpenOptions::new().create(true).write(true).truncate(false).open(&part).map_err(|e| e.to_string())?;
        out.set_len(received).map_err(|e| e.to_string())?;
        out.seek(SeekFrom::Start(received)).map_err(|e| e.to_string())?;
        let d = Down { file: shared, conv: msg.conv, peer: None, xfer: 0, part, io: Arc::new(Mutex::new(DownIo { out: Some(std::io::BufWriter::with_capacity(1 << 20, out)), hasher })), received, state: FileState::Waiting { received }, told: Instant::now(), since: (Instant::now(), received), asked: 0, retry_at: None, without: HashSet::new(), needs_direct: false };
        let whole = received == d.file.size;
        let io = d.io.clone();
        self.files.downs.lock().unwrap().insert(file.clone(), d);
        // In `downs` now (a second ask sees it there): the mark goes, so it does not take away
        // the one `finish` sets for itself if the file comes before this returns.
        drop(_starting);
        // Nothing left to ask for (an empty file, or a part already whole: its owner would send
        // nothing, and only a piece finished it; it waited for good, review 2026-12-02).
        if whole {
            self.finish(file, &io);
        } else {
            self.request(file);
        }
        Ok(())
    }

    /// Takes over the downloads that `old`, this room's engine before it was joined again, had
    /// running or waiting: each goes on here from where its part stopped (its owner back, it
    /// went back to "Download" and waited for a press). Hashes the parts: seconds per GB.
    pub fn take_downloads(&self, old: &Engine) {
        let downs = std::mem::take(&mut *old.files.downs.lock().unwrap());
        let forced = std::mem::take(&mut *old.files.forced.lock().unwrap());
        for (id, d) in downs {
            if !matches!(d.state, FileState::Downloading { .. } | FileState::Waiting { .. }) {
                continue;
            }
            // Its part file closes first, all of it on the disk: opened again here.
            let out = d.io.lock().unwrap_or_else(|e| e.into_inner()).out.take();
            if let Some(Err(e)) = out.map(|mut o| o.flush()) {
                eprintln!("chat: the part of file {} not written whole: {e}", id.short());
            }
            if forced.contains(&id) {
                self.files.forced.lock().unwrap().insert(id.clone());
            }
            if let Err(e) = self.download(&id) {
                eprintln!("chat: file {} does not go on: {e}", id.short());
            }
        }
    }

    /// Asks the owner of a waiting download for the rest, if they are online.
    fn request(&self, file: &FileKey) {
        let (owner, size, without) = match self.files.downs.lock().unwrap().get(file) {
            Some(d) => (d.file.owner.clone(), d.file.size, d.without.clone()),
            None => return,
        };
        // Of its owner's devices first one the file may come from as it is (their PC reached
        // directly before their phone on the relay).
        let theirs = self.proven().into_iter().filter(|(p, k, _)| *k == owner && !without.contains(p)).map(|(p, _, _)| p);
        let Some(peer) = theirs.min_by_key(|p| !self.fits(*p, size)) else {
            self.tell_file(file);
            return;
        };
        let (xfer, offset, stop_old, rate) = {
            let max = self.max_file(peer);
            let mut downs = self.files.downs.lock().unwrap();
            let Some(d) = downs.get_mut(file) else { return };
            d.needs_direct = max.is_some_and(|m| d.file.size > m);
            if d.needs_direct {
                drop(downs);
                eprintln!("chat: file {} is too big for the relay; it waits for a direct connection", file.short());
                self.tell_file(file);
                return;
            }
            // Asked again while a request runs (a retry and the owner's return at once): the
            // old one stops (sent below, out of the lock), or it went on to its end into
            // nothing and held a place there.
            let stop_old = d.peer.map(|old| (old, d.xfer));
            d.retry_at = None;
            d.xfer = new_xfer();
            d.peer = Some(peer);
            d.since = (Instant::now(), d.received);
            d.asked = self.down_cap(file, d.file.size);
            d.state = FileState::Downloading { received: d.received, size: d.file.size, bps: 0, limited: d.asked > 0 };
            // Tests only: STREAMER_DEBUG_CHAT_NO_RESUME: asked from the start again (the spoiled
            // variant: the pieces then never fit what is here).
            (d.xfer, if std::env::var_os("STREAMER_DEBUG_CHAT_NO_RESUME").is_some() { 0 } else { d.received }, stop_old, d.asked)
        };
        if let Some((old, x)) = stop_old {
            self.send_frame(old, &crate::engine::frame_fstop(x));
        }
        eprintln!("chat: asking for file {} from byte {offset}{}", file.short(), if rate > 0 { format!(", at most {} KB/s", rate / 1024) } else { String::new() });
        self.send_frame(peer, &crate::engine::frame_fget(file, &file.owner, xfer, offset, rate));
        self.tell_file(file);
    }

    /// Whether a file of `size` may go to or from `peer` now.
    fn fits(&self, peer: PeerId, size: u64) -> bool {
        self.max_file(peer).is_none_or(|m| size <= m)
    }

    /// The largest file that may go to or from `peer` now (`DataLink::max_file`).
    pub(crate) fn max_file(&self, peer: PeerId) -> Option<u64> {
        let link = self.files.link.lock().unwrap().clone();
        link.and_then(|l| l.max_file(peer))
    }

    /// Whether messages may go to `peer` now (`DataLink::chat`).
    pub(crate) fn chat_goes(&self, peer: PeerId) -> bool {
        let link = self.files.link.lock().unwrap().clone();
        link.is_none_or(|l| l.chat(peer))
    }

    /// Whether a waiting download waits for a direct connection with its owner: it is too big
    /// for the relay the pair is on.
    pub fn needs_direct(&self, file: &FileKey) -> bool {
        self.files.downs.lock().unwrap().get(file).is_some_and(|d| d.needs_direct && matches!(d.state, FileState::Waiting { .. }))
    }

    /// Stops a download and removes its part.
    pub fn cancel_download(&self, file: &FileKey) {
        let d = {
            let mut downs = self.files.downs.lock().unwrap();
            let d = downs.remove(file);
            // Marked as starting until its part file is gone (taken under `downs`, as
            // `download` and `finish` do): a "Download" meanwhile does not open that file.
            if d.is_some() {
                self.files.starting.lock().unwrap().insert(file.clone());
            }
            d
        };
        struct Cancelling<'a>(&'a Files, FileKey);
        impl Drop for Cancelling<'_> {
            fn drop(&mut self) {
                self.0.starting.lock().unwrap().remove(&self.1);
            }
        }
        if let Some(d) = d {
            let _cancelling = Cancelling(&self.files, file.clone());
            if let Some(p) = d.peer {
                self.send_frame(p, &crate::engine::frame_fstop(d.xfer));
            }
            // A piece being written now ends first (called off the UI thread), and the part
            // file closes here: removed at once, so a "Download" right after opens a new one
            // (a file still open is only marked for removal on some file systems).
            let part = d.part.clone();
            if let Ok(mut io) = d.io.lock() {
                io.out = None;
            }
            drop(d);
            let _ = std::fs::remove_file(&part);
            self.tell_file(file);
        }
    }

    fn tell_file(&self, file: &FileKey) {
        (self.events)(Event::File { file: file.clone(), state: self.file_state(file) });
    }

    pub(crate) fn on_frate(&self, peer: PeerId, xfer: u64, rate: u64) {
        if self.to_file_page(|| FileCall::Rate { peer, xfer, rate }) {
            return;
        }
        if let Some(u) = self.files.ups.lock().unwrap().get(&xfer).filter(|u| u.peer == peer) {
            u.recv.store(rate, Ordering::SeqCst);
        }
    }

    /// Which file the member with `key` means by `id`: ours, as a file is asked of its owner; from
    /// another device of ours it may be anyone's (`owner`). None: there is no such file here.
    fn file_asked_for(&self, key: &str, id: &str, owner: Option<String>) -> Option<FileKey> {
        let of = |owner: String| FileKey { id: id.into(), owner };
        let ours = of(self.my_key().into());
        if key != self.my_key() {
            return Some(ours);
        }
        if let Some(owner) = owner {
            return Some(of(owner));
        }
        // One older than 0.6.0-beta.7 does not say whose.
        let known = self.read(|s| s.file_message(&ours)).ok().flatten().is_some();
        if known { Some(ours) } else { self.read(|s| s.first_owner(id)).ok().flatten().map(of) }
    }

    /// A member asked us for a file.
    pub(crate) fn on_fget(&self, peer: PeerId, key: &str, id: &str, owner: Option<String>, xfer: u64, offset: u64, rate: u64) {
        let Some(file) = self.file_asked_for(key, id, owner) else {
            self.send_frame(peer, &crate::engine::frame_ferr(xfer, NOT_THERE[0]));
            return;
        };
        if self.files.page.get().is_some() {
            if let Some(why) = self.page_file_refused(key, &file) {
                self.send_frame(peer, &crate::engine::frame_ferr(xfer, why));
            } else {
                self.to_file_page(|| FileCall::Get { peer, file: file.clone(), xfer, offset, rate });
            }
            return;
        }
        let local = self.read(|s| s.local(&file)).ok().flatten();
        let why = match &local {
            None => Some(NOT_THERE[0]),
            Some(l) if !self.allowed_conv(&l.conv, key) => Some("not yours to have"),
            Some(l) if std::fs::metadata(&l.path).map(|m| m.len()).ok() != Some(l.size) => Some(NOT_THERE[1]),
            Some(l) if offset > l.size => Some("bad offset"),
            Some(l) if self.max_file(peer).is_some_and(|m| l.size > m) => Some(RELAY),
            _ => None,
        };
        let link = self.files.link.lock().unwrap().clone();
        let (Some(l), None, Some(link)) = (local, why, link) else {
            self.send_frame(peer, &crate::engine::frame_ferr(xfer, why.unwrap_or("no files here")));
            return;
        };
        // Bounded: a member asking again and again started a thread (and an open file) each
        // time, and a repeated transfer number left the old one running (review 2026-12-02).
        {
            let ups = self.files.ups.lock().unwrap();
            let busy = if ups.contains_key(&xfer) {
                Some("already sending that")
            } else if ups.values().filter(|u| u.peer == peer).count() >= MAX_UPS_PER_PEER || ups.len() >= MAX_UPS {
                Some(BUSY)
            } else {
                None
            };
            if let Some(why) = busy {
                drop(ups);
                self.send_frame(peer, &crate::engine::frame_ferr(xfer, why));
                return;
            }
        }
        let stop = Arc::new(AtomicBool::new(false));
        let (recv, limited) = (Arc::new(AtomicU64::new(rate)), Arc::new(AtomicBool::new(false)));
        self.files.ups.lock().unwrap().insert(xfer, Up { peer, file: file.clone(), stop: stop.clone(), recv: recv.clone(), limited: limited.clone() });
        let events = self.events.clone();
        // What this upload may send now: the asker's limit, ours (shared by our limited uploads,
        // none for a file sent at full speed), whichever is less.
        let (caps, forced, fid, is_small) = (self.files.caps.clone(), self.files.forced.clone(), file.clone(), self.files.small(l.size));
        // A small file past our limit only while the shared burst budget lasts.
        let (burst, burst2) = (self.files.burst.clone(), self.files.burst.clone());
        let past_limit = std::sync::Arc::new(AtomicBool::new(false));
        let past_limit2 = past_limit.clone();
        let rate_now = move |active: u64| -> (u64, bool) {
            let free = no_caps() || forced.lock().unwrap().contains(&fid);
            // Only while a limit of ours is on: with none, nothing is spent.
            let burst_now = !free && is_small && caps.lock().unwrap().0 > 0 && burst.left();
            past_limit.store(burst_now, Ordering::SeqCst);
            let own = if free || burst_now { 0 } else { caps.lock().unwrap().0 / active.max(1) };
            let r = recv.load(Ordering::SeqCst);
            let limited = own > 0 || r > 0;
            ([own, r].into_iter().filter(|x| *x > 0).min().unwrap_or(0), limited)
        };
        let (ups_live, ups, short) = (self.files.ups_live.clone(), self.files.ups.clone(), self.files.short.clone());
        eprintln!("chat: sending file {} to {peer} from byte {offset}", file.short());
        let ups_gone = self.files.ups.clone();
        // Pieces sealed once the link has the post-quantum layer.
        #[cfg(pq)]
        let seal = self.seal.clone();
        #[cfg(pq)]
        let wrap = move |v: Vec<u8>| seal.seal_data(peer, v);
        #[cfg(not(pq))]
        let wrap = |v: Vec<u8>| v;
        let started = std::thread::Builder::new()
            .name("chat-upload".into())
            .spawn(move || {
                ups_live.fetch_add(1, Ordering::SeqCst);
                let sent = upload(&*link, peer, xfer, &l.path, offset, l.size, &wrap, &|| {
                    let (r, lim) = rate_now(ups_live.load(Ordering::SeqCst));
                    limited.store(lim, Ordering::SeqCst);
                    r
                }, &|n| {
                    if past_limit2.load(Ordering::SeqCst) {
                        burst2.spent(n);
                    }
                }, &stop, &|sent| events(Event::Upload { file: file.clone(), peer, sent, size: l.size }));
                ups_live.fetch_sub(1, Ordering::SeqCst);
                // Over: no longer held under a limit (the "full speed" button stayed on a file
                // already sent, 2026-12-01).
                limited.store(false, Ordering::SeqCst);
                if sent < l.size && !stop.load(Ordering::SeqCst) && link.buffered(peer).is_some() {
                    short.lock().unwrap().push((peer, xfer));
                }
                {
                    let mut u = ups.lock().unwrap();
                    if u.get(&xfer).is_some_and(|x| Arc::ptr_eq(&x.stop, &stop)) {
                        u.remove(&xfer);
                    }
                }
                eprintln!("chat: file {} to {peer}: {} of {} bytes sent", file.short(), sent, l.size);
            });
        if started.is_err() {
            ups_gone.lock().unwrap().remove(&xfer);
            self.send_frame(peer, &crate::engine::frame_ferr(xfer, BUSY));
        }
    }

    pub(crate) fn on_fstop(&self, peer: PeerId, xfer: u64) {
        if self.to_file_page(|| FileCall::Stop { peer, xfer }) {
            return;
        }
        let mut ups = self.files.ups.lock().unwrap();
        if ups.get(&xfer).is_some_and(|u| u.peer == peer) {
            if let Some(u) = ups.remove(&xfer) {
                u.stop.store(true, Ordering::SeqCst);
            }
        }
    }

    pub(crate) fn on_ferr(&self, peer: PeerId, xfer: u64, why: &str) {
        if self.to_file_page(|| FileCall::Refused { peer, xfer, why: why.into() }) {
            return;
        }
        let here = self.proven();
        let (id, close) = {
            let mut downs = self.files.downs.lock().unwrap();
            let Some((id, d)) = downs.iter_mut().find(|(_, d)| d.xfer == xfer && d.peer == Some(peer)) else { return };
            d.peer = None;
            d.without.insert(peer);
            if NOT_THERE.contains(&why) && here.iter().any(|(p, k, _)| *k == d.file.owner && !d.without.contains(p)) {
                // Another device of its owner's may have it (a file shared from their PC, asked
                // of their phone).
                let id = id.clone();
                d.state = FileState::Waiting { received: d.received };
                drop(downs);
                return self.request(&id);
            }
            if why == BUSY || why == RELAY {
                d.without.remove(&peer);
                // Its owner sends many others now: this one waits its turn (pictures from a
                // message of ten to a room of four were failed for good, review 2026-12-02).
                d.state = FileState::Waiting { received: d.received };
                d.needs_direct = why == RELAY;
                d.retry_at = Some(Instant::now() + if why == RELAY { RELAY_WAIT } else { BUSY_WAIT });
                (id.clone(), None)
            } else {
                // Their words, one line (no control characters: round 2 of the 0.5 review).
                d.state = FileState::Failed { why: why.chars().take(100).map(|c| if c.is_control() { ' ' } else { c }).collect() };
                (id.clone(), Some(d.io.clone()))
            }
        };
        // Failed: its part file and buffer are let go of (a new download opens it again); out
        // of the `downs` lock (the flush waits for the disk).
        if let Some(io) = close {
            if let Some(mut o) = io.lock().unwrap().out.take() {
                let _ = o.flush();
            }
        }
        eprintln!("chat: file {} refused: {}", id.short(), why.chars().take(100).map(|c| if c.is_control() { '?' } else { c }).collect::<String>());
        self.tell_file(&id);
    }

    /// A piece from `peer`'s files channel.
    pub fn on_data(&self, peer: PeerId, data: &[u8]) {
        // Opened first when the link has the post-quantum layer (a piece that does not open goes).
        #[cfg(pq)]
        let opened = match self.seal.open_data(peer, data) {
            Some(d) => d,
            None => return,
        };
        #[cfg(pq)]
        let data: &[u8] = &opened;
        if data.len() < HEADER {
            return;
        }
        let xfer = u64::from_le_bytes(data[..8].try_into().unwrap());
        let offset = u64::from_le_bytes(data[8..16].try_into().unwrap());
        let body = &data[HEADER..];
        let mut done = None;
        let mut tell = None;
        let mut stop = vec![];
        let mut downs = self.files.downs.lock().unwrap();
        let Some((id, d)) = downs.iter_mut().find(|(_, d)| d.xfer == xfer && d.peer == Some(peer)) else { return };
        // Only the next bytes, in order (an old request's pieces are left).
        if offset != d.received || d.received + body.len() as u64 > d.file.size {
            return;
        }
        // Taken now (the next piece must follow it); written below, out of the `downs` lock.
        // The part file's lock is taken before that one is let go, so pieces are written in the
        // order they were taken (it waits only when another link's piece of this same download
        // is being written: the download asked anew elsewhere meanwhile).
        let (id, io) = (id.clone(), d.io.clone());
        let mut w = io.lock().unwrap();
        d.received += body.len() as u64;
        let el = d.since.0.elapsed().as_secs_f64().max(0.001);
        d.state = FileState::Downloading { received: d.received, size: d.file.size, bps: ((d.received - d.since.1) as f64 / el) as u64, limited: d.asked > 0 };
        if d.received == d.file.size {
            done = Some(id.clone());
        } else if d.told.elapsed() >= TELL_EVERY {
            d.told = Instant::now();
            tell = Some(id.clone());
        }
        drop(downs);
        #[cfg(test)]
        if let Some(d) = self.files.down_write_slow.get() {
            std::thread::sleep(*d);
        }
        let DownIo { out, hasher } = &mut *w;
        let failed = match out.as_mut() {
            // Failed meanwhile (its part let go of): nothing to write into.
            None => {
                done = None;
                None
            }
            Some(o) => match o.write_all(body) {
                Ok(()) => {
                    hasher.update(body);
                    None
                }
                Err(e) => {
                    // The sender stops (it pushed the whole file on, every piece dropped here),
                    // and the part is let go of (review 2026-12-02).
                    *out = None;
                    Some(e.to_string())
                }
            },
        };
        drop(w);
        if let Some(why) = failed {
            if let Some(d) = self.files.downs.lock().unwrap().get_mut(&id).filter(|d| Arc::ptr_eq(&d.io, &io)) {
                d.state = FileState::Failed { why };
                // Asked anew while the piece was written: that request ends too.
                stop.extend(d.peer.take().filter(|_| d.xfer != xfer).map(|p| (p, d.xfer)));
            }
            stop.push((peer, xfer));
            done = None;
            tell = Some(id.clone());
        }
        for (p, x) in stop {
            self.send_frame(p, &crate::engine::frame_fstop(x));
        }
        if let Some(id) = done {
            self.finish(&id, &io);
        } else if let Some(id) = tell {
            self.tell_file(&id);
        }
    }

    /// All bytes are here: checked against the SHA-256, then the part becomes the file.
    /// Ends the download of `file` whose writer is `io` (not a new one of the same file
    /// started meanwhile: cancelled and asked again while its last piece was written).
    fn finish(&self, file: &FileKey, io: &Arc<Mutex<DownIo>>) {
        let Some(mut d) = ({
            let mut downs = self.files.downs.lock().unwrap();
            if downs.get(file).is_some_and(|d| Arc::ptr_eq(&d.io, io)) {
                // Marked as starting while it ends (out of `downs`, before it is kept as
                // local): a "Download" meanwhile saw nothing and fetched it a second time.
                self.files.starting.lock().unwrap().insert(file.clone());
                downs.remove(file)
            } else {
                None
            }
        }) else {
            return;
        };
        struct Ending<'a>(&'a Files, FileKey);
        impl Drop for Ending<'_> {
            fn drop(&mut self) {
                self.0.starting.lock().unwrap().remove(&self.1);
            }
        }
        let _ending = Ending(&self.files, file.clone());
        let (flushed, got) = {
            let mut io = d.io.lock().unwrap();
            let flushed = io.out.take().map(|mut o| o.flush()).transpose();
            (flushed, crate::hex(&std::mem::take(&mut io.hasher).finalize()))
        };
        let state = if flushed.is_err() {
            FileState::Failed { why: "cannot write".into() }
        } else if got != d.file.sha256 {
            let _ = std::fs::remove_file(&d.part);
            eprintln!("chat: file {} damaged (hash differs); removed", file.short());
            FileState::Failed { why: "damaged on the way (hash differs)".into() }
        } else {
            let dir = d.part.parent().map(Path::to_path_buf).unwrap_or_default();
            let path = unique(&dir, &safe_name(&d.file.name));
            match std::fs::rename(&d.part, &path) {
                Ok(()) => {
                    mark_from_internet(&path);
                    let _ = self.write(|s| s.set_local(&LocalFile { file: file.clone(), path: path.clone(), conv: d.conv.clone(), size: d.file.size, mine: false }));
                    eprintln!("chat: file {} downloaded, hash ok, {} bytes", file.short(), d.file.size);
                    FileState::Done { path }
                }
                Err(e) => FileState::Failed { why: e.to_string() },
            }
        };
        if let FileState::Failed { .. } = state {
            // Kept as failed so the UI can say so (a new download starts over).
            d.state = state.clone();
            self.files.downs.lock().unwrap().insert(file.clone(), d);
        }
        (self.events)(Event::File { file: file.clone(), state });
    }

    /// A link closed: our uploads on it stop; downloads on it wait for the owner's return.
    pub(crate) fn files_link_closed(&self, peer: PeerId) {
        for u in self.files.ups.lock().unwrap().values().filter(|u| u.peer == peer) {
            u.stop.store(true, Ordering::SeqCst);
        }
        self.files.ups.lock().unwrap().retain(|_, u| u.peer != peer);
        let (ids, ios): (Vec<FileKey>, Vec<Arc<Mutex<DownIo>>>) = {
            let mut downs = self.files.downs.lock().unwrap();
            downs
                .iter_mut()
                .filter(|(_, d)| d.peer == Some(peer))
                .map(|(id, d)| {
                    d.peer = None;
                    d.state = FileState::Waiting { received: d.received };
                    (id.clone(), d.io.clone())
                })
                .unzip()
        };
        // Out of the `downs` lock: a flush waits for the disk.
        for io in ios {
            if let Some(o) = io.lock().unwrap().out.as_mut() {
                let _ = o.flush();
            }
        }
        for id in ids {
            eprintln!("chat: file {} interrupted at byte; waiting for its owner", id.short());
            self.tell_file(&id);
        }
    }

    /// Downloads whose owner was busy (`BUSY`) and whose wait is over ask again, and the askers
    /// of our uploads that ended short are told (the engine's tick, every few seconds).
    pub(crate) fn files_retry(&self) {
        let short = std::mem::take(&mut *self.files.short.lock().unwrap());
        for (peer, xfer) in short {
            self.send_frame(peer, &crate::engine::frame_ferr(xfer, NOT_THERE[1]));
        }
        self.files_limits();
        let now = Instant::now();
        let ids: Vec<FileKey> = {
            let mut downs = self.files.downs.lock().unwrap();
            downs
                .iter_mut()
                .filter(|(_, d)| d.retry_at.is_some_and(|t| t <= now) && d.peer.is_none() && matches!(d.state, FileState::Waiting { .. }))
                .map(|(id, d)| {
                    d.retry_at = None;
                    id.clone()
                })
                .collect()
        };
        for id in ids {
            self.request(&id);
        }
    }

    /// The relay's limit changed while a pair is on it (the month's traffic runs out, or starts
    /// over): a download now too big stops and waits, one held that fits now goes on.
    fn files_limits(&self) {
        let peers = self.peers();
        let downs: Vec<(FileKey, u64, String, Option<PeerId>, bool)> = self.files.downs.lock().unwrap().iter().map(|(id, d)| (id.clone(), d.file.size, d.file.owner.clone(), d.peer, d.needs_direct)).collect();
        for (id, size, owner, from, held) in downs {
            let Some(peer) = from.or_else(|| peers.iter().filter(|(_, k, _)| *k == owner).map(|(p, _, _)| *p).min_by_key(|p| !self.fits(*p, size))) else { continue };
            let fits = self.fits(peer, size);
            if from.is_some() && !fits {
                let stopped = {
                    let mut downs = self.files.downs.lock().unwrap();
                    let Some(d) = downs.get_mut(&id).filter(|d| d.peer == from) else { continue };
                    d.peer = None;
                    d.needs_direct = true;
                    d.state = FileState::Waiting { received: d.received };
                    d.xfer
                };
                eprintln!("chat: file {} is too big for the relay now; it waits for a direct connection", id.short());
                self.send_frame(peer, &crate::engine::frame_fstop(stopped));
                self.tell_file(&id);
            } else if from.is_none() && held && fits && self.files.downs.lock().unwrap().get(&id).is_some_and(|d| d.retry_at.is_none()) {
                self.request(&id);
            }
        }
    }

    /// A member was let in (`Engine::admit`): downloads of their files that wait go on.
    pub(crate) fn files_peer_back(&self, key: &str) {
        let ids: Vec<FileKey> = self.files.downs.lock().unwrap().iter().filter(|(_, d)| d.file.owner == key && matches!(d.state, FileState::Waiting { .. })).map(|(id, _)| id.clone()).collect();
        for id in ids {
            self.request(&id);
        }
    }
}

/// Sends a file's bytes from `offset` until done, stopped, or the channel goes; the bytes
/// sent (the offset reached). `sent_now`: told the bytes of each piece as it goes out (the
/// burst budget counts them).
#[allow(clippy::too_many_arguments)]
fn upload(link: &dyn DataLink, peer: PeerId, xfer: u64, path: &Path, offset: u64, size: u64, wrap: &dyn Fn(Vec<u8>) -> Vec<u8>, rate: &dyn Fn() -> u64, sent_now: &dyn Fn(u64), stop: &AtomicBool, progress: &dyn Fn(u64)) -> u64 {
    let Ok(mut f) = std::fs::File::open(path) else { return offset };
    if f.seek(SeekFrom::Start(offset)).is_err() {
        return offset;
    }
    // Tests only: STREAMER_DEBUG_CHAT_FLIP_BYTE: one byte goes out changed (the receiver's
    // hash must catch it).
    let flip = std::env::var_os("STREAMER_DEBUG_CHAT_FLIP_BYTE").is_some();
    let mut buf = vec![0u8; CHUNK];
    let mut sent = offset;
    let mut told = Instant::now();
    // The pace: a bucket of bytes that fills at the rate (at most 100 ms of it at once), so a
    // limit that changes takes effect at once.
    let (mut tokens, mut filled) = (0f64, Instant::now());
    while sent < size && !stop.load(Ordering::SeqCst) {
        match link.buffered(peer) {
            None => break,
            Some(b) if b > HIGH => {
                std::thread::sleep(Duration::from_millis(2));
                continue;
            }
            _ => {}
        }
        let r = rate();
        if r > 0 {
            let now = Instant::now();
            tokens = (tokens + r as f64 * now.duration_since(filled).as_secs_f64()).min(r as f64 * 0.1 + CHUNK as f64);
            filled = now;
            if tokens < CHUNK as f64 {
                std::thread::sleep(Duration::from_secs_f64(((CHUNK as f64 - tokens) / r as f64).min(0.02)));
                continue;
            }
            tokens -= CHUNK as f64;
        }
        let want = (size - sent).min(CHUNK as u64) as usize;
        let n = match f.read(&mut buf[..want]) {
            Ok(0) | Err(_) => break,
            Ok(n) => n,
        };
        if flip && sent == offset {
            buf[0] ^= 0x55;
        }
        // A piece that could not be sealed (empty) ends the upload: never sent bare.
        let out = wrap(piece(xfer, sent, &buf[..n]));
        if out.is_empty() || !link.send_data(peer, out) {
            break;
        }
        sent_now(n as u64);
        sent += n as u64;
        if told.elapsed() >= TELL_EVERY || sent == size {
            told = Instant::now();
            progress(sent);
        }
    }
    sent
}

#[cfg(test)]
mod tests {
    /// Frames of an animation are counted by its blocks (a GIF of many frames, a WebP's ANMF
    /// chunks), a still picture is 1, anything else None.
    /// Names that read the same are one name (rounds 7-9 of the 0.5 review); a plain
    /// lower-casing (the spoiled variant) keeps them apart.
    #[test]
    fn name_key_folds_look_alikes() {
        let same = [
            ("Zo\u{EB}", "Zoe\u{0308}"),
            ("Bob", "B\u{1D0F}b"),
            ("Max", "\u{039C}ax"),
            ("Jeff", "Je\u{FB00}"),
            ("Bill", "Bi1I"),
            ("Bob", "\u{0412}\u{043E}b"),
            ("Bob", "Bob\u{E0100}"),
            ("Bob", "\u{212C}ob"),
            ("Mike", "\u{216F}ike"),
            // Look-alikes past our own table (UTS #39 skeleton).
            ("Bob", "\u{A4D0}\u{A4F3}b"),
            ("Pat", "\u{A4D1}at"),
        ];
        for (a, b) in same {
            assert_eq!(name_key(a), name_key(b), "{a:?} and {b:?}");
            assert_ne!(a.to_lowercase(), b.to_lowercase(), "{a:?} and {b:?} differ before folding");
        }
        // Capitals that look Latin (round 14: lower case first lost them).
        for (a, b) in [("Kate", "\u{041A}ate"), ("Kate", "\u{039A}ate"), ("Max", "\u{041C}ax"), ("Bob", "\u{0392}ob"), ("Eve", "\u{0395}ve"), ("Hal", "\u{0397}al"), ("Nick", "\u{039D}ick"), ("Tom", "\u{0422}om"), ("Pat", "\u{0420}at"), ("Luke", "L\u{03BC}ke"), ("Owen", "O\u{03C9}en"), ("Lily", "\u{053C}ily"), ("Fred", "\u{A730}red")] {
            assert_eq!(name_key(a), name_key(b), "{a:?} and {b:?}");
        }
        // Case alone (the skeleton maps "m", not "M": round 13).
        assert_eq!(name_key("Max"), name_key("max"));
        assert_eq!(name_key("Sam"), name_key("SAM"));
        assert_ne!(name_key("Bob"), name_key("Rob"));
        assert_eq!(shown_name("Bob\u{2028}Smith"), "Bob Smith");
    }

    #[test]
    fn animation_frames_counted() {
        let d = crate::test_folder::Folder::new("anim");
        let mut gif = b"GIF89a\x01\x00\x01\x00\x00\x00\x00".to_vec();
        for _ in 0..500 {
            gif.extend_from_slice(&[0x21, 0xF9, 4, 0, 0, 0, 0, 0]);
            gif.extend_from_slice(&[0x2C, 0, 0, 0, 0, 1, 0, 1, 0, 0, 2, 2, 0x44, 0x01, 0]);
        }
        gif.push(0x3B);
        std::fs::write(d.join("a.gif"), &gif).unwrap();
        assert_eq!(animation_frames(&d.join("a.gif")), Some(500));
        // What a decoder could loop on for ever is no picture (round 2 of the 0.5 review): a
        // stray byte, an extension GIF has not, a file cut short.
        let one = |tail: &[u8]| {
            let mut g = b"GIF89a\x01\x00\x01\x00\x00\x00\x00".to_vec();
            g.extend_from_slice(&[0x2C, 0, 0, 0, 0, 1, 0, 1, 0, 0, 2, 2, 0x44, 0x01, 0]);
            g.extend_from_slice(tail);
            std::fs::write(d.join("b.gif"), &g).unwrap();
            animation_frames(&d.join("b.gif"))
        };
        assert_eq!(one(&[0x3B]), Some(1));
        assert_eq!(one(&[0x00]), None, "a stray byte");
        assert_eq!(one(&[0x21, 0x02, 0x01, 0x00, 0x00, 0x3B]), None, "an unknown extension");
        assert_eq!(one(&[]), None, "cut short");
        assert_eq!(one(&[0x21, 0xF9, 0x00, 0x00, 0x3B]), None, "a graphic control block of 0 bytes");
        let mut big = b"GIF89a\x01\x00\x01\x00\x00\x00\x00".to_vec();
        big.extend_from_slice(&[0x2C, 0, 0, 0, 0, 0xFF, 0xFF, 0xFF, 0xFF, 0, 2, 2, 0x44, 0x01, 0, 0x3B]);
        std::fs::write(d.join("c.gif"), &big).unwrap();
        assert_eq!(animation_frames(&d.join("c.gif")), None, "a frame bigger than its screen");
        let mut code = b"GIF89a\x01\x00\x01\x00\x00\x00\x00".to_vec();
        code.extend_from_slice(&[0x2C, 0, 0, 0, 0, 1, 0, 1, 0, 0, 12, 2, 0x44, 0x01, 0, 0x3B]);
        std::fs::write(d.join("e.gif"), &code).unwrap();
        assert_eq!(animation_frames(&d.join("e.gif")), None, "an LZW code size of 12");
        // A WebP: a 1x1 canvas and `n` frames of 1x1 (each an ANMF with a 1x1 VP8L inside).
        let webp_of = |n: usize, frame: &[u8]| {
            let mut w = b"RIFF\0\0\0\0WEBPVP8X\x0a\0\0\0".to_vec();
            w.extend_from_slice(&[0u8; 10]);
            for _ in 0..n {
                // A lossy 1x1 picture (VP8), or one given whole (`frame` with its chunk).
                w.extend_from_slice(b"ANMF");
                w.extend_from_slice(&((16 + 8 + frame.len()) as u32).to_le_bytes());
                w.extend_from_slice(&[0u8; 16]);
                w.extend_from_slice(b"VP8 ");
                w.extend_from_slice(&(frame.len() as u32).to_le_bytes());
                w.extend_from_slice(frame);
            }
            w
        };
        let one = [0, 0, 0, 0x9d, 0x01, 0x2a, 1, 0, 1, 0];
        std::fs::write(d.join("a.webp"), webp_of(300, &one)).unwrap();
        assert_eq!(animation_frames(&d.join("a.webp")), Some(300));
        // A frame whose picture says 16383x16383 in a 1x1 frame (round 4 of the 0.5 review).
        std::fs::write(d.join("b.webp"), webp_of(1, &[0, 0, 0, 0x9d, 0x01, 0x2a, 0xff, 0x3f, 0xff, 0x3f])).unwrap();
        assert_eq!(animation_frames(&d.join("b.webp")), None, "a picture bigger than its frame");
        // A second VP8X giving the picture's own size (a decoder keeps the first: 1x1), round 5.
        let mut two = b"RIFF\0\0\0\0WEBPVP8X\x0a\0\0\0".to_vec();
        two.extend_from_slice(&[0u8; 10]);
        two.extend_from_slice(b"VP8X\x0a\0\0\0");
        two.extend_from_slice(&[0, 0, 0, 0, 0xfe, 0x3f, 0, 0xfe, 0x3f, 0]);
        two.extend_from_slice(b"VP8L\x05\0\0\0");
        two.extend_from_slice(&[0x2f, 0xfe, 0xff, 0xff, 0x0f]);
        two.push(0);
        std::fs::write(d.join("e.webp"), &two).unwrap();
        assert_eq!(animation_frames(&d.join("e.webp")), None, "a second VP8X");
        // A still WebP whose picture is not its canvas.
        let mut still = b"RIFF\0\0\0\0WEBPVP8X\x0a\0\0\0".to_vec();
        still.extend_from_slice(&[0u8; 10]);
        still.extend_from_slice(b"VP8L\x05\0\0\0");
        still.extend_from_slice(&[0x2f, 0xfe, 0xff, 0xff, 0x0f]);
        still.push(0);
        std::fs::write(d.join("c.webp"), &still).unwrap();
        assert_eq!(animation_frames(&d.join("c.webp")), None, "a still picture bigger than its canvas");
        std::fs::write(d.join("d.webp"), webp_of(MAX_FRAMES as usize + 1, &one)).unwrap();
        assert_eq!(animation_frames(&d.join("d.webp")), None, "too many frames");
        // A lossless picture is shown as a file (round 6 of the 0.5 review).
        let mut lossless = b"RIFF\0\0\0\0WEBPVP8L\x05\0\0\0".to_vec();
        lossless.extend_from_slice(&[0x2f, 0, 0, 0, 0, 0]);
        std::fs::write(d.join("f.webp"), &lossless).unwrap();
        assert_eq!(animation_frames(&d.join("f.webp")), None, "lossless");
        std::fs::write(d.join("a.png"), b"\x89PNG\r\n\x1a\nrest").unwrap();
        assert_eq!(animation_frames(&d.join("a.png")), None);
    }

    use crate::files_page::Asked;
    use super::*;

    #[test]
    fn names_are_made_safe() {
        assert_eq!(safe_name("..\\..\\Windows\\evil.exe"), "evil.exe");
        assert_eq!(safe_name("../../etc/passwd"), "passwd");
        assert_eq!(safe_name(".."), "file");
        assert_eq!(safe_name("CON.txt"), "_CON.txt");
        assert_eq!(safe_name("com1"), "_com1");
        assert_eq!(safe_name("a<b>:c|d?.txt. "), "abcd.txt");
        assert_eq!(safe_name("ok name (1).zip"), "ok name (1).zip");
        assert_eq!(safe_name("CONIN$"), "_CONIN$");
        assert_eq!(safe_name("lpt\u{00B9}.txt"), "_lpt\u{00B9}.txt");
        assert_eq!(safe_name(&format!("invoice.pdf{}.exe", " ".repeat(200))), "invoice.pdf .exe");
        assert!(dangerous_name("x.rdp") && dangerous_name("x.theme") && dangerous_name("x.py"));
        assert_eq!(safe_name(&format!("{}.png", "x".repeat(300))).chars().count(), 120);
        assert!(safe_name(&format!("{}.png", "x".repeat(300))).ends_with(".png"));
    }

    #[test]
    fn media_by_name_and_by_inside() {
        assert_eq!(media_name("clip.MP4"), Some("video"));
        assert_eq!(media_name("song.flac"), Some("audio"));
        assert_eq!(media_name("setup.exe"), None);
        assert!(media_inside(b"\x00\x00\x00\x20ftypisom"));
        assert!(media_inside(b"\x1a\x45\xdf\xa3\x01"));
        assert!(media_inside(b"OggS\x00"));
        assert!(media_inside(b"ID3\x04"));
        assert!(media_inside(b"\xff\xfb\x90\x00"));
        assert!(media_inside(b"RIFF\x24\x00\x00\x00WAVEfmt "));
        assert!(media_inside(b"fLaC\x00"));
        // A program named as a clip, a zip, nothing.
        assert!(!media_inside(b"MZ\x90\x00"));
        assert!(!media_inside(b"PK\x03\x04"));
        assert!(!media_inside(b""));
    }

    #[test]
    fn text_direction_marks_go() {
        // Shown as "photoexe.jpg" with the mark; without it, what it is.
        assert_eq!(safe_name("photo\u{202E}gpj.exe"), "photogpj.exe");
        assert!(dangerous_name("photo\u{202E}gpj.exe"));
        assert_eq!(safe_name("a\u{2066}b\u{2069}.txt"), "ab.txt");
    }

    #[test]
    fn dangerous_by_name_and_by_inside() {
        for n in ["setup.exe", "x.BAT", "a.ps1", "doc.docm", "pic.jpg.exe", "short.lnk", "disk.iso"] {
            assert!(dangerous_name(n), "{n}");
        }
        for n in ["pic.png", "song.mp3", "notes.txt", "game.zip", "doc.docx", "exe"] {
            assert!(!dangerous_name(n), "{n}");
        }
        assert_eq!(sniff_bytes(b"MZ\x90\x00"), Sniff::Program);
        assert_eq!(sniff_bytes(b"\x89PNG\r\n\x1a\n...."), Sniff::Image);
        assert_eq!(sniff_bytes(b"\xff\xd8\xff\xe0"), Sniff::Image);
        assert_eq!(sniff_bytes(b"RIFF\x00\x00\x00\x00WEBPVP8 "), Sniff::Image);
        assert_eq!(sniff_bytes(b"PK\x03\x04"), Sniff::Other);
        assert_eq!(sniff_bytes(b""), Sniff::Other);
        // A program named as a picture: dangerous and not what its name says.
        let d = crate::test_folder::Folder::new("sniff");
        std::fs::write(d.join("cat.png"), b"MZ\x90\x00\x03\x00\x00\x00").unwrap();
        assert_eq!(assess("cat.png", &d.join("cat.png")), Assessment { dangerous: true, mismatch: true });
        std::fs::write(d.join("real.png"), b"\x89PNG\r\n\x1a\nrest").unwrap();
        assert_eq!(assess("real.png", &d.join("real.png")), Assessment::default());
    }

    use crate::engine::Engine;
    use crate::model::{room_conv, Identity};
    use crate::store::SqliteStore;
    use std::collections::VecDeque;

    type Q<T> = Arc<Mutex<VecDeque<(PeerId, PeerId, T)>>>;

    /// Two engines (ids 1 and 2) linked in memory: text frames and pieces queue up and `pump`
    /// delivers them; the link can be cut and made again.
    struct Pair {
        e: [Arc<Engine>; 2],
        text: Q<String>,
        data: Q<Vec<u8>>,
        up: Arc<AtomicBool>,
        /// Each side's relay limit plus one (0: a direct link; 1: no files and no messages).
        relay: [Arc<AtomicU64>; 2],
        events: [Arc<Mutex<Vec<Event>>>; 2],
        dir: crate::test_folder::Folder,
        /// File bytes delivered so far.
        moved: AtomicU64,
    }

    struct Link(PeerId, Q<Vec<u8>>, Arc<AtomicBool>, Arc<AtomicU64>);
    impl DataLink for Link {
        fn send_data(&self, peer: PeerId, data: Vec<u8>) -> bool {
            self.2.load(Ordering::SeqCst) && {
                self.1.lock().unwrap().push_back((self.0, peer, data));
                true
            }
        }
        fn buffered(&self, peer: PeerId) -> Option<u64> {
            self.2.load(Ordering::SeqCst).then(|| self.1.lock().unwrap().iter().filter(|(f, t, _)| *f == self.0 && *t == peer).map(|(_, _, d)| d.len() as u64).sum())
        }
        fn max_file(&self, peer: PeerId) -> Option<u64> {
            // Member 0 (their phone) is on the relay.
            if peer == 0 {
                return Some(1);
            }
            self.3.load(Ordering::SeqCst).checked_sub(1)
        }
        fn chat(&self, _: PeerId) -> bool {
            self.3.load(Ordering::SeqCst) != 1
        }
    }

    impl Pair {
        fn new() -> Self {
            let dir = crate::test_folder::Folder::new("files");
            let (text, data): (Q<String>, Q<Vec<u8>>) = (Arc::default(), Arc::default());
            let up = Arc::new(AtomicBool::new(false));
            let events = [Arc::new(Mutex::new(vec![])), Arc::new(Mutex::new(vec![]))];
            let relay: [Arc<AtomicU64>; 2] = Default::default();
            let mk = |id: PeerId| {
                let (t, ev) = (text.clone(), events[id as usize - 1].clone());
                let e = Arc::new(Engine::new(Identity::generate(), &format!("U{id}"), room_conv("r"), Box::new(SqliteStore::memory().unwrap()), move |to, f| t.lock().unwrap().push_back((id, to, f.to_string())), move |e| ev.lock().unwrap().push(e)));
                e.attach_files(Arc::new(Link(id, data.clone(), up.clone(), relay[id as usize - 1].clone())), dir.join(format!("dl{id}")));
                e
            };
            let e = [mk(1), mk(2)];
            Pair { e, text, data, up, relay, events, dir, moved: AtomicU64::new(0) }
        }
        fn link(&self) {
            self.up.store(true, Ordering::SeqCst);
            self.e[0].link_open(2);
            self.e[1].link_open(1);
        }
        fn cut(&self) {
            self.up.store(false, Ordering::SeqCst);
            self.text.lock().unwrap().clear();
            self.data.lock().unwrap().clear();
            self.e[0].link_closed(2);
            self.e[1].link_closed(1);
        }
        /// Delivers until `until` holds or 20 s pass; `each` runs between rounds.
        fn pump(&self, until: impl Fn() -> bool, each: impl Fn()) -> bool {
            let t = Instant::now();
            while t.elapsed() < Duration::from_secs(20) {
                if until() {
                    return true;
                }
                let x = self.text.lock().unwrap().pop_front();
                if let Some((from, to, f)) = x {
                    self.e[to as usize - 1].on_frame(from, &f);
                    continue;
                }
                let d = self.data.lock().unwrap().pop_front();
                if let Some((from, to, b)) = d {
                    self.moved.fetch_add((b.len() - HEADER) as u64, Ordering::SeqCst);
                    self.e[to as usize - 1].on_data(from, &b);
                    each();
                    continue;
                }
                if until() {
                    return true;
                }
                each();
                std::thread::sleep(Duration::from_millis(1));
            }
            until()
        }
        fn file(&self, size: usize) -> PathBuf {
            std::fs::create_dir_all(&self.dir).unwrap();
            let p = self.dir.join(format!("src-{}.bin", random_hex(3)));
            let mut x = 0x1234_5678u32;
            let v: Vec<u8> = (0..size).map(|_| {
                x ^= x << 13;
                x ^= x >> 17;
                x ^= x << 5;
                x as u8
            }).collect();
            std::fs::write(&p, v).unwrap();
            p
        }
    }

    fn done(e: &Engine, id: &FileKey) -> Option<PathBuf> {
        match e.file_state(id) {
            FileState::Done { path } => Some(path),
            _ => None,
        }
    }

    /// A message with files that did not go leaves nothing of them in the store.
    #[test]
    fn files_not_sent_are_not_kept() {
        let p = Pair::new();
        let kept = |e: &Engine| e.read(|s| s.locals()).unwrap();
        assert_eq!(p.e[0].share(p.e[0].room(), "", &[p.file(10), p.file(20)]), Err(SendError::NobodyOnline));
        assert_eq!(kept(&p.e[0]), 0);
        p.link();
        assert!(p.pump(|| p.e.iter().all(|e| !e.peers().is_empty()), || {}));
        p.e[0].share(p.e[0].room(), "", &[p.file(10), p.file(20)]).unwrap();
        assert_eq!(kept(&p.e[0]), 2);
    }

    #[test]
    fn a_long_name_keeps_its_ending() {
        assert_eq!(short_name("cat.png"), "cat.png");
        let s = short_name(&format!("{}.png", "ї".repeat(230)));
        assert_eq!((s.chars().count(), mime_of(&s)), (200, "image/png"));
        // No ending to keep: cut.
        assert_eq!(short_name(&"a".repeat(230)), "a".repeat(200));
        assert_eq!(short_name(&format!("a.{}", "b".repeat(230))).chars().count(), 200);
    }

    /// On a relay with a limit: a small file goes, a bigger one waits (whichever side knows of the
    /// limit), one on its way stops when the limit falls, and each goes on once the pair is
    /// connected directly.
    #[test]
    fn the_relay_s_limit_holds_big_files() {
        let limit = |p: &Pair, side: usize, v: u64| p.relay[side].store(v, Ordering::SeqCst);
        for side in [0, 1] {
            let p = Pair::new();
            p.link();
            assert!(p.pump(|| p.e.iter().all(|e| !e.peers().is_empty()), || {}));
            limit(&p, side, 200_001);
            let small = p.e[0].share(p.e[0].room(), "", &[p.file(200_000)]).unwrap().files[0].key();
            let big = p.e[0].share(p.e[0].room(), "", &[p.file(200_001)]).unwrap().files[0].key();
            assert!(p.pump(|| p.e[1].read(|s| s.file_message(&big)).unwrap().is_some(), || {}));
            p.e[1].download(&small).unwrap();
            p.e[1].download(&big).unwrap();
            assert!(p.pump(|| done(&p.e[1], &small).is_some() && p.e[1].needs_direct(&big), || {}), "side {side}");
            assert_eq!(p.moved.load(Ordering::SeqCst), 200_000, "nothing of the big one went");
            assert!(!p.e[1].needs_direct(&small));
            p.cut();
            limit(&p, side, 0);
            p.link();
            assert!(p.pump(|| done(&p.e[1], &big).is_some(), || {}), "goes on directly, side {side}");
        }
        let p = Pair::new();
        p.link();
        assert!(p.pump(|| p.e.iter().all(|e| !e.peers().is_empty()), || {}));
        p.relay.iter().for_each(|r| r.store(10_000_001, Ordering::SeqCst));
        let id = p.e[0].share(p.e[0].room(), "", &[p.file(3_000_000)]).unwrap().files[0].key();
        assert!(p.pump(|| p.e[1].read(|s| s.file_message(&id)).unwrap().is_some(), || {}));
        p.e[1].download(&id).unwrap();
        assert!(p.pump(|| p.moved.load(Ordering::SeqCst) > 500_000, || {}));
        p.relay.iter().for_each(|r| r.store(1_000_001, Ordering::SeqCst));
        p.e[1].files_retry();
        assert!(p.e[1].needs_direct(&id));
        // The month starts over: it goes on on the relay.
        p.relay.iter().for_each(|r| r.store(10_000_001, Ordering::SeqCst));
        p.e[1].files_retry();
        assert!(p.pump(|| done(&p.e[1], &id).is_some(), || {}));
    }

    /// Its owner has a phone on the relay here and a PC reached directly: a big file comes of the PC.
    #[test]
    fn a_big_file_is_asked_of_the_device_it_can_come_from() {
        let p = Pair::new();
        p.link();
        assert!(p.pump(|| p.e.iter().all(|e| !e.peers().is_empty()), || {}));
        let id = p.e[0].share(p.e[0].room(), "", &[p.file(1000)]).unwrap().files[0].key();
        assert!(p.pump(|| p.e[1].read(|s| s.file_message(&id)).unwrap().is_some(), || {}));
        p.e[1].prove_as(0, p.e[0].my_key());
        p.text.lock().unwrap().clear();
        p.e[1].download(&id).unwrap();
        assert!(!p.e[1].needs_direct(&id));
        assert_eq!(p.e[1].files.downs.lock().unwrap()[&id].peer, Some(1));
        p.text.lock().unwrap().retain(|(_, to, _)| *to != 0);
        assert!(p.pump(|| done(&p.e[1], &id).is_some(), || {}));
    }

    /// A relay for voice only: no message goes (and the sender is told), on a direct link it does.
    #[test]
    fn messages_wait_for_a_link_that_takes_them() {
        let p = Pair::new();
        p.link();
        assert!(p.pump(|| p.e.iter().all(|e| !e.peers().is_empty()), || {}));
        let seen = |t: &str| p.e[1].history(p.e[1].room(), None, 10).iter().any(|m| m.text == t);
        p.e[0].send(p.e[0].room(), "one", None).unwrap();
        assert!(p.pump(|| seen("one"), || {}));
        p.relay.iter().for_each(|r| r.store(1, Ordering::SeqCst));
        assert!(matches!(p.e[0].send(p.e[0].room(), "two", None), Err(SendError::NobodyOnline)));
        assert!(!seen("two"));
        p.cut();
        p.relay.iter().for_each(|r| r.store(0, Ordering::SeqCst));
        p.link();
        assert!(p.pump(|| p.e[0].send(p.e[0].room(), "three", None).is_ok(), || {}));
        assert!(p.pump(|| seen("three"), || {}));
    }

    /// Another member's message with the id of a file, come before or after it, is about another
    /// file: each has its own state, part and copy, and is asked of its own owner.
    #[test]
    fn a_file_id_said_by_another_member_is_another_file() {
        for theirs_first in [true, false] {
            let p = Pair::new();
            let room = room_conv("r");
            let mallory = Identity::generate();
            let src = p.file(4000);
            let real = FileRef { file_id: random_hex(16), sha256: sha256_file(&src).unwrap(), name: "a.bin".into(), size: 4000, mime: mime_of("a.bin").into(), owner: p.e[0].my_key().into(), thumb: None };
            let fake = FileRef { owner: mallory.public(), sha256: "0".repeat(64), ..real.clone() };
            let theirs = mallory.write(&room, "Mallory", crate::now_ms(), "", None, vec![fake.clone()]);
            let say = || p.e[1].write(|s| s.add(&theirs)).unwrap();
            p.e[0].write(|s| s.set_local(&LocalFile { file: real.key(), path: src.clone(), conv: room.clone(), size: 4000, mine: true })).unwrap();
            if theirs_first {
                say();
            }
            p.link();
            assert!(p.pump(|| p.e.iter().all(|e| !e.peers().is_empty()), || {}));
            p.e[0].send_full(&room, "", None, vec![], vec![real.clone()], false).unwrap();
            assert!(p.pump(|| p.e[1].history(&room, None, 10).iter().any(|m| m.author == real.owner), || {}));
            if !theirs_first {
                say();
            }
            // The owner took the other's file: their own is still theirs to give.
            p.e[0].write(|s| s.add(&theirs)).unwrap();
            let other = p.file(4000);
            p.e[0].write(|s| s.set_local(&LocalFile { file: fake.key(), path: other.clone(), conv: room.clone(), size: 4000, mine: false })).unwrap();
            assert_eq!(done(&p.e[0], &real.key()), Some(src.clone()));
            assert_eq!(done(&p.e[0], &fake.key()), Some(other));

            // (Some of it is here already: a part they shared would spoil the real one.)
            let dl = p.dir.join("dl2");
            std::fs::create_dir_all(&dl).unwrap();
            std::fs::write(part_path(&dl, &fake.name, &fake.key()), [7; 10]).unwrap();
            p.e[1].download(&fake.key()).unwrap();
            assert_eq!(p.e[1].file_state(&fake.key()), FileState::Waiting { received: 10 }, "nobody but its owner is asked");
            p.e[1].download(&real.key()).unwrap();
            assert!(p.pump(|| done(&p.e[1], &real.key()).is_some(), || {}), "{:?}, theirs first: {theirs_first}", p.e[1].file_state(&real.key()));
            assert_eq!(std::fs::read(done(&p.e[1], &real.key()).unwrap()).unwrap(), std::fs::read(&src).unwrap());
            assert_eq!(p.e[1].file_state(&fake.key()), FileState::Waiting { received: 10 });
            p.e[1].cancel_download(&fake.key());
            assert_eq!(p.e[1].file_state(&fake.key()), FileState::Remote);
            assert!(done(&p.e[1], &real.key()).is_some());
        }
    }

    /// The same owner saying one id for another file (the same bytes renamed "cat.png", to come by
    /// themselves as a picture) is a clash: that file is not downloaded at all (round 2 of the 0.5
    /// review). It says nothing of another owner's file with that id.
    #[test]
    fn one_id_for_two_files_of_an_owner_is_a_clash() {
        let p = Pair::new();
        let (ann, mallory) = (Identity::generate(), Identity::generate());
        let exe = FileRef { file_id: random_hex(16), sha256: "0".repeat(64), name: "setup.exe".into(), size: 1, mime: String::new(), owner: mallory.public(), thumb: None };
        let pic = FileRef { name: "cat.png".into(), mime: "image/png".into(), ..exe.clone() };
        let real = FileRef { name: "a.zip".into(), owner: ann.public(), ..exe.clone() };
        for (who, f) in [(&mallory, &exe), (&ann, &real), (&mallory, &pic)] {
            p.e[1].write(|s| s.add(&who.write(&room_conv("r"), "x", crate::now_ms(), "", None, vec![f.clone()]))).unwrap();
        }
        assert_eq!(p.e[1].download(&exe.key()), Err(CLASH.to_string()));
        assert!(matches!(p.e[1].file_state(&exe.key()), FileState::Failed { .. }));
        assert_eq!(p.e[1].file_state(&real.key()), FileState::Remote);
        assert_eq!(p.e[1].download(&real.key()), Ok(()));
    }

    /// Which of two files with one id is meant: a member asks the owner; our other device says
    /// whose, or, older, means ours, else the first that came.
    #[test]
    fn the_file_asked_for_is_the_one_meant() {
        let p = Pair::new();
        let (ann, bob) = (Identity::generate(), Identity::generate());
        let me = p.e[0].my_key().to_string();
        let id = random_hex(16);
        let key = |owner: &str| Some(FileKey { id: id.clone(), owner: owner.into() });
        for who in [&ann, &bob] {
            let f = FileRef { file_id: id.clone(), sha256: "0".repeat(64), name: "a".into(), size: 1, mime: String::new(), owner: who.public(), thumb: None };
            p.e[0].write(|s| s.add(&who.write(&room_conv("r"), "x", crate::now_ms(), "", None, vec![f]))).unwrap();
        }
        assert_eq!(p.e[0].file_asked_for(&ann.public(), &id, None), key(&me));
        assert_eq!(p.e[0].file_asked_for(&ann.public(), &id, Some(bob.public())), key(&me), "others' files are asked of their owners");
        assert_eq!(p.e[0].file_asked_for(&me, &id, Some(bob.public())), key(&bob.public()));
        assert_eq!(p.e[0].file_asked_for(&me, &id, None), key(&ann.public()));
        assert_eq!(p.e[0].file_asked_for(&me, "none", None), None);
    }

    #[test]
    fn download_survives_a_cut_and_is_checked() {
        let p = Pair::new();
        p.link();
        assert!(p.pump(|| p.e[0].peers().len() == 1 && p.e[1].peers().len() == 1, || {}));
        let src = p.file(3 * 1024 * 1024 + 123);
        let m = p.e[0].share(&room_conv("r"), "", &[src.clone()]).unwrap();
        let id = m.files[0].key();
        assert!(p.pump(|| !p.e[1].history(&room_conv("r"), None, 10).is_empty(), || {}));
        p.e[1].download(&id).unwrap();
        // Cut once a third is here.
        let cut_at = Mutex::new(None);
        p.pump(|| cut_at.lock().unwrap().is_some(), || {
            if let FileState::Downloading { received, .. } = p.e[1].file_state(&id) {
                if received > 1024 * 1024 && cut_at.lock().unwrap().is_none() {
                    *cut_at.lock().unwrap() = Some(received);
                }
            }
        });
        let at = cut_at.lock().unwrap().unwrap();
        p.cut();
        let st = p.e[1].file_state(&id);
        assert!(matches!(st, FileState::Waiting { received } if received >= at), "{st:?} at {at}");
        // Back: it goes on from there by itself, and the copy is the file.
        p.link();
        assert!(p.pump(|| done(&p.e[1], &id).is_some(), || {}), "state {:?}", p.e[1].file_state(&id));
        let got = done(&p.e[1], &id).unwrap();
        // Resumed from where it stopped: about the file once over the wire, not more.
        let moved = p.moved.load(Ordering::SeqCst);
        assert!(moved <= 3 * 1024 * 1024 + 123 + 4 * CHUNK as u64, "{moved} bytes moved for a 3 MB file");
        assert_eq!(std::fs::read(&got).unwrap(), std::fs::read(&src).unwrap());
        assert!(got.file_name().unwrap().to_string_lossy().starts_with("src-"));
        let asked: Vec<String> = p.e[1].history(&room_conv("r"), None, 10).into_iter().map(|m| m.files[0].name.clone()).collect();
        assert_eq!(asked.len(), 1);
        // Two at once, and a changed source is refused by its hash.
        let (a, b) = (p.file(700_000), p.file(900_000));
        let ma = p.e[0].share(&room_conv("r"), "two", &[a.clone(), b.clone()]).unwrap();
        assert!(p.pump(|| p.e[1].history(&room_conv("r"), None, 10).len() == 2, || {}));
        for f in &ma.files {
            p.e[1].download(&f.key()).unwrap();
        }
        assert!(p.pump(|| ma.files.iter().all(|f| done(&p.e[1], &f.key()).is_some()), || {}));
        let c = p.file(500_000);
        let mc = p.e[0].share(&room_conv("r"), "", &[c.clone()]).unwrap();
        let mut bytes = std::fs::read(&c).unwrap();
        bytes[1000] ^= 1;
        std::fs::write(&c, bytes).unwrap();
        assert!(p.pump(|| p.e[1].history(&room_conv("r"), None, 10).len() == 3, || {}));
        p.e[1].download(&mc.files[0].key()).unwrap();
        assert!(p.pump(|| matches!(p.e[1].file_state(&mc.files[0].key()), FileState::Failed { .. }), || {}));
        let _ = &p.events;
    }

    /// Engine 2 as `me` with its store on the disk, as the app makes it at each join.
    fn joined(p: &Pair, me: &Identity) -> Arc<Engine> {
        std::fs::create_dir_all(&p.dir).unwrap();
        let store = SqliteStore::open(&p.dir.join("2.db")).unwrap();
        let t = p.text.clone();
        let e = Arc::new(Engine::new(me.clone(), "U2", room_conv("r"), Box::new(store), move |to, f| t.lock().unwrap().push_back((2, to, f.to_string())), |_| {}));
        e.attach_files(Arc::new(Link(2, p.data.clone(), p.up.clone(), p.relay[1].clone())), p.dir.join("dl2"));
        e
    }

    /// Cut a third in, then the room is joined anew (a new engine): the bytes that went over
    /// the wire from then on, and whether the file came without a press.
    fn joined_again(ask: impl Fn(&Engine, &Engine, &FileKey)) -> (u64, bool) {
        const SIZE: usize = 3 * 1024 * 1024 + 123;
        let me = Identity::generate();
        let mut p = Pair::new();
        p.e[1] = joined(&p, &me);
        let (src, id) = shared(&p, SIZE);
        p.e[1].download(&id).unwrap();
        assert!(p.pump(|| p.moved.load(Ordering::SeqCst) > SIZE as u64 / 3, || {}));
        p.cut();
        let before = p.moved.load(Ordering::SeqCst);
        let new = joined(&p, &me);
        let old = std::mem::replace(&mut p.e[1], new);
        ask(&p.e[1], &old, &id);
        drop(old);
        p.link();
        let t = Instant::now();
        p.pump(|| done(&p.e[1], &id).is_some() || (p.e[1].file_state(&id) == FileState::Remote && t.elapsed() > Duration::from_secs(1)), || {});
        let came = done(&p.e[1], &id);
        if let Some(got) = &came {
            assert_eq!(std::fs::read(got).unwrap(), std::fs::read(&src).unwrap());
        }
        (p.moved.load(Ordering::SeqCst) - before, came.is_some())
    }

    /// A download goes on by itself, from where it stopped, in a room joined anew.
    #[test]
    fn downloads_go_on_in_a_room_joined_again() {
        assert_eq!(joined_again(|_, _, _| {}), (0, false), "nothing asked for it, and yet it came");
        let (moved, came) = joined_again(|new, old, _| new.take_downloads(old));
        assert!(came);
        assert!(moved < 2 * 1024 * 1024 + 200_000, "{moved} bytes moved for the last two thirds");
    }

    /// After a restart of the app "Download" goes on from the part that is on the disk.
    #[test]
    fn a_download_asked_after_a_restart_goes_on_from_its_part() {
        // (The old engine's last bytes reach the disk as it goes: the app's end does that.)
        let (moved, came) = joined_again(|new, old, id| {
            old.files.downs.lock().unwrap().clear();
            new.download(id).unwrap();
        });
        assert!(came);
        assert!(moved < 2 * 1024 * 1024 + 200_000, "{moved} bytes moved for the last two thirds");
    }

    /// A file of `size` shared by engine 1 and known to engine 2: its path and id.
    fn shared(p: &Pair, size: usize) -> (PathBuf, FileKey) {
        p.link();
        assert!(p.pump(|| p.e[0].peers().len() == 1 && p.e[1].peers().len() == 1, || {}));
        let src = p.file(size);
        let m = p.e[0].share(&room_conv("r"), "", std::slice::from_ref(&src)).unwrap();
        assert!(p.pump(|| !p.e[1].history(&room_conv("r"), None, 10).is_empty(), || {}));
        (src, m.files[0].key())
    }

    /// The owner's file got shorter while it was sent: the asker is told (it stayed
    /// "downloading" for good, with nothing to press but "cancel").
    #[test]
    fn a_file_cut_short_while_sent_is_told() {
        let p = Pair::new();
        let (src, id) = shared(&p, 3 * 1024 * 1024);
        p.e[1].download(&id).unwrap();
        let cut = AtomicBool::new(false);
        let told = p.pump(|| matches!(p.e[1].file_state(&id), FileState::Failed { .. }), || {
            if p.moved.load(Ordering::SeqCst) > 0 && !cut.swap(true, Ordering::SeqCst) {
                std::fs::OpenOptions::new().write(true).open(&src).unwrap().set_len(1000).unwrap();
            }
            p.e[0].tick();
        });
        assert!(cut.load(Ordering::SeqCst));
        assert!(told, "{:?}", p.e[1].file_state(&id));
        assert_eq!(p.e[1].file_state(&id), FileState::Failed { why: NOT_THERE[1].into() });
    }

    /// "Download" pressed just as the file's last piece comes: it is not fetched a second time.
    #[test]
    fn a_download_that_ends_as_it_is_asked_again_is_not_fetched_twice() {
        let p = Pair::new();
        let (_, id) = shared(&p, 100_000);
        p.e[1].download(&id).unwrap();
        p.e[1].files.down_start_slow.set(Duration::from_millis(500)).unwrap();
        let (e, id2) = (p.e[1].clone(), id.clone());
        let again = std::thread::spawn(move || e.download(&id2).unwrap());
        std::thread::sleep(Duration::from_millis(100));
        assert!(p.pump(|| done(&p.e[1], &id).is_some(), || {}));
        assert!(!again.is_finished(), "the second ask was over before the file came");
        again.join().unwrap();
        assert!(done(&p.e[1], &id).is_some(), "{:?}", p.e[1].file_state(&id));
        // (By name: Wine lists the mark `mark_from_internet` leaves as a file of its own.)
        let second = std::fs::read_dir(p.dir.join("dl2")).unwrap().any(|f| f.unwrap().file_name().to_string_lossy().contains(" (1)"));
        assert!(!second, "fetched twice");
    }

    /// A piece that cannot be written ends the request that runs now too, not only the one the
    /// piece came with: its sender went on to the file's end, every piece dropped here.
    #[test]
    fn a_failed_write_stops_the_request_that_runs_now() {
        let p = Pair::new();
        let (_, id) = shared(&p, 3 * 1024 * 1024);
        p.e[1].files.down_write_slow.set(Duration::from_millis(500)).unwrap();
        p.e[1].download(&id).unwrap();
        let t = Instant::now();
        while p.data.lock().unwrap().is_empty() && t.elapsed() < Duration::from_secs(10) {
            let x = p.text.lock().unwrap().pop_front();
            match x {
                Some((from, to, f)) => p.e[to as usize - 1].on_frame(from, &f),
                None => std::thread::sleep(Duration::from_millis(1)),
            }
        }
        // The part file refuses writes (as a full disk does).
        {
            let downs = p.e[1].files.downs.lock().unwrap();
            let d = &downs[&id];
            d.io.lock().unwrap().out = Some(std::io::BufWriter::with_capacity(0, std::fs::File::open(&d.part).unwrap()));
        }
        let (from, _, b) = p.data.lock().unwrap().pop_front().unwrap();
        let e = p.e[1].clone();
        let w = std::thread::spawn(move || e.on_data(from, &b));
        std::thread::sleep(Duration::from_millis(100));
        // Asked anew while that piece is being written.
        p.e[1].request(&id);
        let xfer = p.e[1].files.downs.lock().unwrap()[&id].xfer;
        w.join().unwrap();
        assert!(matches!(p.e[1].file_state(&id), FileState::Failed { .. }));
        let stop = crate::engine::frame_fstop(xfer);
        let sent: Vec<String> = p.text.lock().unwrap().iter().filter(|(from, ..)| *from == 2).map(|(.., f)| f.clone()).collect();
        assert!(sent.contains(&stop), "no {stop} in {sent:?}");
    }

    #[test]
    fn empty_and_whole_files_finish() {
        let p = Pair::new();
        p.link();
        assert!(p.pump(|| p.e[0].peers().len() == 1 && p.e[1].peers().len() == 1, || {}));
        // An empty file: nothing to send, and it was "downloading 0 of 0" for good.
        let src = p.file(0);
        let m = p.e[0].share(&room_conv("r"), "", &[src.clone()]).unwrap();
        let id = m.files[0].key();
        assert!(p.pump(|| !p.e[1].history(&room_conv("r"), None, 10).is_empty(), || {}));
        p.e[1].download(&id).unwrap();
        assert!(p.pump(|| done(&p.e[1], &id).is_some(), || {}), "{:?}", p.e[1].file_state(&id));
        assert_eq!(std::fs::read(done(&p.e[1], &id).unwrap()).unwrap().len(), 0);
        // A part already whole (cut between its last piece and the rename): it finishes.
        let src = p.file(5000);
        let m = p.e[0].share(&room_conv("r"), "", &[src.clone()]).unwrap();
        let id = m.files[0].key();
        assert!(p.pump(|| p.e[1].history(&room_conv("r"), None, 10).len() == 2, || {}));
        let dl = p.dir.join("dl2");
        std::fs::create_dir_all(&dl).unwrap();
        std::fs::copy(&src, dl.join(format!("{}.{}.part", safe_name(&m.files[0].name), id.short()))).unwrap();
        p.cut();
        p.e[1].download(&id).unwrap();
        assert!(done(&p.e[1], &id).is_some(), "{:?}", p.e[1].file_state(&id));
    }

    #[test]
    fn more_than_an_owner_sends_at_once_all_come() {
        let p = Pair::new();
        p.link();
        assert!(p.pump(|| p.e[0].peers().len() == 1 && p.e[1].peers().len() == 1, || {}));
        // Two messages of ten: 20 asked at once, past the 16 one member is sent at once.
        let mut ids = vec![];
        for _ in 0..2 {
            let srcs: Vec<PathBuf> = (0..10).map(|_| p.file(600_000)).collect();
            let m = p.e[0].share(&room_conv("r"), "", &srcs).unwrap();
            ids.extend(m.files.iter().map(|f| f.key()));
        }
        assert!(p.pump(|| p.e[1].history(&room_conv("r"), None, 10).len() == 2, || {}));
        for id in &ids {
            p.e[1].download(id).unwrap();
        }
        let busy = AtomicU64::new(0);
        let ok = p.pump(|| ids.iter().all(|id| done(&p.e[1], id).is_some()), || {
            p.e[1].tick();
            if ids.iter().any(|id| matches!(p.e[1].file_state(id), FileState::Failed { .. })) {
                busy.fetch_add(1, Ordering::SeqCst);
            }
        });
        let left: Vec<String> = ids.iter().filter(|id| done(&p.e[1], id).is_none()).map(|id| format!("{:?}", p.e[1].file_state(id))).collect();
        assert!(ok, "not all came: {left:?}");
        assert_eq!(busy.load(Ordering::SeqCst), 0, "some shown failed meanwhile");
    }

    /// Downloads one shared file of `size`; seconds it took.
    fn timed(p: &Pair, size: usize, before: impl Fn(&FileKey)) -> f64 {
        let src = p.file(size);
        let m = p.e[0].share(&room_conv("r"), "", &[src]).unwrap();
        let id = m.files[0].key();
        let n = p.e[1].history(&room_conv("r"), None, 100).len() + 1;
        assert!(p.pump(|| p.e[1].history(&room_conv("r"), None, 100).len() >= n, || {}));
        before(&id);
        let t = Instant::now();
        p.e[1].download(&id).unwrap();
        assert!(p.pump(|| done(&p.e[1], &id).is_some(), || {}), "{:?}", p.e[1].file_state(&id));
        t.elapsed().as_secs_f64()
    }

    /// `once` measures and gives (what, how long it took, how long at most), in seconds. Other
    /// programs on the machine can only make it longer, so the best of three measurements of each
    /// counts. What must take at least so long is for `once` itself to check, each time.
    fn no_longer<const N: usize>(once: impl Fn() -> [(&'static str, f64, f64); N]) {
        let mut best = once();
        for _ in 0..2 {
            if best.iter().all(|(_, t, most)| t < most) {
                return;
            }
            for (b, again) in best.iter_mut().zip(once()) {
                b.1 = b.1.min(again.1);
            }
        }
        assert!(best.iter().all(|(_, t, most)| t < most), "too long three times: {best:.2?}");
    }

    /// A small file goes at full speed under both sides' limits (`FULL_SPEED_UP_TO`); one over
    /// the size (here 512 KB, for a short test) is held as before.
    #[test]
    fn small_files_go_at_full_speed() {
        no_longer(|| {
            let p = Pair::new();
            p.link();
            assert!(p.pump(|| p.e[1].peers().len() == 1, || {}));
            let mb = 1024 * 1024;
            p.e[0].set_file_caps(mb as u64 / 2, 0);
            p.e[1].set_file_caps(0, mb as u64 / 2);
            let small = timed(&p, mb, |_| {});
            p.e[0].set_full_speed_up_to(mb as u64 / 2);
            p.e[1].set_full_speed_up_to(mb as u64 / 2);
            let big = timed(&p, mb, |_| {});
            eprintln!("1 MB under 512 KB/s both ways: as a small file {small:.2} s, over the small size {big:.2} s");
            assert!(big >= 1.6, "over the small size {big}");
            [("small file", small, 0.6), ("over the small size", big, 3.0)]
        });
    }

    /// Small files past the sender's limit share one burst budget: with 512 KB of it, a 1 MB
    /// small file sends its first 512 KB at once and the rest at the limit (512 KB/s, about
    /// 1 s); the next one in the same window is held all the way (about 2 s).
    #[test]
    fn small_files_share_a_burst_budget() {
        no_longer(|| {
            let p = Pair::new();
            p.link();
            assert!(p.pump(|| p.e[1].peers().len() == 1, || {}));
            let mb = 1024 * 1024;
            p.e[0].set_burst_budget(mb as u64 / 2);
            p.e[0].set_file_caps(mb as u64 / 2, 0);
            let first = timed(&p, mb, |_| {});
            let second = timed(&p, mb, |_| {});
            eprintln!("1 MB small files, 512 KB/s limit, 512 KB budget: first {first:.2} s, second {second:.2} s");
            assert!(first >= 0.7, "first {first}");
            assert!(second >= 1.6, "second {second}");
            [("first", first, 1.5), ("second", second, 3.0)]
        });
    }

    #[test]
    fn limits_hold_and_full_speed_lifts_them() {
        no_longer(|| {
            let p = Pair::new();
            p.link();
            assert!(p.pump(|| p.e[1].peers().len() == 1, || {}));
            // 1 MB files here: none counts as small.
            p.e[0].set_full_speed_up_to(0);
            p.e[1].set_full_speed_up_to(0);
            let mb = 1024 * 1024;
            let free = timed(&p, mb, |_| {});
            // The sender's limit (streaming): 2 MB/s for 1 MB, about 0.5 s.
            p.e[0].set_file_caps(2 * mb as u64, 0);
            let sent = std::cell::RefCell::new(None);
            let up = timed(&p, mb, |id| *sent.borrow_mut() = Some(id.clone()));
            // Sent: no longer held under the limit (the "full speed" button went with it).
            let sent = sent.into_inner().unwrap();
            assert!(p.pump(|| !p.e[0].upload_limited(&sent), || {}), "still limited after it was sent");
            assert!(p.pump(|| p.e[0].files.ups.lock().unwrap().is_empty(), || {}), "a finished upload is kept");
            // The taker's limit (watching): 1 MB/s, about 1 s.
            p.e[0].set_file_caps(0, 0);
            p.e[1].set_file_caps(0, mb as u64);
            let down = timed(&p, mb, |_| {});
            // Full speed asked on the taker's side: no limit.
            let forced = timed(&p, mb, |id| p.e[1].force_file(id));
            eprintln!("1 MB: free {free:.2} s, sender limit {up:.2} s, taker limit {down:.2} s, full speed {forced:.2} s");
            assert!(up >= 0.35, "sender limit {up}");
            assert!(down >= 0.8, "taker limit {down}");
            [("free", free, 0.6), ("sender limit", up, 0.8), ("taker limit", down, 1.4), ("full speed", forced, 0.6)]
        });
    }

    #[test]
    fn only_the_chat_s_members_get_a_file() {
        let p = Pair::new();
        p.link();
        assert!(p.pump(|| p.e[1].peers().len() == 1, || {}));
        let src = p.file(10_000);
        // Shared in a private chat with someone else: not for 2.
        let other = Identity::generate().public();
        let dm = crate::model::dm_conv(p.e[0].my_key(), &other);
        let m = p.e[0].share(&dm, "", &[src]);
        assert!(matches!(m, Err(SendError::NobodyOnline)));
        // 2 asks for that file id anyway (it knows the id somehow): refused.
        let id = p.e[0].read(|s| s.convs()).unwrap();
        let _ = id;
        let local = p.e[0].read(|s| s.local(&FileKey { id: random_hex(16), owner: String::new() })).unwrap();
        assert!(local.is_none());
    }

    #[test]
    fn unique_names() {
        let dir = crate::test_folder::Folder::new("unique");
        std::fs::write(dir.join("a.txt"), b"1").unwrap();
        std::fs::write(dir.join("a (1).txt"), b"1").unwrap();
        assert_eq!(unique(&dir, "a.txt"), dir.join("a (2).txt"));
        assert_eq!(unique(&dir, "b.txt"), dir.join("b.txt"));
    }

    /// While a piece is written (slowed to 500 ms, as a slow disk), the download's state is read
    /// without waiting; the file still comes whole and right. The read's time.
    fn state_during_a_slow_piece() -> Duration {
        let p = Pair::new();
        p.e[1].files.down_write_slow.set(Duration::from_millis(500)).unwrap();
        p.link();
        assert!(p.pump(|| p.e[0].peers().len() == 1 && p.e[1].peers().len() == 1, || {}));
        let src = p.file(3 * CHUNK + 100);
        let m = p.e[0].share(&room_conv("r"), "", &[src.clone()]).unwrap();
        let id = m.files[0].key();
        assert!(p.pump(|| !p.e[1].history(&room_conv("r"), None, 10).is_empty(), || {}));
        p.e[1].download(&id).unwrap();
        // Text only, until the first piece is on its way.
        let t = Instant::now();
        while p.data.lock().unwrap().is_empty() && t.elapsed() < Duration::from_secs(10) {
            let x = p.text.lock().unwrap().pop_front();
            match x {
                Some((from, to, f)) => p.e[to as usize - 1].on_frame(from, &f),
                None => std::thread::sleep(Duration::from_millis(1)),
            }
        }
        let (from, to, b) = p.data.lock().unwrap().pop_front().unwrap();
        assert_eq!(to, 2);
        let e = p.e[1].clone();
        let w = std::thread::spawn(move || e.on_data(from, &b));
        std::thread::sleep(Duration::from_millis(100));
        let t0 = Instant::now();
        let st = p.e[1].file_state(&id);
        let took = t0.elapsed();
        assert!(matches!(st, FileState::Downloading { .. }), "{st:?}");
        w.join().unwrap();
        assert!(p.pump(|| done(&p.e[1], &id).is_some(), || {}), "{:?}", p.e[1].file_state(&id));
        assert_eq!(std::fs::read(done(&p.e[1], &id).unwrap()).unwrap(), std::fs::read(&src).unwrap());
        took
    }

    #[test]
    fn download_state_does_not_wait_for_a_write() {
        // One of three: another program can make a read slow, but one that waits is slow each time.
        let quick = (0..3).any(|_| {
            let took = state_during_a_slow_piece();
            eprintln!("download state read during a 500 ms piece write: {} ms", took.as_millis());
            took < Duration::from_millis(100)
        });
        assert!(quick, "waited three times");
    }

    /// What the page of engine `e` is asked and told.
    fn page(e: &Engine) -> Arc<Mutex<Vec<FileCall>>> {
        let said: Arc<Mutex<Vec<FileCall>>> = Arc::default();
        let to = said.clone();
        e.set_file_page(move |c| to.lock().unwrap().push(c));
        said
    }

    /// A page's file comes whole to the app, and the app's to a page, over the same frames.
    #[test]
    fn page_and_app_give_each_other_files() {
        let p = Pair::new();
        let said = page(&p.e[0]);
        p.link();
        assert!(p.pump(|| p.e[0].peers().len() == 1 && p.e[1].peers().len() == 1, || {}));
        let src = p.file(100_000);
        let bytes = std::fs::read(&src).unwrap();
        let file = crate::files_page::PageFile { name: "a photo.jpg".into(), size: bytes.len() as u64, sha256: sha256_file(&src).unwrap() };
        let m = p.e[0].share_page_files(&room_conv("r"), "look", None, vec![file], false).unwrap();
        assert_eq!((m.files[0].mime.as_str(), m.files[0].owner.as_str()), ("image/jpeg", p.e[0].my_key()));
        let id = m.files[0].key();
        assert!(p.pump(|| !p.e[1].history(&room_conv("r"), None, 10).is_empty(), || {}));
        p.e[1].download(&id).unwrap();
        assert!(p.pump(|| !said.lock().unwrap().is_empty(), || {}));
        let FileCall::Get { peer: 2, file, xfer, offset: 0, rate: 0 } = said.lock().unwrap().remove(0) else { panic!("not asked") };
        assert_eq!(file, id);
        for (i, c) in bytes.chunks(CHUNK).enumerate() {
            let out = p.e[0].page_piece(2, xfer, (i * CHUNK) as u64, c);
            p.data.lock().unwrap().push_back((1, 2, out));
        }
        assert!(p.pump(|| done(&p.e[1], &id).is_some(), || {}), "{:?}", p.e[1].file_state(&id));
        assert_eq!(std::fs::read(done(&p.e[1], &id).unwrap()).unwrap(), bytes);

        // The other way, from a byte the page has it up to.
        let m = p.e[1].share(&room_conv("r"), "", std::slice::from_ref(&src)).unwrap();
        let id = m.files[0].key();
        assert!(p.pump(|| p.e[0].history(&room_conv("r"), None, 10).len() == 2, || {}));
        assert_eq!(p.e[0].ask_page_file(&id, 0, 0, &[2]), Ok(Asked::Nobody), "the only one with it does not have it");
        let Ok(Asked::Of(peer, xfer, true)) = p.e[0].ask_page_file(&id, 1000, 0, &[]) else { panic!("not asked") };
        assert_eq!(peer, 2);
        let mut got = bytes[..1000].to_vec();
        let t = Instant::now();
        while got.len() < bytes.len() && t.elapsed() < Duration::from_secs(10) {
            let x = p.text.lock().unwrap().pop_front();
            if let Some((from, to, f)) = x {
                p.e[to as usize - 1].on_frame(from, &f);
            }
            let d = p.data.lock().unwrap().pop_front();
            if let Some((from, 1, d)) = d {
                let piece = p.e[0].open_page_piece(from, &d).unwrap();
                assert_eq!((piece.xfer, piece.offset), (xfer, got.len() as u64));
                got.extend(piece.body);
            }
        }
        assert!(got == bytes, "{} of {} bytes", got.len(), bytes.len());
        assert!(p.e[0].open_page_piece(2, b"short").is_none());
    }

    /// A page's pair on the relay: a file too big for it is not asked for, and where only voice may
    /// go no message does.
    #[test]
    fn a_page_keeps_to_the_relay_s_limits() {
        let p = Pair::new();
        page(&p.e[0]);
        p.e[0].set_page_limits(Link(1, p.data.clone(), p.up.clone(), p.relay[0].clone()));
        p.link();
        assert!(p.pump(|| p.e[0].peers().len() == 1 && p.e[1].peers().len() == 1, || {}));
        let m = p.e[1].share(&room_conv("r"), "", &[p.file(100_000)]).unwrap();
        let id = m.files[0].key();
        assert!(p.pump(|| p.e[0].history(&room_conv("r"), None, 10).len() == 1, || {}));
        let ask = |limit: u64| {
            p.relay[0].store(limit, Ordering::SeqCst);
            p.e[0].ask_page_file(&id, 0, 0, &[])
        };
        assert_eq!(ask(100_000), Ok(Asked::NeedsDirect), "a byte more than may go");
        assert!(matches!(ask(100_001), Ok(Asked::Of(2, _, true))));
        assert!(matches!(ask(0), Ok(Asked::Of(2, _, true))), "a direct link");
        p.relay[0].store(1, Ordering::SeqCst);
        assert!(matches!(p.e[0].send(&room_conv("r"), "over voice only", None), Err(crate::SendError::NobodyOnline)));
        p.relay[0].store(0, Ordering::SeqCst);
        assert!(p.e[0].send(&room_conv("r"), "directly", None).is_ok());
    }

    /// On a link with the post-quantum layer a page's pieces go sealed, as the app's.
    #[cfg(pq)]
    #[test]
    fn page_pieces_are_sealed() {
        let p = Pair::new();
        let hello = |x: &str| crate::seal::PqHello { x: x.into(), kem: String::new(), id: String::new(), bind: String::new() };
        let (a, b) = (hello("a"), hello("b"));
        p.e[0].seal.set(2, crate::seal::derive(b"x", b"1", b"2", &a, &b, true));
        p.e[1].seal.set(1, crate::seal::derive(b"x", b"1", b"2", &a, &b, false));
        let out = p.e[0].page_piece(2, 7, 9, b"the file's bytes");
        assert!(!out.windows(4).any(|w| w == b"file"), "goes bare");
        let got = p.e[1].open_page_piece(1, &out).unwrap();
        assert_eq!((got.xfer, got.offset, &got.body[..]), (7, 9, &b"the file's bytes"[..]));
        assert!(p.e[1].open_page_piece(1, &piece(7, 9, b"bare")).is_none());
    }

    /// A page is never asked for a file of a chat the asker is not in.
    #[test]
    fn page_gives_only_what_a_member_may_have() {
        let p = Pair::new();
        let said = page(&p.e[0]);
        p.link();
        assert!(p.pump(|| p.e[0].peers().len() == 1 && p.e[1].peers().len() == 1, || {}));
        let of = |conv: &str| {
            let f = FileRef { file_id: random_hex(16), sha256: "0".repeat(64), name: "a".into(), size: 1, mime: "text/plain".into(), owner: p.e[0].my_key().into(), thumb: None };
            let m = Message { author: f.owner.clone(), ..Identity::generate().write(conv, "Me", crate::now_ms(), "", None, vec![f.clone()]) };
            p.e[0].write(|s| s.add(&m)).unwrap();
            f.key()
        };
        let (ours, other) = (of(&room_conv("r")), of(&room_conv("other")));
        for (id, why) in [(&other, Some("not yours to have")), (&FileKey { id: random_hex(16), ..ours.clone() }, Some("not here")), (&ours, None)] {
            p.e[0].on_fget(2, p.e[1].my_key(), &id.id, None, 7, 0, 0);
            assert_eq!(p.e[0].page_file_refused(p.e[1].my_key(), id), why);
        }
        assert_eq!(*said.lock().unwrap(), [FileCall::Get { peer: 2, file: ours, xfer: 7, offset: 0, rate: 0 }]);
    }

    /// A file asked of a person's phone, which does not have it, comes from their PC.
    #[test]
    fn asked_of_another_device_of_its_owner() {
        let p = Pair::new();
        let at = &p.e[1];
        p.link();
        assert!(p.pump(|| p.e[0].peers().len() == 1 && at.peers().len() == 1, || {}));
        let m = p.e[0].share(&room_conv("r"), "", &[p.file(1000)]).unwrap();
        let id = m.files[0].key();
        assert!(p.pump(|| !at.history(&room_conv("r"), None, 10).is_empty(), || {}));
        at.download(&id).unwrap();
        let asked = || {
            let d = at.files.downs.lock().unwrap();
            d.get(&id).map(|d| (d.peer, d.xfer)).unwrap()
        };
        let (_, xfer) = asked();
        at.prove_as(3, p.e[0].my_key());
        at.on_ferr(2, xfer, NOT_THERE[0]);
        assert_eq!(asked().1, xfer, "said by another one than was asked");
        at.on_ferr(1, xfer, NOT_THERE[0]);
        assert_eq!(asked().0, Some(3), "asked of the other device");
        at.on_ferr(3, asked().1, NOT_THERE[0]);
        assert_eq!(at.file_state(&id), FileState::Failed { why: NOT_THERE[0].into() }, "none has it");
    }
}
