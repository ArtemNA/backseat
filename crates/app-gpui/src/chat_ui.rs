//! The chat in the middle of the window (`layout`): the open room's chat, or on "Home" a
//! private one. Messages with their formatting (code blocks with a copy button, inline code,
//! bold, italic, struck, spoilers, quotes, links), link previews, files, and the box to write
//! in (Enter sends, Shift+Enter a new line).

use crate::system::local_time;
use crate::attach;
use crate::background;
use crate::disk::{self, Looks};
use crate::i18n::{t, tf};
use crate::unsent::Unsent;
use crate::{color, settings, Shell};
use backseat_core::chats::{self, ChatConv, MsgView, NotShared};
use chat::markup::{self, Block, Span};
use chat::FileState;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::progress::Progress;
use gpui_kit::component::input::{InputEvent, Textarea, TextareaState};
use gpui_kit::component::{Icon, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Tests only: when the app's chat was first drawn, for STREAMER_DEBUG_CHAT_GROW_MS.
fn grow_start() -> Instant {
    static START: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    *START.get_or_init(Instant::now)
}

/// Tests only: by how much the chat's end has grown (STREAMER_DEBUG_CHAT_GROW_MS, `_PX`).
fn grown() -> Option<f32> {
    let ms = std::env::var("STREAMER_DEBUG_CHAT_GROW_MS").ok()?.parse::<u64>().ok()?;
    let px = std::env::var("STREAMER_DEBUG_CHAT_GROW_PX").ok().and_then(|v| v.parse::<f32>().ok()).unwrap_or(300.);
    (grow_start().elapsed() >= Duration::from_millis(ms)).then_some(px)
}

const CODE_FONT: &str = "Consolas";

/// Messages shown (the newest).
const SHOWN: usize = 300;

/// A message's right-click menu: what was selected when it opened, the link under the
/// pointer, and the message.
#[derive(Clone)]
pub struct MsgMenu {
    at: Point<Pixels>,
    selected: String,
    link: Option<String>,
    name: String,
    author: String,
    mine: bool,
    text: String,
    /// Ours, to be taken back while nobody has it: its id.
    cancel: Option<String>,
}

pub struct ChatPanel {
    pub open: bool,
    /// The room it shows, and the chat in it.
    pub(crate) room: String,
    pub conv: Option<String>,
    pub input: Entity<TextareaState>,
    /// The messages on screen, scrolled (`rows`).
    pub(crate) rows: crate::rows::Rows,
    /// How far the code blocks are scrolled sideways, by message and block (a row off the
    /// screen keeps nothing of its own).
    code_scroll: std::cell::RefCell<HashMap<(String, usize), ScrollHandle>>,
    /// The messages' list takes the focus after a drag selected text in it: Ctrl+C then goes
    /// up from it to the window's Copy (gpui-base's Root), which copies the selection. With
    /// nothing focused it reached nothing (review 2026-12-04); in the message box it is the
    /// box's own Copy.
    list_focus: FocusHandle,
    /// A left press began over the messages (`seltext::focus_after_drag`).
    list_pressed: std::rc::Rc<std::cell::Cell<bool>>,
    /// A message's right-click menu.
    pub menu: Option<MsgMenu>,
    /// `chats::chat_gen` when read last.
    seen: u64,
    /// `chats::chat_file_gen` when the files' states were read.
    file_seen: u64,
    convs: Vec<ChatConv>,
    peers: Vec<(u64, String, String)>,
    pub(crate) msgs: Vec<MsgView>,
    /// Whose folded messages are shown, by key (`folded`).
    pub(crate) unfolded: HashSet<String>,
    /// Spoilers shown (message id, span).
    revealed: HashSet<(String, usize)>,
    /// Preview pictures by message id and index, with their width to height (their place is
    /// kept before they are decoded: a row off the screen is not measured again when they are).
    images: HashMap<(String, usize), (Arc<Image>, f32)>,
    /// Those of messages no longer shown, let go at the next draw (`chat_images`): GPUI keeps a
    /// decoded picture until told otherwise.
    images_gone: Vec<Arc<Image>>,
    /// What was copied last, and when (the button says "Copied" a moment).
    copied: Option<(String, Instant)>,
    /// The chats of the texts not gone yet, one for each.
    sending: Vec<String>,
    pub error: Option<String>,
    /// How many rooms were opened, direct connections too (`chat_of_box`).
    directs: u64,
    /// What is written in the other chats (`box_to_chat`).
    drafts: crate::drafts::Drafts,
    /// Not sent, until its chat is on screen (`give_back_unsent`).
    unsent: crate::unsent::List,
    /// Scroll to the end at the next draw (a new message, a chat opened).
    stick: bool,
    /// Tests: the last line written.
    reported: String,
    /// The box's placeholder as set last.
    placeholder: String,
    /// Files' states here, read with the messages.
    files: HashMap<String, FileState>,
    /// Our files that someone was still getting then.
    uploading: HashSet<String>,
    /// Cards whose file id is another owner's file (`chats::chat_file_owner`): (id, owner).
    /// Never that file: shown as a clash, nothing fetched for them (round 2 of the 0.5 review).
    foreign: HashSet<(String, String)>,
    /// Files being hashed before they are shared.
    pub(crate) preparing: usize,
    /// "Home" (private chats) is open instead of a room; `conv` is the private chat there.
    pub home: bool,
    /// Private chats from every room ("Home"'s list).
    pub dms: Vec<chats::DmItem>,
    /// What was shown last (a change scrolls to the end).
    shown_key: String,
    /// Unread in the chat just opened, read before it counts as seen (`sync_chat`).
    opened_unread: u32,
    /// Its messages are not on screen (`Shell::history_hidden`, theater).
    history_closed: bool,
    /// A read of the chat runs off the UI thread (`sync_chat`): one at a time.
    reading: bool,
    /// The last read panicked: the error on screen is about that, and goes with the next one.
    read_broke: bool,
    /// `seen` when that read was asked: changed meanwhile (set to MAX: read again), it stays.
    asked_seen: u64,
    /// The room or the chat on screen changed: the next read is a whole one.
    need_full: bool,
    /// The first message not read when the chat was opened: a "new" line above it, and the
    /// chat opens there (as Discord) instead of at the end.
    pub new_from: Option<String>,
    /// Scroll to the "new" line at the next draw.
    jump_new: bool,
    /// Windows' file picker is open (`pick_files`): the videos hide.
    pub picking: bool,
    /// One picker at a time.
    picking_now: bool,
    /// Files waiting to go with the next message (pasted, dropped, picked): shown over the
    /// box, sent with Enter (as Discord), each can be taken off.
    pub pending: Vec<std::path::PathBuf>,
    /// Files still looked at before they wait there, and what was sent meanwhile.
    attaching: crate::attach::Attaching,
    /// A picture shown big over the window (a click on it in the chat; a click or Esc closes).
    pub lightbox: Option<std::path::PathBuf>,
    /// The pictures shown in the open chat, as small as shown there, with that chat's key: a new chat gets a new cache
    /// and the old one's pictures leave memory (and the GPU) with it. Before, every picture
    /// seen stayed until the app closed (review 2026-12-01).
    img_cache: Option<(String, Entity<crate::thumbs::Thumbs>)>,
    /// What is known of the files drawn (those waiting, the pictures in the messages), found off
    /// the UI thread (`disk`): with the messages, and again now and then (`look_at_files`).
    looks: Looks,
    /// When they were looked at last, and whether they are now.
    looked: Option<Instant>,
    looking: bool,
    /// Messages' text parsed (by message id), for those shown.
    parsed: std::cell::RefCell<HashMap<String, std::rc::Rc<Vec<Block>>>>,
    _sub: Subscription,
}

/// The name to keep what is written in chat `conv` under. Every direct connection's chat is called
/// the same until it is known who is there: with a name of its own, a text for one person is
/// never given back in the chat with the next. (Nothing can be sent to such a chat.)
fn chat_of_box(conv: String, nth: u64) -> String {
    if conv == chat::room_conv("direct") {
        return format!("{conv}#{nth}");
    }
    conv
}

impl ChatPanel {
    pub fn new(window: &mut Window, cx: &mut Context<Shell>) -> Self {
        let input = cx.new(|cx| TextareaState::new(window, cx).auto_grow(1, 8).submit_on_enter(true));
        let _sub = cx.subscribe_in(&input, window, |s: &mut Shell, _, e: &InputEvent, window, cx| {
            if let InputEvent::PressEnter { shift: false, .. } = e {
                s.send_chat(window, cx);
            }
        });
        let open = settings().get("chat.open").and_then(|v| v.as_bool()).unwrap_or(true);
        ChatPanel { open, room: String::new(), conv: None, input, rows: crate::rows::Rows::new(), code_scroll: Default::default(), list_focus: cx.focus_handle(), list_pressed: Default::default(), menu: None, seen: u64::MAX, file_seen: u64::MAX, convs: vec![], peers: vec![], msgs: vec![], unfolded: HashSet::new(), revealed: HashSet::new(), images: HashMap::new(), images_gone: vec![], copied: None, sending: vec![], error: None, directs: 0, drafts: Default::default(), unsent: Default::default(), stick: true, reported: String::new(), placeholder: String::new(), files: HashMap::new(), uploading: HashSet::new(), foreign: HashSet::new(), preparing: 0, home: false, dms: vec![], shown_key: String::new(), opened_unread: 0, history_closed: false, reading: false, read_broke: false, asked_seen: 0, need_full: true, new_from: None, jump_new: false, picking: false, picking_now: false, pending: vec![], attaching: Default::default(), lightbox: None, img_cache: None, looks: Default::default(), looked: None, looking: false, parsed: Default::default(), _sub }
    }

    /// The messages with files are measured again: what is known of a file changes its height.
    fn measure_files(&mut self) {
        for (i, _) in self.msgs.iter().enumerate().filter(|(_, m)| !m.files.is_empty()) {
            self.rows.measure(i..i + 1);
        }
    }

    /// The chat on screen.
    /// Tests: the chat on screen has been taken in by `sync_chat` (its key read).
    pub(crate) fn shown_key_is_current(&self) -> bool {
        self.shown_key == format!("{}|{}", self.home, self.current())
    }

    pub fn current(&self) -> String {
        self.conv.clone().unwrap_or_else(|| chat::room_conv(&self.room))
    }

    /// The chat what is written now is for: the one on screen, under a name no other ever has
    /// (`chat_of_box`).
    fn to(&self) -> String {
        chat_of_box(self.current(), self.directs)
    }

    /// The room whose chat carries the one on screen: the open room's, or for a private chat
    /// one where that person is online now or whose chat tells their phone (else any: the history
    /// is in one store).
    pub fn via(&self) -> String {
        if !self.home {
            return self.room.clone();
        }
        let cur = self.current();
        self.dms.iter().find(|d| d.conv == cur).and_then(|d| d.carrier()).or_else(chats::chat_any_room).unwrap_or_default()
    }

    /// The private chat on screen can reach its person now, as far as the user is told (`DmItem::reached`).
    pub fn dm_reaches(&self) -> bool {
        let cur = self.current();
        self.dms.iter().any(|d| d.conv == cur && d.reached())
    }
}

/// The day of a time here, to tell one day's messages from the next's.
pub(crate) fn day_of(ts: i64) -> (u16, u16, u16) {
    local_time(ts).map(|d| (d.year, d.month, d.day)).unwrap_or_default()
}

/// "today", "yesterday", "Monday, 21 December" (another year: with it).
fn day_text(ts: i64) -> SharedString {
    let day = day_of(ts);
    let now = chat::now_ms();
    if day == day_of(now) {
        return t("chat.today");
    }
    if day == day_of(now - 24 * 3600 * 1000) {
        return t("chat.yesterday");
    }
    let Some(d) = local_time(ts) else { return SharedString::default() };
    let (weekdays, months) = (t("chat.weekdays"), t("chat.months"));
    let pick = |list: &str, i: usize| list.split(',').nth(i).unwrap_or_default().to_string();
    let text = tf("chat.day", &[("weekday", &pick(&weekdays, d.weekday as usize)), ("day", &d.day), ("month", &pick(&months, (d.month as usize).saturating_sub(1)))]);
    if day.0 == day_of(now).0 { text } else { format!("{text} {}", d.year).into() }
}

pub(crate) fn when(ts: i64) -> String {
    let (Some(m), Some(now)) = (local_time(ts), local_time(chat::now_ms())) else { return String::new() };
    if (m.year, m.month, m.day) == (now.year, now.month, now.day) {
        format!("{:02}:{:02}", m.hour, m.minute)
    } else {
        format!("{:02}.{:02} {:02}:{:02}", m.day, m.month, m.hour, m.minute)
    }
}

/// `c` with its alpha set (0..1).
fn tint(c: u32, a: f32) -> Hsla {
    let mut h: Hsla = rgb(c).into();
    h.a = a;
    h
}

fn hsla(c: u32) -> Hsla {
    rgb(c).into()
}

/// What a chat read (`sync_chat`) is for: the chat on screen when it was asked.
struct ChatAsk {
    key: String,
    room: String,
    home: bool,
    conv: String,
    /// The room it was read through (`ChatPanel::via`) with the lists as they were.
    via: String,
    gen: u64,
    file_gen: u64,
    /// Everything, or only the states of `files`.
    full: bool,
    files: Vec<chat::FileRef>,
    /// `ChatPanel::looks` then.
    looks: Looks,
}

struct ChatRead {
    ask: ChatAsk,
    convs: Vec<ChatConv>,
    peers: Vec<(u64, String, String)>,
    dms: Vec<chats::DmItem>,
    msgs: Vec<MsgView>,
    files: HashMap<String, FileState>,
    uploading: HashSet<String>,
    foreign: HashSet<(String, String)>,
    looks: Looks,
}

/// Whether the card of file `id` may be of another height, of the files' states and those someone
/// still gets from us before and now: not by how far a transfer is.
fn card_changed(id: &str, was: (&HashMap<String, FileState>, &HashSet<String>), now: (&HashMap<String, FileState>, &HashSet<String>)) -> bool {
    use FileState::*;
    let same = match (was.0.get(id), now.0.get(id)) {
        (Some(Downloading { limited: a, .. }), Some(Downloading { limited: b, .. })) => a == b,
        (Some(Waiting { .. }), Some(Waiting { .. })) => true,
        (a, b) => a == b,
    };
    !same || was.1.contains(id) != now.1.contains(id)
}

/// What is on the disk of the pictures among `files`, by their states.
fn look_at_pictures<'a>(files: impl Iterator<Item = &'a chat::FileRef>, states: &HashMap<String, FileState>, known: &Looks) -> Looks {
    disk::look_at(pictures_here(files, states), known)
}

/// The files of the pictures (by name) among `files` that are here.
fn pictures_here<'a>(files: impl Iterator<Item = &'a chat::FileRef>, states: &HashMap<String, FileState>) -> Vec<std::path::PathBuf> {
    files
        .filter(|f| is_picture(f))
        .filter_map(|f| match states.get(&f.file_id) {
            Some(FileState::Done { path }) => Some(path.clone()),
            _ => None,
        })
        .collect()
}

/// A picture by its name, not the type its sender wrote (as the ones that come by themselves:
/// `chats::auto_picture`).
fn is_picture(f: &chat::FileRef) -> bool {
    chat::files::mime_of(&chat::files::safe_name(&f.name)).starts_with("image/")
}

