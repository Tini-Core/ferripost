//! The event editor. Docks at `>= 900px`.
//!
//! This module holds its state and what saving and deleting do;
//! [`super::editor_guests`] the guests, [`super::editor_view`] how it looks.

use std::collections::HashSet;
use std::rc::Rc;

use ferripost_core::i18n::StringKey;
use ferripost_dav::itip::EventSchedulingInfo;
use gpui::{App, Context, Window};

use crate::calendar_ui::address_input::{AddressInput, AddressTarget, ContactSuggestion};
use crate::calendar_ui::availability_strip::{
    PersonAvailability, find_common_free_slot, form_utc_range,
};
use crate::calendar_ui::editor_fields::{AttendeeHandler, EditorHandler};
use crate::calendar_ui::editor_prompts::EditorPrompt;
use crate::calendar_ui::send_preview::{SendPreview, notify_option, will_send};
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
#[derive(Debug, Clone)]
pub struct DeleteEventRequest {
    pub scope: Option<CalendarEditScope>,
    pub notify_attendees: Option<bool>,
    /// A line for the guests, sent with the cancellation.
    pub message: Option<String>,
}

pub type SaveRequestHandler = Rc<dyn Fn(&SaveEventRequest, &mut Window, &mut App)>;
pub type DeleteRequestHandler = Rc<dyn Fn(DeleteEventRequest, &mut Window, &mut App)>;
pub type RemindGuestsHandler = Rc<dyn Fn(&[String], Option<&str>, &mut Window, &mut App)>;
pub type PublishEventHandler = Rc<dyn Fn(&[String], Option<&str>, &mut Window, &mut App)>;
pub type ContactQueryHandler = Rc<dyn Fn(&str, &mut Window, &mut App)>;
pub type InlineRsvpHandler = Rc<dyn Fn(i64, RsvpPartstat, &mut Window, &mut App)>;
pub type ThreadJumpHandler = Rc<dyn Fn(&str, &mut Window, &mut App)>;

