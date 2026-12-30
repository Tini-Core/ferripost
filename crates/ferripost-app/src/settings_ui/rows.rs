//! Shared settings row components.
//!
//! No cards anywhere: a group is a heading with space above it, its rows are
//! split by hairlines, and every row has the same shape (label and a line of
//! description on the left, the control on the right). These primitives are
//! pure styling — click handlers are attached by the page functions with
//! `cx.listener(...)`, so the whole module stays unit-testable without GPUI.

use crate::corners::Corners as _;
use crate::type_scale::TypeScale as _;
use gpui::{
    AnyElement, Div, IntoElement, SharedString, Stateful, div, prelude::*, px, relative, rgb,
};

use ferripost_core::Language;
use ferripost_core::i18n::{StringKey, t};

use crate::chrome::control_radius;
use crate::icons::{IconKind, icon};
use crate::theme::{Palette, Theme};
use crate::ui_kit::Look;

/// The seven settings pages, in sidebar order (`SETTINGS_ORDER`).
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum SettingsPageId {
    General,
    Accounts,
    Ferris,
    Mail,
    Calendar,
    Privacy,
    Help,
}

impl SettingsPageId {
    pub const ALL: [Self; 7] = [
        Self::General,
        Self::Accounts,
        Self::Ferris,
        Self::Mail,
        Self::Calendar,
        Self::Privacy,
        Self::Help,
    ];

    /// The sidebar label of the page.
    pub fn label(self) -> StringKey {
        match self {
            Self::General => StringKey::SetGeneral,
            Self::Accounts => StringKey::SetAccounts,
            Self::Ferris => StringKey::SetFerris,
            Self::Mail => StringKey::SetMail,
            Self::Calendar => StringKey::SetCalendar,
            Self::Privacy => StringKey::SetPrivacy,
            Self::Help => StringKey::SetHelp,
        }
    }

    /// The sidebar icon of the page.
    pub fn icon(self) -> IconKind {
        match self {
            Self::General => IconKind::Settings,
            Self::Accounts => IconKind::User,
            Self::Ferris => IconKind::Ferris,
            Self::Mail => IconKind::Unread,
            Self::Calendar => IconKind::Calendar,
            Self::Privacy => IconKind::Lock,
            Self::Help => IconKind::Help,
        }
    }
}

/// The settings sidebar width (`settings-nav`).
pub const NAV_WIDTH: f32 = 248.;
/// The content column max width (`settings-main` inner).
pub const CONTENT_MAX: f32 = 760.;
/// Content padding: `36px 56px 96px`.
pub const PAD_TOP: f32 = 36.;
pub const PAD_X: f32 = 56.;
pub const PAD_BOTTOM: f32 = 96.;
/// Hairline row split color role is `border`; row vertical padding.
pub const ROW_PY: f32 = 14.;

/// The small "Expert" tag next to expert row labels and group heads.
pub fn expert_tag(p: &'static Palette, lang: Language) -> impl IntoElement {
    div()
        .ml(px(8.))
        .flex_none()
        .text_color(rgb(p.accent))
        .fs_sm()
        .font_weight(gpui::FontWeight::SEMIBOLD)
        .child(t(lang, StringKey::SetExpertTag))
}

/// The "Managed by your organization" lock badge (`PgpManaged` /
/// `OrgLockedBadge`): shown on rows an `ORG_CONFIG` policy locks.
pub fn org_locked_badge(p: &'static Palette, lang: Language) -> impl IntoElement {
    div()
        .flex()
        .items_center()
        .gap_1()
        .fs_sm()
        .text_color(rgb(p.text3))
        .child(icon(IconKind::Lock, 11., rgb(p.text3)))
        .child(t(lang, StringKey::PgpManaged))
}

/// A row that belongs to the switch above it.
pub fn sub_row(row: impl IntoElement) -> Div {
    stack().pl(px(28.)).child(row)
}

