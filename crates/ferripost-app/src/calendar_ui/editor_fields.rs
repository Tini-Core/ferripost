//! Shared field helpers of the event editor: label functions, the field
//! wrapper and the text-input styled div.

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

/// A field that cannot be changed.
pub fn input_div(value: &str, placeholder: &str, p: &crate::theme::Palette) -> Div {
    let shown = if value.is_empty() { placeholder } else { value };
    div()
        .w_full()
        .min_h(px(31.))
        .px(px(10.))
        .py(px(6.))
        .rounded_md()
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