/// Where the keyboard goes with the next frame.
#[derive(Clone, Copy)]
pub(super) enum NextFocus {
    Prompt,
    Save,
}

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
    pub(super) stored_organizer: Option<ContactSuggestion>,
    /// Guests who come from a mail thread, for an event made from one.
    pub(super) from_thread: Option<Vec<String>>,
    pub(super) guest_input: AddressInput,
    pub(super) information_input: AddressInput,
    /// The field that asked for suggestions last.
    pub(super) address_target: AddressTarget,
    /// Guests whose actions are shown.
    pub(super) open_guests: HashSet<String>,
    pub(super) copied_guest: Option<String>,
    pub(super) scheduling_info: Option<EventSchedulingInfo>,
    pub(super) availability: Vec<PersonAvailability>,
    pub(super) no_free_slot: bool,
    pub(super) silent: bool,
    pub(super) rsvp_busy: bool,
    pub(super) prompt: Option<EditorPrompt>,
    /// The button of the question that Enter presses.
    pub(super) prompt_focus: gpui::FocusHandle,
    pub(super) save_focus: gpui::FocusHandle,
    pub(super) focus_next: Option<NextFocus>,
    pub(super) prompt_msg_text: String,
    pub(super) prompt_msg_focus: gpui::FocusHandle,
    pub(super) information_recipients: Vec<String>,
    pub(super) existing_calendar_id: Option<i64>,
    pub(super) read_only: bool,
    pub(super) recurring: bool,
    /// Not on the server yet.
    pub(super) pending: bool,
    /// How many reminders the stored event has.
    pub(super) alarm_count: usize,
    pub(super) organizer_is_me: bool,
    pub(super) on_close: Option<EditorHandler>,
    pub(super) on_save_request: Option<SaveRequestHandler>,
    pub(super) on_delete_request: Option<DeleteRequestHandler>,
    pub(super) on_resend_invitation: Option<AttendeeHandler>,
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
            stored_organizer: None,
            from_thread: None,
            guest_input: AddressInput::new(cx),
            information_input: AddressInput::new(cx),
            address_target: AddressTarget::Guests,
            open_guests: HashSet::new(),
            copied_guest: None,
            scheduling_info: None,
            availability: Vec::new(),
            no_free_slot: false,
            silent: false,
            rsvp_busy: false,
            prompt: None,
            prompt_focus: cx.focus_handle(),
            save_focus: cx.focus_handle(),
            focus_next: None,
            prompt_msg_text: String::new(),
            prompt_msg_focus: cx.focus_handle(),
            information_recipients: Vec::new(),
            existing_calendar_id,
            read_only,
            recurring,
            pending: false,
            alarm_count: 1,
            organizer_is_me,
            on_close: None,
            on_save_request: None,
            on_delete_request: None,
            on_resend_invitation: None,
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

    pub fn pending(mut self, pending: bool) -> Self {
        self.pending = pending;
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

    pub fn on_resend_invitation(
        mut self,
        f: impl Fn(&str, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_resend_invitation = Some(Rc::new(f));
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

    pub fn set_rsvp_busy(&mut self, busy: bool, cx: &mut Context<Self>) {
        self.rsvp_busy = busy;
        cx.notify();
    }

    pub(crate) fn dismiss_dialog(&mut self, cx: &mut Context<Self>) -> bool {
        if self.fields.close_menu() {
            cx.notify();
            return true;
        }
        if self.prompt.is_some() {
            self.close_prompt(cx);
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

    fn open_prompt(&mut self, prompt: EditorPrompt, cx: &mut Context<Self>) {
        self.prompt_msg_text.clear();
        self.focus_next = Some(NextFocus::Prompt);
        self.prompt = Some(prompt);
        cx.notify();
    }

    /// The keyboard goes back to the button the question came from.
    pub(super) fn close_prompt(&mut self, cx: &mut Context<Self>) {
        self.focus_next = Some(NextFocus::Save);
        self.prompt = None;
        cx.notify();
    }

    pub(super) fn open_remind_prompt(&mut self, emails: Vec<String>, cx: &mut Context<Self>) {
        self.open_prompt(EditorPrompt::Remind { emails }, cx);
    }

    pub(super) fn open_publish_prompt(&mut self, cx: &mut Context<Self>) {
        self.information_input.clear();
        self.information_recipients.clear();
        self.open_prompt(EditorPrompt::Publish, cx);
    }

    /// Moves the keyboard to where the last step wants it.
    pub(super) fn take_focus(&mut self, window: &mut Window) {
        match self.focus_next.take() {
            Some(NextFocus::Save) => window.focus(&self.save_focus),
            Some(NextFocus::Prompt) if self.prompt == Some(EditorPrompt::Publish) => {
                self.information_input.focus(window);
            }
            Some(NextFocus::Prompt) => window.focus(&self.prompt_focus),
            None => {}
        }
    }

    fn prompt_message(&self) -> Option<String> {
        let text = self.prompt_msg_text.trim();
        (!text.is_empty()).then(|| text.to_owned())
    }

    pub(super) fn submit_remind(
        &mut self,
        emails: &[String],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let message = self.prompt_message();
        self.close_prompt(cx);
        if let Some(remind) = self.on_remind_guests.clone() {
            remind(emails, message.as_deref(), window, cx);
        }
    }

    pub(super) fn submit_publish(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let message = self.prompt_message();
        let to = std::mem::take(&mut self.information_recipients);
        self.close_prompt(cx);
        if let Some(publish) = self.on_publish_event.clone() {
            publish(&to, message.as_deref(), window, cx);
        }
    }

    pub fn handle_save_clicked(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.read_only || self.prompt.is_some() || self.validated_form().is_err() {
            return;
        }
        if self.is_existing() && !self.current_diff().any() {
            self.close(window, cx);
        } else if self.recurring {
            self.open_prompt(EditorPrompt::SaveScope, cx);
        } else {
            self.save_with_scope(None, window, cx);
        }
    }

    pub(super) fn save_with_scope(
        &mut self,
        scope: Option<CalendarEditScope>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if matches!(self.current_preview(), SendPreview::Ask { .. }) {
            self.open_prompt(EditorPrompt::Ask { scope }, cx);
        } else {
            self.submit_save(scope, None, window, cx);
        }
    }

    /// `answer` is what the user chose when asked whether to tell the guests.
    pub(super) fn submit_save(
        &mut self,
        scope: Option<CalendarEditScope>,
        answer: Option<bool>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Ok(form) = self.validated_form() else {
            return;
        };
        let preview = self.current_preview();
        let notify_attendees = notify_option(&preview, answer);
        let note = self.guest_msg_text.trim();
        let message = (will_send(&preview) && notify_attendees != Some(false) && !note.is_empty())
            .then(|| note.to_owned());
        let request = SaveEventRequest {
            form,
            attendees: self.attendees.clone(),
            scope,
            notify_attendees,
            message,
        };
        self.close_prompt(cx);
        if let Some(save) = self.on_save_request.clone() {
            save(&request, window, cx);
        }
    }

    pub(super) fn request_delete(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.recurring {
            self.open_prompt(EditorPrompt::DeleteScope, cx);
        } else {
            self.delete_with_scope(None, window, cx);
        }
    }

    pub(super) fn delete_with_scope(
        &mut self,
        scope: Option<CalendarEditScope>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.organizer_is_me && !self.guests_to_cancel().is_empty() {
            self.open_prompt(EditorPrompt::Cancel { scope }, cx);
        } else if scope.is_some() {
            self.submit_delete(scope, None, window, cx);
        } else {
            self.open_prompt(EditorPrompt::DeleteConfirm, cx);
        }
    }

    pub(super) fn submit_delete(
        &mut self,
        scope: Option<CalendarEditScope>,
        notify_attendees: Option<bool>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let message = self
            .prompt_message()
            .filter(|_| notify_attendees == Some(true));
        self.close_prompt(cx);
        if let Some(delete) = self.on_delete_request.clone() {
            let request = DeleteEventRequest {
                scope,
                notify_attendees,
                message,
            };
            delete(request, window, cx);
        }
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
