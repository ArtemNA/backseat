//! Dialogs over the window: going live (pick a screen or a program window, sound, quality;
//! also changing the running stream) and the settings. While one is open the video
//! windows are hidden: they are native windows and would cover it.

use crate::room::PRESETS;
use crate::i18n::{num, t, tf, tu, LANGS};
use crate::ui::Keyed as _;
use crate::{background, color, set_setting, settings, state_value, ui, Shell};
use backseat_core::{self as core, GoLive, Sources};
use gpui_kit::component::button::{Button, ButtonGroup, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::select::{Select, SelectEvent, SelectState};
use gpui_kit::component::switch::Switch;
use gpui_kit::component::{Disableable as _, Icon, IndexPath, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Open {
    GoLive,
    Settings,
    Rename,
    /// Whether to go on here, when it ends voice or watching on another device of ours.
    TakeOver,
    /// The security code with someone, to compare.
    Security,
}

/// Whose security code is shown.
#[derive(Clone)]
pub struct Security {
    key: String,
    name: String,
    code: String,
}

/// What to start here once the person said yes.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Start {
    Voice,
    Watch(u64),
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Audio {
    System,
    App,
    None,
}

impl Audio {
    fn key(self) -> &'static str {
        match self {
            Audio::System => "system",
            Audio::App => "app",
            Audio::None => "none",
        }
    }
}

/// The largest the monitor layout may be in the go-live dialog (its inner width).
const MONITORS_W: f32 = 800.0;
const MONITORS_H: f32 = 240.0;

/// A source in the picker.
#[derive(Clone, Debug)]
struct Src {
    id: u64,
    title: String,
    sub: String,
    minimized: bool,
    pid: Option<u32>,
    height: i32,
    /// A monitor's place on the desktop (x, y, width, height), for the layout.
    rect: Option<(i32, i32, i32, i32)>,
    primary: bool,
    /// A window's program, and whether it counts as a game (`core::games`).
    exe: String,
    game: bool,
    /// A game the others may see (in a library or marked), not a full-screen guess.
    shown: bool,
}

pub struct GoLiveState {
    pub screen: bool,
    pub sources: Option<Sources>,
    /// (screen tab, id) -> picture and program icon.
    pub(crate) thumbs: HashMap<(bool, u64), (Option<Arc<Image>>, Option<Arc<Image>>)>,
    /// Pictures being taken now, for the windows' and the monitors' tab.
    thumbs_busy: [bool; 2],
    pub pick: Option<u64>,
    pub res: &'static str,
    pub fps: &'static str,
    pub kbit: u32,
    pub codec: String,
    pub codecs: Option<Vec<String>>,
    res_picked: bool,
    codec_picked: bool,
    pub audio: Audio,
    audio_picked: bool,
    /// Changing the running stream instead of starting one.
    pub editing: bool,
    /// The running stream has no sound (it stays so while live).
    live_audio_none: bool,
    /// The running stream's source (screen tab, id), while changing it.
    live_pick: Option<(bool, u64)>,
    /// A resolution clicked in this dialog: a new source does not change it.
    res_hand: bool,
    pub error: Option<String>,
    pub busy: bool,
    /// Each opening's number: a quick stream acts only if the dialog was not opened again
    /// meanwhile (by hand, even if closed since; review 2026-12-04).
    pub opened: u64,
    limit: Entity<InputState>,
    /// The quality's buttons are shown, not only what is chosen.
    pub more: bool,
    scroll: ScrollHandle,
}

/// One setting chosen from a list: where it is saved and the value of each row.
struct Pref {
    section: Option<&'static str>,
    key: &'static str,
    values: Vec<&'static str>,
    /// The lines as shown (in the language of when the settings opened).
    labels: Vec<SharedString>,
    picker: Entity<SelectState<Vec<SharedString>>>,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum SetTab {
    General,
    /// The chat's key and history: to another PC and back.
    Profile,
    Stream,
    Watch,
    Voice,
    Updates,
    /// What we play: whether and where it is shown, and which programs are games.
    Games,
    /// Who may send files that come by themselves (0.5, `core::file_rights`).
    Files,
    /// Remote control (the local API): apart from the rest, so its token is not on screen
    /// whenever the settings are open (on a stream, say).
    Remote,
    /// Developer mode, the server, the logs.
    Dev,
}

pub struct SettingsState {
    pub tab: SetTab,
    /// "Send the logs" asked: the warning and whom to, under the developer section.
    pub send_logs: bool,
    server: Entity<InputState>,
    prefs: Vec<Pref>,
    pub status: String,
    pub update: Option<core::update::Release>,
    scroll: ScrollHandle,
    _subs: Vec<Subscription>,
    /// Voice activity threshold slider.
    pub threshold: Entity<gpui_kit::component::slider::SliderState>,
    /// Programs playing sound when the settings opened (to exclude from streams).
    sounding: Vec<String>,
    /// The API token is shown (hidden behind dots until asked).
    pub token_shown: bool,
    /// Profile: export with the chat history.
    pub profile_history: bool,
    /// Profile: a file picked to import, checked, waiting for "Import and restart".
    pub profile_pending: Option<(std::path::PathBuf, core::profile::Info)>,
    /// Profile: what the last export or import said.
    pub profile_status: String,
    /// Profile: a picker or an export runs (one at a time).
    pub profile_busy: bool,
    /// Profile: "Add a phone", once asked for.
    pub phone: Option<crate::phone_ui::Phone>,
}

#[derive(Default)]
pub struct Dialogs {
    pub open: Option<Open>,
    pub golive: Option<GoLiveState>,
    pub settings: Option<SettingsState>,
    /// The room whose name in it is being changed, and the field.
    pub rename: Option<(crate::Room, Entity<InputState>)>,
    pub security: Option<Security>,
    pub take_over: Option<(Start, core::devices::Elsewhere)>,
    /// The upload limit field's subscription when the go-live dialog was made in its own
    /// window (`rebuild_dialog_in`).
    pub limit_sub: Option<Subscription>,
    /// A release found by the settings' "Check", kept when they close.
    pub last_update: Option<core::update::Release>,
}

fn decode_data_url(url: &str) -> Option<Arc<Image>> {
    use base64::Engine as _;
    let (head, data) = url.split_once(',')?;
    let format = if head.contains("image/bmp") { ImageFormat::Bmp } else if head.contains("image/png") { ImageFormat::Png } else { ImageFormat::Jpeg };
    let bytes = base64::engine::general_purpose::STANDARD.decode(data).ok()?;
    Some(Arc::new(Image::from_bytes(format, bytes)))
}

fn mbit(kbit: u32) -> String {
    num(kbit as f64 / 1000.0)
}

pub fn upload_limit() -> f64 {
    let v = state_value("uploadLimit");
    v.as_ref().and_then(|v| v.as_f64().or_else(|| v.as_str().and_then(|s| s.parse().ok()))).unwrap_or(0.0).max(0.0)
}

fn set_upload_limit(v: f64) {
    core::state_update(|state| {
        if v > 0.0 {
            state.insert("uploadLimit".into(), serde_json::json!(v));
        } else {
            state.remove("uploadLimit");
        }
    });
}

fn pref(section: &str, key: &str) -> String {
    settings().get(section).and_then(|s| s.get(key)).and_then(|v| v.as_str()).unwrap_or_default().to_string()
}

fn set_pref(section: Option<&str>, key: &str, value: &str) {
    // The language is the state file's own "lang".
    if section.is_none() && key == "lang" {
        crate::i18n::set_language(value);
        return;
    }
    match section {
        None => set_setting(key, serde_json::Value::String(value.into())),
        Some(sec) => {
            let mut s = settings().get(sec).cloned().unwrap_or_else(|| serde_json::json!({}));
            if !s.is_object() {
                s = serde_json::json!({});
            }
            s[key] = serde_json::Value::String(value.into());
            set_setting(sec, s);
        }
    }
}

/// Microphones or speakers for a settings list: the system's default first (value ""),
/// then each device by id.
fn devices(input: bool) -> Vec<(&'static str, String)> {
    let mut out = vec![("", t("voice.default").to_string())];
    // The ids live as long as the app: the lists are made when the settings open.
    out.extend(core::audio_devices(input).into_iter().map(|d| (Box::leak(d.id.into_boxed_str()) as &'static str, d.name)));
    out
}

fn legend(text: SharedString) -> Div {
    div().text_xs().font_weight(FontWeight::BOLD).text_color(rgb(color::muted())).child(text)
}

/// Programs whose sound never goes into a stream of the whole system's sound (executable
/// names). Discord until the user takes it out: its voices are a call, not the stream.
pub fn audio_exclude() -> Vec<String> {
    match settings().get("audioExclude").and_then(|v| v.as_array()) {
        Some(a) => a.iter().filter_map(|v| v.as_str().map(String::from)).collect(),
        None => vec!["Discord.exe".into()],
    }
}

fn set_audio_exclude(list: &[String]) {
    set_setting("audioExclude", serde_json::Value::Array(list.iter().map(|s| serde_json::Value::String(s.clone())).collect()));
}

/// A source clicked in the go-live dialog. While changing a stream, another source lets the
/// resolution follow it (unless the settings fix one), as at the start.
fn pick_source(g: &mut GoLiveState, id: u64) {
    g.pick = Some(id);
    follow_new_source(g);
}

/// While changing a stream: a source other than the running one (clicked, or picked by the
/// dialog after a tab switch) lets the resolution follow it, unless the settings fix one.
fn follow_new_source(g: &mut GoLiveState) {
    let other = g.pick.is_some_and(|p| Some((g.screen, p)) != g.live_pick);
    if g.editing && other && !g.res_hand && pref("stream", "res").is_empty() {
        g.res_picked = false;
    }
}

/// Developer mode: the logs and the remote control show in the settings.
pub fn dev_mode() -> bool {
    settings().get("dev").and_then(|v| v.as_bool()).unwrap_or(false)
}

/// A setting that is on or off: the switch with its name, and in small under it what that
/// means. `f` gets what it is switched to.
pub(crate) fn toggle(id: &'static str, label: SharedString, sub: Option<SharedString>, on: bool, cx: &mut Context<Shell>, f: impl Fn(&mut Shell, bool, &mut Context<Shell>) + 'static) -> Div {
    let switch = Switch::new(id).label(label).checked(on).cursor_pointer().on_click(cx.listener(move |s, on: &bool, _, cx| {
        f(s, *on, cx);
        cx.notify();
    }));
    div().flex().flex_col().gap_1().child(switch).children(sub.map(|s| small(s).pl(px(44.))))
}

pub(crate) fn small(t: impl Into<SharedString>) -> Div {
    div().text_xs().text_color(rgb(color::muted())).child(t.into())
}

fn banner(t: impl Into<SharedString>, warn: bool) -> Div {
    div().p_3().rounded_md().bg(rgb(if warn { 0x3a3220 } else { 0x3b2326 })).text_color(rgb(if warn { 0xf0d48a } else { 0xffb4b4 })).child(t.into())
}

impl Shell {
    pub fn dialog_open(&self) -> bool {
        self.dialogs.open.is_some()
    }

    /// "Hear yourself" on or off; a failure shows under the button.
    pub fn set_mic_test(&mut self, on: bool, cx: &mut Context<Self>) {
        let rx = core::set_mic_test(&self.core, on);
        let task = background::run(cx, "the microphone test", move || rx.recv().unwrap_or(Ok(())));
        cx.spawn(async move |this: WeakEntity<Shell>, cx: &mut AsyncApp| {
            let r = task.await;
            let _ = this.update(cx, |s, cx| {
                if let Some(st) = s.dialogs.settings.as_mut() {
                    st.status = r.err().map(|e| tf("voice.test_failed", &[("e", &e)]).to_string()).unwrap_or_default();
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn close_dialog(&mut self, cx: &mut Context<Self>) {
        self.dialogs.open = None;
        // The settings' lists go with them: one left open (closed by Alt+F4 or from outside)
        // kept a "list open" mark, and the videos hid under nothing. A release found by
        // "Check" stays for the next opening.
        if let Some(st) = self.dialogs.settings.take() {
            self.dialogs.last_update = st.update;
        }
        // The microphone test lives only while the settings are open.
        core::set_mic_test(&self.core, false);
        cx.notify();
    }

    /// The dialog made again in `window` (its own window, just opened): its fields and lists
    /// belong to the window they are drawn in (focus, the caret, losing focus).
    pub(crate) fn rebuild_dialog_in(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.dialogs.open {
            Some(Open::Settings) => {
                if let Some(tab) = self.dialogs.settings.as_ref().map(|s| s.tab) {
                    self.open_settings(tab, window, cx);
                }
            }
            Some(Open::GoLive) => {
                let Some(old) = self.dialogs.golive.as_ref().map(|g| g.limit.clone()) else { return };
                let value = old.read(cx).value().to_string();
                let limit = cx.new(|cx| InputState::new(window, cx).placeholder(t("unit.mbit")).default_value(value));
                let sub = cx.subscribe_in(&limit, window, |_, s, e: &InputEvent, _, cx| {
                    if let InputEvent::Change = e {
                        set_upload_limit(s.read(cx).value().trim().replace(',', ".").parse().unwrap_or(0.0));
                        cx.notify();
                    }
                });
                // The last one only (each opening makes one).
                self.dialogs.limit_sub = Some(sub);
                if let Some(g) = self.dialogs.golive.as_mut() {
                    g.limit = limit;
                }
            }
            _ => {}
        }
        cx.notify();
    }

    /// The go-live dialog; `editing`: change the running stream instead of starting one.
    pub fn open_golive(&mut self, editing: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.open_golive_as(editing, false, window, cx);
    }

    /// `quick`: for a quick stream of the game (`quick_live`): the game is picked first and no
    /// pictures are taken for a dialog that stays hidden. "Go live" itself opens as before, on
    /// the last pick (user's decision 2026-12-04: only the game bar's button and the Stream
    /// Deck key put the game first).
    fn open_golive_as(&mut self, editing: bool, quick: bool, window: &mut Window, cx: &mut Context<Self>) {
        let first = self.dialogs.golive.is_none();
        let mut g = self.dialogs.golive.take().unwrap_or_else(|| GoLiveState {
            screen: true,
            sources: None,
            thumbs: HashMap::new(),
            thumbs_busy: [false; 2],
            pick: None,
            res: "1080",
            fps: "60",
            kbit: 20000,
            codec: "h265".into(),
            codecs: None,
            res_picked: false,
            codec_picked: false,
            audio: Audio::System,
            audio_picked: false,
            editing: false,
            live_audio_none: false,
            live_pick: None,
            res_hand: false,
            error: None,
            busy: false,
            opened: 0,
            limit: cx.new(|cx| InputState::new(window, cx).placeholder(t("unit.mbit"))),
            more: false,
            scroll: ScrollHandle::new(),
        });
        if first {
            // The upload limit is saved as it is typed.
            let sub = cx.subscribe_in(&g.limit.clone(), window, |_, s, e: &InputEvent, _, cx| {
                if let InputEvent::Change = e {
                    set_upload_limit(s.read(cx).value().trim().replace(',', ".").parse().unwrap_or(0.0));
                    cx.notify();
                }
            });
            self.subs.push(sub);
        }
        g.editing = editing;
        g.res_hand = false;
        // Changing: start from what runs now. It may have been started or changed through the
        // API, and the dialog's last state would undo that (or offer another codec).
        if let Some(l) = core::live_now(&self.core).filter(|_| editing) {
            g.screen = l.kind != "window";
            g.pick = Some(l.id);
            g.live_pick = Some((g.screen, l.id));
            if let Some((r, f)) = l.mode.split_once('p') {
                if let Some(r) = ["720", "1080", "1440"].into_iter().find(|x| *x == r) {
                    g.res = r;
                }
                if let Some(f) = ["30", "60"].into_iter().find(|x| *x == f) {
                    g.fps = f;
                }
            }
            g.kbit = l.kbit;
            if let Some(c) = l.codec.clone() {
                g.codec = c;
            }
            g.audio = match l.audio.as_str() {
                "none" => Audio::None,
                "app" => Audio::App,
                _ => Audio::System,
            };
            g.live_audio_none = l.audio == "none";
            // The running resolution stays as it is; picking another source lets it follow that
            // source (unless the settings fix it), as at the start. The codec and sound are fixed
            // while live.
            g.res_picked = true;
            (g.codec_picked, g.audio_picked) = (true, true);
        }
        g.error = None;
        g.busy = false;
        g.opened += 1;
        // Changing a running stream is mostly about its quality.
        g.more = editing;
        g.thumbs.clear();
        // STREAMER_DEBUG_IGNORE_PREFS: the spoiled variant for the go-live gate.
        if !editing && std::env::var_os("STREAMER_DEBUG_IGNORE_PREFS").is_none() {
            // The settings' defaults, each time; what this computer cannot do falls back.
            let (res, fps, kbit, codec) = (pref("stream", "res"), pref("stream", "fps"), pref("stream", "kbit"), pref("stream", "codec"));
            g.res_picked = !res.is_empty();
            if let Some(r) = ["720", "1080", "1440"].into_iter().find(|x| *x == res) {
                g.res = r;
            }
            if let Some(f) = ["30", "60"].into_iter().find(|x| *x == fps) {
                g.fps = f;
            }
            if let Ok(k) = kbit.parse::<u32>() {
                if PRESETS.contains(&k) {
                    g.kbit = k;
                }
            }
            g.codec_picked = !codec.is_empty();
            if !codec.is_empty() {
                g.codec = codec;
            }
            g.audio_picked = false;
        }
        let limit = upload_limit();
        g.limit.update(cx, |i, cx| i.set_value(if limit > 0.0 { format!("{limit}") } else { String::new() }, window, cx));
        g.sources = Some(core::sources_now());
        // A quick stream: the game being played is picked first, as in Discord.
        if quick && !editing {
            if let Some(w) = g.sources.as_ref().and_then(|x| core::games::main_game(&x.windows)) {
                g.screen = false;
                g.pick = Some(w.hwnd);
            }
        }
        if std::env::var_os("STREAMER_APP_TEST_PEEK_GOLIVE").is_some() {
            eprintln!("test: go-live opens on {} {:?}", if g.screen { "monitor" } else { "window" }, g.pick);
        }
        self.dialogs.golive = Some(g);
        self.dialogs.open = Some(Open::GoLive);
        self.golive_fixups();
        // After the fix-ups: what the dialog shows.
        if let Some(g) = self.dialogs.golive.as_ref().filter(|_| editing && std::env::var_os("STREAMER_APP_TEST_PEEK_CHANGE").is_some()) {
            eprintln!("test: change dialog shows {} {:?} {}p{} {} {} {}", if g.screen { "monitor" } else { "window" }, g.pick, g.res, g.fps, g.kbit, g.codec, g.audio.key());
        }
        if self.dialogs.golive.as_ref().is_some_and(|g| g.codecs.is_none()) {
            let task = background::start(cx, "the video formats", core::codecs);
            cx.spawn(async move |this: WeakEntity<Shell>, cx: &mut AsyncApp| {
                let codecs = task.await;
                let _ = this.update(cx, |s, cx| {
                    if let Some(g) = s.dialogs.golive.as_mut() {
                        // Not found out (it panicked): asked again at the next opening.
                        g.codecs = codecs.ok();
                    }
                    s.golive_fixups();
                    cx.notify();
                });
            })
            .detach();
        }
        // Drawn here (no window of its own this time) after its field was made for that window:
        // made again for this one, with its subscription.
        if self.dialog_inline() && self.dialogs.limit_sub.is_some() {
            self.rebuild_dialog_in(window, cx);
            // Kept with the others: the field is this window's now (not made again next time).
            if let Some(sub) = self.dialogs.limit_sub.take() {
                self.subs.push(sub);
            }
        }
        if !quick {
            self.refresh_thumbs(cx);
            // The other tab's too, at the same time: ready before its tab is clicked.
            if let Some(screen) = self.dialogs.golive.as_ref().map(|g| g.screen) {
                self.thumbs_for(!screen, cx);
            }
        }
        cx.notify();
    }

    fn golive_list(&self) -> Vec<Src> {
        let Some(g) = &self.dialogs.golive else { return vec![] };
        let Some(s) = &g.sources else { return vec![] };
        if g.screen {
            let mut v: Vec<Src> = s.monitors.iter().map(|m| Src { id: m.handle, title: format!("{}{}", m.name.trim_start_matches(r"\\.\"), if m.primary { format!(" · {}", t("golive.primary")) } else { String::new() }), sub: format!("{}×{}", m.width, m.height), minimized: false, pid: None, height: m.height as i32, rect: Some((m.x, m.y, m.width, m.height)), primary: m.primary, exe: String::new(), game: false, shown: false }).collect();
            // As Windows lays them out: left to right, then top to bottom.
            v.sort_by_key(|x| x.rect.map(|r| (r.0, r.1)));
            v
        } else {
            // Games first, as `core::sources` put them, each marked.
            s.windows
                .iter()
                .map(|w| Src { id: w.hwnd, title: w.title.clone(), sub: if w.game { format!("{} · {}", t("golive.game"), w.exe) } else { w.exe.clone() }, minimized: w.minimized, pid: Some(w.pid), height: w.height as i32, rect: None, primary: false, exe: w.exe.clone(), game: w.game, shown: w.shown })
                .collect()
        }
    }

    /// What follows the picks unless chosen by hand: the source, the resolution by the
    /// source's height, the sound by the kind of source, the codec by what this computer has.
    fn golive_fixups(&mut self) {
        let list = self.golive_list();
        let Some(g) = self.dialogs.golive.as_mut() else { return };
        if !list.iter().any(|x| Some(x.id) == g.pick) {
            // Windows: the game being played, if any (games come first, on screen first).
            g.pick = if g.screen { list.iter().find(|x| x.primary).or(list.first()).map(|x| x.id) } else { list.iter().find(|x| x.game && !x.minimized).or(list.iter().find(|x| x.game)).map(|x| x.id) };
            follow_new_source(g);
        }
        if let Some(p) = list.iter().find(|x| Some(x.id) == g.pick) {
            if !g.res_picked && p.height > 0 {
                g.res = if p.height >= 1440 { "1440" } else if p.height >= 1080 { "1080" } else { "720" };
            }
        }
        if !g.audio_picked && !g.editing {
            let p = pref("stream", "audio");
            g.audio = if p == "none" { Audio::None } else if p == "system" { Audio::System } else if g.screen { Audio::System } else { Audio::App };
        }
        if g.screen && g.audio == Audio::App {
            g.audio = Audio::System;
        }
        let codecs = self.golive_codecs();
        let Some(g) = self.dialogs.golive.as_mut() else { return };
        // Until this machine's encoders are known (they are found in the background), nothing
        // is replaced: an AV1 from the settings was swapped for H.265 that way and stayed so.
        if g.codecs.is_none() {
            return;
        }
        if !g.codec_picked && !codecs.is_empty() && g.codec != codecs[0] {
            if codecs[0] == "av1" && g.kbit == 20000 {
                g.kbit = 15000;
            }
            g.codec = codecs[0].clone();
        }
        if !codecs.contains(&g.codec) && !codecs.is_empty() {
            g.codec = codecs[0].clone();
        }
    }

    /// Only codecs this machine encodes in hardware, AV1 first; while live only the running one.
    fn golive_codecs(&self) -> Vec<String> {
        let Some(g) = &self.dialogs.golive else { return vec![] };
        // Not known yet: all three for now.
        let have = g.codecs.clone().unwrap_or_else(|| vec!["av1".into(), "h265".into(), "h264".into()]);
        ["av1", "h265", "h264"].iter().filter(|c| have.iter().any(|h| h == *c) && (!g.editing || **c == g.codec)).map(|c| c.to_string()).collect()
    }

    /// The monitor or the window tab, as its click does: its pictures are asked for at once,
    /// not at the next 2 s refresh (the window tab stayed empty for up to 2 s).
    /// STREAMER_DEBUG_TAB_NO_THUMBS: they wait for that refresh (the spoiled variant).
    pub fn golive_tab(&mut self, screen: bool, cx: &mut Context<Self>) {
        let Some(g) = self.dialogs.golive.as_mut() else { return };
        let changed = g.screen != screen;
        g.screen = screen;
        if changed && std::env::var_os("STREAMER_DEBUG_TAB_NO_THUMBS").is_none() {
            self.refresh_thumbs(cx);
        }
        cx.notify();
    }

    /// Pictures for the visible tab, every 2 s while the dialog is open.
    pub fn refresh_thumbs(&mut self, cx: &mut Context<Self>) {
        let Some(screen) = self.dialogs.golive.as_ref().map(|g| g.screen) else { return };
        self.thumbs_for(screen, cx);
    }

    /// Pictures for one tab (`screen`: the monitors), taken off the UI thread.
    fn thumbs_for(&mut self, screen: bool, cx: &mut Context<Self>) {
        let Some(g) = &self.dialogs.golive else { return };
        if self.dialogs.open != Some(Open::GoLive) {
            return;
        }
        let Some(s) = &g.sources else { return };
        // One round per tab at a time: with a window that answers slowly they piled up.
        if g.thumbs_busy[screen as usize] {
            return;
        }
        let ids: Vec<u64> = if screen { s.monitors.iter().map(|m| m.handle).collect() } else { s.windows.iter().map(|w| w.hwnd).collect() };
        if let Some(g) = self.dialogs.golive.as_mut() {
            g.thumbs_busy[screen as usize] = true;
        }
        let task = background::start(cx, "pictures of the windows", move || {
            core::thumbnails(if screen { "monitor" } else { "window" }, ids).into_iter().map(|t| (t.id, t.image.as_deref().and_then(decode_data_url), t.icon.as_deref().and_then(decode_data_url))).collect::<Vec<_>>()
        });
        cx.spawn(async move |this: WeakEntity<Shell>, cx: &mut AsyncApp| {
            let shots = task.await.unwrap_or_default();
            let _ = this.update(cx, |s, cx| {
                if let Some(g) = s.dialogs.golive.as_mut() {
                    g.thumbs_busy[screen as usize] = false;
                    for (id, image, icon) in shots {
                        if image.is_some() || icon.is_some() {
                            g.thumbs.insert((screen, id), (image, icon));
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// The game bar's button: streams the game being played at once, as "Go live" with it
    /// picked would (the settings' or the dialog's last quality). The dialog shows only if
    /// that fails, with the reason.
    pub fn quick_live(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // Once: not while live, a start is going, or a dialog is open (a second click started
        // a second stream and showed its "already live" over the running one, review 2026-12-04).
        if self.snap.live.is_some() || self.dialog_open() || self.dialogs.golive.as_ref().is_some_and(|g| g.busy) {
            return;
        }
        self.open_golive_as(false, true, window, cx);
        let picked = self.dialogs.golive.as_ref().is_some_and(|g| !g.screen && g.pick.is_some());
        if !picked {
            // No game any more: the dialog asks (with its pictures).
            self.refresh_thumbs(cx);
            return;
        }
        self.dialogs.open = None;
        let mine = self.dialogs.golive.as_mut().map(|g| {
            g.busy = true;
            g.opened
        });
        let known = self.dialogs.golive.as_ref().is_some_and(|g| g.codecs.is_some());
        let codecs = (!known).then(|| background::start(cx, "the video formats", core::codecs));
        cx.spawn(async move |this: WeakEntity<Shell>, cx: &mut AsyncApp| {
            let codecs = match codecs {
                Some(t) => t.await.ok(),
                None => None,
            };
            let _ = this.update(cx, |s, cx| {
                // The dialog opened meanwhile (by hand, closed since or not): it is the user's
                // now, nothing starts and its own start is left alone.
                let Some(g) = s.dialogs.golive.as_mut().filter(|g| Some(g.opened) == mine) else { return };
                g.busy = false;
                if let Some(c) = codecs {
                    g.codecs = Some(c);
                }
                if s.dialog_open() || s.snap.live.is_some() {
                    return;
                }
                s.golive_fixups();
                if std::env::var_os("STREAMER_APP_TEST_PEEK_GOLIVE").is_some() {
                    eprintln!("test: quick stream of {:?}", s.dialogs.golive.as_ref().and_then(|g| g.pick));
                }
                s.golive_send(cx);
            });
        })
        .detach();
    }

    /// "Start streaming" (or "Apply" while live). Pressed before this machine's encoders are
    /// known (just after the app's start, on a slow machine), it waits for them, as a quick
    /// stream does: started without, "auto" went out in H.265 where the machine makes AV1.
    /// STREAMER_DEBUG_START_BEFORE_CODECS: it does not wait (the spoiled variant).
    pub fn golive_start(&mut self, cx: &mut Context<Self>) {
        let Some(g) = self.dialogs.golive.as_mut() else { return };
        if g.editing || g.codecs.is_some() || std::env::var_os("STREAMER_DEBUG_START_BEFORE_CODECS").is_some() {
            self.golive_send(cx);
            return;
        }
        if g.busy {
            return;
        }
        g.busy = true;
        g.error = None;
        let mine = g.opened;
        let task = background::start(cx, "the video formats", core::codecs);
        cx.spawn(async move |this: WeakEntity<Shell>, cx: &mut AsyncApp| {
            let codecs = task.await;
            let _ = this.update(cx, |s, cx| {
                // Opened again meanwhile: that one is not busy with this start.
                let Some(g) = s.dialogs.golive.as_mut().filter(|g| g.opened == mine) else { return };
                g.busy = false;
                if let Ok(c) = codecs {
                    g.codecs = Some(c);
                }
                // Closed meanwhile, or a stream started another way: nothing starts.
                if s.dialogs.open == Some(Open::GoLive) && s.snap.live.is_none() {
                    s.golive_fixups();
                    s.golive_send(cx);
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// Starts the stream (or changes it) as the dialog says now.
    fn golive_send(&mut self, cx: &mut Context<Self>) {
        let list = self.golive_list();
        let Some(g) = self.dialogs.golive.as_mut() else { return };
        let Some(pick) = list.iter().find(|x| Some(x.id) == g.pick) else {
            g.error = Some(t("golive.pick_window").to_string());
            cx.notify();
            return;
        };
        let req = GoLive { kind: if g.screen { "monitor".into() } else { "window".into() }, id: pick.id, audio: g.audio.key().into(), audio_pid: pick.pid, audio_exclude: audio_exclude(), mode: format!("{}p{}", g.res, g.fps), kbit: g.kbit, codec: Some(g.codec.clone()) };
        let editing = g.editing;
        let audio_none = g.audio == Audio::None;
        g.busy = true;
        g.error = None;
        let core = self.core.clone();
        // STREAMER_DEBUG_NO_CHANGE: Apply sends nothing (the spoiled variant for the gate).
        let no_change = std::env::var_os("STREAMER_DEBUG_NO_CHANGE").is_some();
        let task = background::run(cx, "the stream", move || {
            if editing && no_change {
                Ok(())
            } else if editing {
                core::update_live(&core, req)
            } else {
                core::go_live(&core, req)
            }
        });
        cx.spawn(async move |this: WeakEntity<Shell>, cx: &mut AsyncApp| {
            let result = task.await;
            let _ = this.update(cx, |s, cx| {
                if let Some(g) = s.dialogs.golive.as_mut() {
                    g.busy = false;
                    match result {
                        Ok(()) => {
                            if !editing {
                                g.live_audio_none = audio_none;
                            }
                            // Only the go-live dialog: another opened meanwhile (the settings,
                            // over a quick stream's hidden dialog) stays.
                            if s.dialogs.open == Some(Open::GoLive) {
                                s.dialogs.open = None;
                            }
                        }
                        Err(e) => {
                            g.error = match e.as_str() {
                                core::QUEUE_BUSY => Some(t("notice.last_action_busy").to_string()),
                                // The dialog says so itself, for as long as it is so.
                                core::NOBODY_TO_STREAM => None,
                                core::NO_ENCODER => Some(t("golive.no_encoder").to_string()),
                                _ => Some(e),
                            };
                            // A quick stream (`quick_live`) starts with the dialog hidden: it
                            // shows the reason, unless another dialog was opened meanwhile.
                            if s.dialogs.open.is_none() {
                                s.dialogs.open = Some(Open::GoLive);
                            }
                        }
                    }
                }
                s.tick(cx);
            });
        })
        .detach();
        cx.notify();
    }

    fn render_golive(&mut self, cx: &mut Context<Self>) -> AnyElement {
        self.golive_fixups();
        let list = self.golive_list();
        let codecs = self.golive_codecs();
        let peers = self.snap.peers.len();
        let room = self.snap.title.clone().or_else(|| self.current.as_ref().map(crate::Room::label)).unwrap_or_else(|| self.snap.room.clone());
        let Some(g) = self.dialogs.golive.as_ref() else { return div().into_any_element() };
        let n = peers.saturating_sub(1).max(1);
        let need = g.kbit as f64 * n as f64 / 1000.0;
        let limit = upload_limit();
        let over = limit > 0.0 && need > limit;
        let screen = g.screen;
        let thumbs = &g.thumbs;
        let source = |x: &Src, cx: &mut Context<Self>| {
            let id = x.id;
            let on = g.pick == Some(id);
            let (image, icon) = thumbs.get(&(screen, id)).cloned().unwrap_or((None, None));
            div()
                .id(SharedString::from(format!("src-{id}")))
                .keyed_around()
                .w(px(196.))
                .p_2()
                .flex()
                .flex_col()
                .gap_1p5()
                .rounded_lg()
                .cursor_pointer()
                .bg(rgb(color::side()))
                .border_2()
                .border_color(rgb(if on { color::accent() } else { color::line() }))
                .hover(|s| s.border_color(rgb(color::accent())))
                .child(
                    div().w_full().h(px(101.)).rounded_md().bg(rgb(0x000000)).overflow_hidden().flex().items_center().justify_center().map(|d| match image {
                        Some(i) => d.child(img(i).w_full().h_full().object_fit(ObjectFit::Contain)),
                        None => d.child(small(if x.minimized { t("golive.minimized") } else { SharedString::default() })),
                    }),
                )
                .child(div().flex().items_center().gap_1p5().overflow_hidden().whitespace_nowrap().text_color(rgb(color::bright())).when_some(icon, |d, i| d.child(img(i).size_4().flex_none())).child(div().overflow_hidden().child(x.title.clone())))
                .child(small(x.sub.clone()))
                .on_click(cx.listener(move |s, _, _, cx| {
                    if let Some(g) = s.dialogs.golive.as_mut() {
                        pick_source(g, id);
                    }
                    cx.notify();
                }))
        };
        let sources: Vec<AnyElement> = list.iter().map(|x| source(x, cx).into_any_element()).collect();
        // The picked window's program: a game or not, as the user says (kept by its name).
        let game_mark: Option<AnyElement> = (!screen).then(|| list.iter().find(|x| Some(x.id) == g.pick).filter(|x| !x.exe.is_empty())).flatten().map(|x| {
            let exe = x.exe.clone();
            // Ticked: a game the others may see (in a library or marked). A guess from a window
            // over its whole monitor is not ticked (it showed ticked and was never shown to
            // the others, 2026-12-04): a note says a tick makes it one.
            // One hidden in the settings is a game all the same.
            let hidden = x.game && core::games::Marks::from_settings(&settings()).hidden.contains(&exe.to_lowercase());
            let guess = x.game && !x.shown && !hidden;
            div()
                .flex()
                .flex_col()
                .gap_0p5()
                .child(
                    Checkbox::new("golive-game")
                        .cursor_pointer()
                        .label(tf("golive.is_game", &[("exe", &exe)]))
                        .checked(x.shown || hidden)
                        .on_click(cx.listener(move |s, v: &bool, _, cx| {
                            set_setting("games", core::games::Marks::from_settings(&settings()).with(&exe, Some(*v)));
                            if let Some(g) = s.dialogs.golive.as_mut() {
                                g.sources = Some(core::sources_now());
                            }
                            cx.notify();
                        })),
                )
                .when(guess, |d| d.child(div().pl_6().text_xs().text_color(rgb(color::muted())).child(t("golive.guess_hint"))))
                .into_any_element()
        });
        // The monitors as Windows lays them out, to scale (side by side, one above another);
        // a click on one picks it.
        let layout: Option<AnyElement> = (screen && !list.is_empty() && list.iter().all(|x| x.rect.is_some())).then(|| {
            let rects: Vec<(i32, i32, i32, i32)> = list.iter().filter_map(|x| x.rect).collect();
            let x0 = rects.iter().map(|r| r.0).min().unwrap_or(0);
            let y0 = rects.iter().map(|r| r.1).min().unwrap_or(0);
            let x1 = rects.iter().map(|r| r.0 + r.2).max().unwrap_or(1);
            let y1 = rects.iter().map(|r| r.1 + r.3).max().unwrap_or(1);
            let (bw, bh) = ((x1 - x0).max(1) as f32, (y1 - y0).max(1) as f32);
            let scale = (MONITORS_W / bw).min(MONITORS_H / bh);
            let gap = 3.0;
            let tiles: Vec<AnyElement> = list
                .iter()
                .map(|x| {
                    let (rx, ry, rw, rh) = x.rect.unwrap_or_default();
                    let id = x.id;
                    let on = g.pick == Some(id);
                    let (image, _) = thumbs.get(&(screen, id)).cloned().unwrap_or((None, None));
                    div()
                        .id(SharedString::from(format!("mon-{id}")))
                        .keyed_around()
                        .absolute()
                        .left(px((rx - x0) as f32 * scale + gap))
                        .top(px((ry - y0) as f32 * scale + gap))
                        .w(px((rw as f32 * scale - 2.0 * gap).max(8.0)))
                        .h(px((rh as f32 * scale - 2.0 * gap).max(8.0)))
                        .rounded_md()
                        .overflow_hidden()
                        .cursor_pointer()
                        .bg(rgb(0x000000))
                        .border_2()
                        .border_color(rgb(if on { color::accent() } else { color::rail() }))
                        .hover(|s| s.border_color(rgb(color::accent())))
                        .when_some(image, |d, i| d.child(img(i).absolute().inset_0().size_full().object_fit(ObjectFit::Cover)))
                        .child(
                            div()
                                .absolute()
                                .left_0()
                                .right_0()
                                .bottom_0()
                                .px_2()
                                .py_1()
                                .bg(rgba(0x000000b0))
                                .flex()
                                .flex_col()
                                .child(div().text_color(rgb(color::bright())).whitespace_nowrap().overflow_hidden().child(x.title.clone()))
                                .child(small(x.sub.clone())),
                        )
                        .on_click(cx.listener(move |s, _, _, cx| {
                            if let Some(g) = s.dialogs.golive.as_mut() {
                                pick_source(g, id);
                            }
                            cx.notify();
                        }))
                        .into_any_element()
                })
                .collect();
            div().id("monitors").relative().mx_auto().w(px(bw * scale)).h(px(bh * scale)).children(tiles).into_any_element()
        });
        let audio_row = {
            let opts: Vec<(Audio, SharedString)> = [(Audio::System, t("golive.audio_system")), (Audio::App, t("golive.audio_app")), (Audio::None, t("golive.audio_none"))].into_iter().filter(|(a, _)| *a != Audio::App || !screen).collect();
            ui::choices("audio").children(opts.into_iter().map(|(a, label)| {
                // While live, sound stays on or off as it started; which sound may change.
                let locked = g.editing && (g.live_audio_none != (a == Audio::None));
                ui::choice(SharedString::from(format!("audio-{}", a.key())), label, g.audio == a).disabled(locked).on_click(cx.listener(move |s, _, _, cx| {
                    if let Some(g) = s.dialogs.golive.as_mut() {
                        g.audio = a;
                        g.audio_picked = true;
                    }
                    cx.notify();
                }))
            }))
        };
        let res_row = ui::choices("res").children(["720", "1080", "1440"].into_iter().map(|r| {
            ui::choice(SharedString::from(format!("res-{r}")), format!("{r}p"), g.res == r).on_click(cx.listener(move |s, _, _, cx| {
                if let Some(g) = s.dialogs.golive.as_mut() {
                    g.res = r;
                    g.res_picked = true;
                    g.res_hand = true;
                }
                cx.notify();
            }))
        }));
        let fps_row = ui::choices("fps").children(["30", "60"].into_iter().map(|f| {
            ui::choice(SharedString::from(format!("fps-{f}")), f, g.fps == f).on_click(cx.listener(move |s, _, _, cx| {
                if let Some(g) = s.dialogs.golive.as_mut() {
                    g.fps = f;
                }
                cx.notify();
            }))
        }));
        let kbit_row = ui::choices("kbit").children(PRESETS.into_iter().map(|k| {
            ui::choice(SharedString::from(format!("kbit-{k}")), mbit(k), g.kbit == k).on_click(cx.listener(move |s, _, _, cx| {
                if let Some(g) = s.dialogs.golive.as_mut() {
                    g.kbit = k;
                }
                cx.notify();
            }))
        }));
        let codec_row = ui::choices("codec").children(codecs.iter().cloned().map(|c| {
            let label = match c.as_str() {
                "av1" => "AV1",
                "h265" => "H.265",
                _ => "H.264",
            };
            ui::choice(SharedString::from(format!("codec-{c}")), label, g.codec == c).on_click(cx.listener(move |s, _, _, cx| {
                if let Some(g) = s.dialogs.golive.as_mut() {
                    // AV1 gives about the same picture with fewer bits: 15 where the others use 20.
                    if c == "av1" && g.codec != "av1" && g.kbit == 20000 {
                        g.kbit = 15000;
                    }
                    if c != "av1" && g.codec == "av1" && g.kbit == 15000 {
                        g.kbit = 20000;
                    }
                    g.codec = c.clone();
                    g.codec_picked = true;
                }
                cx.notify();
            }))
        }));
        let note = t(match g.codec.as_str() {
            "h264" => "golive.codec_h264",
            "av1" => "golive.codec_av1",
            _ => "golive.codec_h265",
        });
        let control = |label: SharedString, row: ButtonGroup| div().flex().flex_col().gap_1().child(small(label)).child(row);
        let up = if limit > 0.0 { tf("golive.upload_limit", &[("mbit", &num(need)), ("n", &n), ("limit", &num(limit))]) } else { tf("golive.upload", &[("mbit", &num(need)), ("n", &n)]) };
        // What is chosen, in one line; its buttons when asked for.
        let codec_name = match g.codec.as_str() {
            "av1" => "AV1",
            "h265" => "H.265",
            _ => "H.264",
        };
        let chosen = tf("golive.chosen", &[("res", &g.res), ("fps", &g.fps), ("codec", &codec_name), ("mbit", &mbit(g.kbit))]);
        let more = g.more;
        let summary = div()
            .id("golive-quality")
            .keyed()
            .pl_4()
            .pr_3()
            .py(px(10.))
            .flex()
            .items_center()
            .gap(px(14.))
            .rounded_lg()
            .bg(rgb(color::soft()))
            .cursor_pointer()
            .hover(|s| s.bg(rgb(color::hover())))
            .child(div().flex_none().text_color(rgb(color::muted())).child(Icon::default().path("icons/sliders-horizontal.svg").small()))
            .child(div().flex_1().min_w_0().flex().flex_col().child(div().text_size(px(15.)).font_weight(FontWeight::SEMIBOLD).text_color(rgb(color::bright())).child(chosen)).child(small(t("golive.quality_hint"))))
            .child(div().flex_none().flex().items_center().gap_1p5().text_color(rgb(color::text())).child(t(if more { "golive.fold" } else { "live.change" })).child(crate::ui::chevron(if more { "icons/chevron-up.svg" } else { "icons/chevron-down.svg" })))
            .on_click(cx.listener(|s, _, _, cx| {
                if let Some(g) = s.dialogs.golive.as_mut() {
                    g.more = !g.more;
                }
                cx.notify();
            }));
        let wont_see = core::wont_see(&self.snap.peers);
        let nobody = !g.editing && core::nobody_to_stream(&self.snap);
        let card = div()
            // A click on the card does not reach the dim around it (that closes the dialog).
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .w(px(860.))
            .max_w(relative(0.94))
            .max_h(relative(0.92))
            .text_size(px(14.))
            .bg(rgb(color::main()))
            .rounded(px(12.))
            .flex()
            .flex_col()
            .overflow_hidden()
            .child(div().px_6().pt_5().pb_3().flex().flex_col().gap_1().child(div().text_size(px(18.)).font_weight(FontWeight::BOLD).text_color(rgb(color::bright())).child(t(if g.editing { "live.change_title" } else { "golive.title" }))).child(small(tf("golive.sub", &[("room", &room), ("n", &peers.saturating_sub(1))]))))
            .child(
                crate::scroll_y(div().id("golive-scroll").overflow_y_scroll().track_scroll(&g.scroll).child(
                    div()
                        .px_6()
                        .pb_4()
                        .flex()
                        .flex_col()
                        .gap_4()
                        .child(ui::choices("tabs").child(ui::choice("tab-screen", t("golive.screen"), screen).on_click(cx.listener(|s, _, _, cx| s.golive_tab(true, cx)))).child(ui::choice("tab-window", t("golive.window"), !screen).on_click(cx.listener(|s, _, _, cx| s.golive_tab(false, cx)))))
                        .map(|d| match layout {
                            Some(l) => d.child(l),
                            None => d.child(div().flex().flex_wrap().gap_2p5().children(sources)),
                        })
                        .when_some(game_mark, |d, m| d.child(m))
                        .child(div().flex().flex_col().gap_2().child(legend(tu("golive.audio"))).child(audio_row))
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap_2()
                                .child(legend(tu("golive.quality")))
                                .child(summary)
                                .when(more, |d| {
                                    d.child(
                                        div()
                                            .pt_1()
                                            .flex()
                                            .flex_col()
                                            .gap_3()
                                            .child(div().flex().flex_wrap().gap_4().child(control(t("golive.resolution"), res_row)).child(control(t("golive.fps"), fps_row)).child(control(t("golive.codec"), codec_row)))
                                            .child(control(t("golive.bitrate"), kbit_row))
                                            .child(small(note))
                                            .child(div().flex().items_center().gap_3().child(small(t("up.limit"))).child(div().w(px(120.)).child(Input::new(&g.limit).small())).child(div().flex_1().min_w_0().child(small(t("up.limit_hint"))))),
                                    )
                                })
                                .when(over, |d| d.child(banner(tf("up.over", &[("need", &num(need)), ("limit", &num(limit))]), true))),
                        ),
                ), &g.scroll).flex_1().min_h_0(),
            )
            // Above the buttons, not at the end of the scrolled list: a failed Apply showed
            // its reason out of sight, so the dialog only seemed not to close.
            .when_some(g.error.clone(), |d, e| d.child(div().px_6().pb_3().child(banner(e, false))))
            // Over the relay no stream goes: said before the start, and gone by itself once a
            // direct connection is found.
            .when(!g.editing && !wont_see.is_empty(), |d| {
                d.child(div().px_6().pb_3().child(if nobody { banner(t("relay.nobody_to_stream"), false) } else { banner(tf("relay.wont_see", &[("names", &wont_see.join(", "))]), true) }))
            })
            .child(
                div()
                    .px_6()
                    .py_4()
                    .flex()
                    .items_center()
                    .gap_2()
                    .bg(rgb(color::side()))
                    .child(div().flex_1().min_w_0().text_size(px(13.)).text_color(rgb(if over { crate::ui::AMBER } else { color::muted() })).child(up))
                    .child(Button::new("gl-cancel").cursor_pointer().ghost().label(t("golive.cancel")).on_click(cx.listener(|s, _, _, cx| s.close_dialog(cx))))
                    .child(Button::new("gl-start").cursor_pointer().primary().disabled(g.busy || nobody).label(t(if g.busy { "direct.making" } else if g.editing { "live.apply" } else { "golive.start" })).on_click(cx.listener(|s, _, _, cx| s.golive_start(cx)))),
            );
        card.into_any_element()
    }

    /// Tests: whether the rename's field has the keyboard in `window`.
    pub(crate) fn rename_focused(&self, window: &Window, cx: &App) -> Option<bool> {
        self.dialogs.rename.as_ref().map(|(_, name)| name.focus_handle(cx).is_focused(window))
    }

    /// The room our name at the bottom renames: the open one, connected (not a direct
    /// connection: no room keeps a name there).
    pub(crate) fn rename_me_room(&self) -> Option<crate::Room> {
        if self.snap.direct.is_some() || !self.snap.connected {
            return None;
        }
        self.current.clone()
    }

    /// Our name at the bottom clicked: "Change my name" for the open room.
    /// STREAMER_DEBUG_NAME_CLICK_NONE: the click does nothing (the spoiled variant).
    pub(crate) fn rename_me(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if std::env::var_os("STREAMER_DEBUG_NAME_CLICK_NONE").is_some() {
            return;
        }
        if let Some(r) = self.rename_me_room() {
            self.open_rename(r, window, cx);
        }
    }

    pub fn open_rename(&mut self, r: crate::Room, window: &mut Window, cx: &mut Context<Self>) {
        let name = cx.new(|cx| InputState::new(window, cx).default_value(r.name.clone()));
        name.focus_handle(cx).focus(window, cx);
        self.dialogs.rename = Some((r, name));
        self.dialogs.open = Some(Open::Rename);
        cx.notify();
    }

    fn render_rename(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let Some((r, name)) = self.dialogs.rename.clone() else { return div().into_any_element() };
        div()
            .w(px(380.))
            .p_6()
            .bg(rgb(color::main()))
            .rounded(px(12.))
            .flex()
            .flex_col()
            .gap_3()
            .child(div().font_weight(FontWeight::BOLD).text_color(rgb(color::bright())).child(tf("rename.title", &[("room", &r.label())])))
            .child(Input::new(&name))
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap_2()
                    .child(Button::new("rn-cancel").cursor_pointer().label(t("common.cancel")).on_click(cx.listener(|s, _, _, cx| s.close_dialog(cx))))
                    .child(Button::new("rn-save").cursor_pointer().primary().label(t("common.save")).on_click(cx.listener(move |s, _, _, cx| {
                        let v = name.read(cx).value().to_string();
                        s.dialogs.open = None;
                        s.rename_room(&r, &v, cx);
                    }))),
            )
            .into_any_element()
    }

    /// The security code with the person whose key is `key`. `held`: they wait to be let in.
    pub(crate) fn open_security(&mut self, key: &str, name: &str, cx: &mut Context<Self>) {
        let Some(code) = core::chats::security_code(key) else { return };
        self.dialogs.security = Some(Security { key: key.into(), name: name.into(), code });
        self.dialogs.open = Some(Open::Security);
        cx.notify();
    }

    fn render_security(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let Some(s) = self.dialogs.security.clone() else { return div().into_any_element() };
        let compared = core::chats::verified(&s.key);
        let groups: Vec<SharedString> = s.code.as_bytes().chunks(5).map(|g| String::from_utf8_lossy(g).into_owned().into()).collect();
        let digits = div()
            .p_4()
            .rounded(px(8.))
            .bg(rgb(color::side()))
            .flex()
            .flex_col()
            .gap_2()
            .children(groups.chunks(4).map(|line| div().flex().justify_between().children(line.iter().map(|g| div().w(px(72.)).text_center().text_size(px(20.)).font_weight(FontWeight::SEMIBOLD).text_color(rgb(color::bright())).child(g.clone())))));
        div()
            .w(px(420.))
            .p_6()
            .bg(rgb(color::main()))
            .rounded(px(12.))
            .flex()
            .flex_col()
            .gap_3()
            .child(div().font_weight(FontWeight::BOLD).text_color(rgb(color::bright())).child(tf("security.title", &[("name", &s.name)])))
            .child(digits)
            .child(div().text_size(px(13.)).text_color(rgb(color::muted())).child(t("security.about")))
            .when(compared, |d| {
                d.child(div().flex().items_center().gap_2().text_color(rgb(color::green())).child(Icon::default().path("icons/shield-check.svg").small()).child(t("security.compared")))
            })
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap_2()
                    .child(Button::new("sec-close").cursor_pointer().label(t(if compared { "security.close" } else { "security.later" })).on_click(cx.listener(|s, _, _, cx| s.close_dialog(cx))))
                    .map(|d| {
                        let key = s.key.clone();
                        if compared {
                            return d.child(Button::new("sec-unmark").cursor_pointer().ghost().label(t("security.unmark")).on_click(cx.listener(move |_, _, _, cx| {
                                core::chats::set_verified(&key, false);
                                cx.notify();
                            })));
                        }
                        d.child(Button::new("sec-match").cursor_pointer().primary().label(t("security.match")).on_click(cx.listener(move |this, _, _, cx| {
                            core::chats::set_verified(&key, true);
                            this.close_dialog(cx);
                        })))
                    }),
            )
            .into_any_element()
    }

    /// Voice or watching, by the person's hand: asked first if it ends the same on another device
    /// of theirs. Coming back by itself (`come_back`) gives way to it; the local API does not ask.
    pub(crate) fn start_here(&mut self, what: Start, cx: &mut Context<Self>) {
        match core::devices::elsewhere(&self.core) {
            Some(there) => {
                self.dialogs.take_over = Some((what, there));
                self.dialogs.open = Some(Open::TakeOver);
                cx.notify();
            }
            None => self.start_now(what, cx),
        }
    }

    fn start_now(&mut self, what: Start, cx: &mut Context<Self>) {
        match what {
            Start::Voice => self.join_voice_then(cx, None),
            Start::Watch(id) => self.watch_stream_then(id, None, cx, None),
        }
    }

    fn render_take_over(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let Some((what, there)) = self.dialogs.take_over else { return div().into_any_element() };
        let text = t(match there {
            core::devices::Elsewhere::Voice => "take_over.voice",
            core::devices::Elsewhere::Some => "take_over.some",
        });
        div()
            .w(px(380.))
            .p_6()
            .bg(rgb(color::main()))
            .rounded(px(12.))
            .flex()
            .flex_col()
            .gap_3()
            .child(div().text_color(rgb(color::bright())).child(text))
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap_2()
                    .child(Button::new("take-no").cursor_pointer().label(t("take_over.no")).on_click(cx.listener(|s, _, _, cx| s.close_dialog(cx))))
                    .child(Button::new("take-yes").cursor_pointer().primary().label(t("take_over.yes")).on_click(cx.listener(move |s, _, _, cx| {
                        s.close_dialog(cx);
                        s.start_now(what, cx);
                    }))),
            )
            .into_any_element()
    }

    pub fn open_settings(&mut self, tab: SetTab, window: &mut Window, cx: &mut Context<Self>) {
        let started = std::time::Instant::now();
        let server_now = settings().get("server").and_then(|v| v.as_str()).map(String::from).filter(|v| !v.is_empty()).unwrap_or_else(|| self.join.server.read(cx).value().to_string());
        let server = cx.new(|cx| InputState::new(window, cx).placeholder("wss://example.com/ws").default_value(core::built_in().map(String::from).unwrap_or(server_now)));
        let mut subs = vec![cx.subscribe_in(&server, window, |_, s, e: &InputEvent, _, cx| {
            if let InputEvent::Change = e {
                if core::built_in().is_none() {
                    set_setting("server", serde_json::Value::String(s.read(cx).value().trim().to_string()));
                }
            }
        })];
        let kbits: Vec<(&'static str, String)> = PRESETS.iter().map(|k| (Box::leak(k.to_string().into_boxed_str()) as &'static str, format!("{} {}", mbit(*k), t("unit.mbit")))).collect();
        type Rows = Vec<(&'static str, String)>;
        let rows = |items: &[(&'static str, SharedString)]| -> Rows { items.iter().map(|(v, l)| (*v, l.to_string())).collect() };
        let plain = |v: &'static str| SharedString::from(v);
        let with_kbits = |first: &str| -> Rows { std::iter::once(("", first.to_string())).chain(kbits.iter().cloned()).collect() };
        let defs: Vec<(Option<&'static str>, &'static str, Rows)> = vec![
            (Some("stream"), "res", rows(&[("", t("set.auto_res")), ("720", plain("720p")), ("1080", plain("1080p")), ("1440", plain("1440p"))])),
            (Some("stream"), "fps", rows(&[("", t("set.auto")), ("30", plain("30")), ("60", plain("60"))])),
            (Some("stream"), "kbit", with_kbits(&t("set.auto"))),
            (Some("stream"), "codec", rows(&[("", t("set.auto")), ("av1", plain("AV1")), ("h265", plain("H.265")), ("h264", plain("H.264"))])),
            (Some("stream"), "audio", rows(&[("", t("set.audio_auto")), ("system", t("golive.audio_system")), ("none", t("golive.audio_none"))])),
            (Some("watch"), "res", rows(&[("", t("set.as_streamer")), ("1440", plain("1440p")), ("1080", plain("1080p")), ("720", plain("720p"))])),
            (Some("watch"), "fps", rows(&[("", t("set.as_streamer")), ("60", plain("60")), ("30", plain("30"))])),
            (Some("watch"), "kbit", with_kbits(&t("set.as_streamer"))),
            (None, "lang", rows(&LANGS.map(|(id, name)| (id, plain(name))))),
            (None, "theme", rows(&crate::theme::THEMES.map(|p| (p.id, t(&format!("theme.{}", p.id)))))),
            (Some("voice"), "mic", devices(true)),
            (Some("voice"), "out", devices(false)),
            (Some("voice"), "mode", rows(&[("", t("voice.mode_va")), ("ptt", t("voice.mode_ptt"))])),
            (Some("voice"), "noise", rows(&[("", t("voice.noise_deepfilter")), ("off", t("voice.noise_off")), ("low", t("voice.noise_low")), ("moderate", t("voice.noise_moderate")), ("high", t("voice.noise_high")), ("very-high", t("voice.noise_very_high"))])),
            (Some("voice"), "dfn", rows(&[("strong", t("voice.dfn_strong")), ("", t("voice.dfn_medium")), ("soft", t("voice.dfn_soft"))])),
            (Some("voice"), "key", rows(&crate::voice_ui::PTT_KEYS.map(|(k, n)| (k, plain(n))))),
        ];
        let mut prefs = vec![];
        for (section, key, items) in defs {
            let now = if section.is_none() && key == "lang" {
                crate::i18n::current()
            } else if section.is_none() && key == "theme" {
                crate::theme::current_id().to_string()
            } else {
                pref(section.unwrap_or_default(), key)
            };
            let row = items.iter().position(|(v, _)| *v == now).unwrap_or(0);
            let labels: Vec<SharedString> = items.iter().map(|(_, l)| SharedString::from(l.clone())).collect();
            let values: Vec<&'static str> = items.iter().map(|(v, _)| *v).collect();
            let picker = cx.new(|cx| SelectState::new(labels.clone(), Some(IndexPath::new(row)), window, cx));
            let vals = values.clone();
            subs.push(cx.subscribe_in(&picker, window, move |this: &mut Shell, p, e: &SelectEvent<Vec<SharedString>>, window, cx| {
                let SelectEvent::Confirm(_) = e;
                let row = p.read(cx).selected_index(cx).map_or(0, |i| i.row);
                set_pref(section, key, vals.get(row).copied().unwrap_or(""));
                if section.is_none() && key == "lang" {
                    this.relabel_settings(window, cx);
                    return;
                }
                // A theme shows at once: our colours are read at each draw, the components'
                // are set here.
                if section.is_none() && key == "theme" {
                    crate::theme::set(vals.get(row).copied().unwrap_or(""));
                    crate::theme::apply(cx);
                    cx.refresh_windows();
                }
                if section == Some("voice") {
                    crate::voice_ui::apply_settings(&this.core);
                }
                cx.notify();
            }));
            prefs.push(Pref { section, key, values, labels, picker });
        }
        let update = self.update.clone().or_else(|| self.dialogs.settings.as_ref().and_then(|s| s.update.clone())).or_else(|| self.dialogs.last_update.clone());
        let (threshold, sub) = self.threshold_slider(window, cx);
        subs.push(sub);
        self.dialogs.settings = Some(SettingsState { tab, server, prefs, status: String::new(), update, scroll: ScrollHandle::new(), _subs: subs, threshold, sounding: Vec::new(), token_shown: false, send_logs: false, profile_history: true, profile_pending: None, profile_status: String::new(), profile_busy: false, phone: None });
        self.dialogs.open = Some(Open::Settings);
        // Programs playing sound: listed off the UI thread (every speaker's sessions), shown
        // when ready. STREAMER_DEBUG_SOUNDING_SYNC: listed here, as before (the spoiled variant).
        if std::env::var_os("STREAMER_DEBUG_SOUNDING_SYNC").is_some() {
            if let Some(st) = self.dialogs.settings.as_mut() {
                st.sounding = core::sounding_programs();
            }
        } else {
            // On a thread of its own: the listing sets COM multithreaded on its thread, which
            // a pool thread would keep (the file picker there then fails).
            let (tx, rx) = std::sync::mpsc::channel();
            std::thread::spawn(move || {
                let _ = tx.send(core::sounding_programs());
            });
            let task = background::start(cx, "programs with sound", move || rx.recv().unwrap_or_default());
            cx.spawn(async move |this: WeakEntity<Shell>, cx: &mut AsyncApp| {
                let list = task.await.unwrap_or_default();
                let _ = this.update(cx, |s, cx| {
                    if let Some(st) = s.dialogs.settings.as_mut() {
                        st.sounding = list;
                    }
                    cx.notify();
                });
            })
            .detach();
        }
        eprintln!("settings: opened in {} ms", started.elapsed().as_millis());
        cx.notify();
    }

    /// Another language picked: the settings again, on the same tab, so every list's lines
    /// are in it (they were made when the settings opened). STREAMER_DEBUG_NO_RELABEL: kept
    /// (the spoiled variant: lists in the old language until opened again).
    fn relabel_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if std::env::var_os("STREAMER_DEBUG_NO_RELABEL").is_none() {
            if let Some(tab) = self.dialogs.settings.as_ref().map(|s| s.tab) {
                self.open_settings(tab, window, cx);
            }
        }
        if std::env::var_os("STREAMER_APP_TEST_GPUI").is_some() {
            if let Some(p) = self.dialogs.settings.as_ref().and_then(|s| s.prefs.iter().find(|p| p.section == Some("stream") && p.key == "res")) {
                eprintln!("test: settings list stream.res first line {}", p.labels.first().map(|l| l.to_string()).unwrap_or_default());
            }
        }
        cx.notify();
    }

    /// Settings, Files: the rights given (`core::file_rights`), each with "Remove"; a "never"
    /// first. Read on each draw (a small list kept in memory, no disk).
    fn files_page(&self, cx: &mut Context<Self>) -> AnyElement {
        use core::file_rights::{Right, Scope};
        let mut rights = core::file_rights::list();
        // The switch above them.
        rights.retain(|(s, ..)| *s != Scope::Everyone);
        rights.sort_by_key(|(s, r, _)| (*r != Right::Deny, s.clone()));
        let rows = rights.into_iter().enumerate().map(|(i, (scope, right, name))| {
            let (kind, what) = match &scope {
                Scope::Person(k) => (t("set.files_person"), if name.is_empty() { k.chars().take(8).collect() } else { name.clone() }),
                Scope::Room(r) => (t("set.files_room"), if name.is_empty() { r.clone() } else { name.clone() }),
                Scope::Server(s) => (t("set.files_server"), s.clone()),
                Scope::Everyone => Default::default(),
            };
            let deny = right == Right::Deny;
            div()
                .id(("file-right", i))
                .flex()
                .items_center()
                .gap_3()
                .px_3()
                .py_2()
                .rounded_md()
                .bg(rgb(color::rail()))
                .child(div().w(px(90.)).flex_none().text_xs().text_color(rgb(color::muted())).child(kind))
                .child(div().flex_1().min_w_0().truncate().text_color(rgb(color::bright())).child(what))
                .child(div().flex_none().text_xs().font_weight(FontWeight::SEMIBOLD).text_color(rgb(if deny { 0xff8a8f } else { 0x7ad18f })).child(t(if deny { "set.files_deny" } else { "set.files_allow" })))
                .child(Button::new(("file-right-remove", i)).cursor_pointer().small().ghost().label(t("set.files_remove")).on_click(cx.listener(move |_, _, _, cx| {
                    core::file_rights::change(scope.clone(), None, String::new());
                    cx.notify();
                })))
        });
        let rows: Vec<_> = rows.collect();
        div()
            .flex()
            .flex_col()
            .gap_3()
            .child(toggle("set-files-full", t("set.files_full"), Some(t("set.files_full_hint")), settings().get("chat.files_full").and_then(|v| v.as_bool()).unwrap_or(false), cx, |_, v, _| set_setting("chat.files_full", serde_json::Value::Bool(v))))
            // Never by themselves from anyone: over every person's and room's yes. A server's no is
            // in the list below.
            .child(toggle("set-files-never", t("set.files_never"), Some(t("set.files_never_hint")), core::file_rights::get(&Scope::Everyone) == Some(Right::Deny), cx, |_, v, _| {
                core::file_rights::change(Scope::Everyone, v.then_some(Right::Deny), String::new());
            }))
            .child(crate::ui::cap(tu("set.files_rights")).pt_2())
            .child(small(t("set.files_hint")))
            .when(rows.is_empty(), |d| d.child(div().text_color(rgb(color::muted())).child(t("set.files_none"))))
            .children(rows)
            .into_any_element()
    }

    /// Settings, Profile: moving the chat profile (key, and the history if wanted) to another
    /// PC (`core::profile`).
    fn profile_section(&self, cx: &mut Context<Self>) -> Div {
        let Some(st) = self.dialogs.settings.as_ref() else { return div() };
        let short = |k: &str| k.chars().take(8).collect::<String>();
        let me = core::chats::my_key().map(|k| short(&k)).unwrap_or_else(|| "-".into());
        let busy = st.profile_busy;
        let mut col = div()
            .flex()
            .flex_col()
            .gap_2()
            .child(small(tf("set.profile_hint", &[("key", &me)])))
            .child(Checkbox::new("set-profile-history").cursor_pointer().label(t("set.profile_history")).checked(st.profile_history).on_click(cx.listener(|s, v: &bool, _, cx| {
                if let Some(st) = s.dialogs.settings.as_mut() {
                    st.profile_history = *v;
                }
                cx.notify();
            })))
            .child(
                div()
                    .flex()
                    .gap_2()
                    .child(Button::new("set-profile-export").cursor_pointer().label(t("set.profile_export")).disabled(busy).on_click(cx.listener(|s, _, w, cx| s.profile_pick(false, w, cx))))
                    .child(Button::new("set-profile-import").cursor_pointer().label(t("set.profile_import")).disabled(busy).on_click(cx.listener(|s, _, w, cx| s.profile_pick(true, w, cx)))),
            )
            .child(div().text_xs().text_color(rgb(0xf0d48a)).child(t("set.profile_warn")));
        if let Some((_, info)) = &st.profile_pending {
            let history = if info.db_bytes == 0 { t("set.profile_no_history") } else { tf("set.profile_with_history", &[("mb", &format!("{:.1}", info.db_bytes as f64 / 1e6))]) };
            col = col.child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .p_3()
                    .rounded_md()
                    .bg(rgb(color::rail()))
                    .child(div().text_color(rgb(color::bright())).child(tf("set.profile_confirm", &[("key", &short(&info.public)), ("history", &history)])))
                    .child(
                        div()
                            .flex()
                            .gap_2()
                            .child(Button::new("set-profile-apply").cursor_pointer().danger().label(t("set.profile_apply")).on_click(cx.listener(|s, _, _, cx| s.profile_apply(cx))))
                            .child(Button::new("set-profile-cancel").cursor_pointer().ghost().label(t("set.profile_cancel")).on_click(cx.listener(|s, _, _, cx| {
                                if let Some(st) = s.dialogs.settings.as_mut() {
                                    st.profile_pending = None;
                                }
                                cx.notify();
                            }))),
                    ),
            );
        }
        if !st.profile_status.is_empty() {
            col = col.child(small(st.profile_status.clone()));
        }
        col.child(self.phone_section(cx).pt_2())
    }

    /// Export (a place to save to, then the file written) or import (a file, then checked and
    /// shown for "Import and restart"): the picker on a thread of its own, the work off the UI
    /// thread too.
    fn profile_pick(&mut self, import: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(st) = self.dialogs.settings.as_mut() else { return };
        if st.profile_busy {
            return;
        }
        st.profile_busy = true;
        st.profile_pending = None;
        st.profile_status.clear();
        let history = st.profile_history;
        // The picker sits under the video windows: they hide while it is open (as the chat's).
        self.chat.picking = true;
        self.sync_videos_hidden(cx);
        let owner = crate::system::window::main();
        let title = t(if import { "set.profile_import" } else { "set.profile_export" }).trim_end_matches('…').to_string();
        const EXT: &str = "backseat-profile";
        let kind = if import { crate::system::picker::Kind::One(EXT) } else { crate::system::picker::Kind::Save(format!("backseat.{EXT}"), EXT) };
        let stuck = t("chat.picker_stuck").to_string();
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let picked = crate::system::picker::pick_one(owner, &title, kind);
            let r: Result<Option<(std::path::PathBuf, core::profile::Info)>, String> = match picked {
                Ok(crate::system::picker::Picked::Files(p)) if !p.is_empty() => {
                    let path = p[0].clone();
                    let r = if import { core::profile::check(&path) } else { core::profile::export(&path, history) };
                    r.map(|info| Some((path, info)))
                }
                Ok(crate::system::picker::Picked::NotShown) => Err(stuck),
                Ok(_) => Ok(None),
                Err(e) => Err(e),
            };
            let _ = tx.send(r);
        });
        let task = background::run(cx, "the profile", move || rx.recv().unwrap_or(Ok(None)));
        cx.spawn_in(window, async move |this: WeakEntity<Shell>, cx: &mut AsyncWindowContext| {
            let r = task.await;
            let _ = this.update_in(cx, |s, _, cx| {
                s.chat.picking = false;
                s.sync_videos_hidden(cx);
                if let Some(st) = s.dialogs.settings.as_mut() {
                    st.profile_busy = false;
                    match r {
                        Ok(Some((path, info))) if import => st.profile_pending = Some((path, info)),
                        Ok(Some((path, _))) => st.profile_status = tf("set.profile_exported", &[("path", &path.display())]).to_string(),
                        Ok(None) => {}
                        Err(e) => st.profile_status = profile_failed(&e),
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// "Import and restart": the picked profile is put next to the current one, then the app
    /// starts again (the new start puts it in place, `core::profile::apply_staged`).
    /// The import (reading and checking the whole file: seconds for a big history) and the new
    /// start run off the UI thread; then the app leaves its rooms and quits, as Quit does. A
    /// new start that failed: the import made ready goes (`unstage`), nothing changes.
    fn profile_apply(&mut self, cx: &mut Context<Self>) {
        let Some(st) = self.dialogs.settings.as_mut() else { return };
        if st.profile_busy {
            return;
        }
        let Some((path, _)) = st.profile_pending.take() else { return };
        st.profile_busy = true;
        // Seconds for a big history: said, not a panel that just went.
        st.profile_status = t("set.profile_importing").to_string();
        let task = background::run(cx, "the import", move || {
            // A half-made import leaves nothing behind (`import` takes its own files away).
            background::guarded("the import", || core::profile::import(&path)).inspect_err(|_| core::profile::unstage()).and_then(|r| r)?;
            core::profile::restart().inspect_err(|_| core::profile::unstage())
        });
        let app = self.core.clone();
        cx.spawn(async move |this: WeakEntity<Shell>, cx: &mut AsyncApp| {
            let r = task.await;
            let _ = this.update(cx, |s, cx| {
                match r {
                    Ok(()) => {
                        // Gone from the screen first: leaving every room takes a moment.
                        crate::hide_main_window();
                        core::leave_everything(&app, std::time::Duration::from_millis(500));
                        cx.quit();
                    }
                    Err(e) => {
                        if let Some(st) = s.dialogs.settings.as_mut() {
                            st.profile_busy = false;
                            st.profile_status = profile_failed(&e);
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// Developer mode's part of the settings: open the logs' folder; send the logs and crash
    /// records to someone, privately, after a warning (they hold personal things).
    fn dev_section(&self, cx: &mut Context<Self>) -> Div {
        let asked = self.dialogs.settings.as_ref().is_some_and(|s| s.send_logs);
        let online: Vec<core::chats::DmItem> = self.chat.dms.iter().filter(|d| d.via.is_some()).cloned().collect();
        div()
            .flex()
            .flex_col()
            .items_start()
            .gap_2()
            .child(
                div()
                    .flex()
                    .gap_2()
                    .child(Button::new("set-logs").cursor_pointer().label(t("set.open_logs")).on_click(cx.listener(|_, _, _, cx| {
                        let task = background::run(cx, "the logs", core::open_logs);
                        cx.spawn(async move |this: WeakEntity<Shell>, cx: &mut AsyncApp| {
                            if let Err(e) = task.await {
                                let _ = this.update(cx, |s, cx| {
                                    s.problem(e, None);
                                    cx.notify();
                                });
                            }
                        })
                        .detach();
                    })))
                    .when(true, |d| {
                        d.child(Button::new("set-send-logs").cursor_pointer().label(t("set.send_logs")).on_click(cx.listener(|s, _, _, cx| {
                            if let Some(st) = s.dialogs.settings.as_mut() {
                                st.send_logs = !st.send_logs;
                            }
                            cx.notify();
                        })))
                    }),
            )
            .child(small(t("set.logs_hint")))
            .when(asked, |d| {
                d.child(
                    div()
                        .id("send-logs")
                        .w_full()
                        .p_3()
                        .rounded_md()
                        .border_1()
                        .border_color(rgb(0x7a5c1e))
                        .bg(rgb(0x3a3220))
                        .flex()
                        .flex_col()
                        .gap_2()
                        .child(div().text_xs().text_color(rgb(0xf0d48a)).child(t("set.send_logs_warn")))
                        .child(div().flex().flex_wrap().gap_2().children(online.iter().enumerate().map(|(i, p)| {
                            let conv = p.conv.clone();
                            Button::new(("send-logs-to", i)).cursor_pointer().small().label(tf("set.send_logs_to", &[("name", &p.name)])).on_click(cx.listener(move |s, _, w, cx| s.send_logs_to(conv.clone(), w, cx)))
                        })))
                        .when(online.is_empty(), |d| d.child(small(t("set.send_logs_none")))),
                )
            })
    }

    /// The logs and crash records, packed, to a private chat (it opens; the file is shared
    /// there as any other).
    pub fn send_logs_to(&mut self, conv: String, window: &mut Window, cx: &mut Context<Self>) {
        // Clicked in the settings' own window: done in the main one (that window goes now).
        if let Some(main) = self.main_win.filter(|m| *m != window.window_handle()) {
            let me = cx.entity().downgrade();
            cx.defer(move |cx| {
                let _ = main.update(cx, |_, w, cx| {
                    let _ = me.update(cx, |s, cx| s.send_logs_to(conv, w, cx));
                });
            });
            return;
        }
        self.close_dialog(cx);
        self.open_conv(Some(conv.clone()), window, cx);
        // Packing takes a while: another chat may be open then. What is written stays in the box.
        let room = self.chat.via();
        let out = media::paths::reports().join(format!("backseat-logs-{}.tar.gz", chat::now_ms()));
        let task = background::run(cx, "packing the logs", {
            let out = out.clone();
            move || media::logfile::bundle(&out).map_err(|e| e.to_string())
        });
        cx.spawn_in(window, async move |this: WeakEntity<Shell>, cx: &mut AsyncWindowContext| {
            let r = task.await;
            let _ = this.update(cx, |s, cx| match r {
                Ok(n) => {
                    eprintln!("logs: packed {n} bytes for a private chat");
                    s.share(room, conv, String::new(), vec![out], cx);
                }
                Err(e) => {
                    s.chat.error = Some(e);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Picks a value in one of the settings' lists the way a click does (tests).
    pub fn pick_pref(&mut self, section: Option<&str>, key: &str, value: &str, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(st) = self.dialogs.settings.as_ref() else { return false };
        let Some(p) = st.prefs.iter().find(|p| p.section == section && p.key == key) else { return false };
        let Some(row) = p.values.iter().position(|v| *v == value) else { return false };
        p.picker.update(cx, |s, cx| s.set_selected_index(Some(IndexPath::new(row)), window, cx));
        set_pref(section, key, value);
        if section.is_none() && key == "lang" {
            self.relabel_settings(window, cx);
        }
        if section == Some("voice") {
            crate::voice_ui::apply_settings(&self.core);
        }
        true
    }

    pub fn set_tray(&mut self, on: bool) {
        set_setting("tray", serde_json::Value::Bool(on));
        let on = on && std::env::var_os("STREAMER_DEBUG_NO_TRAY").is_none();
        self.core.close_to_tray.store(on, std::sync::atomic::Ordering::SeqCst);
    }

    fn check_update(&mut self, cx: &mut Context<Self>) {
        if let Some(s) = self.dialogs.settings.as_mut() {
            s.status = t("set.checking").to_string();
        }
        let core = self.core.clone();
        let task = background::run(cx, "looking for an update", move || core::check_update(&core));
        cx.spawn(async move |this: WeakEntity<Shell>, cx: &mut AsyncApp| {
            let r = task.await;
            let _ = this.update(cx, |s, cx| {
                if let Some(st) = s.dialogs.settings.as_mut() {
                    match r {
                        Ok(r) => {
                            st.status = if r.newer { tf("set.available", &[("v", &r.latest)]).to_string() } else { t("set.uptodate").to_string() };
                            st.update = r.newer.then_some(r);
                        }
                        Err(e) => st.status = tf("set.failed", &[("e", &e)]).to_string(),
                    }
                } else if let Ok(r) = r {
                    // Closed before the answer came: shown at the next opening.
                    s.dialogs.last_update = r.newer.then_some(r);
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn install_update(&mut self, cx: &mut Context<Self>) {
        if self.installing.is_some() {
            return;
        }
        if let Some(s) = self.dialogs.settings.as_mut() {
            s.status = t("set.installing").to_string();
            self.installing = s.update.as_ref().map(|u| u.latest.clone());
        }
        let core = self.core.clone();
        let task = background::run(cx, "the update", move || core::install_update(&core));
        cx.spawn(async move |this: WeakEntity<Shell>, cx: &mut AsyncApp| {
            let r = task.await;
            let _ = this.update(cx, |s, cx| {
                match r {
                    Ok(true) => cx.quit(),
                    Ok(false) => s.installing = None,
                    Err(e) => {
                        // The bar at the top said "downloading" for good after a failed one.
                        s.installing = None;
                        if let Some(st) = s.dialogs.settings.as_mut() {
                            st.status = tf("set.failed", &[("e", &e)]).to_string();
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// The local API (API.md): on/off, who may connect, the address and the token. The token
    /// shows as dots until "Show" (the settings may be on a stream); Copy works either way.
    fn render_api_settings(&self, cx: &mut Context<Self>) -> AnyElement {
        let a = crate::api::load();
        let shown = self.dialogs.settings.as_ref().is_some_and(|s| s.token_shown);
        let mut col = div().flex().flex_col().gap_3().child(small(t("set.api_hint"))).child(Checkbox::new("set-api").cursor_pointer().label(t("set.api")).checked(a.enabled).on_click(cx.listener(|s, v: &bool, _, cx| {
            if let Some(st) = s.dialogs.settings.as_mut() {
                st.token_shown = false;
            }
            let mut a = crate::api::load();
            a.enabled = *v;
            if a.enabled && a.token.is_empty() {
                a.token = crate::api::new_token();
            }
            crate::api::save(&a);
            crate::api::apply();
            cx.notify();
        })));
        if !a.enabled {
            return col.into_any_element();
        }
        col = col.child(
            div().flex().flex_col().gap_1().child(Checkbox::new("set-api-lan").cursor_pointer().label(t("set.api_lan")).checked(a.lan).on_click(cx.listener(|_, v: &bool, _, cx| {
                let mut a = crate::api::load();
                a.lan = *v;
                crate::api::save(&a);
                crate::api::apply();
                cx.notify();
            }))).child(small(t(if a.lan { "set.api_lan_on" } else { "set.api_lan_off" }))),
        );
        if let Some(e) = crate::api::last_error() {
            col = col.child(banner(tf("set.api_failed", &[("e", &e)]), false));
        }
        let address = crate::api::shown_address().unwrap_or_default();
        let token = a.token.clone();
        let mono = |text: String| div().px_2().py_1().rounded_md().bg(rgb(color::rail())).text_color(rgb(color::bright())).font_family("Consolas").text_sm().child(text);
        let field = |label: SharedString| div().text_xs().font_weight(FontWeight::SEMIBOLD).text_color(rgb(color::muted())).child(label);
        col.child(div().flex().flex_col().gap_1p5().child(field(tu("set.api_address"))).child(div().flex().child(mono(address))))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1p5()
                    .child(field(tu("set.api_token")))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .flex_wrap()
                            .gap_2()
                            .child(mono(if shown { token.clone() } else { "•".repeat(32) }))
                            .child(Button::new("set-api-show").cursor_pointer().small().label(t(if shown { "set.api_hide" } else { "set.api_show" })).on_click(cx.listener(|s, _, _, cx| {
                                if let Some(st) = s.dialogs.settings.as_mut() {
                                    st.token_shown = !st.token_shown;
                                }
                                cx.notify();
                            })))
                            .child(Button::new("set-api-copy").cursor_pointer().small().label(t("set.api_copy")).on_click(cx.listener(move |_, _, _, cx| {
                                cx.write_to_clipboard(ClipboardItem::new_string(token.clone()));
                            })))
                            .child(Button::new("set-api-new").cursor_pointer().small().label(t("set.api_new_token")).on_click(cx.listener(|s, _, _, cx| {
                                if let Some(st) = s.dialogs.settings.as_mut() {
                                    st.token_shown = false;
                                }
                                let mut a = crate::api::load();
                                a.token = crate::api::new_token();
                                crate::api::save(&a);
                                crate::api::apply();
                                cx.notify();
                            }))),
                    ),
            )
            .child(small(t("set.api_warning")))
            .into_any_element()
    }

    fn render_settings(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let Some(st) = self.dialogs.settings.as_ref() else { return div().into_any_element() };
        let tab = st.tab;
        let tray = settings().get("tray").and_then(|v| v.as_bool()) != Some(false);
        let auto = settings().get("autoUpdate").and_then(|v| v.as_bool()) != Some(false);
        let field = |label: SharedString, el: AnyElement| div().flex().flex_col().gap_1p5().child(div().text_xs().font_weight(FontWeight::SEMIBOLD).text_color(rgb(color::muted())).child(label)).child(el);
        let pick = |section: Option<&'static str>, key: &'static str| -> AnyElement {
            match st.prefs.iter().find(|p| p.section == section && p.key == key) {
                Some(p) => div().cursor_pointer().child(Select::new(&p.picker)).into_any_element(),
                None => div().into_any_element(),
            }
        };
        let tab_button = |which: SetTab, id: &'static str, icon: &'static str, label: SharedString, cx: &mut Context<Self>| {
            let on = tab == which;
            div()
                .id(id)
                .tab_index(0)
                .focus_visible(ui::focus_frame)
                .h(px(36.))
                .flex_none()
                .px(px(10.))
                .flex()
                .items_center()
                .gap(px(10.))
                .rounded_md()
                .cursor_pointer()
                .when(on, |d| d.bg(rgb(color::select())).text_color(rgb(color::bright())).font_weight(FontWeight::SEMIBOLD))
                .when(!on, |d| d.text_color(rgb(color::text())).hover(|s| s.bg(rgb(color::hover())).text_color(rgb(color::bright()))))
                .child(div().flex_none().text_color(rgb(if on { color::bright() } else { color::muted() })).child(Icon::default().path(icon).small()))
                .child(div().min_w_0().truncate().child(label))
                .on_click(cx.listener(move |s, _, _, cx| {
                    if let Some(st) = s.dialogs.settings.as_mut() {
                        st.tab = which;
                        // Shown on purpose once, not for the next visit (maybe on a stream).
                        st.token_shown = false;
                        st.scroll.set_offset(point(px(0.), px(0.)));
                    }
                    cx.notify();
                }))
        };
        let name = t(match tab {
            SetTab::General => "set.general",
            SetTab::Profile => "set.profile",
            SetTab::Stream => "set.stream",
            SetTab::Watch => "set.watch",
            SetTab::Voice => "set.voice",
            SetTab::Files => "set.files",
            SetTab::Games => "set.games",
            SetTab::Updates => "set.updates",
            SetTab::Remote => "set.remote",
            SetTab::Dev => "set.dev",
        });
        // A setting's name on the left, its list on the right.
        let line = |label: SharedString, el: AnyElement| div().min_h(px(44.)).flex().items_center().gap_4().child(div().flex_1().min_w(px(130.)).text_color(rgb(color::bright())).child(label)).child(div().w(px(320.)).min_w(px(150.)).child(el));
        let page: AnyElement = match tab {
            SetTab::General => div()
                .flex()
                .flex_col()
                .gap_4()
                .child(crate::ui::cap(tu("set.g_look")))
                .child(line(t("set.language"), pick(None, "lang")))
                .child(div().flex().flex_col().gap_2p5().child(div().text_color(rgb(color::bright())).child(t("set.theme"))).child(div().flex().flex_wrap().gap_2().children(crate::theme::THEMES.iter().map(|p| {
                    let (id, on) = (p.id, crate::theme::current_id() == p.id);
                    // The theme itself in small: its background, its accent.
                    div()
                        .id(SharedString::from(format!("theme-{id}")))
                        .keyed()
                        .w(px(84.))
                        .flex()
                        .flex_col()
                        .items_center()
                        .gap_1p5()
                        .cursor_pointer()
                        .child(
                            div()
                                .w(px(76.))
                                .h(px(42.))
                                .rounded_lg()
                                .overflow_hidden()
                                .border_2()
                                .border_color(rgb(if on { color::bright() } else { color::line() }))
                                .flex()
                                .child(div().flex_1().h_full().bg(rgb(p.main)))
                                .child(div().flex_1().h_full().bg(rgb(p.accent))),
                        )
                        .child(div().text_xs().text_center().text_color(rgb(if on { color::bright() } else { color::muted() })).child(t(&format!("theme.{id}"))))
                        .on_click(cx.listener(move |_, _, _, cx| {
                            set_pref(None, "theme", id);
                            crate::theme::set(id);
                            crate::theme::apply(cx);
                            cx.refresh_windows();
                        }))
                }))))
                .child(crate::ui::hr().mx_0())
                .child(crate::ui::cap(tu("set.g_start")))
                .child(toggle("set-autostart", t("set.autostart"), None, crate::autostart::wanted(), cx, |_, v, _| {
                    set_setting("autostart", serde_json::Value::Bool(v));
                    crate::autostart::sync();
                }))
                // Part of the one above, so indented under it and gone with it.
                .when(crate::autostart::wanted(), |d| {
                    d.child(
                        toggle("set-autostart-window", t("set.autostart_window"), Some(t("set.autostart_window_hint")), crate::autostart::opens_window(), cx, |_, v, _| {
                            set_setting("autostart_window", serde_json::Value::Bool(v));
                        })
                        .ml(px(16.)),
                    )
                })
                .child(toggle("set-tray", t("set.tray"), None, tray, cx, |s, v, _| s.set_tray(v)))
                .child(crate::ui::hr().mx_0())
                .child(crate::ui::cap(tu("set.g_seen")))
                .child(toggle("set-idle-status", t("set.idle_status"), Some(t("set.idle_status_hint")), core::idle::status_on(&settings()), cx, |s, v, cx| {
                    set_setting("idle_status", serde_json::Value::Bool(v));
                    s.tick(cx);
                }))
                .child(toggle("set-link-previews", t("set.previews"), Some(t("set.previews_hint")), crate::chat_ui::link_previews(&settings()), cx, |_, v, _| set_setting(crate::chat_ui::PREVIEWS, serde_json::Value::Bool(v))))
                .into_any_element(),
            SetTab::Profile => self.profile_section(cx).into_any_element(),
            SetTab::Dev => div()
                .flex()
                .flex_col()
                .gap_3()
                .child(toggle("set-dev", t("set.dev_mode"), Some(t("set.dev_mode_hint")), dev_mode(), cx, |s, v, _| {
                    set_setting("dev", serde_json::Value::Bool(v));
                    if let Some(st) = s.dialogs.settings.as_mut() {
                        st.send_logs = false;
                    }
                }))
                // The server: in developer mode (or a build with none built in, which needs it).
                .when(dev_mode() || core::built_in().is_none(), |d| {
                    d.child(field(tu("set.server"), Input::new(&st.server).disabled(core::built_in().is_some()).into_any_element())).child(small(match core::built_in() {
                        Some(u) => tf("set.server_fixed", &[("url", &u)]),
                        None => t("set.server_hint"),
                    }))
                })
                .when(dev_mode(), |d| d.child(crate::ui::cap(tu("set.g_logs")).pt_2()).child(self.dev_section(cx)))
                .into_any_element(),
            SetTab::Stream => div()
                .flex()
                .flex_col()
                .gap_3()
                .child(small(t("set.stream_hint")))
                .child(line(t("golive.resolution"), pick(Some("stream"), "res")))
                .child(line(t("golive.fps"), pick(Some("stream"), "fps")))
                .child(line(t("golive.bitrate"), pick(Some("stream"), "kbit")))
                .child(line(t("golive.codec"), pick(Some("stream"), "codec")))
                .child(line(t("set.sound"), pick(Some("stream"), "audio")))
                .child(toggle("set-still", t("set.still"), Some(t("set.still_hint")), crate::still_shared(&settings()), cx, |_, v, _| {
                    set_setting(crate::STILL, serde_json::Value::Bool(v));
                    core::stills::set_allowed(v);
                }))
                .child({
                    // Programs left out of a stream of the whole system's sound.
                    let ex = audio_exclude();
                    let chip = |name: String, i: usize, cx: &mut Context<Self>| {
                        div()
                            .flex()
                            .items_center()
                            .gap_1()
                            .pl_2p5()
                            .pr_1()
                            .py_0p5()
                            .rounded_md()
                            .bg(rgb(color::strong()))
                            .text_color(rgb(color::bright()))
                            .child(name.clone())
                            .child(
                                div()
                                    .id(("ex-del", i))
                                    .keyed()
                                    .cursor_pointer()
                                    .px_1()
                                    .text_color(rgb(color::muted()))
                                    .hover(|d| d.text_color(rgb(color::bright())))
                                    .child("✕")
                                    .on_click(cx.listener(move |_, _, _, cx| {
                                        let list: Vec<String> = audio_exclude().into_iter().filter(|e| !e.eq_ignore_ascii_case(&name)).collect();
                                        set_audio_exclude(&list);
                                        cx.notify();
                                    })),
                            )
                    };
                    let offer: Vec<String> = st.sounding.iter().filter(|p| !ex.iter().any(|e| e.eq_ignore_ascii_case(p))).cloned().collect();
                    div()
                        .flex()
                        .flex_col()
                        .gap_1p5()
                        .child(div().text_xs().font_weight(FontWeight::BOLD).text_color(rgb(color::muted())).child(tu("set.exclude")))
                        .child(small(t("set.exclude_hint")))
                        .child(if ex.is_empty() { div().text_color(rgb(color::muted())).child(t("set.exclude_none")) } else { div().flex().flex_wrap().gap_1p5().children(ex.iter().enumerate().map(|(i, n)| chip(n.clone(), i, cx))) })
                        .when(!offer.is_empty(), |d| {
                            d.child(small(t("set.exclude_add"))).child(div().flex().flex_wrap().gap_1p5().children(offer.into_iter().enumerate().map(|(i, n)| {
                                Button::new(("ex-add", i)).cursor_pointer().small().label(format!("+ {n}")).on_click(cx.listener(move |_, _, _, cx| {
                                    let mut list = audio_exclude();
                                    list.push(n.clone());
                                    set_audio_exclude(&list);
                                    cx.notify();
                                }))
                            })))
                        })
                })
                .into_any_element(),
            SetTab::Watch => div()
                .flex()
                .flex_col()
                .gap_3()
                .child(small(t("set.watch_hint")))
                .child(line(t("set.max_res"), pick(Some("watch"), "res")))
                .child(line(t("set.max_fps"), pick(Some("watch"), "fps")))
                .child(line(t("set.max_kbit"), pick(Some("watch"), "kbit")))
                .child(crate::ui::hr().mx_0())
                // A longer delay against a network that holds streams back (0.5).
                .child(toggle("set-high-latency", t("set.high_latency"), Some(t("set.high_latency_hint")), crate::delay_ui::saved(), cx, |_, v, _| crate::delay_ui::set_saved(v)))
                .into_any_element(),
            SetTab::Voice => {
                let ptt_sounds = settings().get("pttSounds").and_then(|v| v.as_bool()) != Some(false);
                let ptt = pref("voice", "mode") == "ptt";
                let on = core::mic_test_on(&self.core);
                // Two columns side by side, each as wide as the other; one under the other
                // where a list's longest name would not fit.
                let two = |a: AnyElement, b: AnyElement| div().flex().flex_wrap().gap_x_5().gap_y_3().child(div().flex_1().min_w(px(250.)).child(a)).child(div().flex_1().min_w(px(250.)).child(b));
                let group = |title: SharedString| div().pt_1().text_size(px(13.)).font_weight(FontWeight::BOLD).text_color(rgb(color::bright())).child(title);
                let check = |id: &'static str, label: SharedString, key: &'static str, default: bool, cx: &mut Context<Self>| {
                    let checked = settings().get(key).and_then(|v| v.as_bool()).unwrap_or(default);
                    toggle(id, label, None, checked, cx, move |s, v, _| {
                        set_setting(key, serde_json::Value::Bool(v));
                        crate::voice_ui::apply_settings(&s.core);
                    })
                };
                let test = div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .p_3()
                    .rounded_md()
                    .bg(rgb(color::side()))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_3()
                            .child(
                                Button::new("voice-test")
                                    .cursor_pointer()
                                    .when(on, |b| b.primary())
                                    .label(t(if on { "voice.test_stop" } else { "voice.test" }))
                                    .on_click(cx.listener(move |s, _, _, cx| s.set_mic_test(!on, cx))),
                            )
                            .child(div().flex_1().min_w_0().child(small(t("voice.test_hint")))),
                    )
                    .when(!st.status.is_empty(), |d| d.child(div().text_xs().text_color(rgb(0xff8a8f)).child(st.status.clone())))
                    .when(!ptt, |d| d.child(crate::voice_ui::threshold_view(&st.threshold, core::mic_input_db(&self.core))))
                    .when(ptt, |d| d.children(crate::voice_ui::level_meter(core::mic_input_db(&self.core))));
                let mode = div()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .child(field(tu("voice.mode"), pick(Some("voice"), "mode")))
                    .when(ptt, |d| d.child(field(tu("voice.key"), pick(Some("voice"), "key"))).child(small(t("voice.key_hint"))));
                let processing = div()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .child(field(tu("voice.noise"), pick(Some("voice"), "noise")))
                    .when(crate::voice_ui::denoiser_on(&pref("voice", "noise")), |d| d.child(field(tu("voice.dfn"), pick(Some("voice"), "dfn"))))
                    .child(check("set-voice-echo", t("voice.echo"), "voiceEcho", true, cx))
                    .child(check("set-voice-gain", t("voice.gain"), "voiceGain", true, cx));
                let sound = |id: &'static str, label: SharedString, key: &'static str, cx: &mut Context<Self>| {
                    toggle(id, label, None, crate::voice_ui::sound_on(key), cx, move |s, v, _| {
                        crate::voice_ui::set_sound(key, v);
                        crate::voice_ui::apply_settings(&s.core);
                    })
                };
                let sounds_col = div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(sound("set-message-sounds", t("voice.sounds_messages"), "messageSounds", cx))
                    .child(sound("set-voice-sounds", t("voice.sounds"), "voiceSounds", cx))
                    .child(sound("set-stream-sounds", t("voice.sounds_streams"), "streamSounds", cx))
                    .child(check("set-ptt-sounds", t("voice.ptt_sounds"), "pttSounds", ptt_sounds, cx));
                let echo_col = div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(check("set-stream-echo", t("voice.stream_echo"), "voiceStreamEcho", false, cx))
                    .child(small(t("voice.stream_echo_hint")));
                // A crackle heard on one machine (2026-12-05): an output that may help, and a
                // recording of what is played, to find where it comes from (`media::diagrec`).
                let left = media::diagrec::running();
                let diag_status = match (left, media::diagrec::last()) {
                    (Some(s), _) => Some((tf("voice.diag_recording", &[("s", &s.to_string())]).to_string(), false)),
                    (None, Some(Ok(r))) => Some((tf("voice.diag_done", &[("r", &r)]).to_string(), false)),
                    (None, Some(Err(e))) => Some((tf("voice.diag_failed", &[("e", &e)]).to_string(), true)),
                    (None, None) => None,
                };
                let diag_col = div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(check("set-voice-compat", t("voice.compat_output"), "voiceCompatOutput", false, cx))
                    .child(small(t("voice.compat_output_hint")))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_3()
                            .child(Button::new("diag-record").cursor_pointer().small().label(t("voice.diag_record")).disabled(left.is_some()).on_click(cx.listener(|_, _, _, cx| {
                                if let Err(e) = media::diagrec::start(|_| {}) {
                                    eprintln!("diag recording: {e}");
                                }
                                cx.notify();
                            })))
                            .child(div().flex_1().min_w_0().child(small(t("voice.diag_hint")))),
                    )
                    .when_some(diag_status, |d, (text, bad)| d.child(div().text_xs().text_color(rgb(if bad { 0xff8a8f } else { color::muted() })).child(text)));
                div()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .child(small(t("voice.settings_hint")))
                    .child(two(field(tu("voice.mic"), pick(Some("voice"), "mic")).into_any_element(), field(tu("voice.speakers"), pick(Some("voice"), "out")).into_any_element()))
                    .child(test)
                    .child(group(t("voice.group_processing")))
                    .child(two(mode.into_any_element(), processing.into_any_element()))
                    .child(group(t("voice.group_sounds")))
                    .child(two(sounds_col.into_any_element(), echo_col.into_any_element()))
                    .child(group(t("voice.group_diag")))
                    .child(diag_col)
                    .into_any_element()
            }
            SetTab::Remote => self.render_api_settings(cx),
            SetTab::Files => self.files_page(cx),
            SetTab::Games => self.games_page(cx),
            SetTab::Updates => div()
                .flex()
                .flex_col()
                .gap_3()
                .child(div().font_weight(FontWeight::BOLD).text_color(rgb(color::bright())).child(tf("set.version", &[("v", &core::app_version())])))
                .child(toggle("set-auto", t("set.auto_update"), None, auto, cx, |_, v, _| set_setting("autoUpdate", serde_json::Value::Bool(v))))
                // Betas: the next check takes pre-releases too.
                .child(toggle("set-betas", t("set.betas"), Some(t("set.betas_hint")), betas_setting(), cx, |_, v, _| {
                    set_setting("betas", serde_json::Value::Bool(v));
                    *BETAS.lock().unwrap() = Some(v);
                }))
                .child(
                    div()
                        .flex()
                        .gap_2()
                        .child(Button::new("set-check").cursor_pointer().label(t("set.check")).on_click(cx.listener(|s, _, _, cx| s.check_update(cx))))
                        .child(Button::new("set-whatsnew").cursor_pointer().ghost().label(t("set.whats_new")).on_click(cx.listener(|_, _, _, cx| cx.open_url(core::update::RELEASES_PAGE))))
                        .when(st.update.is_some(), |d| d.child(Button::new("set-install").cursor_pointer().primary().label(t("set.install")).on_click(cx.listener(|s, _, _, cx| s.install_update(cx))))),
                )
                .child(small(st.status.clone()))
                .child(crate::ui::hr().mx_0())
                .child(small(t("set.license")))
                .child(div().flex().child(Button::new("set-source").cursor_pointer().ghost().label(t("set.source")).on_click(cx.listener(|_, _, _, cx| cx.open_url(core::update::SOURCE_PAGE)))))
                .into_any_element(),
        };
        div()
            // A click on the card does not reach the dim around it (that closes the dialog).
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .w(px(880.))
            .max_w(relative(0.94))
            .h(px(720.))
            .max_h(relative(0.92))
            .text_size(px(14.))
            .bg(rgb(color::main()))
            .rounded(px(12.))
            .flex()
            .overflow_hidden()
            .child(
                div()
                    .id("set-nav")
                    .w(relative(0.33))
                    .max_w(px(232.))
                    .flex_none()
                    .h_full()
                    .overflow_y_scroll()
                    .bg(rgb(color::side()))
                    .px_3()
                    .py_5()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .child(div().flex_none().whitespace_nowrap().px(px(10.)).pb_3().text_size(px(18.)).font_weight(FontWeight::BOLD).text_color(rgb(color::bright())).child(t("set.title")))
                    .child(tab_button(SetTab::General, "tab-general", "icons/settings.svg", t("set.general"), cx))
                    .child(tab_button(SetTab::Profile, "tab-profile", "icons/user.svg", t("set.profile"), cx))
                    .child(tab_button(SetTab::Files, "tab-files", "icons/file.svg", t("set.files"), cx))
                    .child(tab_button(SetTab::Games, "tab-games", "icons/gamepad-2.svg", t("set.games"), cx))
                    .child(crate::ui::cap(tu("set.g_stream")).flex_none().px(px(10.)).pt_4().pb_1())
                    .child(tab_button(SetTab::Stream, "tab-stream", "icons/screen-share.svg", t("set.stream"), cx))
                    .child(tab_button(SetTab::Watch, "tab-watch", "icons/eye.svg", t("set.watch"), cx))
                    .child(tab_button(SetTab::Voice, "tab-voice", "icons/mic.svg", t("set.voice"), cx))
                    .child(crate::ui::cap("BACKSEAT").flex_none().px(px(10.)).pt_4().pb_1())
                    .child(tab_button(SetTab::Updates, "tab-updates", "icons/refresh-cw.svg", t("set.updates"), cx))
                    .child(tab_button(SetTab::Dev, "tab-dev", "icons/code.svg", t("set.dev"), cx))
                    // On already: its switch and token stay in reach.
                    .when(dev_mode() || crate::api::load().enabled, |d| d.child(tab_button(SetTab::Remote, "tab-remote", "icons/sliders-horizontal.svg", t("set.remote"), cx))),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .pt_5()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .flex_none()
                            .pl_8()
                            .pr_5()
                            .pb_3()
                            .flex()
                            .items_center()
                            .child(div().flex_1().text_size(px(20.)).font_weight(FontWeight::BOLD).text_color(rgb(color::bright())).child(name))
                            .child(
                                div()
                                    .id("set-close")
                                    .keyed()
                                    .size_8()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .rounded_md()
                                    .cursor_pointer()
                                    .bg(rgb(color::select()))
                                    .text_color(rgb(color::bright()))
                                    .hover(|s| s.bg(rgb(color::hover())))
                                    .tooltip(crate::tip::tip(t("set.close")))
                                    .child(Icon::default().path("icons/x.svg").small())
                                    .on_click(cx.listener(|s, _, _, cx| s.close_dialog(cx))),
                            ),
                    )
                    .child(crate::scroll_y(div().id("set-page").overflow_y_scroll().track_scroll(&st.scroll).child(div().pl_8().pr_8().pb_6().child(page)), &st.scroll).flex_1().min_h_0()),
            )
            .into_any_element()
    }

    /// The open dialog over a dimmed window, or nothing.
    pub fn render_dialog(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let card = match self.dialogs.open? {
            Open::GoLive => self.render_golive(cx),
            Open::Rename => self.render_rename(cx),
            Open::TakeOver => self.render_take_over(cx),
            Open::Settings => self.render_settings(cx),
            Open::Security => self.render_security(cx),
        };
        Some(
            div()
                .id("dialog-backdrop")
                .absolute()
                .inset_0()
                .bg(rgba(0x000000b0))
                .flex()
                .items_center()
                .justify_center()
                .occlude()
                // In its own window a click beside the card closes the dialog (on the card it
                // does not); in the main window (the rename) it does nothing, as before.
                // A list open in the card takes that click to close itself only.
                .when(!self.dialog_inline(), |d| {
                    d.on_mouse_down(MouseButton::Left, cx.listener(|s, _, _, cx| {
                        // (Nor one that only brings our window back in front.)
                        if !gpui_kit::component::GlobalState::is_in_deferred_context(cx) && !crate::system::dialog::click_returns() {
                            s.close_dialog(cx);
                        }
                    }))
                })
                .child(card)
                .into_any_element(),
        )
    }
}

/// Tests only.
/// STREAMER_APP_TEST_PREFS_UI="stream.res=1080,watch.kbit=4000,tray=false,...": opens the
/// settings at +2 s and picks each value in its list the way a click does, then closes them.
/// STREAMER_APP_OPEN_GOLIVE="1|start": opens the go-live dialog at +4 s, reports what it shows
/// once the pictures came, and with "start" presses Start streaming.
/// STREAMER_APP_TEST_CHANGE="720p30 4000": 12 s after going live, opens the dialog to change
/// the stream, picks that mode and bitrate and presses Apply.
/// Tests only: STREAMER_APP_TEST_PEEK_CHANGE opens the "Change" dialog each time the running
/// stream changes (by the API too), says what it shows, and closes it.
pub fn test_peek_change(window: &mut Window, cx: &mut Context<Shell>) {
    if std::env::var_os("STREAMER_APP_TEST_PEEK_CHANGE").is_none() {
        return;
    }
    cx.spawn_in(window, async move |this: WeakEntity<Shell>, cx: &mut AsyncWindowContext| {
        let mut last = String::new();
        loop {
            cx.background_executor().timer(Duration::from_millis(500)).await;
            let alive = this.update_in(cx, |s, window, cx| {
                let now = core::live_now(&s.core).map(|l| format!("{l:?}")).unwrap_or_default();
                if now != last {
                    last = now.clone();
                    if !now.is_empty() {
                        s.open_golive(true, window, cx);
                        // Then a window of another height, picked as a click does.
                        if let Some(g) = s.dialogs.golive.as_mut() {
                            g.screen = false;
                            if let Some(w) = g.sources.as_ref().and_then(|x| x.windows.first()).map(|w| w.hwnd) {
                                pick_source(g, w);
                            }
                        }
                        s.golive_fixups();
                        if let Some(g) = s.dialogs.golive.as_ref() {
                            eprintln!("test: change dialog, another window: {}p{}", g.res, g.fps);
                        }
                        s.close_dialog(cx);
                    }
                }
            });
            if alive.is_err() {
                break;
            }
        }
    })
    .detach();
}

pub fn test_dialogs(window: &mut Window, cx: &mut Context<Shell>) {
    let prefs = std::env::var("STREAMER_APP_TEST_PREFS_UI").ok();
    let golive = std::env::var("STREAMER_APP_OPEN_GOLIVE").ok();
    let change = std::env::var("STREAMER_APP_TEST_CHANGE").ok();
    // STREAMER_APP_TEST_SETTINGS=general|stream|watch|updates: the settings open at that tab.
    let show = std::env::var("STREAMER_APP_TEST_SETTINGS").ok();
    // STREAMER_APP_TEST_QUICK_LIVE=<secs>: that long after connecting, the game bar's stream button.
    let quick = std::env::var("STREAMER_APP_TEST_QUICK_LIVE").ok().and_then(|v| v.parse::<u64>().ok());
    // STREAMER_APP_TEST_MARK_GAME=<secs>: that long after connecting, the game bar's "This is a
    // game" (the same call as its click).
    let mark = std::env::var("STREAMER_APP_TEST_MARK_GAME").ok().and_then(|v| v.parse::<u64>().ok());
    // STREAMER_APP_TEST_STATUS_OFF=<secs>: that long after connecting, the settings' "Show what
    // I play" turned off (the same call as its click).
    if let Some(secs) = std::env::var("STREAMER_APP_TEST_STATUS_OFF").ok().and_then(|v| v.parse::<u64>().ok()) {
        cx.spawn(async move |this: WeakEntity<Shell>, cx: &mut AsyncApp| {
            let ex = cx.background_executor().clone();
            for _ in 0..120 {
                if this.update(cx, |s, _| s.snap.connected).unwrap_or(false) {
                    break;
                }
                ex.timer(Duration::from_millis(250)).await;
            }
            ex.timer(Duration::from_secs(secs)).await;
            let _ = this.update(cx, |s, cx| s.set_game_status(false, cx));
        })
        .detach();
    }
    if let Some(secs) = mark {
        cx.spawn(async move |this: WeakEntity<Shell>, cx: &mut AsyncApp| {
            let ex = cx.background_executor().clone();
            for _ in 0..120 {
                if this.update(cx, |s, _| s.snap.connected).unwrap_or(false) {
                    break;
                }
                ex.timer(Duration::from_millis(250)).await;
            }
            ex.timer(Duration::from_secs(secs)).await;
            let _ = this.update(cx, |s, cx| s.mark_game(cx));
        })
        .detach();
    }
    if prefs.is_none() && golive.is_none() && change.is_none() && show.is_none() && quick.is_none() {
        return;
    }
    cx.spawn_in(window, async move |this: WeakEntity<Shell>, cx: &mut AsyncWindowContext| {
        let ex = cx.background_executor().clone();
        ex.timer(Duration::from_secs(2)).await;
        if let Some(p) = prefs {
            let _ = this.update_in(cx, |s, window, cx| {
                s.open_settings(SetTab::Stream, window, cx);
                for item in p.split(',') {
                    let Some((k, v)) = item.split_once('=') else { continue };
                    if k == "tray" {
                        s.set_tray(v != "false");
                        continue;
                    }
                    let (sec, key) = k.split_once('.').map(|(a, b)| (Some(a), b)).unwrap_or((None, k));
                    if !s.pick_pref(sec, key, v, window, cx) {
                        eprintln!("test: settings: no {k}={v} in the lists");
                    }
                }
                s.close_dialog(cx);
            });
            eprintln!("test: settings saved {}", serde_json::Value::Object(settings()));
            let (show, quit) = core::tray_text();
            eprintln!("test: language now {}; tray {show} / {quit}", crate::i18n::current());
        }
        if let Some(tab) = show {
            let tab_name = tab.clone();
            let tab = match tab.as_str() {
                "stream" => SetTab::Stream,
                "watch" => SetTab::Watch,
                "voice" | "voicetest" => SetTab::Voice,
                "updates" => SetTab::Updates,
                "files" => SetTab::Files,
                "games" => SetTab::Games,
                "remote" => SetTab::Remote,
                "profile" => SetTab::Profile,
                "dev" => SetTab::Dev,
                _ => SetTab::General,
            };
            let test = tab_name == "voicetest";
            let _ = this.update_in(cx, |s, window, cx| {
                s.open_settings(tab, window, cx);
                // "voicetest": the microphone test on (a tone with STREAMER_APP_TEST_VOICE).
                if test {
                    s.set_mic_test(true, cx);
                }
            });
            if test {
                for _ in 0..6 {
                    ex.timer(Duration::from_millis(500)).await;
                    let _ = this.update(cx, |s, cx| {
                        eprintln!("test: mic test level {:?}", core::mic_input_db(&s.core).map(|v| v.round()));
                        cx.notify();
                    });
                }
            }
        }
        if let Some(g) = golive {
            // 3 s after start (gates take pictures by that clock);
            // later only if the app is not in a room yet.
            ex.timer(Duration::from_secs(1)).await;
            for _ in 0..40 {
                if this.update(cx, |s, _| s.snap.connected).unwrap_or(false) {
                    break;
                }
                ex.timer(Duration::from_millis(250)).await;
            }
            let _ = this.update_in(cx, |s, window, cx| s.open_golive(false, window, cx));
            ex.timer(Duration::from_millis(2500)).await;
            let _ = this.update(cx, |s, _| {
                if let Some(g) = &s.dialogs.golive {
                    let src = g.sources.as_ref().map(|x| format!("{}/{}", x.monitors.len(), x.windows.len())).unwrap_or_default();
                    eprintln!("test: golive sources {src} pictures {} pick {:?} mode {}p{} kbit {} codec {} audio {} codecs {:?}", g.thumbs.values().filter(|t| t.0.is_some()).count(), g.pick, g.res, g.fps, g.kbit, g.codec, g.audio.key(), g.codecs);
                }
            });
            if g == "start" {
                let _ = this.update(cx, |s, cx| s.golive_start(cx));
            }
        }
        if let Some(q) = quick {
            for _ in 0..120 {
                if this.update(cx, |s, _| s.snap.connected).unwrap_or(false) {
                    break;
                }
                ex.timer(Duration::from_millis(250)).await;
            }
            ex.timer(Duration::from_secs(q)).await;
            let _ = this.update_in(cx, |s, window, cx| s.quick_live(window, cx));
        }
        if let Some(c) = change {
            let (mode, kbit) = c.split_once(' ').unwrap_or((c.as_str(), ""));
            let (res, fps) = mode.split_once('p').unwrap_or(("", ""));
            for _ in 0..80 {
                if this.update(cx, |s, _| s.snap.live.is_some()).unwrap_or(false) {
                    break;
                }
                ex.timer(Duration::from_millis(250)).await;
            }
            ex.timer(Duration::from_secs(12)).await;
            let (res, fps, kbit) = (res.to_string(), fps.to_string(), kbit.parse::<u32>().unwrap_or(0));
            let _ = this.update_in(cx, |s, window, cx| {
                s.open_golive(true, window, cx);
                if let Some(g) = s.dialogs.golive.as_mut() {
                    if let Some(r) = ["720", "1080", "1440"].into_iter().find(|x| *x == res) {
                        g.res = r;
                        g.res_picked = true;
                    }
                    if let Some(f) = ["30", "60"].into_iter().find(|x| *x == fps) {
                        g.fps = f;
                    }
                    if PRESETS.contains(&kbit) {
                        g.kbit = kbit;
                    }
                }
                s.golive_start(cx);
            });
            eprintln!("test: change applied {c}");
        }
    })
    .detach();
}

/// "Get beta versions", read from the state file once (the dialog draws many times a second
/// while a level meter moves), then kept here.
static BETAS: std::sync::Mutex<Option<bool>> = std::sync::Mutex::new(None);

fn betas_setting() -> bool {
    *BETAS.lock().unwrap().get_or_insert_with(core::update_betas)
}

/// Why a profile was not moved, in the person's language.
fn profile_failed(e: &str) -> String {
    use core::profile as p;
    let why = match e {
        p::NOT_A_PROFILE => t("set.profile_not_one"),
        p::NEWER => t("set.profile_newer"),
        p::DAMAGED => t("set.profile_damaged"),
        p::TOO_BIG => t("set.profile_too_big"),
        e => e.to_string().into(),
    };
    tf("set.profile_failed", &[("e", &why)]).to_string()
}
