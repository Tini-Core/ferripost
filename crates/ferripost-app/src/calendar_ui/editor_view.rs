//! How the event editor looks.

use crate::corners::Corners as _;
use ferripost_core::i18n::StringKey;
use gpui::prelude::*;
use gpui::{Context, Div, FontWeight, SharedString, Window, div, px, rgb};

use super::attendees_section::render_attendees_section;
use super::editor_fields::{
    alarm_label, chip, field, field_label, freq_label, input_div, tint_card,
};
use super::editor_prompts::render_prompt;
use super::event_editor::EventEditor;
use super::format::weekday_short_upper;
use super::rrule::{ALARM_PRESETS, AlarmChoice, RecurrenceEnd, RecurrenceFreq, WEEKDAYS};
use super::send_preview::{
    DetailField, render_encryption_notice, render_send_preview_line, save_action,
    save_button_label, will_send,
};
use super::time_fields::{
    Typed, calendar_select, day_input, form_select, time_fields, typed_input,
};
use super::types::Transparency;
use super::video_call_field::render_video_call_field;
use super::{with_freq, with_weekday_toggled};
use crate::icons::{IconKind, icon_with_stroke};
use crate::text_edit::TextField;
use crate::type_scale::TypeScale as _;
use crate::ui_kit::Look;

const FREQUENCIES: [RecurrenceFreq; 5] = [
    RecurrenceFreq::None,
    RecurrenceFreq::Daily,
    RecurrenceFreq::Weekly,
    RecurrenceFreq::Monthly,
    RecurrenceFreq::Yearly,
];

impl EventEditor {
    pub(super) fn look(&self) -> Look {
        Look::new(self.env.theme, self.env.palette())
    }

    /// The title, the place or the description.
    fn text_input(&self, index: usize, cx: &mut Context<Self>) -> TextField {
        let value = match index {
            0 => &self.form.summary,
            1 => &self.form.location,
            _ => &self.form.description,
        };
        TextField::bound(
            &self.text_focus[index],
            value,
            self.env.palette(),
            cx,
            move |editor, text, _| {
                let field = match index {
                    0 => &mut editor.form.summary,
                    1 => &mut editor.form.location,
                    _ => &mut editor.form.description,
                };
                *field = text.to_owned();
            },
        )
    }

