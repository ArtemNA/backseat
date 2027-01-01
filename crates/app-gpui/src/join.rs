//! The join form: make a room, join one by its invite code, or a direct connection (beta)
//! where two people swap two texts (or short codes for them) through any messenger.

use crate::i18n::{t, tf, tu};
use crate::ui::Keyed as _;
use crate::{background, color, settings, set_setting, Room, Shell};
use backseat_core as core;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::select::{Select, SelectEvent, SelectState};
use gpui_kit::component::{Icon, IndexPath, Sizable as _};
use gpui_kit::component::input::{Input, InputState, Textarea, TextareaState};
use gpui_kit::component::Disableable as _;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::time::{Duration, Instant};

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Mode {
    Create,
    Code,
    Direct,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Role {
    Invite,
    Answer,
}

/// A short code for one of our texts.
#[derive(Clone, Debug)]
pub enum Code {
    Valid { code: String, until: Instant },
    /// The service did not answer: only the full text.
    Failed,
    Expired,
}

/// Where a direct connection stands, from our side.
#[derive(Default)]
pub struct Step {
    pub invite: Option<String>,
    pub invite_code: Option<Code>,
    pub answer: Option<String>,
    pub answer_code: Option<Code>,
    pub accepted: bool,
    /// A button's work is running (a few seconds).
    pub making: bool,
}

pub struct Join {
    pub open: bool,
    /// The first page: the name and the two ways in. What a way needs (a code, a room's name)
    /// is asked for on its own page.
    pub start: bool,
    /// A code that came with an invite's link: shown as said, not typed.
    pub invited: bool,
    pub mode: Mode,
    pub role: Role,
    pub server: Entity<InputState>,
    pub name: Entity<InputState>,
    pub title: Entity<InputState>,
    pub code: Entity<InputState>,
    /// What we got from the friend: their invite or their answer (or a short code).
    pub incoming: Entity<TextareaState>,
    /// Our text to send, read only.
    pub outgoing: Entity<TextareaState>,
    pub error: Option<String>,
    /// The room is on another server, as the one at this address said: joining there again is a yes to it.
    pub there: Option<(String, core::group::Another)>,
    /// Said on the first page while there is no room (`Shell::say_state_lost`).
    pub note: Option<SharedString>,
    pub busy: bool,
    pub step: Step,
    /// The direct connection is ours to close the form for once it connects.
    pub direct_open: bool,
    /// Which copy button was pressed last ("code" or "text"), to say "Copied".
    pub copied: Option<&'static str>,
    /// An invite code to put in the code field at the next draw (it needs the window).
    pub pending_code: Option<String>,
    /// The secret of the invite we go by, and its room (`invite_secret`): kept with the room before
    /// the join, which takes it.
    pub secret: Option<(String, String)>,
    /// A server to put in the server field at the next draw (an invite's unknown server).
    pub pending_server: Option<String>,
    /// The page's scroll, so a tall form (the direct texts) scrolls inside the window.
    pub scroll: ScrollHandle,
    /// The language, also on the form, and its listener.
    pub lang: Entity<SelectState<Vec<SharedString>>>,
    _lang_sub: Subscription,
}

fn lang_row() -> usize {
    let now = crate::i18n::current();
    crate::i18n::LANGS.iter().position(|(id, _)| *id == now).unwrap_or(0)
}

/// The box for the direct connection's long text: four whole lines, and nothing of the
/// next one under its lower border.
fn code_box(state: &Entity<TextareaState>) -> Textarea {
    Textarea::new(state).h(px(90.)).overflow_hidden()
}

// Rooms made here are named by a random invite code (Crockford base32, 12 symbols, about
// 60 bits): nobody finds them by guessing. Older rooms are plain names anyone can type.
const CODE_ABC: &[u8] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";

pub fn new_code() -> String {
    let mut b = [0u8; 12];
    crate::system::random(&mut b);
    b.iter().map(|x| CODE_ABC[(x & 31) as usize] as char).collect()
}

/// An invite code: 12 symbols, or 20 for a temporary room (`protocol::temp`).
pub fn is_code(room: &str) -> bool {
    (room.len() == 12 && room.bytes().all(|c| CODE_ABC.contains(&c))) || protocol::temp::looks_temp(room)
}

/// The https page for a room's invite, on the room's own server (ws -> http, wss -> https).
/// A temporary room's page (`/t/`) also shows when it ends, and names it. The room's `secret`
/// (`chat::secret`) comes after "#", which no browser sends to a server.
pub fn invite_link(r: &Room, secret: Option<&str>) -> String {
    let rest = r.server.strip_prefix("ws").unwrap_or(&r.server);
    let host = rest.split("://").nth(1).unwrap_or_default().split('/').next().unwrap_or_default();
    let proto = rest.split("://").next().unwrap_or_default();
    // A temporary room's link (/t/, with its end); a lasting signed one is an ordinary room's.
    let secret = secret.map(|s| format!("#k={s}")).unwrap_or_default();
    if protocol::temp::ends(&r.room).is_some() {
        // The "&" ends the name for a version before 0.6.0-beta.5, which reads on past the "#".
        let title = r.title.as_deref().map(|t| format!("?title={}{}", percent_encode(t), if secret.is_empty() { "" } else { "&" })).unwrap_or_default();
        return format!("http{proto}://{host}/t/{}{title}{secret}", fmt_code(&r.room));
    }
    format!("http{proto}://{host}/j/{}{secret}", fmt_code(&r.room))
}

/// The secret a link carries (`invite_link`; the app's own link has it as `&k=`), also in the
/// middle of a pasted message.
pub fn parse_secret(link: &str) -> Option<String> {
    link.rmatch_indices("k=").filter(|(i, _)| link[..*i].ends_with(['#', '&', '?'])).find_map(|(i, _)| {
        let v: String = link[i + 2..].chars().take_while(char::is_ascii_alphanumeric).collect();
        chat::secret::parse_secret(&v)
    })
}

fn percent_encode(s: &str) -> String {
    s.bytes().map(|b| if b.is_ascii_alphanumeric() || b"-._~".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") }).collect()
}

/// The server a link names: `server=` in the app's link (the invite page puts its own
/// address there), else the host of an invite page's link (`https://host/j/...` ->
/// `wss://host/ws`). None for a bare code.
pub fn parse_server(link: &str) -> Option<String> {
    let link = link.trim();
    if let Some(v) = query_value(link, "server") {
        return (v.starts_with("ws://") || v.starts_with("wss://")).then_some(v);
    }
    let (scheme, rest) = link.split_once("://")?;
    let ws = match scheme.to_ascii_lowercase().as_str() {
        "https" => "wss",
        "http" => "ws",
        _ => return None,
    };
    let (host, path) = rest.split_once('/')?;
    (!host.is_empty() && (path.starts_with("j/") || path.starts_with("t/"))).then(|| format!("{ws}://{host}/ws"))
}

/// One query parameter of a link, percent-decoded.
fn query_value(link: &str, key: &str) -> Option<String> {
    let q = link.split_once('?')?.1;
    let v = q.split('&').find_map(|kv| kv.strip_prefix(key).and_then(|r| r.strip_prefix('=')))?;
    let mut bytes = Vec::new();
    let mut it = v.bytes();
    while let Some(b) = it.next() {
        match b {
            b'%' => {
                let h: String = it.by_ref().take(2).map(|c| c as char).collect();
                bytes.push(u8::from_str_radix(&h, 16).ok()?);
            }
            b'+' => bytes.push(b' '),
            b => bytes.push(b),
        }
    }
    String::from_utf8(bytes).ok()
}

/// The room's name a temporary room's link carries (`...?title=Friday%20games`), if any.
pub fn parse_title(link: &str) -> Option<String> {
    let v = link.split_once("title=")?.1.split('&').next()?;
    let mut bytes = Vec::new();
    let mut it = v.bytes();
    while let Some(b) = it.next() {
        match b {
            b'%' => {
                let h: String = it.by_ref().take(2).map(|c| c as char).collect();
                bytes.push(u8::from_str_radix(&h, 16).ok()?);
            }
            b'+' => bytes.push(b' '),
            b => bytes.push(b),
        }
    }
    let t: String = String::from_utf8(bytes).ok()?.trim().chars().take(protocol::MAX_TITLE_LEN).collect();
    (!t.is_empty()).then_some(t)
}

/// A temporary room whose end has passed by this computer's clock.
pub fn temp_over(room: &str) -> bool {
    protocol::temp::ends(room).is_some_and(|e| protocol::temp::now() >= e)
}

pub fn fmt_code(c: &str) -> String {
    c.as_bytes().chunks(4).map(|x| String::from_utf8_lossy(x).into_owned()).collect::<Vec<_>>().join("-")
}

/// A code or a link carrying one, as typed or pasted; None if it is neither.
pub fn parse_code(text: &str) -> Option<String> {
    let mut v = text.trim().to_string();
    for key in ["/j/", "/t/", "join/"] {
        if let Some(i) = v.find(key) {
            v = v[i + key.len()..].chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '-').collect();
            break;
        }
    }
    let v: String = v
        .to_uppercase()
        .chars()
        .filter(|c| !c.is_whitespace() && *c != '-')
        .map(|c| match c {
            'O' => '0',
            'I' | 'L' => '1',
            'U' => 'V',
            c => c,
        })
        .collect();
    is_code(&v).then_some(v)
}

/// A pasted direct text is a short code when, without spaces and hyphens, it is 8 letters
/// and digits.
fn looks_like_short(v: &str) -> bool {
    let v: String = v.chars().filter(|c| !c.is_whitespace() && *c != '-').collect();
    v.len() == 8 && v.chars().all(|c| c.is_ascii_alphanumeric())
}

/// Whether an invite's server is one we already use (a built-in server, the settings', or a
/// saved room's): only then the app goes there by itself.
pub fn server_known<'a>(server: &str, built_in: bool, ours: impl IntoIterator<Item = &'a str>) -> bool {
    let same = |a: &str| a.trim().trim_end_matches('/').eq_ignore_ascii_case(server.trim().trim_end_matches('/'));
    built_in || ours.into_iter().any(same)
}

