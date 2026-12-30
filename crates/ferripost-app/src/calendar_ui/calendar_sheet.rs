//! The calendar center sheet: top toolbar (Day/Week/Month segmented
//! toggle, Today/Prev/Next buttons, formatted date range, New Event CTA) plus
//! switching between `TimeGrid`, `MonthGrid` and `DeclinedList`.

use crate::chrome::sidebar::tooltip_for;
use crate::one_line::one_line;
use crate::type_scale::TypeScale as _;
use std::rc::Rc;

use chrono::NaiveDate;
use ferripost_core::i18n::StringKey;
use gpui::prelude::*;
use gpui::{App, Context, Div, FontWeight, Stateful, Window, div, px, rgb};

use super::delete_dialog::render_delete_dialog;
use crate::calendar_ui::dates::{month_grid, view_days};
use crate::calendar_ui::format::{period_title, week_label};
use crate::calendar_ui::grid::{GridData, GridEvent};
use crate::calendar_ui::month_grid::MonthGrid;
use crate::calendar_ui::state::{CalendarState, CalendarViewMode};
use crate::calendar_ui::time_grid::TimeGrid;
use crate::calendar_ui::types::{CalendarSummary, DeclinedEvent};
use crate::icons::{FerrisPose, ferris_static};
use crate::reader::ReaderEnv;
use crate::ui_kit::{Look, measure};

/// From this width of the sheet on the editor sits beside the grid, otherwise
/// it covers its right side.
pub const DOCK_MIN_WIDTH: f32 = 900.;
const EDITOR_WIDTH: f32 = 392.;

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
    time: gpui::Entity<TimeGrid>,
    month: gpui::Entity<MonthGrid>,
    /// The place in the grid that the small form for a new event is for.
    quick_bounds: gpui::Bounds<gpui::Pixels>,
    calendars: Vec<CalendarSummary>,
    pub(super) declined: Vec<DeclinedEvent>,
    pub(crate) events: Vec<super::CalendarInstance>,
    editor: Option<gpui::Entity<super::EventEditor>>,
    /// The quick-create popover (when a grid slot is being created).
    quick: Option<gpui::Entity<super::QuickCreate>>,
    can_create: bool,
    any_declined: bool,
    show_declined: bool,
    /// No calendar account is connected at all (drives the onboarding state).
    no_account: bool,
    /// The row of the Declined list whose menu is open.
    pub(super) restore_menu_open: Option<usize>,
    /// The "Empty list" inline confirmation is showing.
    pub(super) confirm_empty: bool,
    /// The measured width, which decides where the editor goes.
    width: f32,
    delete_focus: gpui::FocusHandle,
    /// The delete question is already on screen.
    delete_asked: bool,
    /// Moves the line for now.
    _clock: gpui::Task<()>,
    on_mode: Option<ModeHandler>,
    on_shift: Option<ShiftHandler>,
    on_today: Option<SheetHandler>,
    on_new: Option<SheetHandler>,
    on_toggle_show_declined: Option<SheetHandler>,
    pub(super) on_close_declined: Option<SheetHandler>,
    pub(super) on_declined_action: Option<DeclinedHandler>,
    pub(super) on_empty_declined: Option<SheetHandler>,
    on_open_settings: Option<SheetHandler>,
}

