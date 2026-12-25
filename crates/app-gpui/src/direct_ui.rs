//! A direct connection from a private chat (0.5, `core::dm_direct`): the bar at the top with
//! invites to us (Accept / Decline) and ours waiting (Cancel), and what the private chat's
//! button does. The work (making the texts, connecting) runs off the UI thread.

use crate::i18n::{t, tf};
use crate::{color, row, Shell};
use backseat_core as core;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{Disableable as _, Icon, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

/// After this long with no answer, the waiting bar says they may need to update Backseat.
const NO_ANSWER_SECS: u64 = 15;

trait FilterBusy {
    fn filter_busy(self) -> Result<(), String>;
}

impl FilterBusy for Result<(), String> {
    /// "busy" (a step of ours already runs) counts as nothing to report.
    fn filter_busy(self) -> Result<(), String> {
        match self {
            Err(e) if e == core::dm_direct::BUSY => Ok(()),
            r => r,
        }
    }
}

impl Shell {
    /// The bar at the top for each member whose key is not the one known for their name (round 6
    /// of the 0.5 review, the user's call): their chat, files, voice and
    /// stream wait for "Trust".
    pub fn key_bar(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let held = core::chats::held_keys();
        if held.is_empty() {
            return None;
        }
        let mut col = div().flex_none().flex().flex_col();
        for (i, h) in held.into_iter().enumerate() {
            let (r, p, k) = (h.room.clone(), h.peer, h.key.clone());
            let key = h.key;
            let (sname, skey, place) = (h.name.clone(), key.clone(), (r.clone(), p));
            // Which room (the bar shows them all), and the names as cleaned (round 7).
            let room = self.rooms.iter().find(|x| x.room == h.room).map(|x| x.label()).unwrap_or(h.room);
            let text = match &h.shown {
                Some(shown) => tf("key.held_name", &[("name", &h.name), ("shown", shown), ("room", &room)]),
                None if h.uninvited => tf("key.uninvited", &[("name", &h.name), ("room", &room)]),
                None => tf("key.held", &[("name", &h.name), ("room", &room)]),
            };
            col = col.child(
                row()
                    .id(("key-held", i))
                    .px_4()
                    .py_2()
                    .gap_3()
                    .bg(rgb(0x4a2727))
                    .border_b_1()
                    .border_color(rgb(color::line()))
                    .child(div().flex_1().min_w_0().flex().flex_col().child(div().text_color(rgb(color::bright())).font_weight(FontWeight::SEMIBOLD).child(text)).child(div().text_xs().text_color(rgb(color::muted())).child(format!("{} · {}", t(if h.uninvited && h.shown.is_none() { "key.uninvited_hint" } else { "key.held_hint" }), key_tag(&key)))))
                    .child(Button::new(("key-code", i)).cursor_pointer().small().ghost().label(t("security.button")).on_click(cx.listener(move |s, _, _, cx| s.open_security(&skey, &sname, Some(place.clone()), cx))))
                    .child(Button::new(("key-trust", i)).cursor_pointer().small().label(t("key.trust")).on_click(cx.listener(move |_, _, _, cx| {
                        let (r, k) = (r.clone(), k.clone());
                        cx.background_executor().spawn(async move { core::chats::trust_held(&r, p, &k) }).detach();
                        cx.notify();
                    }))),
            );
        }
        Some(col.into_any_element())
    }

    /// The members here who run a version before 0.5 (true) or never said theirs (false), when
    /// the bar about them was not closed: their ids and their names in one line.
    pub fn old_versions(&self) -> Vec<(bool, Vec<u64>, String)> {
        let mut out = vec![];
        for sure in [true, false] {
            let them: Vec<_> = self.snap.peers.iter().filter(|p| !p.me && p.outdated == Some(sure) && !self.old_hidden.contains(&p.id)).collect();
            if !them.is_empty() {
                out.push((sure, them.iter().map(|p| p.id).collect(), them.iter().map(|p| p.name.as_str()).collect::<Vec<_>>().join(", ")));
            }
        }
        out
    }

    /// The bar at the top about them: no chat, voice or stream with them until they update.
    pub fn old_version_bar(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let them = self.old_versions();
        if them.is_empty() {
            return None;
        }
        let mut col = div().flex_none().flex().flex_col();
        for (sure, ids, names) in them {
            let text = if sure { tf("version.old", &[("names", &names)]) } else { tf("version.silent", &[("names", &names)]) };
            col = col.child(
                row()
                    .id(("version-old", sure as usize))
                    .px_4()
                    .py_2()
                    .gap_3()
                    .bg(rgb(0x4a3d27))
                    .border_b_1()
                    .border_color(rgb(color::line()))
                    .child(div().flex_1().min_w_0().flex().flex_col().child(div().text_color(rgb(color::bright())).font_weight(FontWeight::SEMIBOLD).child(text)).child(div().text_xs().text_color(rgb(color::muted())).child(t("version.old_hint"))))
                    .child(Button::new(("version-hide", sure as usize)).cursor_pointer().small().label(t("version.hide")).on_click(cx.listener(move |s, _, _, cx| {
                        s.old_hidden.extend(ids.iter().copied());
                        cx.notify();
                    }))),
            );
        }
        Some(col.into_any_element())
    }

    /// The bar at the top about members with no connection because the relay's traffic is used up;
    /// it goes by itself. Those the bar about versions names are left to it.
    pub fn relay_missed_bar(&self) -> Option<AnyElement> {
        let names: Vec<_> = self.snap.peers.iter().filter(|p| !p.me && p.relay_missed && p.outdated.is_none()).map(|p| p.name.as_str()).collect();
        (!names.is_empty()).then(|| {
            row()
                .flex_none()
                .px_4()
                .py_2()
                .bg(rgb(0x4a3d27))
                .border_b_1()
                .border_color(rgb(color::line()))
                .child(div().flex_1().min_w_0().flex().flex_col().child(div().text_color(rgb(color::bright())).font_weight(FontWeight::SEMIBOLD).child(tf("relay.no_way", &[("names", &names.join(", "))]))).child(div().text_xs().text_color(rgb(color::muted())).child(t("relay.no_way_hint"))))
                .into_any_element()
        })
    }

    /// The bar at the top while an invite waits (ours or theirs), or one is being made.
    pub fn dm_direct_bar(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let v = core::dm_direct::view();
        if v.incoming.is_empty() && v.outgoing.is_none() && !v.making {
            return None;
        }
        let line = |id: SharedString| row().id(id).px_4().py_2().gap_3().bg(rgb(0x27324a)).border_b_1().border_color(rgb(color::line())).child(div().flex_none().text_color(rgb(0x9db8ff)).child(Icon::default().path("icons/zap.svg")));
        let mut col = div().flex_none().flex().flex_col();
        for (i, (id, key, name, _, left)) in v.incoming.into_iter().enumerate() {
            let (a, d) = (id.clone(), id.clone());
            col = col.child(
                line(SharedString::from(format!("dmd-in-{i}")))
                    .child(div().flex_1().min_w_0().flex().flex_col().child(div().text_color(rgb(color::bright())).font_weight(FontWeight::SEMIBOLD).child(tf("dmd.invited", &[("name", &name)]))).child(div().text_xs().text_color(rgb(color::muted())).child(format!("{} · {}", tf("dmd.invited_hint", &[("secs", &left)]), key_tag(&key)))))
                    .child(Button::new(("dmd-accept", i)).cursor_pointer().primary().small().label(t("dmd.accept")).disabled(v.making).on_click(cx.listener(move |s, _, _, cx| s.dm_direct_accept(a.clone(), cx))))
                    .child(Button::new(("dmd-decline", i)).cursor_pointer().small().label(t("dmd.decline")).on_click(cx.listener(move |s, _, _, cx| {
                        let d = d.clone();
                        s.dm_direct_do(move || core::dm_direct::decline(&d), cx)
                    }))),
            );
        }
        if let Some((_, name, waited)) = v.outgoing {
            col = col.child(
                line("dmd-out".into())
                    .child(div().flex_1().min_w_0().flex().flex_col().child(div().text_color(rgb(color::bright())).child(tf("dmd.waiting", &[("name", &name)]))).when(waited >= NO_ANSWER_SECS, |d| d.child(div().text_xs().text_color(rgb(color::muted())).child(tf("dmd.no_answer", &[("name", &name)])))))
                    .child(Button::new("dmd-cancel").cursor_pointer().small().label(t("dmd.cancel")).on_click(cx.listener(|s, _, _, cx| s.dm_direct_do(core::dm_direct::cancel, cx)))),
            );
        } else if v.making {
            col = col.child(line("dmd-making".into()).child(div().flex_1().text_color(rgb(color::text())).child(t("dmd.making"))));
        }
        Some(col.into_any_element())
    }

    /// The private chat open now with someone online here: (room it goes through, their key).
    pub(crate) fn dm_direct_target(&self) -> Option<(String, String)> {
        if self.snap.direct.is_some() || !self.snap.connected {
            return None;
        }
        let conv = self.chat.current();
        let (a, b) = chat::dm_keys(&conv)?;
        let me = core::chats::my_key()?;
        let other = if a == me { b } else { a }.to_string();
        let room = self.chat.via();
        core::chats::chat_peers(&room).iter().any(|(_, k, _)| *k == other).then_some((room, other))
    }

    /// The private chat's "Direct connection": our invite goes (made off the UI thread).
    pub(crate) fn dm_direct_invite(&mut self, cx: &mut Context<Self>) {
        let Some((room, key)) = self.dm_direct_target() else { return };
        self.dm_direct_run(move || core::dm_direct::invite(&room, &key), cx);
    }

    /// A person's menu, "Direct connection": our invite to them through the open room.
    /// STREAMER_DEBUG_PERSON_DIRECT_NOOP: nothing goes (the spoiled variant).
    pub(crate) fn person_direct_invite(&mut self, key: String, cx: &mut Context<Self>) {
        if std::env::var_os("STREAMER_DEBUG_PERSON_DIRECT_NOOP").is_some() {
            return;
        }
        let room = self.snap.room.clone();
        self.dm_direct_run(move || core::dm_direct::invite(&room, &key), cx);
    }

    pub(crate) fn dm_direct_accept(&mut self, id: String, cx: &mut Context<Self>) {
        self.dm_direct_run(move || core::dm_direct::accept(&id), cx);
    }

    /// A quick step (decline, cancel): off the UI thread too (it sends over a chat link).
    fn dm_direct_do(&mut self, f: impl FnOnce() + Send + 'static, cx: &mut Context<Self>) {
        cx.background_executor().spawn(async move { f() }).detach();
        cx.notify();
    }

    /// A step that may fail: its error under the header.
    fn dm_direct_run(&mut self, f: impl FnOnce() -> Result<(), String> + Send + 'static, cx: &mut Context<Self>) {
        let task = cx.background_executor().spawn(async move { f() });
        cx.spawn(async move |this: WeakEntity<Shell>, cx: &mut AsyncApp| {
            // A second click while the first one's step runs ("busy"): nothing to say.
            if let Err(e) = task.await.filter_busy() {
                let _ = this.update(cx, |s, cx| {
                    s.problem(tf("dmd.failed_now", &[("e", &why(&e))]), None);
                    cx.notify();
                });
            }
        })
        .detach();
        cx.notify();
    }

    /// What happened to an invite (declined, expired, busy, failed): said under the header.
    pub(crate) fn dm_direct_news(&mut self) {
        let Some((what, name)) = core::dm_direct::take_news() else { return };
        let text = match what.split_once(':') {
            Some(("failed", e)) => tf("dmd.failed", &[("name", &name), ("e", &why(e))]),
            _ => tf(&format!("dmd.{what}"), &[("name", &name)]),
        };
        self.problem(text, None);
    }
}

/// Why a step of an invite did not go, in the person's language.
fn why(e: &str) -> SharedString {
    use core::dm_direct as d;
    match e {
        d::ALREADY => t("dmd.e_already"),
        d::WAITING => t("dmd.e_waiting"),
        d::OFFLINE | d::NO_CHAT => t("dmd.e_offline"),
        d::GONE | d::TAKEN_BACK => t("dmd.e_gone"),
        d::EXPIRING => t("dmd.e_expiring"),
        d::LEFT => t("dmd.e_left"),
        e => e.to_string().into(),
    }
}

/// A member's key, short (a name is theirs to pick, so two may say the same one): shown with
/// an invite (round 1 of the 0.5 review).
fn key_tag(key: &str) -> String {
    format!("#{}", key.chars().take(16).collect::<String>())
}
