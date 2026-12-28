//! Settings, Profile: "Add a phone": the QR code that the web app on a phone reads to take this
//! profile (`core::add_phone`), the question before it goes, and how far it is.

use crate::i18n::{t, tf};
use crate::{background, color, Shell};
use backseat_core::{
    self as core,
    add_phone::{Adding, Step, GOOD_FOR},
};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::*;
use std::time::{Duration, Instant};

/// A dot of the code, and the white around it in dots (what the standard asks for).
const DOT: f32 = 5.0;
const QUIET: usize = 4;

pub enum Phone {
    /// The room with the phone is being made; the number tells this one from one cancelled.
    Starting(Instant),
    Shown { adding: Adding, dots: Dots, since: Instant },
    Failed(String),
}

/// A QR code: `wide` dots in a row, all rows one after another.
#[derive(Clone)]
pub struct Dots {
    wide: usize,
    dark: Vec<bool>,
}

impl Dots {
    fn of(text: &str) -> Result<Self, String> {
        let code = qrcode::QrCode::with_error_correction_level(text, qrcode::EcLevel::M).map_err(|e| e.to_string())?;
        Ok(Self { wide: code.width(), dark: code.to_colors().iter().map(|c| *c == qrcode::Color::Dark).collect() })
    }

    /// The dark runs: row, from, to. A run is one rectangle: no seams between its dots.
    fn runs(&self) -> Vec<(usize, usize, usize)> {
        let mut out = vec![];
        for (y, row) in self.dark.chunks(self.wide).enumerate() {
            let mut x = 0;
            while x < row.len() {
                let end = row[x..].iter().position(|d| *d != row[x]).map_or(row.len(), |n| x + n);
                if row[x] {
                    out.push((y, x, end));
                }
                x = end;
            }
        }
        out
    }

    fn picture(self) -> impl IntoElement {
        let side = (self.wide + 2 * QUIET) as f32 * DOT;
        canvas(
            |_, _, _| {},
            move |b, _, window, _| {
                // Whole pixels of the screen, whatever its scale: a camera reads sharp edges.
                let s = window.scale_factor();
                let dot = (DOT * s).floor().max(1.0) / s;
                let snap = |v: Pixels| (f32::from(v) * s).round() / s;
                let edge = (side - dot * self.wide as f32) / 2.0;
                let (x0, y0) = (snap(b.origin.x + px(edge)), snap(b.origin.y + px(edge)));
                window.paint_quad(fill(b, rgb(0xffffff)));
                for (y, from, to) in self.runs() {
                    let at = point(px(x0 + from as f32 * dot), px(y0 + y as f32 * dot));
                    window.paint_quad(fill(Bounds::new(at, size(px((to - from) as f32 * dot), px(dot))), rgb(0x000000)));
                }
            },
        )
        .w(px(side))
        .h(px(side))
    }
}

/// What went wrong, in the person's language.
fn failed(why: &str) -> SharedString {
    match why {
        "no-server" => t("phone.no_server").into(),
        "not-allowed" => t("phone.not_allowed").into(),
        "expired" => t("phone.expired").into(),
        "refused" => t("phone.refused").into(),
        "twice" => t("phone.twice").into(),
        "gone" => t("phone.gone").into(),
        "lost" => t("phone.lost").into(),
        e => tf("set.profile_failed", &[("e", &e)]).to_string().into(),
    }
}

