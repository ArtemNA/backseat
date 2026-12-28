//! Voice chat in the UI beyond the side panel: the voice settings applied to the core, and a
//! member's volume (right click on them in the voice list), kept in the settings (`heard`).

use crate::heard::Heard;
use crate::i18n::{t, tf};
use crate::ui::Keyed as _;
use crate::{color, heard, set_setting, settings, ui, Shell};
use backseat_core as core;
use gpui_kit::component::button::ButtonVariants as _;
use gpui_kit::component::Icon;
use gpui_kit::component::slider::{Slider, SliderEvent, SliderState};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

/// Push-to-talk keys to pick from: Windows virtual-key codes and their names.
pub const PTT_KEYS: [(&str, &str); 10] = [
    ("0x05", "Mouse 4"),
    ("0x06", "Mouse 5"),
    ("0xC0", "` ~"),
    ("0x14", "Caps Lock"),
    ("0x56", "V"),
    ("0x42", "B"),
    ("0x47", "G"),
    ("0xA4", "Left Alt"),
    ("0x7C", "F13"),
    ("0x7D", "F14"),
];

fn voice_pref(key: &str) -> Option<String> {
    settings().get("voice").and_then(|s| s.get(key)).and_then(|v| v.as_str()).map(String::from).filter(|v| !v.is_empty())
}

fn flag(key: &str) -> bool {
    settings().get(key).and_then(|v| v.as_bool()) != Some(false)
}

/// Whether the sounds under `key` are on. Up to 0.6.0-beta.5 "voiceSounds" was the one switch
/// for messages, voice and streams: who turned it off hears none of them until they choose anew.
pub fn sound_on(key: &str) -> bool {
    sound_in(&settings(), key)
}

const SOUNDS: [&str; 3] = ["messageSounds", "voiceSounds", "streamSounds"];

fn sound_in(st: &serde_json::Map<String, serde_json::Value>, key: &str) -> bool {
    let of = |k: &str| st.get(k).and_then(|v| v.as_bool());
    of(key).or_else(|| of("voiceSounds")).unwrap_or(true)
}

/// Turns the sounds under `key` on or off, and those alone.
pub fn set_sound(key: &str, on: bool) {
    for (k, v) in sound_changes(&settings(), key, on) {
        crate::set_setting(k, serde_json::Value::Bool(v));
    }
}

