//! The two columns beside the center: which of them are open, how wide they
//! are and how the user changes that. [`Panes`] decides, the shell's methods
//! below only repaint and store the outcome.

use std::collections::HashMap;

use ferripost_db::repos::get_setting;
use gpui::{Context, KeyDownEvent};
use serde_json::Value;

use super::{Shell, ShellView};
use crate::app::services::LiveAppServices;
use crate::chrome::{
    DragEnd, PaneDrag, PaneId, PaneInput, PaneSide, clamp_pane_width, key_step_width,
};

pub(crate) struct Panes {
    list_open: bool,
    list_width: f32,
    /// Only the views where the user chose; the others keep their default.
    rail_by_view: HashMap<ShellView, bool>,
    rail_width: f32,
    /// Columns the user opened from their strip. They never fold for lack of
    /// space. Not stored.
    pinned: Vec<PaneId>,
    drag: Option<(PaneId, PaneDrag)>,
}

impl Default for Panes {
    fn default() -> Self {
        Self {
            list_open: true,
            list_width: PaneId::List.limits().default,
            rail_by_view: HashMap::new(),
            rail_width: PaneId::Rail.limits().default,
            pinned: Vec::new(),
            drag: None,
        }
    }
}

impl Panes {
    /// The stored columns. What can't be read keeps its default.
    pub(super) fn load(services: &LiveAppServices) -> Self {
        let stored = services.db().read(|conn| {
            Ok((
                get_setting(conn, "ui.showList")?,
                get_setting(conn, "ui.railByView")?,
                get_setting(conn, "ui.paneWidths")?,
            ))
        });
        let (show_list, rail_by_view, widths) = stored.unwrap_or_default();
        Self::from_stored(
            show_list.as_deref(),
            rail_by_view.as_deref(),
            widths.as_deref(),
        )
    }

    fn from_stored(
        show_list: Option<&str>,
        rail_by_view: Option<&str>,
        widths: Option<&str>,
    ) -> Self {
        let mut panes = Self {
            list_open: show_list != Some("0"),
            ..Self::default()
        };
        for (key, open) in object(rail_by_view) {
            if let Some(view) = ShellView::from_settings_key(&key)
                && let Some(open) = open.as_bool()
            {
                panes.rail_by_view.insert(view, open);
            }
        }
        for (key, width) in object(widths) {
            let id = match key.as_str() {
                "list" => PaneId::List,
                "rail" => PaneId::Rail,
                _ => continue,
            };
            if let Some(width) = width.as_f64() {
                panes.set_width(id, width as f32);
            }
        }
        panes
    }

    /// The setting that remembers whether the column is open.
    fn stored_open(&self, id: PaneId) -> (&'static str, String) {
        match id {
            PaneId::List => (
                "ui.showList",
                if self.list_open { "1" } else { "0" }.to_owned(),
            ),
            PaneId::Rail => {
                let views = self
                    .rail_by_view
                    .iter()
                    .map(|(view, open)| (view.settings_key().to_owned(), Value::Bool(*open)))
                    .collect();
                ("ui.railByView", Value::Object(views).to_string())
            }
        }
    }

    fn stored_widths(&self) -> String {
        serde_json::json!({
            "list": self.list_width.round() as i64,
            "rail": self.rail_width.round() as i64,
        })
        .to_string()
    }

    pub(crate) fn is_open(&self, id: PaneId, view: ShellView) -> bool {
        match id {
            PaneId::List => self.list_open,
            PaneId::Rail => self
                .rail_by_view
                .get(&view)
                .copied()
                .unwrap_or_else(|| view.rail_open_by_default()),
        }
    }

    fn set_open(&mut self, id: PaneId, view: ShellView, open: bool) {
        match id {
            PaneId::List => self.list_open = open,
            PaneId::Rail => {
                self.rail_by_view.insert(view, open);
            }
        }
    }

    fn width(&self, id: PaneId) -> f32 {
        match id {
            PaneId::List => self.list_width,
            PaneId::Rail => self.rail_width,
        }
    }

    fn set_width(&mut self, id: PaneId, width: f32) {
        let width = clamp_pane_width(id, width);
        match id {
            PaneId::List => self.list_width = width,
            PaneId::Rail => self.rail_width = width,
        }
    }

    /// Both columns for the layout.
    pub(crate) fn inputs(&self, view: ShellView) -> [PaneInput; 2] {
        [PaneId::List, PaneId::Rail].map(|id| PaneInput {
            id,
            open: self.is_open(id, view),
            width: self.width(id),
        })
    }

    pub(crate) fn pinned(&self) -> &[PaneId] {
        &self.pinned
    }

    fn expand(&mut self, id: PaneId, view: ShellView) {
        self.set_open(id, view, true);
        if !self.pinned.contains(&id) {
            self.pinned.push(id);
        }
    }

    fn collapse(&mut self, id: PaneId, view: ShellView) {
        self.pinned.retain(|pinned| *pinned != id);
        self.set_open(id, view, false);
    }

    fn drag_to(&mut self, x: f32) {
        if let Some((id, drag)) = &mut self.drag {
            let (id, width) = (*id, drag.update(x));
            self.set_width(id, width);
        }
    }

    /// Ends the drag. Far below the minimum it folds the column, which then
    /// keeps the width from before.
    fn release(&mut self, view: ShellView) -> Option<(PaneId, DragEnd)> {
        let (id, drag) = self.drag.take()?;
        let end = drag.end();
        match end {
            DragEnd::Commit(width) => self.set_width(id, width),
            DragEnd::Collapse { restore_width } => {
                self.collapse(id, view);
                self.set_width(id, restore_width);
            }
        }
        Some((id, end))
    }
}