/// After a read of the chat that panicked, the next one comes this much later.
const READ_AGAIN: Duration = Duration::from_secs(2);

/// The setting: whether links in what we send get a preview.
pub(crate) const PREVIEWS: &str = "chat.previews";

/// Whether links in what we send get a preview (unless turned off). It is made here, by asking the
/// link's site, before the message goes.
pub(crate) fn link_previews(settings: &serde_json::Map<String, serde_json::Value>) -> bool {
    settings.get(PREVIEWS).and_then(|v| v.as_bool()).unwrap_or(true)
}

/// Reads the chat (off the UI thread). STREAMER_DEBUG_CHAT_READ_SLOW_MS=<ms>: it takes that
/// much longer (tests). STREAMER_DEBUG_CHAT_READ_PANICS=<n>: the first n reads panic (tests).
fn read_chat(ask: ChatAsk) -> ChatRead {
    if let Some(n) = std::env::var("STREAMER_DEBUG_CHAT_READ_PANICS").ok().and_then(|v| v.parse::<u32>().ok()) {
        static READS: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        if READS.fetch_add(1, std::sync::atomic::Ordering::SeqCst) < n {
            panic!("a test's own");
        }
    }
    if let Some(ms) = std::env::var("STREAMER_DEBUG_CHAT_READ_SLOW_MS").ok().and_then(|v| v.parse().ok()) {
        std::thread::sleep(Duration::from_millis(ms));
    }
    if !ask.full {
        let files = ask.files.iter().map(|f| (f.file_id.clone(), chats::chat_file_state(&ask.via, &f.file_id))).collect();
        let looks = look_at_pictures(ask.files.iter(), &files, &ask.looks);
        return ChatRead { ask, convs: vec![], peers: vec![], dms: vec![], msgs: vec![], files, uploading: chats::chat_uploading(), foreign: HashSet::new(), looks };
    }
    let convs = chats::chat_convs(&ask.room);
    let peers = chats::chat_peers(&ask.room);
    let dms = chats::chat_dms();
    // Through the room as `ChatPanel::via` says, with the private chats' list just read.
    let via = if !ask.home { ask.room.clone() } else { dms.iter().find(|d| d.conv == ask.conv).and_then(|d| d.carrier()).or_else(chats::chat_any_room).unwrap_or_default() };
    let msgs = chats::chat_messages(&via, &ask.conv, SHOWN);
    let files = msgs.iter().flat_map(|m| m.files.iter()).map(|f| (f.file_id.clone(), chats::chat_file_state(&via, &f.file_id))).collect();
    let looks = look_at_pictures(msgs.iter().flat_map(|m| m.files.iter()), &files, &ask.looks);
    let foreign = msgs
        .iter()
        .filter(|m| !m.mine)
        .flat_map(|m| m.files.iter())
        .filter(|f| chats::chat_file_owner(&via, &f.file_id).is_some_and(|o| o != f.owner))
        .map(|f| (f.file_id.clone(), f.owner.clone()))
        .collect();
    ChatRead { ask, convs, peers, dms, msgs, files, uploading: chats::chat_uploading(), foreign, looks }
}

impl Shell {
    pub fn chat_seen(&self) -> u64 {
        self.chat.seen
    }

    pub fn chat_file_seen(&self) -> u64 {
        self.chat.file_seen
    }

    /// Reads the chat again when it changed (or the room or chat did). Called each draw. The
    /// reads (every chat's list, the messages, the files' states: SQLite, behind the chat's
    /// lock that a writing link thread holds) run off the UI thread, one at a time; the result
    /// is put in place when it comes (`apply_chat_read`). STREAMER_DEBUG_CHAT_READ_SYNC: read
    /// here, as before (the spoiled variant).
    pub fn sync_chat(&mut self, cx: &mut Context<Self>) {
        let room = self.snap.room.clone();
        // STREAMER_DEBUG_THEATER_READS: read at once all the same (the spoiled variant).
        let history_closed = (self.theater_on() || self.history_hidden()) && std::env::var_os("STREAMER_DEBUG_THEATER_READS").is_none();
        let shown = if !history_closed {
            chats::Shown::History
        } else if self.chat_over() {
            chats::Shown::OverStream
        } else {
            chats::Shown::Nowhere
        };
        let p = &mut self.chat;
        let gen = chats::chat_gen();
        let room_changed = p.room != room;
        if room_changed {
            p.room = room.clone();
            p.directs += 1;
            // Those of the room left: a direct connection would open the chat of the first of them.
            p.peers.clear();
            if !p.home {
                p.conv = None;
            }
            p.stick = true;
            p.images_gone.extend(p.images.drain().map(|(_, i)| i.0));
            p.need_full = true;
        }
        let visible = self.snap.connected || p.home;
        // A direct connection: its chat is the private one with the other person.
        if self.snap.direct.is_some() && p.conv.is_none() {
            if let Some(dm) = p.peers.first().and_then(|(_, k, _)| chats::chat_dm(k)) {
                let was = p.to();
                p.drafts.goes_on_as(&was, &dm);
                p.attaching.goes_on_as(&was, &dm);
                p.unsent.goes_on_as(&was, &dm);
                p.conv = Some(dm);
                p.stick = true;
                p.seen = u64::MAX;
            }
        }
        let read = p.via();
        let key = format!("{}|{}", p.home, p.current());
        if key != p.shown_key {
            // A chat opened: how much in it is unread, before it counts as seen below.
            // STREAMER_DEBUG_NO_NEW_LINE: not read (the spoiled variant: it opens at the end).
            p.opened_unread = if std::env::var_os("STREAMER_DEBUG_NO_NEW_LINE").is_none() { chats::chat_unread_of(&p.current()) } else { 0 };
            p.shown_key = key.clone();
            p.stick = true;
            p.new_from = None;
            // Said about the chat left.
            p.error = None;
            p.need_full = true;
        }
        // Its history opens again: at the first of what came meanwhile, as a chat just opened.
        if std::mem::replace(&mut p.history_closed, history_closed) && !history_closed {
            p.new_from = None;
            p.opened_unread = chats::chat_unread_of(&p.current());
            p.need_full = true;
        }
        chats::chat_viewing(visible.then(|| (read.clone(), p.current())), shown);
        if p.reading {
            return;
        }
        let file_gen = chats::chat_file_gen();
        let full = gen != p.seen || p.need_full;
        if !full && file_gen == p.file_seen {
            return;
        }
        let test = std::env::var_os("STREAMER_APP_TEST_CHAT").is_some();
        if test {
            eprintln!("test: chat reread {}", if full { "all" } else { "files only" });
        }
        let ask = ChatAsk { key, room, home: p.home, conv: p.current(), via: read, gen, file_gen, full, files: p.msgs.iter().flat_map(|m| m.files.iter()).cloned().collect(), looks: p.looks.clone() };
        p.reading = true;
        // "Read again" (MAX) asked before this read is this read; one asked during it must
        // stay: marked apart (`apply_chat_read`).
        if p.seen == u64::MAX {
            p.seen = u64::MAX - 1;
        }
        p.asked_seen = p.seen;
        if std::env::var_os("STREAMER_DEBUG_CHAT_READ_SYNC").is_some() {
            let r = read_chat(ask);
            self.apply_chat_read(r);
            return;
        }
        let task = background::start(cx, "reading the chat", move || read_chat(ask));
        cx.spawn(async move |this: WeakEntity<Shell>, cx: &mut AsyncApp| {
            let r = task.await;
            let broke = r.is_err();
            let _ = this.update(cx, |s, cx| {
                match r {
                    Ok(r) => s.apply_chat_read(r),
                    Err(e) => {
                        s.chat.error = Some(tf("notice.error", &[("msg", &e)]).to_string());
                        s.chat.read_broke = true;
                    }
                }
                cx.notify();
            });
            // Read again, but not at every draw: what broke it may still be there.
            if broke {
                cx.background_executor().timer(READ_AGAIN).await;
                let _ = this.update(cx, |s, cx| {
                    s.chat.reading = false;
                    s.chat.need_full = true;
                    cx.notify();
                });
            }
        })
        .detach();
    }