/// What to save for that: every switch, so that none follows "voiceSounds" any more.
fn sound_changes(st: &serde_json::Map<String, serde_json::Value>, key: &str, on: bool) -> [(&'static str, bool); 3] {
    SOUNDS.map(|k| (k, if k == key { on } else { sound_in(st, k) }))
}

/// Whether the saved noise choice means DeepFilterNet: all but "off" and the WebRTC levels.
pub fn denoiser_on(noise: &str) -> bool {
    noise != "off" && !media::voice::WEBRTC_LEVELS.contains(&noise)
}

/// The voice settings as saved, for the core.
pub fn saved() -> core::VoiceSettings {
    let ptt = voice_pref("mode").as_deref() == Some("ptt");
    let key = voice_pref("key").unwrap_or_else(|| PTT_KEYS[0].0.to_string());
    core::VoiceSettings {
        mic: voice_pref("mic"),
        speakers: voice_pref("out"),
        ptt_key: ptt.then(|| i32::from_str_radix(key.trim_start_matches("0x"), 16).ok()).flatten(),
        message_sounds: sound_on("messageSounds"),
        voice_sounds: sound_on("voiceSounds"),
        stream_sounds: sound_on("streamSounds"),
        ptt_sounds: flag("pttSounds"),
        threshold: threshold(),
        // Off unless chosen: the stream's sound stays exactly as without voice chat.
        stream_echo: settings().get("voiceStreamEcho").and_then(|v| v.as_bool()) == Some(true),
        dsp: media::voice::DspConfig {
            echo_cancel: flag("voiceEcho"),
            // A WebRTC level by its name; "off": none; anything else (unset, the former
            // "rnnoise", "deepfilter", a value from another version): DeepFilterNet.
            noise: voice_pref("noise").filter(|v| media::voice::WEBRTC_LEVELS.contains(&v.as_str())),
            auto_gain: flag("voiceGain"),
            deepfilter: denoiser_on(&voice_pref("noise").unwrap_or_default()),
            deepfilter_strength: match voice_pref("dfn").as_deref() {
                Some("strong") => 0,
                Some("soft") => 2,
                _ => 1,
            },
        },
    }
}

/// The lowest end of the threshold slider means "off".
pub const THRESHOLD_OFF: f32 = -80.0;

/// The saved voice activity threshold (dBFS), None for off. New installs start at -50.
pub fn threshold() -> Option<f64> {
    let v = settings().get("voiceThreshold").and_then(|v| v.as_f64()).unwrap_or(-50.0);
    (v > THRESHOLD_OFF as f64).then_some(v)
}

impl Shell {
    /// The threshold slider for the settings, made when they open.
    pub fn threshold_slider(&mut self, window: &mut Window, cx: &mut Context<Self>) -> (Entity<SliderState>, Subscription) {
        let now = threshold().map_or(THRESHOLD_OFF, |v| v as f32);
        let slider = cx.new(|_| SliderState::new().min(THRESHOLD_OFF).max(-20.0).step(1.0).default_value(now));
        let sub = cx.subscribe_in(&slider, window, |this: &mut Shell, _, e: &SliderEvent, _, cx| {
            let (v, done) = match e {
                SliderEvent::Change(v) => (v.start(), false),
                SliderEvent::Release(v) => (v.start(), true),
            };
            set_setting("voiceThreshold", serde_json::json!(v.round()));
            if done {
                apply_settings(&this.core);
            } else {
                // Moving the slider is heard at once, without rewriting everything else.
                let voice = this.core.session.lock().unwrap().clone().and_then(|s| s.voice());
                if let Some(voice) = voice {
                    voice.set_threshold((v > THRESHOLD_OFF).then_some(v as f64));
                }
            }
            cx.notify();
        });
        (slider, sub)
    }
}

/// The threshold row: its value, the slider, and (in voice) the microphone's level now,
/// green where it would open.
pub fn threshold_view(slider: &Entity<SliderState>, level: Option<f64>) -> Div {
    let th = threshold();
    let label = match th {
        Some(v) => tf("voice.threshold_at", &[("db", &format!("{v:.0}"))]),
        None => t("voice.threshold_off"),
    };
    let meter = level.map(|db| {
        let frac = ((db as f32 - THRESHOLD_OFF) / (-20.0 - THRESHOLD_OFF)).clamp(0.0, 1.0);
        let open = th.is_none_or(|t| db >= t);
        div()
            .h(px(6.))
            .w_full()
            .rounded_full()
            .bg(rgb(color::rail()))
            .child(div().h_full().rounded_full().w(relative(frac)).bg(rgb(if open { color::green() } else { 0x6d6f78 })))
    });
    div()
        .flex()
        .flex_col()
        .gap_1p5()
        .child(div().text_xs().font_weight(FontWeight::SEMIBOLD).text_color(rgb(color::muted())).child(label))
        .child(div().cursor_pointer().child(Slider::new(slider)))
        .children(meter)
        .child(div().text_xs().text_color(rgb(color::muted())).child(if level.is_some() { t("voice.threshold_hint") } else { t("voice.threshold_join") }))
}

/// The microphone's level alone (push-to-talk has no threshold to show it against).
pub fn level_meter(level: Option<f64>) -> Option<Div> {
    let db = level?;
    let frac = ((db as f32 - THRESHOLD_OFF) / (-20.0 - THRESHOLD_OFF)).clamp(0.0, 1.0);
    Some(div().h(px(6.)).w_full().rounded_full().bg(rgb(color::rail())).child(div().h_full().rounded_full().w(relative(frac)).bg(rgb(color::green()))))
}

pub fn apply_settings(c: &std::sync::Arc<core::App>) {
    core::refresh_audio_devices();
    // Off unless chosen. Takes effect when the speakers' output
    // is made: at the next start.
    media::playback::set_compatible_output(settings().get("voiceCompatOutput").and_then(|v| v.as_bool()).unwrap_or(false));
    let s = saved();
    eprintln!("voice settings: mic {} speakers {} push-to-talk {:?} sounds {}/{}/{}/{}", if s.mic.is_some() { "chosen" } else { "default" }, if s.speakers.is_some() { "chosen" } else { "default" }, s.ptt_key, s.message_sounds, s.voice_sounds, s.stream_sounds, s.ptt_sounds);
    core::set_voice_settings(c, s);
}

/// Whether member `id` (named `name`) is muted for us: in voice, as the voice has it; out of
/// voice, as saved (applied when we join).
pub(crate) fn muted_here(core: &core::App, room: &str, joined: bool, id: u64, name: &str) -> bool {
    // In voice too what is saved counts: while the voice is being made, its mutes are not
    // set yet (a click there saves, and the voice follows what is saved).
    (joined && core::peer_muted(core, id)) || heard::of(core::devices::heard_as(room, id).as_deref(), name).muted
}

/// The volume (percent) a person's card opens with: in voice with them `now` (0..2), as the voice
/// has it; else the `saved` one (percent), which they get once we are in voice together.
fn card_volume(together: bool, now: f64, saved: Option<f64>) -> f32 {
    if together { (now * 100.0) as f32 } else { saved.unwrap_or(100.0) as f32 }
}

fn as_loud(a: Heard, b: Heard) -> bool {
    (a.volume - b.volume).abs() < 0.5
}

/// Those of `members` who are not heard as they should be: (id, how they are, how they should be).
/// `want`: None for one not known yet (looked at again on the next tick).
fn heard_otherwise(members: &[u64], want: impl Fn(u64) -> Option<Heard>, now: impl Fn(u64) -> Heard) -> Vec<(u64, Heard, Heard)> {
    members.iter().filter_map(|&id| Some((id, now(id), want(id)?))).filter(|(_, now, want)| now.muted != want.muted || !as_loud(*now, *want)).collect()
}

pub struct VoiceMenu {
    pub(crate) id: u64,
    name: String,
    at: Point<Pixels>,
    slider: Entity<SliderState>,
    percent: f32,
    /// The slider is being moved: `percent` is not saved yet.
    held: bool,
    /// The voice's delay by its parts, and the choice about their pictures, unfolded.
    lat_open: bool,
    files_open: bool,
    _sub: Subscription,
}

impl Shell {
    /// Each member in voice is heard as saved for them, or as loud as the slider of their open card
    /// is held. Looked at on every tick, not when the members change: a member may be known by name
    /// or key only later, and our voice made again has the same members and none of their volumes.
    pub fn apply_volumes(&mut self) {
        // Only while we are in voice (the members of a room's voice show without us in it).
        if !self.snap.voice.joined {
            return;
        }
        let held = self.voice_menu.as_ref().filter(|m| m.held).map(|m| (m.id, m.percent as f64));
        let want = |id: u64| {
            let p = self.snap.peers.iter().find(|p| p.id == id && id != self.snap.me)?;
            let saved = heard::of(self.person_key(id).as_deref(), &p.name);
            Some(Heard { volume: held.filter(|h| h.0 == id).map_or(saved.volume, |h| h.1), ..saved })
        };
        let now = |id: u64| Heard { volume: core::peer_volume(&self.core, id) * 100.0, muted: core::peer_muted(&self.core, id) };
        for (id, was, h) in heard_otherwise(&self.snap.voice.members, want, now) {
            if was.muted != h.muted {
                core::set_peer_muted(&self.core, id, h.muted);
            }
            if !as_loud(was, h) {
                core::set_peer_volume(&self.core, id, h.volume / 100.0);
            }
        }
    }

    /// The chat key member `id` of the open room is heard by, where known.
    fn person_key(&self, id: u64) -> Option<String> {
        core::devices::heard_as(&self.snap.room, id)
    }

    /// Whether member `id` is in voice with us in the open room. (Our voice may be in another
    /// room, and the ids there are other people's.)
    fn with_us_in_voice(&self, id: u64) -> bool {
        self.snap.voice.joined && self.snap.voice.members.contains(&id)
    }

    /// Member `id` this loud (percent) at once, if we are in voice together; else the saved volume
    /// does it when we are (`apply_volumes`).
    fn hear_at(&self, id: u64, percent: f32) {
        if self.with_us_in_voice(id) {
            core::set_peer_volume(&self.core, id, percent as f64 / 100.0);
        }
    }

    pub fn open_voice_menu(&mut self, id: u64, name: String, at: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        let percent = card_volume(self.with_us_in_voice(id), core::peer_volume(&self.core, id), Some(heard::of(self.person_key(id).as_deref(), &name).volume));
        let slider = cx.new(|_| SliderState::new().min(0.0).max(200.0).step(5.0).default_value(percent));
        let n = name.clone();
        // Not tied to a window: the menu, and its slider, is drawn in a window of its own
        // (`dialog_window`).
        let _ = window;
        let sub = cx.subscribe(&slider, move |this: &mut Shell, _, e: &SliderEvent, cx| {
            let (v, done) = match e {
                SliderEvent::Change(v) => (v.start(), false),
                SliderEvent::Release(v) => (v.start(), true),
            };
            this.hear_at(id, v);
            if let Some(m) = this.voice_menu.as_mut() {
                m.percent = v;
                m.held = !done;
            }
            if done {
                heard::save_volume(this.person_key(id).as_deref(), &n, v);
            }
            cx.notify();
        });
        self.voice_menu = Some(VoiceMenu { id, name, at, slider, percent, held: false, lat_open: false, files_open: false, _sub: sub });
        cx.notify();
    }

    /// A person's menu, their files: a right for them (by key), or none (ask again).
    /// Off the UI thread: the rights file is written. STREAMER_DEBUG_PERSON_FILES_NOOP: nothing is
    /// kept (the spoiled variant of `person-menu-gate`).
    pub(crate) fn person_files(&mut self, scope: core::file_rights::Scope, right: Option<core::file_rights::Right>, name: String, cx: &mut Context<Self>) {
        if std::env::var_os("STREAMER_DEBUG_PERSON_FILES_NOOP").is_none() {
            core::file_rights::change(scope, right, name);
        }
        cx.notify();
    }

    /// A person's menu, "Direct connection": their private chat opens (its bars tell what
    /// happens), our invite goes.
    pub(crate) fn person_direct(&mut self, id: u64, key: String, window: &mut Window, cx: &mut Context<Self>) {
        self.message_person(id, window, cx);
        self.person_direct_invite(key, cx);
    }

    /// A person's card: who they are, write to them, how loud they are here, their pictures,
    /// a direct connection, and how late their voice comes.
    pub fn render_voice_menu(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        use core::file_rights::{self, Right, Scope};
        let m = self.voice_menu.as_ref()?;
        let close = |this: &mut Shell, cx: &mut Context<Shell>| {
            this.voice_menu = None;
            cx.notify();
        };
        let (id, name) = (m.id, m.name.clone());
        // Their chat key (online here with a chat); a direct connection only from a room, none
        // waiting or being made already.
        let person_key = core::chats::chat_peers(&self.snap.room).into_iter().find(|(p, _, _)| *p == id).map(|(_, k, _)| k);
        let dv = core::dm_direct::view();
        let direct_ok = self.snap.direct.is_none() && self.snap.connected && dv.outgoing.is_none() && !dv.making;
        let peer = self.snap.peers.iter().find(|p| p.id == id);
        let in_voice = self.snap.voice.members.contains(&id);
        let what = peer.map(|p| match (&p.game, p.idle) {
            _ if p.away => t(if p.direct { "room.in_direct" } else { "room.away" }),
            (Some(g), _) => tf("room.playing", &[("game", g)]),
            (None, Some(secs)) => crate::idle_text(secs),
            _ if p.streaming => t("person.live"),
            _ if in_voice => t("person.in_voice"),
            _ => t("person.online"),
        });
        let who = div()
            .flex()
            .items_center()
            .gap_3()
            .px_2()
            .pt_2()
            .pb_2p5()
            .child(crate::with_moon(crate::avatar(&name).size(px(40.)).text_size(px(17.)), peer.and_then(|p| p.idle), color::popup()))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(div().truncate().text_size(px(16.)).font_weight(FontWeight::SEMIBOLD).text_color(rgb(color::bright())).child(name.clone()))
                    .children(what.map(|w| div().truncate().text_xs().text_color(rgb(color::muted())).child(w))),
            );
        // Their chat box focused in the main window (`in_main_window`).
        let write = div().px_2().pb_2().child(
            gpui_kit::component::button::Button::new("voice-write")
                .cursor_pointer()
                .primary()
                .w_full()
                .icon(Icon::default().path("icons/message-square.svg"))
                .label(t("voice.write"))
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.voice_menu = None;
                    cx.notify();
                    this.in_main_window(window, cx, move |s, w, cx| s.message_person(id, w, cx));
                })),
        );
        let changed = (m.percent - 100.0).abs() >= 0.5;
        let reset_name = name.clone();
        let volume = div()
            .flex()
            .flex_col()
            .gap_2()
            .px_2()
            .pt_1()
            .pb_1p5()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .text_size(px(13.))
                    .child(div().flex_1().child(t("person.volume")))
                    .when(changed, |d| {
                        d.child(
                            div()
                                .id("voice-volume-reset")
                                .keyed()
                                .cursor_pointer()
                                .text_xs()
                                .text_color(rgb(color::link()))
                                .hover(|s| s.underline())
                                .child(t("voice.reset"))
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.hear_at(id, 100.0);
                                    heard::save_volume(this.person_key(id).as_deref(), &reset_name, 100.0);
                                    if let Some(m) = this.voice_menu.as_mut() {
                                        m.percent = 100.0;
                                        m.slider.update(cx, |s, cx| s.set_value(100.0, window, cx));
                                    }
                                    cx.notify();
                                })),
                        )
                    })
                    .child(div().font_weight(FontWeight::SEMIBOLD).text_color(rgb(color::bright())).child(format!("{:.0}%", m.percent))),
            )
            .child(div().cursor_pointer().child(Slider::new(&m.slider)));
        // Their sound off for us only; the volume above stays.
        let off = muted_here(&self.core, &self.snap.room, self.snap.voice.joined, id, &name);
        let n = name.clone();
        let mute = ui::item("voice-mute", if off { "icons/volume-x.svg" } else { "icons/volume-2.svg" }, t(if off { "voice.unmute_member" } else { "voice.mute_member" }), None)
            .when(off, |d| d.text_color(rgb(ui::DANGER_TEXT)))
            .on_click(cx.listener(move |this, _, _, cx| {
                let joined = this.snap.voice.joined;
                let on = !muted_here(&this.core, &this.snap.room, joined, id, &n);
                if joined {
                    core::set_peer_muted(&this.core, id, on);
                }
                heard::save_muted(this.person_key(id).as_deref(), &n, on);
                cx.notify();
            }));
        // Their pictures (0.5), on every server: a person is their chat key. Only with their key
        // known (online with a chat).
        let files_open = m.files_open;
        let files = person_key.clone().map(|key| {
            let scope = Scope::Person(key);
            let right = file_rights::get(&scope);
            let now = t(match right {
                None => "files.ask",
                Some(Right::Allow) => "files.allow",
                Some(Right::Deny) => "files.deny",
            });
            let choice = |id: &'static str, key: &str, want: Option<Right>, cx: &mut Context<Self>| {
                let (scope, name) = (scope.clone(), name.clone());
                div().pl(px(26.)).child(ui::radio(id, t(key), right == want).on_click(cx.listener(move |this, _, _, cx| {
                    this.voice_menu = None;
                    this.person_files(scope.clone(), want, name.clone(), cx);
                })))
            };
            div()
                .flex()
                .flex_col()
                .child(ui::item("person-files", "icons/image.svg", t("files.person_pictures"), Some(now)).child(ui::chevron(if files_open { "icons/chevron-up.svg" } else { "icons/chevron-down.svg" })).on_click(cx.listener(|this, _, _, cx| {
                    if let Some(m) = this.voice_menu.as_mut() {
                        m.files_open = !m.files_open;
                    }
                    cx.notify();
                })))
                .when(files_open, |d| {
                    d.child(choice("person-files-ask", "files.ask", None, cx))
                        .child(choice("person-files-allow", "files.allow", Some(Right::Allow), cx))
                        .child(choice("person-files-deny", "files.deny", Some(Right::Deny), cx))
                })
        });
        // Their security code with us (`chat::secret`), and whether it was compared.
        let security = person_key.clone().map(|key| {
            let ok = core::chats::verified(&key);
            let name = name.clone();
            ui::item("person-security", if ok { "icons/shield-check.svg" } else { "icons/shield.svg" }, t("security.button"), Some(t(if ok { "security.compared" } else { "security.not_compared" }))).on_click(cx.listener(move |this, _, window, cx| {
                this.voice_menu = None;
                cx.notify();
                let (key, name) = (key.clone(), name.clone());
                this.in_main_window(window, cx, move |s, _, cx| s.open_security(&key, &name, cx));
            }))
        });
        // A direct connection with them (0.5): as the button in their private chat, which opens
        // with it (its bars say what happens).
        let direct = person_key.filter(|_| direct_ok).map(|key| {
            ui::item("person-direct", "icons/zap.svg", t("dmd.button"), Some(t("person.direct_hint"))).on_click(cx.listener(move |this, _, window, cx| {
                this.voice_menu = None;
                cx.notify();
                let key = key.clone();
                this.in_main_window(window, cx, move |s, w, cx| s.person_direct(id, key, w, cx));
            }))
        });
        // Mouth to ear with them, renewed every 2 s: the whole, and on a click its parts ("?"
        // for one not known yet: their side comes from them, an older version tells nothing).
        let lat_open = m.lat_open;
        let latency = core::peer_latency(&self.core, id).filter(|_| in_voice).map(|l| {
            let ms = |v: Option<f64>| v.map(|v| format!("{v:.0} {}", t("unit.ms"))).unwrap_or_else(|| "?".into());
            let known = l.theirs.is_some() && l.network.is_some();
            let part = |label: SharedString, value: String| div().flex().justify_between().gap_2().pl(px(34.)).pr_2().py(px(2.)).text_xs().child(div().text_color(rgb(color::muted())).child(label)).child(div().child(value));
            div()
                .flex()
                .flex_col()
                .child(ui::hr())
                .child(
                    ui::item("voice-latency", "icons/activity.svg", t("person.latency"), None)
                        .child(div().flex_none().text_size(px(13.)).font_weight(FontWeight::SEMIBOLD).text_color(rgb(color::bright())).child(format!("{} {:.0} {}", if known { "≈" } else { "≥" }, l.total(), t("unit.ms"))))
                        .child(ui::chevron(if lat_open { "icons/chevron-up.svg" } else { "icons/chevron-down.svg" }))
                        .on_click(cx.listener(|this, _, _, cx| {
                            if let Some(m) = this.voice_menu.as_mut() {
                                m.lat_open = !m.lat_open;
                            }
                            cx.notify();
                        })),
                )
                .when(lat_open, |d| {
                    d.child(part(t("lat.theirs"), ms(l.theirs)))
                        .child(part(t("lat.network"), ms(l.network)))
                        .child(part(t("lat.buffer"), ms(Some(l.buffer))))
                        .child(part(t("lat.output"), ms(Some(l.output))))
                })
        });
        let more = files.is_some() || direct.is_some();
        let card = ui::menu("voice-menu", 272.)
            .child(who)
            .child(write)
            // Also for one not in voice yet: set beforehand, it holds once they are.
            .child(volume)
            .child(mute)
            .when(more, |d| d.child(ui::hr()))
            .children(files)
            .children(security)
            .children(direct)
            .children(latency);
        Some(
            ui::backdrop("voice-menu-backdrop")
                .on_mouse_down(MouseButton::Left, cx.listener(move |this, _, _, cx| close(this, cx)))
                .on_mouse_down(MouseButton::Right, cx.listener(move |this, _, _, cx| close(this, cx)))
                .child(ui::at(m.at, card))
                .into_any_element(),
        )
    }
}

