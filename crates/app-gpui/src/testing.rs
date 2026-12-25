//! Test drivers that press the UI's own controls, for the gates. Each is off unless its STREAMER_APP_* variable is set.

use crate::join::{Mode, Role};
use crate::{dialogs, i18n, set_setting, settings, Shell};
use backseat_core as core;
use gpui_kit::*;
use std::sync::mpsc;
use std::time::Duration;

/// STREAMER_APP_TEST_PREFS: JSON merged into the saved settings at start, before anything
/// reads them.
pub fn apply_test_prefs() {
    let Ok(p) = std::env::var("STREAMER_APP_TEST_PREFS") else { return };
    let Ok(serde_json::Value::Object(add)) = serde_json::from_str::<serde_json::Value>(&p) else {
        eprintln!("test: STREAMER_APP_TEST_PREFS is not a JSON object");
        return;
    };
    let _ = settings();
    for (k, v) in add {
        set_setting(&k, v);
    }
}

/// The core runs a closure on the UI thread through this (a video test places the window
/// from there while it toggles fullscreen). Polled every 2 ms, and only in that test.
pub fn on_main(window: &mut Window, cx: &mut Context<Shell>) {
    if std::env::var_os("STREAMER_APP_AUTOWINDOW").is_none() {
        return;
    }
    let (tx, rx) = mpsc::channel::<Box<dyn FnOnce() + Send>>();
    let tx = std::sync::Mutex::new(tx);
    let _ = core::ON_MAIN.set(Box::new(move |f| {
        let _ = tx.lock().unwrap().send(f);
    }));
    cx.spawn_in(window, async move |_, cx: &mut AsyncWindowContext| loop {
        cx.background_executor().timer(Duration::from_millis(2)).await;
        while let Ok(f) = rx.try_recv() {
            f();
        }
    })
    .detach();
}

/// What the window shows (leave gate).
fn layout(s: &Shell) -> String {
    let header = s.snap.title.clone().or_else(|| s.current.as_ref().map(|c| c.label())).unwrap_or_else(|| i18n::t("lobby.title").to_string());
    format!("shell {} join {} rail {} header {} connected {} room {}", !s.join_shown(), s.join_shown(), s.rooms.len(), header, s.snap.connected, s.snap.room)
}

/// STREAMER_APP_TEST_FORM="show" opens the join form; "direct|<pasted>|<name>" opens the
/// direct form on the invited side with that text pasted; "leave|<room code>|" leaves the
/// room it is in, then goes to that room through the rail, reporting each step.
/// (create|... and code|... are in join.rs.)
pub fn test_form_more(window: &mut Window, cx: &mut Context<Shell>) {
    let Ok(spec) = std::env::var("STREAMER_APP_TEST_FORM") else { return };
    let p: Vec<String> = spec.split('|').map(String::from).collect();
    let mode = p.first().cloned().unwrap_or_default();
    if !["show", "direct", "leave"].contains(&mode.as_str()) {
        return;
    }
    let value = p.get(1).cloned().unwrap_or_default();
    let name = p.get(2).cloned().unwrap_or_default();
    cx.spawn_in(window, async move |this: WeakEntity<Shell>, cx: &mut AsyncWindowContext| {
        let ex = cx.background_executor().clone();
        ex.timer(Duration::from_millis(1500)).await;
        match mode.as_str() {
            "show" => {
                let _ = this.update(cx, |s, cx| s.open_join(cx));
            }
            "direct" => {
                let _ = this.update_in(cx, |s, window, cx| {
                    s.join.open = true;
                    s.join.mode = Mode::Direct;
                    s.join.role = Role::Answer;
                    s.reset_direct(window, cx);
                    s.join.incoming.update(cx, |i, cx| i.set_value(value.clone(), window, cx));
                    s.join.name.update(cx, |i, cx| i.set_value(name.clone(), window, cx));
                });
            }
            _ => {
                ex.timer(Duration::from_millis(500)).await;
                let _ = this.update(cx, |s, _| eprintln!("test: before: {}", layout(s)));
                let _ = this.update(cx, |s, cx| s.leave(cx));
                ex.timer(Duration::from_millis(2500)).await;
                let _ = this.update(cx, |s, _| eprintln!("test: after leave: {}", layout(s)));
                let _ = this.update(cx, |s, cx| {
                    if let Some(r) = s.rooms.iter().find(|r| r.room == value).cloned() {
                        s.open_room(r, cx);
                    }
                });
                ex.timer(Duration::from_secs(3)).await;
                let _ = this.update(cx, |s, _| eprintln!("test: after rail click: {}", layout(s)));
            }
        }
    })
    .detach();
}

