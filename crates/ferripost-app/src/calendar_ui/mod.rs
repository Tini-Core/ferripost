//! GPUI calendar and iMIP invitation views.
//!
//! * [`palette`] holds the eight Letterpress calendar colors.
//! * [`dates`] is the DST-safe local-date arithmetic (weeks start Monday).
//! * [`layout`] is the pure overlap/band layout engine of the grids.
//! * [`rrule`] builds and parses the representable recurrence subset.
//! * [`format`] formats days, times and invitation text in DE/EN.
//! * [`types`] are the plain data records the views render.
//! * [`state`] is the calendar view state and its keyboard model.
//! * [`blocks`] renders single events (time-grid block, band, month chip).
//! * [`sidebar`], [`rail_agenda`], [`time_grid`], [`month_grid`] and
//!   [`calendar_sheet`] compose the calendar view.
//! * [`event_editor`] is the docked/overlay event editor with attendees,
//!   recurrence, scope choice and delete dialog.
//! * [`invitation_cards`] renders iMIP invitation, proposal, kept and
//!   AI event-suggestion cards inside the mail thread.
//!
//! All views are driven by plain data plus the shared [`ReaderEnv`] (theme,
//! mode, language, clock) so they render deterministically in headless
//! `#[gpui::test]` tests across every theme and mode.

mod address_input;
mod attendees_section;
mod availability_strip;
mod blocks;
mod calendar_sheet;
mod card_text;
mod dates;
mod declined_list;
mod delete_dialog;
mod editor_fields;
mod editor_form;
mod editor_guests;
mod editor_prompts;
mod editor_view;
mod event_editor;
mod format;
mod grid;
mod guest_tracking;
mod invitation_cards;
mod layout;
mod month_grid;
mod palette;
mod proposal_cards;
mod quick_create;
mod rail_agenda;
mod rrule;
mod send_preview;
mod sidebar;
mod state;
mod time_fields;
mod time_grid;
mod types;
mod video_call_field;

#[cfg(test)]
mod organizer_tests;
#[cfg(test)]
mod tests;

pub use address_input::*;
pub use attendees_section::*;
pub use availability_strip::*;
pub use blocks::*;
pub use calendar_sheet::*;
pub use card_text::*;
pub use dates::*;
pub use editor_fields::*;
pub use editor_form::*;
pub use editor_prompts::*;
pub use event_editor::*;
pub use format::*;
pub use grid::*;
pub use guest_tracking::*;
pub use invitation_cards::*;
pub use layout::*;
pub use month_grid::*;
pub use palette::*;
pub use proposal_cards::*;
pub use quick_create::*;
pub use rail_agenda::*;
pub use rrule::*;
pub use send_preview::*;
pub use sidebar::*;
pub use state::*;
pub use time_fields::*;
pub use time_grid::*;
pub use types::*;
pub use video_call_field::*;
