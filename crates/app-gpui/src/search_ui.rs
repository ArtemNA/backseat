//! Search over the kept messages: a box in the middle's header, the results in a column on
//! the right (in place of the people), with filters: who wrote it ("from:name" in the box),
//! files, pictures, links, code, the last day or week, every chat or the one on screen.
//! A click on a result opens its chat.

use crate::i18n::{t, tf};
use crate::{avatar, color, Room, Shell};
use backseat_core::chats::{self, Found};
use chat::{Search, HAS_CODE, HAS_FILE, HAS_IMAGE, HAS_LINK};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{Icon, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

/// Results shown at most.
const LIMIT: usize = 100;
const DAY_MS: i64 = 24 * 3600 * 1000;

pub struct SearchPanel {
    pub input: Entity<InputState>,
    /// The results column shows.
    pub open: bool,
    /// `HAS_*` filters on.
    has: u8,
    /// 0: any time, 1: the last day, 2: the last week.
    period: u8,
    /// Every chat (else the one on screen).
    pub all: bool,
    found: Vec<Found>,
    scroll: ScrollHandle,
    /// Tests: the last line written.
    reported: String,
    /// Searches asked so far: only the latest one's results are shown.
    asked: u64,
    /// One search runs at a time (each is a scan of every message); a change meanwhile
    /// searches again when it ends, with the box as it is then.
    running: bool,
    again: bool,
    _sub: Subscription,
}

impl SearchPanel {
    pub fn new(window: &mut Window, cx: &mut Context<Shell>) -> Self {
        let input = cx.new(|cx| InputState::new(window, cx).placeholder(t("search.box")));
        let _sub = cx.subscribe_in(&input, window, |s: &mut Shell, _, e: &InputEvent, _, cx| match e {
            InputEvent::Change => s.run_search(cx),
            InputEvent::PressEnter { .. } => {
                s.search.open = true;
                s.run_search(cx);
            }
            _ => {}
        });
        SearchPanel { input, open: false, has: 0, period: 0, all: true, found: vec![], scroll: ScrollHandle::new(), reported: String::new(), asked: 0, running: false, again: false, _sub }
    }
}

/// The box's text as a search: "from:name" (or "від:"/"от:") picks the author, the rest are
/// words.
pub fn parse(text: &str) -> (String, Option<String>) {
    let mut words = vec![];
    let mut from = None;
    for w in text.split_whitespace() {
        let low = w.to_lowercase();
        match ["from:", "від:", "от:"].iter().find_map(|p| low.strip_prefix(p).map(|_| w[p.len()..].to_string())) {
            Some(f) if !f.is_empty() => from = Some(f),
            _ => words.push(w),
        }
    }
    (words.join(" "), from)
}

impl Shell {
    /// Searches again with the box's text and the filters (each change; a search takes a few
    /// ms even over many thousand messages).
    pub fn run_search(&mut self, cx: &mut Context<Self>) {
        let value = self.search.input.read(cx).value().to_string();
        let (text, from) = parse(&value);
        let s = &mut self.search;
        let any = !text.is_empty() || from.is_some() || s.has != 0 || s.period != 0;
        if any {
            s.open = true;
        }
        let now = chat::now_ms();
        let q = Search {
            text,
            // STREAMER_DEBUG_SEARCH_HERE: only the chat on screen always (the gate's spoiled variant).
            convs: if s.all && std::env::var_os("STREAMER_DEBUG_SEARCH_HERE").is_none() { vec![] } else { vec![self.chat.current()] },
            from,
            has: s.has,
            after: match s.period {
                1 => Some(now - DAY_MS),
                2 => Some(now - 7 * DAY_MS),
                _ => None,
            },
            before: None,
        };
        s.asked += 1;
        if !any {
            s.found = vec![];
            self.report_search();
            cx.notify();
            return;
        }
        // Off the UI thread: a scan of every kept message behind the chat's lock (which a
        // writing link thread holds), at each letter typed. The latest search's results win.
        // STREAMER_DEBUG_SEARCH_SYNC: here, as before (the spoiled variant).
        if std::env::var_os("STREAMER_DEBUG_SEARCH_SYNC").is_some() {
            s.found = chats::chat_search(q, LIMIT);
            self.report_search();
            cx.notify();
            return;
        }
        if s.running {
            s.again = true;
            return;
        }
        s.running = true;
        let asked = s.asked;
        let task = cx.background_executor().spawn(async move { chats::chat_search(q, LIMIT) });
        cx.spawn(async move |this: WeakEntity<Shell>, cx: &mut AsyncApp| {
            let found = task.await;
            let _ = this.update(cx, |s, cx| {
                s.search.running = false;
                if s.search.asked == asked {
                    s.search.found = found;
                    s.report_search();
                    cx.notify();
                }
                if std::mem::take(&mut s.search.again) {
                    s.run_search(cx);
                }
            });
        })
        .detach();
    }

    fn close_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.search.open = false;
        // A search still running shows nothing when it ends.
        self.search.asked += 1;
        self.search.again = false;
        self.search.found.clear();
        self.search.has = 0;
        self.search.period = 0;
        self.search.input.update(cx, |i, cx| i.set_value("", window, cx));
        cx.notify();
    }

    /// The box in a header.
    pub fn search_box(&self) -> impl IntoElement {
        div().w(px(220.)).flex_none().rounded_md().bg(rgb(color::rail())).child(Input::new(&self.search.input).small().prefix(Icon::default().path("icons/search.svg").small()))
    }

    /// A chat's name for a result: "# room" or "@person".
    fn conv_label(&self, conv: &str) -> String {
        if let Some(code) = conv.strip_prefix("room:") {
            let r = self.rooms.iter().find(|r| r.room == code).map(Room::label).unwrap_or_else(|| code.to_string());
            return format!("# {r}");
        }
        let name = self.chat.dms.iter().find(|d| d.conv == conv).map(|d| d.name.clone()).unwrap_or_else(|| "?".into());
        format!("@{name}")
    }

    /// Opens a result's chat.
    fn open_found(&mut self, conv: String, window: &mut Window, cx: &mut Context<Self>) {
        self.layout.studio = false;
        match conv.strip_prefix("room:").map(str::to_string) {
            Some(code) if code == self.snap.room => self.open_conv(None, window, cx),
            Some(code) => {
                if let Some(r) = self.rooms.iter().find(|r| r.room == code).cloned() {
                    self.chat.home = false;
                    self.chat.conv = None;
                    self.open_room(r, cx);
                }
            }
            None => self.open_conv(Some(conv), window, cx),
        }
        cx.notify();
    }

    /// The results column.
    pub fn search_column(&self, cx: &mut Context<Self>) -> Stateful<Div> {
        let s = &self.search;
        let chip = |id: &'static str, label: SharedString, on: bool| {
            div()
                .id(id)
                .h(px(24.))
                .px_2()
                .flex()
                .items_center()
                .rounded_full()
                .text_xs()
                .cursor_pointer()
                .when(on, |d| d.bg(rgb(color::accent())).text_color(rgb(color::on_accent())))
                .when(!on, |d| d.bg(rgb(color::hover())).text_color(rgb(color::text())).hover(|s| s.bg(rgb(color::select()))))
                .child(label)
        };
        let has = |id: &'static str, key: &'static str, bit: u8| {
            chip(id, t(key), s.has & bit != 0).on_click(cx.listener(move |s, _, _, cx| {
                s.search.has ^= bit;
                s.run_search(cx);
            }))
        };
        let period = |id: &'static str, key: &'static str, p: u8| {
            chip(id, t(key), s.period == p).on_click(cx.listener(move |s, _, _, cx| {
                s.search.period = if s.search.period == p { 0 } else { p };
                s.run_search(cx);
            }))
        };
        let results = s.found.iter().enumerate().map(|(i, f)| {
            let conv = f.conv.clone();
            let mut text: String = f.msg.text.split_whitespace().collect::<Vec<_>>().join(" ");
            if text.chars().count() > 220 {
                text = text.chars().take(220).collect::<String>() + "…";
            }
            div()
                .id(("found", i))
                .mx_2()
                .p_2()
                .rounded_md()
                .bg(rgb(color::main()))
                .cursor_pointer()
                .hover(|d| d.bg(rgb(color::hover())))
                .flex()
                .flex_col()
                .gap_1()
                .child(div().flex().items_center().gap_2().text_xs().text_color(rgb(color::muted())).child(div().flex_1().min_w_0().truncate().child(self.conv_label(&f.conv))).child(crate::chat_ui::when(f.msg.ts)))
                .child(div().flex().items_center().gap_2().child(avatar(&f.msg.name).size_5().text_xs()).child(div().truncate().font_weight(FontWeight::SEMIBOLD).text_color(rgb(color::bright())).child(f.msg.name.clone())))
                .when(!text.is_empty(), |d| d.child(div().text_sm().text_color(rgb(color::text())).child(text)))
                .children(f.msg.files.iter().map(|file| {
                    div().flex().items_center().gap_1p5().text_xs().text_color(rgb(color::link())).child(Icon::default().path(if file.mime.starts_with("image/") { "icons/image.svg" } else { "icons/file.svg" }).small()).child(div().truncate().child(file.name.clone()))
                }))
                .on_click(cx.listener(move |s, _, w, cx| s.open_found(conv.clone(), w, cx)))
        });
        let any = !s.input.read(cx).value().trim().is_empty() || s.has != 0 || s.period != 0;
        div()
            .id("search")
            .w(px(340.))
            .h_full()
            .flex_none()
            .bg(rgb(color::side()))
            .flex()
            .flex_col()
            .child(
                div()
                    .h_12()
                    .flex_none()
                    .px_4()
                    .flex()
                    .items_center()
                    .border_b_1()
                    .border_color(rgb(color::line()))
                    .child(div().flex_1().font_weight(FontWeight::SEMIBOLD).text_color(rgb(color::bright())).child(if any { tf("search.found", &[("n", &s.found.len())]) } else { t("search.title") }))
                    .child(crate::icon_button("search-close", "icons/close.svg", t("search.close"), color::bright()).on_click(cx.listener(|s, _, w, cx| s.close_search(w, cx)))),
            )
            .child(
                div()
                    .flex_none()
                    .px_3()
                    .py_2()
                    .flex()
                    .flex_wrap()
                    .gap_1p5()
                    .border_b_1()
                    .border_color(rgb(color::line()))
                    .child(chip("search-all", t(if s.all { "search.all" } else { "search.here" }), true).on_click(cx.listener(|s, _, _, cx| {
                        s.search.all = !s.search.all;
                        s.run_search(cx);
                    })))
                    .child(has("search-files", "search.files", HAS_FILE))
                    .child(has("search-images", "search.images", HAS_IMAGE))
                    .child(has("search-links", "search.links", HAS_LINK))
                    .child(has("search-code", "search.code", HAS_CODE))
                    .child(period("search-day", "search.day", 1))
                    .child(period("search-week", "search.week", 2)),
            )
            .child(crate::scroll_y(
                div()
                    .id("search-results")
                    .overflow_y_scroll()
                    .track_scroll(&s.scroll)
                    .child(
                        div()
                            .py_2()
                            .flex()
                            .flex_col()
                            .gap_1p5()
                            .children(results)
                            .when(s.found.is_empty(), |d| d.child(div().px_4().py_6().text_center().text_sm().text_color(rgb(color::muted())).child(t(if any { "search.none" } else { "search.hint" })))),
                    ),
                &s.scroll,
            ).flex_1().min_h_0())
    }

    /// Tests: a filter turned on or off by name, as its chip's click does.
    pub fn search_filter(&mut self, name: &str, cx: &mut Context<Self>) {
        match name {
            "files" => self.search.has ^= HAS_FILE,
            "images" => self.search.has ^= HAS_IMAGE,
            "links" => self.search.has ^= HAS_LINK,
            "code" => self.search.has ^= HAS_CODE,
            "day" => self.search.period = if self.search.period == 1 { 0 } else { 1 },
            "week" => self.search.period = if self.search.period == 2 { 0 } else { 2 },
            _ => eprintln!("test: search no filter {name}"),
        }
        self.run_search(cx);
    }

    /// Tests: the first result opened, as its click does.
    pub fn open_first_found(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.search.found.first().map(|f| f.conv.clone()) {
            Some(c) => self.open_found(c, window, cx),
            None => eprintln!("test: search nothing to open"),
        }
    }

    /// Tests only (STREAMER_APP_TEST_GPUI): what the search found, when it changes.
    fn report_search(&mut self) {
        if std::env::var_os("STREAMER_APP_TEST_GPUI").is_none() {
            return;
        }
        let items: Vec<String> = self.search.found.iter().map(|f| format!("{}:{}{}", f.msg.name, f.msg.text.replace('\n', "\\n"), f.msg.files.iter().map(|x| format!(" [{}]", x.name)).collect::<String>())).collect();
        let line = format!("search {} found {}: {}", if self.search.all { "all" } else { "here" }, items.len(), items.join(" | "));
        if line != self.search.reported {
            eprintln!("test: {line}");
            self.search.reported = line;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::parse;

    #[test]
    fn from_and_words() {
        assert_eq!(parse("гра  from:Олена завтра"), ("гра завтра".to_string(), Some("Олена".to_string())));
        assert_eq!(parse("ВІД:taras"), (String::new(), Some("taras".to_string())));
        assert_eq!(parse("from: x"), ("from: x".to_string(), None));
    }
}
