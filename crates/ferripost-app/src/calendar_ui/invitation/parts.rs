//! The building blocks of the invitation cards.

use ferripost_core::i18n::StringKey;
use gpui::prelude::*;
use gpui::{
    AnyElement, Div, FontStyle, FontWeight, HighlightStyle, SharedString, Stateful, StyledText,
    div, px, rgb,
};

use crate::icons::{IconKind, icon_with_stroke};
use crate::reader::ReaderEnv;
use crate::type_scale::TypeScale as _;
use crate::ui_kit::Look;

const INSET: f32 = 16.;

pub fn look(env: &ReaderEnv) -> Look {
    Look::new(env.theme, env.palette())
}

/// The accent on tinted ground, lighter in dark mode.
pub fn accent_text(env: &ReaderEnv) -> u32 {
    let p = env.palette();
    match env.mode {
        crate::theme::Mode::Dark => p.accent_hover,
        crate::theme::Mode::Light => p.accent,
    }
}

pub fn small_icon(kind: IconKind, color: u32) -> impl IntoElement {
    div()
        .flex_none()
        .child(icon_with_stroke(kind, 16., 2.1, rgb(color)))
}

/// Text in one flow with parts that look different.
pub fn rich(parts: &[(&str, HighlightStyle)]) -> StyledText {
    let mut text = String::new();
    let mut marks = Vec::new();
    for (part, style) in parts {
        let start = text.len();
        text.push_str(part);
        if *style != HighlightStyle::default() && !part.is_empty() {
            marks.push((start..text.len(), *style));
        }
    }
    StyledText::new(text).with_highlights(marks)
}

pub fn strong(env: &ReaderEnv) -> HighlightStyle {
    HighlightStyle {
        color: Some(rgb(env.palette().text).into()),
        font_weight: Some(FontWeight::SEMIBOLD),
        ..HighlightStyle::default()
    }
}

pub fn quiet(env: &ReaderEnv) -> HighlightStyle {
    HighlightStyle {
        color: Some(rgb(env.palette().text2).into()),
        ..HighlightStyle::default()
    }
}

/// An old value.
pub fn struck(env: &ReaderEnv) -> HighlightStyle {
    HighlightStyle {
        strikethrough: Some(gpui::StrikethroughStyle {
            thickness: px(1.),
            color: None,
        }),
        ..quiet(env)
    }
}

/// A new value.
pub fn marked(env: &ReaderEnv) -> HighlightStyle {
    HighlightStyle {
        background_color: Some(rgb(env.palette().selected).into()),
        ..strong(env)
    }
}

/// The marker behind a changed value.
pub fn changed_mark(env: &ReaderEnv, key: StringKey) -> Div {
    div()
        .flex_none()
        .fs_xs()
        .font_weight(FontWeight::MEDIUM)
        .text_color(rgb(accent_text(env)))
        .child(env.t(key))
}

pub fn frame(env: &ReaderEnv, selector: &'static str) -> Div {
    let look = look(env);
    div()
        .debug_selector(move || selector.into())
        .flex()
        .flex_col()
        .w_full()
        .rounded(look.control())
        .border_1()
        .border_color(rgb(look.palette.border))
        .bg(rgb(look.palette.content))
        .text_color(rgb(look.palette.text))
}

/// The title with a line above it (who proposes what) or below it (who
/// invites).
pub fn heading(
    env: &ReaderEnv,
    above: Option<String>,
    title: String,
    below: Option<String>,
    crossed_out: bool,
) -> Div {
    let p = env.palette();
    div()
        .flex_1()
        .min_w_0()
        .children(above.map(|text| {
            div()
                .mb(px(2.))
                .fs_xs()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(rgb(p.accent))
                .child(text)
        }))
        .child(
            div()
                .debug_selector(|| "inv-title".into())
                .fs_lg()
                .line_height(gpui::relative(1.3))
                .font_weight(FontWeight::SEMIBOLD)
                .when(crossed_out, |el| el.line_through().text_color(rgb(p.text2)))
                .child(title),
        )
        .children(below.map(|text| {
            div()
                .mt(px(2.))
                .fs_sm()
                .line_height(gpui::relative(1.4))
                .text_color(rgb(p.text2))
                .child(text)
        }))
}

pub fn top(heading: Div) -> Div {
    div()
        .flex()
        .items_start()
        .gap(px(12.))
        .px(px(INSET))
        .pt(px(12.))
        .pb(px(10.))
        .child(heading)
}

/// How much the kind of a card stands out.
#[derive(Clone, Copy, Eq, PartialEq)]
pub enum BadgeTone {
    Quiet,
    Accent,
    Filled,
}

pub fn badge(env: &ReaderEnv, key: StringKey, tone: BadgeTone) -> Div {
    let look = look(env);
    let p = look.palette;
    div()
        .debug_selector(|| "inv-kind".into())
        .flex_none()
        .px(px(6.))
        .py(px(1.))
        .rounded(look.small())
        .border_1()
        .fs_xs()
        .font_weight(FontWeight::SEMIBOLD)
        .whitespace_nowrap()
        .map(|el| match tone {
            BadgeTone::Filled => el
                .border_color(rgb(p.accent))
                .bg(rgb(p.accent))
                .text_color(rgb(p.on_accent)),
            BadgeTone::Quiet | BadgeTone::Accent => el
                .border_color(rgb(if tone == BadgeTone::Accent {
                    p.accent
                } else {
                    p.border
                }))
                .bg(rgb(p.selected))
                .text_color(rgb(accent_text(env))),
        })
        .child(env.t(key))
}