pub fn show_short(c: &str) -> String {
    format!("{}-{}", &c[..4.min(c.len())], &c[4.min(c.len())..])
}

fn clock(left: Duration) -> String {
    let s = left.as_secs_f64().ceil() as u64;
    format!("{}:{:02}", s / 60, s % 60)
}

pub fn short_codes_on() -> bool {
    settings().get("shortCode").and_then(|v| v.as_bool()) != Some(false)
}

/// A short code for a text, or what went wrong; None when short codes are off. Blocks.
fn short_code_for(text: &str) -> Option<Code> {
    if !short_codes_on() {
        return None;
    }
    Some(match core::shortcode_put(text) {
        Ok(r) => Code::Valid { code: r.code, until: Instant::now() + Duration::from_secs(r.expires_in) },
        Err(_) => Code::Failed,
    })
}

/// What the person pasted: a full text as is, or the text behind a short code. Blocks.
fn pasted_text(value: &str) -> Result<String, String> {
    let v = value.trim();
    if !looks_like_short(v) {
        return Ok(v.to_string());
    }
    if !short_codes_on() {
        return Err(t("direct.codes_off").to_string());
    }
    core::shortcode_get(v).map_err(|e| if e == "not_found" { t("direct.code_not_found").to_string() } else { tf("direct.code_failed", &[("e", &e)]).to_string() })
}

impl Join {
    pub fn new(window: &mut Window, cx: &mut Context<Shell>) -> Join {
        let state = core::state_load();
        let saved = state.get("join");
        let s = |k: &str| saved.and_then(|j| j.get(k)).and_then(|v| v.as_str()).unwrap_or_default().to_string();
        let default_server = settings().get("server").and_then(|v| v.as_str()).filter(|v| !v.is_empty()).map(String::from).unwrap_or_else(|| {
            let v = s("server");
            if v.is_empty() { "ws://127.0.0.1:7800/ws".into() } else { v }
        });
        let server = core::built_in().map(String::from).unwrap_or(default_server);
        let name = s("name");
        let names: Vec<SharedString> = crate::i18n::LANGS.iter().map(|(_, n)| SharedString::from(*n)).collect();
        let lang = cx.new(|cx| SelectState::new(names, Some(IndexPath::new(lang_row())), window, cx));
        let _lang_sub = cx.subscribe_in(&lang, window, |_, p, e: &SelectEvent<Vec<SharedString>>, _, cx| {
            let SelectEvent::Confirm(_) = e;
            let row = p.read(cx).selected_index(cx).map_or(0, |i| i.row);
            if let Some((id, _)) = crate::i18n::LANGS.get(row) {
                crate::i18n::set_language(id);
            }
            cx.notify();
        });
        Join {
            open: false,
            start: true,
            invited: false,
            mode: Mode::Create,
            role: Role::Invite,
            server: cx.new(|cx| InputState::new(window, cx).default_value(server)),
            name: cx.new(|cx| InputState::new(window, cx).placeholder(t("join.name_hint")).default_value(name)),
            title: cx.new(|cx| InputState::new(window, cx).placeholder(t("join.room_title"))),
            code: cx.new(|cx| InputState::new(window, cx).placeholder("K7Q2-9XMB-4TQ1")),
            incoming: cx.new(|cx| TextareaState::new(window, cx).rows(4)),
            outgoing: cx.new(|cx| TextareaState::new(window, cx).rows(4)),
            error: None,
            there: None,
            note: None,
            busy: false,
            step: Step::default(),
            direct_open: false,
            copied: None,
            pending_code: None,
            secret: None,
            pending_server: None,
            scroll: ScrollHandle::new(),
            lang,
            _lang_sub,
        }
    }
}

