//! The event editor. Docks at `>= 900px`.
//!
//! Modularized across sibling modules:
//! - [`text_buffer`] — cursor & selection for multi-line Description and messages
//! - [`video_call_field`] — paste/rooms/Jitsi video-call picker
//! - [`send_preview`] — `SendPreviewLine` & save-action classification
//! - [`attendees_section`] — guest list, role toggle, contact autocomplete, inline RSVP
//! - [`guest_tracking`] — `GuestTally`, delivery tracking, remind/send-again/copy
//! - [`availability_strip`] — 08–20 free/busy bars & next common free slot
//! - [`editor_prompts`] — scope choice, `SendUpdatePrompt`, `CancelPrompt`, `RemindPrompt`, `PublishPrompt`

use std::rc::Rc;

use ferripost_core::i18n::StringKey;
use ferripost_dav::itip::EventSchedulingInfo;
use gpui::prelude::*;
use gpui::{App, Context, Div, FontWeight, Window, div, px, rgb};

use crate::calendar_ui::attendees_section::{ContactSuggestion, render_attendees_section};
use crate::calendar_ui::availability_strip::{
    PersonAvailability, find_common_free_slot, form_utc_range,
};
use crate::calendar_ui::calendar_sheet::DOCK_MIN_WIDTH;
use crate::calendar_ui::editor_fields::{
    AttendeeHandler, EditorHandler, FormHandler, ScopeHandler, alarm_label, field, freq_label,
    input_div,
};
use crate::calendar_ui::editor_prompts::{EditorPrompt, render_prompt};
use crate::calendar_ui::rrule::{
    ALARM_PRESETS, AlarmChoice, RecurrenceEnd, RecurrenceFreq, WEEKDAYS,
};
use crate::calendar_ui::send_preview::{
    SendPreview, classify_send_preview, compute_form_diff, guests_besides_organizer,
    render_send_preview_line, save_action, save_button_label, will_send,
};
use crate::calendar_ui::text_buffer::PlainTextBuffer;
use crate::calendar_ui::types::{
    CalendarAttendee, CalendarEditScope, CalendarSummary, EventForm, RsvpPartstat, Transparency,
};
use crate::calendar_ui::video_call_field::{
    InviteSettings, VideoCallMode, VideoCallState, render_video_call_field,
};
use crate::reader::ReaderEnv;

/// Rich save payload emitted by `EventEditor` when saving an event.
#[derive(Debug, Clone)]
pub struct SaveEventRequest {
    pub form: EventForm,
    pub attendees: Vec<CalendarAttendee>,
    pub scope: Option<CalendarEditScope>,
    pub notify_attendees: Option<bool>,
    pub message: Option<String>,
}

/// Rich delete payload emitted by `EventEditor`.
#[derive(Debug, Clone, Copy)]
pub struct DeleteEventRequest {
    pub scope: Option<CalendarEditScope>,
    pub notify_attendees: bool,
}

pub type SaveRequestHandler = Rc<dyn Fn(&SaveEventRequest, &mut Window, &mut App)>;
pub type DeleteRequestHandler = Rc<dyn Fn(DeleteEventRequest, &mut Window, &mut App)>;
pub type RemindGuestsHandler = Rc<dyn Fn(&[String], Option<&str>, &mut Window, &mut App)>;
pub type PublishEventHandler = Rc<dyn Fn(&[String], Option<&str>, &mut Window, &mut App)>;
pub type ContactQueryHandler = Rc<dyn Fn(&str, &mut Window, &mut App)>;
pub type InlineRsvpHandler = Rc<dyn Fn(i64, RsvpPartstat, &mut Window, &mut App)>;
pub type ThreadJumpHandler = Rc<dyn Fn(&str, &mut Window, &mut App)>;

pub struct EventEditor {
    pub(crate) env: ReaderEnv,
    form: EventForm,
    baseline_form: EventForm,
    field_focus: [gpui::FocusHandle; 9],
    dates: [String; 2],
    desc_buf: PlainTextBuffer,
    guest_msg_buf: PlainTextBuffer,
    guest_msg_focus: gpui::FocusHandle,
    video_call: VideoCallState,
    vc_paste_focus: gpui::FocusHandle,
    calendars: Vec<CalendarSummary>,
    attendees: Vec<CalendarAttendee>,
    baseline_attendees: Vec<CalendarAttendee>,
    attendee_buf: PlainTextBuffer,
    attendee_focus: gpui::FocusHandle,
    contact_suggestions: Vec<ContactSuggestion>,
    active_suggestion: usize,
    copied_guest: Option<String>,
    scheduling_info: Option<EventSchedulingInfo>,
    availability: Vec<PersonAvailability>,
    no_free_slot: bool,
    silent: bool,
    rsvp_busy: bool,
    prompt: Option<EditorPrompt>,
    prompt_msg_buf: PlainTextBuffer,
    prompt_msg_focus: gpui::FocusHandle,
    publish_recipients: Vec<String>,
    publish_to_buf: PlainTextBuffer,
    publish_to_focus: gpui::FocusHandle,
    existing_calendar_id: Option<i64>,
    read_only: bool,
    recurring: bool,
    organizer_is_me: bool,
    viewport_width: f32,
    edit_series: Option<EditorHandler>,
    on_close: Option<EditorHandler>,
    on_save: Option<FormHandler>,
    on_save_request: Option<SaveRequestHandler>,
    on_delete: Option<EditorHandler>,
    on_delete_request: Option<DeleteRequestHandler>,
    on_scope: Option<ScopeHandler>,
    on_add_attendee: Option<AttendeeHandler>,
    on_remove_attendee: Option<AttendeeHandler>,
    on_remind_attendee: Option<AttendeeHandler>,
    on_remind_guests: Option<RemindGuestsHandler>,
    on_publish_event: Option<PublishEventHandler>,
    on_query_contacts: Option<ContactQueryHandler>,
    on_rsvp: Option<InlineRsvpHandler>,
    on_open_invite_settings: Option<EditorHandler>,
    on_open_proposal_thread: Option<ThreadJumpHandler>,
}

