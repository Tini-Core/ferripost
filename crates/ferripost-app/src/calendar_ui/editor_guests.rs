//! The guests of the event in the editor: who they are, who organizes, and
//! what changes for them.

use ferripost_core::i18n::StringKey;
use gpui::{Context, Window};

use super::address_input::AddressTarget;
use super::address_input::ContactSuggestion;
use super::event_editor::EventEditor;
use super::guest_tracking::Tracking;
use super::send_preview::{
    EventDiff, GuestNames, SendPreview, SendPreviewInput, event_diff, guests_besides_organizer,
    send_preview,
};
use super::types::CalendarAttendee;

const MAX_INFORMATION_RECIPIENTS: usize = 50;

impl EventEditor {
    /// Who the stored event names as its organizer.
    pub fn set_organizer(&mut self, organizer: Option<ContactSuggestion>, cx: &mut Context<Self>) {
        self.stored_organizer = organizer;
        cx.notify();
    }

    /// These guests come from a mail thread.
    pub fn set_from_thread(&mut self, cx: &mut Context<Self>) {
        self.from_thread = Some(self.attendees.iter().map(|a| a.email.clone()).collect());
        cx.notify();
    }

    /// The stored organizer, or the user as soon as there are guests.
    pub(super) fn organizer(&self) -> Option<ContactSuggestion> {
        self.stored_organizer.clone().or_else(|| {
            let own = self.own_address().filter(|_| !self.attendees.is_empty())?;
            Some(ContactSuggestion {
                email: own.to_owned(),
                name: None,
            })
        })
    }

    pub(super) fn organizer_address(&self) -> Option<&str> {
        self.stored_organizer
            .as_ref()
            .map(|organizer| organizer.email.as_str())
            .or_else(|| self.own_address())
    }

    pub fn own_address(&self) -> Option<&str> {
        match &self.scheduling_info {
            Some(info) => info.own_address.as_deref(),
            None => self
                .calendars
                .iter()
                .find(|c| Some(c.id) == self.form.calendar_id)
                .and_then(|c| c.organizer.as_deref()),
        }
    }

    pub(super) fn is_my_address(&self, email: &str) -> bool {
        let email = email.to_lowercase();
        self.scheduling_info
            .as_ref()
            .is_some_and(|info| info.my_addresses.contains(&email))
            || self.own_address() == Some(&email)
    }

    pub(super) fn is_from_thread(&self, email: &str) -> bool {
        self.from_thread
            .as_ref()
            .is_some_and(|guests| guests.iter().any(|guest| guest == email))
    }

    /// "Filled in from the thread: …" above a new event.
    pub(super) fn thread_note(&self) -> Option<String> {
        let env = &self.env;
        Some(match self.from_thread.as_ref()?.len() {
            0 => env.t(StringKey::OtFilledIn0).to_owned(),
            1 => env.t(StringKey::OtFilledIn1).to_owned(),
            n => env.fmt(StringKey::OtFilledIn, &[("n", &n.to_string())]),
        })
    }

    pub(super) fn guest_names(&self) -> GuestNames {
        self.baseline_attendees
            .iter()
            .chain(&self.attendees)
            .filter_map(|guest| Some((guest.email.to_lowercase(), guest.name.clone()?)))
            .collect()
    }

    /// Guests who hear of a deletion: everyone the stored event invited.
    pub(super) fn guests_to_cancel(&self) -> Vec<String> {
        guests_besides_organizer(&self.baseline_attendees, self.organizer_address())
    }

    pub(super) fn server_sends(&self) -> bool {
        self.scheduling_info
            .as_ref()
            .is_some_and(|info| info.server_sends)
    }

    pub(super) fn current_diff(&self) -> EventDiff {
        event_diff(
            (&self.baseline_form, &self.baseline_attendees),
            (&self.form, &self.attendees),
        )
    }

