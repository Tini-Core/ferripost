//! UI state of the calendar view: view mode, anchor day, selection, editor,
//! quick-create, delete target, declined list and the keyboard model.

use chrono::NaiveDate;

use crate::calendar_ui::types::{DeleteTarget, EditorTarget, QuickSlot};

/// The calendar view mode (`CalView`).
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum CalendarViewMode {
    Day,
    #[default]
    Week,
    Month,
}

impl CalendarViewMode {
    /// All modes in toolbar order.
    pub const ALL: [Self; 3] = [Self::Day, Self::Week, Self::Month];

    /// The mode's key hint (first letter).
    pub fn key_hint(self) -> char {
        match self {
            Self::Day => 'd',
            Self::Week => 'w',
            Self::Month => 'm',
        }
    }
}

/// A keyboard action of the calendar view (`CalendarAction`).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CalendarAction {
    Day,
    Week,
    Month,
    Today,
    Prev,
    Next,
    New,
    Open,
    Edit,
    Delete,
    Escape,
}

/// Map a key to a calendar action (`calendarKeyAction`). Pure, so the keymap
/// can be tested without a window.
pub fn calendar_key_action(key: &str) -> Option<CalendarAction> {
    match key {
        "d" => Some(CalendarAction::Day),
        "w" => Some(CalendarAction::Week),
        "m" => Some(CalendarAction::Month),
        "t" => Some(CalendarAction::Today),
        "j" | "ArrowRight" => Some(CalendarAction::Next),
        "k" | "ArrowLeft" => Some(CalendarAction::Prev),
        "n" => Some(CalendarAction::New),
        "Enter" => Some(CalendarAction::Open),
        "e" => Some(CalendarAction::Edit),
        "Backspace" | "Delete" => Some(CalendarAction::Delete),
        "Escape" => Some(CalendarAction::Escape),
        _ => None,
    }
}

/// The UI state of the calendar view.
#[derive(Clone, Debug)]
pub struct CalendarState {
    pub mode: CalendarViewMode,
    /// The anchor day; week/month derive from it.
    pub anchor_date: NaiveDate,
    pub selected_key: Option<String>,
    pub editor_state: Option<EditorTarget>,
    /// The suggestion from a mail that the new event in the editor came from.
    pub suggestion: Option<i64>,
    pub quick_create: Option<QuickSlot>,
    pub delete_target: Option<DeleteTarget>,
    /// The Declined list takes the place of the grid.
    pub declined_open: bool,
    /// "Show declined" overlays declined instances on the grid (dashed).
    pub show_declined: bool,
    /// Calendar visibility by calendar ID.
    pub visibility: std::collections::HashMap<i64, bool>,
    /// Calendar color overrides by calendar ID (`None` = server/default).
    pub color_overrides: std::collections::HashMap<i64, Option<String>>,
}

impl CalendarState {
    /// A fresh state anchored on `today`.
    pub fn new(today: NaiveDate) -> Self {
        Self {
            mode: CalendarViewMode::Week,
            anchor_date: today,
            selected_key: None,
            editor_state: None,
            suggestion: None,
            quick_create: None,
            delete_target: None,
            declined_open: false,
            show_declined: false,
            visibility: std::collections::HashMap::new(),
            color_overrides: std::collections::HashMap::new(),
        }
    }

    /// Open the Declined list (from the side column or an invitation card).
    pub fn open_declined(&mut self) {
        self.declined_open = true;
        self.editor_state = None;
        self.quick_create = None;
    }

    pub fn close_declined(&mut self) {
        self.declined_open = false;
    }

    pub fn set_mode(&mut self, mode: CalendarViewMode) {
        self.mode = mode;
        self.quick_create = None;
        self.declined_open = false;
    }

    pub fn set_anchor(&mut self, anchor: NaiveDate) {
        self.anchor_date = anchor;
        self.quick_create = None;
        self.declined_open = false;
    }

    /// Set the anchor to `day` and switch to the day view (month "+k more",
    /// day number).
    pub fn show_day(&mut self, day: NaiveDate) {
        self.anchor_date = day;
        self.mode = CalendarViewMode::Day;
        self.quick_create = None;
        self.declined_open = false;
    }

