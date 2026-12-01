//! The room's chat, a column to the right of the streams (as Discord's chat beside a call):
//! the room's own chat and private ones as tabs, messages with their formatting (code blocks
//! with a copy button, inline code, bold, italic, struck, spoilers, quotes, links), link
//! previews, and the box to write in (Enter sends, Shift+Enter a new line).

use crate::i18n::{t, tf};
use crate::{color, settings, Shell};
use backseat_core::chats::{self, ChatConv, MsgView};
use chat::markup::{self, Block, Span};
use chat::FileState;
use gpui_kit::component::input::{InputEvent, Textarea, TextareaState};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::{Icon, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Messages shown (the newest).
const SHOWN: usize = 300;
/// Width of the column.
pub const WIDTH: f32 = 380.;

pub struct ChatPanel {
    pub open: bool,
    /// The room it shows, and the chat in it.
    room: String,
    conv: Option<String>,
    pub input: Entity<TextareaState>,
    scroll: ScrollHandle,
    /// `chats::chat_gen` when read last.
    seen: u64,
    convs: Vec<ChatConv>,
    peers: Vec<(u64, String, String)>,
    msgs: Vec<MsgView>,
    /// Spoilers shown (message id, span).
    revealed: HashSet<(String, usize)>,
    /// Preview pictures by message id and index.
    images: HashMap<(String, usize), Arc<Image>>,
    /// What was copied last, and when (the button says "Copied" a moment).
    copied: Option<(String, Instant)>,
    pub sending: bool,
    pub error: Option<String>,
    /// Scroll to the end at the next draw (a new message, a chat opened).
    stick: bool,
    /// Tests: the last line written.
    reported: String,
    /// The box's placeholder as set last.
    placeholder: String,
    /// Files' states here, read with the messages.
    files: HashMap<String, FileState>,
    /// Files being hashed before they are shared.
    preparing: usize,
    _sub: Subscription,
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
        ChatPanel { open, room: String::new(), conv: None, input, scroll: ScrollHandle::new(), seen: u64::MAX, convs: vec![], peers: vec![], msgs: vec![], revealed: HashSet::new(), images: HashMap::new(), copied: None, sending: false, error: None, stick: true, reported: String::new(), placeholder: String::new(), files: HashMap::new(), preparing: 0, _sub }
    }

    /// The chat on screen.
    fn current(&self) -> String {
        self.conv.clone().unwrap_or_else(|| chat::room_conv(&self.room))
    }
}

/// Local time of a message: "14:05", or "29.11 14:05" on another day.
fn when(ts: i64) -> String {
    use windows::Win32::Foundation::{FILETIME, SYSTEMTIME};
    use windows::Win32::System::Time::{FileTimeToSystemTime, SystemTimeToTzSpecificLocalTime};
    let local = |ms: i64| -> Option<SYSTEMTIME> {
        let ft = (ms as u64 + 11_644_473_600_000) * 10_000;
        let f = FILETIME { dwLowDateTime: ft as u32, dwHighDateTime: (ft >> 32) as u32 };
        let (mut utc, mut loc) = (SYSTEMTIME::default(), SYSTEMTIME::default());
        unsafe {
            FileTimeToSystemTime(&f, &mut utc).ok()?;
            SystemTimeToTzSpecificLocalTime(None, &utc, &mut loc).ok()?;
        }
        Some(loc)
    };
    let (Some(m), Some(now)) = (local(ts), local(chat::now_ms())) else { return String::new() };
    if (m.wYear, m.wMonth, m.wDay) == (now.wYear, now.wMonth, now.wDay) {
        format!("{:02}:{:02}", m.wHour, m.wMinute)
    } else {
        format!("{:02}.{:02} {:02}:{:02}", m.wDay, m.wMonth, m.wHour, m.wMinute)
    }
}

fn hsla(c: u32) -> Hsla {
    rgb(c).into()
}

impl Shell {
    pub fn chat_seen(&self) -> u64 {
        self.chat.seen
    }

