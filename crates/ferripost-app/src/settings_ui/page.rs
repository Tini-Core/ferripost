//! What every settings page is made of: a title, groups of rows, and the
//! switches and choices that change a value of [`SettingsState`].

use crate::type_scale::TypeScale as _;
use gpui::{
    AnyElement, Context, Div, IntoElement, SharedString, canvas, div, prelude::*, px, relative, rgb,
};

use ferripost_core::Language;
use ferripost_core::i18n::{StringKey, t};

use super::rows::{
    ROW_PY, expert_tag, org_locked_badge, page_head, segment, segmented_track, switch_track,
};
use super::{SettingsState, SettingsView};
use crate::theme::Palette;

/// An empty page with its title. The groups follow as children.
pub fn page(s: &SettingsState, title: StringKey, sub: StringKey) -> Div {
    let (p, lang) = (s.palette(), s.language);
    div()
        .flex()
        .flex_col()
        .w_full()
        .child(page_head(p, t(lang, title), t(lang, sub)))
}

/// A heading and the rows below it (`Group` in `SettingsUi`). A page takes them
/// in with `children`: a box around them would move rows by a pixel, because
/// the layout rounds inside every box.
pub struct Group(Vec<AnyElement>);

impl ParentElement for Group {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.0.extend(elements);
    }
}

impl FluentBuilder for Group {}

impl IntoIterator for Group {
    type Item = AnyElement;
    type IntoIter = std::vec::IntoIter<AnyElement>;

    fn into_iter(self) -> Self::IntoIter {
        self.0.into_iter()
    }
}

/// A titled group. The rows follow as children.
pub fn section(s: &SettingsState, title: StringKey) -> Group {
    titled(s, title, false)
}

/// A group for experts. The page leaves it out while expert mode is off.
pub fn expert_section(s: &SettingsState, title: StringKey) -> Group {
    titled(s, title, true)
}

fn titled(s: &SettingsState, title: StringKey, expert: bool) -> Group {
    let (p, lang) = (s.palette(), s.language);
    let head = div()
        // Lines stand only between rows, so this covers the one of the last row.
        .mt(px(-1.))
        .pt(px(45.))
        .pb(px(4.))
        .bg(rgb(p.content))
        .flex()
        .items_center()
        .fs_lg()
        .line_height(relative(1.3))
        .font_weight(gpui::FontWeight::BOLD)
        .text_color(rgb(p.text))
        .child(t(lang, title))
        .when(expert, |el| el.child(expert_tag(p, lang)));
    Group(vec![head.into_any_element()])
}

/// The frame of a row or a block with a hairline below. Tests and the search
/// find it as `setting-<id>`; after a search jump it is highlighted.
fn frame(s: &SettingsState, id: &str) -> Div {
    let p = s.palette();
    let selector = format!("setting-{id}");
    div()
        .debug_selector(move || selector)
        .relative()
        .flex()
        .flex_col()
        .w_full()
        .py(px(ROW_PY))
        .border_b_1()
        .border_color(rgb(p.border))
        .when(s.focused_setting == id, |el| {
            el.bg(rgb(p.accent_subtle)).child(show_here())
        })
}

/// Asks the page to scroll to the row around it.
fn show_here() -> impl IntoElement {
    canvas(
        |bounds, window, _| window.request_autoscroll(bounds),
        |_, (), _, _| {},
    )
    .absolute()
    .size_full()
}

/// A full-width block inside a group (a list of accounts, keys, rules),
/// split from its neighbours by the same hairline (`Block` in `SettingsUi`).
pub fn block(s: &SettingsState, id: &str, content: impl IntoElement) -> Div {
    frame(s, id)
        .fs_md()
        .line_height(relative(1.45))
        .child(content)
}

/// One uniform settings row: text left, control right.
pub struct SettingRow {
    frame: Div,
    p: &'static Palette,
    lang: Language,
    label: SharedString,
    desc: Option<SharedString>,
    expert: bool,
    control: Option<AnyElement>,
    below: Option<AnyElement>,
}

/// A row with the name of a setting.
pub fn setting(s: &SettingsState, id: &str, label: impl Into<SharedString>) -> SettingRow {
    SettingRow {
        frame: frame(s, id),
        p: s.palette(),
        lang: s.language,
        label: label.into(),
        desc: None,
        expert: false,
        control: None,
        below: None,
    }
}