    pub(super) fn current_preview(&self) -> SendPreview {
        let organizer = self.organizer_address();
        let before = if self.is_existing() {
            guests_besides_organizer(&self.baseline_attendees, organizer)
        } else {
            Vec::new()
        };
        send_preview(SendPreviewInput {
            existing: self.is_existing(),
            organizer_is_me: self.organizer_is_me && !self.read_only,
            server_sends: self.server_sends(),
            auto_updates: self.video_call.settings.guest_updates == "auto",
            silent: self.silent,
            guests_before: before,
            guests: guests_besides_organizer(&self.attendees, organizer),
            diff: &self.current_diff(),
        })
    }

    /// What is known about the guests of a stored event the user organizes.
    pub(super) fn tracking(&self, unsaved: bool) -> Option<Tracking<'_>> {
        let info = self
            .scheduling_info
            .as_ref()
            .filter(|info| info.organizer_is_me && self.is_existing())?;
        let sends = !self.read_only && !info.server_sends;
        Some(Tracking {
            info,
            can_send: sends && !info.send_waiting && !unsaved,
            save_first: sends && unsaved,
        })
    }

    // --- Changing the list ---------------------------------------------------

    /// Whether an address is no suggestion for this field any more.
    pub(super) fn is_taken(&self, target: AddressTarget, email: &str) -> bool {
        self.is_my_address(email)
            || self
                .attendees
                .iter()
                .any(|guest| guest.email.eq_ignore_ascii_case(email))
            || (target == AddressTarget::Information
                && self
                    .information_recipients
                    .iter()
                    .any(|to| to.eq_ignore_ascii_case(email)))
    }

    pub(super) fn add_guest(&mut self, email: &str, name: Option<&str>) {
        if !self.is_taken(AddressTarget::Guests, email) {
            self.attendees.push(CalendarAttendee::new(
                email.to_lowercase(),
                name.map(str::to_owned),
            ));
        }
    }

    pub(super) fn remove_guest(&mut self, email: &str, cx: &mut Context<Self>) {
        self.attendees
            .retain(|guest| !guest.email.eq_ignore_ascii_case(email));
        cx.notify();
    }

    pub(super) fn set_guest_role(&mut self, email: &str, role: &str, cx: &mut Context<Self>) {
        for guest in &mut self.attendees {
            if guest.email.eq_ignore_ascii_case(email) {
                guest.role = role.to_owned();
            }
        }
        cx.notify();
    }

    pub(super) fn information_recipients(&self) -> &[String] {
        &self.information_recipients
    }

    pub(super) fn add_information_recipient(&mut self, email: &str) {
        if !self.is_taken(AddressTarget::Information, email)
            && self.information_recipients.len() < MAX_INFORMATION_RECIPIENTS
        {
            self.information_recipients.push(email.to_lowercase());
        }
    }

    pub(super) fn remove_information_recipient(&mut self, email: &str, cx: &mut Context<Self>) {
        self.information_recipients.retain(|to| to != email);
        cx.notify();
    }

    // --- The rows -----------------------------------------------------------

    pub(super) fn is_guest_open(&self, email: &str) -> bool {
        self.open_guests.contains(email)
    }

    pub(super) fn toggle_guest_open(&mut self, email: &str, cx: &mut Context<Self>) {
        if !self.open_guests.remove(email) {
            self.open_guests.insert(email.to_owned());
        }
        cx.notify();
    }

    pub(super) fn copied_guest(&self) -> Option<&str> {
        self.copied_guest.as_deref()
    }

    pub(super) fn set_copied_guest(&mut self, email: Option<String>, cx: &mut Context<Self>) {
        self.copied_guest = email;
        cx.notify();
    }

    pub(super) fn resend_to_guest(
        &mut self,
        email: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(resend) = self.on_resend_invitation.clone() {
            resend(email, window, cx);
        }
    }

    pub(super) fn open_proposal_thread(
        &mut self,
        thread_key: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(open) = self.on_open_proposal_thread.clone() {
            open(thread_key, window, cx);
        }
    }
}