    pub fn go_today(&mut self, today: NaiveDate) {
        self.anchor_date = today;
        self.quick_create = None;
        self.declined_open = false;
    }

    /// Shift the anchor one period forward/back.
    pub fn shift(&mut self, dir: i64) {
        self.anchor_date =
            crate::calendar_ui::dates::shift_anchor(self.mode, self.anchor_date, dir);
        self.quick_create = None;
        self.declined_open = false;
    }

    pub fn select(&mut self, key: Option<String>) {
        self.selected_key = key;
    }

    pub fn open_existing(&mut self, object_id: i64, recurrence_id: Option<String>) {
        self.selected_key = Some(crate::calendar_ui::types::CalendarInstance::instance_key(
            object_id,
            recurrence_id.as_deref(),
        ));
        self.editor_state = Some(EditorTarget::Existing {
            object_id,
            recurrence_id,
        });
        self.quick_create = None;
    }

    pub fn open_new(&mut self, form: crate::calendar_ui::types::EventForm, rev: u64) {
        self.editor_state = Some(EditorTarget::New {
            form: Box::new(form),
            rev,
        });
        self.suggestion = None;
        self.quick_create = None;
        self.declined_open = false;
    }

    /// The suggestion that saving the open editor settles.
    pub fn edited_suggestion(&self) -> Option<i64> {
        matches!(self.editor_state, Some(EditorTarget::New { .. }))
            .then_some(self.suggestion)
            .flatten()
    }

    /// Cancel/close the editor.
    pub fn close_editor(&mut self) {
        self.editor_state = None;
    }

    pub fn set_quick(&mut self, quick: Option<QuickSlot>) {
        self.quick_create = quick;
    }

    pub fn set_delete_target(&mut self, target: Option<DeleteTarget>) {
        self.delete_target = target;
    }

    /// The Escape cascade: delete dialog → quick create → editor → selection.
    /// Returns what was closed (for tests).
    pub fn escape(&mut self) -> Option<&'static str> {
        if self.delete_target.is_some() {
            self.delete_target = None;
            Some("delete")
        } else if self.quick_create.is_some() {
            self.quick_create = None;
            Some("quick")
        } else if self.editor_state.is_some() {
            self.editor_state = None;
            Some("editor")
        } else if self.selected_key.is_some() {
            self.selected_key = None;
            Some("selection")
        } else {
            None
        }
    }

    /// Whether a calendar is visible (default: visible).
    pub fn is_visible(&self, calendar_id: i64) -> bool {
        self.visibility.get(&calendar_id).copied().unwrap_or(true)
    }

    pub fn set_visible(&mut self, calendar_id: i64, visible: bool) {
        self.visibility.insert(calendar_id, visible);
    }
}

/// The agenda items of Ferris rail:
/// today's remaining events and tomorrow's.
#[derive(Clone, Debug, Default)]
pub struct AgendaItems {
    pub today: Vec<crate::calendar_ui::types::CalendarInstance>,
    pub tomorrow: Vec<crate::calendar_ui::types::CalendarInstance>,
}

/// Query window `[today 00:00, day after tomorrow 00:00)` in UTC ms.
pub fn agenda_range(now: NaiveDate) -> (i64, i64) {
    let start = super::ms_of_local_midnight(now, &chrono::Local);
    let end = super::ms_of_local_midnight(super::add_days(now, 2), &chrono::Local);
    (start, end)
}