/// A column over the whole width. Text in it wraps at that width, which it
/// doesn't do in a plain `div` that is nested in other columns.
pub fn stack() -> Div {
    div().flex().flex_col().flex_none().w_full()
}

/// The page title and subtitle at the top of the content column
/// (`SettingsPage` in `SettingsUi`).
pub fn page_head(p: &'static Palette, title: &str, sub: &str) -> Div {
    div()
        .flex()
        .flex_col()
        .child(
            div()
                .fs_2xl()
                .line_height(relative(1.2))
                .font_weight(gpui::FontWeight::BOLD)
                .text_color(rgb(p.text))
                .child(title.to_owned()),
        )
        .when(!sub.is_empty(), |el| {
            el.child(
                div()
                    .mt(px(6.))
                    .fs_base()
                    .text_color(rgb(p.text2))
                    .child(sub.to_owned()),
            )
        })
}

/// The on/off switch track (`Switch` in `SettingsUi`): a 42×25 px pill with a
/// 19 px knob. Pure visual — the caller
/// wraps it in a clickable div.
pub fn switch_track(p: &'static Palette, checked: bool, disabled: bool) -> Div {
    let track = if checked { p.accent } else { p.border_strong };
    div()
        .flex()
        .flex_none()
        .items_center()
        .w(px(42.))
        .h(px(25.))
        .pl(px(if checked { 20. } else { 3. }))
        .corner_full()
        .bg(rgb(track))
        .when(disabled, |el| el.opacity(0.45))
        .child(
            div()
                .size(px(19.))
                .rounded_full()
                .bg(gpui::white())
                .shadow(crate::ui_kit::drop_shadow(1., 2., 0.25)),
        )
}

/// The small switch before an entry of a list.
pub fn small_switch(p: &'static Palette, on: bool) -> Div {
    div()
        .flex()
        .flex_none()
        .items_center()
        .w(px(26.))
        .h(px(14.))
        .pl(px(if on { 14. } else { 2. }))
        .corner_full()
        .border_1()
        .border_color(rgb(p.border_strong))
        .when(on, |el| el.bg(rgb(p.accent)))
        .child(
            div()
                .size(px(8.))
                .corner_full()
                .bg(rgb(if on { p.on_accent } else { p.text2 })),
        )
}

/// One of several choices with a line that explains it.
pub fn radio_row(p: &'static Palette, label: &str, sub: &str, on: bool, enabled: bool) -> Div {
    div()
        .flex()
        .items_start()
        .gap(px(8.))
        .py(px(4.))
        .fs_sm()
        .line_height(relative(1.45))
        .text_color(rgb(if enabled { p.text } else { p.text3 }))
        .child(
            div()
                .flex()
                .flex_none()
                .items_center()
                .justify_center()
                .mt(px(3.))
                .size(px(13.))
                .rounded_full()
                .border_1()
                .border_color(rgb(if on { p.accent } else { p.border_strong }))
                .when(on, |el| {
                    el.child(div().size(px(7.)).rounded_full().bg(rgb(p.accent)))
                }),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .child(label.to_owned())
                .child(div().text_color(rgb(p.text2)).child(sub.to_owned())),
        )
}

/// The heading of a part inside a block.
pub fn block_label(p: &'static Palette, label: &str) -> Div {
    div()
        .mb(px(6.))
        .fs_sm()
        .font_weight(gpui::FontWeight::SEMIBOLD)
        .text_color(rgb(p.text))
        .child(label.to_owned())
}

/// Quiet help below a control inside a block.
pub fn block_help(p: &'static Palette, text: &str) -> Div {
    div()
        .mt(px(4.))
        .fs_sm()
        .line_height(relative(1.45))
        .text_color(rgb(p.text3))
        .child(text.to_owned())
}