    /// Looks at the files drawn: at once at those not looked at yet, and at all of them every
    /// `LOOK_AGAIN` while the chat is drawn (one gone keeps its card, `picture_bare`). Off the UI
    /// thread. Called each draw.
    pub fn look_at_files(&mut self, cx: &mut Context<Self>) {
        const LOOK_AGAIN: Duration = Duration::from_secs(2);
        let p = &mut self.chat;
        if p.looking {
            return;
        }
        let mut wanted = pictures_here(p.msgs.iter().flat_map(|m| m.files.iter()), &p.files);
        wanted.extend(p.pending.iter().cloned());
        if wanted.iter().all(|w| p.looks.contains_key(w)) && (wanted.is_empty() || p.looked.is_some_and(|t| t.elapsed() < LOOK_AGAIN)) {
            return;
        }
        p.looking = true;
        let known = p.looks.clone();
        let task = background::start(cx, "looking at files", move || disk::look_at(wanted, &known));
        cx.spawn(async move |this: WeakEntity<Shell>, cx: &mut AsyncApp| {
            let now = task.await.unwrap_or_default();
            let _ = this.update(cx, |s, cx| {
                let p = &mut s.chat;
                p.looking = false;
                p.looked = Some(Instant::now());
                let changed = now.iter().any(|(f, l)| p.looks.get(f) != Some(l));
                // (Those of a chat left are let go; what came meanwhile stays.)
                let shown = pictures_here(p.msgs.iter().flat_map(|m| m.files.iter()), &p.files);
                p.looks.extend(now);
                p.looks.retain(|f, _| shown.contains(f) || p.pending.contains(f));
                if changed {
                    p.measure_files();
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// A read of the chat (`read_chat`) put in place, unless the room or the chat on screen
    /// changed meanwhile (then it is read again).
    fn apply_chat_read(&mut self, r: ChatRead) {
        let p = &mut self.chat;
        p.reading = false;
        if std::mem::take(&mut p.read_broke) {
            p.error = None;
        }
        if r.ask.key != p.shown_key || r.ask.room != p.room {
            p.need_full = true;
            return;
        }
        p.file_seen = r.ask.file_gen;
        let new_looks: HashSet<std::path::PathBuf> = r.looks.iter().filter(|(f, l)| p.looks.get(*f) != Some(l)).map(|(f, _)| f.clone()).collect();
        let looks_changed = |files: &HashMap<String, FileState>, id: &str| matches!(files.get(id), Some(FileState::Done { path }) if new_looks.contains(path));
        p.looks.extend(r.looks);
        if !r.ask.full {
            let was = std::mem::replace(&mut p.files, r.files);
            let uploading = std::mem::replace(&mut p.uploading, r.uploading);
            // Only the rows that may be of another height now (a picture here is taller than its
            // card was): a running transfer is read several times a second.
            for (i, m) in p.msgs.iter().enumerate() {
                if m.files.iter().any(|f| card_changed(&f.file_id, (&was, &uploading), (&p.files, &p.uploading)) || looks_changed(&p.files, &f.file_id)) {
                    p.rows.measure(i..i + 1);
                }
            }
            return;
        }
        // Asked to read again meanwhile (`seen` set to MAX): that stands.
        if p.seen == p.asked_seen {
            p.seen = r.ask.gen;
        }
        p.need_full = false;
        p.convs = r.convs;
        p.peers = r.peers;
        p.dms = r.dms;
        let msgs = r.msgs;
        // New at the end and we were at (or near) the bottom: follow it.
        let near_bottom = {
            let (off, max) = p.rows.scrolled();
            max - off < px(80.)
        };
        if msgs.last().map(|m| &m.id) != p.msgs.last().map(|m| &m.id) && (near_bottom || msgs.last().is_some_and(|m| m.mine)) {
            p.stick = true;
        }
        // Unread when opened: the line goes above the first of them (counted back from the
        // end over others' messages), and the chat opens there.
        if p.opened_unread > 0 {
            let n = p.opened_unread as usize;
            p.new_from = msgs.iter().rev().filter(|m| !m.mine && !m.folded).nth(n - 1).or_else(|| msgs.iter().find(|m| !m.mine && !m.folded)).map(|m| m.id.clone());
            p.opened_unread = 0;
            if p.new_from.is_some() {
                p.stick = false;
                p.jump_new = true;
            }
        }
        p.files = r.files;
        p.uploading = r.uploading;
        p.foreign = r.foreign;
        p.parsed.borrow_mut().retain(|id, _| msgs.iter().any(|m| &m.id == id));
        p.images_gone.extend(p.images.extract_if(|(id, _), _| !msgs.iter().any(|m| &m.id == id)).map(|(_, i)| i.0));
        p.code_scroll.borrow_mut().retain(|(id, _), _| msgs.iter().any(|m| &m.id == id));
        let old = std::mem::replace(&mut p.msgs, msgs);
        let ids = |l: &'_ [MsgView]| l.iter().map(|m| m.id.clone()).collect::<Vec<_>>();
        let (old, new) = (ids(&old), ids(&p.msgs));
        p.rows.change(&old.iter().map(String::as_str).collect::<Vec<_>>(), &new.iter().map(String::as_str).collect::<Vec<_>>());
        if !new_looks.is_empty() {
            p.measure_files();
        }
    }

    /// Opens a chat: None, the room's; Some, a private one (on "Home").
    pub fn open_conv(&mut self, conv: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        self.chat.home = conv.is_some() && self.snap.direct.is_none();
        self.chat.conv = conv;
        self.chat.stick = true;
        self.chat.seen = u64::MAX;
        self.chat.error = None;
        self.box_to_chat(window, cx);
        self.chat.input.update(cx, |i, cx| i.focus(window, cx));
        cx.notify();
    }

    pub fn toggle_chat(&mut self, cx: &mut Context<Self>) {
        self.chat.open = !self.chat.open;
        crate::set_setting("chat.open", serde_json::Value::Bool(self.chat.open));
        self.chat.seen = u64::MAX;
        cx.notify();
    }

    /// The message box holds what was written in the chat on screen: what is in it for another
    /// chat is put aside until that one is back (`drafts`). Called each draw, after `sync_chat`.
    pub fn box_to_chat(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let conv = self.chat.to();
        let p = &mut self.chat;
        let Some(new) = p.drafts.turn(&conv, || {
            let i = p.input.read(cx);
            crate::drafts::Draft { text: i.value().to_string(), cursor: i.cursor(), files: p.pending.clone() }
        }) else {
            return;
        };
        p.pending = new.files;
        // (Setting the value also forgets what Ctrl+Z would bring back: the other chat's text.)
        p.input.update(cx, |i, cx| {
            i.set_value(new.text, window, cx);
            i.set_selected_range(new.cursor..new.cursor, cx);
        });
    }

    /// Sends what is in the box (Enter). A link's preview is fetched first: off the UI thread.
    pub fn send_chat(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // The chat changed and is not drawn yet: what is in the box is not for it.
        if !self.chat.drafts.is_for(&self.chat.to()) {
            cx.notify();
            return;
        }
        // Files waiting: they go with the text, in one message. Some still looked at: so it goes
        // once they are (`attached`).
        let conv = self.chat.to();
        let more = self.chat.attaching.any_for(&conv);
        if more || !self.chat.pending.is_empty() {
            let files = std::mem::take(&mut self.chat.pending);
            self.chat.new_from = None;
            if !more {
                self.share_files(files, window, cx);
                return;
            }
            let text = self.take_box(window, cx);
            let room = self.chat.via();
            self.chat.attaching.send(attach::Send { room, conv, text, files });
            self.chat.error = None;
            cx.notify();
            return;
        }
        let text = self.chat.input.read(cx).value().to_string();
        let text = text.trim_end_matches(['\n', '\r']).to_string();
        if text.trim().is_empty() {
            return;
        }
        self.chat.input.update(cx, |i, cx| i.set_value("", window, cx));
        // Answering: what was new is read (as Discord drops the line).
        self.chat.new_from = None;
        self.send_text(self.chat.via(), conv, text, cx);
    }

    /// The box's text, for a message with files; the box is empty after.
    fn take_box(&mut self, window: &mut Window, cx: &mut Context<Self>) -> String {
        let text = self.chat.input.read(cx).value().trim_end_matches(['\n', '\r']).to_string();
        self.chat.input.update(cx, |i, cx| i.set_value("", window, cx));
        text
    }

    /// Sends `text`, off the UI thread.
    fn send_text(&mut self, room: String, conv: String, text: String, cx: &mut Context<Self>) {
        self.chat.sending.push(conv.clone());
        self.chat.error = None;
        let previews = link_previews(&settings());
        // Asked here, not in the task: two tasks could change places.
        let sent = chats::chat_send(&room, &conv, &text, previews);
        let (room_was, conv_was) = (room, conv);
        let task = background::run(cx, "sending", move || sent.recv().unwrap_or_else(|_| Err("internal error".into())));
        cx.spawn(async move |this: WeakEntity<Shell>, cx: &mut AsyncApp| {
            let r = task.await;
            let _ = this.update(cx, |s, cx| {
                if let Some(i) = s.chat.sending.iter().position(|c| *c == conv_was) {
                    s.chat.sending.swap_remove(i);
                }
                if let Err(e) = r {
                    eprintln!("chat: not sent: {e}");
                    let error = if e.contains("NobodyOnline") || e == "offline" { s.nobody_text(&conv_was, &room_was) } else if e.contains("TooBig") { t("chat.too_big").to_string() } else { tf("chat.failed", &[("e", &e)]).to_string() };
                    s.chat.unsent.add(Unsent { conv: conv_was, text, files: vec![], error });
                }
                s.chat.seen = u64::MAX;
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// What was not sent comes back to the chat it was for, once that is on screen: its text
    /// to the box, unless something new was typed there, and its files. Called each draw.
    pub fn give_back_unsent(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let free = self.chat.input.read(cx).value().is_empty();
        let conv = self.chat.to();
        let back = self.chat.unsent.take(&conv, free);
        if back.error.is_some() {
            self.chat.error = back.error;
        }
        if let Some(text) = back.text {
            self.chat.input.update(cx, |i, cx| i.set_value(text, window, cx));
        }
        for p in back.files {
            if !self.chat.pending.contains(&p) {
                self.chat.pending.push(p);
            }
        }
    }

    /// Shares files (the paperclip, or dropped on the chat), with what is in the box as their
    /// text. Big files take a moment to hash: off the UI thread.
    pub fn share_files(&mut self, paths: Vec<std::path::PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        if paths.is_empty() {
            return;
        }
        self.box_to_chat(window, cx);
        let text = self.take_box(window, cx);
        self.share(self.chat.via(), self.chat.to(), text, paths, cx);
    }

    /// Shares files in chat `conv`, with `text`.
    pub(crate) fn share(&mut self, room: String, conv: String, text: String, paths: Vec<std::path::PathBuf>, cx: &mut Context<Self>) {
        self.chat.preparing += paths.len();
        self.chat.error = None;
        let n = paths.len();
        // Asked here, not in the task (`send_text`). (Gone since they were attached: the rest go;
        // with none left the text comes back.)
        let (back_text, back_paths) = (text.clone(), paths.clone());
        let shared = chats::chat_share(&room, &conv, &text, move || disk::files_of(paths));
        let (back_room, back_conv) = (room, conv);
        let task = background::run(cx, "sharing files", move || Ok(shared.recv().unwrap_or_else(|_| Err(NotShared { error: "internal error".into(), text: back_text, files: back_paths }))));
        cx.spawn(async move |this: WeakEntity<Shell>, cx: &mut AsyncApp| {
            let r = task.await.unwrap_or_else(|e| Err(NotShared { error: e, text: String::new(), files: vec![] }));
            let _ = this.update(cx, |s, cx| {
                s.chat.preparing = s.chat.preparing.saturating_sub(n);
                if let Err(NotShared { error: e, text: back_text, files: back_paths }) = r {
                    eprintln!("chat: files not shared: {}", if e.is_empty() { "none is there" } else { &e });
                    let error = if e.is_empty() { String::new() } else if e.contains("NobodyOnline") || e == "offline" { s.nobody_text(&back_conv, &back_room) } else { tf("chat.failed", &[("e", &e)]).to_string() };
                    // Not sent: the text and the files come back, as for a message without
                    // files (they were lost, review 2026-12-02).
                    s.chat.unsent.add(Unsent { conv: back_conv, text: back_text, files: back_paths, error });
                }
                s.chat.seen = u64::MAX;
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// The picture shown big, over everything: a click anywhere (or Esc) closes it.
    pub fn render_lightbox(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let cache = self.chat.img_cache.as_ref().map(|(_, c)| c.clone());
        let Some(p) = self.chat.lightbox.clone() else {
            if let Some(c) = cache {
                c.update(cx, |c, _| c.close_big());
            }
            return None;
        };
        // Whole here, not as small as in the chat; let go when it closes.
        let big = cache.map(|c| c.update(cx, |c, cx| c.big(&p, cx)));
        let name = p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
        Some(
            div()
                .id("lightbox")
                .absolute()
                .inset_0()
                .occlude()
                .bg(gpui_kit::hsla(0., 0., 0., 0.82))
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap_3()
                .p_8()
                .cursor_pointer()
                .child(img(p).when_some(big, |i, c| i.image_cache(&c)).max_w(relative(0.92)).max_h(relative(0.85)).object_fit(ObjectFit::Contain))
                .child(div().text_sm().text_color(rgb(0xd0d0d0)).child(name))
                .on_click(cx.listener(|s, _, _, cx| {
                    s.chat.lightbox = None;
                    cx.notify();
                }))
                .into_any_element(),
        )
    }

    /// Files to go with the next message (not sent yet: Enter sends them).
    /// STREAMER_DEBUG_PASTE_SENDS: sent at once (the old way, the gate's spoiled variant).
    pub fn attach_files(&mut self, paths: Vec<std::path::PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        self.attach(move || disk::files_of(paths), None, window, cx);
    }

    /// A paste with files or a picture in it (`has_files`). With no file after all (a folder
    /// copied) its text goes to the box, as it does for any other paste.
    fn attach_pasted(&mut self, item: ClipboardItem, window: &mut Window, cx: &mut Context<Self>) {
        let text = item.text();
        self.attach(move || disk::pasted_files(&item), text, window, cx);
    }

    /// Attaches what `find` gives, looked for off the UI thread, to the chat on screen now; with
    /// nothing found `or_text` goes to its box.
    fn attach(&mut self, find: impl FnOnce() -> Vec<std::path::PathBuf> + Send + 'static, or_text: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        let id = self.chat.attaching.begin(&self.chat.to());
        let task = background::start(cx, "attaching files", move || {
            let files = find();
            let looks = disk::look_at(files.iter().cloned(), &Looks::new());
            (files, looks)
        });
        cx.spawn_in(window, async move |this: WeakEntity<Shell>, cx: &mut AsyncWindowContext| {
            let (files, looks) = task.await.unwrap_or_default();
            let _ = this.update_in(cx, |s, window, cx| {
                s.chat.looks.extend(looks);
                let nothing = files.is_empty();
                let found = s.chat.attaching.done(id, files);
                if !found.files.is_empty() && std::env::var_os("STREAMER_DEBUG_PASTE_SENDS").is_some() {
                    s.share_files(found.files, window, cx);
                } else if !found.files.is_empty() {
                    // To the box of its chat, by the next draw (`give_back_unsent`).
                    s.chat.unsent.add(Unsent { conv: found.conv.clone(), text: String::new(), files: found.files, error: String::new() });
                }
                for m in found.ready {
                    if !m.files.is_empty() {
                        s.share(m.room, m.conv, m.text, m.files, cx);
                    } else if !m.text.trim().is_empty() {
                        s.send_text(m.room, m.conv, m.text, cx);
                    }
                }
                if let Some(text) = or_text.filter(|_| nothing && s.chat.drafts.is_for(&found.conv)) {
                    s.chat.input.update(cx, |i, cx| i.replace(text, window, cx));
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Windows' file picker. It opens over the middle of the window, where the videos are,
    /// and they sit above the window (another process): it was hidden under them while the
    /// app waited for it. The videos hide while it is open (`picking`, `sync_videos_hidden`).
    pub fn pick_files(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.chat.picking = std::env::var_os("STREAMER_DEBUG_PICK_SHOWS_VIDEO").is_none();
        self.sync_videos_hidden(cx);
        if self.chat.picking_now {
            return;
        }
        self.chat.picking_now = true;
        // Ours (`picker`): it opens in Downloads, and one that never shows is closed.
        let owner = crate::system::window::main();
        let title = t("chat.attach").to_string();
        // On a thread of its own, not the background pool: the picker needs COM single-threaded
        // there, and a pool thread may have been set multithreaded by another task.
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(crate::system::picker::pick(owner, &title));
        });
        let task = background::run(cx, "choosing files", move || rx.recv().unwrap_or(Ok(crate::system::picker::Picked::Cancelled)));
        cx.spawn_in(window, async move |this: WeakEntity<Shell>, cx: &mut AsyncWindowContext| {
            let r = task.await;
            let _ = this.update_in(cx, |s, window, cx| {
                s.chat.picking = false;
                s.chat.picking_now = false;
                match r {
                    Ok(crate::system::picker::Picked::Files(paths)) => s.attach_files(paths, window, cx),
                    Ok(crate::system::picker::Picked::NotShown) => s.chat.error = Some(t("chat.picker_stuck").to_string()),
                    Ok(crate::system::picker::Picked::Cancelled) => {}
                    Err(e) => s.chat.error = Some(tf("chat.failed", &[("e", &e)]).to_string()),
                }
                if std::env::var_os("STREAMER_APP_TEST_GPUI").is_some() {
                    eprintln!("test: chat picker ended; error {}", s.chat.error.as_deref().unwrap_or("-"));
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// "Always from <name>" (`person`) or "Always in this room" on a picture waiting for a click:
    /// the right is kept (`core::file_rights`) and this picture comes now as well.
    pub(crate) fn allow_files(&mut self, person: Option<(String, String)>, file_id: String, cx: &mut Context<Self>) {
        let room = self.chat.via();
        let label = self.current.as_ref().map(|r| r.label()).unwrap_or_default();
        let work = move || {
            let scope = match person {
                Some((key, name)) => Some((backseat_core::file_rights::Scope::Person(key), name)),
                // A direct connection whose pair is not known yet: no right kept, but this
                // picture still comes (round 1 of the 0.5 review: the click did nothing).
                None => backseat_core::file_rights::room_scope(&room).map(|s| (backseat_core::file_rights::Scope::Room(s), label)),
            };
            if let Some((scope, name)) = scope {
                let _ = backseat_core::file_rights::change(scope, Some(backseat_core::file_rights::Right::Allow), name).recv();
            }
            if let Err(e) = chats::chat_download(&room, &file_id) {
                eprintln!("chat: not downloaded: {e}");
            }
        };
        // Off the UI thread: the rights file is written, the download asked for.
        background::start(cx, "allowing files", work).detach();
        cx.notify();
    }

    /// A file's button: download (a partial one is hashed again first: seconds per GB),
    /// cancel, full speed, show in Explorer. Off the UI thread; drawn again when done.
    fn file_do(&mut self, file_id: String, what: &'static str, cx: &mut Context<Self>) {
        // "Play" (0.5): a sound or video file here, in the player over the chat.
        if what == "play" {
            if let Some(FileState::Done { path }) = self.chat.files.get(&file_id).cloned() {
                let name = self.chat.msgs.iter().flat_map(|m| m.files.iter()).find(|f| f.file_id == file_id).map(|f| f.name.clone()).unwrap_or_default();
                self.open_player(path, name, cx);
            }
            return;
        }
        let room = self.chat.via();
        let run = move || -> Result<(), String> {
            match what {
                "get" => chats::chat_download(&room, &file_id)?,
                "cancel" => chats::chat_cancel(&room, &file_id),
                "full" => chats::chat_force(&room, &file_id),
                "show" => {
                    if let FileState::Done { path } = chats::chat_file_state(&room, &file_id) {
                        let _ = chats::reveal(&path);
                    }
                }
                _ => {}
            }
            Ok(())
        };
        let task = background::run(cx, "a file", run);
        cx.spawn(async move |this: WeakEntity<Shell>, cx: &mut AsyncApp| {
            let r = task.await;
            let _ = this.update(cx, |s, cx| {
                if let Err(e) = r {
                    s.chat.error = Some(tf("chat.failed", &[("e", &e)]).to_string());
                }
                s.chat.seen = u64::MAX;
                cx.notify();
            });
        })
        .detach();
    }

    /// A message's right-click menu, at the pointer: the selection as it is (a right press
    /// keeps it), the link under the pointer.
    fn open_msg_menu(&mut self, mut m: MsgMenu, at: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        m.at = at;
        m.selected = gpui_kit::base::TextSelection::selected_text(window, cx).trim().to_string();
        m.link = crate::seltext::take_right_link();
        self.chat.menu = Some(m);
        cx.notify();
    }

    /// The menu's items: (key, label).
    fn msg_menu_items(&self, m: &MsgMenu) -> Vec<(&'static str, SharedString)> {
        let mut items = vec![];
        if !m.selected.is_empty() {
            items.push(("copy", t("chat.copy")));
        } else if !m.text.trim().is_empty() {
            items.push(("copy_text", t("chat.menu_copy_text")));
        }
        if m.link.is_some() {
            items.push(("copy_link", t("chat.menu_copy_link")));
        }
        items.push(("reply", t("chat.menu_reply")));
        // Privately, from the room's chat, to someone here now.
        if !m.mine && self.chat.conv.is_none() && self.chat.peers.iter().any(|(_, k, _)| *k == m.author) {
            items.push(("dm", t("chat.menu_dm")));
        }
        if m.cancel.is_some() {
            items.push(("cancel", t("chat.cancel_message")));
        }
        items
    }

    pub fn msg_menu_pick(&mut self, what: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(m) = self.chat.menu.take() else { return };
        match what {
            "copy" => self.copy("menu:sel".into(), m.selected, cx),
            "copy_text" => self.copy("menu:text".into(), m.text, cx),
            "copy_link" => {
                if let Some(l) = m.link {
                    self.copy("menu:link".into(), l, cx)
                }
            }
            "reply" => {
                // The selection (or the message) quoted in the box, its author first, the
                // cursor after it.
                let src = if m.selected.is_empty() { m.text.as_str() } else { m.selected.as_str() };
                let mut lines: Vec<String> = src.lines().map(|l| l.trim_end().to_string()).filter(|l| !l.is_empty()).take(3).collect();
                for l in &mut lines {
                    if l.chars().count() > 120 {
                        *l = l.chars().take(120).collect::<String>() + "…";
                    }
                }
                let mut quote = String::new();
                for (i, l) in lines.iter().enumerate() {
                    if i == 0 {
                        quote.push_str(&format!("> {}: {l}\n", m.name));
                    } else {
                        quote.push_str(&format!("> {l}\n"));
                    }
                }
                let cur = self.chat.input.read(cx).value().to_string();
                let text = if cur.is_empty() || cur.ends_with('\n') { format!("{cur}{quote}") } else { format!("{cur}\n{quote}") };
                self.chat.input.update(cx, |i, cx| {
                    i.set_value(String::new(), window, cx);
                    i.insert(text, window, cx);
                    i.focus(window, cx);
                });
            }
            "dm" => {
                if let Some(c) = chats::chat_dm(&m.author) {
                    self.open_conv(Some(c), window, cx);
                }
            }
            "cancel" => {
                if let Some(id) = m.cancel {
                    self.cancel_message(id, cx);
                }
            }
            _ => {}
        }
        cx.notify();
    }

    /// Takes back a message nobody has yet. Too late: it is read again as it is, delivered.
    fn cancel_message(&mut self, id: String, cx: &mut Context<Self>) {
        background::start(cx, "taking a message back", move || chats::chat_take_back(&id)).detach();
        cx.notify();
    }

    pub fn render_msg_menu(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let m = self.chat.menu.clone()?;
        let close = |this: &mut Shell, cx: &mut Context<Shell>| {
            this.chat.menu = None;
            cx.notify();
        };
        let items = self.msg_menu_items(&m).into_iter().map(|(key, label)| {
            let icon = match key {
                "reply" => "icons/reply.svg",
                "dm" => "icons/message-square.svg",
                "copy_link" => "icons/link.svg",
                "cancel" => "icons/close.svg",
                _ => "icons/copy.svg",
            };
            // It acts on the message box, in the main window.
            crate::ui::item(SharedString::from(format!("msg-menu-{key}")), icon, label, None).on_click(cx.listener(move |this, _, window, cx| this.in_main_window(window, cx, move |s, w, cx| s.msg_menu_pick(key, w, cx))))
        });
        let card = crate::ui::menu("msg-menu", 236.).children(items);
        Some(
            crate::ui::backdrop("msg-menu-backdrop")
                .on_mouse_down(MouseButton::Left, cx.listener(move |this, _, _, cx| close(this, cx)))
                .on_mouse_down(MouseButton::Right, cx.listener(move |this, _, _, cx| close(this, cx)))
                .child(crate::ui::at(m.at, card))
                .into_any_element(),
        )
    }

    /// A key typed while the messages hold the focus (after a drag selected text): a letter
    /// goes to the message box, which takes the focus back; Ctrl+C and the rest stay here.
    /// STREAMER_DEBUG_NO_TYPE_TO_BOX: the letter goes nowhere, as before (the spoiled variant).
    fn type_after_select(&mut self, e: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if std::env::var_os("STREAMER_DEBUG_NO_TYPE_TO_BOX").is_some() {
            return;
        }
        let k = &e.keystroke;
        if k.modifiers.control || k.modifiers.alt || k.modifiers.platform || k.modifiers.function {
            return;
        }
        let Some(ch) = k.key_char.clone().filter(|c| !c.is_empty() && !c.chars().any(char::is_control)) else { return };
        cx.stop_propagation();
        self.chat.input.update(cx, |i, cx| {
            i.focus(window, cx);
            i.insert(ch, window, cx);
        });
    }

    fn copy(&mut self, key: String, text: String, cx: &mut Context<Self>) {
        // Tests (a crutch, on purpose): the clipboard is the user's, shared with their desktop;
        // a test run writes what would be copied to its log instead.
        if std::env::var_os("STREAMER_APP_TEST_GPUI").is_some() {
            eprintln!("test: chat copied {} {:?}", key.split(':').next().unwrap_or(""), text);
        } else {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
        }
        self.chat.copied = Some((key, Instant::now()));
        cx.notify();
        cx.spawn(async move |this: WeakEntity<Shell>, cx: &mut AsyncApp| {
            cx.background_executor().timer(Duration::from_millis(1600)).await;
            let _ = this.update(cx, |_, cx| cx.notify());
        })
        .detach();
    }

    fn was_copied(&self, key: &str) -> bool {
        self.chat.copied.as_ref().is_some_and(|(k, at)| k == key && at.elapsed() < Duration::from_millis(1500))
    }

    /// The chat itself: its messages (scrolling), a notice, and the box to write in. Fills
    /// the space it is given (the middle column under the stage, or "Home").
    pub fn chat_body(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        if self.chat.jump_new {
            self.chat.jump_new = false;
            let p = &mut self.chat;
            if let Some(ix) = p.new_from.as_ref().and_then(|id| p.msgs.iter().position(|m| &m.id == id)) {
                p.rows.open_at(ix);
            }
        } else if self.chat.stick {
            self.chat.stick = false;
            self.chat.rows.to_end();
        }
        let img_key = self.chat.shown_key.clone();
        if self.chat.img_cache.as_ref().is_none_or(|(k, _)| *k != img_key) {
            self.chat.img_cache = Some((img_key, crate::thumbs::Thumbs::new(cx)));
        }
        let p = &self.chat;
        let cur = p.current();
        let room_conv = chat::room_conv(&p.room);
        let private = cur != room_conv;
        // Tests only: STREAMER_DEBUG_CHAT_GROW_MS=<ms>: that long after the app starts, the
        // chat's end grows by 300 px (STREAMER_DEBUG_CHAT_GROW_PX: another height; `chat_row`) (as a
        // link's preview or a picture loaded late) and a redraw is asked for then.
        if let Some(ms) = std::env::var("STREAMER_DEBUG_CHAT_GROW_MS").ok().and_then(|v| v.parse::<u64>().ok()) {
            static ASKED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
            let at = grow_start() + std::time::Duration::from_millis(ms);
            if Instant::now() >= at {
                static TOLD: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
                if !TOLD.swap(true, std::sync::atomic::Ordering::SeqCst) {
                    eprintln!("test: chat grew by 300 px");
                    // Reported again once laid out (reports follow the app's state, not draws).
                    cx.spawn(async move |this: WeakEntity<Shell>, cx: &mut AsyncApp| {
                        cx.background_executor().timer(std::time::Duration::from_millis(1000)).await;
                        let r = this.update(cx, |s, _| {
                            let (off, max) = s.chat.rows.scrolled();
                            eprintln!("test: chat after growing: scroll {:.0}/{:.0}", f32::from(off), f32::from(max));
                            s.report_chat();
                        });
                        if r.is_err() {
                            eprintln!("test: chat after growing: no view");
                        }
                    })
                    .detach();
                }
            } else if !ASKED.swap(true, std::sync::atomic::Ordering::SeqCst) {
                cx.spawn(async move |this: WeakEntity<Shell>, cx: &mut AsyncApp| {
                    cx.background_executor().timer(at.saturating_duration_since(Instant::now()) + std::time::Duration::from_millis(50)).await;
                    let _ = this.update(cx, |_, cx| cx.notify());
                })
                .detach();
            }
        }
        let messages = if p.msgs.is_empty() {
            div().min_h_0().overflow_hidden().child(div().px_4().py_6().text_color(rgb(color::muted())).text_center().child(if private { t("chat.empty_dm") } else { t("chat.empty") }))
        } else {
            let row = std::rc::Rc::new(cx.processor(Self::chat_row));
            self.chat.rows.draw(self.chat.msgs.len(), row)
        };
        let composer = self.chat_composer(window, cx);
        let p = &self.chat;
        div()
            .id("chat")
            .flex_1()
            .min_h_0()
            .min_w_0()
            .flex()
            .flex_col()
            .child(messages.relative().flex_1().child({
                let (focus, pressed) = (p.list_focus.clone(), p.list_pressed.clone());
                canvas(|bounds, _, _| bounds, move |_, area, window, _| crate::seltext::focus_after_drag(area, focus, pressed, window)).absolute().inset_0()
            }))
            // Where the focus goes after a drag selected text (`list_focus`): nothing to press,
            // so a click never takes the focus from the message box (on the list it did).
            .child(div().absolute().size_0().track_focus(&p.list_focus).on_key_down(cx.listener(|s, e: &KeyDownEvent, window, cx| s.type_after_select(e, window, cx))))
            // A file dropped anywhere on the chat waits over the box (Enter sends it).
            .drag_over::<ExternalPaths>(|s, _, _, _| s.bg(rgb(color::hover())))
            .on_drop(cx.listener(|s, paths: &ExternalPaths, window, cx| s.attach_files(paths.paths().to_vec(), window, cx)))
            .child(composer)
            .into_any_element()
    }

    /// A message as the chat's list draws it, with the day's line and the "new" line above it.
    fn chat_row(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let p = &self.chat;
        let Some(m) = p.msgs.get(ix) else { return div().into_any_element() };
        let prev = ix.checked_sub(1).and_then(|i| p.msgs.get(i));
        let new_here = p.new_from.as_ref() == Some(&m.id);
        // A new group when the author changes or 5 minutes passed (or after the line).
        let new_day = prev.is_none_or(|x| day_of(x.ts) != day_of(m.ts));
        let head = new_here || new_day || prev.is_none_or(|x| x.author != m.author || m.ts - x.ts > 5 * 60_000);
        // "Delivered" only by our last message; one not delivered yet says so wherever it is.
        let last_mine = p.msgs.iter().rposition(|m| m.mine) == Some(ix);
        let last = ix + 1 == p.msgs.len();
        // Folded ones of one author in a row: a line for all of them, above the first.
        let first = m.folded && (new_day || prev.is_none_or(|x| !x.folded || x.author != m.author));
        let fold = first.then(|| self.folded_line(ix, cx));
        let msg = (!m.folded || p.unfolded.contains(&m.author)).then(|| self.message(ix, m, head, last_mine, cx.entity().downgrade(), window, cx));
        let line = || div().flex_1().h(px(1.)).bg(rgb(color::line()));
        div()
            .flex()
            .flex_col()
            .when(new_day, |d| d.child(div().mx_4().mt_3().mb_1().flex().items_center().gap_3().child(line()).child(div().text_xs().font_weight(FontWeight::SEMIBOLD).text_color(rgb(color::muted())).child(day_text(m.ts))).child(line())))
            .when(new_here, |d| d.child(
                div()
                    .id("new-line")
                    .mx_4()
                    .mt_3()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(div().flex_1().h(px(1.)).bg(rgb(color::live())))
                    .child(div().px_1p5().rounded_sm().bg(rgb(color::live())).text_xs().font_weight(FontWeight::BOLD).text_color(rgb(0xffffff)).child(t("chat.new"))),
            ))
            .children(fold)
            .children(msg)
            // A little air under the last one (in its row: a list scrolls by its rows alone).
            .when(last, |d| d.pb_2().children(grown().map(|h| div().flex_none().h(px(h)))))
            .into_any_element()
    }

    /// Why a message in chat `conv` of room `room` goes to nobody now: nobody is there, or the
    /// connections with those who are there are still being made.
    fn nobody_text(&self, conv: &str, room: &str) -> String {
        let coming = (conv == chat::room_conv(room) || conv == self.chat.to() && self.chat.conv.is_none()) && room == self.snap.room && chats::chat_peers(room).is_empty() && {
            let held = chats::held_keys();
            self.snap.peers.iter().any(|p| !p.me && p.outdated.is_none() && !p.relay_missed && !held.iter().any(|h| h.room == room && h.peer == p.id))
        };
        t(if coming { "chat.connecting" } else { "chat.nobody" }).to_string()
    }

    /// The chat's bottom: what stops sending, files being prepared or waiting, the message box.
    /// Under the messages in the chat; alone under the streams in the stream-first layout (Є).
    pub fn chat_composer(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let p = &self.chat;
        let cur = p.current();
        let private = cur != chat::room_conv(&p.room);
        let dm_name = p.dms.iter().find(|d| d.conv == cur).map(|d| d.name.clone()).or_else(|| p.convs.iter().find(|c| c.conv == cur).map(|c| c.name.clone())).unwrap_or_default();
        let title = if private { format!("@{dm_name}") } else { format!("# {}", t("chat.room")) };
        let can_send = if private {
            p.dm_reaches() || (self.snap.direct.is_some() && !p.peers.is_empty())
        } else {
            p.convs.iter().any(|c| c.conv == cur && c.online)
        };
        // A private chat with someone whose security key changed this run (0.5, "accept and show").
        let other = if private { chat::dm_keys(&cur).and_then(|(a, b)| chats::my_key().map(|me| if a == me { b.to_string() } else { a.to_string() })) } else { None };
        let changed = other.as_deref().is_some_and(chats::key_changed);
        let between = other.as_deref().is_some_and(chats::in_between);
        // We are hidden, and some here have an app that knows of no hidden members.
        let waits = if private { if !can_send && chats::chat_waits(&cur) { vec![dm_name.clone()] } else { vec![] } } else if p.room == self.snap.room { self.snap.hidden_waits.clone() } else { vec![] };
        let waits = (!waits.is_empty()).then(|| tf("chat.hidden_waits", &[("names", &waits.join(", "))]).to_string());
        let notice = p.error.clone().or_else(|| between.then(|| tf("chat.in_between", &[("name", &dm_name)]).to_string())).or_else(|| changed.then(|| tf("chat.key_changed", &[("name", &dm_name)]).to_string())).or(waits).or_else(|| (!can_send).then(|| self.nobody_text(&cur, &p.via())));
        let placeholder = tf("chat.write", &[("to", &title)]).to_string();
        // The placeholder follows the chat (a value set each draw only when it changed).
        let changed = p.placeholder != placeholder;
        if changed {
            let ph = placeholder.clone();
            self.chat.input.update(cx, |i, cx| i.set_placeholder(ph, window, cx));
            self.chat.placeholder = placeholder;
        }
        // A private chat with someone online here: a direct connection with them (0.5).
        let dv = backseat_core::dm_direct::view();
        let direct_btn = (private && self.dm_direct_target().is_some() && dv.outgoing.is_none() && !dv.making).then(|| {
            div().mx_4().mb_1().flex().child(crate::tip::over(
                "dm-direct-tip",
                t("dmd.button_tip"),
                gpui_kit::component::button::Button::new("dm-direct")
                    .cursor_pointer()
                    .small()
                    .icon(Icon::default().path("icons/zap.svg"))
                    .label(t("dmd.button"))
                    .on_click(cx.listener(|s, _, _, cx| s.dm_direct_invite(cx))),
            ))
        });
        let p = &self.chat;
        div()
            .flex_none()
            .flex()
            .flex_col()
            .children(direct_btn)
            .when_some(notice, |d, n| d.child(div().mx_4().mb_1().px_3().py_1p5().rounded_md().bg(rgb(0x3a3220)).text_xs().text_color(rgb(0xf0d48a)).child(n)))
            .when(p.preparing > 0, |d| d.child(div().mx_4().mb_1().text_xs().text_color(rgb(color::muted())).child(tf("chat.preparing", &[("n", &p.preparing)]))))
            .when(!p.pending.is_empty(), |d| {
                d.child(div().mx_4().mb_1().flex().flex_wrap().gap_2().children(p.pending.iter().enumerate().map(|(i, path)| {
                    let name = path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
                    let size = p.looks.get(path).map(|l| size_text(l.size)).unwrap_or_default();
                    let image = matches!(path.extension().and_then(|e| e.to_str()).map(|e| e.to_ascii_lowercase()).as_deref(), Some("png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp"));
                    div()
                        .id(("pending", i))
                        .max_w(px(260.))
                        .flex()
                        .items_center()
                        .gap_2()
                        .pl_2()
                        .pr_1()
                        .py_1()
                        .rounded_md()
                        .bg(rgb(color::input()))
                        .border_1()
                        .border_color(rgb(color::line()))
                        .child(div().text_color(rgb(color::link())).child(Icon::default().path(if image { "icons/image.svg" } else { "icons/file.svg" }).small()))
                        .child(div().flex_1().min_w_0().flex().flex_col().child(div().truncate().text_xs().text_color(rgb(color::text())).child(name)).child(div().text_xs().text_color(rgb(color::quiet())).child(size)))
                        .child(crate::icon_button("pending-x", "icons/close.svg", t("chat.unattach")).on_click(cx.listener(move |s, _, _, cx| {
                            if i < s.chat.pending.len() {
                                s.chat.pending.remove(i);
                            }
                            cx.notify();
                        })))
                })))
            })
            .child(
                div()
                    .flex_none()
                    .mx_4()
                    .mb_4()
                    .rounded_lg()
                    .bg(rgb(color::input()))
                    .flex()
                    .items_end()
                    .gap_1()
                    .pr_1()
                    .child(crate::icon_button("chat-attach", "icons/paperclip.svg", t("chat.attach")).mb_1().ml_1().on_click(cx.listener(|s, _, w, cx| s.pick_files(w, cx))))
                    .child(div().flex_1().min_w_0().child(Textarea::new(&p.input).appearance(false).on_paste({
                        // Files copied in Explorer, or a picture (a screenshot): they wait over
                        // the box, Enter sends them.
                        let shell = cx.entity().downgrade();
                        move |item, window, app| {
                            if !has_files(item) {
                                return false;
                            }
                            let _ = shell.update(app, |s, cx| s.attach_pasted(item.clone(), window, cx));
                            true
                        }
                    })))
                    .child(crate::icon_button("chat-send", "icons/send.svg", t("chat.send")).mb_1().when(p.sending.contains(&p.to()), |d| d.opacity(0.5)).on_click(cx.listener(|s, _, w, cx| s.send_chat(w, cx)))),
            )
    }
    fn message(&self, ix: usize, m: &MsgView, head: bool, last_mine: bool, shell: WeakEntity<Shell>, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let _ = window;
        let group: SharedString = format!("msg-{}", m.id).into();
        // Parsed once per message, not at every draw (the window redraws ~5 times a second
        // while live, for the preview: up to 300 messages parsed each time, review 2026-12-01).
        let blocks = self.chat.parsed.borrow_mut().entry(m.id.clone()).or_insert_with(|| std::rc::Rc::new(markup::parse(&m.text))).clone();
        let mut body = div().flex().flex_col().gap_1().min_w_0();
        for (bi, b) in blocks.iter().enumerate() {
            body = body.child(match b {
                Block::Para(spans) => self.spans(&m.id, bi, (ix * 1000 + bi) as u64, spans, shell.clone()).into_any_element(),
                Block::Quote(spans) => div().flex().gap_2().child(div().w(px(4.)).flex_none().rounded_sm().bg(rgb(color::strong()))).child(div().flex_1().min_w_0().child(self.spans(&m.id, bi, (ix * 1000 + bi) as u64, spans, shell.clone()))).into_any_element(),
                Block::Code { lang, code } => self.code_block(&m.id, bi, (ix * 1000 + bi) as u64, lang, code, cx).into_any_element(),
            });
        }
        // A preview only for a web link the text itself has: its card says where a click goes
        // (round 2 of the 0.5 review: a card named "YouTube" opened any page).
        let links = if m.embeds.is_empty() { vec![] } else { chat::markup::links(&m.text) };
        for (ei, e) in m.embeds.iter().enumerate() {
            if chat::model::web_url(&e.url) && links.iter().any(|l| *l == e.url) {
                body = body.child(self.embed(&m.id, ei, e));
            }
        }
        for f in &m.files {
            body = body.child(self.file_card(m, f, cx));
        }
        // (Copying is on code blocks only: a whole message's copy button was clutter.)
        let menu = MsgMenu { at: point(px(0.), px(0.)), selected: String::new(), link: None, name: m.name.clone(), author: m.author.clone(), mine: m.mine, text: m.text.clone(), cancel: m.can_cancel.then(|| m.id.clone()) };
        // Ours: not with anyone yet (always said), or with how many (the last one only).
        let status = match (m.mine, m.delivered) {
            (false, _) => None,
            (true, 0) => Some((t("chat.sent"), "icons/clock.svg", color::muted())),
            (true, n) => last_mine.then(|| (tf("chat.delivered", &[("n", &n)]), "icons/check.svg", color::muted())),
        };
        let (reply, more) = (menu.clone(), menu.clone());
        let tool = |id: String, icon: &'static str, tip: SharedString| {
            div()
                .id(SharedString::from(id))
                .size(px(26.))
                .flex()
                .items_center()
                .justify_center()
                .rounded_md()
                .cursor_pointer()
                .text_color(rgb(color::text()))
                .hover(|s| s.bg(rgb(color::hover())).text_color(rgb(color::bright())))
                .tooltip(crate::tip::tip(tip))
                .child(Icon::default().path(icon).small())
        };
        // What can be done with a message, by it while the pointer is on it.
        let tools = div()
            .absolute()
            .right_5()
            .top(px(-14.))
            .h(px(32.))
            .px(px(3.))
            .flex()
            .items_center()
            .gap(px(2.))
            .rounded_lg()
            .border_1()
            .border_color(rgb(color::line()))
            .bg(rgb(color::popup()))
            .invisible()
            .group_hover(group.clone(), |s| s.visible())
            // Its upper part lies over the message before: shown there too, and not that one's.
            .hover(|s| s.visible())
            .block_mouse_except_scroll()
            .child(tool(format!("reply-{}", m.id), "icons/reply.svg", t("chat.menu_reply")).on_click(cx.listener(move |s, _, window, cx| {
                s.chat.menu = Some(reply.clone());
                s.msg_menu_pick("reply", window, cx);
            })))
            .child(tool(format!("more-{}", m.id), "icons/ellipsis.svg", t("tile.more")).on_click(cx.listener(move |s, e: &ClickEvent, window, cx| s.open_msg_menu(more.clone(), e.position(), window, cx))));
        div()
            .id(SharedString::from(format!("m-{}", m.id)))
            .group(group)
            .relative()
            .px_4()
            // A little air between messages, more between authors.
            .when(head, |d| d.pt_4())
            .py_1()
            .hover(|s| s.bg(rgb(color::soft())))
            .on_mouse_down(MouseButton::Right, cx.listener(move |s, e: &MouseDownEvent, window, cx| s.open_msg_menu(menu.clone(), e.position, window, cx)))
            .flex()
            .gap_3()
            .child(if head { crate::avatar(&m.name).into_any_element() } else { div().w_8().flex_none().into_any_element() })
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .when(head, |d| d.child(div().flex().items_baseline().gap_2().child(div().font_weight(FontWeight::SEMIBOLD).text_color(rgb(color::bright())).child(m.name.clone())).child(div().text_xs().text_color(rgb(color::muted())).child(when(m.ts)))))
                    .child(body)
                    .children(status.map(|(text, icon, c)| div().pt_0p5().flex().items_center().gap_1().text_xs().text_color(rgb(c)).child(Icon::default().path(icon).xsmall()).child(text).when(m.can_cancel, |d| {
                        let id = m.id.clone();
                        d.child(
                            div()
                                .id(SharedString::from(format!("cancel-{id}")))
                                .ml_1()
                                .cursor_pointer()
                                .text_color(rgb(color::link()))
                                .hover(|s| s.underline())
                                .child(t("chat.cancel"))
                                .on_click(cx.listener(move |s, _, _, cx| s.cancel_message(id.clone(), cx))),
                        )
                    }))),
            )
            .child(tools)
            .into_any_element()
    }

    /// A paragraph's spans as one text: styles as highlights, links and spoilers clickable.
    fn spans(&self, id: &str, bi: usize, order: u64, spans: &[Span], shell: WeakEntity<Shell>) -> impl IntoElement {
        let mut text = String::new();
        let mut hl: Vec<(std::ops::Range<usize>, HighlightStyle)> = vec![];
        let mut clicks: Vec<(std::ops::Range<usize>, Option<String>, usize)> = vec![];
        let mut hidden: Vec<std::ops::Range<usize>> = vec![];
        // `code` in the font of the code blocks.
        let mut fonts: Vec<(std::ops::Range<usize>, SharedString)> = vec![];
        for (si, s) in spans.iter().enumerate() {
            let start = text.len();
            text.push_str(&s.text);
            let r = start..text.len();
            let st = s.style;
            let shown = !st.spoiler || self.chat.revealed.contains(&(id.to_string(), bi * 1000 + si));
            let mut h = HighlightStyle::default();
            if st.bold {
                h.font_weight = Some(FontWeight::BOLD);
            }
            if st.italic {
                h.font_style = Some(FontStyle::Italic);
            }
            if st.strike {
                h.strikethrough = Some(StrikethroughStyle { thickness: px(1.), color: Some(hsla(color::text())) });
            }
            if st.code {
                h.background_color = Some(hsla(color::code()));
                h.color = Some(hsla(0xe3e5e8));
                // Neighbours in one range: an override takes only the runs that lie wholly in it.
                match fonts.last_mut() {
                    Some((l, _)) if l.end == r.start => l.end = r.end,
                    _ if r.is_empty() => {}
                    _ => fonts.push((r.clone(), CODE_FONT.into())),
                }
            }
            if s.link.is_some() {
                h.color = Some(hsla(color::link()));
                h.underline = Some(UnderlineStyle { thickness: px(1.), color: Some(hsla(color::link())), wavy: false });
            }
            if st.spoiler && !shown {
                hidden.push(r.clone());
                h.background_color = Some(hsla(0x1a1b1e));
                h.color = Some(hsla(0x1a1b1e));
                h.underline = None;
            } else if st.spoiler {
                h.background_color = Some(hsla(0x3a3c42));
            }
            if h != HighlightStyle::default() && !r.is_empty() {
                hl.push((r.clone(), h));
            }
            if s.link.is_some() || (st.spoiler && !shown) {
                clicks.push((r, s.link.clone().filter(|_| shown), bi * 1000 + si));
            }
        }
        let ranges: Vec<_> = clicks.iter().map(|c| c.0.clone()).collect();
        let links: Vec<_> = clicks.iter().map(|c| c.1.clone()).collect();
        let id_s = id.to_string();
        // Selectable (copied with Ctrl+C), links and spoilers still clicked (`seltext`).
        // STREAMER_DEBUG_TEXT_UNSELECTABLE: InteractiveText, as before (the spoiled variant).
        if std::env::var_os("STREAMER_DEBUG_TEXT_UNSELECTABLE").is_some() {
            let styled = StyledText::new(text).with_highlights(hl).with_font_family_overrides(fonts);
            return div().min_w_0().text_color(rgb(color::text())).child(InteractiveText::new(SharedString::from(format!("t-{id}-{bi}")), styled).on_click(ranges, move |i, _, cx| {
                let (_, link, key) = clicks[i].clone();
                match link {
                    Some(u) => open_link(&u, cx),
                    None => {
                        let _ = shell.update(cx, |s, cx| {
                            s.chat.revealed.insert((id_s.clone(), key));
                            cx.notify();
                        });
                    }
                }
            })).into_any_element();
        }
        div().min_w_0().text_color(rgb(color::text())).child(crate::seltext::ChatText::new(SharedString::from(format!("t-{id}-{bi}")), text, hl, tint(color::accent(), 0.35)).fonts(fonts).order(order).links(links).hidden(hidden, t("chat.spoiler_copied")).on_click(ranges, move |i, _, cx| {
            let (_, link, key) = clicks[i].clone();
            match link {
                Some(u) => open_link(&u, cx),
                None => {
                    let _ = shell.update(cx, |s, cx| {
                        s.chat.revealed.insert((id_s.clone(), key));
                        cx.notify();
                    });
                }
            }
        }))
        .into_any_element()
    }

    fn code_block(&self, id: &str, bi: usize, order: u64, lang: &str, code: &str, cx: &mut Context<Self>) -> impl IntoElement {
        let key = format!("code:{id}:{bi}");
        let copied = self.was_copied(&key);
        let code_s = code.to_string();
        let sideways = self.chat.code_scroll.borrow_mut().entry((id.to_string(), bi)).or_default().clone();
        let lines: Vec<String> = code.split('\n').map(|l| {
            let l = l.strip_suffix('\r').unwrap_or(l).replace('\t', "    ");
            if l.is_empty() { " ".to_string() } else { l }
        }).collect();
        div()
            .mt_1()
            .rounded_md()
            .bg(rgb(color::code()))
            .border_1()
            .border_color(rgb(color::side()))
            .flex()
            .flex_col()
            .child(
                div()
                    .flex()
                    .items_center()
                    .px_3()
                    .pt_1()
                    .child(div().flex_1().text_xs().text_color(rgb(color::quiet())).child(if lang.is_empty() { t("chat.code").to_string() } else { lang.to_string() }))
                    .child(
                        Button::new(SharedString::from(format!("copy-{key}")))
                            .ghost()
                            .xsmall()
                            .cursor_pointer()
                            .when(copied, |b| b.text_color(rgb(color::green())))
                            .icon(Icon::default().path(if copied { "icons/check.svg" } else { "icons/copy.svg" }))
                            .label(t(if copied { "chat.copied" } else { "chat.copy" }))
                            .on_click(cx.listener(move |s, _, _, cx| s.copy(key.clone(), code_s.clone(), cx))),
                    ),
            )
            .child(crate::ui::sideways(SharedString::from(format!("code-{id}-{bi}")), &sideways, lines.into_iter().enumerate().map(|(li, l)| {
                // Each line selectable (a part of the code copied with Ctrl+C), as the text.
                // STREAMER_DEBUG_CODE_UNSELECTABLE: plain lines, as before (the spoiled variant).
                if std::env::var_os("STREAMER_DEBUG_CODE_UNSELECTABLE").is_some() {
                    l.into_any_element()
                } else {
                    crate::seltext::ChatText::new(SharedString::from(format!("c-{id}-{bi}-{li}")), l, vec![], tint(color::accent(), 0.35)).order(order).into_any_element()
                }
            })).pt_0p5().font_family(CODE_FONT).text_size(px(13.)).text_color(rgb(0xdbdee1)))
    }

    /// A file in a message: a picture shows once it is here; every file has its card (name,
    /// size, how it stands, what can be done: download, cancel, show in its folder).
    fn file_card(&self, m: &MsgView, f: &chat::FileRef, cx: &mut Context<Self>) -> AnyElement {
        let state = if self.chat.foreign.contains(&(f.file_id.clone(), f.owner.clone())) { FileState::Failed { why: chat::files::CLASH.into() } } else { self.chat.files.get(&f.file_id).cloned().unwrap_or(FileState::Remote) };
        let id = f.file_id.clone();
        let btn = |label: SharedString, what: &'static str, primary: bool| {
            let id = id.clone();
            Button::new(SharedString::from(format!("file-{what}-{id}")))
                .small()
                .cursor_pointer()
                .when(primary, |b| b.primary())
                .label(label)
                .on_click(cx.listener(move |s, _, _, cx| s.file_do(id.clone(), what, cx)))
        };
        // (Whole percents: each change of the value is animated, the window drawn at full rate.)
        let bar = |done: u64, size: u64| Progress::new(SharedString::from(format!("file-bar-{id}"))).xsmall().value((done as f32 / size.max(1) as f32 * 100.).floor());
        let (line, actions, progress): (String, Vec<Button>, Option<Progress>) = match &state {
            FileState::Done { .. } if m.mine => {
                let ups = chats::chat_uploads(&self.chat.room, &f.file_id);
                let mut line = if ups.is_empty() { t("chat.shared").to_string() } else { ups.iter().map(|(n, s, z)| if s >= z { tf("chat.got_it", &[("name", n)]).to_string() } else { tf("chat.uploading", &[("name", n), ("pct", &(s * 100 / (*z).max(1)))]).to_string() }).collect::<Vec<_>>().join(", ") };
                let mut acts = vec![btn(t("chat.show_folder"), "show", false)];
                // Slowed only while someone still gets it: once all have it, no such note or
                // button (2026-12-01: both stayed after the file was sent).
                if ups.iter().any(|(_, s, z)| s < z) && chats::chat_upload_limited(&self.chat.room, &f.file_id) {
                    line = format!("{line} · {}", t("chat.limited"));
                    acts.insert(0, btn(t("chat.full_speed"), "full", false));
                }
                // While anyone still gets it, how far they are (all of them together).
                let going: Vec<_> = ups.iter().filter(|(_, s, z)| s < z).collect();
                let progress = (!going.is_empty()).then(|| bar(going.iter().map(|(_, s, _)| *s).sum(), going.iter().map(|(_, _, z)| *z).sum()));
                (line, acts, progress)
            }
            FileState::Done { .. } => (t("chat.downloaded").to_string(), vec![btn(t("chat.show_folder"), "show", false)], None),
            FileState::Remote if m.mine => (t("chat.not_here").to_string(), vec![], None),
            FileState::Remote => (String::new(), vec![btn(t("chat.download"), "get", true)], None),
            FileState::Waiting { received } => (if chats::chat_needs_direct(&self.chat.room, &f.file_id) { t("chat.needs_direct") } else { tf("chat.waiting", &[("name", &m.name)]) }.to_string(), vec![btn(t("chat.cancel"), "cancel", false)], Some(bar(*received, f.size))),
            FileState::Downloading { received, size, bps, limited } => {
                let mut acts = vec![btn(t("chat.cancel"), "cancel", false)];
                if *limited {
                    acts.insert(0, btn(t("chat.full_speed"), "full", false));
                }
                (format!("{} / {} · {}/s{}", size_text(*received), size_text(*size), size_text(*bps), if *limited { format!(" · {}", t("chat.limited")) } else { String::new() }), acts, Some(bar(*received, *size)))
            }
            // A clash (another file said under this id) has nothing to try again: "Retry" there
            // fetched the other owner's file (round 3 of the 0.5 review).
            FileState::Failed { why } if why == chat::files::CLASH => (tf("chat.file_failed", &[("why", why)]).to_string(), vec![], None),
            FileState::Failed { why } => (tf("chat.file_failed", &[("why", why)]).to_string(), vec![btn(t("chat.retry"), "get", true)], None),
        };
        // A sound or video file here: "Play" first (the player checks what is inside).
        let mut actions = actions;
        if matches!(state, FileState::Done { .. }) && chat::files::media_name(&f.name).is_some() {
            actions.insert(0, btn(t("player.play"), "play", true));
        }
        let is_picture = is_picture(f);
        // What is inside counts, not the name (0.5): a program named "cat.png" is no picture,
        // and a picture too big to show safely is shown as a file.
        let assess = if m.mine { chat::files::Assessment::default() } else { chats::file_assessment(&f.file_id, &f.name) };
        let shows = |p: &std::path::Path| is_picture && !assess.mismatch && self.picture_dims(p).is_some();
        let picture = match &state {
            FileState::Done { path } if shows(path) => Some(path.clone()),
            _ => None,
        };
        let icon = if is_picture && !assess.mismatch { "icons/image.svg" } else { "icons/file.svg" };
        // A picture that is here and has nothing going on (no one still getting it, nothing to
        // speed up) shows alone: its name, size and "show in folder" in a small overlay in its
        // corner while the mouse is over it. The card under it took more eye than the picture
        // (2026-12-04). STREAMER_DEBUG_PICTURE_CARD: the card as before (the spoiled variant).
        let bare = picture.is_some() && self.picture_bare(f, &state, m.mine);
        // Said under the card: it can run something, or it is not what its name says.
        let warning = (!m.mine).then(|| if assess.mismatch { Some(t("chat.file_mismatch")) } else if assess.dangerous { Some(t("chat.file_dangerous")) } else { None }).flatten();
        // A picture from someone else that waits for a click: it may come by itself from now on
        // (0.5: nothing comes by itself until allowed, for the person or for the room).
        let offer_allow = !m.mine && is_picture && f.size <= chat::files::AUTO_IMAGE && matches!(state, FileState::Remote) && !self.chat.room.is_empty();
        let gname = SharedString::from(format!("pic-{id}"));
        let (fid, tip) = (id.clone(), format!("{} · {}", chat::files::safe_name(&f.name), size_text(f.size)));
        let overlay = bare.then(|| {
            div()
                .absolute()
                .top_1p5()
                .right_1p5()
                .invisible()
                .group_hover(gname.clone(), |s| s.visible())
                // Tests (a crutch): shown without the mouse over it, for a picture of the window.
                .when(std::env::var_os("STREAMER_DEBUG_PICTURE_OVERLAY").is_some(), |d| d.visible())
                .flex()
                .items_center()
                .gap_1()
                .max_w(px(300.))
                .pl_2()
                .pr_0p5()
                .py_0p5()
                .rounded_md()
                .bg(rgba(0x000000b8))
                .text_xs()
                .text_color(rgb(0xe8e8e8))
                .child(div().min_w_0().truncate().child(tip.clone()))
                .child(
                    div()
                        .id(SharedString::from(format!("file-show-{fid}")))
                        .flex_none()
                        .p_1()
                        .rounded_sm()
                        .cursor_pointer()
                        .hover(|s| s.bg(rgba(0xffffff26)))
                        .child(Icon::default().path("icons/folder-open.svg").small())
                        .tooltip(crate::tip::tip(t("chat.show_folder")))
                        .on_click(cx.listener(move |s, _, _, cx| {
                            // Not the lightbox under it as well.
                            cx.stop_propagation();
                            s.file_do(fid.clone(), "show", cx);
                        })),
                )
        });
        // As wide as it may be (320 px), not as its content: in one's own message the card
        // shrank to its content and the name and its line were a letter wide (2026-12-01).
        div()
            .mt_1()
            .w_full()
            .max_w(px(320.))
            .flex()
            .flex_col()
            .gap_1()
            .when_some(picture, |d, p| {
                let sid = id.clone();
                d.child(
                    div()
                        .id(SharedString::from(format!("file-img-{sid}")))
                        .group(gname.clone())
                        .relative()
                        .self_start()
                        .rounded_md()
                        .overflow_hidden()
                        .cursor_pointer()
                        .max_h(px(240.))
                        // As big as the picture shown (its own shape, within 320x240): the box
                        // was 320x240 whatever the shape, a wide picture letterboxed in it, and
                        // the corner overlay hung over the empty band above it (2026-12-04).
                        .when_some(self.picture_box(&p), |d, (w, h)| d.w(px(w)).h(px(h)))
                        .child(crate::thumbs::shown(&p, self.chat.img_cache.as_ref().map(|(_, c)| c.clone()), self.picture_box(&p)))
                        .children(overlay)
                        .on_click(cx.listener(move |s, _, _, cx| {
                            // Bigger, over the window.
                            let _ = &sid;
                            s.chat.lightbox = Some(p.clone());
                            cx.notify();
                        })),
                )
            })
            .when(!bare, |d| {
                d.child(
                    div()
                        .rounded_md()
                        .bg(rgb(color::side()))
                        .border_1()
                        .border_color(rgb(color::line()))
                        .p_2p5()
                        .flex()
                        .flex_col()
                        .gap_1p5()
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_2()
                                .child(Icon::default().path(icon).text_color(rgb(color::muted())))
                                .child(div().flex_1().min_w_0().flex().flex_col().child(div().truncate().text_color(rgb(color::link())).child(chat::files::safe_name(&f.name))).child(div().text_xs().text_color(rgb(color::quiet())).child(if line.is_empty() { size_text(f.size) } else { format!("{} · {line}", size_text(f.size)) }))),
                        )
                        // The buttons on a line of their own: beside the name, two long ones (in
                        // Russian) left the name and its line a letter wide (2026-12-01).
                        .when(!actions.is_empty(), |d| d.child(div().flex().flex_wrap().gap_1p5().children(actions)))
                        .when(offer_allow, |d| {
                            let (k1, k2) = (m.author.clone(), m.author.clone());
                            let (n1, id1, id2) = (m.name.clone(), id.clone(), id.clone());
                            let small = |key: &'static str, label: SharedString| div().id(SharedString::from(format!("file-{key}-{}", f.file_id))).flex_none().px_2().py_0p5().rounded_md().cursor_pointer().text_xs().text_color(rgb(color::muted())).hover(|s| s.bg(rgb(color::select())).text_color(rgb(color::text()))).child(label);
                            d.child(
                                div()
                                    .flex()
                                    .flex_wrap()
                                    .gap_1()
                                    .child(small("allow-person", tf("files.always_from", &[("name", &m.name)])).on_click(cx.listener(move |s, _, _, cx| s.allow_files(Some((k1.clone(), n1.clone())), id1.clone(), cx))))
                                    .child(small("allow-room", t("files.always_here")).on_click(cx.listener(move |s, _, _, cx| {
                                        let _ = &k2;
                                        s.allow_files(None, id2.clone(), cx)
                                    }))),
                            )
                        })
                        .when_some(warning, |d, w| d.child(div().flex().items_start().gap_1p5().text_xs().text_color(rgb(0xf0b232)).child(Icon::default().path("icons/triangle-alert.svg").xsmall()).child(div().min_w_0().child(w))))
                        .children(progress),
                )
            })
            .into_any_element()
    }

    /// A picture's own size, if it is one to show (`disk::Look`).
    fn picture_dims(&self, path: &std::path::Path) -> Option<(u32, u32)> {
        self.chat.looks.get(path)?.picture
    }

    /// A picture that is here with nothing going on (no one still getting it from us) shows
    /// alone, its name and "show in folder" in an overlay in its corner; any other file, or a
    /// picture still on its way, keeps its card. STREAMER_DEBUG_PICTURE_CARD: always the card
    /// (the spoiled variant).
    fn picture_bare(&self, f: &chat::FileRef, state: &FileState, mine: bool) -> bool {
        // A picture file gone or empty keeps its card: with nothing to show the message was
        // left blank, its name and folder button out of reach (review 2026-12-04).
        matches!(state, FileState::Done { path } if self.chat.looks.get(path).is_some_and(|l| l.size > 0))
            && is_picture(f)
            && !(mine && chats::chat_uploads(&self.chat.room, &f.file_id).iter().any(|(_, s, z)| s < z))
            && std::env::var_os("STREAMER_DEBUG_PICTURE_CARD").is_none()
    }

    /// A picture's size in the chat: its own shape, within 320x240, never bigger than it is.
    /// STREAMER_DEBUG_PICTURE_BOX: the whole 320x240 box, the old way (the spoiled variant).
    fn picture_box(&self, path: &std::path::Path) -> Option<(f32, f32)> {
        if std::env::var_os("STREAMER_DEBUG_PICTURE_BOX").is_some() {
            return None;
        }
        let (w, h) = self.picture_dims(path)?;
        let scale = (320. / w as f32).min(240. / h as f32).min(1.);
        Some(((w as f32 * scale).round().max(1.), (h as f32 * scale).round().max(1.)))
    }

    fn embed(&self, id: &str, ei: usize, e: &chat::Embed) -> AnyElement {
        // By where it goes, not by what the sender called it.
        let youtube = backseat_core::is_youtube(&e.url);
        let url = e.url.clone();
        let image = self.chat.images.get(&(id.to_string(), ei)).cloned();
        let (u1, u2) = (url.clone(), url.clone());
        div()
            .mt_1()
            .max_w(px(320.))
            .rounded_md()
            .bg(rgb(color::side()))
            .border_l_4()
            .border_color(rgb(if youtube { 0xff0033 } else { 0x4e5058 }))
            .p_3()
            .flex()
            .flex_col()
            .gap_1()
            .child(div().text_xs().text_color(rgb(color::muted())).child({
                // A host in other letters than Latin ones (a look-alike of a known one?) marked.
                let h = backseat_core::link_host(&e.url);
                if h.is_ascii() && !h.split('.').any(|l| l.starts_with("xn--")) { h } else { format!("⚠ {h}") }
            }))
            .child(div().id(SharedString::from(format!("embed-title-{id}-{ei}"))).cursor_pointer().text_color(rgb(color::link())).font_weight(FontWeight::SEMIBOLD).hover(|s| s.underline()).child(e.title.clone()).on_click(move |_, _, cx| open_web(&u1, cx)))
            .when(!e.description.is_empty(), |d| d.child(div().text_xs().text_color(rgb(color::text())).line_clamp(3).child(e.description.clone())))
            .when_some(image, |d, (img_src, ratio)| {
                d.child(
                    div()
                        .id(SharedString::from(format!("embed-img-{id}-{ei}")))
                        .relative()
                        .mt_1()
                        .rounded_md()
                        .overflow_hidden()
                        .cursor_pointer()
                        .child(img(move |window: &mut Window, cx: &mut App| window.use_asset::<crate::thumbs::Preview>(&img_src, cx)).w_full().aspect_ratio(ratio).object_fit(ObjectFit::Contain))
                        .when(youtube, |d| d.child(div().absolute().inset_0().flex().items_center().justify_center().child(div().size_12().rounded_full().bg(rgba(0x000000aa)).flex().items_center().justify_center().text_color(rgb(color::bright())).child(Icon::default().path("icons/play.svg")))))
                        .on_click(move |_, _, cx| open_web(&u2, cx)),
                )
            })
            .into_any_element()
    }

    /// Decodes new preview pictures once (base64 to an image), for the messages on screen.
    pub fn chat_images(&mut self, cx: &mut App) {
        use base64::Engine as _;
        for i in self.chat.images_gone.drain(..) {
            cx.remove_asset::<crate::thumbs::Preview>(&i);
        }
        for m in self.chat.msgs.iter().filter(|m| !m.folded || self.chat.unfolded.contains(&m.author)) {
            for (ei, e) in m.embeds.iter().enumerate() {
                let k = (m.id.clone(), ei);
                if self.chat.images.contains_key(&k) {
                    continue;
                }
                let Some(b) = e.thumb.as_ref().and_then(|t| base64::engine::general_purpose::STANDARD.decode(t).ok()) else { continue };
                // 40 KB may still claim a huge picture (a small PNG of 50000x50000 eats the
                // memory when decoded): its header looked at first; 1 MP and 1600 a side at most (a 2 KB
                // PNG of 4096x4096 was 64 MB decoded, two a message: round 2 of the 0.5 review).
                let dims = image::ImageReader::new(std::io::Cursor::new(&b)).with_guessed_format().ok().and_then(|r| r.into_dimensions().ok());
                let Some((w, h)) = dims.filter(|&(w, h)| w > 0 && h > 0 && w <= 1600 && h <= 1600 && (w as u64) * (h as u64) <= 1_000_000) else { continue };
                // PNG or JPEG only (`chat::model::thumb_kind_ok`): an animated one of many frames
                // fits in 40 KB and fills the memory when drawn (round 1 of the 0.5 review).
                let fmt = if b.starts_with(&[0x89, b'P', b'N', b'G']) {
                    ImageFormat::Png
                } else if b.starts_with(&[0xFF, 0xD8, 0xFF]) {
                    ImageFormat::Jpeg
                } else {
                    continue;
                };
                self.chat.images.insert(k, (Arc::new(Image::from_bytes(fmt, b)), w as f32 / h as f32));
            }
        }
    }

    /// Tests only (STREAMER_APP_TEST_GPUI): the chat as shown, when it changes.
    pub fn report_chat(&mut self) {
        if std::env::var_os("STREAMER_APP_TEST_GPUI").is_none() {
            return;
        }
        let p = &self.chat;
        let file = |f: &chat::FileRef| {
            let st = match p.files.get(&f.file_id) {
                Some(FileState::Done { .. }) => "done".to_string(),
                Some(FileState::Downloading { received, size, .. }) => format!("at {}%", received * 100 / (*size).max(1)),
                Some(FileState::Waiting { .. }) => "waiting".into(),
                Some(FileState::Failed { why }) => format!("failed {why}"),
                _ => "remote".into(),
            };
            let ups: Vec<String> = chats::chat_uploads(&p.room, &f.file_id).iter().map(|(n, s, z)| format!("{n} {}%", s * 100 / (*z).max(1))).collect();
            let mine = p.msgs.iter().any(|m| m.mine && m.files.iter().any(|x| x.file_id == f.file_id));
            // As the card decides (`file_card`): a picture by what is inside, not too big.
            let a = if mine { chat::files::Assessment::default() } else { chats::file_assessment(&f.file_id, &f.name) };
            let is_picture = is_picture(f);
            let shows = matches!(p.files.get(&f.file_id), Some(FileState::Done { path }) if is_picture && !a.mismatch && self.picture_dims(path).is_some());
            let bare = shows && p.files.get(&f.file_id).is_some_and(|st| self.picture_bare(f, st, mine));
            let flags = format!("{}{}", if a.dangerous { " danger" } else { "" }, if a.mismatch { " mismatch" } else { "" });
            // A picture's box as shown (w x h), or "-" when it takes the whole 320x240.
            let boxed = match p.files.get(&f.file_id) {
                Some(FileState::Done { path }) if bare => format!(" box {}", self.picture_box(path).map_or("-".to_string(), |(w, h)| format!("{w}x{h}"))),
                _ => String::new(),
            };
            format!(" [file {} {st}{}{}{boxed}{flags}]", f.name, if ups.is_empty() { String::new() } else { format!(" up {}", ups.join(",")) }, if bare { " bare" } else { "" })
        };
        let msgs: Vec<String> = p.msgs.iter().map(|m| format!("{}{}:{}{}{}", if m.folded { "folded " } else { "" }, m.name, m.text.replace('\n', "\\n"), if m.embeds.is_empty() { String::new() } else { format!(" [embed {}]", m.embeds.iter().map(|e| format!("{}|{}|thumb {}", e.site, e.title, e.thumb.as_ref().map_or(0, |t| t.len()))).collect::<Vec<_>>().join(",")) }, m.files.iter().map(&file).collect::<String>())).collect();
        let convs: Vec<String> = p.convs.iter().map(|c| format!("{}{}:{}", if c.key.is_some() { "@" } else { "#" }, c.name, c.unread)).collect();
        // Rooms' and private chats' (counted apart: Home's badge).
        let unread: u32 = chats::chat_unread_rooms().values().sum::<u32>() + chats::chat_unread_dms();
        // The "new" line: before which message (its index), and how far the chat is scrolled.
        let new_ix = p.new_from.as_ref().and_then(|id| p.msgs.iter().position(|m| &m.id == id)).map_or("-".to_string(), |i| i.to_string());
        let line = format!(
            "open {}; home {}; conv {}; convs [{}]; peers {}; unread {unread}; msgs [{}]; new {new_ix}; scroll {:.0}/{:.0}; pending {}",
            p.open,
            p.home,
            if p.conv.is_some() { "dm" } else { "room" },
            convs.join(" "),
            p.peers.len(),
            msgs.join(" | "),
            f32::from(p.rows.scrolled().0),
            f32::from(p.rows.scrolled().1),
            p.pending.len()
        );
        if line != p.reported {
            eprintln!("test: chat {line}");
            self.chat.reported = line;
        }
    }
}

/// "\n", "\t" and "\\" in a test step's text.
fn unescape(s: &str) -> String {
    let mut out = String::new();
    let mut it = s.chars();
    while let Some(c) = it.next() {
        match (c, c == '\\') {
            (_, true) => match it.next() {
                Some('n') => out.push('\n'),
                Some('t') => out.push('\t'),
                Some(o) => out.push(o),
                None => out.push('\\'),
            },
            (c, false) => out.push(c),
        }
    }
    out
}

/// A preview's link: opened only when it is a web address (`chat::model::web_url`; one kept
/// from before the check came is not opened).
fn open_web(u: &str, cx: &mut App) {
    if chat::model::web_url(u) {
        open_link(u, cx);
    } else {
        eprintln!("chat: a preview's link that is not a web address was not opened");
    }
}

/// A link in a message opened in the browser; a test run logs it instead (a crutch, on purpose:
/// no browser opened on the user's desktop).
fn open_link(u: &str, cx: &mut App) {
    // A web address only, nothing a command line could take otherwise (round 4 of the 0.5
    // review: a text link with a backslash went elsewhere than it showed).
    if !chat::model::web_url(u) || u.contains(['"', '<', '>', '^', '`']) {
        eprintln!("chat: a link that is not a plain web address was not opened");
        return;
    }
    if std::env::var_os("STREAMER_APP_TEST_GPUI").is_some() {
        eprintln!("test: chat open url {u}");
    } else {
        cx.open_url(u);
    }
}

/// Tests only: STREAMER_APP_TEST_CHAT="secs|action|arg;;..." drives the chat as a user would,
/// each step that many seconds after the room opened: "send|text" (typed into the box, then
/// sent as Enter does; \n and \t in it are a new line and a tab), "dm|Name" (that person's
/// private chat), "room" (the room's chat), "copycode" (the copy button of the newest code
/// block: the same call as its click), "hide" / "show" (the column), "select" / "click" (below).
pub fn test_chat(window: &mut Window, cx: &mut Context<Shell>) {
    let Ok(spec) = std::env::var("STREAMER_APP_TEST_CHAT") else { return };
    let steps: Vec<(u64, String, String)> = spec
        .split(";;")
        .filter_map(|s| {
            let mut p = s.splitn(3, '|');
            Some((p.next()?.trim().parse().ok()?, p.next()?.to_string(), unescape(p.next().unwrap_or(""))))
        })
        .collect();
    cx.spawn_in(window, async move |this: WeakEntity<Shell>, cx: &mut AsyncWindowContext| {
        let executor = cx.background_executor().clone();
        // From the moment the room is open.
        for _ in 0..240 {
            if this.update(cx, |s, _| s.snap.connected).unwrap_or(false) {
                break;
            }
            executor.timer(Duration::from_millis(250)).await;
        }
        let mut t0 = Instant::now();
        for (at, action, arg) in steps {
            // "waitpeer": waits (up to an hour) for someone in the chat; later steps count from then.
            if action == "waitpeer" {
                for _ in 0..14_400 {
                    if this.update(cx, |s, _| !s.chat.peers.is_empty()).unwrap_or(false) {
                        break;
                    }
                    executor.timer(Duration::from_millis(250)).await;
                }
                eprintln!("test: chat someone came");
                t0 = Instant::now();
                continue;
            }
            // "echo": from now on (an hour), answers each new message from someone else in the
            // chat it came in, and downloads the files they share.
            if action == "echo" {
                let me = this.clone();
                let ex = executor.clone();
                cx.spawn(async move |cx: &mut AsyncWindowContext| {
                    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
                    let started = Instant::now();
                    let mut first = true;
                    while started.elapsed() < Duration::from_secs(3600) {
                        ex.timer(Duration::from_millis(700)).await;
                        let todo = me.update(cx, |s, _| {
                            let room = s.chat.room.clone();
                            let mut convs: Vec<String> = chats::chat_convs(&room).into_iter().map(|c| c.conv).collect();
                            convs.extend(s.chat.peers.iter().filter_map(|(_, k, _)| chats::chat_dm(k)));
                            convs.dedup();
                            let mut out = vec![];
                            for c in convs {
                                for m in chats::chat_messages(&room, &c, 50) {
                                    if seen.insert(m.id.clone()) && !m.mine && !first {
                                        out.push((room.clone(), c.clone(), m));
                                    }
                                }
                            }
                            first = false;
                            out
                        });
                        let Ok(todo) = todo else { return };
                        for (room, conv, m) in todo {
                            let short: String = m.text.chars().take(80).collect();
                            let mut reply = if short.trim().is_empty() { String::new() } else { format!("> {}\nБачу, {}. Дійшло ✅", short.replace('\n', " "), m.name) };
                            for f in &m.files {
                                let _ = chats::chat_download(&room, &f.file_id);
                                reply.push_str(&format!("\nКачаю `{}` ({} байт), напишу, коли дійде.", f.name, f.size));
                            }
                            let (r2, c2) = (room.clone(), conv.clone());
                            let _ = chats::chat_send(&r2, &c2, reply.trim(), false);
                            // Tell when each file is here and its hash matched.
                            for f in m.files.clone() {
                                let (r3, c3) = (room.clone(), conv.clone());
                                std::thread::spawn(move || {
                                    for _ in 0..3600 {
                                        match chats::chat_file_state(&r3, &f.file_id) {
                                            chat::FileState::Done { .. } => {
                                                let _ = chats::chat_send(&r3, &c3, &format!("`{}` дійшов, SHA-256 збігся.", f.name), false);
                                                return;
                                            }
                                            chat::FileState::Failed { why } => {
                                                let _ = chats::chat_send(&r3, &c3, &format!("`{}` не дійшов: {why}", f.name), false);
                                                return;
                                            }
                                            _ => std::thread::sleep(Duration::from_secs(1)),
                                        }
                                    }
                                });
                            }
                        }
                    }
                })
                .detach();
                continue;
            }
            let wait = Duration::from_secs(at).saturating_sub(t0.elapsed());
            executor.timer(wait).await;
            eprintln!("test: chat step {action} {arg:?}");
            // "select|text" (or "select|A|B", below): the mouse pressed at the start of that text in the chat, moved to
            // its end and let go (as a drag does), the message box focused first; "click|text":
            // pressed and let go at its middle (a link: opened, logged in tests). Then logs what
            // is selected and whether the box kept the focus (Ctrl+C would go to it).
            // "menu|text": a right press and release on the middle of that text: the menu's
            // items logged. "pick|key": that item of the open menu (then the box's text).
            // "type|c": a letter typed where the focus is (after a drag: the messages).
            if action == "menu" {
                let Some((a, b)) = crate::seltext::test_span(&arg) else {
                    eprintln!("test: chat no text {arg:?} on screen");
                    continue;
                };
                let at = point((a.x + b.x) / 2.0, a.y);
                for e in [
                    PlatformInput::MouseMove(MouseMoveEvent { position: at, pressed_button: None, modifiers: Modifiers::default() }),
                    PlatformInput::MouseDown(MouseDownEvent { button: MouseButton::Right, position: at, modifiers: Modifiers::default(), click_count: 1, first_mouse: false }),
                    PlatformInput::MouseUp(MouseUpEvent { button: MouseButton::Right, position: at, modifiers: Modifiers::default(), click_count: 1 }),
                ] {
                    let _ = cx.update(|window, cx| {
                        window.dispatch_event(e, cx);
                    });
                    executor.timer(Duration::from_millis(60)).await;
                }
                let _ = in_main(&this, cx, |s, window, cx| {
                    let sel = gpui_kit::base::TextSelection::selected_text(window, cx);
                    match s.chat.menu.clone() {
                        Some(m) => {
                            let items: Vec<&str> = s.msg_menu_items(&m).into_iter().map(|(k, _)| k).collect();
                            eprintln!("test: chat menu {items:?} selected {:?} link {:?} still selected {:?}", m.selected, m.link, sel);
                        }
                        None => eprintln!("test: chat menu none"),
                    }
                });
                continue;
            }
            if action == "pick" || action == "type" {
                if action == "type" {
                    let e = PlatformInput::KeyDown(KeyDownEvent { keystroke: Keystroke { modifiers: Modifiers::default(), key: arg.to_lowercase(), key_char: Some(arg.clone()) }, is_held: false, prefer_character_input: false });
                    let _ = cx.update(|window, cx| {
                        window.dispatch_event(e, cx);
                    });
                } else {
                    let _ = in_main(&this, cx, |s, window, cx| s.msg_menu_pick(&arg, window, cx));
                }
                executor.timer(Duration::from_millis(150)).await;
                let _ = in_main(&this, cx, |s, window, cx| {
                    let i = s.chat.input.read(cx);
                    let boxed = i.focus_handle(cx).is_focused(window);
                    eprintln!("test: chat {action} {arg} box {:?} focused {boxed} menu {}", i.value().to_string(), s.chat.menu.is_some());
                });
                continue;
            }
            if action == "select" || action == "click" {
                // "select|A|B": from the start of A to the end of B (another paragraph or message).
                // "select|<A|B": pressed 40 px left of A (beside the text, not on it).
                // "click|~text": a shaky click: let go 6 px to the right of where it was pressed.
                let (shaky, arg) = match arg.strip_prefix('~') { Some(a) => (true, a.to_string()), None => (false, arg.clone()) };
                let (first, last) = arg.split_once('|').unwrap_or((arg.as_str(), arg.as_str()));
                let (beside, first) = match first.strip_prefix('<') { Some(f) => (true, f), None => (false, first) };
                let last = if last == arg.as_str() { first } else { last };
                let (Some((mut a, _)), Some((_, b))) = (crate::seltext::test_span(first), crate::seltext::test_span(last)) else {
                    eprintln!("test: chat no text {arg:?} on screen");
                    continue;
                };
                if beside {
                    a.x -= px(40.);
                }
                let (from, to) = if action == "select" { (a, b) } else { let m = point((a.x + b.x) / 2.0, a.y); (m, if shaky { point(m.x + px(6.), m.y) } else { m }) };
                let _ = in_main(&this, cx, |s, window, cx| s.chat.input.update(cx, |i, cx| i.focus(window, cx)));
                executor.timer(Duration::from_millis(150)).await;
                let ev = [
                    PlatformInput::MouseMove(MouseMoveEvent { position: from, pressed_button: None, modifiers: Modifiers::default() }),
                    PlatformInput::MouseDown(MouseDownEvent { button: MouseButton::Left, position: from, modifiers: Modifiers::default(), click_count: 1, first_mouse: false }),
                    PlatformInput::MouseMove(MouseMoveEvent { position: point(to.x - (to.x - from.x) / 4.0, to.y), pressed_button: Some(MouseButton::Left), modifiers: Modifiers::default() }),
                    PlatformInput::MouseMove(MouseMoveEvent { position: to, pressed_button: Some(MouseButton::Left), modifiers: Modifiers::default() }),
                    PlatformInput::MouseUp(MouseUpEvent { button: MouseButton::Left, position: to, modifiers: Modifiers::default(), click_count: 1 }),
                ];
                for (i, e) in ev.into_iter().enumerate() {
                    // Through the window, outside of an update of the shell (its handlers update it).
                    // No refresh asked here: what the app itself redraws is what a user sees.
                    let _ = cx.update(|window, cx| {
                        window.dispatch_event(e, cx);
                    });
                    // How soon the highlight changes after a move while held (2 ms steps).
                    if i >= 2 && action == "select" {
                        let (t, before) = (std::time::Instant::now(), crate::seltext::test_painted());
                        while t.elapsed() < Duration::from_millis(300) && crate::seltext::test_painted() == before {
                            executor.timer(Duration::from_millis(2)).await;
                        }
                        eprintln!("test: chat highlight after move {i} in {} ms", t.elapsed().as_millis());
                    }
                    executor.timer(Duration::from_millis(80)).await;
                    // Still held, 80 ms after the pointer reached the end: what the highlight
                    // shows while dragging (it followed the pointer only now and then).
                    if i == 3 && action == "select" {
                        eprintln!("test: chat drag painted {:?}", crate::seltext::test_painted());
                    }
                }
                // What the highlight shows 100 ms after the release (the window idle otherwise:
                // a frame every 16 ms when the selection asks for one).
                executor.timer(Duration::from_millis(100)).await;
                eprintln!("test: chat painted {:?}", crate::seltext::test_painted());
                executor.timer(Duration::from_millis(100)).await;
                let _ = in_main(&this, cx, |s, window, cx| {
                    let sel = gpui_kit::base::TextSelection::selected_text(window, cx);
                    let boxed = s.chat.input.read(cx).focus_handle(cx).is_focused(window);
                    // Whether Ctrl+C reaches the window's Copy (Root's, which copies the
                    // selection) from where the focus is now; pressing it would touch the
                    // user's clipboard.
                    let copy = window.is_action_available(&gpui_kit::base::input::Copy, cx);
                    eprintln!("test: chat selected {sel:?} box focused {boxed} copy {copy}");
                });
                continue;
            }
            let _ = in_main(&this, cx, |s, window, cx| match action.as_str() {
                "send" => {
                    s.chat.input.update(cx, |i, cx| i.set_value(arg.clone(), window, cx));
                    s.send_chat(window, cx);
                }
                "dm" => {
                    // "*": the first person there.
                    let key = s.chat.peers.iter().find(|(_, _, n)| *n == arg || arg == "*").map(|(_, k, _)| k.clone());
                    match key.and_then(|k| chats::chat_dm(&k)) {
                        Some(c) => s.open_conv(Some(c), window, cx),
                        None => eprintln!("test: chat no member {arg}"),
                    }
                }
                "room" => s.open_conv(None, window, cx),
                // What the message box holds, and the error over it.
                "box" => eprintln!("test: chat box {:?} private {} error {:?}", s.chat.input.read(cx).value().to_string(), s.chat.conv.is_some(), s.chat.error),
                // An error said in the room (as a failed action says one).
                "error" => {
                    s.problem(arg.clone(), None);
                }
                // Search: the box's text, a filter by name (files, images, links, code, day,
                // week), every chat or this one, and the first result opened.
                "search" => {
                    s.search.input.update(cx, |i, cx| i.set_value(arg.clone(), window, cx));
                    s.run_search(cx);
                }
                "searchhas" => s.search_filter(&arg, cx),
                "searchall" => {
                    s.search.all = arg != "here";
                    s.run_search(cx);
                }
                "openfound" => s.open_first_found(window, cx),
                // A narrow window's tab (0 chat, 1 streams, 2 people), its drawer, the people.
                "tab" => {
                    s.layout.tab = arg.parse().unwrap_or(0);
                    cx.notify();
                }
                // The chat scrolled to its top.
                "scrolltop" => {
                    s.chat.rows.to_top();
                    cx.notify();
                }
                "home" => s.open_home(window, cx),
                // The folds under the stage, as their buttons.
                "foldchat" => s.fold_chat(arg == "1", cx),
                "foldstage" => s.fold_stage(arg == "1", cx),
                // A private chat's "online in <room>", clicked: that room opens.
                "openvia" => {
                    let cur = s.chat.current();
                    match s.chat.dms.iter().find(|d| d.conv == cur).and_then(|d| d.via.clone()) {
                        Some(code) => s.open_room_code(&code, cx),
                        None => eprintln!("test: chat no room to open"),
                    }
                }
                // A picture shown big, as a click on it in the chat (the newest picture).
                "zoom" => {
                    let pic = s.chat.files.values().find_map(|f| match f {
                        FileState::Done { path } if path.extension().is_some_and(|e| e == "png" || e == "jpg") => Some(path.clone()),
                        _ => None,
                    });
                    s.chat.lightbox = pic;
                    eprintln!("test: chat lightbox {}", s.chat.lightbox.is_some());
                    cx.notify();
                }
                // The paperclip: Windows' file picker (the gate closes it from outside).
                "attach" => s.pick_files(window, cx),
                // Files (0.5), as their buttons: "Download" on every file from others still
                // remote; a picture's "Always from <arg>" / "Always in this room" (the newest one
                // from them waiting); the room menu's rights for the open room ("deny", "server",
                // "allowroom"); "offline": the room menu's "Go offline here"; "hidden", "hidden off": its "Invisible here".
                // The player (0.5), as its buttons: "Play" on the file named <arg>, its pause,
                // play, a click on its bar at <arg> ms, close.
                // Whoever wrote the first folded message: shown or hidden, or trusted.
                "unfold" | "trustauthor" => match s.chat.msgs.iter().find(|m| m.folded).cloned() {
                    Some(m) if action == "unfold" => s.unfold(&m.author, cx),
                    Some(m) => s.trust_author(m.id, cx),
                    None => eprintln!("test: chat nothing folded"),
                },
                "play" => match s.chat.msgs.iter().flat_map(|m| m.files.iter()).find(|f| f.name == arg).map(|f| f.file_id.clone()) {
                    Some(id) => s.file_do(id, "play", cx),
                    None => eprintln!("test: chat no file {arg}"),
                },
                "ppause" | "presume" => {
                    eprintln!("test: chat {action}");
                    backseat_core::player::control(if action == "ppause" { "pause" } else { "play" }, 0.0)
                }
                "pseek" => backseat_core::player::control("seek", arg.parse().unwrap_or(0.0)),
                // Its fullscreen button.
                "pfull" => {
                    eprintln!("test: chat pfull");
                    backseat_core::player::control("fullscreen", 0.0)
                }
                "pclose" => s.close_player(cx),
                "getall" => {
                    let ids: Vec<String> = s.chat.msgs.iter().filter(|m| !m.mine).flat_map(|m| m.files.iter()).filter(|f| matches!(s.chat.files.get(&f.file_id), None | Some(FileState::Remote))).map(|f| f.file_id.clone()).collect();
                    eprintln!("test: chat getall {}", ids.len());
                    for id in ids {
                        s.file_do(id, "get", cx);
                    }
                }
                // A person's menu (0.5): their pictures come by themselves / never by themselves.
                "menuallow" | "menudeny" => {
                    let key = backseat_core::chats::chat_peers(&s.snap.room).into_iter().find(|(_, _, n)| n == &arg).map(|(_, k, _)| k);
                    match key {
                        Some(k) => {
                            use backseat_core::file_rights::Right::{Allow, Deny};
                            s.person_files(backseat_core::file_rights::Scope::Person(k), Some(if action == "menuallow" { Allow } else { Deny }), arg.clone(), cx);
                            eprintln!("test: chat {action} {arg}");
                        }
                        None => eprintln!("test: chat {action}: no {arg} with a key here"),
                    }
                }
                "allowperson" | "allowhere" => {
                    let found = s.chat.msgs.iter().rev().filter(|m| !m.mine && (action == "allowhere" || m.name == arg)).find_map(|m| m.files.first().map(|f| (m.author.clone(), m.name.clone(), f.file_id.clone())));
                    match found {
                        Some((key, name, id)) => s.allow_files((action == "allowperson").then_some((key, name)), id, cx),
                        None => eprintln!("test: chat no file from {arg}"),
                    }
                }
                "deny" | "server" | "allowroom" => match s.current.clone() {
                    Some(r) => {
                        use backseat_core::file_rights::{change, room_scope_of, Right, Scope};
                        let (scope, right) = match action.as_str() {
                            "server" => (Scope::Server(backseat_core::built_in().map(String::from).unwrap_or(r.server.clone())), Right::Deny),
                            "deny" => (Scope::Room(room_scope_of(&r.server, &r.room)), Right::Deny),
                            _ => (Scope::Room(room_scope_of(&r.server, &r.room)), Right::Allow),
                        };
                        change(scope, Some(right), r.label());
                    }
                    None => eprintln!("test: chat no room open"),
                },
                "offline" => match s.current.clone() {
                    Some(r) => s.go_offline(&r, cx),
                    None => eprintln!("test: chat no room open"),
                },
                // The room menu's "Invisible here", on or ("hidden off") off.
                "hidden" => match s.current.clone() {
                    Some(r) => backseat_core::hidden::set(&s.core, &r.room, arg != "off"),
                    None => eprintln!("test: chat no room open"),
                },
                // The logs, packed, to someone's private chat (Settings, developer mode).
                "sendlogs" => match chats::chat_dms().into_iter().find(|d| d.name == arg && d.via.is_some()) {
                    Some(d) => s.send_logs_to(d.conv, window, cx),
                    None => eprintln!("test: chat no member {arg}"),
                },
                // A voice member's menu (as a click on them), and its "Message privately".
                "voicemenu" => match s.snap.peers.iter().find(|p| p.name == arg).map(|p| p.id) {
                    Some(id) => s.open_voice_menu(id, arg.clone(), point(px(300.), px(260.)), window, cx),
                    None => eprintln!("test: chat no member {arg}"),
                },
                "voicewrite" => {
                    if let Some(id) = s.voice_menu.as_ref().map(|m| m.id) {
                        s.voice_menu = None;
                        s.message_person(id, window, cx);
                    }
                }
                "studio" => {
                    s.layout.studio = arg == "1";
                    cx.notify();
                }
                "drawer" => {
                    s.layout.drawer = arg == "1";
                    cx.notify();
                }
                "share" => s.share_files(arg.split('|').map(std::path::PathBuf::from).collect(), window, cx),
                // A picture pasted (the clipboard's content built here from the file, through
                // the same handling as Ctrl+V: the user's clipboard is never touched).
                "pasteimg" => {
                    let find = move || {
                        let bytes = std::fs::read(&arg).unwrap_or_default(); // disk: a test's own
                        let item = ClipboardItem::new_image(&Image::from_bytes(ImageFormat::Png, bytes));
                        let paths = disk::pasted_files(&item);
                        eprintln!("test: chat pasted {} file(s)", paths.len());
                        paths
                    };
                    s.attach(find, None, window, cx);
                }
                "getfile" => {
                    let id = s.chat.msgs.iter().flat_map(|m| m.files.iter()).find(|f| f.name == arg).map(|f| f.file_id.clone());
                    match id {
                        Some(id) => s.file_do(id, "get", cx),
                        None => eprintln!("test: chat no file {arg}"),
                    }
                }
                "copycode" => {
                    let found = s.chat.msgs.iter().rev().find_map(|m| {
                        markup::parse(&m.text).into_iter().enumerate().find_map(|(bi, b)| match b {
                            Block::Code { code, .. } => Some((format!("code:{}:{bi}", m.id), code)),
                            _ => None,
                        })
                    });
                    match found {
                        Some((key, code)) => s.copy(key, code, cx),
                        None => eprintln!("test: chat no code block"),
                    }
                }
                "hide" | "show" if s.chat.open != (action == "show") => s.toggle_chat(cx),
                _ => {}
            });
        }
    })
    .detach();
}

/// The test script's steps, with the main window. Not `update_in`: that takes the window which
/// drew the app last, now and then the open menu's own (another focus, nothing selected in it).
fn in_main<R>(this: &WeakEntity<Shell>, cx: &mut AsyncWindowContext, f: impl FnOnce(&mut Shell, &mut Window, &mut Context<Shell>) -> R) -> Option<R> {
    cx.update(|window, cx| this.update(cx, |s, cx| f(s, window, cx)).ok()).ok().flatten()
}

/// "1.2 MB", "340 KB", "12 B".
fn size_text(b: u64) -> String {
    const K: f64 = 1024.0;
    let f = b as f64;
    if f >= K * K * K {
        format!("{:.1} GB", f / K / K / K)
    } else if f >= K * K {
        format!("{:.1} MB", f / K / K)
    } else if f >= K {
        format!("{:.0} KB", f / K)
    } else {
        format!("{b} B")
    }
}

/// Whether a paste may hold files (`disk::pasted_files` says which).
fn has_files(item: &ClipboardItem) -> bool {
    item.entries().iter().any(|e| match e {
        ClipboardEntry::ExternalPaths(p) => !p.paths().is_empty(),
        e => matches!(e, ClipboardEntry::Image(_)),
    })
}

#[cfg(test)]
mod tests {
    use super::{card_changed, chat_of_box, FileState, HashMap, HashSet};

    #[test]
    fn links_have_previews_unless_turned_off() {
        let with = |v: serde_json::Value| super::link_previews(serde_json::json!({ super::PREVIEWS: v }).as_object().unwrap());
        assert!(super::link_previews(&Default::default()) && with(true.into()) && !with(false.into()));
    }

    /// A running transfer is told several times a second: no row is measured again for its bytes.
    #[test]
    fn a_transfer_going_on_changes_no_cards_height() {
        let state = |s: FileState| HashMap::from([("f".to_string(), s)]);
        let down = |received, limited| state(FileState::Downloading { received, size: 100, bps: received, limited });
        let done = || state(FileState::Done { path: "f.png".into() });
        let (nobody, someone) = (HashSet::new(), HashSet::from(["f".to_string()]));
        let changed = |a: &HashMap<String, FileState>, b: &HashMap<String, FileState>| card_changed("f", (a, &nobody), (b, &nobody));
        assert!(!changed(&down(1, false), &down(60, false)));
        assert!(!changed(&state(FileState::Waiting { received: 1 }), &state(FileState::Waiting { received: 2 })));
        assert!(!changed(&done(), &done()));
        assert!(changed(&down(60, false), &down(60, true)), "one more button");
        assert!(changed(&down(100, false), &done()), "a picture in place of its card");
        assert!(changed(&HashMap::new(), &down(0, false)));
        // Ours: a bar while someone gets it.
        assert!(card_changed("f", (&done(), &nobody), (&done(), &someone)));
        assert!(!card_changed("f", (&done(), &someone), (&done(), &someone)));
    }

    #[test]
    fn each_direct_connection_has_a_box_of_its_own() {
        let direct = || chat::room_conv("direct");
        assert_ne!(chat_of_box(direct(), 1), chat_of_box(direct(), 2));
        for same in [chat::room_conv("8TJB5QCWEATF"), "dm:ann".to_string()] {
            assert_eq!(chat_of_box(same.clone(), 1), same);
        }
    }
}