    /// Reads the chat again when it changed (or the room or chat did). Called each draw.
    pub fn sync_chat(&mut self) {
        let room = self.snap.room.clone();
        let p = &mut self.chat;
        let gen = chats::chat_gen();
        let room_changed = p.room != room;
        if room_changed {
            p.room = room.clone();
            p.conv = None;
            p.stick = true;
            p.images.clear();
        }
        let visible = p.open && self.snap.connected;
        // A direct connection: its chat is the private one with the other person.
        if self.snap.direct.is_some() && p.conv.is_none() {
            if let Some(dm) = p.peers.first().and_then(|(_, k, _)| chats::chat_dm(k)) {
                p.conv = Some(dm);
                p.stick = true;
                p.seen = u64::MAX;
            }
        }
        chats::chat_viewing(visible.then(|| (room.clone(), p.current())));
        if gen == p.seen && !room_changed {
            return;
        }
        p.seen = chats::chat_gen();
        p.convs = chats::chat_convs(&room);
        p.peers = chats::chat_peers(&room);
        let msgs = chats::chat_messages(&room, &p.current(), SHOWN);
        // New at the end and we were at (or near) the bottom: follow it.
        let near_bottom = {
            let max = p.scroll.max_offset().y;
            let off = -p.scroll.offset().y;
            max - off < px(80.)
        };
        if msgs.last().map(|m| &m.id) != p.msgs.last().map(|m| &m.id) && (near_bottom || msgs.last().is_some_and(|m| m.mine)) {
            p.stick = true;
        }
        p.files = msgs.iter().flat_map(|m| m.files.iter()).map(|f| (f.file_id.clone(), chats::chat_file_state(&room, &f.file_id))).collect();
        p.msgs = msgs;
    }

    fn open_conv(&mut self, conv: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        self.chat.conv = conv;
        self.chat.stick = true;
        self.chat.seen = u64::MAX;
        self.chat.error = None;
        self.chat.input.update(cx, |i, cx| i.focus(window, cx));
        cx.notify();
    }

    pub fn toggle_chat(&mut self, cx: &mut Context<Self>) {
        self.chat.open = !self.chat.open;
        crate::set_setting("chat.open", serde_json::Value::Bool(self.chat.open));
        self.chat.seen = u64::MAX;
        cx.notify();
    }