/// The entries of a stored JSON object, none when it is broken.
fn object(raw: Option<&str>) -> serde_json::Map<String, Value> {
    raw.and_then(|raw| serde_json::from_str(raw).ok())
        .unwrap_or_default()
}

impl Shell {
    pub(crate) fn begin_drag(
        &mut self,
        id: PaneId,
        side: PaneSide,
        x: f32,
        cx: &mut Context<Self>,
    ) {
        self.change(cx, |state| {
            let width = state.panes.width(id);
            state.panes.drag = Some((id, PaneDrag::begin(id, side, x, width)));
        });
    }

    /// Follows the pointer while a handle is held.
    pub(super) fn move_drag(&mut self, x: f32, cx: &mut Context<Self>) {
        if self.state.read(cx).panes.drag.is_some() {
            self.change(cx, |state| state.panes.drag_to(x));
        }
    }

    pub(super) fn end_drag(&mut self, cx: &mut Context<Self>) {
        if self.state.read(cx).panes.drag.is_none() {
            return;
        }
        let mut ended = None;
        self.change(cx, |state| ended = state.panes.release(state.view));
        if let Some((id, DragEnd::Collapse { .. })) = ended {
            self.store_pane_open(id, cx);
        }
        self.store_pane_widths(cx);
    }

    /// Opens a folded column from its strip and pins it.
    pub(crate) fn expand_pane(&mut self, id: PaneId, cx: &mut Context<Self>) {
        self.change(cx, |state| state.panes.expand(id, state.view));
        self.store_pane_open(id, cx);
    }

    /// Folds a column. For Ferris only the current view remembers it.
    pub(crate) fn collapse_pane(&mut self, id: PaneId, cx: &mut Context<Self>) {
        self.change(cx, |state| state.panes.collapse(id, state.view));
        self.store_pane_open(id, cx);
    }

    /// The arrow keys on the focused handle change the width, Enter folds.
    pub(crate) fn pane_handle_key(
        &mut self,
        id: PaneId,
        side: PaneSide,
        event: &KeyDownEvent,
        cx: &mut Context<Self>,
    ) {
        match event.keystroke.key.as_str() {
            key @ ("left" | "right") => {
                self.change(cx, |state| {
                    let width = key_step_width(side, key == "right", state.panes.width(id));
                    state.panes.set_width(id, width);
                });
                self.store_pane_widths(cx);
            }
            "enter" => self.collapse_pane(id, cx),
            _ => {}
        }
    }

    pub(crate) fn reset_pane_widths(&mut self, cx: &mut Context<Self>) {
        self.change(cx, |state| {
            for id in [PaneId::List, PaneId::Rail] {
                state.panes.set_width(id, id.limits().default);
            }
        });
        self.store_pane_widths(cx);
    }

    fn store_pane_open(&mut self, id: PaneId, cx: &mut Context<Self>) {
        let (key, value) = self.state.read(cx).panes.stored_open(id);
        self.persist_setting(key, &value, cx);
    }

    fn store_pane_widths(&mut self, cx: &mut Context<Self>) {
        let value = self.state.read(cx).panes.stored_widths();
        self.persist_setting("ui.paneWidths", &value, cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stored_columns_come_back() {
        let mut panes = Panes::default();
        panes.collapse(PaneId::List, ShellView::Inbox);
        panes.expand(PaneId::Rail, ShellView::Calendar);
        panes.set_width(PaneId::Rail, 333.);
        let (_, list) = panes.stored_open(PaneId::List);
        let (_, rail) = panes.stored_open(PaneId::Rail);
        let again = Panes::from_stored(Some(&list), Some(&rail), Some(&panes.stored_widths()));
        assert!(!again.is_open(PaneId::List, ShellView::Inbox));
        assert!(again.is_open(PaneId::Rail, ShellView::Calendar));
        assert!(!again.is_open(PaneId::Rail, ShellView::Tasks));
        assert_eq!(again.width(PaneId::Rail), 333.);
        assert!(again.pinned().is_empty(), "a pin ends with the session");
    }

    #[test]
    fn broken_values_keep_the_defaults() {
        let panes = Panes::from_stored(None, Some("[1]"), Some(r#"{"list":"wide","rail":9999}"#));
        assert!(panes.is_open(PaneId::List, ShellView::Inbox));
        assert!(panes.is_open(PaneId::Rail, ShellView::Inbox));
        assert_eq!(panes.width(PaneId::List), PaneId::List.limits().default);
        assert_eq!(panes.width(PaneId::Rail), PaneId::Rail.limits().max);
    }

    #[test]
    fn a_drag_far_below_the_minimum_folds_and_keeps_the_width() {
        let mut panes = Panes::default();
        panes.expand(PaneId::List, ShellView::Inbox);
        let width = panes.width(PaneId::List);
        panes.drag = Some((
            PaneId::List,
            PaneDrag::begin(PaneId::List, PaneSide::Left, width, width),
        ));
        panes.drag_to(10.);
        assert_eq!(panes.width(PaneId::List), PaneId::List.limits().min);
        let ended = panes.release(ShellView::Inbox);
        assert!(matches!(
            ended,
            Some((PaneId::List, DragEnd::Collapse { .. }))
        ));
        assert!(!panes.is_open(PaneId::List, ShellView::Inbox));
        assert!(panes.pinned().is_empty());
        assert_eq!(panes.width(PaneId::List), width);
    }
}
