//! Skiff's Harbor tokens (`apps/gpui/src/theme.rs`), and the theme of the
//! component library set from them, so the kit's inputs, switches and
//! buttons sit on the same ground as the rows drawn here.
use disk_monitor::scanner::Severity;
use gpui_kit::component::Theme;
use gpui_kit::{App, Hsla, px, rgb};
use std::borrow::Cow;

pub const BG: u32 = 0x0f1216;
pub const BG_DEEP: u32 = 0x0b0e12;
pub const BG_PANEL: u32 = 0x13171c;
pub const BG_RAISED: u32 = 0x1b2129;
pub const RULE: u32 = 0x232a33;
pub const RULE_STRONG: u32 = 0x2f3742;
pub const HEAD: u32 = 0x0f1217;
pub const ITEM: u32 = 0x13171c;
pub const SEL_BAR: u32 = 0xe6e8eb;
pub const TEXT: u32 = 0xe6e8eb;
pub const TEXT_2: u32 = 0xc3c9d1;
pub const TEXT_3: u32 = 0x9aa3ae;
pub const TEXT_DIM: u32 = 0x7d8794;
pub const WORKING: u32 = 0x6b9cff;
pub const WAITING: u32 = 0xffb454;
pub const WAITING_TEXT: u32 = 0xffcf8a;
pub const ERROR: u32 = 0xff8a80;
pub const ERROR_TEXT: u32 = 0xffb3b3;
pub const OK: u32 = 0x7ee0cb;

pub const MONO: &str = "JetBrains Mono";

// Size scale. Use these, not raw numbers, so the same kind of element has the same size.
// Controls (buttons, switches, inputs, tabs) all use the kit's `.small()` size.

/// Bylines and fine print.
pub const TEXT_XS: f32 = 11.0;
/// Secondary text: meta, descriptions, sizes.
pub const TEXT_SM: f32 = 12.0;
/// Primary text: names, titles, labels.
pub const TEXT_MD: f32 = 13.0;

/// Gaps between elements.
pub const GAP_2XS: f32 = 2.0;
pub const GAP_XS: f32 = 4.0;
pub const GAP_SM: f32 = 6.0;
pub const GAP_MD: f32 = 8.0;
/// Between the cells of a row.
pub const GAP_LG: f32 = 12.0;

/// Side padding of rows, bands and bars.
pub const PAD_X: f32 = 16.0;
/// Top and bottom padding of list rows (disks, targets, alerts, forms).
pub const ROW_PAD_Y: f32 = 10.0;
/// Height of a single-line row: bands, nav items, settings rows.
pub const ROW_H: f32 = 40.0;

/// The state square at the start of a row, and the chevron column of target rows.
pub const MARK: f32 = 8.0;
pub const CHEVRON_W: f32 = 12.0;
/// Indent that lines text up with a row title after its state square.
pub const INDENT_MARK: f32 = MARK + GAP_LG;
/// The same for target rows, which also have a chevron.
pub const INDENT_CHEVRON: f32 = CHEVRON_W + GAP_LG + INDENT_MARK;

const FONTS: &[&[u8]] = &[
    include_bytes!("../../assets/fonts/inter-400.ttf"),
    include_bytes!("../../assets/fonts/inter-500.ttf"),
    include_bytes!("../../assets/fonts/inter-600.ttf"),
    include_bytes!("../../assets/fonts/inter-700.ttf"),
    include_bytes!("../../assets/fonts/jetbrains-mono-400.ttf"),
];

pub fn c(hex: u32) -> Hsla {
    rgb(hex).into()
}

pub fn alpha(hex: u32, a: f32) -> Hsla {
    let mut h = c(hex);
    h.a = a;
    h
}

/// `--hover`: one faint step over an item.
pub fn hover() -> Hsla {
    alpha(0xffffff, 0.05)
}

/// The current row's fill: the text at 7%.
pub fn row_sel() -> Hsla {
    alpha(TEXT, 0.07)
}

/// The mark of a state: quiet while in place, amber or red when not.
pub fn mark(sev: Severity) -> u32 {
    match sev {
        Severity::Ok => RULE_STRONG,
        Severity::Warning => WAITING,
        Severity::Critical => ERROR,
    }
}

/// The fill of a usage bar.
pub fn bar_fill(sev: Severity) -> u32 {
    match sev {
        Severity::Ok => TEXT_3,
        Severity::Warning => WAITING,
        Severity::Critical => ERROR,
    }
}

/// Words for a state that is not in place, in a readable tint.
pub fn state_words(sev: Severity) -> Option<(&'static str, u32)> {
    match sev {
        Severity::Ok => None,
        Severity::Warning => Some(("Warning", WAITING_TEXT)),
        Severity::Critical => Some(("Critical", ERROR_TEXT)),
    }
}

pub fn install(cx: &mut App) {
    let _ = cx
        .text_system()
        .add_fonts(FONTS.iter().map(|f| Cow::Borrowed(*f)).collect());

    Theme::update(cx, |t| {
        t.font_family = "Inter".into();
        t.mono_font_family = MONO.into();
        t.font_size = px(13.0);
        t.radius = px(6.0);
        t.radius_lg = px(8.0);
        t.shadow = false;

        let k = &mut t.colors;
        k.background = c(BG);
        k.foreground = c(TEXT);
        k.border = c(RULE);
        k.input = c(RULE_STRONG);
        k.ring = c(TEXT_3);
        k.caret = c(TEXT);
        k.selection = alpha(WORKING, 0.35);
        k.muted = c(BG_RAISED);
        k.muted_foreground = c(TEXT_3);
        k.accent = hover();
        k.accent_foreground = c(TEXT);
        k.popover = c(BG_PANEL);
        k.popover_foreground = c(TEXT);

        k.primary = c(TEXT);
        k.primary_hover = c(TEXT_2);
        k.primary_active = c(TEXT_3);
        k.primary_foreground = c(BG);
        k.button_primary = c(TEXT);
        k.button_primary_hover = c(TEXT_2);
        k.button_primary_active = c(TEXT_3);
        k.button_primary_foreground = c(BG);
        k.secondary = c(BG_RAISED);
        k.secondary_hover = c(RULE_STRONG);
        k.secondary_active = c(RULE_STRONG);
        k.secondary_foreground = c(TEXT);

        k.success = c(OK);
        k.warning = c(WAITING);
        k.danger = c(ERROR);
        k.info = c(WORKING);

        k.switch = c(TEXT_DIM);
        k.switch_thumb = c(BG_DEEP);
        k.progress_bar = c(TEXT_3);
        k.scrollbar = alpha(0, 0.0);
        k.scrollbar_thumb = alpha(TEXT, 0.14);
        k.scrollbar_thumb_hover = alpha(TEXT, 0.24);

        k.title_bar = c(BG_DEEP);
        k.title_bar_border = c(RULE);
        k.status_bar = c(BG_DEEP);
        k.status_bar_border = c(RULE);
        k.tab_bar = c(HEAD);
        k.tab_bar_segmented = c(BG_RAISED);
        k.tab = alpha(0, 0.0);
        k.tab_active = c(BG_PANEL);
        k.tab_foreground = c(TEXT_3);
        k.tab_active_foreground = c(TEXT);
    });
}