/// Tests only: STREAMER_APP_TEST_VOLUME="<name>=<percent>" sets that member's volume the way
/// the slider does once they are in voice, and saves it.
pub fn test_volume(shell: &mut Shell) {
    let Ok(spec) = std::env::var("STREAMER_APP_TEST_VOLUME") else { return };
    let Some((name, pct)) = spec.split_once('=') else { return };
    let Some(p) = shell.snap.peers.iter().find(|p| p.name == name && shell.snap.voice.members.contains(&p.id)) else { return };
    let v: f32 = pct.parse().unwrap_or(100.0);
    if (core::peer_volume(&shell.core, p.id) * 100.0 - v as f64).abs() > 0.5 {
        core::set_peer_volume(&shell.core, p.id, v as f64 / 100.0);
        heard::save_volume(shell.person_key(p.id).as_deref(), name, v);
        eprintln!("test voice: volume of {name} set to {v}%");
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_card_shows_the_saved_volume_until_in_voice_together() {
        assert_eq!(super::card_volume(false, 1.0, Some(40.0)), 40.0);
        assert_eq!(super::card_volume(false, 1.0, None), 100.0);
        // In voice as it is now (a slider being moved is not saved yet).
        assert_eq!(super::card_volume(true, 1.5, Some(40.0)), 150.0);
    }

    /// A friend whose app crashed is back as someone new: in voice before their name is here.
    #[test]
    fn a_volume_waits_for_who_is_not_known_yet() {
        use super::{heard_otherwise, Heard};
        let as_sent = Heard { volume: 100.0, muted: false };
        let quiet = Heard { volume: 40.0, muted: true };
        assert_eq!(heard_otherwise(&[1, 2], |_| None, |_| as_sent), []);
        assert_eq!(heard_otherwise(&[1, 2], |id| (id == 2).then_some(quiet), |_| as_sent), [(2, as_sent, quiet)], "known now, the members the same");
        // (0.4 times 100 is not 40 exactly.)
        assert_eq!(heard_otherwise(&[1, 2], |id| (id == 2).then_some(quiet), |_| Heard { volume: 40.000001, muted: true }), []);
        assert_eq!(heard_otherwise(&[2], |_| Some(quiet), |_| as_sent).len(), 1, "our voice made again, with the same members");
    }

    #[test]
    fn one_sound_switch_does_not_move_the_others() {
        let st = |v: serde_json::Value| v.as_object().unwrap().clone();
        let all = |st: &serde_json::Map<String, serde_json::Value>| super::SOUNDS.map(|k| super::sound_in(st, k));
        assert_eq!(all(&st(serde_json::json!({}))), [true; 3]);
        // The one switch of 0.6.0-beta.5, off: silent as before.
        assert_eq!(all(&st(serde_json::json!({ "voiceSounds": false }))), [false; 3]);
        for before in [serde_json::json!({}), serde_json::json!({ "voiceSounds": false }), serde_json::json!({ "voiceSounds": true })] {
            for (i, key) in super::SOUNDS.into_iter().enumerate() {
                let mut now = st(before.clone());
                let mut expected = all(&now);
                expected[i] = !expected[i];
                for (k, v) in super::sound_changes(&now.clone(), key, expected[i]) {
                    now.insert(k.into(), v.into());
                }
                assert_eq!(all(&now), expected, "{before} {key}");
            }
        }
    }

    #[test]
    fn noise_choice_maps_to_the_denoiser() {
        for v in ["", "rnnoise", "deepfilter", "something-newer"] {
            assert!(super::denoiser_on(v), "{v:?} should mean DeepFilterNet");
        }
        for v in ["off", "low", "moderate", "high", "very-high"] {
            assert!(!super::denoiser_on(v), "{v:?} should not mean DeepFilterNet");
        }
    }
}