/// A sample of text with an accent line beside it.
pub fn example(p: &'static Palette, text: &str) -> Div {
    div()
        .mt(px(10.))
        .pl(px(14.))
        .py(px(2.))
        .border_l_2()
        .border_color(rgb(p.accent))
        .fs_md()
        .line_height(relative(1.55))
        .text_color(rgb(p.text))
        .child(text.to_owned())
}

/// One segment of a `Segmented` control. Pure visual; the caller wraps each
/// segment in a clickable div.
pub fn segment(
    p: &'static Palette,
    theme: Theme,
    label: &str,
    selected: bool,
    disabled: bool,
) -> Div {
    let color = match (disabled, selected) {
        (true, _) => p.text3,
        (_, true) => p.text,
        _ => p.text2,
    };
    div()
        .flex()
        .items_center()
        .min_h(px(28.))
        .px(px(12.))
        .rounded(px((control_radius(theme) - 2.).max(0.)))
        .fs_md()
        .line_tight()
        .font_weight(gpui::FontWeight::MEDIUM)
        .whitespace_nowrap()
        .text_color(rgb(color))
        .when(selected, |el| {
            el.bg(rgb(p.raised))
                .shadow(crate::ui_kit::drop_shadow(1., 2., 0.15))
        })
        .child(label.to_owned())
}

/// The segmented control container (`Segmented` in `SettingsUi`): a row of
/// segments with a hairline border. Pure visual.
pub fn segmented_track(p: &'static Palette, theme: Theme, segments: Vec<AnyElement>) -> Div {
    div()
        .flex()
        .flex_none()
        .items_center()
        .p(px(2.))
        .rounded(px(control_radius(theme)))
        .bg(rgb(p.hover))
        .children(segments)
}

/// An accent (or danger) text button (`LinkButton` in `SettingsUi`). Pure
/// visual; the caller wraps it in a clickable div.
pub fn link_text(p: &'static Palette, label: &str, danger: bool, disabled: bool) -> Div {
    let color = match (disabled, danger) {
        (true, _) => p.text3,
        (_, true) => p.danger,
        _ => p.accent,
    };
    div()
        .px(px(8.))
        .py(px(5.))
        .corner(6.)
        .fs_md()
        .line_tight()
        .font_weight(gpui::FontWeight::SEMIBOLD)
        .whitespace_nowrap()
        .text_color(rgb(color))
        .when(!disabled, |el| el.hover(|el| el.bg(rgb(p.hover))))
        .child(label.to_owned())
}

/// A text button in accent color that can always be clicked.
pub fn link_button(
    p: &'static Palette,
    id: impl Into<gpui::ElementId>,
    label: &str,
) -> Stateful<Div> {
    div()
        .id(id)
        .cursor_pointer()
        .child(link_text(p, label, false, false))
}

/// The main action inside a panel.
pub fn strong_button(
    look: Look,
    id: impl Into<SharedString>,
    label: &str,
    enabled: bool,
) -> Stateful<Div> {
    let p = look.palette;
    panel_button(id, label)
        .rounded(look.control())
        .when(enabled, |el| {
            el.px(px(14.))
                .bg(rgb(p.accent))
                .text_color(rgb(p.on_accent))
                .cursor_pointer()
        })
        .when(!enabled, |el| el.text_color(rgb(p.text3)))
}

/// Any other action inside a panel, in accent text.
pub fn plain_button(
    p: &'static Palette,
    id: impl Into<SharedString>,
    label: &str,
    enabled: bool,
) -> Stateful<Div> {
    panel_button(id, label)
        .text_color(rgb(if enabled { p.accent } else { p.text3 }))
        .when(enabled, |el| el.cursor_pointer())
}

fn panel_button(id: impl Into<SharedString>, label: &str) -> Stateful<Div> {
    let id: SharedString = id.into();
    div()
        .id(id.clone())
        .debug_selector(move || id.to_string())
        .flex_none()
        .py(px(6.))
        .fs_md()
        .line_tight()
        .font_weight(gpui::FontWeight::MEDIUM)
        .whitespace_nowrap()
        .child(label.to_owned())
}