    fn head(&self, cx: &mut Context<Self>) -> Div {
        let env = &self.env;
        let look = self.look();
        let p = look.palette;
        let title = if self.is_existing() {
            StringKey::CvEditorEdit
        } else {
            StringKey::CvEditorNew
        };
        div()
            .debug_selector(|| "editor-heading".into())
            .flex()
            .flex_none()
            .items_center()
            .gap(px(8.))
            .pt(px(12.))
            .px(px(18.))
            .pb(px(9.))
            .border_b_1()
            .border_color(rgb(p.border))
            .fs_sm()
            .child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(p.accent))
                    .child(env.t(title)),
            )
            .when(self.read_only, |el| {
                el.child(
                    chip(env.t(StringKey::CalReadOnly), look)
                        .border_1()
                        .border_color(rgb(p.border))
                        .text_color(rgb(p.text2)),
                )
            })
            .when(self.pending, |el| {
                el.child(
                    chip(env.t(StringKey::CvPending), look)
                        .bg(rgb(p.accent))
                        .text_color(rgb(p.on_accent)),
                )
            })
            .when(self.guests_see(DetailField::Title), |el| {
                el.child(self.changed_chip())
            })
            .child(div().flex_1())
            .child(
                look.text_button("editor-close", "×")
                    .fs_md()
                    .font_weight(FontWeight::MEDIUM)
                    .on_click(cx.listener(|editor, _, window, cx| editor.close(window, cx))),
            )
    }

    /// Guests hear of a change to this field.
    fn guests_see(&self, field: DetailField) -> bool {
        self.is_existing()
            && self.organizer_is_me
            && !self.read_only
            && !self.attendees.is_empty()
            && self.current_diff().detail_fields.contains(&field)
    }

    fn changed_chip(&self) -> Div {
        let look = self.look();
        chip(self.env.t(StringKey::IvChanged), look)
            .border_1()
            .border_color(rgb(look.palette.accent))
            .text_color(rgb(look.palette.accent))
    }

    /// A field with a mark when guests hear of its change.
    fn marked_field(&self, label: StringKey, fields: &[DetailField], child: Div) -> Div {
        let changed = fields.iter().any(|f| self.guests_see(*f));
        let marked = field(self.env.t(label), self.env.palette(), child);
        if !changed {
            return marked;
        }
        marked.relative().child(
            div()
                .absolute()
                .top_0()
                .right_0()
                .child(self.changed_chip()),
        )
    }

    pub(super) fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(close) = self.on_close.clone() {
            close(window, cx);
        }
    }

    fn body(&mut self, cx: &mut Context<Self>) -> Div {
        let env = self.env.clone();
        let look = self.look();
        let p = look.palette;
        let enabled = !self.read_only;
        let form = self.form.clone();

        let title = if enabled {
            self.text_input(0, cx)
                .placeholder(env.t(StringKey::CvTitlePh))
                .into_any_element()
        } else {
            form.summary.clone().into_any_element()
        };
        let when = time_fields(&env, &form, &self.fields, enabled, cx);
        let calendar = calendar_select(
            &self.calendars,
            self.is_existing(),
            &form,
            &self.fields,
            look,
            cx,
        );
        let invited = self
            .scheduling_info
            .as_ref()
            .is_some_and(|i| i.invitation.is_some());
        let organizes = self.organizer_is_me && enabled;
        let unsaved = self.current_diff().any();
        let foreign = !self.organizer_is_me && self.stored_organizer.is_some();
        let guests = (!self.attendees.is_empty() || organizes || invited || foreign)
            .then(|| render_attendees_section(self, unsaved, cx));
        let message = (enabled && will_send(&self.current_preview()) && !self.silent)
            .then(|| self.guest_message(cx));
        let video_call = render_video_call_field(self, &self.vc_paste_focus.clone(), cx);
        let place = if enabled {
            self.text_input(1, cx).compact().into_any_element()
        } else {
            input_div(&form.location, "", p).into_any_element()
        };
        let description = if enabled {
            self.text_input(2, cx)
                .multiline()
                .max_chars(5000)
                .compact()
                .into_any_element()
        } else {
            input_div(&form.description, "", p).into_any_element()
        };

        div()
            .flex()
            .flex_col()
            .pt(px(4.))
            .px(px(18.))
            .pb(px(14.))
            .children(self.thread_note().map(|note| {
                div()
                    .debug_selector(|| "from-thread-note".into())
                    .flex()
                    .items_start()
                    .gap(px(8.))
                    .mt(px(6.))
                    .mb(px(4.))
                    .px(px(10.))
                    .py(px(8.))
                    .corner(4.)
                    .border_1()
                    .border_color(rgb(p.border))
                    .bg(rgb(p.pane))
                    .fs_sm()
                    .line_height(gpui::relative(1.45))
                    .text_color(rgb(p.text2))
                    .child(div().mt(px(2.)).child(icon_with_stroke(
                        IconKind::Info,
                        14.,
                        2.1,
                        rgb(p.text2),
                    )))
                    .child(div().flex_1().min_w_0().child(note))
            }))
            .child(
                div()
                    .debug_selector(|| "event-text-0".into())
                    .pt(px(8.))
                    .pb(px(6.))
                    .border_b_1()
                    .border_color(rgb(p.border))
                    .fs_xl()
                    .line_tight()
                    .font_weight(FontWeight::MEDIUM)
                    .child(title),
            )
            .child(field(env.t(StringKey::CvWhen), p, div().child(when)))
            .child(field(
                env.t(StringKey::CvCalendar),
                p,
                div().child(calendar).when(self.is_existing(), |el| {
                    el.child(
                        div()
                            .mt(px(4.))
                            .fs_xs()
                            .text_color(rgb(p.text3))
                            .child(env.t(StringKey::CvCalendarFixed)),
                    )
                }),
            ))
            .children(guests)
            .children(message)
            .child(
                self.marked_field(
                    StringKey::CvLocation,
                    &[DetailField::Place, DetailField::Link],
                    div()
                        .debug_selector(|| "event-text-1".into())
                        .child(place)
                        .child(video_call),
                ),
            )
            .child(
                self.marked_field(
                    StringKey::CvDescription,
                    &[DetailField::Notes],
                    div()
                        .debug_selector(|| "event-text-2".into())
                        .min_h(px(84.))
                        .child(description),
                ),
            )
            .child(self.details(cx))
    }

    /// Goes out with this one mail and is not kept with the event.
    fn guest_message(&self, cx: &mut Context<Self>) -> Div {
        let env = &self.env;
        let p = env.palette();
        let input = TextField::bound(
            &self.guest_msg_focus,
            &self.guest_msg_text,
            p,
            cx,
            |editor, text, _| editor.guest_msg_text = text.to_owned(),
        );
        div()
            .debug_selector(|| "guest-message-field".into())
            .mt(px(14.))
            .child(field_label(env, StringKey::IvMessage, true))
            .child(input.multiline().max_chars(2000).compact().min_height(70.))
            .child(
                div()
                    .mt(px(4.))
                    .fs_xs()
                    .line_height(gpui::relative(1.45))
                    .text_color(rgb(p.text3))
                    .child(env.t(StringKey::IvMessageHelp)),
            )
    }

    /// Repeat, reminder and "show as" side by side, then what belongs to a series.
    fn details(&self, cx: &mut Context<Self>) -> Div {
        let env = &self.env;
        let look = self.look();
        let form = &self.form;
        let fields = &self.fields;
        let enabled = !self.read_only;

        let repeat = if form.rec_custom.is_some() {
            let custom = vec![env.t(StringKey::CvRecCustom).into()];
            form_select(
                "event-repeat",
                custom,
                Some(0),
                false,
                look,
                fields,
                cx,
                |_, _| {},
            )
        } else {
            let options = FREQUENCIES
                .map(|freq| freq_label(env, freq).into())
                .to_vec();
            let chosen = FREQUENCIES.iter().position(|freq| *freq == form.rec.freq);
            form_select(
                "event-repeat",
                options,
                chosen,
                enabled,
                look,
                fields,
                cx,
                |form, i| *form = with_freq(form, FREQUENCIES[i]),
            )
        };

        let mut alarms: Vec<SharedString> = ALARM_PRESETS
            .iter()
            .map(|(id, _)| alarm_label(env, id).into())
            .collect();
        let alarm_id = form.alarm.id();
        let mut alarm = ALARM_PRESETS.iter().position(|(id, _)| *id == alarm_id);
        if form.alarm == AlarmChoice::Custom {
            let count = self.alarm_count.to_string();
            alarms.push(env.fmt(StringKey::CvAlarmCustom, &[("n", &count)]).into());
            alarm = Some(ALARM_PRESETS.len());
        }
        let alarm = form_select(
            "event-alarm",
            alarms,
            alarm,
            enabled,
            look,
            fields,
            cx,
            |form, i| {
                // The last entry stands for reminders that stay as they are.
                if let Some((id, _)) = ALARM_PRESETS.get(i) {
                    form.alarm = AlarmChoice::from_id(id);
                }
            },
        );

        let show_as = form_select(
            "event-show-as",
            vec![
                env.t(StringKey::CvBusy).into(),
                env.t(StringKey::CvFree).into(),
            ],
            Some(usize::from(form.transparency == Transparency::Transparent)),
            enabled,
            look,
            fields,
            cx,
            |form, i| {
                form.transparency = if i == 0 {
                    Transparency::Opaque
                } else {
                    Transparency::Transparent
                };
            },
        );

        let column = |label, select| {
            field(env.t(label), look.palette, div().child(select))
                .flex_1()
                .min_w_0()
                .mt_0()
        };
        div()
            .mt(px(14.))
            .child(
                div()
                    .debug_selector(|| "recurrence-freq".into())
                    .flex()
                    .gap(px(8.))
                    .child(column(StringKey::CvRepeat, repeat))
                    .child(column(StringKey::CvAlarm, alarm))
                    .child(column(StringKey::CvShowAs, show_as)),
            )
            .children(self.series_details(cx))
    }

    fn series_details(&self, cx: &mut Context<Self>) -> Option<Div> {
        let env = &self.env;
        let look = self.look();
        let p = look.palette;
        let enabled = !self.read_only;
        let rec = &self.form.rec;

        if let Some(rule) = &self.form.rec_custom {
            let replace = look
                .text_button("rec-replace", env.t(StringKey::CvRecReplace))
                .on_click(cx.listener(|editor, _, _, cx| {
                    editor.form.rec_custom = None;
                    cx.notify();
                }));
            return Some(
                tint_card(look)
                    .debug_selector(|| "recurrence-custom".into())
                    .mt(px(8.))
                    .fs_xs()
                    .child(
                        div()
                            .text_color(rgb(p.text2))
                            .child(env.t(StringKey::CvRecCustom)),
                    )
                    .child(div().mt(px(4.)).child(rule.clone()))
                    .when(enabled, |el| el.child(div().flex().child(replace))),
            );
        }
        let unit = match rec.freq {
            RecurrenceFreq::None => return None,
            RecurrenceFreq::Daily => StringKey::CvUnitDay,
            RecurrenceFreq::Weekly => StringKey::CvUnitWeek,
            RecurrenceFreq::Monthly => StringKey::CvUnitMonth,
            RecurrenceFreq::Yearly => StringKey::CvUnitYear,
        };
        let typed = |field, value: String, cx: &mut Context<Self>| {
            typed_input(field, value, enabled, &self.fields, p, cx)
        };
        let row = || div().flex().items_center().gap(px(8.)).fs_xs();

        let interval = row()
            .child(env.t(StringKey::CvEvery))
            .child(typed(Typed::Interval, rec.interval.to_string(), cx))
            .child(env.t(unit));

        let monday = chrono::NaiveDate::default() + chrono::Days::new(4);
        let days = WEEKDAYS.iter().enumerate().map(|(i, &day)| {
            let on = rec.byday.iter().any(|d| d == day);
            let name = weekday_short_upper(env.lang, monday + chrono::Days::new(i as u64));
            let mut chars = name.chars();
            let name: String = chars
                .next()
                .into_iter()
                .chain(chars.take(1).flat_map(char::to_lowercase))
                .collect();
            div()
                .id(("rec-day", i))
                .debug_selector(move || format!("rec-day-{day}"))
                .flex()
                .items_center()
                .justify_center()
                .w(px(30.))
                .h(px(24.))
                .rounded(look.control())
                .border_1()
                .font_weight(FontWeight::MEDIUM)
                .map(|el| {
                    if on {
                        el.border_color(rgb(p.accent))
                            .bg(rgb(p.accent))
                            .text_color(rgb(p.on_accent))
                    } else {
                        el.border_color(rgb(p.border)).text_color(rgb(p.text2))
                    }
                })
                .when(enabled, |el| {
                    el.cursor_pointer()
                        .on_click(cx.listener(move |editor, _, _, cx| {
                            with_weekday_toggled(&mut editor.form, day);
                            cx.notify();
                        }))
                })
                .child(name)
        });
        let days = (rec.freq == RecurrenceFreq::Weekly).then(|| {
            row()
                .debug_selector(|| "recurrence-days".into())
                .gap(px(4.))
                .children(days.collect::<Vec<_>>())
        });

        let end = match rec.end {
            RecurrenceEnd::Never => 0,
            RecurrenceEnd::Until(_) => 1,
            RecurrenceEnd::Count(_) => 2,
        };
        let ends = form_select(
            "event-rec-end",
            [
                StringKey::CvEndNever,
                StringKey::CvEndUntil,
                StringKey::CvEndCount,
            ]
            .map(|key| env.t(key).into())
            .to_vec(),
            Some(end),
            enabled,
            look,
            &self.fields,
            cx,
            |form, i| {
                form.rec.end = match i {
                    0 => RecurrenceEnd::Never,
                    1 => RecurrenceEnd::Until(form.start_date + chrono::Days::new(30)),
                    _ => RecurrenceEnd::Count(10),
                };
            },
        );
        let end_value = match &rec.end {
            RecurrenceEnd::Never => None,
            RecurrenceEnd::Until(day) => Some(typed(Typed::Until, day_input(env.lang, *day), cx)),
            RecurrenceEnd::Count(n) => Some(typed(Typed::Count, n.to_string(), cx)),
        };
        Some(
            div()
                .flex()
                .flex_col()
                .gap(px(8.))
                .mt(px(8.))
                .child(interval)
                .children(days)
                .child(
                    row()
                        .child(div().flex_none().w(px(140.)).child(ends))
                        .children(end_value),
                ),
        )
    }

    /// The error or question, then the buttons.
    fn foot(&mut self, cx: &mut Context<Self>) -> Div {
        let env = self.env.clone();
        let look = self.look();
        let p = look.palette;
        let enabled = !self.read_only;
        let error = self.validated_form().err();
        let foot = div()
            .debug_selector(|| "editor-footer".into())
            .flex_none()
            .pt(px(10.))
            .px(px(18.))
            .pb(px(12.))
            .border_t_1()
            .border_color(rgb(p.border))
            .children(error.map(|error| {
                div()
                    .mb(px(8.))
                    .fs_xs()
                    .text_color(rgb(p.accent))
                    .child(env.t(error))
            }));
        if let Some(prompt) = self.prompt.clone() {
            return foot.child(render_prompt(self, &prompt, cx));
        }

        let preview = self.current_preview();
        let line = enabled
            .then(|| render_send_preview_line(self, &preview, cx))
            .flatten();
        let can_save = error.is_none() && self.form.calendar_id.is_some();
        let save_label = save_button_label(&env, save_action(&preview));
        let unencrypted = enabled
            && !self.silent
            && will_send(&preview)
            && self.video_call.settings.require_encryption;
        let publish = self.is_existing()
            && self.organizer_is_me
            && enabled
            && !self.current_diff().any()
            && self.on_publish_event.is_some();
        let leave = if enabled {
            StringKey::Cancel
        } else {
            StringKey::CvClose
        };
        foot.when(unencrypted, |el| el.child(render_encryption_notice(&env)))
            .children(line)
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(12.))
                    .when(enabled, |el| {
                        el.child(
                            look.small_primary("editor-save", save_label, can_save)
                                .child(div().opacity(0.6).child("⌘↵"))
                                .track_focus(&self.save_focus)
                                .when(can_save, |el| {
                                    el.on_click(cx.listener(|editor, _, window, cx| {
                                        editor.handle_save_clicked(window, cx);
                                    }))
                                }),
                        )
                    })
                    .child(
                        look.text_button("editor-cancel", env.t(leave)).on_click(
                            cx.listener(|editor, _, window, cx| editor.close(window, cx)),
                        ),
                    )
                    .when(publish, |el| {
                        el.child(
                            look.text_button("editor-publish", env.t(StringKey::OtInfoOpen))
                                .on_click(cx.listener(|editor, _, _, cx| {
                                    editor.open_publish_prompt(cx);
                                })),
                        )
                    })
                    .when(enabled && self.is_existing(), |el| {
                        el.child(div().flex_1()).child(
                            look.text_button("editor-delete", env.t(StringKey::CvDelete))
                                .text_color(rgb(p.danger))
                                .on_click(cx.listener(|editor, _, window, cx| {
                                    editor.request_delete(window, cx);
                                })),
                        )
                    }),
            )
    }
}

impl gpui::Render for EventEditor {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.fields.drop_left_drafts(window);
        self.commit_left_addresses(window);
        self.take_focus(window, cx);
        let look = self.look();
        let p = look.palette;
        div()
            .id("event-editor")
            .debug_selector(|| "event-editor".into())
            .flex()
            .flex_col()
            .size_full()
            .min_h_0()
            .bg(rgb(p.content))
            .border_l_1()
            .border_color(rgb(p.border))
            .text_color(rgb(p.text))
            .on_key_down(
                cx.listener(|editor, event: &gpui::KeyDownEvent, window, cx| {
                    let key = &event.keystroke;
                    if key.key == "enter" && key.modifiers.secondary(cx) && editor.prompt.is_none()
                    {
                        cx.stop_propagation();
                        editor.handle_save_clicked(window, cx);
                    }
                }),
            )
            .child(self.head(cx))
            .child(
                div()
                    .id("event-editor-body")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .child(self.body(cx)),
            )
            .child(self.foot(cx))
    }
}