/// A boxed remark; `warn` for what should not be overlooked.
pub fn note(
    env: &ReaderEnv,
    warn: bool,
    text: impl Into<SharedString>,
    action: Option<AnyElement>,
) -> Div {
    let look = look(env);
    let p = look.palette;
    let (kind, color) = if warn {
        (IconKind::Alert, p.danger)
    } else {
        (IconKind::Info, p.text2)
    };
    div()
        .debug_selector(move || if warn { "inv-warning" } else { "inv-note" }.into())
        .flex()
        .items_start()
        .gap(px(8.))
        .mx(px(INSET))
        .mb(px(10.))
        .px(px(10.))
        .py(px(8.))
        .rounded(look.small())
        .border_1()
        .border_color(rgb(if warn { p.danger } else { p.border }))
        .fs_sm()
        .line_height(gpui::relative(1.45))
        .child(div().mt(px(2.)).child(small_icon(kind, color)))
        .child(div().flex_1().min_w_0().child(text.into()))
        .children(action)
}

/// A line at the foot of a card: where the answer stands, with its actions.
pub fn state_line(
    env: &ReaderEnv,
    kind: IconKind,
    text: impl IntoElement,
    actions: Vec<AnyElement>,
) -> Div {
    let p = env.palette();
    div()
        .debug_selector(|| "inv-state".into())
        .flex()
        .flex_wrap()
        .items_center()
        .gap_x(px(12.))
        .gap_y(px(4.))
        .px(px(INSET))
        .py(px(10.))
        .border_t_1()
        .border_color(rgb(p.border))
        .fs_md()
        .child(small_icon(kind, p.text))
        .child(
            div()
                .flex_1()
                .flex_basis(px(200.))
                .min_w_0()
                .line_height(gpui::relative(1.45))
                .child(text),
        )
        .children(actions)
}

/// Buttons under a line.
pub fn actions(env: &ReaderEnv) -> Div {
    div()
        .debug_selector(|| "inv-acts".into())
        .flex()
        .flex_wrap()
        .items_center()
        .gap(px(8.))
        .px(px(INSET))
        .py(px(10.))
        .border_t_1()
        .border_color(rgb(env.palette().border))
}

/// What the buttons above it do.
pub fn tell(env: &ReaderEnv) -> Div {
    div()
        .debug_selector(|| "inv-tell".into())
        .px(px(INSET))
        .pb(px(12.))
        .fs_sm()
        .line_height(gpui::relative(1.45))
        .text_color(rgb(env.palette().text2))
}

/// The row of an input with its label above.
pub fn labelled(env: &ReaderEnv, label: String, input: impl IntoElement) -> Div {
    div()
        .flex()
        .flex_col()
        .gap(px(4.))
        .px(px(INSET))
        .pb(px(10.))
        .child(
            div()
                .fs_sm()
                .text_color(rgb(env.palette().text2))
                .child(label),
        )
        .child(input)
}

/// What somebody wrote along with their message.
pub fn quote(env: &ReaderEnv, text: &str) -> Div {
    let p = env.palette();
    let text = format!("{}{text}{}", env.label("„", "“"), env.label("“", "”"));
    div()
        .flex()
        .items_start()
        .gap(px(6.))
        .px(px(INSET))
        .pb(px(10.))
        .fs_sm()
        .line_height(gpui::relative(1.45))
        .child(
            div()
                .mt(px(3.))
                .child(small_icon(IconKind::Comment, p.text2)),
        )
        .child(div().flex_1().min_w_0().child(rich(&[(
            &text,
            HighlightStyle {
                font_style: Some(FontStyle::Italic),
                ..HighlightStyle::default()
            },
        )])))
}

#[derive(Clone, Copy, Eq, PartialEq)]
pub enum ButtonTone {
    Plain,
    Ghost,
    Primary,
}

/// The caller adds the click handler when `enabled`.
pub fn button(
    env: &ReaderEnv,
    id: &'static str,
    label: impl Into<SharedString>,
    tone: ButtonTone,
    enabled: bool,
) -> Stateful<Div> {
    let look = look(env);
    let p = look.palette;
    div()
        .id(id)
        .debug_selector(move || id.into())
        .flex()
        .flex_none()
        .items_center()
        .gap(px(6.))
        .min_h(px(32.))
        .px(px(14.))
        .rounded(look.small())
        .border_1()
        .fs_sm()
        .line_tight()
        .font_weight(FontWeight::MEDIUM)
        .map(|el| {
            if tone == ButtonTone::Primary {
                return el
                    .border_color(rgb(p.accent))
                    .bg(rgb(p.accent))
                    .text_color(rgb(p.on_accent))
                    .when(enabled, |el| el.hover(|el| el.opacity(0.9)));
            }
            let quiet = tone == ButtonTone::Ghost;
            el.border_color(rgb(p.border))
                .bg(rgb(p.content))
                .text_color(rgb(if quiet { p.text2 } else { p.text }))
                .when(enabled, |el| el.hover(|el| el.bg(rgb(p.selected))))
        })
        .when(enabled, |el| el.cursor_pointer())
        .when(!enabled, |el| el.opacity(0.55))
        .child(label.into())
}

pub fn link(
    env: &ReaderEnv,
    id: &'static str,
    label: impl Into<SharedString>,
    enabled: bool,
) -> Stateful<Div> {
    div()
        .id(id)
        .debug_selector(move || id.into())
        .flex_none()
        .fs_sm()
        .whitespace_nowrap()
        .text_color(rgb(env.palette().accent))
        .when(enabled, |el| el.cursor_pointer().hover(|el| el.underline()))
        .when(!enabled, |el| el.opacity(0.55))
        .child(label.into())
}