/// An explanation inside a panel.
pub fn help(p: &'static Palette, text: &str) -> Div {
    div()
        .fs_md()
        .line_height(relative(1.5))
        .text_color(rgb(p.text2))
        .child(text.to_owned())
}

/// A quiet line of text inside a group (`Note` in `SettingsUi`).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum NoteTone {
    Plain,
    Danger,
    Success,
}

pub fn note_line(p: &'static Palette, text: &str, tone: NoteTone) -> Div {
    let color = match tone {
        NoteTone::Plain => p.text2,
        NoteTone::Danger => p.danger,
        NoteTone::Success => p.success,
    };
    div()
        // Covers the line of the row above.
        .mt(px(-1.))
        .pt(px(12.))
        .bg(rgb(p.content))
        .fs_md()
        .text_color(rgb(color))
        .child(text.to_owned())
}

/// The dot of a `StatusLine`, colored by tone.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum StatusTone {
    Ok,
    Cloud,
    Down,
    Off,
}

impl StatusTone {
    /// The dot and the ring around it.
    fn colors(self, p: &'static Palette) -> (u32, u32) {
        match self {
            Self::Ok => (p.success, p.success_subtle),
            Self::Cloud => (p.ferris, p.ferris_bg),
            Self::Down => (p.danger, p.danger_subtle),
            Self::Off => (p.text3, p.hover),
        }
    }
}

/// A status line with a coloured dot (`StatusLine` in `SettingsUi`): title,
/// optional detail, and an optional trailing action.
pub fn status_line(
    p: &'static Palette,
    tone: StatusTone,
    title: &str,
    detail: Option<&str>,
    action: Option<AnyElement>,
) -> Div {
    let (dot, ring) = tone.colors(p);
    div()
        .flex()
        .items_center()
        .gap(px(10.))
        .w_full()
        .py(px(ROW_PY))
        .child(
            div()
                .flex()
                .flex_none()
                .items_center()
                .justify_center()
                .size(px(18.))
                .rounded_full()
                .bg(rgb(ring))
                .child(div().size(px(10.)).rounded_full().bg(rgb(dot))),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .child(
                    div()
                        .fs_base()
                        .line_height(relative(1.4))
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(rgb(p.text))
                        .child(title.to_owned()),
                )
                .children(detail.map(|detail| {
                    div()
                        .fs_md()
                        .line_height(relative(1.45))
                        .text_color(rgb(p.text2))
                        .child(detail.to_owned())
                })),
        )
        .children(action.map(|action| div().flex_none().child(action)))
}

/// A small circular avatar with the account's initial (`acct__avatar`).
pub fn avatar(color: u32, initial: &str, size: f32) -> Div {
    div()
        .flex()
        .items_center()
        .justify_center()
        .w(px(size))
        .h(px(size))
        .flex_none()
        .corner_full()
        .bg(rgb(color))
        .text_color(rgb(crate::lists::contrast_on(color)))
        .font_weight(gpui::FontWeight::SEMIBOLD)
        .fs_lg()
        .child(initial.to_owned())
}

/// A pastel color dot of the account color picker (`ColorChoice`). Pure
/// visual; the caller wraps each dot in a clickable div.
pub fn color_dot(color: u32, selected: bool, p: &'static Palette) -> Div {
    let dot = div().size(px(22.)).corner_full().bg(rgb(color));
    dot.when(selected, |el| {
        el.shadow(
            [(p.text, 4.), (p.content, 2.)]
                .map(|(color, width)| gpui::BoxShadow {
                    color: rgb(color).into(),
                    offset: gpui::point(px(0.), px(0.)),
                    blur_radius: px(0.),
                    spread_radius: px(width),
                    inset: false,
                })
                .to_vec(),
        )
    })
}