/// STREAMER_APP_TEST_ROOMS="room B": 5 s after joining goes to room B, 5 s later back to the
/// first room through its button in the rail, 4 s later opens room B's menu.
pub fn test_rooms(window: &mut Window, cx: &mut Context<Shell>) {
    let Ok(other) = std::env::var("STREAMER_APP_TEST_ROOMS") else { return };
    cx.spawn_in(window, async move |this: WeakEntity<Shell>, cx: &mut AsyncWindowContext| {
        let ex = cx.background_executor().clone();
        for _ in 0..80 {
            if this.update(cx, |s, _| s.snap.connected && s.current.is_some()).unwrap_or(false) {
                break;
            }
            ex.timer(Duration::from_millis(250)).await;
        }
        ex.timer(Duration::from_secs(5)).await;
        let first = this.update(cx, |s, _| s.current.clone()).ok().flatten();
        let Some(first) = first else { return };
        let _ = this.update(cx, |s, cx| {
            let mut b = first.clone();
            b.room = other.clone();
            b.title = None;
            s.open_room(b, cx);
        });
        ex.timer(Duration::from_secs(5)).await;
        let _ = this.update(cx, |s, cx| {
            if let Some(r) = s.rooms.iter().find(|r| r.same(&first)).cloned() {
                s.open_room(r, cx);
            }
        });
        ex.timer(Duration::from_secs(4)).await;
        let _ = this.update(cx, |s, cx| {
            if let Some(r) = s.rooms.iter().find(|r| r.room == other).cloned() {
                s.room_menu = Some((r, point(px(60.), px(80.))));
                cx.notify();
            }
        });
        eprintln!("test: rooms done");
    })
    .detach();
}

/// STREAMER_APP_TEST_THUMB_TABS: once in a room, opens the go-live dialog and switches its
/// tabs 6 times as their clicks do, each time with that tab's pictures not taken yet, and
/// prints how long each tab waited for them: "test: tab window pictures in N ms".
pub fn test_thumb_tabs(window: &mut Window, cx: &mut Context<Shell>) {
    if std::env::var_os("STREAMER_APP_TEST_THUMB_TABS").is_none() {
        return;
    }
    cx.spawn_in(window, async move |this: WeakEntity<Shell>, cx: &mut AsyncWindowContext| {
        let ex = cx.background_executor().clone();
        for _ in 0..80 {
            if this.update(cx, |s, _| s.snap.connected).unwrap_or(false) {
                break;
            }
            ex.timer(Duration::from_millis(250)).await;
        }
        let _ = this.update_in(cx, |s, window, cx| s.open_golive(false, window, cx));
        ex.timer(Duration::from_millis(2500)).await;
        for i in 0..6 {
            let screen = i % 2 == 1;
            let _ = this.update(cx, |s, cx| {
                if let Some(g) = s.dialogs.golive.as_mut() {
                    g.thumbs.retain(|k, _| k.0 != screen);
                }
                s.golive_tab(screen, cx);
            });
            let t0 = std::time::Instant::now();
            let mut got = false;
            while t0.elapsed() < Duration::from_secs(5) {
                got = this.update(cx, |s, _| s.dialogs.golive.as_ref().is_some_and(|g| g.thumbs.keys().any(|k| k.0 == screen))).unwrap_or(false);
                if got {
                    break;
                }
                ex.timer(Duration::from_millis(10)).await;
            }
            let tab = if screen { "monitor" } else { "window" };
            if got {
                eprintln!("test: tab {tab} pictures in {} ms", t0.elapsed().as_millis());
            } else {
                eprintln!("test: tab {tab} pictures none in 5 s");
            }
            // Not in step with the 2 s refresh.
            ex.timer(Duration::from_millis(700 + 130 * i as u64)).await;
        }
        eprintln!("test: thumb tabs done");
    })
    .detach();
}

/// STREAMER_APP_UI_STRESS keeps the UI busy while in a room: every 1.5 s the go-live dialog
/// (with its source pictures) opens or closes, and every other time the language changes.
/// "windows" opens the dialog on the program window tab.
pub fn test_ui_stress(window: &mut Window, cx: &mut Context<Shell>) {
    let Ok(v) = std::env::var("STREAMER_APP_UI_STRESS") else { return };
    let windows_tab = v == "windows";
    cx.spawn_in(window, async move |this: WeakEntity<Shell>, cx: &mut AsyncWindowContext| {
        let ex = cx.background_executor().clone();
        let mut n = 0usize;
        loop {
            ex.timer(Duration::from_millis(1500)).await;
            n += 1;
            let alive = this.update_in(cx, |s, window, cx| {
                if !s.snap.connected {
                    return;
                }
                if s.dialogs.open == Some(dialogs::Open::GoLive) {
                    s.close_dialog(cx);
                } else {
                    s.open_golive(false, window, cx);
                    if let Some(g) = s.dialogs.golive.as_mut() {
                        g.screen = !windows_tab;
                    }
                    s.refresh_thumbs(cx);
                }
                if n % 2 == 0 {
                    let (id, _) = i18n::LANGS[(n / 2) % i18n::LANGS.len()];
                    i18n::set_language(id);
                }
                cx.notify();
            });
            if alive.is_err() {
                break;
            }
        }
    })
    .detach();
}