impl Shell {
    pub fn join_shown(&self) -> bool {
        self.join.open || (!self.snap.connected && self.rooms.is_empty())
    }

    pub fn open_join(&mut self, cx: &mut Context<Self>) {
        self.join.open = true;
        self.join.start = true;
        // Left by the join before (by code, by a link, direct): the form showed that page again.
        self.join.mode = Mode::Create;
        self.join.invited = false;
        self.join.error = None;
        cx.notify();
    }

    /// The form shows its first page: the ways in.
    pub(crate) fn first_page(&self) -> bool {
        let j = &self.join;
        j.start && j.mode == Mode::Create && !j.busy && j.error.is_none()
    }

    /// "Back": to the first page, then to the rooms there are.
    pub(crate) fn join_back(&mut self, cx: &mut Context<Self>) {
        // With no rooms the form stays whatever is pressed: its first page then.
        if self.join.start && (self.snap.connected || !self.rooms.is_empty()) {
            self.join.open = false;
        } else {
            self.join.start = true;
            self.join.invited = false;
            self.join.mode = Mode::Create;
        }
        self.join.error = None;
        cx.notify();
    }

    /// One of the first page's ways in.
    fn way_in(&mut self, mode: Mode, window: &mut Window, cx: &mut Context<Self>) {
        self.join.start = false;
        self.join.invited = false;
        self.set_mode(mode, cx);
        // Straight to typing: the name first, if there is none yet.
        let field = if self.field(&self.join.name.clone(), cx).is_empty() { &self.join.name } else { match mode { Mode::Create => &self.join.title, _ => &self.join.code } };
        if mode != Mode::Direct {
            field.clone().update(cx, |i, cx| i.focus(window, cx));
        }
    }

    fn field(&self, state: &Entity<InputState>, cx: &App) -> String {
        state.read(cx).value().trim().to_string()
    }

    pub fn set_mode(&mut self, mode: Mode, cx: &mut Context<Self>) {
        self.join.mode = mode;
        self.join.error = None;
        cx.notify();
    }

    pub fn set_role(&mut self, role: Role, window: &mut Window, cx: &mut Context<Self>) {
        self.join.role = role;
        self.reset_direct(window, cx);
    }

    /// The direct form starts over (a new role, or the connection ended).
    pub fn reset_direct(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.join.step = Step::default();
        self.join.copied = None;
        self.join.incoming.update(cx, |s, cx| s.set_value("", window, cx));
        self.join.outgoing.update(cx, |s, cx| s.set_value("", window, cx));
        cx.notify();
    }

    /// The form's main button: make a room or join one by its invite.
    pub fn submit(&mut self, cx: &mut Context<Self>) {
        self.join.error = None;
        let server = self.field(&self.join.server.clone(), cx);
        let name = self.field(&self.join.name.clone(), cx);
        let room = match self.join.mode {
            Mode::Direct => return,
            Mode::Create => {
                let title = self.field(&self.join.title.clone(), cx);
                if title.is_empty() {
                    self.join.error = Some(t("join.need_title").to_string());
                    cx.notify();
                    return;
                }
                let room = new_code();
                self.join.secret = Some((room.clone(), chat::secret::new_secret()));
                Room { server, room, name, title: Some(title) }
            }
            Mode::Code => match parse_code(&self.field(&self.join.code.clone(), cx)) {
                // A pasted link names its server: the room is on that one.
                Some(code) => {
                    let pasted = self.field(&self.join.code.clone(), cx);
                    let server = core::built_in().map(String::from).or_else(|| parse_server(&pasted)).unwrap_or(server);
                    // (None in the field: it may be the code of the link that opened this form.)
                    if let Some(s) = parse_secret(&pasted) {
                        self.join.secret = Some((code.clone(), s));
                    }
                    Room { server, room: code, name, title: parse_title(&pasted) }
                }
                None => {
                    self.join.error = Some(t("join.bad_code").to_string());
                    cx.notify();
                    return;
                }
            },
        };
        if room.name.is_empty() {
            self.join.error = Some(t("direct.need_name").to_string());
            cx.notify();
            return;
        }
        self.join_room(room, cx);
    }

    /// The secret of the invite that brought us to `r`, taken for its join.
    pub(crate) fn secret_for(&mut self, r: &Room) -> Option<String> {
        self.join.secret.take_if(|(room, _)| *room == r.room).map(|(_, s)| s)
    }

    /// Joins from the form; on success the form closes and the room is saved.
    fn join_room(&mut self, r: Room, cx: &mut Context<Self>) {
        self.join.busy = true;
        if let Some((_, a)) = self.join.there.take().filter(|(server, _)| *server == r.server) {
            a.agree();
        }
        let core = self.core.clone();
        let room = r.clone();
        let secret = self.secret_for(&r);
        let task = background::run(cx, "joining", move || {
            if let Some(s) = secret {
                core::chats::came_with_secret(&room.room, &s);
            }
            core::connect(&core, &room.server, &room.room, &room.name, room.title.as_deref())
        });
        cx.spawn(async move |this: WeakEntity<Shell>, cx: &mut AsyncApp| {
            let result = task.await;
            let _ = this.update(cx, |s, cx| {
                s.join.busy = false;
                match result {
                    Ok(()) => {
                        s.current = Some(r.clone());
                        s.remember(&r);
                        core::state_update(|state| {
                            state.insert("join".into(), r.to_json());
                        });
                        s.join.open = false;
                        s.clear_problem();
                        s.failed = None;
                    }
                    Err(e) => {
                        s.join.there = core::group::another(&e).map(|a| (r.server.clone(), a));
                        s.join.error = Some(s.join_error(&r.room, &e));
                    }
                }
                s.tick(cx);
            });
        })
        .detach();
        cx.notify();
    }