/// Today: only what is not over yet (all-day stays for the whole day);
/// tomorrow: everything. Cancelled events are dropped (`agendaItems`).
/// Day assignment uses the caller's timezone `tz`.
pub fn agenda_items<Tz: chrono::TimeZone>(
    events: &[crate::calendar_ui::types::CalendarInstance],
    now: NaiveDate,
    now_ms: i64,
    tz: &Tz,
) -> AgendaItems {
    let today = now;
    let tomorrow = crate::calendar_ui::dates::add_days(now, 1);
    let mut out = AgendaItems::default();
    let mut sorted: Vec<_> = events.to_vec();
    sorted.sort_by(crate::calendar_ui::layout::compare_events);
    for e in &sorted {
        if e.is_cancelled() {
            continue;
        }
        let (start_day, end_day) = crate::calendar_ui::layout::day_range(e, tz);
        if today >= start_day && today < end_day && (e.all_day || e.end_utc > now_ms) {
            out.today.push(e.clone());
        }
        if tomorrow >= start_day && tomorrow < end_day {
            out.tomorrow.push(e.clone());
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::calendar_ui::types::CalendarInstance;

    fn d(y: i32, m: u32, day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, day).expect("valid date")
    }

    fn ms(y: i32, mo: u32, day: u32, h: u32, mi: u32) -> i64 {
        NaiveDate::from_ymd_opt(y, mo, day)
            .and_then(|d| d.and_hms_opt(h, mi, 0))
            .map(|dt| dt.and_utc().timestamp_millis())
            .expect("valid datetime")
    }

    fn event(key: &str, start: i64, end: i64) -> CalendarInstance {
        CalendarInstance {
            key: key.to_owned(),
            object_id: 1,
            calendar_id: 1,
            start_utc: start,
            end_utc: end,
            summary: key.to_owned(),
            ..Default::default()
        }
    }

    #[test]
    fn calendar_key_actions_match_shortcuts() {
        assert_eq!(calendar_key_action("d"), Some(CalendarAction::Day));
        assert_eq!(calendar_key_action("w"), Some(CalendarAction::Week));
        assert_eq!(calendar_key_action("m"), Some(CalendarAction::Month));
        assert_eq!(calendar_key_action("t"), Some(CalendarAction::Today));
        assert_eq!(calendar_key_action("j"), Some(CalendarAction::Next));
        assert_eq!(
            calendar_key_action("ArrowRight"),
            Some(CalendarAction::Next)
        );
        assert_eq!(calendar_key_action("k"), Some(CalendarAction::Prev));
        assert_eq!(calendar_key_action("ArrowLeft"), Some(CalendarAction::Prev));
        assert_eq!(calendar_key_action("n"), Some(CalendarAction::New));
        assert_eq!(calendar_key_action("Enter"), Some(CalendarAction::Open));
        assert_eq!(calendar_key_action("e"), Some(CalendarAction::Edit));
        assert_eq!(
            calendar_key_action("Backspace"),
            Some(CalendarAction::Delete)
        );
        assert_eq!(calendar_key_action("Delete"), Some(CalendarAction::Delete));
        assert_eq!(calendar_key_action("Escape"), Some(CalendarAction::Escape));
        assert_eq!(calendar_key_action("x"), None);
        assert_eq!(calendar_key_action(""), None);
    }

    #[test]
    fn mode_switches_and_anchor_shifts() {
        let mut st = CalendarState::new(d(2026, 7, 15));
        assert_eq!(st.mode, CalendarViewMode::Week);
        st.set_mode(CalendarViewMode::Day);
        assert_eq!(st.mode, CalendarViewMode::Day);
        st.shift(1);
        assert_eq!(st.anchor_date, d(2026, 7, 16));
        st.set_mode(CalendarViewMode::Week);
        st.shift(-1);
        assert_eq!(st.anchor_date, d(2026, 7, 9));
        st.set_mode(CalendarViewMode::Month);
        st.shift(1);
        assert_eq!(st.anchor_date, d(2026, 8, 9));
        st.go_today(d(2026, 7, 15));
        assert_eq!(st.anchor_date, d(2026, 7, 15));
    }

    #[test]
    fn show_day_switches_to_day_mode() {
        let mut st = CalendarState::new(d(2026, 7, 15));
        st.set_mode(CalendarViewMode::Month);
        st.show_day(d(2026, 7, 20));
        assert_eq!(st.mode, CalendarViewMode::Day);
        assert_eq!(st.anchor_date, d(2026, 7, 20));
    }

    #[test]
    fn escape_cascade_closes_topmost_first() {
        let mut st = CalendarState::new(d(2026, 7, 15));
        assert_eq!(st.escape(), None, "nothing to close");
        st.select(Some("1:".to_owned()));
        assert_eq!(st.escape(), Some("selection"));
        st.open_existing(1, None);
        assert_eq!(st.escape(), Some("editor"));
        st.set_quick(Some(QuickSlot {
            start_ms: 0,
            end_ms: 3_600_000,
            all_day: false,
        }));
        assert_eq!(st.escape(), Some("quick"));
        st.set_delete_target(Some(DeleteTarget {
            object_id: 1,
            recurrence_id: None,
            recurring: false,
            summary: "x".to_owned(),
            guests: None,
            notify: true,
        }));
        assert_eq!(st.escape(), Some("delete"));
        // open_existing set selected_key, so one more escape closes the selection.
        assert_eq!(st.escape(), Some("selection"));
        assert_eq!(st.escape(), None, "all closed");
    }

    #[test]
    fn opening_editor_clears_quick_create() {
        let mut st = CalendarState::new(d(2026, 7, 15));
        st.set_quick(Some(QuickSlot {
            start_ms: 0,
            end_ms: 1,
            all_day: false,
        }));
        st.open_existing(5, Some("2026-07-15".to_owned()));
        assert!(st.quick_create.is_none());
        assert!(st.editor_state.is_some());
        assert_eq!(st.selected_key.as_deref(), Some("5:2026-07-15"));
        // open_new also closes the Declined list (like the renderer).
        st.open_declined();
        assert!(st.declined_open);
        let form = crate::calendar_ui::types::EventForm {
            summary: String::new(),
            location: String::new(),
            description: String::new(),
            conference: String::new(),
            all_day: false,
            start_date: d(2026, 7, 15),
            start_time: "09:00".to_owned(),
            end_date: d(2026, 7, 15),
            end_time: "10:00".to_owned(),
            tzid: None,
            calendar_id: Some(1),
            rec: crate::calendar_ui::rrule::NO_RECURRENCE,
            rec_custom: None,
            alarm: crate::calendar_ui::rrule::AlarmChoice::None,
            transparency: crate::calendar_ui::types::Transparency::Opaque,
        };
        st.open_new(form, 1);
        assert!(!st.declined_open);
    }

    #[test]
    fn visibility_defaults_to_visible() {
        let mut st = CalendarState::new(d(2026, 7, 15));
        assert!(st.is_visible(42));
        st.set_visible(42, false);
        assert!(!st.is_visible(42));
        st.set_visible(42, true);
        assert!(st.is_visible(42));
    }

    #[test]
    fn agenda_items_split_today_and_tomorrow() {
        let now = d(2026, 7, 6);
        let now_ms = ms(2026, 7, 6, 12, 0);
        let events = vec![
            // Over → not in today
            event("past", ms(2026, 7, 6, 9, 0), ms(2026, 7, 6, 10, 0)),
            // Running now → today
            event("now", ms(2026, 7, 6, 11, 0), ms(2026, 7, 6, 13, 0)),
            // Later today → today
            event("later", ms(2026, 7, 6, 15, 0), ms(2026, 7, 6, 16, 0)),
            // Tomorrow → tomorrow
            event("tomorrow", ms(2026, 7, 7, 9, 0), ms(2026, 7, 7, 10, 0)),
            // Cancelled → dropped
            CalendarInstance {
                status: Some("CANCELLED".to_owned()),
                ..event("cancelled", ms(2026, 7, 6, 18, 0), ms(2026, 7, 6, 19, 0))
            },
        ];
        let items = agenda_items(&events, now, now_ms, &chrono::Utc);
        let today_keys: Vec<&str> = items.today.iter().map(|e| e.key.as_str()).collect();
        assert_eq!(today_keys, ["now", "later"]);
        let tomorrow_keys: Vec<&str> = items.tomorrow.iter().map(|e| e.key.as_str()).collect();
        assert_eq!(tomorrow_keys, ["tomorrow"]);
    }

    #[test]
    fn agenda_all_day_stays_all_day() {
        let now = d(2026, 7, 6);
        let now_ms = ms(2026, 7, 6, 23, 0);
        let mut all_day = event("allday", ms(2026, 7, 6, 0, 0), ms(2026, 7, 7, 0, 0));
        all_day.all_day = true;
        all_day.start_day = Some(d(2026, 7, 6));
        all_day.end_day = Some(d(2026, 7, 7));
        let items = agenda_items(&[all_day], now, now_ms, &chrono::Utc);
        assert_eq!(items.today.len(), 1, "all-day stays even late in the day");
    }
}
