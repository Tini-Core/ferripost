//! The event editor. Docks at `>= 900px`.
//!
//! Modularized across sibling modules:
//! - [`video_call_field`] — paste/rooms/Jitsi video-call picker
//! - [`send_preview`] — `SendPreviewLine` & save-action classification
//! - [`attendees_section`] — guest list, role toggle, contact autocomplete, inline RSVP
//! - [`guest_tracking`] — `GuestTally`, delivery tracking, remind/send-again/copy
//! - [`availability_strip`] — 08–20 free/busy bars & next common free slot
//! - [`editor_prompts`] — scope choice, `SendUpdatePrompt`, `CancelPrompt`, `RemindPrompt`, `PublishPrompt`

use std::rc::Rc;

use ferripost_core::i18n::StringKey;
use ferripost_dav::itip::EventSchedulingInfo;
use gpui::{App, Context, Window};

use crate::calendar_ui::attendees_section::ContactSuggestion;
use crate::calendar_ui::availability_strip::{
    PersonAvailability, find_common_free_slot, form_utc_range,
};
use crate::calendar_ui::editor_fields::{AttendeeHandler, EditorHandler};
use crate::calendar_ui::editor_prompts::EditorPrompt;
use crate::calendar_ui::send_preview::{
    SendPreview, classify_send_preview, compute_form_diff, guests_besides_organizer, will_send,
};
use crate::calendar_ui::time_fields::{FormFields, FormView};
use crate::calendar_ui::types::{
    CalendarAttendee, CalendarEditScope, CalendarSummary, EventForm, RsvpPartstat,
};
use crate::calendar_ui::video_call_field::{InviteSettings, VideoCallMode, VideoCallState};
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

