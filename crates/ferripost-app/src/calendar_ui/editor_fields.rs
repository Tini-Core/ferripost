//! Shared field helpers of the event editor: label functions, the field
//! wrapper and the text-input styled div.

use crate::corners::Corners as _;
use crate::type_scale::TypeScale as _;
use std::rc::Rc;

use ferripost_core::i18n::StringKey;
use gpui::prelude::*;
use gpui::{Div, FontWeight, div, px, rgb};

use crate::calendar_ui::rrule::RecurrenceFreq;
use crate::calendar_ui::types::{CalendarEditScope, EventForm};
use crate::reader::ReaderEnv;
use crate::ui_kit::Look;

/// An editor callback.
pub type EditorHandler = Rc<dyn Fn(&mut gpui::Window, &mut gpui::App)>;
/// An editor callback passing a form.
pub type FormHandler = Rc<dyn Fn(&EventForm, &mut gpui::Window, &mut gpui::App)>;
/// An editor callback passing a scope choice.
pub type ScopeHandler = Rc<dyn Fn(CalendarEditScope, &mut gpui::Window, &mut gpui::App)>;
/// An editor callback passing an attendee email.
pub type AttendeeHandler = Rc<dyn Fn(&str, &mut gpui::Window, &mut gpui::App)>;

/// The recurrence frequency labels.
pub fn freq_label(env: &ReaderEnv, freq: RecurrenceFreq) -> &'static str {
    match freq {
        RecurrenceFreq::None => env.t(StringKey::CvRecNone),
        RecurrenceFreq::Daily => env.t(StringKey::CvRecDaily),
        RecurrenceFreq::Weekly => env.t(StringKey::CvRecWeekly),
        RecurrenceFreq::Monthly => env.t(StringKey::CvRecMonthly),
        RecurrenceFreq::Yearly => env.t(StringKey::CvRecYearly),
    }
}

/// The alarm preset labels.
pub fn alarm_label(env: &ReaderEnv, id: &str) -> &'static str {
    match id {
        "none" => env.t(StringKey::CvAlarmNone),
        "0" => env.t(StringKey::CvAlarmAtStart),
        "5" => env.t(StringKey::CvAlarm5),
        "10" => env.t(StringKey::CvAlarm10),
        "15" => env.t(StringKey::CvAlarm15),
        "30" => env.t(StringKey::CvAlarm30),
        "60" => env.t(StringKey::CvAlarm60),
        "1440" => env.t(StringKey::CvAlarm1440),
        _ => env.t(StringKey::CvAlarmNone),
    }
}

/// The partstat badge labels.
pub fn partstat_label(env: &ReaderEnv, partstat: &str) -> String {
    match partstat.to_uppercase().as_str() {
        "ACCEPTED" => env.t(StringKey::CvPartAccepted).to_owned(),
        "DECLINED" => env.t(StringKey::CvPartDeclined).to_owned(),
        "TENTATIVE" => env.t(StringKey::CvPartTentative).to_owned(),
        "NEEDS-ACTION" => env.t(StringKey::CvPartNeeds).to_owned(),
        "DELEGATED" => env.t(StringKey::CvPartDelegated).to_owned(),
        other => other.to_lowercase(),
    }
}

/// A labeled form field wrapper.
pub fn field(label: &str, p: &crate::theme::Palette, child: Div) -> Div {
    div()
        .mt(px(14.))
        .child(
            div()
                .mb(px(5.))
                .fs_sm()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(rgb(p.text2))
                .child(label.to_owned()),
        )
        .child(child)
}

/// The label over a field, with a hint that it may stay empty.
pub fn field_label(env: &ReaderEnv, label: StringKey, optional: bool) -> Div {
    let p = env.palette();
    div()
        .flex()
        .items_baseline()
        .justify_between()
        .mb(px(5.))
        .line_tight()
        .text_color(rgb(p.text2))
        .child(
            div()
                .fs_sm()
                .font_weight(FontWeight::SEMIBOLD)
                .child(env.t(label)),
        )
        .when(optional, |el| {
            el.child(div().fs_xs().child(env.t(StringKey::IvOptional)))
        })
}

/// A field that cannot be changed.
pub fn input_div(value: &str, placeholder: &str, p: &crate::theme::Palette) -> Div {
    let shown = if value.is_empty() { placeholder } else { value };
    div()
        .w_full()
        .min_h(px(31.))
        .px(px(10.))
        .py(px(6.))
        .corner(6.)
        .border_1()
        .border_color(rgb(p.border))
        .bg(rgb(p.pane))
        .fs_xs()
        .text_color(rgb(if value.is_empty() { p.text3 } else { p.text2 }))
        .child(shown.to_owned())
}

/// A tinted note inside a form.
pub fn tint_card(look: Look) -> Div {
    let p = look.palette;
    div()
        .px(px(10.))
        .py(px(8.))
        .rounded(look.control())
        .border_1()
        .border_color(rgb(p.border))
        .bg(rgb(p.pane))
}

/// A 4 px chip beside a guest or in a heading.
pub fn chip(label: &str, look: Look) -> Div {
    div()
        .flex_none()
        .px(px(5.))
        .py(px(1.))
        .rounded(look.small())
        .fs_xs()
        .line_tight()
        .font_weight(FontWeight::MEDIUM)
        .whitespace_nowrap()
        .child(label.to_owned())
}

/// A link inside a line of text.
pub fn link_button(
    id: impl Into<gpui::ElementId>,
    label: &str,
    p: &crate::theme::Palette,
) -> gpui::Stateful<Div> {
    let id = id.into();
    let selector = id.to_string();
    div()
        .id(id)
        .debug_selector(move || selector)
        .flex_none()
        .cursor_pointer()
        .text_color(rgb(p.accent))
        .hover(|el| el.underline())
        .child(label.to_owned())
}

/// The framed, square-cornered button of the scope choice and the questions.
pub fn scope_button(
    id: &'static str,
    label: &str,
    p: &crate::theme::Palette,
) -> gpui::Stateful<Div> {
    div()
        .id(id)
        .debug_selector(move || id.into())
        .px(px(12.))
        .py(px(7.))
        .border_1()
        .border_color(rgb(p.border))
        .fs_sm()
        .line_tight()
        .font_weight(FontWeight::MEDIUM)
        .text_color(rgb(p.text))
        .cursor_pointer()
        .hover(|el| el.bg(rgb(p.selected)))
        .when(!label.is_empty(), |el| el.child(label.to_owned()))
}

/// The filled red button that deletes.
pub fn danger_button(id: &'static str, label: &str, look: Look) -> gpui::Stateful<Div> {
    let p = look.palette;
    div()
        .id(id)
        .debug_selector(move || id.into())
        .flex_none()
        .px(px(14.))
        .py(px(5.))
        .rounded(look.control())
        .border_1()
        .border_color(rgb(p.danger))
        .bg(rgb(p.danger))
        .fs_sm()
        .line_tight()
        .font_weight(FontWeight::MEDIUM)
        .text_color(rgb(p.on_accent))
        .cursor_pointer()
        .hover(|el| el.opacity(0.9))
        .child(label.to_owned())
}
