//! Voice chat in the UI beyond the side panel: the voice settings applied to the core, and a
//! member's volume (right click on them in the voice list), kept by name in the settings.

use crate::i18n::{t, tf};
use crate::{color, set_setting, settings, Shell};
use backseat_core as core;
use gpui_kit::component::button::ButtonVariants as _;
use gpui_kit::component::Sizable as _;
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
        event_sounds: flag("voiceSounds"),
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
    eprintln!("voice settings: mic {} speakers {} push-to-talk {:?} sounds {}/{}", if s.mic.is_some() { "chosen" } else { "default" }, if s.speakers.is_some() { "chosen" } else { "default" }, s.ptt_key, s.event_sounds, s.ptt_sounds);
    // A new microphone rejoins the voice, the microphone test starts again: off the UI thread.
    let c = c.clone();
    let _ = core::in_order(move || core::set_voice_settings(&c, s));
}

/// Saved volumes, percent by member name.
pub(crate) fn volumes() -> serde_json::Map<String, serde_json::Value> {
    match settings().get("voiceVolumes") {
        Some(serde_json::Value::Object(m)) => m.clone(),
        _ => Default::default(),
    }
}

pub(crate) fn save_volume(name: &str, percent: f32) {
    let mut m = volumes();
    if (percent - 100.0).abs() < 0.5 {
        m.remove(name);
    } else {
        m.insert(name.into(), serde_json::json!(percent.round()));
    }
    set_setting("voiceVolumes", serde_json::Value::Object(m));
}

/// Members muted here, by name (kept like the volumes). Read from the settings once, then
/// kept here (asked on every refresh tick).
static MUTED: std::sync::Mutex<Option<Vec<String>>> = std::sync::Mutex::new(None);

pub(crate) fn muted_names() -> Vec<String> {
    let mut m = MUTED.lock().unwrap();
    m.get_or_insert_with(|| match settings().get("voiceMuted") {
        Some(serde_json::Value::Array(a)) => a.iter().filter_map(|v| v.as_str().map(String::from)).collect(),
        _ => vec![],
    })
    .clone()
}

pub(crate) fn save_muted(name: &str, on: bool) {
    let mut m = muted_names();
    m.retain(|n| n != name);
    if on {
        m.push(name.to_string());
    }
    *MUTED.lock().unwrap() = Some(m.clone());
    set_setting("voiceMuted", serde_json::Value::Array(m.into_iter().map(serde_json::Value::String).collect()));
}

/// Whether member `id` (named `name`) is muted for us: in voice, as the voice has it; out of
/// voice, as saved (applied when we join).
pub(crate) fn muted_here(core: &core::App, joined: bool, id: u64, name: &str) -> bool {
    // In voice too the saved name counts: while the voice is being made, its mutes are not
    // set yet (a click there saves, and the voice follows the saved names).
    (joined && core::peer_muted(core, id)) || muted_names().iter().any(|n| n == name)
}

pub struct VoiceMenu {
    pub(crate) id: u64,
    name: String,
    at: Point<Pixels>,
    slider: Entity<SliderState>,
    percent: f32,
    _sub: Subscription,
}

impl Shell {
    /// Gives each member in voice the volume saved for their name (when the members change).
    pub fn apply_volumes(&mut self) {
        let members: Vec<u64> = self.snap.voice.members.clone();
        // Mutes on every call: a member known by name only later, or our voice made again
        // with the same members, would else be heard.
        // Only while we are in voice (the members of a room's voice show without us in it):
        // each member muted or not as saved (a change made from another room is followed).
        if self.snap.voice.joined {
            let muted = muted_names();
            for id in &members {
                if *id == self.snap.me {
                    continue;
                }
                let Some(p) = self.snap.peers.iter().find(|p| p.id == *id) else { continue };
                let want = muted.contains(&p.name);
                if core::peer_muted(&self.core, *id) != want {
                    core::set_peer_muted(&self.core, *id, want);
                }
            }
        }
        if members == self.volumes_for {
            return;
        }
        let saved = volumes();
        for id in &members {
            if *id == self.snap.me {
                continue;
            }
            if let Some(p) = self.snap.peers.iter().find(|p| p.id == *id) {
                let v = saved.get(&p.name).and_then(|v| v.as_f64()).unwrap_or(100.0);
                core::set_peer_volume(&self.core, *id, v / 100.0);
            }
        }
        self.volumes_for = members;
    }