/// STREAMER_APP_TEST_VOICE=<Hz> (with STREAMER_APP_AUTOJOIN): once in the room, presses
/// "Join voice" (a tone instead of the microphone, nothing played; see core::join_voice),
/// turns the microphone off at +8 s and on at +12 s as its button does, and prints once a
/// second who is in voice and who is speaking, by name.
pub fn test_voice(window: &mut Window, cx: &mut Context<Shell>) {
    // STREAMER_APP_TEST_VOICE_NO_JOIN: only the tone, nothing pressed (the voice comes back by
    // itself).
    if std::env::var_os("STREAMER_APP_TEST_VOICE").is_none() || std::env::var_os("STREAMER_APP_TEST_VOICE_NO_JOIN").is_some() {
        return;
    }
    cx.spawn_in(window, async move |this: WeakEntity<Shell>, cx: &mut AsyncWindowContext| {
        let mut joined_at = None::<u32>;
        for tick in 0..60u32 {
            cx.background_executor().timer(Duration::from_secs(1)).await;
            let alive = this.update_in(cx, |s, _, cx| {
                if !s.snap.connected {
                    return;
                }
                let Some(at) = joined_at else {
                    joined_at = Some(tick);
                    eprintln!("test voice: pressing join");
                    s.join_voice(cx);
                    return;
                };
                let since = tick - at;
                // STREAMER_APP_TEST_VOICE_NO_MUTE: leave the microphone alone (a push-to-talk
                // test, whose key window would overlap).
                if (since == 8 || since == 12) && std::env::var_os("STREAMER_APP_TEST_VOICE_NO_MUTE").is_none() {
                    let off = since == 8;
                    core::set_mic_muted(&s.core, off);
                    s.snap.voice = core::voice_view(&s.core);
                    cx.notify();
                    eprintln!("test voice: microphone {}", if off { "off" } else { "on" });
                }
                let v = &s.snap.voice;
                let name = |id: &u64| s.snap.peers.iter().find(|p| p.id == *id).map(|p| p.name.clone()).unwrap_or_else(|| id.to_string());
                let levels: Vec<String> = core::voice_levels(&s.core).iter().map(|(id, db)| format!("{}:{db:.1}", name(id))).collect();
                eprintln!(
                    "test voice: t {since} joined {} members [{}] speaking [{}] muted [{}] deaf [{}] connecting [{}] punching [{}] punched [{}] relayed [{}] talking {} levels [{}]",
                    v.joined,
                    v.members.iter().map(name).collect::<Vec<_>>().join(","),
                    v.speaking.iter().map(name).collect::<Vec<_>>().join(","),
                    v.muted.iter().map(name).collect::<Vec<_>>().join(","),
                    v.deaf.iter().map(name).collect::<Vec<_>>().join(","),
                    v.connecting.iter().map(name).collect::<Vec<_>>().join(","),
                    v.punching.iter().map(name).collect::<Vec<_>>().join(","),
                    v.punched.iter().map(name).collect::<Vec<_>>().join(","),
                    v.relayed.iter().map(name).collect::<Vec<_>>().join(","),
                    v.talking,
                    levels.join(",")
                );
            });
            if alive.is_err() {
                return;
            }
        }
    })
    .detach();
}