    /// "Make the invite": our invite text, then a short code for it.
    pub fn make_invite(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let name = self.field(&self.join.name.clone(), cx);
        if name.is_empty() {
            self.join.error = Some(t("direct.need_name").to_string());
            cx.notify();
            return;
        }
        self.join.error = None;
        self.join.step.making = true;
        let core = self.core.clone();
        let task = background::run(cx, "the invite", move || {
            let text = core::direct_invite(&core, &name)?;
            let code = short_code_for(&text);
            Ok((text, code))
        });
        cx.spawn_in(window, async move |this: WeakEntity<Shell>, cx: &mut AsyncWindowContext| {
            let result = task.await;
            let _ = this.update_in(cx, |s, window, cx| {
                s.join.step.making = false;
                match result {
                    Ok((text, code)) => {
                        s.join.outgoing.update(cx, |o, cx| o.set_value(text.clone(), window, cx));
                        s.join.step.invite = Some(text);
                        s.join.step.invite_code = code;
                        s.join.open = true;
                    }
                    Err(e) => s.join.error = Some(e),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// "Connect": the friend's answer (or its short code).
    pub fn accept_answer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let pasted = self.join.incoming.read(cx).value().to_string();
        self.join.error = None;
        self.join.step.making = true;
        let core = self.core.clone();
        let task = background::run(cx, "connecting", move || core::direct_accept(&core, &pasted_text(&pasted)?));
        cx.spawn_in(window, async move |this: WeakEntity<Shell>, cx: &mut AsyncWindowContext| {
            let result = task.await;
            let _ = this.update_in(cx, |s, _, cx| {
                s.join.step.making = false;
                match result {
                    Ok(()) => {
                        s.join.step.accepted = true;
                        s.join.direct_open = true;
                    }
                    Err(e) => s.join.error = Some(e),
                }
                s.tick(cx);
            });
        })
        .detach();
        cx.notify();
    }

    /// "Make the answer": takes the friend's invite (or its short code), gives our answer.
    pub fn make_answer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let name = self.field(&self.join.name.clone(), cx);
        if name.is_empty() {
            self.join.error = Some(t("direct.need_name").to_string());
            cx.notify();
            return;
        }
        let pasted = self.join.incoming.read(cx).value().to_string();
        self.join.error = None;
        self.join.step.making = true;
        let core = self.core.clone();
        let task = background::run(cx, "the answer", move || {
            let text = core::direct_answer(&core, &pasted_text(&pasted)?, &name)?;
            let code = short_code_for(&text);
            Ok((text, code))
        });
        cx.spawn_in(window, async move |this: WeakEntity<Shell>, cx: &mut AsyncWindowContext| {
            let result = task.await;
            let _ = this.update_in(cx, |s, window, cx| {
                s.join.step.making = false;
                match result {
                    Ok((text, code)) => {
                        s.join.direct_open = true;
                        s.join.outgoing.update(cx, |o, cx| o.set_value(text.clone(), window, cx));
                        s.join.step.answer = Some(text);
                        s.join.step.answer_code = code;
                        s.join.open = true;
                    }
                    Err(e) => s.join.error = Some(e),
                }
                s.tick(cx);
            });
        })
        .detach();
        cx.notify();
    }

    /// Codes past their 5 minutes become "expired".
    pub fn expire_codes(&mut self) {
        for c in [&mut self.join.step.invite_code, &mut self.join.step.answer_code] {
            if let Some(Code::Valid { until, .. }) = c {
                if *until <= Instant::now() {
                    *c = Some(Code::Expired);
                }
            }
        }
    }

    /// The code shown with our text, as the test driver reads it: "K7Q2-9XMB valid 4:59".
    pub fn shown_code(&self) -> Option<String> {
        let code = if self.join.step.answer.is_some() { &self.join.step.answer_code } else { &self.join.step.invite_code };
        match code {
            Some(Code::Valid { code, until }) => Some(format!("{} valid {}", show_short(code), clock(until.saturating_duration_since(Instant::now())))),
            _ => None,
        }
    }

    pub fn render_join(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // The language may have been changed in the settings meanwhile.
        let row = lang_row();
        if self.join.lang.read(cx).selected_index(cx).map(|i| i.row) != Some(row) {
            self.join.lang.update(cx, |s, cx| s.set_selected_index(Some(IndexPath::new(row)), window, cx));
        }
        let j = &self.join;
        let mode = j.mode;
        let back = self.snap.connected || !self.rooms.is_empty();
        let label = |text: SharedString| div().text_xs().font_weight(FontWeight::SEMIBOLD).text_color(rgb(color::muted())).child(text);
        // A test (or a direct connection ending) sets the way itself: its page then.
        let start = self.first_page();
        let server_row = core::built_in().is_none() && mode != Mode::Direct && !start;
        let name = div().flex().flex_col().gap_2().child(label(tu("connect.name"))).child(Input::new(&j.name));
        let way = |id: &'static str, icon: &'static str, title: &str, about: &str, main: bool| {
            div()
                .id(id)
                .keyed()
                .px_4()
                .py(px(14.))
                .flex()
                .items_center()
                .gap(px(14.))
                .rounded_lg()
                .border_1()
                .border_color(rgb(color::strong()))
                .bg(rgb(color::soft()))
                .cursor_pointer()
                .hover(|s| s.bg(rgb(color::hover())))
                .child(div().size_10().flex_none().rounded_full().flex().items_center().justify_center().bg(rgb(if main { color::accent() } else { color::select() })).text_color(rgb(if main { color::on_accent() } else { color::bright() })).child(Icon::default().path(icon).size_5()))
                .child(div().flex_1().min_w_0().flex().flex_col().child(div().text_size(px(15.)).font_weight(FontWeight::SEMIBOLD).text_color(rgb(color::bright())).child(t(title))).child(div().text_size(px(13.)).text_color(rgb(color::muted())).child(t(about))))
                .child(crate::ui::chevron("icons/chevron-right.svg"))
        };
        let hero = |title: SharedString, about: Option<SharedString>| div().flex().flex_col().gap_1p5().child(div().text_size(px(22.)).font_weight(FontWeight::BOLD).text_color(rgb(color::bright())).child(title)).children(about.map(|a| div().text_color(rgb(color::muted())).child(a)));
        let red = |e: SharedString| div().p_2().rounded_md().bg(rgb(0x3b2326)).text_color(rgb(0xffb4b4)).child(e);
        let error = j.error.clone().map(|e| red(e.into()));
        let note = j.note.clone().filter(|_| self.rooms.is_empty()).map(red);
        let page = if start {
            div()
                .flex()
                .flex_col()
                .gap(px(18.))
                .child(hero("Backseat".into(), Some(t("join.about"))))
                .children(note)
                .child(name)
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(10.))
                        .child(way("m-code", "icons/ticket.svg", "join.code_mode", "join.code_about", true).on_click(cx.listener(|s, _, w, cx| s.way_in(Mode::Code, w, cx))))
                        .child(way("m-create", "icons/plus.svg", "join.create_mode", "join.create_about", false).on_click(cx.listener(|s, _, w, cx| s.way_in(Mode::Create, w, cx)))),
                )
                .child(
                    div().flex().justify_center().child(
                        div()
                            .id("m-direct")
                            .keyed()
                            .flex()
                            .items_center()
                            .gap_2()
                            .cursor_pointer()
                            .text_size(px(13.))
                            .text_color(rgb(color::link()))
                            .hover(|s| s.underline())
                            .child(Icon::default().path("icons/zap.svg").small())
                            .child(t("join.direct"))
                            .child(crate::beta())
                            .on_click(cx.listener(|s, _, w, cx| s.way_in(Mode::Direct, w, cx))),
                    ),
                )
        } else {
            let title = match mode {
                Mode::Create => t("join.create_mode"),
                Mode::Code if j.invited => t("join.invited"),
                Mode::Code => t("join.code_mode"),
                Mode::Direct => t("join.direct"),
            };
            let about = match mode {
                Mode::Code if j.invited => Some(tf("join.invited_about", &[("code", &j.code.read(cx).value())])),
                Mode::Create => Some(t("join.create_about")),
                _ => None,
            };
            let submit = (mode != Mode::Direct).then(|| {
                Button::new("join-submit")
                    .cursor_pointer()
                    .primary()
                    .disabled(self.join.busy)
                    .label(t(if self.join.busy { "direct.connecting" } else if mode == Mode::Create { "join.create" } else { "join.enter" }))
                    .on_click(cx.listener(|s, _, _, cx| s.submit(cx)))
            });
            div()
                .flex()
                .flex_col()
                .gap(px(14.))
                .child(hero(title, about))
                .when(server_row, |d| d.child(label(tu("connect.server"))).child(Input::new(&j.server)))
                .child(name)
                .when(mode == Mode::Create, |d| d.child(label(tu("join.room_title"))).child(Input::new(&j.title)))
                .when(mode == Mode::Code && !j.invited, |d| d.child(label(tu("join.code"))).child(Input::new(&j.code)))
                .when(mode == Mode::Direct, |d| d.child(self.render_direct(cx)))
                .children(error)
                .children(submit)
        };
        // One step back: to the first page, then to the rooms there are.
        let back = (!start || back).then(|| {
            Button::new("join-back").cursor_pointer().ghost().small().icon(Icon::default().path("icons/arrow-left.svg")).label(t("join.back")).on_click(cx.listener(|s, _, _, cx| s.join_back(cx)))
        });
        // Like the webview: the darkest page, the form a card on it, fields darker than the card.
        crate::scroll_y(div().id("join-page").size_full().bg(rgb(color::rail())).overflow_y_scroll().track_scroll(&self.join.scroll).child(div().min_h_full().flex().flex_col().items_center().child(
            div().my_auto().py_8().flex_none().child(
                div()
                    .w(px(440.))
                    .p(px(28.))
                    .rounded(px(12.))
                    .bg(rgb(color::main()))
                    .flex()
                    .flex_col()
                    .gap(px(18.))
                    .when_some(back, |d, b| d.child(div().flex().ml(px(-8.)).child(b)))
                    .child(page)
                    .child(div().h(px(1.)).bg(rgb(color::line())))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(Icon::default().path("icons/languages.svg").small().text_color(rgb(color::muted())))
                            .child(div().w(px(150.)).cursor_pointer().child(Select::new(&self.join.lang).small()))
                            .child(div().flex_1())
                            .child(Button::new("join-settings").cursor_pointer().ghost().small().icon(Icon::default().path("icons/settings.svg")).label(t("set.open")).on_click(cx.listener(|s, _, w, cx| s.open_settings(crate::dialogs::SetTab::General, w, cx)))),
                    ),
            ),
        ))
        , &self.join.scroll).size_full()
    }

    fn render_direct(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let j = &self.join;
        let st = &j.step;
        let making = st.making;
        let bold = |text: SharedString| div().font_weight(FontWeight::BOLD).text_color(rgb(color::bright())).child(text);
        let small = |text: SharedString| div().text_xs().text_color(rgb(color::muted())).child(text);
        let short = Checkbox::new("direct-short").cursor_pointer().label(t("direct.short")).checked(short_codes_on()).on_click(cx.listener(|_, v: &bool, _, cx| {
            set_setting("shortCode", serde_json::Value::Bool(*v));
            cx.notify();
        }));
        // Our text: the short code first when there is one, the full text below it.
        let outgoing = |title: SharedString, code: &Option<Code>, cx: &mut Context<Self>| {
            let mut col = div().flex().flex_col().gap_2().child(bold(title));
            match code {
                Some(Code::Valid { code, until }) => {
                    let shown = show_short(code);
                    let copy = shown.clone();
                    col = col
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_3()
                                .child(div().px_3().py_1().rounded_md().bg(rgb(color::rail())).border_1().border_color(rgb(color::line())).text_size(px(22.)).font_family("Consolas").font_weight(FontWeight::SEMIBOLD).text_color(rgb(color::bright())).child(shown))
                                .child(Button::new("copy-code").cursor_pointer().label(t(if j.copied == Some("code") { "direct.copied" } else { "direct.copy_code" })).on_click(cx.listener(move |s, _, _, cx| {
                                    cx.write_to_clipboard(ClipboardItem::new_string(copy.clone()));
                                    s.join.copied = Some("code");
                                    cx.notify();
                                })))
                                .child(small(tf("direct.code_left", &[("time", &clock(until.saturating_duration_since(Instant::now())))]))),
                        )
                        .child(small(t("direct.or_text")));
                }
                Some(Code::Failed) => col = col.child(small(t("direct.no_code"))),
                Some(Code::Expired) => col = col.child(small(t("direct.code_expired"))),
                None => {}
            }
            let text = j.outgoing.read(cx).value().to_string();
            col.child(code_box(&j.outgoing).readonly(true)).child(div().flex().child(Button::new("copy-text").cursor_pointer().label(t(if j.copied == Some("text") { "direct.copied" } else { "direct.copy" })).on_click(cx.listener(move |s, _, _, cx| {
                cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
                s.join.copied = Some("text");
                cx.notify();
            }))))
        };
        let role = j.role;
        let mut col = div()
            .flex()
            .flex_col()
            .gap_3()
            .child(small(t("direct.about")))
            .child(
                crate::ui::choices("role")
                    .w_full()
                    .child(crate::ui::choice("r-invite", t("direct.role_invite"), role == Role::Invite).flex_grow_1().on_click(cx.listener(|s, _, w, cx| s.set_role(Role::Invite, w, cx))))
                    .child(crate::ui::choice("r-answer", t("direct.role_answer"), role == Role::Answer).flex_grow_1().on_click(cx.listener(|s, _, w, cx| s.set_role(Role::Answer, w, cx)))),
            );
        let busy_label = |idle: &str| t(if making { "direct.making" } else { idle });
        match (role, st.invite.is_some(), st.answer.is_some()) {
            (Role::Invite, false, _) => {
                col = col.child(short).child(Button::new("make-invite").cursor_pointer().primary().disabled(making).label(busy_label("direct.make_invite")).on_click(cx.listener(|s, _, w, cx| s.make_invite(w, cx))));
            }
            (Role::Invite, true, _) => {
                col = col
                    .child(outgoing(t("direct.send_invite"), &st.invite_code, cx))
                    .child(bold(t("direct.paste_answer")))
                    .child(code_box(&j.incoming))
                    .child(
                        Button::new("connect").cursor_pointer()
                            .primary()
                            .disabled(making || st.accepted)
                            .label(if st.accepted { t("direct.connecting") } else { busy_label("direct.connect") })
                            .on_click(cx.listener(|s, _, w, cx| s.accept_answer(w, cx))),
                    )
                    .children(self.direct_link_note());
            }
            (Role::Answer, _, false) => {
                col = col
                    .child(short)
                    .child(bold(t("direct.paste_invite")))
                    .child(code_box(&j.incoming))
                    .child(Button::new("make-answer").cursor_pointer().primary().disabled(making).label(busy_label("direct.make_answer")).on_click(cx.listener(|s, _, w, cx| s.make_answer(w, cx))));
            }
            (Role::Answer, _, true) => {
                col = col.child(outgoing(t("direct.send_answer"), &st.answer_code, cx)).child(small(t("direct.wait"))).children(self.direct_link_note());
            }
        }
        col
    }

