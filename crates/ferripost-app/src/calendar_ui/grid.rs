//! What the day/week grid and the month grid share: the events they draw and
//! what they tell the sheet.

use std::collections::HashMap;

use chrono::NaiveDate;
use gpui::{Bounds, Pixels};

use crate::calendar_ui::palette::CALENDAR_PALETTE;
use crate::calendar_ui::types::CalendarInstance;

/// The content of a grid.
#[derive(Clone, Debug, Default)]
pub struct GridData {
    /// The visible days; six full weeks in the month grid.
    pub days: Vec<NaiveDate>,
    pub events: Vec<CalendarInstance>,
    /// Colors by calendar id.
    pub colors: HashMap<i64, u32>,
    pub selected_key: Option<String>,
    pub can_create: bool,
}

impl GridData {
    pub fn color_of(&self, event: &CalendarInstance) -> u32 {
        let color = self.colors.get(&event.calendar_id);
        color.copied().unwrap_or(CALENDAR_PALETTE[0])
    }

    pub fn is_selected(&self, event: &CalendarInstance) -> bool {
        self.selected_key.as_deref() == Some(event.key.as_str())
    }
}

/// A free place where the user wants a new event.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Slot {
    pub day: NaiveDate,
    pub start_min: i64,
    pub end_min: i64,
    pub all_day: bool,
    /// Where it is in the window, so that the small form opens beside it.
    pub bounds: Bounds<Pixels>,
}

impl Slot {
    pub fn all_day(day: NaiveDate, bounds: Bounds<Pixels>) -> Self {
        Self {
            day,
            start_min: 0,
            end_min: 1440,
            all_day: true,
            bounds,
        }
    }
}

pub enum GridEvent {
    Open(Box<CalendarInstance>),
    Create(Slot),
    ShowDay(NaiveDate),
}