    /// Sends what is in the box (Enter). A link's preview is fetched first: off the UI thread.
    pub fn send_chat(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.chat.input.read(cx).value().to_string();
        let text = text.trim_end_matches(['\n', '\r']).to_string();
        if text.trim().is_empty() || self.chat.sending {
            return;
        }
        let (room, conv) = (self.chat.room.clone(), self.chat.current());
        self.chat.input.update(cx, |i, cx| i.set_value("", window, cx));
        self.chat.sending = true;
        self.chat.error = None;
        let previews = settings().get("chat.previews").and_then(|v| v.as_bool()).unwrap_or(true);
        let send_text = text.clone();
        let task = cx.background_executor().spawn(async move { chats::chat_send(&room, &conv, &send_text, previews) });
        cx.spawn_in(window, async move |this: WeakEntity<Shell>, cx: &mut AsyncWindowContext| {
            let r = task.await;
            let _ = this.update_in(cx, |s, window, cx| {
                s.chat.sending = false;
                if let Err(e) = r {
                    eprintln!("chat: not sent: {e}");
                    s.chat.error = Some(if e.contains("NobodyOnline") || e == "offline" { t("chat.nobody").to_string() } else if e.contains("TooBig") { t("chat.too_big").to_string() } else { tf("chat.failed", &[("e", &e)]).to_string() });
                    // The text comes back to the box, unless something new was typed.
                    if s.chat.input.read(cx).value().is_empty() {
                        s.chat.input.update(cx, |i, cx| i.set_value(text.clone(), window, cx));
                    }
                }
                s.chat.seen = u64::MAX;
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// Shares files (the paperclip, or dropped on the chat), with what is in the box as their
    /// text. Big files take a moment to hash: off the UI thread.
    pub fn share_files(&mut self, paths: Vec<std::path::PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        let paths: Vec<_> = paths.into_iter().filter(|p| p.is_file()).collect();
        if paths.is_empty() {
            return;
        }
        let text = self.chat.input.read(cx).value().trim_end_matches(['\n', '\r']).to_string();
        self.chat.input.update(cx, |i, cx| i.set_value("", window, cx));
        let (room, conv) = (self.chat.room.clone(), self.chat.current());
        self.chat.preparing += paths.len();
        self.chat.error = None;
        let n = paths.len();
        let task = cx.background_executor().spawn(async move { chats::chat_share(&room, &conv, &text, &paths) });
        cx.spawn(async move |this: WeakEntity<Shell>, cx: &mut AsyncApp| {
            let r = task.await;
            let _ = this.update(cx, |s, cx| {
                s.chat.preparing = s.chat.preparing.saturating_sub(n);
                if let Err(e) = r {
                    eprintln!("chat: files not shared: {e}");
                    s.chat.error = Some(if e.contains("NobodyOnline") || e == "offline" { t("chat.nobody").to_string() } else { tf("chat.failed", &[("e", &e)]).to_string() });
                }
                s.chat.seen = u64::MAX;
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn pick_files(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(PathPromptOptions { files: true, directories: false, multiple: true, prompt: Some(t("chat.attach")) });
        cx.spawn_in(window, async move |this: WeakEntity<Shell>, cx: &mut AsyncWindowContext| {
            if let Ok(Ok(Some(paths))) = rx.await {
                let _ = this.update_in(cx, |s, window, cx| s.share_files(paths, window, cx));
            }
        })
        .detach();
    }

    fn file_do(&mut self, file_id: String, what: &'static str, cx: &mut Context<Self>) {
        let room = self.chat.room.clone();
        match what {
            "get" => {
                if let Err(e) = chats::chat_download(&room, &file_id) {
                    self.chat.error = Some(tf("chat.failed", &[("e", &e)]).to_string());
                }
            }
            "cancel" => chats::chat_cancel(&room, &file_id),
            "full" => chats::chat_force(&room, &file_id),
            "show" => {
                if let FileState::Done { path } = chats::chat_file_state(&room, &file_id) {
                    let _ = chats::reveal(&path);
                }
            }
            _ => {}
        }
        self.chat.seen = u64::MAX;
        cx.notify();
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

    pub fn render_chat(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        if self.chat.stick {
            self.chat.stick = false;
            self.chat.scroll.scroll_to_bottom();
            // Once more after layout (the newest message's height is known only then).
            let handle = self.chat.scroll.clone();
            window.on_next_frame(move |_, _| handle.scroll_to_bottom());
        }
        let p = &self.chat;
        let cur = p.current();
        let room_conv = chat::room_conv(&p.room);
        let conv_info = p.convs.iter().find(|c| c.conv == cur).cloned();
        let title = match conv_info.as_ref().filter(|c| c.key.is_some()) {
            Some(c) => format!("@{}", c.name),
            None => format!("# {}", t("chat.room")),
        };
        // Tabs: the room's chat, private chats, and anyone online with none yet.
        let mut tabs: Vec<(Option<String>, String, u32, bool)> = vec![];
        for c in &p.convs {
            let label = if c.key.is_some() { c.name.clone() } else { format!("# {}", t("chat.room")) };
            tabs.push(((c.conv != room_conv).then(|| c.conv.clone()), label, c.unread, c.online || c.key.is_none()));
        }
        // (A direct connection has no room chat: only the private one.)
        if tabs.is_empty() && self.snap.direct.is_none() {
            tabs.push((None, format!("# {}", t("chat.room")), 0, true));
        }
        for (_, key, name) in &p.peers {
            if let Some(dm) = chats::chat_dm(key).filter(|dm| !p.convs.iter().any(|c| c.conv == *dm)) {
                tabs.push((Some(dm), name.clone(), 0, true));
            }
        }
        let tab_row = div().id("chat-tabs").flex_none().flex().gap_1().px_3().py_2().overflow_x_scroll().border_b_1().border_color(rgb(color::line())).children(tabs.into_iter().enumerate().map(|(i, (conv, label, unread, online))| {
            let on = conv.clone().unwrap_or_else(|| room_conv.clone()) == cur;
            let c2 = conv.clone();
            div()
                .id(("chat-tab", i))
                .flex_none()
                .flex()
                .items_center()
                .gap_1()
                .px_2()
                .py_0p5()
                .rounded_md()
                .cursor_pointer()
                .when(on, |d| d.bg(rgb(color::select())).text_color(rgb(color::bright())))
                .when(!on, |d| d.text_color(rgb(if online { color::muted() } else { color::quiet() })).hover(|s| s.bg(rgb(color::hover()))))
                .when(conv.is_some(), |d| d.child(Icon::default().path("icons/at-sign.svg").xsmall()))
                .child(div().max_w(px(120.)).truncate().child(label))
                .when(unread > 0, |d| d.child(div().px_1p5().rounded_full().bg(rgb(color::live())).text_xs().font_weight(FontWeight::BOLD).text_color(rgb(color::bright())).child(unread.min(99).to_string())))
                .on_click(cx.listener(move |s, _, w, cx| s.open_conv(c2.clone(), w, cx)))
        }));
        let me_weak = cx.entity().downgrade();
        let mut list = div().flex().flex_col().pb_2();
        let mut prev: Option<&MsgView> = None;
        for m in &p.msgs {
            // A new group when the author changes or 5 minutes passed.
            let head = prev.is_none_or(|x| x.author != m.author || m.ts - x.ts > 5 * 60_000);
            list = list.child(self.message(m, head, me_weak.clone(), window, cx));
            prev = Some(m);
        }
        if p.msgs.is_empty() {
            list = list.child(div().px_4().py_6().text_color(rgb(color::muted())).text_center().child(if conv_info.as_ref().is_some_and(|c| c.key.is_some()) || cur != room_conv { t("chat.empty_dm") } else { t("chat.empty") }));
        }
        let can_send = cur == room_conv && !p.peers.is_empty() || conv_info.as_ref().is_some_and(|c| c.online) || (cur != room_conv && p.peers.iter().any(|(_, k, _)| chats::chat_dm(k).as_deref() == Some(cur.as_str())));
        let notice = p.error.clone().or_else(|| (!can_send).then(|| t("chat.nobody").to_string()));
        let placeholder = tf("chat.write", &[("to", &title)]).to_string();
        // The placeholder follows the chat (a value set each draw only when it changed).
        if p.placeholder != placeholder {
            let ph = placeholder.clone();
            self.chat.input.update(cx, |i, cx| i.set_placeholder(ph, window, cx));
            self.chat.placeholder = placeholder;
        }
        let p = &self.chat;
        div()
            .id("chat")
            .w(px(WIDTH))
            .flex_none()
            .h_full()
            .flex()
            .flex_col()
            .bg(rgb(color::main()))
            .border_l_1()
            .border_color(rgb(color::line()))
            .child(div().h_12().flex_none().px_4().flex().items_center().gap_2().border_b_1().border_color(rgb(color::line())).child(Icon::default().path("icons/message-square.svg").small().text_color(rgb(color::muted()))).child(div().flex_1().truncate().font_weight(FontWeight::BOLD).text_color(rgb(color::bright())).child(title)).child(crate::icon_button("chat-close", "icons/x.svg", t("chat.hide"), color::bright()).on_click(cx.listener(|s, _, _, cx| s.toggle_chat(cx)))))
            .child(tab_row)
            .child(div().id("chat-scroll").flex_1().min_h_0().overflow_y_scroll().track_scroll(&p.scroll).child(list).vertical_scrollbar(&p.scroll))
            .when_some(notice, |d, n| d.child(div().mx_3().mb_1().px_3().py_1p5().rounded_md().bg(rgb(0x3a3220)).text_xs().text_color(rgb(0xf0d48a)).child(n)))
            .when(p.preparing > 0, |d| d.child(div().mx_3().mb_1().text_xs().text_color(rgb(color::muted())).child(tf("chat.preparing", &[("n", &p.preparing)]))))
            // A file dropped anywhere on the chat is shared there.
            .drag_over::<ExternalPaths>(|s, _, _, _| s.bg(rgb(0x2f3a5a)))
            .on_drop(cx.listener(|s, paths: &ExternalPaths, window, cx| s.share_files(paths.paths().to_vec(), window, cx)))
            .child(
                div()
                    .flex_none()
                    .mx_3()
                    .mb_3()
                    .rounded_lg()
                    .bg(rgb(color::input()))
                    .flex()
                    .items_end()
                    .gap_1()
                    .pr_1()
                    .child(crate::icon_button("chat-attach", "icons/paperclip.svg", t("chat.attach"), color::bright()).mb_1().ml_1().on_click(cx.listener(|s, _, w, cx| s.pick_files(w, cx))))
                    .child(div().flex_1().min_w_0().child(Textarea::new(&p.input).appearance(false).on_paste({
                        // Files copied in Explorer, or a picture (a screenshot): shared at once.
                        let shell = cx.entity().downgrade();
                        move |item, window, app| {
                            let paths = pasted_files(item);
                            if paths.is_empty() {
                                return false;
                            }
                            let _ = shell.update(app, |s, cx| s.share_files(paths, window, cx));
                            true
                        }
                    })))
                    .child(crate::icon_button("chat-send", "icons/send.svg", t("chat.send"), color::bright()).mb_1().when(p.sending, |d| d.opacity(0.5)).on_click(cx.listener(|s, _, w, cx| s.send_chat(w, cx)))),
            )
            .into_any_element()
    }

    fn message(&self, m: &MsgView, head: bool, shell: WeakEntity<Shell>, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let _ = window;
        let group: SharedString = format!("msg-{}", m.id).into();
        let blocks = markup::parse(&m.text);
        let mut body = div().flex().flex_col().gap_1().min_w_0();
        for (bi, b) in blocks.into_iter().enumerate() {
            body = body.child(match b {
                Block::Para(spans) => self.spans(&m.id, bi, &spans, shell.clone()).into_any_element(),
                Block::Quote(spans) => div().flex().gap_2().child(div().w(px(4.)).flex_none().rounded_sm().bg(rgb(color::strong()))).child(div().flex_1().min_w_0().child(self.spans(&m.id, bi, &spans, shell.clone()))).into_any_element(),
                Block::Code { lang, code } => self.code_block(&m.id, bi, &lang, &code, cx).into_any_element(),
            });
        }
        for (ei, e) in m.embeds.iter().enumerate() {
            body = body.child(self.embed(&m.id, ei, e));
        }
        for f in &m.files {
            body = body.child(self.file_card(m, f, cx));
        }
        // (Copying is on code blocks only: a whole message's copy button was clutter.)
        let status = m.mine.then(|| if m.delivered > 0 { tf("chat.delivered", &[("n", &m.delivered)]).to_string() } else { t("chat.sent").to_string() });
        div()
            .id(SharedString::from(format!("m-{}", m.id)))
            .group(group)
            .relative()
            .px_4()
            .when(head, |d| d.pt_3())
            .py_0p5()
            .hover(|s| s.bg(rgb(color::soft())))
            .flex()
            .gap_3()
            .child(if head { crate::avatar(&m.name).into_any_element() } else { div().w_8().flex_none().into_any_element() })
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .when(head, |d| d.child(div().flex().items_baseline().gap_2().child(div().font_weight(FontWeight::SEMIBOLD).text_color(rgb(color::bright())).child(m.name.clone())).child(div().text_xs().text_color(rgb(color::quiet())).child(when(m.ts))).when_some(status.clone(), |d, s| d.child(div().text_xs().text_color(rgb(color::quiet())).child(s)))))
                    .when(!head && status.is_some(), |d| d)
                    .child(body),
            )
            .into_any_element()
    }

    /// A paragraph's spans as one text: styles as highlights, links and spoilers clickable.
    fn spans(&self, id: &str, bi: usize, spans: &[Span], shell: WeakEntity<Shell>) -> impl IntoElement {
        let mut text = String::new();
        let mut hl: Vec<(std::ops::Range<usize>, HighlightStyle)> = vec![];
        let mut clicks: Vec<(std::ops::Range<usize>, Option<String>, usize)> = vec![];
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
            }
            if s.link.is_some() {
                h.color = Some(hsla(color::link()));
                h.underline = Some(UnderlineStyle { thickness: px(1.), color: Some(hsla(color::link())), wavy: false });
            }
            if st.spoiler && !shown {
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
        let id_s = id.to_string();
        let styled = StyledText::new(text).with_highlights(hl);
        div().min_w_0().text_color(rgb(color::text())).child(InteractiveText::new(SharedString::from(format!("t-{id}-{bi}")), styled).on_click(ranges, move |i, _, cx| {
            let (_, link, key) = clicks[i].clone();
            match link {
                Some(u) => cx.open_url(&u),
                None => {
                    let _ = shell.update(cx, |s, cx| {
                        s.chat.revealed.insert((id_s.clone(), key));
                        cx.notify();
                    });
                }
            }
        }))
    }

    fn code_block(&self, id: &str, bi: usize, lang: &str, code: &str, cx: &mut Context<Self>) -> impl IntoElement {
        let key = format!("code:{id}:{bi}");
        let copied = self.was_copied(&key);
        let code_s = code.to_string();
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
                        div()
                            .id(SharedString::from(format!("copy-{key}")))
                            .flex()
                            .items_center()
                            .gap_1()
                            .px_1p5()
                            .py_0p5()
                            .rounded_sm()
                            .cursor_pointer()
                            .text_xs()
                            .text_color(rgb(if copied { color::green() } else { color::muted() }))
                            .hover(|s| s.bg(rgb(color::side())).text_color(rgb(color::bright())))
                            .child(Icon::default().path(if copied { "icons/check.svg" } else { "icons/copy.svg" }).xsmall())
                            .child(t(if copied { "chat.copied" } else { "chat.copy" }))
                            .on_click(cx.listener(move |s, _, _, cx| s.copy(key.clone(), code_s.clone(), cx))),
                    ),
            )
            .child(div().id(SharedString::from(format!("code-{id}-{bi}"))).overflow_x_scroll().px_3().pb_2().pt_0p5().font_family("Consolas").text_size(px(13.)).text_color(rgb(0xdbdee1)).children(lines.into_iter().map(|l| div().whitespace_nowrap().child(l))))
    }

    /// A file in a message: a picture shows once it is here; every file has its card (name,
    /// size, how it stands, what can be done: download, cancel, show in its folder).
    fn file_card(&self, m: &MsgView, f: &chat::FileRef, cx: &mut Context<Self>) -> AnyElement {
        let state = self.chat.files.get(&f.file_id).cloned().unwrap_or(FileState::Remote);
        let id = f.file_id.clone();
        let btn = |label: SharedString, what: &'static str, primary: bool| {
            let id = id.clone();
            div()
                .id(SharedString::from(format!("file-{what}-{id}")))
                .flex_none()
                .px_2()
                .py_0p5()
                .rounded_md()
                .cursor_pointer()
                .text_xs()
                .when(primary, |d| d.bg(rgb(color::accent())).text_color(rgb(color::bright())))
                .when(!primary, |d| d.bg(rgb(color::select())).text_color(rgb(color::text())))
                .hover(|s| s.opacity(0.85))
                .child(label)
                .on_click(cx.listener(move |s, _, _, cx| s.file_do(id.clone(), what, cx)))
        };
        let bar = |done: u64, size: u64| div().h(px(4.)).w_full().rounded_full().bg(rgb(color::code())).child(div().h(px(4.)).rounded_full().bg(rgb(color::accent())).w(relative((done as f32 / size.max(1) as f32).min(1.0))));
        let (line, actions, progress): (String, Vec<Stateful<Div>>, Option<Div>) = match &state {
            FileState::Done { .. } if m.mine => {
                let ups = chats::chat_uploads(&self.chat.room, &f.file_id);
                let mut line = if ups.is_empty() { t("chat.shared").to_string() } else { ups.iter().map(|(n, s, z)| if s >= z { tf("chat.got_it", &[("name", n)]).to_string() } else { tf("chat.uploading", &[("name", n), ("pct", &(s * 100 / (*z).max(1)))]).to_string() }).collect::<Vec<_>>().join(", ") };
                let mut acts = vec![btn(t("chat.show_folder"), "show", false)];
                if chats::chat_upload_limited(&self.chat.room, &f.file_id) {
                    line = format!("{line} · {}", t("chat.limited"));
                    acts.insert(0, btn(t("chat.full_speed"), "full", false));
                }
                (line, acts, None)
            }
            FileState::Done { .. } => (t("chat.downloaded").to_string(), vec![btn(t("chat.show_folder"), "show", false)], None),
            FileState::Remote if m.mine => (t("chat.not_here").to_string(), vec![], None),
            FileState::Remote => (String::new(), vec![btn(t("chat.download"), "get", true)], None),
            FileState::Waiting { received } => (tf("chat.waiting", &[("name", &m.name)]).to_string(), vec![btn(t("chat.cancel"), "cancel", false)], Some(bar(*received, f.size))),
            FileState::Downloading { received, size, bps, limited } => {
                let mut acts = vec![btn(t("chat.cancel"), "cancel", false)];
                if *limited {
                    acts.insert(0, btn(t("chat.full_speed"), "full", false));
                }
                (format!("{} / {} · {}/s{}", size_text(*received), size_text(*size), size_text(*bps), if *limited { format!(" · {}", t("chat.limited")) } else { String::new() }), acts, Some(bar(*received, *size)))
            }
            FileState::Failed { why } => (tf("chat.file_failed", &[("why", why)]).to_string(), vec![btn(t("chat.retry"), "get", true)], None),
        };
        let picture = match &state {
            FileState::Done { path } if f.mime.starts_with("image/") => Some(path.clone()),
            _ => None,
        };
        let icon = if f.mime.starts_with("image/") { "icons/image.svg" } else { "icons/file.svg" };
        div()
            .mt_1()
            .max_w(px(320.))
            .flex()
            .flex_col()
            .gap_1()
            .when_some(picture, |d, p| {
                let sid = id.clone();
                d.child(div().id(SharedString::from(format!("file-img-{sid}"))).rounded_md().overflow_hidden().cursor_pointer().max_h(px(240.)).child(img(p).max_w(px(320.)).max_h(px(240.)).object_fit(ObjectFit::Contain)).on_click(cx.listener(move |s, _, _, cx| s.file_do(sid.clone(), "show", cx))))
            })
            .child(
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
                            .child(div().flex_1().min_w_0().flex().flex_col().child(div().truncate().text_color(rgb(color::link())).child(f.name.clone())).child(div().text_xs().text_color(rgb(color::quiet())).child(if line.is_empty() { size_text(f.size) } else { format!("{} · {line}", size_text(f.size)) })))
                            .children(actions),
                    )
                    .children(progress),
            )
            .into_any_element()
    }

    fn embed(&self, id: &str, ei: usize, e: &chat::Embed) -> AnyElement {
        let youtube = e.site == "YouTube";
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
            .child(div().text_xs().text_color(rgb(color::muted())).child(e.site.clone()))
            .child(div().id(SharedString::from(format!("embed-title-{id}-{ei}"))).cursor_pointer().text_color(rgb(color::link())).font_weight(FontWeight::SEMIBOLD).hover(|s| s.underline()).child(e.title.clone()).on_click(move |_, _, cx| cx.open_url(&u1)))
            .when(!e.description.is_empty(), |d| d.child(div().text_xs().text_color(rgb(color::text())).line_clamp(3).child(e.description.clone())))
            .when_some(image, |d, img_src| {
                d.child(
                    div()
                        .id(SharedString::from(format!("embed-img-{id}-{ei}")))
                        .relative()
                        .mt_1()
                        .rounded_md()
                        .overflow_hidden()
                        .cursor_pointer()
                        .child(img(img_src).w_full().object_fit(ObjectFit::Contain))
                        .when(youtube, |d| d.child(div().absolute().inset_0().flex().items_center().justify_center().child(div().size_12().rounded_full().bg(rgba(0x000000aa)).flex().items_center().justify_center().text_color(rgb(color::bright())).child(Icon::default().path("icons/play.svg")))))
                        .on_click(move |_, _, cx| cx.open_url(&u2)),
                )
            })
            .into_any_element()
    }

    /// Decodes new preview pictures once (base64 to an image), for the messages on screen.
    pub fn chat_images(&mut self) {
        use base64::Engine as _;
        for m in &self.chat.msgs {
            for (ei, e) in m.embeds.iter().enumerate() {
                let k = (m.id.clone(), ei);
                if self.chat.images.contains_key(&k) {
                    continue;
                }
                let Some(b) = e.thumb.as_ref().and_then(|t| base64::engine::general_purpose::STANDARD.decode(t).ok()) else { continue };
                let fmt = if b.starts_with(&[0x89, b'P', b'N', b'G']) { ImageFormat::Png } else if b.starts_with(b"RIFF") { ImageFormat::Webp } else { ImageFormat::Jpeg };
                self.chat.images.insert(k, Arc::new(Image::from_bytes(fmt, b)));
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
            format!(" [file {} {st}{}]", f.name, if ups.is_empty() { String::new() } else { format!(" up {}", ups.join(",")) })
        };
        let msgs: Vec<String> = p.msgs.iter().map(|m| format!("{}:{}{}{}", m.name, m.text.replace('\n', "\\n"), if m.embeds.is_empty() { String::new() } else { format!(" [embed {}]", m.embeds.iter().map(|e| format!("{}|{}|thumb {}", e.site, e.title, e.thumb.as_ref().map_or(0, |t| t.len()))).collect::<Vec<_>>().join(",")) }, m.files.iter().map(&file).collect::<String>())).collect();
        let convs: Vec<String> = p.convs.iter().map(|c| format!("{}{}:{}", if c.key.is_some() { "@" } else { "#" }, c.name, c.unread)).collect();
        let unread: u32 = chats::chat_unread_rooms().values().sum();
        let line = format!("open {}; conv {}; convs [{}]; peers {}; unread {unread}; msgs [{}]", p.open, if p.conv.is_some() { "dm" } else { "room" }, convs.join(" "), p.peers.len(), msgs.join(" | "));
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

/// Tests only: STREAMER_APP_TEST_CHAT="secs|action|arg;;..." drives the chat as a user would,
/// each step that many seconds after the room opened: "send|text" (typed into the box, then
/// sent as Enter does; \n and \t in it are a new line and a tab), "dm|Name" (that person's
/// private chat), "room" (the room's chat), "copycode" (the copy button of the newest code
/// block: the same call as its click), "hide" / "show" (the column).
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
                            let _ = std::thread::spawn(move || chats::chat_send(&r2, &c2, reply.trim(), false));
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
            let _ = this.update_in(cx, |s, window, cx| match action.as_str() {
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
                "share" => s.share_files(arg.split('|').map(std::path::PathBuf::from).collect(), window, cx),
                // A picture pasted (the clipboard's content built here from the file, through
                // the same handling as Ctrl+V: the user's clipboard is never touched).
                "pasteimg" => {
                    let bytes = std::fs::read(&arg).unwrap_or_default();
                    let item = ClipboardItem::new_image(&Image::from_bytes(ImageFormat::Png, bytes));
                    let paths = pasted_files(&item);
                    eprintln!("test: chat pasted {} file(s)", paths.len());
                    s.share_files(paths, window, cx);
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

/// What a paste holds as files to share: files copied in Explorer as they are; a picture (a
/// screenshot) saved as a file first, in %LOCALAPPDATA%\Backseat\pasted (it must stay on disk
/// while others download it).
fn pasted_files(item: &ClipboardItem) -> Vec<std::path::PathBuf> {
    let mut out = vec![];
    for e in item.entries() {
        match e {
            ClipboardEntry::ExternalPaths(p) => out.extend(p.paths().iter().filter(|p| p.is_file()).cloned()),
            ClipboardEntry::Image(img) => {
                let ext = match img.format() {
                    ImageFormat::Png => "png",
                    ImageFormat::Jpeg => "jpg",
                    ImageFormat::Webp => "webp",
                    ImageFormat::Gif => "gif",
                    ImageFormat::Bmp => "bmp",
                    _ => "png",
                };
                let Some(dir) = std::env::var_os("LOCALAPPDATA").map(|d| std::path::PathBuf::from(d).join("Backseat").join("pasted")) else { continue };
                let _ = std::fs::create_dir_all(&dir);
                let ms = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0);
                let path = dir.join(format!("picture-{ms}.{ext}"));
                if std::fs::write(&path, img.bytes()).is_ok() {
                    out.push(path);
                }
            }
            _ => {}
        }
    }
    out
}