    /// What the direct form says, in short, for tests ("direct form after the end: ...").
    /// While no direct way exists: a hole is being punched (up to 5 minutes, waiting for the
    /// friend), or it did not work either.
    fn direct_link_note(&self) -> Option<Div> {
        match self.snap.direct {
            Some("punching") => Some(div().text_xs().text_color(rgb(0xf0b232)).child(t("direct.punching"))),
            Some("failed") => Some(div().text_xs().text_color(rgb(0xffb4b4)).child(t("direct.punch_failed"))),
            _ => None,
        }
    }

    pub fn direct_form_text(&self) -> String {
        let st = &self.join.step;
        match (self.join.role, st.invite.is_some(), st.answer.is_some()) {
            (Role::Invite, false, _) => "Make a short code (keeps the text on our server for 5 minutes) Make the invite".into(),
            (Role::Invite, true, _) => "1. Send this to your friend: ...".into(),
            (Role::Answer, _, false) => "Make a short code (keeps the text on our server for 5 minutes) 1. Paste the code or the invite you got".into(),
            (Role::Answer, _, true) => "2. Send this back: ...".into(),
        }
    }
}

/// Tests only: STREAMER_APP_TEST_DIRECT="invite|answer NAME DIR [code|nocode] [leave]" drives
/// the direct form like a person; the texts go through files in DIR instead of a messenger.
/// The gates read the words it reports in.
pub fn test_direct(window: &mut Window, cx: &mut Context<Shell>) {
    let Ok(spec) = std::env::var("STREAMER_APP_TEST_DIRECT") else { return };
    let parts: Vec<String> = spec.split(' ').map(String::from).collect();
    if parts.len() < 3 {
        return;
    }
    let (role, name, dir) = (parts[0].clone(), parts[1].clone(), std::path::PathBuf::from(&parts[2]));
    let rest: Vec<String> = parts[3..].to_vec();
    let use_code = rest.iter().any(|r| r == "code");
    set_setting("shortCode", serde_json::Value::Bool(!rest.iter().any(|r| r == "nocode")));
    cx.spawn_in(window, async move |this: WeakEntity<Shell>, cx: &mut AsyncWindowContext| {
        let executor = cx.background_executor().clone();
        let wait = |ms: u64| executor.timer(Duration::from_millis(ms));
        wait(1500).await;
        // Polls `f` on the UI thread every 250 ms until it gives something, up to `ms`.
        macro_rules! until {
            ($ms:expr, $f:expr) => {{
                let end = Instant::now() + Duration::from_millis($ms);
                let mut got = None;
                while Instant::now() < end {
                    if let Ok(Some(v)) = this.update(cx, $f) {
                        got = Some(v);
                        break;
                    }
                    executor.timer(Duration::from_millis(250)).await;
                }
                got
            }};
        }
        let file = |n: &str| dir.join(n);
        // Whole at once: the other app reads it the moment it is there, and once read it empty.
        let hand_over = |n: &str, text: &str| {
            let part = file(&format!("{n}.part"));
            let _ = std::fs::write(&part, text).and_then(|()| std::fs::rename(&part, file(n))); // disk: a test's own
        };
        let _ = this.update_in(cx, |s, window, cx| {
            s.join.open = true;
            s.join.mode = Mode::Direct;
            s.join.role = if role == "invite" { Role::Invite } else { Role::Answer };
            s.reset_direct(window, cx);
            let n = name.clone();
            s.join.name.update(cx, |i, cx| i.set_value(n, window, cx));
        });
        // What we send: the short code when the form shows one (and the run uses codes).
        let outgoing = |s: &mut Shell, _: &mut Context<Shell>| -> Option<(String, Option<String>)> {
            let st = &s.join.step;
            let text = st.answer.clone().or(st.invite.clone())?;
            Some((text, s.shown_code()))
        };
        let report = |m: String| eprintln!("test: {m}");
        if role == "invite" {
            let _ = this.update_in(cx, |s, window, cx| s.make_invite(window, cx));
            let Some((text, code)) = until!(20000, outgoing) else {
                let e = this.update(cx, |s, _| s.join.error.clone()).ok().flatten();
                report(format!("direct invite failed: {}", e.unwrap_or_default()));
                return;
            };
            let send = if use_code {
                report(format!("direct code {}", code.clone().unwrap_or_else(|| "none".into())));
                code.map(|c| c.split(' ').next().unwrap_or_default().to_string()).unwrap_or(text.clone())
            } else {
                text.clone()
            };
            hand_over("invite.txt", &send); // disk: a test's own
            report(format!("direct invite {} chars", send.len()));
            let Some(answer) = until!(60000, |_, _| std::fs::read_to_string(file("answer.txt")).ok()) else { return }; // disk: a test's own
            let _ = this.update_in(cx, |s, window, cx| {
                s.join.incoming.update(cx, |i, cx| i.set_value(answer.clone(), window, cx));
                s.accept_answer(window, cx);
            });
        } else {
            let Some(invite) = until!(60000, |_, _| std::fs::read_to_string(file("invite.txt")).ok()) else { return }; // disk: a test's own
            let _ = this.update_in(cx, |s, window, cx| {
                s.join.incoming.update(cx, |i, cx| i.set_value(invite.clone(), window, cx));
                s.make_answer(window, cx);
            });
            let Some((text, code)) = until!(30000, outgoing) else {
                let e = this.update(cx, |s, _| s.join.error.clone()).ok().flatten();
                report(format!("direct answer failed: {}", e.unwrap_or_default()));
                return;
            };
            let send = if use_code {
                report(format!("direct code {}", code.clone().unwrap_or_else(|| "none".into())));
                code.map(|c| c.split(' ').next().unwrap_or_default().to_string()).unwrap_or(text.clone())
            } else {
                text.clone()
            };
            hand_over("answer.txt", &send); // disk: a test's own
            report(format!("direct answer {} chars", send.len()));
        }
        let _ = until!(30000, |s: &mut Shell, _| (s.snap.direct == Some("connected")).then_some(()));
        wait(2000).await;
        let _ = this.update(cx, |s, _| {
            let peers: Vec<String> = s.snap.peers.iter().map(|p| p.name.clone()).collect();
            report(format!("direct connected; join form shown {}; peers {}", s.join_shown(), peers.join(",")));
        });
        if rest.iter().any(|r| r == "leave") {
            wait(12000).await;
            let _ = this.update(cx, |s, cx| s.leave(cx));
            report("direct left".into());
        }
        let _ = until!(90000, |s: &mut Shell, _| (s.snap.direct != Some("connected")).then_some(()));
        wait(1500).await;
        let _ = this.update(cx, |s, _| report(format!("direct form after the end: {}", s.direct_form_text())));
    })
    .detach();
}