impl Shell {
    pub(crate) fn phone_section(&self, cx: &mut Context<Self>) -> Div {
        let Some(st) = self.dialogs.settings.as_ref() else { return div() };
        let text = |s: SharedString| div().text_color(rgb(color::text())).child(s);
        let muted = |s: SharedString| div().text_xs().text_color(rgb(color::muted())).child(s);
        let add = || Button::new("set-phone-add").cursor_pointer().label(t("phone.add")).on_click(cx.listener(|s, _, _, cx| s.phone_add(cx)));
        let cancel = || Button::new("set-phone-cancel").cursor_pointer().ghost().label(t("set.profile_cancel")).on_click(cx.listener(|s, _, _, cx| s.phone_cancel(cx)));
        let col = div().flex().flex_col().items_start().gap_2();
        let Some(phone) = &st.phone else { return col.child(add()).child(muted(t("phone.hint").into())) };
        let (adding, dots, since) = match phone {
            Phone::Starting(_) => return col.child(text(t("phone.starting").into())).child(cancel()),
            Phone::Failed(why) => return col.child(text(failed(why))).child(add()),
            Phone::Shown { adding, dots, since } => (adding, dots, since),
        };
        match adding.step() {
            Step::Waiting => {
                let left = GOOD_FOR.saturating_sub(since.elapsed()).as_secs();
                col.child(text(t("phone.scan").into()))
                    .child(dots.clone().picture())
                    .child(muted(tf("phone.left", &[("time", &format!("{}:{:02}", left / 60, left % 60))]).to_string().into()))
                    .child(div().text_xs().text_color(rgb(0xf0d48a)).child(t("phone.secret")))
                    .child(cancel())
            }
            Step::Asked(name) => {
                let name = if name.trim().is_empty() { t("phone.unnamed").to_string() } else { name };
                col.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_2()
                        .p_3()
                        .rounded_md()
                        .bg(rgb(color::rail()))
                        .child(div().text_color(rgb(color::bright())).child(tf("phone.asked", &[("name", &name)])))
                        .child(
                            div()
                                .flex()
                                .gap_2()
                                .child(Button::new("set-phone-yes").cursor_pointer().danger().label(t("phone.yes")).on_click(cx.listener(|s, _, _, cx| s.phone_answer(true, cx))))
                                .child(Button::new("set-phone-no").cursor_pointer().ghost().label(t("phone.no")).on_click(cx.listener(|s, _, _, cx| s.phone_answer(false, cx)))),
                        ),
                )
            }
            Step::Sending(percent) => col.child(text(tf("phone.sending", &[("percent", &percent)]).to_string().into())),
            Step::Done => col.child(text(t("phone.done").into())).child(add()),
            Step::Failed(why) => col.child(text(failed(&why))).child(add()),
        }
    }

    fn phone_answer(&mut self, yes: bool, cx: &mut Context<Self>) {
        if let Some(Phone::Shown { adding, .. }) = self.dialogs.settings.as_ref().and_then(|s| s.phone.as_ref()) {
            adding.answer(yes);
        }
        cx.notify();
    }

    fn phone_cancel(&mut self, cx: &mut Context<Self>) {
        if let Some(st) = self.dialogs.settings.as_mut() {
            st.phone = None;
        }
        cx.notify();
    }

    /// A new code: its room is made off the UI's thread; then the section follows it until it
    /// is over or the settings close (the code is dropped, and over, with them).
    fn phone_add(&mut self, cx: &mut Context<Self>) {
        let Some(st) = self.dialogs.settings.as_mut() else { return };
        let began = Instant::now();
        st.phone = Some(Phone::Starting(began));
        let history = st.profile_history;
        let app = self.core.clone();
        let task = background::run(cx, "adding a phone", move || {
            let adding = core::add_phone::start(&app, history)?;
            let dots = Dots::of(&adding.text)?;
            Ok((adding, dots))
        });
        cx.spawn(async move |this: WeakEntity<Shell>, cx: &mut AsyncApp| {
            let made = task.await;
            let shown = this.update(cx, |s, cx| {
                let phone = s.dialogs.settings.as_mut().map(|st| &mut st.phone);
                // Cancelled meanwhile, or another one was asked for.
                let Some(phone) = phone.filter(|p| matches!(p, Some(Phone::Starting(at)) if *at == began)) else { return false };
                *phone = Some(match made {
                    Ok((adding, dots)) => Phone::Shown { adding, dots, since: Instant::now() },
                    Err(e) => Phone::Failed(e),
                });
                cx.notify();
                true
            });
            if !shown.unwrap_or(false) {
                return;
            }
            loop {
                cx.background_executor().timer(Duration::from_millis(250)).await;
                let goes_on = this.update(cx, |s, cx| {
                    let Some(Phone::Shown { adding, .. }) = s.dialogs.settings.as_ref().and_then(|st| st.phone.as_ref()) else { return false };
                    cx.notify();
                    !matches!(adding.step(), Step::Done | Step::Failed(_))
                });
                if !goes_on.unwrap_or(false) {
                    return;
                }
            }
        })
        .detach();
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::Dots;

    #[test]
    fn the_runs_are_the_code() {
        let dots = Dots::of("BACKSEAT-ADD:1:AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8:wss://example.com/ws").unwrap();
        assert_eq!(dots.dark.len(), dots.wide * dots.wide);
        let mut again = vec![false; dots.dark.len()];
        for (y, from, to) in dots.runs() {
            assert!(from < to && to <= dots.wide);
            again[y * dots.wide + from..y * dots.wide + to].fill(true);
        }
        assert!(again == dots.dark);
    }
}
