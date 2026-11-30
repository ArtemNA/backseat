//! The room's chat, a column to the right of the streams (as Discord's chat beside a call):
//! the room's own chat and private ones as tabs, messages with their formatting (code blocks
//! with a copy button, inline code, bold, italic, struck, spoilers, quotes, links), link
//! previews, and the box to write in (Enter sends, Shift+Enter a new line).

use crate::i18n::{t, tf};
use crate::{color, settings, Shell};
use backseat_core::chats::{self, ChatConv, MsgView};
use chat::markup::{self, Block, Span};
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
const CODE_BG: u32 = 0x1e1f22;
const LINK: u32 = 0x00a8fc;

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
        ChatPanel { open, room: String::new(), conv: None, input, scroll: ScrollHandle::new(), seen: u64::MAX, convs: vec![], peers: vec![], msgs: vec![], revealed: HashSet::new(), images: HashMap::new(), copied: None, sending: false, error: None, stick: true, reported: String::new(), placeholder: String::new(), _sub }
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
        let visible = p.open && self.snap.connected && self.snap.direct.is_none();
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
        if tabs.is_empty() {
            tabs.push((None, format!("# {}", t("chat.room")), 0, true));
        }
        for (_, key, name) in &p.peers {
            if let Some(dm) = chats::chat_dm(key).filter(|dm| !p.convs.iter().any(|c| c.conv == *dm)) {
                tabs.push((Some(dm), name.clone(), 0, true));
            }
        }
        let tab_row = div().id("chat-tabs").flex_none().flex().gap_1().px_3().py_2().overflow_x_scroll().border_b_1().border_color(rgb(color::LINE)).children(tabs.into_iter().enumerate().map(|(i, (conv, label, unread, online))| {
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
                .when(on, |d| d.bg(rgb(0x404249)).text_color(rgb(color::BRIGHT)))
                .when(!on, |d| d.text_color(rgb(if online { color::MUTED } else { color::QUIET })).hover(|s| s.bg(rgb(0x35373c))))
                .when(conv.is_some(), |d| d.child(Icon::default().path("icons/at-sign.svg").xsmall()))
                .child(div().max_w(px(120.)).truncate().child(label))
                .when(unread > 0, |d| d.child(div().px_1p5().rounded_full().bg(rgb(color::LIVE)).text_xs().font_weight(FontWeight::BOLD).text_color(rgb(color::BRIGHT)).child(unread.min(99).to_string())))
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
            list = list.child(div().px_4().py_6().text_color(rgb(color::MUTED)).text_center().child(if conv_info.as_ref().is_some_and(|c| c.key.is_some()) || cur != room_conv { t("chat.empty_dm") } else { t("chat.empty") }));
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
            .bg(rgb(color::MAIN))
            .border_l_1()
            .border_color(rgb(color::LINE))
            .child(div().h_12().flex_none().px_4().flex().items_center().gap_2().border_b_1().border_color(rgb(color::LINE)).child(Icon::default().path("icons/message-square.svg").small().text_color(rgb(color::MUTED))).child(div().flex_1().truncate().font_weight(FontWeight::BOLD).text_color(rgb(color::BRIGHT)).child(title)).child(crate::icon_button("chat-close", "icons/x.svg", t("chat.hide"), color::BRIGHT).on_click(cx.listener(|s, _, _, cx| s.toggle_chat(cx)))))
            .child(tab_row)
            .child(div().id("chat-scroll").flex_1().min_h_0().overflow_y_scroll().track_scroll(&p.scroll).child(list).vertical_scrollbar(&p.scroll))
            .when_some(notice, |d, n| d.child(div().mx_3().mb_1().px_3().py_1p5().rounded_md().bg(rgb(0x3a3220)).text_xs().text_color(rgb(0xf0d48a)).child(n)))
            .child(
                div()
                    .flex_none()
                    .mx_3()
                    .mb_3()
                    .rounded_lg()
                    .bg(rgb(0x383a40))
                    .flex()
                    .items_end()
                    .gap_1()
                    .pr_1()
                    .child(div().flex_1().min_w_0().child(Textarea::new(&p.input).appearance(false)))
                    .child(crate::icon_button("chat-send", "icons/send.svg", t("chat.send"), color::BRIGHT).mb_1().when(p.sending, |d| d.opacity(0.5)).on_click(cx.listener(|s, _, w, cx| s.send_chat(w, cx)))),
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
                Block::Quote(spans) => div().flex().gap_2().child(div().w(px(4.)).flex_none().rounded_sm().bg(rgb(0x4e5058))).child(div().flex_1().min_w_0().child(self.spans(&m.id, bi, &spans, shell.clone()))).into_any_element(),
                Block::Code { lang, code } => self.code_block(&m.id, bi, &lang, &code, cx).into_any_element(),
            });
        }
        for (ei, e) in m.embeds.iter().enumerate() {
            body = body.child(self.embed(&m.id, ei, e));
        }
        let copy_key = format!("msg:{}", m.id);
        let copied = self.was_copied(&copy_key);
        let text = m.text.clone();
        let actions = div()
            .absolute()
            .top(px(-6.))
            .right(px(12.))
            .invisible()
            .group_hover(group.clone(), |s| s.visible())
            .rounded_md()
            .bg(rgb(color::SIDE))
            .border_1()
            .border_color(rgb(color::LINE))
            .child(crate::icon_button(if copied { "msg-copied" } else { "msg-copy" }, if copied { "icons/check.svg" } else { "icons/copy.svg" }, t(if copied { "chat.copied" } else { "chat.copy_text" }), color::BRIGHT).id(SharedString::from(format!("copy-{}", m.id))).on_click(cx.listener(move |s, _, _, cx| s.copy(copy_key.clone(), text.clone(), cx))));
        let status = m.mine.then(|| if m.delivered > 0 { tf("chat.delivered", &[("n", &m.delivered)]).to_string() } else { t("chat.sent").to_string() });
        div()
            .id(SharedString::from(format!("m-{}", m.id)))
            .group(group)
            .relative()
            .px_4()
            .when(head, |d| d.pt_3())
            .py_0p5()
            .hover(|s| s.bg(rgb(0x2e3035)))
            .flex()
            .gap_3()
            .child(if head { crate::avatar(&m.name).into_any_element() } else { div().w_8().flex_none().into_any_element() })
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .when(head, |d| d.child(div().flex().items_baseline().gap_2().child(div().font_weight(FontWeight::SEMIBOLD).text_color(rgb(color::BRIGHT)).child(m.name.clone())).child(div().text_xs().text_color(rgb(color::QUIET)).child(when(m.ts))).when_some(status.clone(), |d, s| d.child(div().text_xs().text_color(rgb(color::QUIET)).child(s)))))
                    .when(!head && status.is_some(), |d| d)
                    .child(body),
            )
            .child(actions)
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
                h.strikethrough = Some(StrikethroughStyle { thickness: px(1.), color: Some(hsla(color::TEXT)) });
            }
            if st.code {
                h.background_color = Some(hsla(CODE_BG));
                h.color = Some(hsla(0xe3e5e8));
            }
            if s.link.is_some() {
                h.color = Some(hsla(LINK));
                h.underline = Some(UnderlineStyle { thickness: px(1.), color: Some(hsla(LINK)), wavy: false });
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
        div().min_w_0().text_color(rgb(color::TEXT)).child(InteractiveText::new(SharedString::from(format!("t-{id}-{bi}")), styled).on_click(ranges, move |i, _, cx| {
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
            .bg(rgb(CODE_BG))
            .border_1()
            .border_color(rgb(0x2b2d31))
            .flex()
            .flex_col()
            .child(
                div()
                    .flex()
                    .items_center()
                    .px_3()
                    .pt_1()
                    .child(div().flex_1().text_xs().text_color(rgb(color::QUIET)).child(if lang.is_empty() { t("chat.code").to_string() } else { lang.to_string() }))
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
                            .text_color(rgb(if copied { color::GREEN } else { color::MUTED }))
                            .hover(|s| s.bg(rgb(0x2b2d31)).text_color(rgb(color::BRIGHT)))
                            .child(Icon::default().path(if copied { "icons/check.svg" } else { "icons/copy.svg" }).xsmall())
                            .child(t(if copied { "chat.copied" } else { "chat.copy" }))
                            .on_click(cx.listener(move |s, _, _, cx| s.copy(key.clone(), code_s.clone(), cx))),
                    ),
            )
            .child(div().id(SharedString::from(format!("code-{id}-{bi}"))).overflow_x_scroll().px_3().pb_2().pt_0p5().font_family("Consolas").text_size(px(13.)).text_color(rgb(0xdbdee1)).children(lines.into_iter().map(|l| div().whitespace_nowrap().child(l))))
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
            .bg(rgb(color::SIDE))
            .border_l_4()
            .border_color(rgb(if youtube { 0xff0033 } else { 0x4e5058 }))
            .p_3()
            .flex()
            .flex_col()
            .gap_1()
            .child(div().text_xs().text_color(rgb(color::MUTED)).child(e.site.clone()))
            .child(div().id(SharedString::from(format!("embed-title-{id}-{ei}"))).cursor_pointer().text_color(rgb(LINK)).font_weight(FontWeight::SEMIBOLD).hover(|s| s.underline()).child(e.title.clone()).on_click(move |_, _, cx| cx.open_url(&u1)))
            .when(!e.description.is_empty(), |d| d.child(div().text_xs().text_color(rgb(color::TEXT)).line_clamp(3).child(e.description.clone())))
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
                        .when(youtube, |d| d.child(div().absolute().inset_0().flex().items_center().justify_center().child(div().size_12().rounded_full().bg(rgba(0x000000aa)).flex().items_center().justify_center().text_color(rgb(color::BRIGHT)).child(Icon::default().path("icons/play.svg")))))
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
        let msgs: Vec<String> = p.msgs.iter().map(|m| format!("{}:{}{}", m.name, m.text.replace('\n', "\\n"), if m.embeds.is_empty() { String::new() } else { format!(" [embed {}]", m.embeds.iter().map(|e| format!("{}|{}|thumb {}", e.site, e.title, e.thumb.as_ref().map_or(0, |t| t.len()))).collect::<Vec<_>>().join(",")) })).collect();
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
        let t0 = Instant::now();
        for (at, action, arg) in steps {
            let wait = Duration::from_secs(at).saturating_sub(t0.elapsed());
            executor.timer(wait).await;
            eprintln!("test: chat step {action} {arg:?}");
            let _ = this.update_in(cx, |s, window, cx| match action.as_str() {
                "send" => {
                    s.chat.input.update(cx, |i, cx| i.set_value(arg.clone(), window, cx));
                    s.send_chat(window, cx);
                }
                "dm" => {
                    let key = s.chat.peers.iter().find(|(_, _, n)| *n == arg).map(|(_, k, _)| k.clone());
                    match key.and_then(|k| chats::chat_dm(&k)) {
                        Some(c) => s.open_conv(Some(c), window, cx),
                        None => eprintln!("test: chat no member {arg}"),
                    }
                }
                "room" => s.open_conv(None, window, cx),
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
