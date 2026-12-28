//! Colour themes: the palettes the UI draws with, picked in the settings ("theme": dusk,
//! the default, slate, graphite, mocha, or discord, the look before 0.3). `color::*` reads the
//! current one at each draw, so a change shows at the next frame; the components' theme
//! (buttons, fields, lists) follows in `apply`.

use gpui_kit::component::Theme;
use gpui_kit::*;
use std::sync::atomic::{AtomicUsize, Ordering};

#[derive(Clone, Copy)]
pub struct Palette {
    pub id: &'static str,
    /// The rail of rooms, the darkest.
    pub rail: u32,
    /// Side panels.
    pub side: u32,
    /// The main area.
    pub main: u32,
    /// Bars under the side panel (our name, voice).
    pub bar: u32,
    /// A row under the pointer.
    pub hover: u32,
    /// A softer hover (a message row).
    pub soft: u32,
    /// The chosen row.
    pub select: u32,
    pub line: u32,
    /// A stronger line (a splitter, a handle).
    pub strong: u32,
    /// Fields: the chat box, inputs.
    pub input: u32,
    /// Code blocks.
    pub code: u32,
    /// Menus and popups.
    pub popup: u32,
    pub text: u32,
    pub muted: u32,
    pub quiet: u32,
    pub bright: u32,
    pub accent: u32,
    pub accent_hover: u32,
    /// Text on the accent.
    pub on_accent: u32,
    pub link: u32,
    pub live: u32,
    pub green: u32,
    pub punching: u32,
}

pub const THEMES: [Palette; 5] = [
    // Neutral grey, a tone lighter than the mock-up, with teal.
    Palette { id: "dusk", rail: 0x16171f, side: 0x1c1d27, main: 0x22232f, bar: 0x191a22, hover: 0x2a2b38, soft: 0x262733, select: 0x343546, line: 0x30313f, strong: 0x434456, input: 0x2b2c3a, code: 0x191a23, popup: 0x121319, text: 0xd9dbe6, muted: 0x9c9eb3, quiet: 0x82849a, bright: 0xf3f4fa, accent: 0x7b6cf0, accent_hover: 0x8b7cf6, on_accent: 0xffffff, link: 0xa99dff, live: 0xf0596b, green: 0x4cc38a, punching: 0xf0b232 },
    Palette { id: "slate", rail: 0x141a22, side: 0x1a212b, main: 0x1f2732, bar: 0x171d26, hover: 0x26303c, soft: 0x222b36, select: 0x2d3947, line: 0x2c3644, strong: 0x3d4a5a, input: 0x27313d, code: 0x161c24, popup: 0x10151c, text: 0xd3dae3, muted: 0x97a3b4, quiet: 0x7d8899, bright: 0xf1f4f8, accent: 0x5b7cf0, accent_hover: 0x6c8cff, on_accent: 0xffffff, link: 0x8fa8ff, live: 0xef5a5a, green: 0x4cc38a, punching: 0xf0b232 },
    Palette { id: "graphite", rail: 0x1b1d21, side: 0x222428, main: 0x292b30, bar: 0x1e2024, hover: 0x32353b, soft: 0x2c2f34, select: 0x3a3e45, line: 0x34373d, strong: 0x474b53, input: 0x32353b, code: 0x1e2024, popup: 0x16181b, text: 0xd9dce1, muted: 0xa0a5ad, quiet: 0x858a93, bright: 0xf3f5f7, accent: 0x3fa89e, accent_hover: 0x4fb8ae, on_accent: 0x111111, link: 0x6fd0c6, live: 0xe5534b, green: 0x4cc38a, punching: 0xf0b232 },
    Palette { id: "mocha", rail: 0x191614, side: 0x211d1a, main: 0x282320, bar: 0x1d1917, hover: 0x312b27, soft: 0x2c2723, select: 0x3a332e, line: 0x3a332e, strong: 0x4d443d, input: 0x332d28, code: 0x1c1916, popup: 0x151210, text: 0xe2d9d0, muted: 0xae9f91, quiet: 0x918374, bright: 0xf7f0e8, accent: 0xc9773b, accent_hover: 0xd9884a, on_accent: 0x111111, link: 0xf0a96e, live: 0xe5534b, green: 0x7cc26e, punching: 0xf0b232 },
    // The look before themes.
    Palette { id: "discord", rail: 0x1e1f22, side: 0x2b2d31, main: 0x313338, bar: 0x232428, hover: 0x35373c, soft: 0x2e3035, select: 0x404249, line: 0x1f2023, strong: 0x4e5058, input: 0x383a40, code: 0x1e1f22, popup: 0x111214, text: 0xdbdee1, muted: 0xb5bac1, quiet: 0x80848e, bright: 0xf2f3f5, accent: 0x5865f2, accent_hover: 0x6a76f4, on_accent: 0xffffff, link: 0x00a8fc, live: 0xed4245, green: 0x23a55a, punching: 0xf0b232 },
];

