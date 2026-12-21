//! The calendar center sheet: top toolbar (Day/Week/Month segmented
//! toggle, Today/Prev/Next buttons, formatted date range, New Event CTA) plus
//! switching between `TimeGrid`, `MonthGrid` and `DeclinedList`.

use std::rc::Rc;

use chrono::NaiveDate;
use ferripost_core::i18n::StringKey;
use gpui::prelude::*;
use gpui::{App, Context, Div, FontWeight, Window, div, px, rgb};

use crate::calendar_ui::dates::{month_grid, view_days};
use crate::calendar_ui::format::{period_title, week_label};
use crate::calendar_ui::state::{CalendarState, CalendarViewMode};
use crate::calendar_ui::types::{CalendarSummary, DeclinedEvent};
use crate::reader::ReaderEnv;

/// From this viewport width the editor docks next to the grid, otherwise it
/// renders as an overlay panel (`DOCK_MIN_WIDTH`).
pub const DOCK_MIN_WIDTH: f32 = 900.;

/// A sheet callback.
pub type SheetHandler = Rc<dyn Fn(&mut Window, &mut App)>;
/// A sheet callback passing a mode.
pub type ModeHandler = Rc<dyn Fn(CalendarViewMode, &mut Window, &mut App)>;
/// A sheet callback passing a direction (+1/−1).
pub type ShiftHandler = Rc<dyn Fn(i64, &mut Window, &mut App)>;
/// A sheet callback passing a declined event ID and an action.
pub type DeclinedHandler = Rc<dyn Fn(i64, DeclinedAction, &mut Window, &mut App)>;

/// An action on a Declined-list row.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DeclinedAction {
    /// Restore with an answer (`ACCEPTED`/`TENTATIVE`) or silently (`None`).
    Restore(Option<crate::calendar_ui::types::RsvpPartstat>),
    /// Undo a held restore.
    Undo,
    /// Restore now (skip the undo window).
    RestoreNow,
    /// Delete the entry.
    Delete,
}

/// The calendar center sheet: toolbar + grid switcher + declined list.
pub struct CalendarSheet {
    pub(crate) env: ReaderEnv,
    state: CalendarState,
    time_scroll: gpui::ScrollHandle,
    calendars: Vec<CalendarSummary>,
    declined: Vec<DeclinedEvent>,
    pub(crate) events: Vec<super::CalendarInstance>,
    editor: Option<gpui::Entity<super::EventEditor>>,
    /// The quick-create popover (when a grid slot is being created).
    quick: Option<gpui::Entity<super::QuickCreate>>,
    can_create: bool,
    any_declined: bool,
    show_declined: bool,
    /// No calendar account is connected at all (drives the onboarding state).
    no_account: bool,
    /// Which Declined row's RestoreMenu is open (row index).
    restore_menu_open: Option<usize>,
    /// The "Empty list" inline confirmation is showing.
    confirm_empty: bool,
    /// Measured viewport width (drives docked vs overlay editor).
    viewport_width: f32,
    /// Measured viewport height (drives month-grid rows per cell).
    viewport_height: f32,
    on_mode: Option<ModeHandler>,
    on_shift: Option<ShiftHandler>,
    on_today: Option<SheetHandler>,
    on_new: Option<SheetHandler>,
    on_toggle_show_declined: Option<SheetHandler>,
    on_close_declined: Option<SheetHandler>,
    on_declined_action: Option<DeclinedHandler>,
    on_empty_declined: Option<SheetHandler>,
    on_open_settings: Option<SheetHandler>,
}

pub(crate) enum EditorEvent {
    /// A create slot: (day, start_min, end_min, all_day).
    Create(NaiveDate, i64, i64, bool),
    Open(Box<super::CalendarInstance>),
    Save(Box<super::EventForm>, Option<i64>),
    SaveRequest(Box<super::SaveEventRequest>, Option<i64>),
    Delete(i64),
    DeleteRequest(i64, super::DeleteEventRequest),
    RemindGuests(i64, Vec<String>, Option<String>),
    ResendGuest(i64, String),
    PublishEvent(i64, Vec<String>, Option<String>),
    QueryContacts(String),
    InlineRsvp(i64, super::RsvpPartstat),
    OpenInviteSettings,
    OpenProposalThread(String),
    /// QuickCreate "More …": open the full editor with this draft form.
    OpenNew(Box<super::EventForm>),
}
impl gpui::EventEmitter<EditorEvent> for CalendarSheet {}
impl gpui::EventEmitter<super::CalendarAction> for CalendarSheet {}
impl gpui::EventEmitter<NaiveDate> for CalendarSheet {}