impl SaveEventRequest {
    /// A new event without guests.
    pub fn new(form: EventForm) -> Self {
        Self {
            form,
            attendees: Vec::new(),
            scope: None,
            notify_attendees: None,
            message: None,
        }
    }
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
    pub(super) form: EventForm,
    pub(super) baseline_form: EventForm,
    /// Title, place and description.
    pub(super) text_focus: [gpui::FocusHandle; 3],
    pub(super) fields: FormFields,
    pub(super) guest_msg_text: String,
    pub(super) guest_msg_focus: gpui::FocusHandle,
    pub(super) video_call: VideoCallState,
    pub(super) vc_paste_focus: gpui::FocusHandle,
    pub(super) calendars: Vec<CalendarSummary>,
    pub(super) attendees: Vec<CalendarAttendee>,
    pub(super) baseline_attendees: Vec<CalendarAttendee>,
    pub(super) attendee_text: String,
    pub(super) attendee_focus: gpui::FocusHandle,
    pub(super) contact_suggestions: Vec<ContactSuggestion>,
    pub(super) active_suggestion: usize,
    pub(super) copied_guest: Option<String>,
    pub(super) scheduling_info: Option<EventSchedulingInfo>,
    pub(super) availability: Vec<PersonAvailability>,
    pub(super) no_free_slot: bool,
    pub(super) silent: bool,
    pub(super) rsvp_busy: bool,
    pub(super) prompt: Option<EditorPrompt>,
    pub(super) prompt_msg_text: String,
    pub(super) prompt_msg_focus: gpui::FocusHandle,
    pub(super) publish_recipients: Vec<String>,
    pub(super) publish_to_text: String,
    pub(super) publish_to_focus: gpui::FocusHandle,
    pub(super) existing_calendar_id: Option<i64>,
    pub(super) read_only: bool,
    pub(super) recurring: bool,
    /// How many reminders the stored event has.
    pub(super) alarm_count: usize,
    pub(super) organizer_is_me: bool,
    pub(super) on_close: Option<EditorHandler>,
    pub(super) on_save_request: Option<SaveRequestHandler>,
    pub(super) on_delete_request: Option<DeleteRequestHandler>,
    pub(super) on_add_attendee: Option<AttendeeHandler>,
    pub(super) on_remove_attendee: Option<AttendeeHandler>,
    pub(super) on_remind_attendee: Option<AttendeeHandler>,
    pub(super) on_remind_guests: Option<RemindGuestsHandler>,
    pub(super) on_publish_event: Option<PublishEventHandler>,
    pub(super) on_query_contacts: Option<ContactQueryHandler>,
    pub(super) on_rsvp: Option<InlineRsvpHandler>,
    pub(super) on_open_invite_settings: Option<EditorHandler>,
    pub(super) on_open_proposal_thread: Option<ThreadJumpHandler>,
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
        let baseline_form = form.clone();
        let baseline_attendees = attendees.clone();
        Self {
            env,
            text_focus: std::array::from_fn(|_| cx.focus_handle()),
            fields: FormFields::new(cx),
            guest_msg_text: String::new(),
            guest_msg_focus: cx.focus_handle(),
            video_call: VideoCallState::new(InviteSettings::default()),
            vc_paste_focus: cx.focus_handle(),
            form,
            baseline_form,
            calendars,
            attendees,
            baseline_attendees,
            attendee_text: String::new(),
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
            prompt_msg_text: String::new(),
            prompt_msg_focus: cx.focus_handle(),
            publish_recipients: Vec::new(),
            publish_to_text: String::new(),
            publish_to_focus: cx.focus_handle(),
            existing_calendar_id,
            read_only,
            recurring,
            alarm_count: 1,
            organizer_is_me,
            on_close: None,
            on_save_request: None,
            on_delete_request: None,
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

    pub fn alarm_count(mut self, count: usize) -> Self {
        self.alarm_count = count;
        self
    }

    pub fn on_close(mut self, f: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        self.on_close = Some(Rc::new(f));
        self
    }

    pub fn on_save_request(
        mut self,
        f: impl Fn(&SaveEventRequest, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_save_request = Some(Rc::new(f));
        self
    }

    pub fn on_delete_request(
        mut self,
        f: impl Fn(DeleteEventRequest, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_delete_request = Some(Rc::new(f));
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
        if self.recurring {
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
        if self.fields.close_menu() {
            cx.notify();
            return true;
        }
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
        self.fields.clear_drafts();
        self.form = form;
        cx.notify();
    }

    pub fn form(&self) -> &EventForm {
        &self.form
    }

    pub fn attendees(&self) -> &[CalendarAttendee] {
        &self.attendees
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

    pub fn attendee_text(&self) -> &str {
        &self.attendee_text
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

    pub fn prompt_msg_text(&self) -> &str {
        &self.prompt_msg_text
    }

    pub fn prompt_msg_focus(&self) -> &gpui::FocusHandle {
        &self.prompt_msg_focus
    }

    pub fn publish_recipients(&self) -> &[String] {
        &self.publish_recipients
    }

    pub fn publish_to_text(&self) -> &str {
        &self.publish_to_text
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

    pub(super) fn current_diff(&self) -> crate::calendar_ui::send_preview::FormDiff {
        compute_form_diff(
            &self.baseline_form,
            &self.form,
            &self.baseline_attendees,
            &self.attendees,
            self.my_addresses(),
        )
    }

    pub(super) fn current_preview(&self) -> SendPreview {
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
            _ => {}
        }
    }

    pub fn set_video_call_draft(&mut self, text: &str) {
        self.video_call.draft = text.to_owned();
        self.video_call.touched = true;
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
            _ => {}
        }
    }

    pub fn set_attendee_text(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.attendee_text = text.to_owned();
        let query = text.trim();
        if query.is_empty() {
            self.contact_suggestions.clear();
        } else if let Some(callback) = self.on_query_contacts.clone() {
            callback(query, window, cx);
        }
    }

    pub fn pick_contact_suggestion(
        &mut self,
        email: &str,
        name: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.attendee_text.clear();
        self.contact_suggestions.clear();
        if self.add_attendee_with_name(email, name)
            && let Some(cb) = self.on_add_attendee.clone()
        {
            cb(email, window, cx);
        }
        cx.notify();
    }

    pub fn commit_attendee_draft(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let raw = self.attendee_text.trim().to_owned();
        self.attendee_text.clear();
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
            self.fields.clear_drafts();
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
        self.prompt_msg_text.clear();
        self.prompt = Some(EditorPrompt::Remind { emails });
        cx.notify();
    }

    pub fn open_publish_prompt(&mut self, cx: &mut Context<Self>) {
        self.prompt_msg_text.clear();
        self.publish_to_text.clear();
        self.publish_recipients.clear();
        self.prompt = Some(EditorPrompt::Publish);
        cx.notify();
    }

    pub fn focus_prompt_msg(&self, window: &mut Window) {
        window.focus(&self.prompt_msg_focus);
    }

    pub fn set_prompt_msg(&mut self, text: &str) {
        self.prompt_msg_text = text.to_owned();
    }

    pub fn focus_publish_to(&self, window: &mut Window) {
        window.focus(&self.publish_to_focus);
    }

    pub fn handle_publish_to_key(&mut self, event: &gpui::KeyDownEvent, cx: &mut Context<Self>) {
        if matches!(event.keystroke.key.as_str(), "enter" | "," | ";") {
            cx.stop_propagation();
            self.commit_publish_to_draft();
            cx.notify();
        }
    }

    pub fn set_publish_to(&mut self, text: &str) {
        self.publish_to_text = text.to_owned();
    }

    fn commit_publish_to_draft(&mut self) {
        let raw = self.publish_to_text.trim().to_owned();
        self.publish_to_text.clear();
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
        let msg = self.prompt_msg_text.trim().to_owned();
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
        let msg = self.prompt_msg_text.trim().to_owned();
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
        if self.recurring {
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
        let msg = self.guest_msg_text.trim().to_owned();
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
        }
        cx.notify();
    }

    pub(super) fn validated_form(&self) -> Result<EventForm, StringKey> {
        match super::validate_form(&self.form) {
            Some(error) => Err(error),
            None => Ok(self.form.clone()),
        }
    }
}

impl FormView for EventEditor {
    fn parts(&mut self) -> (&mut EventForm, &mut FormFields) {
        (&mut self.form, &mut self.fields)
    }
}