/// STREAMER_APP_TEST_UI_ACTIONS (with AUTOJOIN, AUTOLIVE and TEST_VOICE): once in the room and
/// live, runs the slower actions as their buttons do, one after another, so a gate can check
/// that the window keeps answering meanwhile (ui-actions-gate): the go-live dialog, the
/// settings, "hear yourself" on and off, voice join and leave, a search, End live, Leave and
/// the room opened again. Each step: "test: ui action <name>"; at the end "test: ui actions
/// done".
pub fn test_ui_actions(window: &mut Window, cx: &mut Context<Shell>) {
    if std::env::var_os("STREAMER_APP_TEST_UI_ACTIONS").is_none() {
        return;
    }
    cx.spawn_in(window, async move |this: WeakEntity<Shell>, cx: &mut AsyncWindowContext| {
        let ex = cx.background_executor().clone();
        for _ in 0..120 {
            if this.update(cx, |s, _| s.snap.connected && s.snap.live.is_some()).unwrap_or(false) {
                break;
            }
            ex.timer(Duration::from_millis(250)).await;
        }
        ex.timer(Duration::from_secs(3)).await;
        let step = |name: &str| eprintln!("test: ui action {name}");
        step("golive");
        let _ = this.update_in(cx, |s, window, cx| s.open_golive(false, window, cx));
        ex.timer(Duration::from_millis(1500)).await;
        let _ = this.update(cx, |s, cx| s.close_dialog(cx));
        ex.timer(Duration::from_millis(800)).await;
        step("settings");
        let _ = this.update_in(cx, |s, window, cx| s.open_settings(dialogs::SetTab::General, window, cx));
        ex.timer(Duration::from_millis(1500)).await;
        step("mictest on");
        let _ = this.update(cx, |s, cx| s.set_mic_test(true, cx));
        ex.timer(Duration::from_millis(2000)).await;
        step("mictest off");
        let _ = this.update(cx, |s, cx| s.set_mic_test(false, cx));
        ex.timer(Duration::from_millis(1500)).await;
        let _ = this.update(cx, |s, cx| s.close_dialog(cx));
        ex.timer(Duration::from_millis(800)).await;
        step("voice join");
        let _ = this.update(cx, |s, cx| s.join_voice(cx));
        ex.timer(Duration::from_millis(4000)).await;
        step("voice leave");
        let _ = this.update(cx, |s, cx| {
            let c = s.core.clone();
            s.in_order_then_tick(move || core::leave_voice(&c), cx);
        });
        ex.timer(Duration::from_millis(2000)).await;
        step("search");
        // Set from code the box sends no change: the search runs as its change would run it.
        let _ = this.update_in(cx, |s, window, cx| {
            s.search.input.update(cx, |i, cx| i.set_value("hello", window, cx));
            s.run_search(cx);
        });
        ex.timer(Duration::from_millis(300)).await;
        let _ = this.update_in(cx, |s, window, cx| {
            s.search.input.update(cx, |i, cx| i.set_value("hello world", window, cx));
            s.run_search(cx);
        });
        ex.timer(Duration::from_millis(1500)).await;
        step("end live");
        let _ = this.update(cx, |s, cx| {
            let c = s.core.clone();
            s.in_order_then_tick(move || core::end_live_anywhere(&c), cx);
        });
        ex.timer(Duration::from_millis(2000)).await;
        step("leave");
        let room = this.update(cx, |s, cx| {
            let r = s.current.clone();
            s.leave(cx);
            r
        });
        ex.timer(Duration::from_millis(1500)).await;
        if let Ok(Some(r)) = room {
            step("open again");
            let t0 = std::time::Instant::now();
            let _ = this.update(cx, |s, cx| s.open_room_then(r, cx, None));
            let mut ok = false;
            while t0.elapsed() < Duration::from_secs(20) {
                if this.update(cx, |s, _| s.snap.connected).unwrap_or(false) {
                    ok = true;
                    break;
                }
                ex.timer(Duration::from_millis(50)).await;
            }
            eprintln!("test: ui action open again: connected {ok} in {} ms", t0.elapsed().as_millis());
        }
        ex.timer(Duration::from_millis(2000)).await;
        eprintln!("test: ui actions done");
    })
    .detach();
}

/// STREAMER_APP_TEST_SETTINGS_AGAIN: the settings, once closed, open again once, 3 s later
/// (dialog-window-gate: Esc closes them, then a click beside the card is tried).
pub fn test_settings_again(window: &mut Window, cx: &mut Context<Shell>) {
    if std::env::var_os("STREAMER_APP_TEST_SETTINGS_AGAIN").is_none() {
        return;
    }
    cx.spawn_in(window, async move |this: WeakEntity<Shell>, cx: &mut AsyncWindowContext| {
        let ex = cx.background_executor().clone();
        let mut seen = false;
        loop {
            ex.timer(Duration::from_millis(250)).await;
            let Ok(open) = this.update(cx, |s, _| s.dialogs.open == Some(dialogs::Open::Settings)) else { return };
            if open {
                seen = true;
            } else if seen {
                ex.timer(Duration::from_secs(3)).await;
                eprintln!("test: settings open again");
                let _ = this.update_in(cx, |s, window, cx| s.open_settings(dialogs::SetTab::General, window, cx));
                return;
            }
        }
    })
    .detach();
}