impl SettingRow {
    /// The explanation below the name.
    pub fn desc(mut self, desc: impl Into<SharedString>) -> Self {
        self.desc = Some(desc.into());
        self
    }

    /// Marks a setting that only shows in expert mode.
    pub fn expert(mut self) -> Self {
        self.expert = true;
        self
    }

    /// What changes the setting, at the right.
    pub fn control(mut self, control: impl IntoElement) -> Self {
        self.control = Some(control.into_any_element());
        self
    }

    /// What needs the whole width, below the text.
    pub fn below(mut self, below: impl IntoElement) -> Self {
        self.below = Some(below.into_any_element());
        self
    }

    /// The left column: the name and the explanation below it.
    fn text(
        p: &Palette,
        label: SharedString,
        desc: Option<SharedString>,
        tag: Option<AnyElement>,
    ) -> Div {
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .child(
                div()
                    .flex()
                    .items_center()
                    .flex_wrap()
                    .fs_base()
                    .line_height(relative(1.4))
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .text_color(rgb(p.text))
                    .child(label)
                    .children(tag),
            )
            .children(desc.map(|desc| {
                div()
                    .mt(px(3.))
                    .max_w(px(540.))
                    .fs_md()
                    .line_height(relative(1.45))
                    .text_color(rgb(p.text2))
                    .child(desc)
            }))
    }
}

impl IntoElement for SettingRow {
    type Element = Div;

    fn into_element(self) -> Div {
        let tag = self
            .expert
            .then(|| expert_tag(self.p, self.lang).into_any_element());
        self.frame
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(20.))
                    .min_h(px(32.))
                    .w_full()
                    .child(Self::text(self.p, self.label, self.desc, tag))
                    .children(self.control.map(|control| div().flex_none().child(control))),
            )
            .children(self.below.map(|below| {
                div()
                    .mt(px(12.))
                    .flex_none()
                    .flex()
                    .flex_col()
                    .w_full()
                    .child(below)
            }))
    }
}

/// A setting that is on or off.
pub fn toggle(
    s: &SettingsState,
    id: &'static str,
    (label, note): (StringKey, StringKey),
    on: bool,
    field: fn(&mut SettingsState) -> &mut bool,
    cx: &mut Context<SettingsView>,
) -> SettingRow {
    let lang = s.language;
    setting(s, id, t(lang, label))
        .desc(t(lang, note))
        .control(switch(s, id, on, true, field, cx))
}

/// The switch of a setting. It only reacts while it is `enabled`.
pub fn switch(
    s: &SettingsState,
    id: &'static str,
    on: bool,
    enabled: bool,
    field: fn(&mut SettingsState) -> &mut bool,
    cx: &mut Context<SettingsView>,
) -> impl IntoElement + use<> {
    div()
        .id(SharedString::from(format!("toggle-{id}")))
        .cursor_pointer()
        .when(enabled, |el| {
            el.on_click(cx.listener(move |view, _, _, cx| {
                let value = field(&mut view.state);
                *value = !*value;
                cx.notify();
            }))
        })
        .child(switch_track(s.palette(), on, !enabled))
}

/// A few named choices next to each other, or the badge of the organization
/// that decides the setting.
pub fn choice<T: Copy + PartialEq + 'static>(
    s: &SettingsState,
    id: &'static str,
    choices: &[(T, StringKey)],
    current: T,
    pick: fn(&mut SettingsView, T, &mut Context<SettingsView>),
    cx: &mut Context<SettingsView>,
) -> AnyElement {
    let (p, lang) = (s.palette(), s.language);
    if s.is_locked(id) {
        return org_locked_badge(p, lang).into_any_element();
    }
    let choices = choices
        .iter()
        .enumerate()
        .map(|(i, &(value, label))| {
            let name = SharedString::from(format!("{id}-{i}"));
            div()
                .id(name.clone())
                .debug_selector(move || name.to_string())
                .cursor_pointer()
                .on_click(cx.listener(move |view, _, _, cx| {
                    pick(view, value, cx);
                    cx.notify();
                }))
                .child(segment(p, s.theme, t(lang, label), value == current, false))
                .into_any_element()
        })
        .collect();
    segmented_track(p, s.theme, choices).into_any_element()
}