impl EventEditor {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        env: ReaderEnv,
        form: EventForm,
        calendars: Vec<CalendarSummary>,
        attendees: Vec<CalendarAttendee>,
        existing_calendar_id: Option<i64>,
        read_only: bool,
        recurring: bool,
        organizer_is_me: bool,
        cx: &mut Context<Self>,
    ) -> Self {
        let desc_buf = PlainTextBuffer::new(&form.description, true, 5000);
        let dates = [form.start_date.to_string(), form.end_date.to_string()];
        let baseline_form = form.clone();
        let baseline_attendees = attendees.clone();
        Self {
            env,
            field_focus: std::array::from_fn(|_| cx.focus_handle()),
            dates,
            desc_buf,
            guest_msg_buf: PlainTextBuffer::new("", true, 2000),
            guest_msg_focus: cx.focus_handle(),
            video_call: VideoCallState::new(InviteSettings::default()),
            vc_paste_focus: cx.focus_handle(),
            form,
            baseline_form,
            calendars,
            attendees,
            baseline_attendees,
            attendee_buf: PlainTextBuffer::new("", false, 200),
            attendee_focus: cx.focus_handle(),
            contact_suggestions: Vec::new(),
            active_suggestion: 0,
            copied_guest: None,
            scheduling_info: None,
            availability: Vec::new(),
            no_free_slot: false,
            silent: false,
            rsvp_busy: false,
            prompt: None,
            prompt_msg_buf: PlainTextBuffer::new("", true, 2000),
            prompt_msg_focus: cx.focus_handle(),
            publish_recipients: Vec::new(),
            publish_to_buf: PlainTextBuffer::new("", false, 200),
            publish_to_focus: cx.focus_handle(),
            existing_calendar_id,
            read_only,
            recurring,
            organizer_is_me,
            viewport_width: 1440.,
            edit_series: None,
            on_close: None,
            on_save: None,
            on_save_request: None,
            on_delete: None,
            on_delete_request: None,
            on_scope: None,
            on_add_attendee: None,
            on_remove_attendee: None,
            on_remind_attendee: None,
            on_remind_guests: None,
            on_publish_event: None,
            on_query_contacts: None,
            on_rsvp: None,
            on_open_invite_settings: None,
            on_open_proposal_thread: None,
        }
    }

    pub(crate) fn with_series_action(mut self, action: Option<EditorHandler>) -> Self {
        self.edit_series = action;
        self
    }

    pub fn on_close(mut self, f: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        self.on_close = Some(Rc::new(f));
        self
    }

    pub fn on_save(mut self, f: impl Fn(&EventForm, &mut Window, &mut App) + 'static) -> Self {
        self.on_save = Some(Rc::new(f));
        self
    }

    pub fn on_save_request(
        mut self,
        f: impl Fn(&SaveEventRequest, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_save_request = Some(Rc::new(f));
        self
    }

    pub fn on_delete(mut self, f: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        self.on_delete = Some(Rc::new(f));
        self
    }

    pub fn on_delete_request(
        mut self,
        f: impl Fn(DeleteEventRequest, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_delete_request = Some(Rc::new(f));
        self
    }

    pub fn on_scope(
        mut self,
        f: impl Fn(CalendarEditScope, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_scope = Some(Rc::new(f));
        self
    }

    pub fn on_add_attendee(mut self, f: impl Fn(&str, &mut Window, &mut App) + 'static) -> Self {
        self.on_add_attendee = Some(Rc::new(f));
        self
    }

    pub fn on_remove_attendee(mut self, f: impl Fn(&str, &mut Window, &mut App) + 'static) -> Self {
        self.on_remove_attendee = Some(Rc::new(f));
        self
    }

    pub fn on_remind_attendee(mut self, f: impl Fn(&str, &mut Window, &mut App) + 'static) -> Self {
        self.on_remind_attendee = Some(Rc::new(f));
        self
    }

    pub fn on_remind_guests(
        mut self,
        f: impl Fn(&[String], Option<&str>, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_remind_guests = Some(Rc::new(f));
        self
    }

    pub fn on_publish_event(
        mut self,
        f: impl Fn(&[String], Option<&str>, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_publish_event = Some(Rc::new(f));
        self
    }

    pub fn on_query_contacts(mut self, f: impl Fn(&str, &mut Window, &mut App) + 'static) -> Self {
        self.on_query_contacts = Some(Rc::new(f));
        self
    }

    pub fn on_rsvp(
        mut self,
        f: impl Fn(i64, RsvpPartstat, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_rsvp = Some(Rc::new(f));
        self
    }

    pub fn on_open_invite_settings(mut self, f: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        self.on_open_invite_settings = Some(Rc::new(f));
        self
    }

    pub fn on_open_proposal_thread(
        mut self,
        f: impl Fn(&str, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_open_proposal_thread = Some(Rc::new(f));
        self
    }

    pub fn set_invite_settings(&mut self, settings: InviteSettings, cx: &mut Context<Self>) {
        self.video_call.settings = settings;
        cx.notify();
    }

    pub fn set_scheduling_info(
        &mut self,
        info: Option<EventSchedulingInfo>,
        cx: &mut Context<Self>,
    ) {
        if let Some(ref i) = info {
            self.organizer_is_me = i.organizer_is_me;
        }
        self.scheduling_info = info;
        cx.notify();
    }

    pub fn set_availability(&mut self, people: Vec<PersonAvailability>, cx: &mut Context<Self>) {
        self.availability = people;
        self.no_free_slot = false;
        cx.notify();
    }

    pub fn set_contact_suggestions(
        &mut self,
        suggestions: Vec<ContactSuggestion>,
        cx: &mut Context<Self>,
    ) {
        let taken: std::collections::HashSet<String> = self
            .attendees
            .iter()
            .map(|a| a.email.to_ascii_lowercase())
            .collect();
        self.contact_suggestions = suggestions
            .into_iter()
            .filter(|s| !taken.contains(&s.email.to_ascii_lowercase()))
            .collect();
        self.active_suggestion = 0;
        cx.notify();
    }

    pub fn set_rsvp_busy(&mut self, busy: bool, cx: &mut Context<Self>) {
        self.rsvp_busy = busy;
        cx.notify();
    }

    pub fn set_viewport_width(&mut self, width: f32, cx: &mut Context<Self>) {
        self.viewport_width = width;
        cx.notify();
    }

    pub fn is_docked(&self) -> bool {
        self.viewport_width >= DOCK_MIN_WIDTH
    }

    pub fn set_scope_open(&mut self, open: bool, cx: &mut Context<Self>) {
        self.prompt = open.then_some(EditorPrompt::SaveScope);
        cx.notify();
    }

    pub fn set_delete_open(&mut self, open: bool, cx: &mut Context<Self>) {
        if open {
            self.prompt = Some(EditorPrompt::DeleteConfirm);
        } else if matches!(
            self.prompt,
            Some(
                EditorPrompt::DeleteConfirm
                    | EditorPrompt::DeleteScope
                    | EditorPrompt::Cancel { .. }
            )
        ) {
            self.prompt = None;
        }
        cx.notify();
    }

    pub fn request_delete(&mut self, cx: &mut Context<Self>) {
        let other_guests = self.other_guest_count();
        if self.recurring && self.edit_series.is_none() {
            self.prompt = Some(EditorPrompt::DeleteScope);
        } else if other_guests > 0 && self.organizer_is_me {
            self.prompt = Some(EditorPrompt::Cancel {
                scope: None,
                guest_count: other_guests,
                server_sends: self.server_sends(),
            });
        } else {
            self.prompt = Some(EditorPrompt::DeleteConfirm);
        }
        cx.notify();
    }

    pub(crate) fn dismiss_dialog(&mut self, cx: &mut Context<Self>) -> bool {
        if self.prompt.is_some() {
            self.prompt = None;
            cx.notify();
            return true;
        }
        if self.video_call.mode != VideoCallMode::Closed {
            self.video_call.close();
            cx.notify();
            return true;
        }
        false
    }

    pub fn set_form(&mut self, form: EventForm, cx: &mut Context<Self>) {
        self.dates = [form.start_date.to_string(), form.end_date.to_string()];
        self.desc_buf.set_text(&form.description);
        self.form = form;
        cx.notify();
    }

    pub fn form(&self) -> &EventForm {
        &self.form
    }

    pub fn attendees(&self) -> &[CalendarAttendee] {
        &self.attendees
    }

    pub fn description_buffer(&self) -> &PlainTextBuffer {
        &self.desc_buf
    }

    pub fn description_buffer_mut(&mut self) -> &mut PlainTextBuffer {
        &mut self.desc_buf
    }

    pub fn is_read_only(&self) -> bool {
        self.read_only
    }

    pub fn is_existing(&self) -> bool {
        self.existing_calendar_id.is_some()
    }

    pub fn is_organizer(&self) -> bool {
        self.organizer_is_me
    }

    pub fn is_silent(&self) -> bool {
        self.silent
    }

    pub fn rsvp_busy(&self) -> bool {
        self.rsvp_busy
    }

    pub fn video_call(&self) -> &VideoCallState {
        &self.video_call
    }

    pub fn scheduling_info(&self) -> Option<&EventSchedulingInfo> {
        self.scheduling_info.as_ref()
    }

    pub fn availability(&self) -> &[PersonAvailability] {
        &self.availability
    }

    pub fn no_free_slot_found(&self) -> bool {
        self.no_free_slot
    }

    pub fn attendee_buf(&self) -> &PlainTextBuffer {
        &self.attendee_buf
    }

    pub fn attendee_focus(&self) -> &gpui::FocusHandle {
        &self.attendee_focus
    }

    pub fn contact_suggestions(&self) -> &[ContactSuggestion] {
        &self.contact_suggestions
    }

    pub fn active_suggestion(&self) -> usize {
        self.active_suggestion
    }

    pub fn copied_guest(&self) -> Option<&str> {
        self.copied_guest.as_deref()
    }

    pub fn prompt_msg_buf(&self) -> &PlainTextBuffer {
        &self.prompt_msg_buf
    }

    pub fn prompt_msg_focus(&self) -> &gpui::FocusHandle {
        &self.prompt_msg_focus
    }

    pub fn publish_recipients(&self) -> &[String] {
        &self.publish_recipients
    }

    pub fn publish_to_buf(&self) -> &PlainTextBuffer {
        &self.publish_to_buf
    }

    pub fn publish_to_focus(&self) -> &gpui::FocusHandle {
        &self.publish_to_focus
    }

    pub fn has_open_invite_settings(&self) -> bool {
        self.on_open_invite_settings.is_some()
    }

    pub fn has_resend_handler(&self) -> bool {
        self.on_remind_attendee.is_some()
    }

    pub fn own_address(&self) -> Option<&str> {
        self.scheduling_info
            .as_ref()
            .and_then(|i| i.own_address.as_deref())
            .or_else(|| {
                self.calendars
                    .iter()
                    .find(|c| Some(c.id) == self.form.calendar_id)
                    .and_then(|c| c.organizer.as_deref())
            })
    }

    fn server_sends(&self) -> bool {
        self.scheduling_info
            .as_ref()
            .is_some_and(|i| i.server_sends)
    }

    fn my_addresses(&self) -> &[String] {
        self.scheduling_info
            .as_ref()
            .map(|i| i.my_addresses.as_slice())
            .unwrap_or(&[])
    }

    fn other_guest_count(&self) -> usize {
        guests_besides_organizer(&self.attendees, self.my_addresses()).len()
    }

    fn current_diff(&self) -> crate::calendar_ui::send_preview::FormDiff {
        compute_form_diff(
            &self.baseline_form,
            &self.form,
            &self.baseline_attendees,
            &self.attendees,
            self.my_addresses(),
        )
    }

    fn current_preview(&self) -> SendPreview {
        let diff = self.current_diff();
        let host = self
            .scheduling_info
            .as_ref()
            .and_then(|i| i.server_host.as_deref());
        classify_send_preview(
            self.is_existing(),
            self.organizer_is_me,
            self.server_sends(),
            host,
            &self.video_call.settings.guest_updates,
            self.silent,
            &diff,
        )
    }

    // --- VideoCallField helpers ------------------------------------------------

    pub fn toggle_video_call_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.video_call.open_add();
        if self.video_call.mode == VideoCallMode::Paste {
            window.focus(&self.vc_paste_focus);
        }
        cx.notify();
    }

    pub fn open_video_call_paste(
        &mut self,
        initial: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.video_call.open_paste(initial);
        window.focus(&self.vc_paste_focus);
        cx.notify();
    }

    pub fn focus_video_call_paste(&self, window: &mut Window) {
        window.focus(&self.vc_paste_focus);
    }

    pub fn handle_video_call_paste_key(
        &mut self,
        event: &gpui::KeyDownEvent,
        cx: &mut Context<Self>,
    ) {
        match event.keystroke.key.as_str() {
            "escape" => {
                cx.stop_propagation();
                self.video_call.close();
                cx.notify();
            }
            "enter" => {
                cx.stop_propagation();
                self.commit_video_call_paste(cx);
            }
            _ => {
                if self.video_call.draft.apply_key(event, cx) {
                    cx.stop_propagation();
                    self.video_call.touched = true;
                    cx.notify();
                }
            }
        }
    }

    pub fn commit_video_call_paste(&mut self, cx: &mut Context<Self>) {
        self.video_call.touched = true;
        if let Some(url) = self.video_call.validated_draft() {
            self.form.conference = url;
            self.video_call.close();
        }
        cx.notify();
    }

    pub fn set_video_call_url(&mut self, url: &str, cx: &mut Context<Self>) {
        if let Some(valid) = ferripost_core::https_address(Some(url)) {
            self.form.conference = valid;
            self.video_call.copied = false;
            self.video_call.close();
            cx.notify();
        }
    }

    pub fn insert_jitsi_video_call(&mut self, cx: &mut Context<Self>) {
        if let Some(url) = self.video_call.generate_jitsi() {
            self.form.conference = url;
            self.video_call.copied = false;
            self.video_call.close();
            cx.notify();
        }
    }

    pub fn clear_video_call(&mut self, cx: &mut Context<Self>) {
        self.form.conference.clear();
        self.video_call.copied = false;
        self.video_call.close();
        cx.notify();
    }

    pub fn close_video_call_menu(&mut self, cx: &mut Context<Self>) {
        self.video_call.close();
        cx.notify();
    }

    pub fn set_video_call_copied(&mut self, copied: bool, cx: &mut Context<Self>) {
        self.video_call.copied = copied;
        cx.notify();
    }

    pub fn open_invite_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.video_call.close();
        if let Some(cb) = self.on_open_invite_settings.clone() {
            cb(window, cx);
        }
        cx.notify();
    }

    // --- Attendees & Organizer helpers ----------------------------------------

    pub fn toggle_silent(&mut self, cx: &mut Context<Self>) {
        self.silent = !self.silent;
        cx.notify();
    }

    pub fn set_copied_guest(&mut self, email: Option<String>, cx: &mut Context<Self>) {
        self.copied_guest = email;
        cx.notify();
    }

    pub fn toggle_attendee_role(&mut self, email: &str, cx: &mut Context<Self>) {
        if let Some(a) = self
            .attendees
            .iter_mut()
            .find(|a| a.email.eq_ignore_ascii_case(email))
        {
            a.role = if a.role.eq_ignore_ascii_case("OPT-PARTICIPANT") {
                "REQ-PARTICIPANT".to_owned()
            } else {
                "OPT-PARTICIPANT".to_owned()
            };
            cx.notify();
        }
    }

    pub(crate) fn add_attendee_local(&mut self, email: &str) -> bool {
        self.add_attendee_with_name(email, None)
    }

    fn add_attendee_with_name(&mut self, email: &str, name: Option<&str>) -> bool {
        let email = email.trim().to_lowercase();
        if email.is_empty() || !email.contains('@') {
            return false;
        }
        if self
            .attendees
            .iter()
            .any(|a| a.email.eq_ignore_ascii_case(&email))
        {
            return false;
        }
        self.attendees.push(CalendarAttendee {
            email,
            name: name.map(str::to_owned),
            role: "REQ-PARTICIPANT".to_owned(),
            partstat: "NEEDS-ACTION".to_owned(),
            rsvp: true,
        });
        true
    }

    pub(crate) fn remove_attendee_local(&mut self, email: &str) {
        self.attendees
            .retain(|a| !a.email.eq_ignore_ascii_case(email));
    }

    pub fn remove_attendee_clicked(
        &mut self,
        email: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.remove_attendee_local(email);
        if let Some(cb) = self.on_remove_attendee.clone() {
            cb(email, window, cx);
        }
        cx.notify();
    }

    pub fn focus_attendee_input(&self, window: &mut Window) {
        window.focus(&self.attendee_focus);
    }

    pub fn handle_attendee_input_key(
        &mut self,
        event: &gpui::KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event.keystroke.key.as_str() {
            "down" if !self.contact_suggestions.is_empty() => {
                cx.stop_propagation();
                self.active_suggestion =
                    (self.active_suggestion + 1) % self.contact_suggestions.len();
                cx.notify();
            }
            "up" if !self.contact_suggestions.is_empty() => {
                cx.stop_propagation();
                self.active_suggestion = self
                    .active_suggestion
                    .checked_sub(1)
                    .unwrap_or(self.contact_suggestions.len() - 1);
                cx.notify();
            }
            "escape" if !self.contact_suggestions.is_empty() => {
                cx.stop_propagation();
                self.contact_suggestions.clear();
                cx.notify();
            }
            "enter" | "," | ";" => {
                cx.stop_propagation();
                if let Some(s) = self
                    .contact_suggestions
                    .get(self.active_suggestion)
                    .cloned()
                {
                    self.pick_contact_suggestion(&s.email, s.name.as_deref(), window, cx);
                } else {
                    self.commit_attendee_draft(window, cx);
                }
            }
            _ => {
                if self.attendee_buf.apply_key(event, cx) {
                    cx.stop_propagation();
                    let q = self.attendee_buf.text().trim().to_owned();
                    if q.is_empty() {
                        self.contact_suggestions.clear();
                    } else if let Some(cb) = self.on_query_contacts.clone() {
                        cb(&q, window, cx);
                    }
                    cx.notify();
                }
            }
        }
    }

    pub fn pick_contact_suggestion(
        &mut self,
        email: &str,
        name: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.attendee_buf.set_text("");
        self.contact_suggestions.clear();
        if self.add_attendee_with_name(email, name)
            && let Some(cb) = self.on_add_attendee.clone()
        {
            cb(email, window, cx);
        }
        cx.notify();
    }

    pub fn commit_attendee_draft(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let raw = self.attendee_buf.text().trim().to_owned();
        self.attendee_buf.set_text("");
        self.contact_suggestions.clear();
        for token in raw.split([',', ';']) {
            let email = token.trim().to_lowercase();
            if self.add_attendee_local(&email)
                && let Some(cb) = self.on_add_attendee.clone()
            {
                cb(&email, window, cx);
            }
        }
        cx.notify();
    }

    pub fn resend_to_guest(&mut self, email: &str, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(cb) = self.on_remind_attendee.clone() {
            cb(email, window, cx);
        }
    }

    pub fn open_proposal_thread(
        &mut self,
        thread_key: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(cb) = self.on_open_proposal_thread.clone() {
            cb(thread_key, window, cx);
        }
    }

    pub fn send_inline_rsvp(
        &mut self,
        invitation_id: i64,
        partstat: RsvpPartstat,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.rsvp_busy {
            return;
        }
        if let Some(cb) = self.on_rsvp.clone() {
            self.rsvp_busy = true;
            cx.notify();
            cb(invitation_id, partstat, window, cx);
        }
    }

    pub fn jump_to_next_free_slot(&mut self, cx: &mut Context<Self>) {
        let Some((s, e)) = form_utc_range(&self.form) else {
            return;
        };
        let dur = (e - s).max(15 * 60 * 1000);
        if let Some((date, time)) =
            find_common_free_slot(&self.availability, self.form.start_date, s + 60_000, dur)
        {
            self.form = super::with_start(&self.form, date, &time);
            self.dates = [
                self.form.start_date.to_string(),
                self.form.end_date.to_string(),
            ];
            self.no_free_slot = false;
        } else {
            self.no_free_slot = true;
        }
        cx.notify();
    }

    // --- Prompts & Save/Delete orchestration ----------------------------------

    pub fn close_prompt(&mut self, cx: &mut Context<Self>) {
        self.prompt = None;
        cx.notify();
    }

    pub fn open_remind_prompt(&mut self, emails: Vec<String>, cx: &mut Context<Self>) {
        self.prompt_msg_buf.set_text("");
        self.prompt = Some(EditorPrompt::Remind { emails });
        cx.notify();
    }

    pub fn open_publish_prompt(&mut self, cx: &mut Context<Self>) {
        self.prompt_msg_buf.set_text("");
        self.publish_to_buf.set_text("");
        self.publish_recipients.clear();
        self.prompt = Some(EditorPrompt::Publish);
        cx.notify();
    }

    pub fn focus_prompt_msg(&self, window: &mut Window) {
        window.focus(&self.prompt_msg_focus);
    }

    pub fn handle_prompt_msg_key(&mut self, event: &gpui::KeyDownEvent, cx: &mut Context<Self>) {
        if self.prompt_msg_buf.apply_key(event, cx) {
            cx.stop_propagation();
            cx.notify();
        }
    }

    pub fn focus_publish_to(&self, window: &mut Window) {
        window.focus(&self.publish_to_focus);
    }

    pub fn handle_publish_to_key(&mut self, event: &gpui::KeyDownEvent, cx: &mut Context<Self>) {
        match event.keystroke.key.as_str() {
            "enter" | "," | ";" => {
                cx.stop_propagation();
                self.commit_publish_to_draft();
                cx.notify();
            }
            _ => {
                if self.publish_to_buf.apply_key(event, cx) {
                    cx.stop_propagation();
                    cx.notify();
                }
            }
        }
    }

    fn commit_publish_to_draft(&mut self) {
        let raw = self.publish_to_buf.text().trim().to_owned();
        self.publish_to_buf.set_text("");
        for token in raw.split([',', ';']) {
            let email = token.trim().to_lowercase();
            if email.contains('@')
                && !self.publish_recipients.iter().any(|r| r == &email)
                && self.publish_recipients.len() < 50
            {
                self.publish_recipients.push(email);
            }
        }
    }

    pub fn remove_publish_recipient(&mut self, addr: &str, cx: &mut Context<Self>) {
        self.publish_recipients
            .retain(|r| !r.eq_ignore_ascii_case(addr));
        cx.notify();
    }

    pub fn submit_remind(
        &mut self,
        emails: Vec<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let msg = self.prompt_msg_buf.text().trim().to_owned();
        let msg_opt = (!msg.is_empty()).then_some(msg);
        self.prompt = None;
        if let Some(cb) = self.on_remind_guests.clone() {
            cb(&emails, msg_opt.as_deref(), window, cx);
        }
        cx.notify();
    }

    pub fn submit_publish(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.commit_publish_to_draft();
        if self.publish_recipients.is_empty() {
            return;
        }
        let recipients = self.publish_recipients.clone();
        let msg = self.prompt_msg_buf.text().trim().to_owned();
        let msg_opt = (!msg.is_empty()).then_some(msg);
        self.prompt = None;
        if let Some(cb) = self.on_publish_event.clone() {
            cb(&recipients, msg_opt.as_deref(), window, cx);
        }
        cx.notify();
    }

    pub fn handle_save_clicked(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.validated_form().is_err() {
            return;
        }
        if self.recurring && self.edit_series.is_none() && self.on_scope.is_some() {
            self.prompt = Some(EditorPrompt::SaveScope);
            cx.notify();
            return;
        }
        self.proceed_save_with_scope(None, window, cx);
    }

    pub fn confirm_save_scope(
        &mut self,
        scope: CalendarEditScope,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.prompt = None;
        if let Some(cb) = self.on_scope.clone()
            && self.on_save_request.is_none()
        {
            cb(scope, window, cx);
            cx.notify();
            return;
        }
        self.proceed_save_with_scope(Some(scope), window, cx);
    }

    fn proceed_save_with_scope(
        &mut self,
        scope: Option<CalendarEditScope>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let preview = self.current_preview();
        if let SendPreview::Ask { kept, fields, .. } = preview {
            self.prompt = Some(EditorPrompt::Ask {
                scope,
                kept,
                fields,
            });
            cx.notify();
            return;
        }
        let notify = if self.silent {
            Some(false)
        } else if will_send(&preview) {
            Some(true)
        } else {
            None
        };
        self.submit_save(scope, notify, window, cx);
    }

    pub fn submit_save(
        &mut self,
        scope: Option<CalendarEditScope>,
        notify_attendees: Option<bool>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.prompt = None;
        let Ok(form) = self.validated_form() else {
            return;
        };
        let msg = self.guest_msg_buf.text().trim().to_owned();
        let message = (!msg.is_empty() && notify_attendees != Some(false)).then_some(msg);
        if let Some(cb) = self.on_save_request.clone() {
            let req = SaveEventRequest {
                form,
                attendees: self.attendees.clone(),
                scope,
                notify_attendees,
                message,
            };
            cb(&req, window, cx);
        } else if let Some(cb) = self.on_save.clone() {
            cb(&form, window, cx);
        }
        cx.notify();
    }

    pub fn confirm_delete_scope(
        &mut self,
        scope: CalendarEditScope,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let guests = self.other_guest_count();
        if guests > 0 && self.organizer_is_me {
            self.prompt = Some(EditorPrompt::Cancel {
                scope: Some(scope),
                guest_count: guests,
                server_sends: self.server_sends(),
            });
            cx.notify();
        } else {
            self.submit_delete(Some(scope), false, window, cx);
        }
    }

    pub fn submit_delete(
        &mut self,
        scope: Option<CalendarEditScope>,
        notify_attendees: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.prompt = None;
        if let Some(cb) = self.on_delete_request.clone() {
            cb(
                DeleteEventRequest {
                    scope,
                    notify_attendees,
                },
                window,
                cx,
            );
        } else if let Some(cb) = self.on_delete.clone() {
            cb(window, cx);
        }
        cx.notify();
    }

    fn validated_form(&self) -> Result<EventForm, StringKey> {
        let mut form = self.form.clone();
        form.start_date = self.dates[0].parse().map_err(|_| StringKey::CvErrTime)?;
        form.end_date = self.dates[1].parse().map_err(|_| StringKey::CvErrTime)?;
        if let Some(error) = super::validate_form(&form) {
            return Err(error);
        }
        Ok(form)
    }

    fn text_input(&self, index: usize, placeholder: &str, cx: &mut Context<Self>) -> Div {
        let value = [
            &self.form.summary,
            &self.form.location,
            &self.form.description,
            &self.form.conference,
            &self.dates[0],
            &self.dates[1],
            &self.form.start_time,
            &self.form.end_time,
            &self.form.guests,
        ][index];
        let field = input_div(value, placeholder, self.env.palette());
        if self.read_only {
            return field;
        }
        div().child(
            field
                .id(("event-text", index))
                .track_focus(&self.field_focus[index])
                .debug_selector(move || format!("event-text-{index}"))
                .cursor(gpui::CursorStyle::IBeam)
                .on_click(
                    cx.listener(move |editor, _, window, _| {
                        window.focus(&editor.field_focus[index])
                    }),
                )
                .on_key_down(
                    cx.listener(move |editor, event: &gpui::KeyDownEvent, _, cx| {
                        let old_start = (editor.form.start_date, editor.form.start_time.clone());
                        let old_end = (editor.form.end_date, editor.form.end_time.clone());
                        let edited = {
                            let f = match index {
                                0 => &mut editor.form.summary,
                                1 => &mut editor.form.location,
                                2 => &mut editor.form.description,
                                3 => &mut editor.form.conference,
                                4 | 5 => &mut editor.dates[index - 4],
                                6 => &mut editor.form.start_time,
                                7 => &mut editor.form.end_time,
                                _ => &mut editor.form.guests,
                            };
                            crate::keyboard::edit_form_field(f, event, cx)
                        };
                        if edited {
                            cx.stop_propagation();
                            if index == 4 || index == 6 {
                                editor.sync_start_preserving_duration(old_start, old_end);
                            }
                            cx.notify();
                        }
                    }),
                ),
        )
    }

    fn description_input(&self, placeholder: &str, window: &Window, cx: &mut Context<Self>) -> Div {
        let focused = self.field_focus[2].is_focused(window);
        let box_el = self
            .desc_buf
            .render_box(placeholder, focused, self.env.palette());
        if self.read_only {
            return box_el;
        }
        div().child(
            box_el
                .id(("event-text", 2usize))
                .track_focus(&self.field_focus[2])
                .debug_selector(|| "event-text-2".into())
                .cursor(gpui::CursorStyle::IBeam)
                .on_click(cx.listener(|editor, _, window, _| {
                    window.focus(&editor.field_focus[2]);
                }))
                .on_key_down(cx.listener(|editor, event: &gpui::KeyDownEvent, _, cx| {
                    if editor.desc_buf.apply_key(event, cx) {
                        editor.form.description = editor.desc_buf.text().to_owned();
                        cx.stop_propagation();
                        cx.notify();
                    }
                })),
        )
    }

    fn sync_start_preserving_duration(
        &mut self,
        old_start: (chrono::NaiveDate, String),
        old_end: (chrono::NaiveDate, String),
    ) {
        if let Ok(date) = self.dates[0].parse::<chrono::NaiveDate>() {
            self.form.start_date = date;
        }
        self.form = super::preserve_duration(&self.form, old_start, old_end);
        self.dates[0] = self.form.start_date.to_string();
        self.dates[1] = self.form.end_date.to_string();
    }

    fn recurrence_section(&self, p: &crate::theme::Palette, cx: &mut Context<Self>) -> Div {
        let env = &self.env;
        let form = &self.form;
        let rec = &form.rec;
        let editable = !self.read_only;

        if let Some(custom) = &form.rec_custom {
            return field(
                env.t(StringKey::CvRepeat),
                p,
                div()
                    .debug_selector(|| "recurrence-custom".into())
                    .px_2()
                    .py_1p5()
                    .rounded_md()
                    .bg(rgb(p.warning_subtle))
                    .child(
                        div()
                            .text_xs()
                            .text_color(rgb(p.text3))
                            .child(env.t(StringKey::CvRecCustom)),
                    )
                    .child(
                        div()
                            .mt_1()
                            .text_xs()
                            .text_color(rgb(p.text))
                            .child(custom.clone()),
                    )
                    .when(editable, |el| {
                        el.child(
                            div()
                                .id("rec-replace")
                                .debug_selector(|| "rec-replace".into())
                                .mt_2()
                                .cursor_pointer()
                                .text_xs()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(rgb(p.accent))
                                .on_click(cx.listener(|editor, _, _, cx| {
                                    editor.form.rec_custom = None;
                                    editor.form =
                                        super::with_freq(&editor.form, RecurrenceFreq::Weekly);
                                    cx.notify();
                                }))
                                .child(env.t(StringKey::CvRecReplace)),
                        )
                    }),
            );
        }

        let freq_row = div()
            .debug_selector(|| "recurrence-freq".into())
            .flex()
            .items_center()
            .gap_2()
            .child(
                div()
                    .text_sm()
                    .text_color(rgb(p.text))
                    .child(freq_label(env, rec.freq))
                    .id("event-frequency")
                    .when(editable, |el| {
                        el.cursor_pointer()
                            .on_click(cx.listener(|editor, _, _, cx| {
                                use RecurrenceFreq::*;
                                let next = match editor.form.rec.freq {
                                    None => Daily,
                                    Daily => Weekly,
                                    Weekly => Monthly,
                                    Monthly => Yearly,
                                    Yearly => None,
                                };
                                editor.form = super::with_freq(&editor.form, next);
                                cx.notify();
                            }))
                    }),
            );

        if rec.freq == RecurrenceFreq::None {
            return field(env.t(StringKey::CvRepeat), p, freq_row);
        }

        let unit_label = match rec.freq {
            RecurrenceFreq::Daily => env.t(StringKey::CvUnitDay),
            RecurrenceFreq::Weekly => env.t(StringKey::CvUnitWeek),
            RecurrenceFreq::Monthly => env.t(StringKey::CvUnitMonth),
            RecurrenceFreq::Yearly => env.t(StringKey::CvUnitYear),
            RecurrenceFreq::None => "",
        };

        let interval_row = div()
            .debug_selector(|| "recurrence-interval".into())
            .flex()
            .items_center()
            .gap_2()
            .mt_1()
            .child(
                div()
                    .text_xs()
                    .text_color(rgb(p.text3))
                    .child(env.t(StringKey::CvEvery)),
            )
            .child(
                div()
                    .id("rec-interval")
                    .debug_selector(|| "rec-interval".into())
                    .child(input_div(&rec.interval.to_string(), "1", p).w(px(64.)))
                    .when(editable, |el| {
                        el.cursor_pointer()
                            .on_click(cx.listener(|editor, _, _, cx| {
                                let next = editor.form.rec.interval + 1;
                                editor.form.rec.interval = if next > super::MAX_REC_INTERVAL {
                                    1
                                } else {
                                    next
                                };
                                cx.notify();
                            }))
                    }),
            )
            .child(div().text_xs().text_color(rgb(p.text3)).child(unit_label));

        let weekday_row = (rec.freq == RecurrenceFreq::Weekly).then(|| {
            let mut days: Vec<Div> = Vec::new();
            for (i, &d) in WEEKDAYS.iter().enumerate() {
                let on = rec.byday.iter().any(|b| b == d);
                days.push(
                    div().child(
                        div()
                            .id(crate::calendar_ui::blocks::named_id("rec-day", i))
                            .debug_selector(|| format!("rec-day-{d}"))
                            .w(px(28.))
                            .h(px(24.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_xs()
                            .rounded_sm()
                            .when(on, |el| el.bg(rgb(p.accent)).text_color(rgb(p.on_accent)))
                            .when(!on, |el| {
                                el.border_1()
                                    .border_color(rgb(p.border))
                                    .text_color(rgb(p.text2))
                            })
                            .when(editable, |el| {
                                el.cursor_pointer().on_click(cx.listener(
                                    move |editor, _, _, cx| {
                                        let byday = &mut editor.form.rec.byday;
                                        if let Some(pos) = byday.iter().position(|b| b == d) {
                                            byday.remove(pos);
                                        } else {
                                            byday.push(d.to_owned());
                                        }
                                        byday.sort_by_key(|b| {
                                            WEEKDAYS.iter().position(|w| w == b).unwrap_or(0)
                                        });
                                        cx.notify();
                                    },
                                ))
                            })
                            .child(d.chars().take(2).collect::<String>()),
                    ),
                );
            }
            div()
                .debug_selector(|| "recurrence-days".into())
                .flex()
                .gap_1()
                .mt_1()
                .children(days)
        });

        let end_label = match &rec.end {
            RecurrenceEnd::Never => env.t(StringKey::CvEndNever).to_owned(),
            RecurrenceEnd::Until(d) => {
                format!("{} {}", env.t(StringKey::CvEndUntil), d.format("%Y-%m-%d"))
            }
            RecurrenceEnd::Count(n) => format!("{} {n}", env.t(StringKey::CvEndCount)),
        };
        let end_row = div()
            .debug_selector(|| "recurrence-end".into())
            .mt_1()
            .text_xs()
            .text_color(rgb(p.text3))
            .child(
                div()
                    .id("rec-end")
                    .debug_selector(|| "rec-end".into())
                    .child(format!("{}: {end_label}", env.t(StringKey::CvRecEnds)))
                    .when(editable, |el| {
                        el.cursor_pointer()
                            .text_color(rgb(p.text2))
                            .on_click(cx.listener(|editor, _, _, cx| {
                                let start = editor.form.start_date;
                                editor.form.rec.end = match &editor.form.rec.end {
                                    RecurrenceEnd::Never => RecurrenceEnd::Until(start),
                                    RecurrenceEnd::Until(_) => RecurrenceEnd::Count(2),
                                    RecurrenceEnd::Count(n) => {
                                        if *n >= super::MAX_REC_INTERVAL {
                                            RecurrenceEnd::Never
                                        } else {
                                            RecurrenceEnd::Count(n + 1)
                                        }
                                    }
                                };
                                cx.notify();
                            }))
                    }),
            );

        field(
            env.t(StringKey::CvRepeat),
            p,
            div()
                .child(freq_row)
                .child(interval_row)
                .when_some(weekday_row, |el, row| el.child(row))
                .child(end_row),
        )
    }
}

impl gpui::Render for EventEditor {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let env = self.env.clone();
        let p = env.palette();
        let docked = self.is_docked();
        let heading = if self.edit_series.is_some() {
            env.t(StringKey::CvScopeThis)
        } else if self.recurring {
            env.t(StringKey::CvScopeAll)
        } else if self.existing_calendar_id.is_some() {
            env.t(StringKey::CvEditorEdit)
        } else {
            env.t(StringKey::CvEditorNew)
        };
        let form = self.form.clone();
        let has_save = self.on_save_request.is_some() || self.on_save.is_some();
        let on_close = self.on_close.clone();
        let read_only = self.read_only;

        let checked = self.validated_form();
        let diff = self.current_diff();
        let preview = self.current_preview();
        let action = save_action(&preview, self.is_existing());
        let show_guest_msg = !read_only && will_send(&preview) && !self.silent;
        let show_publish = self.is_existing()
            && self.organizer_is_me
            && !read_only
            && !diff.unsaved
            && self.on_publish_event.is_some();

        let cal_name = self
            .calendars
            .iter()
            .find(|c| Some(c.id) == form.calendar_id)
            .map(|c| c.display_name.clone())
            .unwrap_or_else(|| env.t(StringKey::CvCalendar).to_owned());

        let alarm_text = match &form.alarm {
            AlarmChoice::Custom => env.t(StringKey::CvAlarmCustom).replace(" ({n})", ""),
            other => alarm_label(&env, &other.id()).to_owned(),
        };

        let transparency_text = match form.transparency {
            Transparency::Opaque => env.t(StringKey::CvBusy),
            Transparency::Transparent => env.t(StringKey::CvFree),
        };

        let vc_paste_focus = self.vc_paste_focus.clone();
        let video_call_el = render_video_call_field(self, &vc_paste_focus, window, cx);
        let attendees_el = (!self.attendees.is_empty()
            || (self.organizer_is_me && !read_only)
            || self.on_add_attendee.is_some()
            || self
                .scheduling_info
                .as_ref()
                .is_some_and(|i| i.invitation.is_some()))
        .then(|| render_attendees_section(self, diff.unsaved, window, cx));
        let send_preview_el = (!read_only)
            .then(|| render_send_preview_line(self, &preview, cx))
            .flatten();
        let prompt_el = self
            .prompt
            .clone()
            .map(|pr| render_prompt(self, &pr, window, cx));

        let guest_msg_focused = self.guest_msg_focus.is_focused(window);
        let guest_msg_el = show_guest_msg.then(|| {
            field(
                &format!(
                    "{} ({})",
                    env.t(StringKey::IvMessage),
                    env.t(StringKey::IvOptional)
                ),
                p,
                div()
                    .debug_selector(|| "guest-message-field".into())
                    .child(
                        self.guest_msg_buf
                            .render_box(env.t(StringKey::IvMessage), guest_msg_focused, p)
                            .id("editor-guest-message")
                            .track_focus(&self.guest_msg_focus)
                            .cursor(gpui::CursorStyle::IBeam)
                            .on_click(cx.listener(|ed, _, window, _| {
                                window.focus(&ed.guest_msg_focus);
                            }))
                            .on_key_down(cx.listener(|ed, ev: &gpui::KeyDownEvent, _, cx| {
                                if ed.guest_msg_buf.apply_key(ev, cx) {
                                    cx.stop_propagation();
                                    cx.notify();
                                }
                            })),
                    )
                    .child(
                        div()
                            .mt_1()
                            .text_xs()
                            .text_color(rgb(p.text3))
                            .child(env.t(StringKey::IvMessageHelp)),
                    ),
            )
        });

        let panel = div()
            .id("event-editor")
            .h_full()
            .overflow_y_scroll()
            .debug_selector(|| "event-editor".into())
            .flex()
            .flex_col()
            .when(docked, |el| {
                el.w(px(360.))
                    .flex_none()
                    .border_l_1()
                    .border_color(rgb(p.border))
            })
            .when(!docked, |el| {
                el.absolute()
                    .top(px(0.))
                    .right(px(0.))
                    .bottom(px(0.))
                    .w(px(360.))
                    .border_l_1()
                    .border_color(rgb(p.border))
                    .shadow_lg()
            })
            .bg(rgb(p.content))
            .p_4()
            .child(
                div()
                    .debug_selector(|| "editor-heading".into())
                    .flex()
                    .items_baseline()
                    .justify_between()
                    .child(
                        div()
                            .flex()
                            .items_baseline()
                            .gap_2()
                            .child(
                                div()
                                    .text_lg()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(rgb(p.text))
                                    .child(heading),
                            )
                            .when(self.recurring, |el| {
                                el.child(
                                    div()
                                        .text_xs()
                                        .text_color(rgb(p.text3))
                                        .child(env.t(StringKey::CvRecurring)),
                                )
                            }),
                    )
                    .when_some(self.edit_series.clone(), |el, action| {
                        el.child(
                            div()
                                .id("edit-series")
                                .cursor_pointer()
                                .text_sm()
                                .text_color(rgb(p.accent))
                                .on_click(move |_, window, cx| action(window, cx))
                                .child(env.t(StringKey::CvScopeAll)),
                        )
                    }),
            )
            .child(field(
                env.t(StringKey::CvTitle),
                p,
                self.text_input(0, env.t(StringKey::CvTitlePh), cx),
            ))
            .child(field(
                if form.all_day {
                    env.t(StringKey::CvAllDay)
                } else {
                    env.t(StringKey::CvWhen)
                },
                p,
                div()
                    .debug_selector(|| "editor-when".into())
                    .children((0..2).map(|i| {
                        div()
                            .flex()
                            .gap_1()
                            .mb_1()
                            .child(self.text_input(4 + i, "YYYY-MM-DD", cx))
                            .when(!form.all_day, |el| {
                                el.child(self.text_input(6 + i, "HH:MM", cx))
                            })
                    }))
                    .when_some(checked.as_ref().err(), |el, error| {
                        el.child(
                            div()
                                .text_sm()
                                .text_color(rgb(p.danger))
                                .child(env.t(*error)),
                        )
                    })
                    .child(
                        div()
                            .debug_selector(|| "editor-allday-toggle".into())
                            .mt_1()
                            .text_xs()
                            .text_color(rgb(if form.all_day { p.accent } else { p.text3 }))
                            .child(env.t(StringKey::CvAllDay))
                            .id("event-all-day")
                            .when(!read_only, |el| {
                                el.cursor_pointer()
                                    .on_click(cx.listener(|editor, _, _, cx| {
                                        editor.form =
                                            super::with_all_day(&editor.form, !editor.form.all_day);
                                        cx.notify();
                                    }))
                            }),
                    )
                    .when(!form.all_day, |el| {
                        let label = match &form.tzid {
                            Some(z) => z.clone(),
                            None => env.t(StringKey::CvTimezoneFloating).to_owned(),
                        };
                        el.child(
                            div()
                                .debug_selector(|| "editor-tz".into())
                                .mt_1()
                                .text_xs()
                                .text_color(rgb(if form.tzid.is_some() {
                                    p.text2
                                } else {
                                    p.text3
                                }))
                                .child(format!("{}: {label}", env.t(StringKey::CvTimezone)))
                                .id("event-tz")
                                .when(!read_only, |el| {
                                    el.cursor_pointer()
                                        .on_click(cx.listener(|editor, _, _, cx| {
                                            editor.form.tzid = match &editor.form.tzid {
                                                Some(_) => None,
                                                None => iana_time_zone::get_timezone().ok(),
                                            };
                                            cx.notify();
                                        }))
                                }),
                        )
                    }),
            ))
            .child(field(
                env.t(StringKey::CvCalendar),
                p,
                div().child(input_div(&cal_name, "", p)).when(
                    self.existing_calendar_id.is_some(),
                    |el| {
                        el.child(
                            div()
                                .mt_1()
                                .text_xs()
                                .italic()
                                .text_color(rgb(p.text3))
                                .child(env.t(StringKey::CvCalendarFixed)),
                        )
                    },
                ),
            ))
            .when_some(attendees_el, |el, sec| el.child(sec))
            .child(field(
                env.t(StringKey::CvLocation),
                p,
                div()
                    .child(self.text_input(1, env.t(StringKey::CvLocation), cx))
                    .child(video_call_el),
            ))
            .child(field(
                env.t(StringKey::CvDescription),
                p,
                self.description_input(env.t(StringKey::CvDescription), window, cx),
            ))
            .when(self.edit_series.is_none(), |el| {
                el.child(self.recurrence_section(p, cx))
            })
            .child(field(
                env.t(StringKey::CvAlarm),
                p,
                div().child(
                    div()
                        .debug_selector(|| "alarm-row".into())
                        .text_sm()
                        .text_color(rgb(p.text))
                        .child(alarm_text)
                        .id("event-alarm")
                        .when(!read_only && form.alarm != AlarmChoice::Custom, |el| {
                            el.cursor_pointer()
                                .on_click(cx.listener(|editor, _, _, cx| {
                                    let id = editor.form.alarm.id();
                                    let next = ALARM_PRESETS
                                        .iter()
                                        .position(|v| v.0 == id)
                                        .map_or(0, |i| (i + 1) % ALARM_PRESETS.len());
                                    editor.form.alarm = AlarmChoice::from_id(ALARM_PRESETS[next].0);
                                    cx.notify();
                                }))
                        }),
                ),
            ))
            .child(field(
                env.t(StringKey::CvShowAs),
                p,
                div().child(
                    div()
                        .debug_selector(|| "transparency-row".into())
                        .text_sm()
                        .text_color(rgb(p.text))
                        .child(transparency_text)
                        .id("event-busy")
                        .when(!read_only, |el| {
                            el.cursor_pointer()
                                .on_click(cx.listener(|editor, _, _, cx| {
                                    editor.form.transparency = match editor.form.transparency {
                                        Transparency::Transparent => Transparency::Opaque,
                                        Transparency::Opaque => Transparency::Transparent,
                                    };
                                    cx.notify();
                                }))
                        }),
                ),
            ))
            .when_some(guest_msg_el, |el, gm| el.child(gm))
            .when_some(send_preview_el, |el, sp| el.child(sp))
            .when_some(prompt_el, |el, pr| el.child(pr))
            .child(
                div()
                    .debug_selector(|| "editor-footer".into())
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_3()
                    .mt_4()
                    .pt_3()
                    .border_t_1()
                    .border_color(rgb(p.border))
                    .when(
                        !read_only
                            && self.existing_calendar_id.is_some()
                            && (self.on_delete.is_some() || self.on_delete_request.is_some()),
                        |el| {
                            el.child(
                                div()
                                    .id("editor-delete")
                                    .debug_selector(|| "editor-delete".into())
                                    .cursor_pointer()
                                    .text_color(rgb(p.danger))
                                    .on_click(cx.listener(|v, _, _, cx| v.request_delete(cx)))
                                    .child(env.t(StringKey::CvDelete)),
                            )
                        },
                    )
                    .when(show_publish, |el| {
                        el.child(
                            div()
                                .id("editor-publish")
                                .debug_selector(|| "editor-publish".into())
                                .cursor_pointer()
                                .text_xs()
                                .text_color(rgb(p.accent))
                                .on_click(cx.listener(|v, _, _, cx| v.open_publish_prompt(cx)))
                                .child(env.t(StringKey::OtInfoOpen)),
                        )
                    })
                    .when(!read_only && !has_save, |el| {
                        el.child(
                            div()
                                .text_sm()
                                .text_color(rgb(p.text2))
                                .child(match env.lang {
                                    ferripost_core::Language::En => {
                                        "Saving is unavailable in this preview."
                                    }
                                    ferripost_core::Language::De => {
                                        "Speichern ist in dieser Vorschau nicht verfügbar."
                                    }
                                }),
                        )
                    })
                    .when(!read_only && has_save, |el| {
                        el.child(
                            div()
                                .id("editor-save")
                                .debug_selector(|| "editor-save".into())
                                .cursor_pointer()
                                .px_3()
                                .py_1p5()
                                .rounded_md()
                                .bg(rgb(p.accent))
                                .text_sm()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(rgb(p.on_accent))
                                .on_click(cx.listener(|ed, _: &gpui::ClickEvent, window, cx| {
                                    ed.handle_save_clicked(window, cx);
                                }))
                                .child(save_button_label(&env, action)),
                        )
                    })
                    .child(
                        div()
                            .id("editor-close")
                            .debug_selector(|| "editor-close".into())
                            .cursor_pointer()
                            .text_sm()
                            .text_color(rgb(p.text3))
                            .on_click(cx.listener(move |_, _: &gpui::ClickEvent, window, cx| {
                                if let Some(cb) = &on_close {
                                    cb(window, cx);
                                }
                            }))
                            .child(env.t(StringKey::CvClose)),
                    ),
            )
            .text_color(rgb(p.text));

        div()
            .debug_selector(|| "editor-slot".into())
            .flex()
            .when(docked, |el| el.flex_none().h_full())
            .when(!docked, |el| el.flex_1().min_w(px(0.)).relative())
            .child(panel)
    }
}