/// STREAMER_APP_TEST_TRAY_CLOSE: 4 s after the start the main window goes to the tray and the
/// settings, open since before, close there. Then logs how many times the 1 s loop ran in 3.5 s.
pub fn test_tray_close(window: &mut Window, cx: &mut Context<Shell>) {
    if std::env::var_os("STREAMER_APP_TEST_TRAY_CLOSE").is_none() {
        return;
    }
    cx.spawn_in(window, async move |this: WeakEntity<Shell>, cx: &mut AsyncWindowContext| {
        let ex = cx.background_executor().clone();
        ex.timer(Duration::from_secs(4)).await;
        // With the main window itself, not `update_in` (it may go to another).
        let _ = cx.update(|w, cx| {
            this.update(cx, |s, cx| {
                s.open_settings(crate::dialogs::SetTab::General, w, cx);
                cx.notify();
            })
        });
        ex.timer(Duration::from_millis(400)).await;
        crate::hide_main_window();
        ex.timer(Duration::from_millis(1500)).await;
        let _ = this.update(cx, |s, cx| {
            s.close_dialog(cx);
            cx.notify();
        });
        ex.timer(Duration::from_millis(1500)).await;
        let before = this.update(cx, |s, _| s.ticks).unwrap_or(0);
        ex.timer(Duration::from_millis(3500)).await;
        let after = this.update(cx, |s, _| s.ticks).unwrap_or(0);
        eprintln!("test: tray close: the 1 s loop ran {} times in 3.5 s", after - before);
    })
    .detach();
}

/// STREAMER_APP_TEST_ENTRY="sec|action|arg;;...": at that second after the start "open" (a saved
/// room's code, as its click in the rail), "remove" (from its menu), "rename" (to "Ann2"), "link" (an invite link
/// clicked), "direct" (the card's way without a server), "back" (the form's), "plus" (the rail's). Logs each change
/// of "test: entry: current .. connected .. card .. rail [..] page ..".
pub fn test_entry(window: &mut Window, cx: &mut Context<Shell>) {
    let Ok(script) = std::env::var("STREAMER_APP_TEST_ENTRY") else { return };
    let mut steps: std::collections::VecDeque<(f32, String, String)> = script
        .split(";;")
        .filter_map(|s| {
            let mut p = s.splitn(3, '|');
            Some((p.next()?.parse().ok()?, p.next()?.to_string(), p.next().unwrap_or_default().to_string()))
        })
        .collect();
    cx.spawn_in(window, async move |this: WeakEntity<Shell>, cx: &mut AsyncWindowContext| {
        let (ex, t0, mut said) = (cx.background_executor().clone(), std::time::Instant::now(), String::new());
        loop {
            ex.timer(Duration::from_millis(50)).await;
            while steps.front().is_some_and(|s| s.0 <= t0.elapsed().as_secs_f32()) {
                let (_, action, arg) = steps.pop_front().unwrap();
                eprintln!("test: entry step {action} {arg}");
                let _ = this.update(cx, |s, cx| {
                    let room = s.rooms.iter().find(|r| r.room == arg).cloned();
                    match (action.as_str(), room) {
                        ("open", Some(r)) => s.open_room(r, cx),
                        ("remove", Some(r)) => s.forget_room(&r),
                        ("rename", Some(r)) => s.rename_room(&r, "Ann2", cx),
                        ("link", _) => s.handle_link(&arg, cx),
                        ("direct", _) => {
                            s.open_join(cx);
                            s.set_mode(Mode::Direct, cx);
                        }
                        ("back", _) => s.join_back(cx),
                        ("plus", _) => s.open_join(cx),
                        _ => eprintln!("test: entry cannot {action} {arg}"),
                    }
                });
            }
            let Ok(line) = this.update(cx, |s, _| {
                let page = match s.join.mode {
                    _ if !s.join_shown() => "-",
                    _ if s.first_page() => "first",
                    Mode::Create => "create",
                    Mode::Code if s.join.invited => "invited",
                    Mode::Code => "code",
                    Mode::Direct => "direct",
                };
                let rail: Vec<&str> = s.rooms.iter().map(|r| r.room.as_str()).collect();
                let at = |r: Option<&crate::Room>| r.map_or("-".to_string(), |r| r.room.clone());
                format!("current {} connected {} card {} rail [{}] page {page}", at(s.current.as_ref()), s.snap.connected && !s.joining, at(s.failed.as_ref().map(|f| &f.room)), rail.join(" "))
            }) else { return };
            if line != said {
                eprintln!("test: entry: {line}");
                said = line;
            }
        }
    })
    .detach();
}