/// Tests only: STREAMER_APP_TEST_FORM="create|Room title|Name|server" or
/// "code|K7Q2-...|Name|server" fills the join form and submits it, then reports the room it
/// is in.
pub fn test_form(window: &mut Window, cx: &mut Context<Shell>) {
    let Ok(spec) = std::env::var("STREAMER_APP_TEST_FORM") else { return };
    let p: Vec<String> = spec.split('|').map(String::from).collect();
    if p.len() < 3 || !["create", "code", "filled"].contains(&p[0].as_str()) {
        return;
    }
    if p[0] == "filled" {
        test_filled(window, cx, p[1].parse().unwrap_or(720), p[2].clone());
        return;
    }
    cx.spawn_in(window, async move |this: WeakEntity<Shell>, cx: &mut AsyncWindowContext| {
        let executor = cx.background_executor().clone();
        executor.timer(Duration::from_millis(1500)).await;
        let _ = this.update_in(cx, |s, window, cx| {
            s.join.open = true;
            s.join.mode = if p[0] == "create" { Mode::Create } else { Mode::Code };
            s.join.name.update(cx, |i, cx| i.set_value(p[2].clone(), window, cx));
            if let Some(server) = p.get(3).filter(|v| !v.is_empty()) {
                s.join.server.update(cx, |i, cx| i.set_value(server.clone(), window, cx));
            }
            let field = if p[0] == "create" { s.join.title.clone() } else { s.join.code.clone() };
            field.update(cx, |i, cx| i.set_value(p[1].clone(), window, cx));
            s.submit(cx);
        });
        let end = Instant::now() + Duration::from_secs(20);
        while Instant::now() < end {
            if this.update(cx, |s, _| s.snap.connected && !s.join.busy).unwrap_or(false) {
                executor.timer(Duration::from_millis(1500)).await;
                let _ = this.update(cx, |s, _| {
                    let header = s.snap.title.clone().or_else(|| s.current.as_ref().map(Room::label)).unwrap_or_default();
                    let peers: Vec<String> = s.snap.peers.iter().map(|x| x.name.clone()).collect();
                    eprintln!("test: room {} title {} header {} peers {} join {}", s.snap.room, s.snap.title.clone().unwrap_or("null".into()), header, peers.join(","), s.join_shown());
                });
                return;
            }
            // The form refused it, or the join failed: say so now.
            if let Ok(Some(e)) = this.update(cx, |s, _| s.join.error.clone().filter(|_| !s.join.busy)) {
                eprintln!("test: form failed: {e}");
                return;
            }
            executor.timer(Duration::from_millis(300)).await;
        }
        eprintln!("test: form failed: nothing within 20 s");
    })
    .detach();
}