pub(crate) enum EditorEvent {
    /// A create slot: (day, start_min, end_min, all_day).
    Create(NaiveDate, i64, i64, bool),
    Open(Box<super::CalendarInstance>),
    SaveRequest(Box<super::SaveEventRequest>, Option<i64>),
    DeleteRequest(i64, super::DeleteEventRequest),
    /// The answers of the delete dialog.
    DeleteTarget(Option<super::CalendarEditScope>),
    ToggleDeleteNotify,
    CancelDelete,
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
        cx: &mut Context<Self>,
    ) -> Self {
        let time = cx.new(|_| TimeGrid::new(env.clone(), GridData::default()));
        let month = cx.new(|_| MonthGrid::new(env.clone(), GridData::default(), state.anchor_date));
        cx.subscribe(&time, |sheet, _, event, cx| sheet.grid_event(event, cx))
            .detach();
        cx.subscribe(&month, |sheet, _, event, cx| sheet.grid_event(event, cx))
            .detach();
        let clock = cx.spawn(async move |sheet, cx| {
            loop {
                let minute = std::time::Duration::from_secs(60);
                cx.background_executor().timer(minute).await;
                let ticked = sheet.update(cx, |sheet, cx| {
                    sheet.env.now = chrono::Local::now();
                    cx.notify();
                });
                if ticked.is_err() {
                    return;
                }
            }
        });
        let no_account = calendars.is_empty();
        Self {
            time,
            month,
            quick_bounds: gpui::Bounds::default(),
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
            // Until the first measure: beside the grid.
            width: DOCK_MIN_WIDTH,
            delete_focus: cx.focus_handle(),
            delete_asked: false,
            _clock: clock,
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
        let occurrence = instance.is_some_and(|i| i.recurrence_id.is_some());
        let save = cx.weak_entity();
        let save_req = save.clone();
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
                && (occurrence
                    || form.rec_custom.is_some()
                    || form.rec.freq != super::RecurrenceFreq::None);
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
            .pending(instance.is_some_and(|i| i.pending))
            .on_close(move |_, cx| {
                let _ = close.update(cx, |_, cx| cx.emit(super::CalendarAction::Escape));
            })
            .on_save_request(move |req, _, cx| {
                let _ = save_req.update(cx, |_, cx| {
                    cx.emit(EditorEvent::SaveRequest(Box::new(req.clone()), id))
                });
            })
            .on_delete_request(move |req, _, cx| {
                if let Some(id) = id {
                    let _ =
                        delete_req.update(cx, |_, cx| cx.emit(EditorEvent::DeleteRequest(id, req)));
                }
            })
            .on_resend_invitation(move |email, _, cx| {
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
        let beside = self.quick_bounds;
        self.quick = Some(cx.new(|cx| {
            super::QuickCreate::new(self.env.clone(), form, calendars, beside, cx)
                .on_save(move |form, _, cx| {
                    let _ = save.update(cx, |sheet, cx| {
                        sheet.quick = None;
                        let new = super::SaveEventRequest::new(form.clone());
                        cx.emit(EditorEvent::SaveRequest(Box::new(new), None));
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
        self.width >= DOCK_MIN_WIDTH
    }

    fn grid_event(&mut self, event: &GridEvent, cx: &mut Context<Self>) {
        match event {
            GridEvent::Open(event) => cx.emit(EditorEvent::Open(event.clone())),
            GridEvent::ShowDay(day) => cx.emit(*day),
            GridEvent::Create(slot) => {
                self.quick_bounds = slot.bounds;
                cx.emit(EditorEvent::Create(
                    slot.day,
                    slot.start_min,
                    slot.end_min,
                    slot.all_day,
                ));
            }
        }
    }

    /// Hands the grid of the present mode what it shows.
    fn update_grid(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let state = &self.state;
        let mut colors = super::color_map_of(&self.calendars);
        for (id, color) in &state.color_overrides {
            if let Some(color) = color.as_deref().and_then(super::parse_hex_color) {
                colors.insert(*id, color);
            }
        }
        let anchor = state.anchor_date;
        let month = state.mode == CalendarViewMode::Month;
        let data = GridData {
            days: if month {
                month_grid(anchor).concat()
            } else {
                view_days(state.mode, anchor)
            },
            events: self.events.clone(),
            colors,
            selected_key: state.selected_key.clone(),
            can_create: self.can_create,
        };
        let env = self.env.clone();
        if month {
            self.month.update(cx, |grid, _| {
                grid.env = env;
                grid.data = data;
                grid.anchor = anchor;
            });
            self.month.clone().into_any_element()
        } else {
            self.time.update(cx, |grid, _| {
                grid.env = env;
                grid.data = data;
            });
            self.time.clone().into_any_element()
        }
    }

    fn look(&self) -> Look {
        Look::new(self.env.theme, self.env.palette())
    }

    fn nav_button(
        &self,
        id: &'static str,
        glyph: &'static str,
        hint: StringKey,
        key: &'static str,
    ) -> Stateful<Div> {
        let hint = self.env.t(hint).to_owned();
        nav_button(id, glyph, self.look()).tooltip(tooltip_for(hint, Some(key), self.env.lang))
    }

    fn toolbar(&self, cx: &mut Context<Self>) -> Div {
        let env = &self.env;
        let look = self.look();
        let p = look.palette;
        let state = &self.state;
        let days = view_days(state.mode, state.anchor_date);
        let title = period_title(env.lang, state.mode, state.anchor_date, &days);
        let today_shown = days.contains(&env.now.date_naive());

        let shift = |dir: i64| {
            let on_shift = self.on_shift.clone();
            cx.listener(move |_, _: &gpui::ClickEvent, window, cx| {
                if let Some(cb) = &on_shift {
                    cb(dir, window, cx);
                }
            })
        };
        let run = |handler: &Option<SheetHandler>| {
            let handler = handler.clone();
            cx.listener(move |_, _: &gpui::ClickEvent, window, cx| {
                if let Some(cb) = &handler {
                    cb(window, cx);
                }
            })
        };
        let modes = CalendarViewMode::ALL.iter().enumerate().map(|(i, &mode)| {
            let on_mode = self.on_mode.clone();
            let label = match mode {
                CalendarViewMode::Day => StringKey::CvDay,
                CalendarViewMode::Week => StringKey::CvWeek,
                CalendarViewMode::Month => StringKey::CvMonth,
            };
            div()
                .id(super::named_id("cal-mode", i))
                .debug_selector(|| format!("cal-mode-{}", mode.key_hint()))
                .px(px(10.))
                .py(px(4.))
                .when(i > 0, |el| el.border_l_1().border_color(rgb(p.border)))
                .when(state.mode == mode, |el| el.bg(rgb(p.selected)))
                .cursor_pointer()
                .on_click(cx.listener(move |_, _, window, cx| {
                    if let Some(cb) = &on_mode {
                        cb(mode, window, cx);
                    }
                }))
                .child(env.t(label))
        });

        div()
            .debug_selector(|| "cal-toolbar".into())
            .flex()
            .flex_none()
            .flex_wrap()
            .items_center()
            .gap_x(px(12.))
            .gap_y(px(8.))
            .border_b_1()
            .border_color(rgb(p.border))
            .px(px(16.))
            .py(px(10.))
            .child(
                div()
                    .flex()
                    .gap(px(4.))
                    .child(
                        self.nav_button("cal-prev", "‹", StringKey::CvPrev, "k")
                            .on_click(shift(-1)),
                    )
                    .child(
                        self.nav_button("cal-next", "›", StringKey::CvNext, "j")
                            .on_click(shift(1)),
                    ),
            )
            .child(
                look.small_outline("cal-today", env.t(StringKey::CvToday))
                    .when(today_shown, |el| el.text_color(rgb(p.text)))
                    .on_click(run(&self.on_today)),
            )
            .child(
                div()
                    .debug_selector(|| "cal-title".into())
                    .flex_none()
                    .fs_xl()
                    .line_tight()
                    .font_weight(FontWeight::MEDIUM)
                    .child(one_line(title)),
            )
            .when(state.mode == CalendarViewMode::Week, |el| {
                el.child(
                    div()
                        .debug_selector(|| "cal-week-label".into())
                        .fs_sm()
                        .text_color(rgb(p.text2))
                        .child(week_label(env.lang, days[0])),
                )
            })
            // The right part stays right, also when it wraps to a second row.
            .child(
                div()
                    .flex()
                    .flex_grow_1()
                    .flex_shrink_0()
                    .justify_end()
                    .items_center()
                    .gap(px(12.))
                    .when(self.any_declined || self.show_declined, |el| {
                        let on = self.show_declined;
                        el.child(
                            div()
                                .id("cal-show-declined")
                                .debug_selector(|| "cal-show-declined".into())
                                .flex()
                                .items_center()
                                .gap(px(6.))
                                .fs_sm()
                                .text_color(rgb(p.text2))
                                .cursor_pointer()
                                .on_click(run(&self.on_toggle_show_declined))
                                .child(look.check_box(on))
                                .child(env.t(StringKey::CvShowDeclined)),
                        )
                    })
                    .child(
                        div()
                            .debug_selector(|| "cal-seg".into())
                            .flex()
                            .flex_none()
                            .border_1()
                            .border_color(rgb(p.border))
                            .fs_xs()
                            .line_tight()
                            .font_weight(FontWeight::MEDIUM)
                            .children(modes.collect::<Vec<_>>()),
                    )
                    .child(
                        look.small_primary("cal-new", env.t(StringKey::CvNew), self.can_create)
                            .child(div().opacity(0.6).child("n"))
                            .when(self.can_create, |el| el.on_click(run(&self.on_new)))
                            .when(!self.can_create, |el| {
                                let why = env.t(StringKey::CvNoWritable).to_owned();
                                el.tooltip(tooltip_for(why, None, env.lang))
                            }),
                    ),
            )
    }

    /// No calendar account is connected.
    fn no_account(&self, cx: &mut Context<Self>) -> Div {
        let look = self.look();
        let p = look.palette;
        let on_open_settings = self.on_open_settings.clone();
        div()
            .debug_selector(|| "cal-no-account".into())
            .flex_1()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .child(ferris_static(FerrisPose::Asleep, 32., rgb(p.text)))
            .child(
                div()
                    .mt(px(10.))
                    .fs_lg()
                    .italic()
                    .text_color(rgb(p.text2))
                    .child(self.env.t(StringKey::CvNoAccount)),
            )
            .child(
                div()
                    .mt(px(8.))
                    .mb(px(14.))
                    .fs_sm()
                    .text_color(rgb(p.text3))
                    .child(self.env.t(StringKey::CvNoAccountSub)),
            )
            .child(
                look.small_primary(
                    "cal-open-settings",
                    self.env.t(StringKey::CvOpenSettings),
                    true,
                )
                .on_click(cx.listener(move |_, _, window, cx| {
                    if let Some(cb) = &on_open_settings {
                        cb(window, cx);
                    }
                })),
            )
    }
}

/// The square ‹ and › buttons of the calendar.
pub(super) fn nav_button(id: &'static str, glyph: &'static str, look: Look) -> Stateful<Div> {
    let p = look.palette;
    div()
        .id(id)
        .debug_selector(move || id.into())
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(px(24.))
        .border_1()
        .border_color(rgb(p.border))
        .fs_base()
        .line_height(gpui::relative(1.))
        .font_weight(FontWeight::MEDIUM)
        .text_color(rgb(p.text))
        .hover(|el| el.bg(rgb(p.selected)))
        .cursor_pointer()
        .child(glyph)
}

impl gpui::Render for CalendarSheet {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.env.palette();
        if self.editor.is_none()
            && let Some(super::EditorTarget::New { form, .. }) = &self.state.editor_state
        {
            self.edit(*form.clone(), None, false, cx);
        }
        let docked = self.editor_docked();
        // The keyboard goes to the button once, when the question appears.
        let asks = self.state.delete_target.is_some();
        if asks && !std::mem::replace(&mut self.delete_asked, asks) {
            window.focus(&self.delete_focus, cx);
        }
        self.delete_asked = asks;

        let main = if self.no_account && self.editor.is_none() && !self.state.declined_open {
            self.no_account(cx)
        } else {
            div()
                .debug_selector(|| "cal-grid-slot".into())
                .flex()
                .flex_col()
                .flex_1()
                .min_w_0()
                .min_h_0()
                .child(self.toolbar(cx))
                .when(self.calendars.is_empty() && !self.no_account, |el| {
                    el.child(
                        div()
                            .px(px(16.))
                            .py(px(8.))
                            .fs_sm()
                            .text_color(rgb(p.text3))
                            .child(self.env.t(StringKey::CvNoCalendars)),
                    )
                })
                .map(|el| {
                    if self.state.declined_open {
                        el.child(self.declined_list(cx))
                    } else {
                        el.child(self.update_grid(cx))
                    }
                })
        };

        div()
            .id("calendar-sheet")
            .debug_selector(|| "calendar-sheet".into())
            .flex()
            .flex_1()
            .w_full()
            .min_w_0()
            .min_h_0()
            .relative()
            .px(px(20.))
            .py(px(18.))
            .gap(px(14.))
            .bg(rgb(p.content))
            .text_color(rgb(p.text))
            .child(measure(cx, |sheet, bounds| {
                let width = f32::from(bounds.size.width) - 40.;
                let was_docked = sheet.editor_docked();
                sheet.width = width;
                was_docked != sheet.editor_docked()
            }))
            .child(main)
            .when_some(self.state.delete_target.as_ref(), |el, target| {
                el.child(render_delete_dialog(
                    target,
                    &self.env,
                    &self.delete_focus,
                    cx,
                ))
            })
            .when_some(self.editor.clone(), |el, editor| {
                let slot = div()
                    .debug_selector(move || {
                        if docked {
                            "cal-body-docked"
                        } else {
                            "cal-body-overlay"
                        }
                        .into()
                    })
                    .flex()
                    .flex_none()
                    .min_h_0()
                    .w(px(EDITOR_WIDTH))
                    .max_w_full()
                    .child(editor);
                // Too narrow to sit beside: it covers the right of the grid.
                el.child(slot.when(!docked, |el| {
                    el.absolute().top_0().right_0().bottom_0().occlude()
                }))
            })
            .children(self.quick.clone())
    }
}