impl CalendarSheet {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        env: ReaderEnv,
        state: CalendarState,
        calendars: Vec<CalendarSummary>,
        declined: Vec<DeclinedEvent>,
        can_create: bool,
        any_declined: bool,
        show_declined: bool,
        _cx: &mut Context<Self>,
    ) -> Self {
        let time_scroll = gpui::ScrollHandle::new();
        time_scroll.set_offset(gpui::point(px(0.), px(8. - 7. * super::HOUR_H)));
        let no_account = calendars.is_empty();
        Self {
            time_scroll,
            env,
            state,
            calendars,
            declined,
            events: Vec::new(),
            editor: None,
            quick: None,
            can_create,
            any_declined,
            show_declined,
            no_account,
            restore_menu_open: None,
            confirm_empty: false,
            viewport_width: 1440.,
            viewport_height: 900.,
            on_mode: None,
            on_shift: None,
            on_today: None,
            on_new: None,
            on_toggle_show_declined: None,
            on_close_declined: None,
            on_declined_action: None,
            on_empty_declined: None,
            on_open_settings: None,
        }
    }

    pub fn on_mode(
        mut self,
        f: impl Fn(CalendarViewMode, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_mode = Some(Rc::new(f));
        self
    }

    pub fn on_shift(mut self, f: impl Fn(i64, &mut Window, &mut App) + 'static) -> Self {
        self.on_shift = Some(Rc::new(f));
        self
    }

    pub fn on_today(mut self, f: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        self.on_today = Some(Rc::new(f));
        self
    }

    pub fn on_new(mut self, f: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        self.on_new = Some(Rc::new(f));
        self
    }

    pub fn on_toggle_show_declined(mut self, f: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        self.on_toggle_show_declined = Some(Rc::new(f));
        self
    }

    pub fn on_close_declined(mut self, f: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        self.on_close_declined = Some(Rc::new(f));
        self
    }

    pub fn on_declined_action(
        mut self,
        f: impl Fn(i64, DeclinedAction, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_declined_action = Some(Rc::new(f));
        self
    }

    pub fn on_empty_declined(mut self, f: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        self.on_empty_declined = Some(Rc::new(f));
        self
    }

    pub fn on_open_settings(mut self, f: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        self.on_open_settings = Some(Rc::new(f));
        self
    }

    /// Wire handlers after construction (the composition root builds the
    /// sheet before the shell can supply callbacks).
    pub fn set_on_toggle_show_declined(&mut self, f: impl Fn(&mut Window, &mut App) + 'static) {
        self.on_toggle_show_declined = Some(Rc::new(f));
    }

    pub fn set_on_close_declined(&mut self, f: impl Fn(&mut Window, &mut App) + 'static) {
        self.on_close_declined = Some(Rc::new(f));
    }

    pub fn set_on_declined_action(
        &mut self,
        f: impl Fn(i64, DeclinedAction, &mut Window, &mut App) + 'static,
    ) {
        self.on_declined_action = Some(Rc::new(f));
    }

    pub fn set_on_empty_declined(&mut self, f: impl Fn(&mut Window, &mut App) + 'static) {
        self.on_empty_declined = Some(Rc::new(f));
    }

    pub fn set_on_open_settings(&mut self, f: impl Fn(&mut Window, &mut App) + 'static) {
        self.on_open_settings = Some(Rc::new(f));
    }

    /// Replace the Declined-list rows.
    pub fn set_declined(&mut self, declined: Vec<DeclinedEvent>, cx: &mut Context<Self>) {
        self.any_declined = !declined.is_empty();
        self.declined = declined;
        cx.notify();
    }

    /// Set the "Show declined" toggle state.
    pub fn set_show_declined(&mut self, show: bool, cx: &mut Context<Self>) {
        self.show_declined = show;
        cx.notify();
    }

    /// Set whether no calendar account is connected (onboarding state).
    pub fn set_no_account(&mut self, no_account: bool, cx: &mut Context<Self>) {
        self.no_account = no_account;
        cx.notify();
    }

    /// Set the measured viewport width (drives docked vs overlay editor) and
    /// propagate it to the open editor.
    pub fn set_viewport_width(&mut self, width: f32, cx: &mut Context<Self>) {
        self.viewport_width = width;
        if let Some(editor) = &self.editor {
            editor.update(cx, |editor, cx| editor.set_viewport_width(width, cx));
        }
        cx.notify();
    }

    /// Set the measured viewport size (width drives docking, height drives the
    /// month-grid rows per cell and the time-grid column width estimate).
    pub fn set_viewport_size(&mut self, width: f32, height: f32, cx: &mut Context<Self>) {
        self.viewport_height = height;
        self.set_viewport_width(width, cx);
    }

    pub(crate) fn apply_env(&mut self, env: ReaderEnv, cx: &mut Context<Self>) {
        self.env = env.clone();
        if let Some(editor) = &self.editor {
            editor.update(cx, |editor, cx| {
                editor.env = env;
                cx.notify();
            });
        }
        cx.notify();
    }

    pub(crate) fn refresh_calendars(&mut self, calendars: &[CalendarSummary]) {
        self.can_create = calendars.iter().any(|c| !c.read_only && c.holds_events());
        self.calendars = calendars.to_vec();
    }

    /// Replace the state snapshot.
    pub fn set_state(&mut self, state: CalendarState, cx: &mut Context<Self>) {
        if state.editor_state.is_none() {
            self.editor = None;
        }
        if state.quick_create.is_none() {
            self.quick = None;
        }
        self.show_declined = state.show_declined;
        self.state = state;
        cx.notify();
    }

    pub(crate) fn dismiss_editor_dialog(&self, cx: &mut Context<Self>) -> bool {
        self.editor
            .as_ref()
            .is_some_and(|editor| editor.update(cx, |view, cx| view.dismiss_dialog(cx)))
    }

    pub(crate) fn edit(
        &mut self,
        form: super::EventForm,
        instance: Option<&super::CalendarInstance>,
        read_only: bool,
        cx: &mut Context<Self>,
    ) {
        self.edit_with_attendees(form, instance, read_only, Vec::new(), true, cx);
    }

    pub(crate) fn editor(&self) -> Option<&gpui::Entity<super::EventEditor>> {
        self.editor.as_ref()
    }

    /// Open the editor with the event's existing attendees and whether the
    /// user organizes it (parsed from the stored ICS by the shell).
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn edit_with_attendees(
        &mut self,
        form: super::EventForm,
        instance: Option<&super::CalendarInstance>,
        read_only: bool,
        attendees: Vec<super::CalendarAttendee>,
        organizer_is_me: bool,
        cx: &mut Context<Self>,
    ) {
        let id = instance.map(|i| i.object_id);
        let series = instance.filter(|i| i.recurrence_id.is_some()).cloned();
        let sheet = cx.weak_entity();
        let save = cx.weak_entity();
        let save_req = save.clone();
        let delete = save.clone();
        let delete_req = save.clone();
        let close = save.clone();
        let remind_one = save.clone();
        let remind_many = save.clone();
        let publish = save.clone();
        let query_contacts = save.clone();
        let rsvp = save.clone();
        let open_settings = save.clone();
        let open_proposal = save.clone();
        self.editor = Some(cx.new(|cx| {
            let calendar = id.and(form.calendar_id);
            let recurring = id.is_some()
                && (form.rec_custom.is_some() || form.rec.freq != super::RecurrenceFreq::None);
            super::EventEditor::new(
                self.env.clone(),
                form,
                self.calendars.clone(),
                attendees,
                calendar,
                read_only,
                recurring,
                organizer_is_me,
                cx,
            )
            .with_series_action(series.map(|mut event| {
                event.recurrence_id = None;
                Rc::new(move |_: &mut Window, cx: &mut App| {
                    let _ = sheet.update(cx, |_, cx| {
                        cx.emit(EditorEvent::Open(Box::new(event.clone())))
                    });
                }) as SheetHandler
            }))
            .on_close(move |_, cx| {
                let _ = close.update(cx, |_, cx| cx.emit(super::CalendarAction::Escape));
            })
            .on_save(move |form, _, cx| {
                let _ = save.update(cx, |_, cx| {
                    cx.emit(EditorEvent::Save(Box::new(form.clone()), id))
                });
            })
            .on_save_request(move |req, _, cx| {
                let _ = save_req.update(cx, |_, cx| {
                    cx.emit(EditorEvent::SaveRequest(Box::new(req.clone()), id))
                });
            })
            .on_delete(move |_, cx| {
                if let Some(id) = id {
                    let _ = delete.update(cx, |_, cx| cx.emit(EditorEvent::Delete(id)));
                }
            })
            .on_delete_request(move |req, _, cx| {
                if let Some(id) = id {
                    let _ =
                        delete_req.update(cx, |_, cx| cx.emit(EditorEvent::DeleteRequest(id, req)));
                }
            })
            .on_remind_attendee(move |email, _, cx| {
                if let Some(id) = id {
                    let _ = remind_one.update(cx, |_, cx| {
                        cx.emit(EditorEvent::ResendGuest(id, email.to_owned()))
                    });
                }
            })
            .on_remind_guests(move |emails, msg, _, cx| {
                if let Some(id) = id {
                    let _ = remind_many.update(cx, |_, cx| {
                        cx.emit(EditorEvent::RemindGuests(
                            id,
                            emails.to_vec(),
                            msg.map(str::to_owned),
                        ))
                    });
                }
            })
            .on_publish_event(move |recipients, msg, _, cx| {
                if let Some(id) = id {
                    let _ = publish.update(cx, |_, cx| {
                        cx.emit(EditorEvent::PublishEvent(
                            id,
                            recipients.to_vec(),
                            msg.map(str::to_owned),
                        ))
                    });
                }
            })
            .on_query_contacts(move |query, _, cx| {
                let _ = query_contacts.update(cx, |_, cx| {
                    cx.emit(EditorEvent::QueryContacts(query.to_owned()))
                });
            })
            .on_rsvp(move |inv_id, partstat, _, cx| {
                let _ = rsvp.update(cx, |_, cx| {
                    cx.emit(EditorEvent::InlineRsvp(inv_id, partstat))
                });
            })
            .on_open_invite_settings(move |_, cx| {
                let _ = open_settings.update(cx, |_, cx| cx.emit(EditorEvent::OpenInviteSettings));
            })
            .on_open_proposal_thread(move |tk, _, cx| {
                let _ = open_proposal.update(cx, |_, cx| {
                    cx.emit(EditorEvent::OpenProposalThread(tk.to_owned()))
                });
            })
        }));
        cx.notify();
    }

    /// Open the quick-create popover with a draft form for a grid slot.
    pub(crate) fn open_quick(&mut self, form: super::EventForm, cx: &mut Context<Self>) {
        let save = cx.weak_entity();
        let more = cx.weak_entity();
        let cancel = cx.weak_entity();
        let calendars = self.calendars.clone();
        self.quick = Some(cx.new(|cx| {
            super::QuickCreate::new(self.env.clone(), form, calendars, cx)
                .on_save(move |form, _, cx| {
                    let _ = save.update(cx, |sheet, cx| {
                        sheet.quick = None;
                        cx.emit(EditorEvent::Save(Box::new(form.clone()), None));
                    });
                })
                .on_more(move |form, _, cx| {
                    let _ = more.update(cx, |sheet, cx| {
                        sheet.quick = None;
                        cx.emit(EditorEvent::OpenNew(Box::new(form.clone())));
                    });
                })
                .on_cancel(move |_, cx| {
                    let _ = cancel.update(cx, |sheet, cx| {
                        sheet.quick = None;
                        cx.emit(super::CalendarAction::Escape);
                    });
                })
        }));
        cx.notify();
    }

    /// Whether the editor would dock (>= 900px) at the current width.
    pub fn editor_docked(&self) -> bool {
        self.viewport_width >= DOCK_MIN_WIDTH
    }

    fn render_grid(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let state = &self.state;
        let env = self.env.clone();
        // Base colors from the calendar list, with the user's overrides applied.
        let mut colors = super::color_map_of(&self.calendars);
        for (id, override_color) in &state.color_overrides {
            if let Some(hex) = override_color.as_deref().and_then(super::parse_hex_color) {
                colors.insert(*id, hex);
            }
        }
        let selected = state.selected_key.clone();
        let events = self.events.clone();
        let sheet = cx.weak_entity();
        let open = move |event: &super::CalendarInstance, _: &mut Window, cx: &mut App| {
            let _ = sheet.update(cx, |_, cx| {
                cx.emit(EditorEvent::Open(Box::new(event.clone())))
            });
        };
        let on_day = cx.weak_entity();
        let day_click = move |day, _: &mut Window, cx: &mut App| {
            let _ = on_day.update(cx, |_, cx| cx.emit(day));
        };
        let target = cx.weak_entity();
        let create = move |day, start, end, all_day, cx: &mut App| {
            let _ = target.update(cx, |_, cx| {
                cx.emit(EditorEvent::Create(day, start, end, all_day))
            });
        };
        // Measured geometry, derived from the viewport instead of hardcoded
        // constants: the day-column width (cascade vs side-by-side) and the
        // month-grid visible rows per cell. The center pane sits beside the
        // sidebar/rail, so a chrome allowance is subtracted.
        let pane_w = (self.viewport_width - 320.).max(360.);
        let pane_h = (self.viewport_height - 160.).max(240.);
        match state.mode {
            CalendarViewMode::Month => {
                // Six week rows; each chip row is ~22px below the day number.
                let row_h = pane_h / 6.;
                let per_cell = (((row_h - 26.) / 22.).floor() as usize).clamp(1, 6);
                cx.new(|cx| {
                    super::MonthGrid::new(
                        env,
                        sheet_weeks(state),
                        state.anchor_date,
                        events,
                        colors,
                        selected,
                        self.can_create,
                        cx,
                    )
                    .with_per_cell(per_cell)
                    // A month-cell click creates an all-day event on that day.
                    .on_create(move |day, _, cx| create(day, 0, 1440, true, cx))
                    .on_day_click(day_click)
                    .on_open(open)
                })
                .into_any_element()
            }
            _ => {
                let days = view_days(state.mode, state.anchor_date);
                let n = days.len().max(1) as f32;
                let col_width = ((pane_w - super::GUTTER) / n).clamp(48., 320.);
                cx.new(|cx| {
                    super::TimeGrid::new(env, days, events, colors, selected, self.can_create, cx)
                        .with_scroll(self.time_scroll.clone())
                        .with_col_width(col_width)
                        .on_create(move |day, start, end, all_day, _, cx| {
                            create(day, start, end, all_day, cx)
                        })
                        .on_day_click(day_click)
                        .on_open(open)
                })
                .into_any_element()
            }
        }
    }

    fn toolbar(&self, cx: &mut Context<Self>) -> Div {
        let env = &self.env;
        let p = env.palette();
        let state = &self.state;
        let anchor = state.anchor_date;
        let days = view_days(state.mode, anchor);
        let title = period_title(env.lang, state.mode, anchor, &days);
        let today = env.now.date_naive();
        let today_shown = days.contains(&today);

        let on_shift = self.on_shift.clone();
        let on_today = self.on_today.clone();
        let on_mode = self.on_mode.clone();
        let on_new = self.on_new.clone();
        let on_toggle_declined = self.on_toggle_show_declined.clone();
        let can_create = self.can_create;
        let any_declined = self.any_declined;
        let show_declined = self.show_declined;

        let mut mode_buttons: Vec<Div> = Vec::new();
        for (i, &m) in CalendarViewMode::ALL.iter().enumerate() {
            let on_mode = on_mode.clone();
            let active = state.mode == m;
            let label = match m {
                CalendarViewMode::Day => env.t(StringKey::CvDay),
                CalendarViewMode::Week => env.t(StringKey::CvWeek),
                CalendarViewMode::Month => env.t(StringKey::CvMonth),
            };
            mode_buttons.push(
                div().child(
                    div()
                        .id(crate::calendar_ui::blocks::named_id("cal-mode", i))
                        .debug_selector(|| format!("cal-mode-{}", m.key_hint()))
                        .cursor_pointer()
                        .px_2()
                        .py_1()
                        .text_xs()
                        .font_weight(FontWeight::MEDIUM)
                        .rounded_sm()
                        .when(active, |el| {
                            el.bg(rgb(p.accent)).text_color(rgb(p.on_accent))
                        })
                        .when(!active, |el| el.text_color(rgb(p.text2)))
                        .on_click(cx.listener(move |_, _: &gpui::ClickEvent, window, cx| {
                            if let Some(cb) = &on_mode {
                                cb(m, window, cx);
                            }
                        }))
                        .child(label),
                ),
            );
        }

        div()
            .debug_selector(|| "cal-toolbar".into())
            .flex()
            .flex_none()
            .flex_wrap()
            .items_center()
            .gap_3()
            .border_b_1()
            .border_color(rgb(p.border))
            .px_4()
            .py_2()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .child({
                        let on_shift = on_shift.clone();
                        div()
                            .id("cal-prev")
                            .debug_selector(|| "cal-prev".into())
                            .cursor_pointer()
                            .px_2()
                            .py_1()
                            .rounded_sm()
                            .text_color(rgb(p.text2))
                            .on_click(cx.listener(move |_, _: &gpui::ClickEvent, window, cx| {
                                if let Some(cb) = &on_shift {
                                    cb(-1, window, cx);
                                }
                            }))
                            .child("‹")
                    })
                    .child({
                        let on_shift = on_shift.clone();
                        div()
                            .id("cal-next")
                            .debug_selector(|| "cal-next".into())
                            .cursor_pointer()
                            .px_2()
                            .py_1()
                            .rounded_sm()
                            .text_color(rgb(p.text2))
                            .on_click(cx.listener(move |_, _: &gpui::ClickEvent, window, cx| {
                                if let Some(cb) = &on_shift {
                                    cb(1, window, cx);
                                }
                            }))
                            .child("›")
                    }),
            )
            .child(
                div()
                    .id("cal-today")
                    .debug_selector(|| "cal-today".into())
                    .cursor_pointer()
                    .px_2()
                    .py_1()
                    .rounded_sm()
                    .text_sm()
                    .text_color(rgb(if today_shown { p.accent } else { p.text2 }))
                    .when(today_shown, |el| el.font_weight(FontWeight::SEMIBOLD))
                    .on_click(cx.listener(move |_, _: &gpui::ClickEvent, window, cx| {
                        if let Some(cb) = &on_today {
                            cb(window, cx);
                        }
                    }))
                    .child(env.t(StringKey::CvToday)),
            )
            .child(
                div()
                    .debug_selector(|| "cal-title".into())
                    .min_w(px(0.))
                    .truncate()
                    .text_lg()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(rgb(p.text))
                    .child(title),
            )
            .when(state.mode == CalendarViewMode::Week, |el| {
                el.child(
                    div()
                        .debug_selector(|| "cal-week-label".into())
                        .text_xs()
                        .text_color(rgb(p.text3))
                        .child(week_label(env.lang, days[0])),
                )
            })
            .child(div().flex_1())
            .when(any_declined || show_declined, |el| {
                let on_toggle = on_toggle_declined.clone();
                el.child(
                    div()
                        .id("cal-show-declined")
                        .debug_selector(|| "cal-show-declined".into())
                        .flex()
                        .items_center()
                        .gap_1p5()
                        .cursor_pointer()
                        .text_xs()
                        .text_color(rgb(p.text2))
                        .on_click(cx.listener(move |_, _: &gpui::ClickEvent, window, cx| {
                            if let Some(cb) = &on_toggle {
                                cb(window, cx);
                            }
                        }))
                        .child(
                            div()
                                .w(px(12.))
                                .h(px(12.))
                                .rounded_sm()
                                .border_1()
                                .border_color(rgb(p.border_strong))
                                .when(show_declined, |el| {
                                    el.bg(rgb(p.accent)).border_color(rgb(p.accent))
                                }),
                        )
                        .child(env.t(StringKey::CvShowDeclined)),
                )
            })
            .child(
                div()
                    .debug_selector(|| "cal-seg".into())
                    .flex()
                    .items_center()
                    .gap_0p5()
                    .rounded_md()
                    .border_1()
                    .border_color(rgb(p.border))
                    .p_0p5()
                    .children(mode_buttons),
            )
            .child(
                div()
                    .id("cal-new")
                    .debug_selector(|| "cal-new".into())
                    .cursor_pointer()
                    .px_3()
                    .py_1()
                    .rounded_md()
                    .text_sm()
                    .font_weight(FontWeight::MEDIUM)
                    .when(can_create, |el| {
                        el.bg(rgb(p.accent))
                            .text_color(rgb(p.on_accent))
                            .on_click(cx.listener(move |_, _: &gpui::ClickEvent, window, cx| {
                                if let Some(cb) = &on_new {
                                    cb(window, cx);
                                }
                            }))
                    })
                    .when(!can_create, |el| {
                        el.bg(rgb(p.raised)).text_color(rgb(p.text3)).opacity(0.6)
                    })
                    .child(env.t(StringKey::CvNew)),
            )
    }

    fn declined_list(&self, cx: &mut Context<Self>) -> Div {
        let env = &self.env;
        let p = env.palette();
        let declined = self.declined.clone();
        let on_close = self.on_close_declined.clone();
        let on_action = self.on_declined_action.clone();
        let on_empty = self.on_empty_declined.clone();
        let now_ms = env.now.timestamp_millis();
        let restore_menu_open = self.restore_menu_open;
        let confirm_empty = self.confirm_empty;

        let mut rows: Vec<Div> = Vec::new();
        for (i, event) in declined.iter().enumerate() {
            let organizer = event
                .organizer_name
                .clone()
                .filter(|n| !n.trim().is_empty())
                .or_else(|| event.organizer_email.clone())
                .unwrap_or_else(|| env.t(StringKey::IcSomeone).to_owned());
            let title = event
                .summary
                .clone()
                .unwrap_or_else(|| env.t(StringKey::IcUntitled).to_owned());
            let when = crate::calendar_ui::format::format_invitation_when(
                event.start_utc,
                event.end_utc,
                event.all_day,
                event.start_day,
                event.end_day,
                env.lang,
            );
            let declined_at = chrono::DateTime::from_timestamp_millis(event.declined_at)
                .map(|dt| {
                    crate::calendar_ui::format::medium_date(
                        env.lang,
                        dt.with_timezone(&chrono::Local).date_naive(),
                    )
                })
                .unwrap_or_default();

            let on_action = on_action.clone();
            let id = event.id;
            let pending = event.pending.is_some();
            // Live countdown for a held restore (undo window).
            let secs_left = crate::calendar_ui::seconds_left(
                event.pending.as_ref().map(|p| p.sends_at),
                now_ms,
            );

            let actions = if pending {
                let held_key = match event.pending.as_ref().and_then(|p| p.partstat) {
                    Some(crate::calendar_ui::types::RsvpPartstat::Accepted) => {
                        StringKey::DcHeldAccept
                    }
                    Some(crate::calendar_ui::types::RsvpPartstat::Tentative) => {
                        StringKey::DcHeldMaybe
                    }
                    _ => StringKey::DcHeldSilent,
                };
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .debug_selector(|| format!("dc-countdown-{i}"))
                            .text_xs()
                            .text_color(rgb(p.text2))
                            .child(env.fmt(
                                held_key,
                                &[("s", &secs_left.to_string()), ("organizer", &organizer)],
                            )),
                    )
                    .child({
                        let on_action = on_action.clone();
                        div()
                            .id(crate::calendar_ui::blocks::named_id("dc-undo", i))
                            .debug_selector(|| format!("dc-undo-{i}"))
                            .cursor_pointer()
                            .text_xs()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(rgb(p.accent))
                            .on_click(cx.listener(move |_, _: &gpui::ClickEvent, window, cx| {
                                if let Some(cb) = &on_action {
                                    cb(id, DeclinedAction::Undo, window, cx);
                                }
                            }))
                            .child(env.t(StringKey::IcUndo))
                    })
                    .child({
                        let on_action = on_action.clone();
                        div()
                            .id(crate::calendar_ui::blocks::named_id("dc-restore-now", i))
                            .debug_selector(|| format!("dc-restore-now-{i}"))
                            .cursor_pointer()
                            .text_xs()
                            .text_color(rgb(p.text3))
                            .on_click(cx.listener(move |_, _: &gpui::ClickEvent, window, cx| {
                                if let Some(cb) = &on_action {
                                    cb(id, DeclinedAction::RestoreNow, window, cx);
                                }
                            }))
                            .child(env.t(StringKey::DcRestoreNow))
                    })
            } else {
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child({
                        // Restore ▾ toggles the 3-option menu.
                        div()
                            .id(crate::calendar_ui::blocks::named_id("dc-restore", i))
                            .debug_selector(|| format!("dc-restore-{i}"))
                            .cursor_pointer()
                            .px_2()
                            .py_1()
                            .rounded_sm()
                            .border_1()
                            .border_color(rgb(p.border))
                            .text_xs()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(rgb(p.text))
                            .on_click(cx.listener(
                                move |this: &mut Self, _: &gpui::ClickEvent, _, cx| {
                                    this.restore_menu_open = if this.restore_menu_open == Some(i) {
                                        None
                                    } else {
                                        Some(i)
                                    };
                                    cx.notify();
                                },
                            ))
                            .child(format!("{} ▾", env.t(StringKey::DcRestore)))
                    })
                    .child({
                        let on_action = on_action.clone();
                        div()
                            .id(crate::calendar_ui::blocks::named_id("dc-delete", i))
                            .debug_selector(|| format!("dc-delete-{i}"))
                            .cursor_pointer()
                            .text_xs()
                            .text_color(rgb(p.text3))
                            .on_click(cx.listener(move |_, _: &gpui::ClickEvent, window, cx| {
                                if let Some(cb) = &on_action {
                                    cb(id, DeclinedAction::Delete, window, cx);
                                }
                            }))
                            .child(env.t(StringKey::DcDeleteNow))
                    })
            };

            // The 3-option RestoreMenu (Accept / Maybe / Silent).
            let restore_menu = (restore_menu_open == Some(i) && !pending).then(|| {
                let item = |label: String,
                            partstat: Option<crate::calendar_ui::types::RsvpPartstat>,
                            idx: usize| {
                    let on_action = on_action.clone();
                    div()
                        .id(crate::calendar_ui::blocks::named_id(
                            "dc-restore-opt",
                            i * 10 + idx,
                        ))
                        .debug_selector(|| format!("dc-restore-opt-{i}-{idx}"))
                        .cursor_pointer()
                        .px_3()
                        .py_1p5()
                        .text_sm()
                        .text_color(rgb(p.text))
                        .on_click(cx.listener(
                            move |this: &mut Self, _: &gpui::ClickEvent, window, cx| {
                                this.restore_menu_open = None;
                                if let Some(cb) = &on_action {
                                    cb(id, DeclinedAction::Restore(partstat), window, cx);
                                }
                                cx.notify();
                            },
                        ))
                        .child(label)
                };
                div()
                    .debug_selector(|| format!("dc-restore-menu-{i}"))
                    .flex()
                    .flex_col()
                    .mt_1()
                    .rounded_md()
                    .border_1()
                    .border_color(rgb(p.border))
                    .bg(rgb(p.raised))
                    .child(item(
                        env.fmt(StringKey::DcRestoreAccept, &[("organizer", &organizer)]),
                        Some(crate::calendar_ui::types::RsvpPartstat::Accepted),
                        0,
                    ))
                    .child(item(
                        env.fmt(StringKey::DcRestoreMaybe, &[("organizer", &organizer)]),
                        Some(crate::calendar_ui::types::RsvpPartstat::Tentative),
                        1,
                    ))
                    .child(item(env.t(StringKey::DcRestoreSilent).to_owned(), None, 2))
            });

            rows.push(
                div()
                    .debug_selector(|| format!("dc-row-{i}"))
                    .flex()
                    .flex_col()
                    .border_b_1()
                    .border_color(rgb(p.border))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_3()
                            .px_4()
                            .py_2()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w(px(0.))
                                    .flex()
                                    .flex_col()
                                    .gap_0p5()
                                    .child(
                                        div()
                                            .flex()
                                            .items_baseline()
                                            .gap_2()
                                            .child(
                                                div()
                                                    .text_sm()
                                                    .font_weight(FontWeight::MEDIUM)
                                                    .text_color(rgb(p.text))
                                                    .child(title),
                                            )
                                            .when(event.repeats, |el| {
                                                el.child(
                                                    div()
                                                        .text_xs()
                                                        .text_color(rgb(p.text3))
                                                        .border_1()
                                                        .border_color(rgb(p.border))
                                                        .rounded_sm()
                                                        .px_1()
                                                        .child(env.t(StringKey::DcSeries)),
                                                )
                                            }),
                                    )
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(rgb(p.text3))
                                            .child(format!("{when} · {organizer} · {declined_at}")),
                                    )
                                    .when_some(event.restore_error.clone(), |el, err| {
                                        el.child(div().text_xs().text_color(rgb(p.danger)).child(
                                            env.fmt(
                                                StringKey::DcRestoreFailed,
                                                &[("reason", &err)],
                                            ),
                                        ))
                                    }),
                            )
                            .child(actions),
                    )
                    .when_some(restore_menu, |el, menu| {
                        el.child(div().px_4().pb_2().child(menu))
                    }),
            );
        }

        div()
            .debug_selector(|| "declined-list".into())
            .flex()
            .flex_col()
            .flex_1()
            .min_h(px(0.))
            .child(
                div()
                    .debug_selector(|| "dc-head".into())
                    .flex()
                    .items_baseline()
                    .gap_3()
                    .px_4()
                    .py_3()
                    .border_b_1()
                    .border_color(rgb(p.border))
                    .child(
                        div()
                            .flex_1()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(
                                div()
                                    .text_lg()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(rgb(p.text))
                                    .child(env.t(StringKey::DcTitle)),
                            )
                            .child(
                                div()
                                    .text_sm()
                                    .text_color(rgb(p.text3))
                                    .child(env.t(StringKey::DcExplain)),
                            ),
                    )
                    .child(
                        div()
                            .id("dc-back")
                            .debug_selector(|| "dc-back".into())
                            .cursor_pointer()
                            .text_sm()
                            .text_color(rgb(p.accent))
                            .on_click(cx.listener(move |_, _: &gpui::ClickEvent, window, cx| {
                                if let Some(cb) = &on_close {
                                    cb(window, cx);
                                }
                            }))
                            .child(env.t(StringKey::DcBack)),
                    )
                    .when(!declined.is_empty(), |el| {
                        // "Empty list" asks for inline confirmation first.
                        if confirm_empty {
                            let on_empty = on_empty.clone();
                            el.child(
                                div()
                                    .debug_selector(|| "dc-empty-confirm".into())
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(rgb(p.text2))
                                            .child(env.fmt(
                                                StringKey::DcEmptyConfirm,
                                                &[("n", &declined.len().to_string())],
                                            )),
                                    )
                                    .child(
                                        div()
                                            .id("dc-empty-yes")
                                            .debug_selector(|| "dc-empty-yes".into())
                                            .cursor_pointer()
                                            .px_2()
                                            .py_1()
                                            .rounded_sm()
                                            .bg(rgb(p.danger))
                                            .text_xs()
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(rgb(0xffffff))
                                            .on_click(cx.listener(
                                                move |this: &mut Self, _: &gpui::ClickEvent, window, cx| {
                                                    this.confirm_empty = false;
                                                    if let Some(cb) = &on_empty {
                                                        cb(window, cx);
                                                    }
                                                    cx.notify();
                                                },
                                            ))
                                            .child(env.t(StringKey::DcEmptyYes)),
                                    )
                                    .child(
                                        div()
                                            .id("dc-empty-cancel")
                                            .debug_selector(|| "dc-empty-cancel".into())
                                            .cursor_pointer()
                                            .text_xs()
                                            .text_color(rgb(p.text3))
                                            .on_click(cx.listener(|this: &mut Self, _, _, cx| {
                                                this.confirm_empty = false;
                                                cx.notify();
                                            }))
                                            .child(env.t(StringKey::DcCancel)),
                                    ),
                            )
                        } else {
                            el.child(
                                div()
                                    .id("dc-empty")
                                    .debug_selector(|| "dc-empty".into())
                                    .cursor_pointer()
                                    .px_2()
                                    .py_1()
                                    .rounded_sm()
                                    .border_1()
                                    .border_color(rgb(p.border))
                                    .text_xs()
                                    .text_color(rgb(p.text2))
                                    .on_click(cx.listener(|this: &mut Self, _, _, cx| {
                                        this.confirm_empty = true;
                                        cx.notify();
                                    }))
                                    .child(env.t(StringKey::DcEmpty)),
                            )
                        }
                    }),
            )
            .when(declined.is_empty(), |el| {
                el.child(
                    div()
                        .debug_selector(|| "dc-none".into())
                        .flex_1()
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_sm()
                        .italic()
                        .text_color(rgb(p.text3))
                        .child(env.t(StringKey::DcEmptyList)),
                )
            })
            .child(
                div()
                    .id("dc-scroll")
                    .flex_1()
                    .overflow_y_scroll()
                    .children(rows),
            )
    }
}