/// Tests only (STREAMER_APP_TEST_FORM="filled|LEN|Name"): the direct form at its tallest, the
/// inviting side after "Make the invite" with a short code, made-up texts of LEN characters
/// (no addresses) in both boxes. Reports how far the page scrolls and the window's height.
fn test_filled(window: &mut Window, cx: &mut Context<Shell>, len: usize, name: String) {
    let text: String = "BACKSEAT1.".chars().chain((0..len.saturating_sub(10)).map(|i| (b'A' + (i * 7 % 26) as u8) as char)).collect();
    cx.spawn_in(window, async move |this: WeakEntity<Shell>, cx: &mut AsyncWindowContext| {
        let executor = cx.background_executor().clone();
        executor.timer(Duration::from_millis(1500)).await;
        let _ = this.update_in(cx, |s, window, cx| {
            s.join.open = true;
            s.join.mode = Mode::Direct;
            s.join.role = Role::Invite;
            s.join.name.update(cx, |i, cx| i.set_value(name.clone(), window, cx));
            s.join.outgoing.update(cx, |o, cx| o.set_value(text.clone(), window, cx));
            s.join.incoming.update(cx, |o, cx| o.set_value(text.clone(), window, cx));
            s.join.step.invite = Some(text.clone());
            s.join.step.invite_code = Some(Code::Valid { code: "K7Q29XMB".into(), until: Instant::now() + Duration::from_secs(300) });
            s.join.error = Some("Could not get the text behind the code (timeout). Ask for the full text.".into());
            cx.notify();
        });
        // Where the page is scrolled to, each time it changes, for 10 s (a test turns the wheel).
        let mut last = String::new();
        for _ in 0..40 {
            executor.timer(Duration::from_millis(250)).await;
            let line = this
                .update_in(cx, |s, window, _| {
                    let max = s.join.scroll.max_offset();
                    let b = s.join.scroll.bounds();
                    format!("join page scroll max {:.0} at {:.0} view {:.0} window {:.0}", f32::from(max.y), -f32::from(s.join.scroll.offset().y), f32::from(b.size.height), f32::from(window.viewport_size().height))
                })
                .unwrap_or_default();
            if line != last {
                eprintln!("test: {line}");
                last = line;
            }
        }
    })
    .detach();
}