/// STREAMER_APP_TEST_CHAT_ONLY: once a watched stream shows (stream-first), 6 s later the "Chat
/// only" tab (as its click), 5 s later back to the stream (as the bar's click). Each logged
/// ("test: chat only on" / "off"), and 4 s after each the state: "test: chat only state <on|off>:
/// stream_first .. hidden .. watching .. rx .. muted ..".
pub fn test_chat_only(window: &mut Window, cx: &mut Context<Shell>) {
    if std::env::var_os("STREAMER_APP_TEST_CHAT_ONLY").is_none() {
        return;
    }
    cx.spawn_in(window, async move |this: WeakEntity<Shell>, cx: &mut AsyncWindowContext| {
        let ex = cx.background_executor().clone();
        for _ in 0..240 {
            if this.update(cx, |s, _| s.stream_first() && s.snap.watches.iter().any(|w| w.embedded)).unwrap_or(false) {
                break;
            }
            ex.timer(Duration::from_millis(250)).await;
        }
        ex.timer(Duration::from_secs(6)).await;
        for on in [true, false] {
            let tag = if on { "on" } else { "off" };
            let _ = this.update(cx, |s, cx| {
                s.set_chat_only(on, cx);
                eprintln!("test: chat only {tag}");
            });
            ex.timer(Duration::from_secs(4)).await;
            let _ = this.update(cx, |s, _| {
                let w = s.snap.watches.first();
                eprintln!(
                    "test: chat only state {tag}: stream_first {} hidden {} watching {} rx {:.0} muted {}",
                    s.stream_first(),
                    s.room.videos_hidden,
                    s.snap.watches.len(),
                    w.map(|w| w.received_fps).unwrap_or(0.),
                    w.map(|w| w.muted).unwrap_or(true)
                );
            });
            ex.timer(Duration::from_secs(1)).await;
        }
    })
    .detach();
}

/// STREAMER_APP_TEST_WATCH_UI: once a watched stream shows (stream-first), 12 s later: the
/// people column on, the history on (the people go), the people on again (the history goes),
/// each logged as "test: watch ui <step>: people <shown> history <on>", 2 s apart; then the
/// room's menu opens for 6 s ("test: watch ui menu open" / "closed").
pub fn test_watch_ui(window: &mut Window, cx: &mut Context<Shell>) {
    if std::env::var_os("STREAMER_APP_TEST_WATCH_UI").is_none() {
        return;
    }
    cx.spawn_in(window, async move |this: WeakEntity<Shell>, cx: &mut AsyncWindowContext| {
        let ex = cx.background_executor().clone();
        for _ in 0..240 {
            if this.update(cx, |s, _| s.stream_first() && s.snap.watches.iter().any(|w| w.embedded)).unwrap_or(false) {
                break;
            }
            ex.timer(Duration::from_millis(250)).await;
        }
        ex.timer(Duration::from_secs(12)).await;
        let say = |s: &Shell, step: &str| eprintln!("test: watch ui {step}: people {} history {}", s.people_shown(), s.layout.history);
        let _ = this.update(cx, |s, _| say(s, "start"));
        for (step, people) in [("people", true), ("history", false), ("people again", true)] {
            let _ = this.update(cx, |s, cx| {
                if people {
                    s.toggle_people_for_test(cx);
                } else {
                    s.set_history(true, cx);
                }
                say(s, step);
            });
            ex.timer(Duration::from_secs(2)).await;
        }
        let _ = this.update(cx, |s, cx| {
            let room = s.snap.room.clone();
            if let Some(r) = s.rooms.iter().find(|r| r.room == room).cloned() {
                s.room_menu = Some((r, point(px(60.), px(80.))));
                eprintln!("test: watch ui menu open");
                cx.notify();
            }
        });
        ex.timer(Duration::from_secs(6)).await;
        // Its "Rename", clicked in the menu's window: the field must have the keyboard in the
        // main window.
        let _ = this.update(cx, |s, cx| s.test_rename_in_menu_window(cx));
        ex.timer(Duration::from_millis(1500)).await;
        let _ = this.update_in(cx, |s, window, cx| {
            eprintln!("test: watch ui rename field focused {:?}", s.rename_focused(window, cx));
            s.close_dialog(cx);
            s.close_menus(cx);
            eprintln!("test: watch ui menu closed");
        });
        // The game's sharing menu (opens up from the bar at the bottom left, wider than the
        // side panel): over the video too.
        ex.timer(Duration::from_secs(4)).await;
        let _ = this.update(cx, |s, cx| {
            s.game_menu = Some(point(px(150.), px(700.)));
            eprintln!("test: watch ui game menu open");
            cx.notify();
        });
        ex.timer(Duration::from_secs(5)).await;
        let _ = this.update(cx, |s, cx| {
            s.close_menus(cx);
            eprintln!("test: watch ui game menu closed");
        });
        // Our name at the bottom, clicked (last: the dialog hides the video the steps above
        // look at): the same rename, for the open room, keyboard in it.
        ex.timer(Duration::from_secs(3)).await;
        let _ = this.update_in(cx, |s, window, cx| {
            s.dialogs.rename = None;
            s.rename_me(window, cx);
            let open = matches!(s.dialogs.open, Some(crate::dialogs::Open::Rename));
            let room = s.dialogs.rename.as_ref().map(|(r, _)| r.room.clone()).unwrap_or_default();
            eprintln!("test: watch ui name click rename {} focused {:?}", if open && room == s.snap.room && !room.is_empty() { "open room" } else { "none" }, s.rename_focused(window, cx));
        });
        ex.timer(Duration::from_millis(800)).await;
        let _ = this.update(cx, |s, cx| s.close_dialog(cx));
    })
    .detach();
}