static CURRENT: AtomicUsize = AtomicUsize::new(0);

pub fn current() -> &'static Palette {
    &THEMES[CURRENT.load(Ordering::Relaxed).min(THEMES.len() - 1)]
}

pub fn current_id() -> &'static str {
    current().id
}

/// Picks a theme by id ("" or unknown: dusk, the first).
pub fn set(id: &str) {
    let i = THEMES.iter().position(|p| p.id == id).unwrap_or(0);
    CURRENT.store(i, Ordering::Relaxed);
}

/// The theme saved in the settings, at start.
pub fn init() {
    let id = crate::settings().get("theme").and_then(|v| v.as_str()).map(String::from).unwrap_or_default();
    set(&id);
}

/// The components' colours (buttons, fields, checkboxes, lists) from the current theme.
pub fn apply(cx: &mut App) {
    let p = current();
    let h = |c: u32| -> Hsla { rgb(c).into() };
    let t = Theme::global_mut(cx);
    t.background = h(p.rail);
    t.popover = h(p.popup);
    t.input = h(p.strong);
    t.border = h(p.strong);
    t.foreground = h(p.bright);
    t.muted_foreground = h(p.muted);
    t.primary = h(p.accent);
    t.primary_hover = h(p.accent_hover);
    t.primary_foreground = h(p.on_accent);
    t.secondary = h(p.strong);
    t.secondary_hover = h(p.select);
    t.secondary_foreground = h(0xffffff);
    t.ring = h(p.accent);
    t.tokens.button_primary = h(p.accent).into();
    t.tokens.button_primary_hover = h(p.accent_hover).into();
    t.tokens.button_primary_active = h(p.accent).into();
    t.tokens.button_primary_foreground = h(p.on_accent).into();
    t.tokens.button = h(p.strong).into();
    t.tokens.button_hover = h(p.select).into();
    t.tokens.button_active = h(p.hover).into();
    t.tokens.button_foreground = h(0xffffff).into();
    t.button_primary_foreground = h(p.on_accent);
    t.button_foreground = h(0xffffff);
    t.tokens.primary = h(p.accent).into();
    t.tokens.primary_hover = h(p.accent_hover).into();
    t.tokens.primary_active = h(p.accent).into();
    // Icon buttons and rows of lists: under the pointer, and chosen.
    t.accent = h(p.select);
    t.accent_foreground = h(p.bright);
    t.tokens.accent = h(p.select).into();
    t.tokens.secondary_active = h(p.select).into();
    // A switch that is off (the library's own greys are lost on these backgrounds).
    t.tokens.switch = h(p.strong).into();
    t.tokens.switch_thumb = h(p.bright).into();
    t.tokens.progress_bar = h(p.accent).into();
    t.tokens.slider_bar = h(p.accent).into();
    t.tokens.slider_thumb = h(p.bright).into();
    // Scrollbars stay visible, so a long chat or page shows it scrolls. Through the setter:
    // the field alone (Theme::global_mut) did not reach the scrollbars' own settings, so they
    // showed only under the pointer. STREAMER_DEBUG_SCROLLBAR_FIELD: the field alone.
    if std::env::var_os("STREAMER_DEBUG_SCROLLBAR_FIELD").is_some() {
        Theme::global_mut(cx).scrollbar_mode = gpui_kit::component::scroll::ScrollbarMode::Always;
    } else {
        Theme::set_scrollbar_mode(gpui_kit::component::scroll::ScrollbarMode::Always, cx);
    }
}