#[cfg(test)]
mod tests {
    // Not `super::*`: gpui's prelude brings its own `test` attribute.
    use super::{invite_link, is_code, parse_code, parse_secret, parse_server, parse_title, temp_over};
    use crate::Room;

    #[test]
    fn temp_links_and_codes_parse() {
        let code = "0H4N1NFBKRKKRY8Z3HVT";
        assert!(is_code(code));
        assert_eq!(parse_code("https://streamer-signaling.onrender.com/t/0H4N-1NFB-KRKK-RY8Z-3HVT?title=Fri%20%D0%86%D0%B3%D1%80%D0%B8").as_deref(), Some(code));
        assert_eq!(parse_code("backseat://join/0H4N-1NFB-KRKK-RY8Z-3HVT?title=x").as_deref(), Some(code));
        assert_eq!(parse_code("0h4n-1nfb-krkk-ry8z-3hvt").as_deref(), Some(code));
        assert_eq!(parse_title("backseat://join/0H4N1NFBKRKKRY8Z3HVT?title=Fri%20%D0%86%D0%B3%D1%80%D0%B8").as_deref(), Some("Fri Ігри"));
        assert_eq!(parse_title("backseat://join/0H4N1NFBKRKKRY8Z3HVT"), None);
        // Ordinary codes still parse; 16 symbols are neither.
        assert_eq!(parse_code("https://x/j/8TJB-5QCW-EATF").as_deref(), Some("8TJB5QCWEATF"));
        assert_eq!(parse_server("https://example.org/j/8TJB-5QCW-EATF").as_deref(), Some("wss://example.org/ws"));
        assert_eq!(parse_server("http://127.0.0.1:7800/t/0H4N-1NFB-KRKK-RY8Z-3HVT?title=x").as_deref(), Some("ws://127.0.0.1:7800/ws"));
        assert_eq!(parse_server("backseat://join/8TJB5QCWEATF?server=wss%3A%2F%2Fexample.org%2Fws").as_deref(), Some("wss://example.org/ws"));
        assert_eq!(parse_server("backseat://join/8TJB5QCWEATF?server=javascript%3Ax"), None);
        assert_eq!(parse_server("8TJB-5QCW-EATF"), None);
        assert_eq!(parse_server("backseat://join/8TJB5QCWEATF"), None);
        assert_eq!(parse_code("8TJB-5QCW-EATF-0000"), None);
        let r = Room { server: "wss://example.org/ws".into(), room: code.into(), name: "n".into(), title: Some("Fri Ігри".into()) };
        let link = invite_link(&r, None);
        assert_eq!(link, "https://example.org/t/0H4N-1NFB-KRKK-RY8Z-3HVT?title=Fri%20%D0%86%D0%B3%D1%80%D0%B8");
        assert_eq!(parse_title(&link).as_deref(), Some("Fri Ігри"));
        assert!(!temp_over(code) || protocol::temp::ends(code).unwrap() <= protocol::temp::now());
    }

    /// The secret comes with every link the app makes or opens and never becomes a part of what
    /// goes to the server: the code, the name, the server's address.
    #[test]
    fn links_carry_the_secret_apart() {
        let s = "0123456789ABCDEFGHJKMNPQRS";
        let room = |code: &str, title: Option<&str>| Room { server: "wss://example.org/ws".into(), room: code.into(), name: "n".into(), title: title.map(String::from) };
        let (temp, plain) = ("0H4N1NFBKRKKRY8Z3HVT", "8TJB5QCWEATF");
        for (link, want, code, title, server) in [
            (invite_link(&room(plain, Some("Games")), Some(s)), format!("https://example.org/j/8TJB-5QCW-EATF#k={s}"), plain, None, true),
            (invite_link(&room(temp, None), Some(s)), format!("https://example.org/t/0H4N-1NFB-KRKK-RY8Z-3HVT#k={s}"), temp, None, true),
            (invite_link(&room(temp, Some("a&k=b #k=c")), Some(s)), format!("https://example.org/t/0H4N-1NFB-KRKK-RY8Z-3HVT?title=a%26k%3Db%20%23k%3Dc&#k={s}"), temp, Some("a&k=b #k=c"), true),
            (format!("backseat://join/{plain}?server=wss%3A%2F%2Fexample.org%2Fws&k={s}"), String::new(), plain, None, true),
            (format!("backseat://join/{temp}?title=Fri&server=wss%3A%2F%2Fexample.org%2Fws&k={s}"), String::new(), temp, Some("Fri"), true),
            (format!("Join me in “x#k=y”: https://example.org/j/8TJB-5QCW-EATF#k={} .", s.to_lowercase()), String::new(), plain, None, false),
        ] {
            assert!(want.is_empty() || link == want, "{link}");
            assert_eq!(parse_secret(&link).as_deref(), Some(s), "{link}");
            assert_eq!(parse_code(&link).as_deref(), Some(code), "{link}");
            assert_eq!(parse_title(&link).as_deref(), title, "{link}");
            assert_eq!(parse_server(&link).as_deref(), Some("wss://example.org/ws").filter(|_| server), "{link}");
        }
        for none in ["8TJB-5QCW-EATF", "https://example.org/j/8TJB-5QCW-EATF", "https://example.org/j/8TJB-5QCW-EATF#k=short", "https://example.org/j/8TJB-5QCW-EATF#mark=0123456789ABCDEFGHJKMNPQRS", "k=0123456789ABCDEFGHJKMNPQRS"] {
            assert_eq!(parse_secret(none), None, "{none}");
        }
    }
}

#[cfg(test)]
mod server_tests {
    #[test]
    fn only_our_servers_are_joined_without_asking() {
        let ours = ["wss://a.example/ws", "ws://127.0.0.1:7800/ws"];
        assert!(super::server_known("wss://a.example/ws", false, ours));
        assert!(super::server_known("WSS://a.example/ws/", false, ours));
        assert!(!super::server_known("wss://evil.example/ws", false, ours));
        assert!(!super::server_known("wss://evil.example/ws", false, []));
        assert!(super::server_known("wss://evil.example/ws", true, []));
    }
}