/// STREAMER_APP_TEST_THEATER_DM: once watching, a private chat with the streamer opened, then
/// theater on 1 s later (its chat must go back to the room's); 35 s later the private chat
/// opened again in theater: "test: theater dm kept <bool>" 2 s after (it must stay).
/// STREAMER_APP_TEST_DM_DIRECT: a direct connection from a private chat, as clicked:
/// "invite:<name>@<s>" opens the private chat with <name> <s> s after start and presses its
/// "Direct connection"; "accept" presses "Accept" on the first invite that shows (after 2 s);
/// "decline" presses "Decline"; "menu:<name>@<s>" presses "Direct connection" in <name>'s menu; "invite:<name>@<s>+accept" both; ",leave@<s>" (after either) leaves the direct connection <s> s
/// after it connected. Each second, when it changed: "test: dmd direct <state> room <room>
/// background [..] out <name|-> in <n> bar <bool> button <bool> peers [name:away:direct ...]".
pub fn test_dm_direct(window: &mut Window, cx: &mut Context<Shell>) {
    let Ok(spec) = std::env::var("STREAMER_APP_TEST_DM_DIRECT") else { return };
    let mut leave_after: Option<u64> = None;
    let mut step = spec.clone();
    if let Some((a, b)) = spec.split_once(",leave@") {
        step = a.to_string();
        leave_after = b.parse().ok();
    }
    // "invite:<name>@<s>+accept": invites and also accepts an invite that comes (crossed).
    let mut accepts = step == "accept";
    if let Some(a) = step.strip_suffix("+accept") {
        step = a.to_string();
        accepts = true;
    }
    cx.spawn_in(window, async move |this: WeakEntity<Shell>, cx: &mut AsyncWindowContext| {
        let ex = cx.background_executor().clone();
        let start = std::time::Instant::now();
        let (mut invited, mut answered, mut left) = (false, false, false);
        let mut connected_at: Option<std::time::Instant> = None;
        let mut seen_at: Option<std::time::Instant> = None;
        let mut last = String::new();
        for _ in 0..600 {
            ex.timer(Duration::from_millis(250)).await;
            let r = this.update_in(cx, |s, window, cx| {
                let v = core::dm_direct::view();
                if let Some(x) = step.strip_prefix("invite:") {
                    let (name, at) = x.split_once('@').unwrap_or((x, "10"));
                    let at: u64 = at.parse().unwrap_or(10);
                    // The person's private chat 6 s before, then its button at <s> once that chat
                    // is the one on screen.
                    if !invited && start.elapsed().as_secs() >= at.saturating_sub(6) {
                        let target = s.dm_direct_target();
                        let theirs = target.as_ref().is_some_and(|(_, k)| core::chats::name_of(k).as_deref() == Some(name));
                        if theirs && start.elapsed().as_secs() >= at {
                            eprintln!("test: dmd pressing Direct connection");
                            s.dm_direct_invite(cx);
                            invited = true;
                        } else if !theirs {
                            if let Some(id) = s.snap.peers.iter().find(|p| p.name == name && !p.me).map(|p| p.id) {
                                s.message_person(id, window, cx);
                            }
                        }
                    }
                }
                // "menu:<name>@<s>": the person's menu, its "Direct connection" (0.5).
                if let Some(x) = step.strip_prefix("menu:") {
                    let (name, at) = x.split_once('@').unwrap_or((x, "10"));
                    if !invited && start.elapsed().as_secs() >= at.parse().unwrap_or(10) {
                        let id = s.snap.peers.iter().find(|p| p.name == name && !p.me).map(|p| p.id);
                        let key = id.and_then(|id| core::chats::chat_peers(&s.snap.room).into_iter().find(|(p, _, _)| *p == id).map(|(_, k, _)| k));
                        if let (Some(id), Some(key)) = (id, key) {
                            eprintln!("test: dmd pressing Direct connection in the person's menu");
                            s.person_direct(id, key, window, cx);
                            invited = true;
                        }
                    }
                }
                // An invite on the bar 2 s (as a person reads it) before Accept or Decline.
                if v.incoming.is_empty() {
                    seen_at = None;
                } else {
                    seen_at.get_or_insert_with(std::time::Instant::now);
                }
                if !answered && seen_at.is_some_and(|t| t.elapsed() >= Duration::from_secs(2)) {
                    if let Some((id, ..)) = v.incoming.first().cloned() {
                        if accepts {
                            eprintln!("test: dmd pressing Accept");
                            s.dm_direct_accept(id, cx);
                            answered = true;
                        } else if step == "decline" {
                            eprintln!("test: dmd pressing Decline");
                            core::dm_direct::decline(&id);
                            answered = true;
                        }
                    }
                }
                if s.snap.direct == Some("connected") {
                    connected_at.get_or_insert_with(std::time::Instant::now);
                }
                if let (Some(after), Some(t), false) = (leave_after, connected_at, left) {
                    if t.elapsed().as_secs() >= after {
                        eprintln!("test: dmd leaving the direct connection");
                        core::leave(&s.core);
                        left = true;
                    }
                }
                let peers: Vec<String> = s.snap.peers.iter().filter(|p| !p.me).map(|p| format!("{}:{}:{}", p.name, p.away, p.direct)).collect();
                let line = format!(
                    "direct {} room {} background [{}] out {} in {} bar {} button {} peers [{}]",
                    s.snap.direct.unwrap_or("-"),
                    if s.snap.connected { s.snap.room.as_str() } else { "-" },
                    s.snap.background.join(" "),
                    v.outgoing.as_ref().map_or("-".to_string(), |o| o.1.clone()),
                    v.incoming.len(),
                    s.dm_direct_bar(cx).is_some(),
                    s.dm_direct_target().is_some(),
                    peers.join(" ")
                );
                if line != last {
                    eprintln!("test: dmd {line}");
                    last = line;
                }
            });
            if r.is_err() {
                return;
            }
        }
    })
    .detach();
}

