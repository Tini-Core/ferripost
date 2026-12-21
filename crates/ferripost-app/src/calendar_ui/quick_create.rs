//! The quick-create popover:
//! title, time, calendar — "More …" opens the full editor with the draft.

use std::rc::Rc;

use ferripost_core::i18n::StringKey;
use gpui::prelude::*;
use gpui::{App, Context, FontWeight, Window, div, px, rgb};

use crate::calendar_ui::types::{CalendarSummary, EventForm};
use crate::reader::ReaderEnv;

/// A quick-create callback passing the form.
pub type QuickFormHandler = Rc<dyn Fn(&EventForm, &mut Window, &mut App)>;
/// A quick-create callback.
pub type QuickHandler = Rc<dyn Fn(&mut Window, &mut App)>;

/// A text-input styled div (GPUI headless renders the value as text).
fn input_div(value: &str, placeholder: &str, p: &crate::theme::Palette) -> gpui::Div {
    div()
        .w_full()
        .px_2()
        .py_1p5()
        .rounded_md()
        .border_1()
        .border_color(rgb(p.border))
        .bg(rgb(p.raised))
        .text_sm()
        .text_color(rgb(if value.is_empty() { p.text3 } else { p.text }))
        .child(if value.is_empty() {
            placeholder.to_owned()
        } else {
            value.to_owned()
        })
}

/// The quick-create popover.
pub struct QuickCreate {
    env: ReaderEnv,
    form: EventForm,
    calendars: Vec<CalendarSummary>,
    /// Keyboard focus for the editable title field.
    title_focus: gpui::FocusHandle,
    on_save: Option<QuickFormHandler>,
    on_more: Option<QuickFormHandler>,
    on_cancel: Option<QuickHandler>,
}

impl QuickCreate {
    pub fn new(
        env: ReaderEnv,
        form: EventForm,
        calendars: Vec<CalendarSummary>,
        cx: &mut Context<Self>,
    ) -> Self {
        Self {
            env,
            form,
            calendars,
            title_focus: cx.focus_handle(),
            on_save: None,
            on_more: None,
            on_cancel: None,
        }
    }

    pub fn on_save(mut self, f: impl Fn(&EventForm, &mut Window, &mut App) + 'static) -> Self {
        self.on_save = Some(Rc::new(f));
        self
    }

    pub fn on_more(mut self, f: impl Fn(&EventForm, &mut Window, &mut App) + 'static) -> Self {
        self.on_more = Some(Rc::new(f));
        self
    }

    pub fn on_cancel(mut self, f: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        self.on_cancel = Some(Rc::new(f));
        self
    }

    /// The current draft (for tests / the composition root).
    pub fn form(&self) -> &EventForm {
        &self.form
    }

    fn save(&self, window: &mut Window, cx: &mut App) {
        if let Some(cb) = &self.on_save {
            cb(&self.form, window, cx);
        }
    }
}

impl gpui::Render for QuickCreate {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let env = self.env.clone();
        let p = env.palette();
        let on_more = self.on_more.clone();
        let on_cancel = self.on_cancel.clone();
        let cal_name = self
            .calendars
            .iter()
            .find(|c| Some(c.id) == self.form.calendar_id)
            .map(|c| c.display_name.clone())
            .unwrap_or_default();
        let when_text = if self.form.all_day {
            format!(
                "{} · {}",
                self.form.start_date.format("%Y-%m-%d"),
                env.t(StringKey::CvAllDayShort)
            )
        } else {
            format!(
                "{} {} – {}",
                self.form.start_date.format("%Y-%m-%d"),
                self.form.start_time,
                self.form.end_time
            )
        };
        let summary = self.form.summary.clone();
        let all_day = self.form.all_day;