impl gpui::Render for CalendarSheet {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let env = self.env.clone();
        let p = env.palette();
        let state = self.state.clone();
        let calendars_empty = self.calendars.is_empty();
        let no_account = self.no_account;

        if self.editor.is_none()
            && let Some(super::EditorTarget::New { form, .. }) = &state.editor_state
        {
            self.edit(*form.clone(), None, false, cx);
        }

        // The grid (or Declined list) that the editor docks beside / overlays.
        let grid: Div = if state.declined_open {
            self.declined_list(cx)
        } else {
            div()
                .debug_selector(|| "cal-grid-slot".into())
                .flex()
                .flex_col()
                .child(self.render_grid(cx))
                .flex_1()
                .min_h(px(0.))
                .when(calendars_empty && !no_account, |el| {
                    el.child(
                        div()
                            .px_4()
                            .py_2()
                            .text_xs()
                            .text_color(rgb(p.text3))
                            .child(env.t(StringKey::CvNoCalendars)),
                    )
                })
        };

        // No connected account: onboarding empty state replaces the grid.
        let body: Div = if no_account && self.editor.is_none() && !state.declined_open {
            let on_open_settings = self.on_open_settings.clone();
            div()
                .debug_selector(|| "cal-no-account".into())
                .flex_1()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap_2()
                .child(
                    div()
                        .text_lg()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(rgb(p.text))
                        .child(env.t(StringKey::CvNoAccount)),
                )
                .child(
                    div()
                        .text_sm()
                        .text_color(rgb(p.text3))
                        .child(env.t(StringKey::CvNoAccountSub)),
                )
                .child(
                    div()
                        .id("cal-open-settings")
                        .debug_selector(|| "cal-open-settings".into())
                        .cursor_pointer()
                        .mt_2()
                        .px_3()
                        .py_1p5()
                        .rounded_md()
                        .border_1()
                        .border_color(rgb(p.border))
                        .text_sm()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(rgb(p.accent))
                        .on_click(cx.listener(move |_, _: &gpui::ClickEvent, window, cx| {
                            if let Some(cb) = &on_open_settings {
                                cb(window, cx);
                            }
                        }))
                        .child(env.t(StringKey::CvOpenSettings)),
                )
        } else if let Some(editor) = &self.editor {
            if self.editor_docked() {
                // Docked: the editor sits beside the grid, which stays visible.
                div()
                    .debug_selector(|| "cal-body-docked".into())
                    .flex()
                    .flex_row()
                    .flex_1()
                    .min_h(px(0.))
                    .min_w(px(0.))
                    .child(div().flex_1().min_w(px(0.)).flex().flex_col().child(grid))
                    .child(editor.clone())
            } else {
                // Narrow: the editor overlays the grid.
                div()
                    .debug_selector(|| "cal-body-overlay".into())
                    .flex()
                    .flex_1()
                    .min_h(px(0.))
                    .relative()
                    .child(grid)
                    .child(editor.clone())
            }
        } else {
            div().flex().flex_1().min_h(px(0.)).flex_col().child(grid)
        };

        div()
            .id("calendar-sheet")
            .debug_selector(|| "calendar-sheet".into())
            .flex()
            .flex_col()
            .flex_1()
            .min_w(px(0.))
            .min_h(px(0.))
            .relative()
            .bg(rgb(p.content))
            .child(self.toolbar(cx))
            .child(body)
            // The quick-create popover overlays the grid for a new slot.
            .when_some(self.quick.clone(), |el, quick| el.child(quick))
            .text_color(rgb(p.text))
    }
}

/// Compute the month-grid weeks for the sheet's anchor.
pub fn sheet_weeks(state: &CalendarState) -> Vec<Vec<NaiveDate>> {
    if state.mode == CalendarViewMode::Month {
        month_grid(state.anchor_date)
    } else {
        Vec::new()
    }
}