pub fn test_theater_dm(window: &mut Window, cx: &mut Context<Shell>) {
    if std::env::var_os("STREAMER_APP_TEST_THEATER_DM").is_none() {
        return;
    }
    cx.spawn_in(window, async move |this: WeakEntity<Shell>, cx: &mut AsyncWindowContext| {
        let ex = cx.background_executor().clone();
        let mut who = None;
        for _ in 0..240 {
            who = this.update(cx, |s, _| s.snap.watches.iter().find(|w| w.embedded).map(|w| w.streamer)).ok().flatten();
            if who.is_some() {
                break;
            }
            ex.timer(Duration::from_millis(250)).await;
        }
        let Some(id) = who else { return };
        let _ = this.update_in(cx, |s, window, cx| s.message_person(id, window, cx));
        // Once that chat is on screen (opening it drops what was attached before): its key read.
        for _ in 0..50 {
            ex.timer(Duration::from_millis(100)).await;
            if this.update(cx, |s, _| s.chat.conv.is_some() && s.chat.shown_key_is_current()).unwrap_or(false) {
                break;
            }
        }
        ex.timer(Duration::from_millis(200)).await;
        let _ = this.update_in(cx, |s, window, cx| {
            // STREAMER_APP_TEST_THEATER_DRAFT: something typed there first (it must stay there).
            if std::env::var_os("STREAMER_APP_TEST_THEATER_DRAFT").is_some() {
                s.chat.input.update(cx, |i, cx| i.set_value("private draft", window, cx));
            }
            // STREAMER_APP_TEST_THEATER_PENDING: a file attached there, nothing typed.
            if let Some(f) = std::env::var_os("STREAMER_APP_TEST_THEATER_PENDING") {
                s.chat.pending.push(std::path::PathBuf::from(f));
            }
        });
        ex.timer(Duration::from_secs(1)).await;
        let _ = this.update(cx, |s, cx| {
            eprintln!("test: theater dm before theater: home {} conv {:?}", s.chat.home, s.chat.conv);
            s.set_theater(true, cx);
        });
        // After the gate's messages (22-24 s into the streamer's run) have shown and gone.
        ex.timer(Duration::from_secs(3)).await;
        let _ = this.update(cx, |s, _| eprintln!("test: theater dm after theater on: private {}", s.chat.conv.is_some()));
        if std::env::var_os("STREAMER_APP_TEST_THEATER_DRAFT").is_some() || std::env::var_os("STREAMER_APP_TEST_THEATER_PENDING").is_some() {
            let _ = this.update(cx, |s, _| eprintln!("test: theater dm still attached {}", s.chat.pending.len()));
            return;
        }
        ex.timer(Duration::from_secs(32)).await;
        let _ = this.update_in(cx, |s, window, cx| s.message_person(id, window, cx));
        ex.timer(Duration::from_secs(2)).await;
        let _ = this.update(cx, |s, _| eprintln!("test: theater dm kept {} (theater {})", s.chat.conv.is_some(), s.layout.theater));
    })
    .detach();
}