        div()
            .id("quick-create")
            .debug_selector(|| "quick-create".into())
            .absolute()
            .top(px(80.))
            .left(px(80.))
            .w(px(320.))
            .flex()
            .flex_col()
            .gap_2()
            .p_4()
            .rounded_lg()
            .border_1()
            .border_color(rgb(p.border))
            .bg(rgb(p.raised))
            .shadow_lg()
            .child(
                div()
                    .text_xs()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(p.accent))
                    .child(env.t(StringKey::CvQuickTitle)),
            )
            // Editable title: focus + key handling, Enter saves.
            .child(
                div()
                    .id("quick-title")
                    .debug_selector(|| "quick-title".into())
                    .track_focus(&self.title_focus)
                    .cursor(gpui::CursorStyle::IBeam)
                    .on_click(cx.listener(|this, _, window, _| {
                        window.focus(&this.title_focus);
                    }))
                    .on_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, window, cx| {
                        if event.keystroke.key == "enter" {
                            cx.stop_propagation();
                            this.save(window, cx);
                            return;
                        }
                        if crate::keyboard::edit_form_field(&mut this.form.summary, event, cx) {
                            cx.stop_propagation();
                            cx.notify();
                        }
                    }))
                    .child(input_div(&summary, env.t(StringKey::CvTitlePh), p)),
            )
            .child(
                div()
                    .debug_selector(|| "quick-when".into())
                    .text_xs()
                    .text_color(rgb(p.text2))
                    .child(when_text),
            )
            // All-day toggle.
            .child(
                div()
                    .id("quick-allday")
                    .debug_selector(|| "quick-allday".into())
                    .cursor_pointer()
                    .text_xs()
                    .text_color(rgb(if all_day { p.accent } else { p.text3 }))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.form = super::with_all_day(&this.form, !this.form.all_day);
                        cx.notify();
                    }))
                    .child(env.t(StringKey::CvAllDay)),
            )
            // Calendar switcher: click cycles writable calendars.
            .child(
                div()
                    .id("quick-calendar")
                    .debug_selector(|| "quick-calendar".into())
                    .cursor_pointer()
                    .text_xs()
                    .text_color(rgb(p.text3))
                    .on_click(cx.listener(|this, _, _, cx| {
                        let writable: Vec<i64> = this
                            .calendars
                            .iter()
                            .filter(|c| !c.read_only && c.holds_events())
                            .map(|c| c.id)
                            .collect();
                        if writable.is_empty() {
                            return;
                        }
                        let current = this
                            .form
                            .calendar_id
                            .and_then(|id| writable.iter().position(|w| *w == id))
                            .map(|i| i as i64)
                            .unwrap_or(-1);
                        let next = writable[((current + 1) as usize) % writable.len()];
                        this.form.calendar_id = Some(next);
                        cx.notify();
                    }))
                    .child(cal_name),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(
                        div()
                            .id("quick-save")
                            .debug_selector(|| "quick-save".into())
                            .cursor_pointer()
                            .px_3()
                            .py_1()
                            .rounded_md()
                            .bg(rgb(p.accent))
                            .text_sm()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(rgb(p.on_accent))
                            .on_click(cx.listener(|this, _, window, cx| this.save(window, cx)))
                            .child(env.t(StringKey::CvSave)),
                    )
                    .child({
                        let form = self.form.clone();
                        let on_more = on_more.clone();
                        div()
                            .id("quick-more")
                            .debug_selector(|| "quick-more".into())
                            .cursor_pointer()
                            .text_sm()
                            .text_color(rgb(p.accent))
                            .on_click(cx.listener(move |_, _: &gpui::ClickEvent, window, cx| {
                                if let Some(cb) = &on_more {
                                    cb(&form, window, cx);
                                }
                            }))
                            .child(env.t(StringKey::CvMoreOptions))
                    })
                    .child(div().flex_1())
                    .child(
                        div()
                            .id("quick-cancel")
                            .debug_selector(|| "quick-cancel".into())
                            .cursor_pointer()
                            .text_sm()
                            .text_color(rgb(p.text3))
                            .on_click(cx.listener(move |_, _: &gpui::ClickEvent, window, cx| {
                                if let Some(cb) = &on_cancel {
                                    cb(window, cx);
                                }
                            }))
                            .child(env.t(StringKey::Cancel)),
                    ),
            )
            .text_color(rgb(p.text))
    }
}
