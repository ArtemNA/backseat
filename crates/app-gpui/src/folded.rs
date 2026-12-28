//! What someone nothing speaks for wrote in a room, passed on by another member
//! (`chat::Engine::history_all`): one line in the chat for the messages in a row, until the user
//! looks at them or trusts who wrote them.

use crate::i18n::{t, tf};
use crate::{background, chat_ui::day_of, color, Shell};
use backseat_core::chats::{self, MsgView};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{Icon, Sizable as _};
use gpui_kit::*;

/// How many folded messages of one author and day are in a row from `ix` on.
fn in_a_row(msgs: &[MsgView], ix: usize) -> usize {
    let first = &msgs[ix];
    msgs[ix..].iter().take_while(|m| m.folded && m.author == first.author && day_of(m.ts) == day_of(first.ts)).count()
}

impl Shell {
    /// The line above the folded messages from `ix` on.
    pub(crate) fn folded_line(&self, ix: usize, cx: &mut Context<Self>) -> AnyElement {
        let m = &self.chat.msgs[ix];
        let n = in_a_row(&self.chat.msgs, ix);
        let shown = self.chat.unfolded.contains(&m.author);
        let (author, id) = (m.author.clone(), m.id.clone());
        let text = if n > 1 { tf("chat.folded_many", &[("name", &m.name), ("n", &n)]) } else { tf("chat.folded", &[("name", &m.name)]) };
        let button = |what: &str, label| Button::new(SharedString::from(format!("{what}-{}", m.id))).cursor_pointer().xsmall().ghost().label(label);
        div()
            .id(SharedString::from(format!("folded-{}", m.id)))
            .mx_4()
            .mt_2()
            .px_3()
            .py_1()
            .flex()
            .items_center()
            .gap_2()
            .rounded_md()
            .bg(rgb(color::soft()))
            .text_xs()
            .text_color(rgb(color::muted()))
            .tooltip(crate::tip::tip(t("chat.folded_hint")))
            .child(Icon::default().path("icons/shield.svg").xsmall())
            .child(div().flex_1().min_w_0().child(text))
            .child(button("unfold", t(if shown { "chat.fold" } else { "chat.unfold" })).on_click(cx.listener(move |s, _, _, cx| s.unfold(&author, cx))))
            .child(button("trust-author", t("key.trust")).on_click(cx.listener(move |s, _, _, cx| s.trust_author(id.clone(), cx))))
            .into_any_element()
    }

    /// Shows the folded messages of the author with this key, or hides them again.
    pub(crate) fn unfold(&mut self, author: &str, cx: &mut Context<Self>) {
        let p = &mut self.chat;
        if !p.unfolded.remove(author) {
            p.unfolded.insert(author.into());
            let ids: Vec<String> = p.msgs.iter().filter(|m| m.folded && m.author == author).map(|m| m.id.clone()).collect();
            let room = p.room.clone();
            background::start(cx, "keeping what was looked at", move || chats::looked_at(&room, &ids)).detach();
        }
        p.rows.measure(0..p.msgs.len());
        cx.notify();
    }

    pub(crate) fn trust_author(&mut self, id: String, cx: &mut Context<Self>) {
        let room = self.chat.room.clone();
        background::start(cx, "trusting an author", move || chats::trust_author(&room, &id)).detach();
        cx.notify();
    }
}