    pub fn open_voice_menu(&mut self, id: u64, name: String, at: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        let percent = (core::peer_volume(&self.core, id) * 100.0) as f32;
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
            core::set_peer_volume(&this.core, id, v as f64 / 100.0);
            if let Some(m) = this.voice_menu.as_mut() {
                m.percent = v;
            }
            if done {
                save_volume(&n, v);
            }
            cx.notify();
        });
        self.voice_menu = Some(VoiceMenu { id, name, at, slider, percent, _sub: sub });
        cx.notify();
    }

    /// A person's menu, their files: a right for them (by key), or none (ask again).
    /// Off the UI thread: the rights file is written. STREAMER_DEBUG_PERSON_FILES_NOOP: nothing is
    /// kept (the spoiled variant of `person-menu-gate`).
    pub(crate) fn person_files(&mut self, scope: core::file_rights::Scope, right: Option<core::file_rights::Right>, name: String, cx: &mut Context<Self>) {
        if std::env::var_os("STREAMER_DEBUG_PERSON_FILES_NOOP").is_none() {
            cx.background_executor().spawn(async move { core::file_rights::set(&scope, right, &name) }).detach();
        }
        cx.notify();
    }

    /// A person's menu, "Direct connection": their private chat opens (its bars tell what
    /// happens), our invite goes.
    pub(crate) fn person_direct(&mut self, id: u64, key: String, window: &mut Window, cx: &mut Context<Self>) {
        self.message_person(id, window, cx);
        self.person_direct_invite(key, cx);
    }

    pub fn render_voice_menu(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let m = self.voice_menu.as_ref()?;
        let close = |this: &mut Shell, cx: &mut Context<Shell>| {
            this.voice_menu = None;
            cx.notify();
        };
        let (id, name) = (m.id, m.name.clone());
        // Their chat key (online here with a chat); a direct connection only from a room, none
        // waiting or being made already.
        let person_key = core::chats::chat_peers(&self.snap.room).into_iter().find(|(p, _, _)| *p == id).map(|(_, k, _)| k);
        let pname = name.clone();
        let dv = core::dm_direct::view();
        let direct_ok = self.snap.direct.is_none() && self.snap.connected && dv.outgoing.is_none() && !dv.making;
        Some(
            div()
                .id("voice-menu-backdrop")
                .absolute()
                .inset_0()
                .occlude()
                .on_mouse_down(MouseButton::Left, cx.listener(move |this, _, _, cx| close(this, cx)))
                .on_mouse_down(MouseButton::Right, cx.listener(move |this, _, _, cx| close(this, cx)))
                .child(
                    div()
                        .id("voice-menu")
                        .absolute()
                        .left(m.at.x)
                        .top(m.at.y)
                        .w(px(240.))
                        .p_3()
                        .gap_2()
                        .rounded_lg()
                        .bg(rgb(color::popup()))
                        .border_1()
                        .border_color(rgb(color::line()))
                        .flex()
                        .flex_col()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .child(div().truncate().font_weight(FontWeight::SEMIBOLD).text_color(rgb(color::bright())).child(name.clone()))
                        // Mouth to ear with them, renewed every 2 s, in a box of its own: the
                        // whole first, then its parts ("?" for one not known yet: their side
                        // comes from them, an older version tells nothing).
                        .children(core::peer_latency(&self.core, id).map(|l| {
                            let ms = |v: Option<f64>| v.map(|v| format!("{v:.0} {}", t("unit.ms"))).unwrap_or_else(|| "?".into());
                            let known = l.theirs.is_some() && l.network.is_some();
                            let row = |label: SharedString, value: String, strong: bool| {
                                div()
                                    .flex()
                                    .justify_between()
                                    .gap_2()
                                    .text_xs()
                                    .child(div().text_color(rgb(if strong { color::text() } else { color::muted() })).child(label))
                                    .child(div().when(strong, |d| d.font_weight(FontWeight::BOLD)).text_color(rgb(if strong { color::bright() } else { color::text() })).child(value))
                            };
                            div()
                                .id("voice-latency")
                                .mt_1()
                                .p_2()
                                .rounded_md()
                                .border_1()
                                .border_color(rgb(color::line()))
                                .bg(rgb(color::side()))
                                .flex()
                                .flex_col()
                                .gap_1()
                                .child(row(t("lat.total"), format!("{} {:.0} {}", if known { "≈" } else { "≥" }, l.total(), t("unit.ms")), true))
                                .child(row(t("lat.theirs"), ms(l.theirs), false))
                                .child(row(t("lat.network"), ms(l.network), false))
                                .child(row(t("lat.buffer"), ms(Some(l.buffer)), false))
                                .child(row(t("lat.output"), ms(Some(l.output)), false))
                        }))
                        .child(div().text_xs().font_weight(FontWeight::BOLD).text_color(rgb(color::muted())).child(tf("voice.volume", &[("n", &format!("{:.0}", m.percent))])))
                        .child(div().cursor_pointer().child(Slider::new(&m.slider)))
                        .child({
                            // Their sound off for us only; the volume above stays.
                            let joined = self.snap.voice.joined;
                            let on = muted_here(&self.core, joined, id, &name);
                            let n = name.clone();
                            div()
                                .id("voice-mute")
                                .self_start()
                                .flex()
                                .items_center()
                                .gap_1p5()
                                .px_2()
                                .py_1()
                                .rounded_md()
                                .cursor_pointer()
                                .text_xs()
                                .text_color(rgb(if on { color::live() } else { color::muted() }))
                                .hover(|s| s.bg(rgb(color::hover())))
                                .child({
                                    use gpui_kit::component::Sizable as _;
                                    gpui_kit::component::Icon::default().path(if on { "icons/volume-x.svg" } else { "icons/volume-2.svg" }).small()
                                })
                                .child(t(if on { "voice.unmute_member" } else { "voice.mute_member" }))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    let joined = this.snap.voice.joined;
                                    let on = !muted_here(&this.core, joined, id, &n);
                                    if joined {
                                        core::set_peer_muted(&this.core, id, on);
                                    }
                                    save_muted(&n, on);
                                    cx.notify();
                                }))
                        })
                        .when((m.percent - 100.0).abs() >= 0.5, |d| {
                            d.child(
                                div()
                                    .id("voice-volume-reset")
                                    .self_start()
                                    .px_2()
                                    .py_1()
                                    .rounded_md()
                                    .cursor_pointer()
                                    .text_xs()
                                    .text_color(rgb(color::muted()))
                                    .hover(|s| s.bg(rgb(color::hover())).text_color(rgb(color::bright())))
                                    .child(t("voice.reset"))
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        core::set_peer_volume(&this.core, id, 1.0);
                                        save_volume(&name, 100.0);
                                        if let Some(m) = this.voice_menu.as_mut() {
                                            m.percent = 100.0;
                                            m.slider.update(cx, |s, cx| s.set_value(100.0, window, cx));
                                        }
                                        cx.notify();
                                    })),
                            )
                        })
                        // Their files (0.5): pictures from them come by themselves, or never by
                        // themselves (on every server: a person is their chat key); a second
                        // click takes it back. Only with their key known (online with a chat).
                        .children(person_key.clone().map(|key| {
                            use core::file_rights::{Right::{Allow, Deny}, Scope};
                            let scope = Scope::Person(key);
                            let right = core::file_rights::get(&scope);
                            let row = |id: &'static str, on: bool, label: SharedString| {
                                div()
                                    .id(id)
                                    .px_2()
                                    .py_1()
                                    .rounded_md()
                                    .cursor_pointer()
                                    .text_xs()
                                    .text_color(rgb(if on { color::bright() } else { color::muted() }))
                                    .hover(|s| s.bg(rgb(color::hover())).text_color(rgb(color::bright())))
                                    .child(if on { format!("✓ {label}") } else { label.to_string() })
                            };
                            let set = move |this: &mut Shell, scope: Scope, right: Option<core::file_rights::Right>, name: String, cx: &mut Context<Shell>| {
                                this.voice_menu = None;
                                this.person_files(scope, right, name, cx);
                            };
                            let (s1, s2, n1, n2) = (scope.clone(), scope, pname.clone(), pname.clone());
                            div()
                                .flex()
                                .flex_col()
                                .child(row("person-files-allow", right == Some(Allow), tf("files.person_allow", &[("name", &pname)])).on_click(cx.listener(move |this, _, _, cx| set(this, s1.clone(), (right != Some(Allow)).then_some(Allow), n1.clone(), cx))))
                                .child(row("person-files-deny", right == Some(Deny), tf("files.person_deny", &[("name", &pname)])).on_click(cx.listener(move |this, _, _, cx| set(this, s2.clone(), (right != Some(Deny)).then_some(Deny), n2.clone(), cx))))
                        }))
                        // A direct connection with them (0.5): as the button in their private
                        // chat, which opens with it (its bars say what happens).
                        .children(person_key.clone().filter(|_| direct_ok).map(|key| {
                            gpui_kit::component::button::Button::new("person-direct")
                                .cursor_pointer()
                                .small()
                                .w_full()
                                .icon(gpui_kit::component::Icon::default().path("icons/zap.svg"))
                                .label(t("dmd.button"))
                                .tooltip(t("dmd.button_tip"))
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.voice_menu = None;
                                    cx.notify();
                                    let key = key.clone();
                                    this.in_main_window(window, cx, move |s, w, cx| s.person_direct(id, key, w, cx));
                                }))
                        }))
                        // A private message to them (Home, their chat).
                        .child(
                            gpui_kit::component::button::Button::new("voice-write")
                                .cursor_pointer()
                                .primary()
                                .small()
                                .w_full()
                                .label(t("voice.write"))
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.voice_menu = None;
                                    cx.notify();
                                    // Its chat box focused in the main window (`in_main_window`).
                                    this.in_main_window(window, cx, move |s, w, cx| s.message_person(id, w, cx));
                                })),
                        ),
                )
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
        save_volume(name, v);
        eprintln!("test voice: volume of {name} set to {v}%");
    }
}

#[cfg(test)]
mod tests {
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
