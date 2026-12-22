//! Left column of Ferris view: persisted
//! conversations (`ferris_conversations`) with `+ New`, `j`/`k` + Enter
//! navigation and a two-step delete confirmation.
//!
//! The pane emits events; loading/deleting conversations via IPC lives in
//! the host. The keyboard marker follows the opened conversation.

use crate::type_scale::TypeScale as _;
use std::cell::Cell;

use ferripost_core::i18n::{self, StringKey};
use gpui::{
    ClickEvent, Context, ElementId, FocusHandle, ScrollHandle, Window, actions, div, prelude::*,
    rgb,
};

use crate::composer::ComposerEnv;

actions!(
    ferripost,
    [
        FerrisConvMoveUp,
        FerrisConvMoveDown,
        FerrisConvOpen,
        FerrisConvNew
    ]
);

/// The key context of the conversations pane: its j/k/Enter/n bindings only
/// dispatch while the pane (or a child) holds focus — never globally.
pub const FERRIS_CONV_CONTEXT: &str = "FerrisConversations";

/// One row of the conversation list (port of the `ferris_conversations` row).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FerrisConversationRow {
    pub id: i64,
    pub title: String,
    pub answer_gist: Option<String>,
    pub updated_at_ms: i64,
}

/// Events the pane emits to its host.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum FerrisConversationsEvent {
    /// ↵ on the marked row or a row click: load the conversation.
    OpenRequested { id: i64 },
    /// `+ New`: back to the empty question state.
    NewRequested,
    /// The delete confirmation was accepted.
    DeleteRequested { id: i64 },
}

impl gpui::EventEmitter<FerrisConversationsEvent> for FerrisConversationsPane {}

pub struct FerrisConversationsPane {
    pub(crate) env: ComposerEnv,
    focus: FocusHandle,
    rows: Vec<FerrisConversationRow>,
    /// Keyboard marker (j/k); follows the opened conversation.
    selected_id: Option<i64>,
    /// The conversation currently loaded in the sheet.
    open_id: Option<i64>,
    /// Row awaiting delete confirmation (two-step, never instant).
    pending_delete: Option<i64>,
    now_ms: i64,
    /// Vertical scroll of the conversation list.
    scroll: ScrollHandle,
}

impl FerrisConversationsPane {
    pub fn new(env: ComposerEnv, cx: &mut Context<Self>) -> Self {
        cx.bind_keys([
            gpui::KeyBinding::new("k", FerrisConvMoveUp, Some(FERRIS_CONV_CONTEXT)),
            gpui::KeyBinding::new("j", FerrisConvMoveDown, Some(FERRIS_CONV_CONTEXT)),
            gpui::KeyBinding::new("enter", FerrisConvOpen, Some(FERRIS_CONV_CONTEXT)),
            gpui::KeyBinding::new("n", FerrisConvNew, Some(FERRIS_CONV_CONTEXT)),
        ]);
        Self {
            env,
            focus: cx.focus_handle(),
            rows: Vec::new(),
            selected_id: None,
            open_id: None,
            pending_delete: None,
            now_ms: 0,
            scroll: ScrollHandle::new(),
        }
    }

    pub fn focus_handle(&self) -> FocusHandle {
        self.focus.clone()
    }
    pub fn rows(&self) -> &[FerrisConversationRow] {
        &self.rows
    }
    pub fn selected_id(&self) -> Option<i64> {
        self.selected_id
    }
    pub fn pending_delete(&self) -> Option<i64> {
        self.pending_delete
    }

    pub fn set_now_ms(&mut self, now_ms: i64, cx: &mut Context<Self>) {
        self.now_ms = now_ms;
        cx.notify();
    }

    /// Replaces the conversation list (host pushes query results).
    pub fn set_rows(&mut self, rows: Vec<FerrisConversationRow>, cx: &mut Context<Self>) {
        self.rows = rows;
        // The marker follows the opened conversation; clamp into the list.
        if let Some(open) = self.open_id {
            self.selected_id = Some(open);
        }
        if let Some(sel) = self.selected_id
            && !self.rows.iter().any(|r| r.id == sel)
        {
            self.selected_id = self.rows.first().map(|r| r.id);
        }
        if let Some(pending) = self.pending_delete
            && !self.rows.iter().any(|r| r.id == pending)
        {
            self.pending_delete = None;
        }
        cx.notify();
    }

    /// The host loaded a conversation into the sheet: the marker follows it.
    pub fn set_open_id(&mut self, id: Option<i64>, cx: &mut Context<Self>) {
        self.open_id = id;
        if id.is_some() {
            self.selected_id = id;
        }
        cx.notify();
    }

    fn selected_index(&self) -> Option<usize> {
        self.selected_id
            .and_then(|id| self.rows.iter().position(|r| r.id == id))
    }

    /// j/k moves the marker, clamped to the list ends.
    pub fn move_selection(&mut self, delta: i32, cx: &mut Context<Self>) {
        if self.rows.is_empty() {
            return;
        }
        let index = self.selected_index().unwrap_or(0);
        let next = (index as i32 + delta).clamp(0, self.rows.len() as i32 - 1);
        self.selected_id = self.rows[next.max(0) as usize].id.into();
        self.pending_delete = None;
        cx.notify();
    }

    /// ↵ opens the marked entry (or the first one).
    pub fn open_marked(&mut self, cx: &mut Context<Self>) {
        let id = self.selected_id.or_else(|| self.rows.first().map(|r| r.id));
        if let Some(id) = id {
            self.selected_id = Some(id);
            cx.emit(FerrisConversationsEvent::OpenRequested { id });
            cx.notify();
        }
    }

    /// A row click loads directly.
    pub fn open_row(&mut self, id: i64, cx: &mut Context<Self>) {
        self.selected_id = Some(id);
        self.pending_delete = None;
        cx.emit(FerrisConversationsEvent::OpenRequested { id });
        cx.notify();
    }

    pub fn request_new(&mut self, cx: &mut Context<Self>) {
        cx.emit(FerrisConversationsEvent::NewRequested);
    }

    /// First × click arms the confirmation; it never deletes instantly.
    pub fn ask_delete(&mut self, id: i64, cx: &mut Context<Self>) {
        self.pending_delete = Some(id);
        cx.notify();
    }

    pub fn cancel_delete(&mut self, cx: &mut Context<Self>) {
        self.pending_delete = None;
        cx.notify();
    }

    /// The confirmation was accepted: emit and disarm.
    pub fn confirm_delete(&mut self, cx: &mut Context<Self>) {
        if let Some(id) = self.pending_delete.take() {
            cx.emit(FerrisConversationsEvent::DeleteRequested { id });
            cx.notify();
        }
    }

    fn row_time(&self, ts_ms: i64) -> String {
        use chrono::TimeZone;
        let now = chrono::Local
            .timestamp_millis_opt(self.now_ms)
            .single()
            .unwrap_or_else(chrono::Local::now);
        i18n::format_row_time(self.env.language, Some(ts_ms), now)
    }
}

impl gpui::Render for FerrisConversationsPane {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.env.palette();
        let ids = Cell::new(0u64);
        let rows = self.rows.clone();
        let selected_id = self.selected_id;
        let pending_delete = self.pending_delete;
        div()
            .debug_selector(|| "ferris-conv-pane".into())
            .track_focus(&self.focus)
            .key_context(FERRIS_CONV_CONTEXT)
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(p.pane))
            .text_color(rgb(p.text))
            .on_action(cx.listener(|this, _: &FerrisConvMoveUp, _, cx| {
                this.move_selection(-1, cx);
            }))
            .on_action(cx.listener(|this, _: &FerrisConvMoveDown, _, cx| {
                this.move_selection(1, cx);
            }))
            .on_action(cx.listener(|this, _: &FerrisConvOpen, _, cx| this.open_marked(cx)))
            .on_action(cx.listener(|this, _: &FerrisConvNew, _, cx| this.request_new(cx)))
            .child(
                div()
                    .debug_selector(|| "ferris-conv-head".into())
                    .flex()
                    .items_center()
                    .gap_2()
                    .pl_3()
                    .pr_8()
                    .py_2()
                    .border_b_1()
                    .border_color(rgb(p.border))
                    .child(
                        div()
                            .flex_1()
                            .fs_xs()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(rgb(p.text3))
                            .child(self.env.t(StringKey::FerrisConvHead)),
                    )
                    .child({
                        let new_id = ids.get();
                        ids.set(new_id + 1);
                        div()
                            .debug_selector(|| "ferris-conv-new".into())
                            .id(ElementId::Integer(new_id))
                            .cursor_pointer()
                            .px_2()
                            .py_1()
                            .rounded_md()
                            .fs_xs()
                            .text_color(rgb(p.accent))
                            .hover(|el| el.bg(rgb(p.accent_subtle)))
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                this.request_new(cx);
                            }))
                            .child(format!("+ {}", self.env.t(StringKey::FerrisNewChat)))
                    })
                    .child(
                        div()
                            .fs_xs()
                            .text_color(rgb(p.text3))
                            .child(self.env.t(StringKey::FerrisConvSub)),
                    ),
            )
            .child(
                div()
                    .debug_selector(|| "ferris-conv-list".into())
                    .id("ferris-conv-list-scroll")
                    .flex_1()
                    .flex()
                    .flex_col()
                    .overflow_y_scroll()
                    .track_scroll(&self.scroll)
                    .children(rows.iter().map(|row| {
                        let row_id = ids.get();
                        ids.set(row_id + 1);
                        let delete_id = ids.get();
                        ids.set(delete_id + 1);
                        let confirm_id = ids.get();
                        ids.set(confirm_id + 1);
                        let cancel_id = ids.get();
                        ids.set(cancel_id + 1);
                        let id = row.id;
                        let selected = selected_id == Some(id);
                        let confirming = pending_delete == Some(id);
                        let gist = row.answer_gist.clone();
                        let title = row.title.clone();
                        let time = self.row_time(row.updated_at_ms);
                        div()
                            .debug_selector(move || format!("ferris-conv-row-{id}"))
                            .id(ElementId::Integer(row_id))
                            .cursor_pointer()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .px_3()
                            .py_2()
                            .when(selected, |el| el.bg(rgb(p.selected)))
                            .hover(|el| el.bg(rgb(p.hover)))
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                this.open_row(id, cx);
                            }))
                            .child(
                                div()
                                    .flex()
                                    .items_baseline()
                                    .gap_2()
                                    .child(
                                        div()
                                            .flex_1()
                                            .fs_md()
                                            .text_color(rgb(p.text2))
                                            .child(title),
                                    )
                                    .child(div().fs_xs().text_color(rgb(p.text3)).child(time))
                                    .when(!confirming, |el| {
                                        el.child(
                                            div()
                                                .debug_selector(|| "ferris-conv-delete".into())
                                                .id(ElementId::Integer(delete_id))
                                                .cursor_pointer()
                                                .px_1()
                                                .text_color(rgb(p.text3))
                                                .hover(|el| el.text_color(rgb(p.danger)))
                                                .on_click(cx.listener(
                                                    move |this, _: &ClickEvent, _, cx| {
                                                        this.ask_delete(id, cx);
                                                    },
                                                ))
                                                .child("×"),
                                        )
                                    }),
                            )
                            .when_some(gist, |el, gist| {
                                el.child(
                                    div()
                                        .fs_xs()
                                        .italic()
                                        .text_color(rgb(p.text3))
                                        .child(format!("↳ {gist}")),
                                )
                            })
                            .when(confirming, |el| {
                                el.child(
                                    div()
                                        .debug_selector(|| "ferris-conv-delete-confirm".into())
                                        .flex()
                                        .items_center()
                                        .gap_2()
                                        .fs_xs()
                                        .child(
                                            div()
                                                .flex_1()
                                                .text_color(rgb(p.danger))
                                                .child(self.env.t(StringKey::FerrisDeleteConv)),
                                        )
                                        .child(
                                            div()
                                                .id(ElementId::Integer(confirm_id))
                                                .cursor_pointer()
                                                .text_color(rgb(p.danger))
                                                .hover(|el| el.underline())
                                                .on_click(cx.listener(
                                                    |this, _: &ClickEvent, _, cx| {
                                                        this.confirm_delete(cx);
                                                    },
                                                ))
                                                .child("✓"),
                                        )
                                        .child(
                                            div()
                                                .id(ElementId::Integer(cancel_id))
                                                .cursor_pointer()
                                                .text_color(rgb(p.text3))
                                                .hover(|el| el.underline())
                                                .on_click(cx.listener(
                                                    |this, _: &ClickEvent, _, cx| {
                                                        this.cancel_delete(cx);
                                                    },
                                                ))
                                                .child("✗"),
                                        ),
                                )
                            })
                    }))
                    .when(rows.is_empty(), |el| {
                        el.child(
                            div()
                                .debug_selector(|| "ferris-conv-empty".into())
                                .p_5()
                                .flex()
                                .flex_col()
                                .items_center()
                                .gap_2()
                                .child(
                                    div()
                                        .fs_lg()
                                        .italic()
                                        .text_color(rgb(p.text2))
                                        .child(self.env.t(StringKey::FerrisConvEmpty)),
                                )
                                .child(
                                    div()
                                        .fs_xs()
                                        .text_color(rgb(p.text3))
                                        .child(self.env.t(StringKey::FerrisConvEmptySub)),
                                ),
                        )
                    }),
            )
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use super::*;
    use crate::theme::{Mode, Theme};
    use ferripost_core::Language;
    use gpui::{TestAppContext, VisualTestContext};

    fn rows() -> Vec<FerrisConversationRow> {
        vec![
            FerrisConversationRow {
                id: 1,
                title: "Invoices".to_owned(),
                answer_gist: Some("Three invoices".to_owned()),
                updated_at_ms: 1_000,
            },
            FerrisConversationRow {
                id: 2,
                title: "Security alert".to_owned(),
                answer_gist: None,
                updated_at_ms: 2_000,
            },
        ]
    }

    fn collect(
        view: &gpui::Entity<FerrisConversationsPane>,
        cx: &mut VisualTestContext,
    ) -> (
        Rc<RefCell<Vec<FerrisConversationsEvent>>>,
        gpui::Subscription,
    ) {
        let events = Rc::new(RefCell::new(Vec::new()));
        let captured = events.clone();
        let subscription = view.update(cx, |_, cx| {
            cx.subscribe_self(move |_, event: &FerrisConversationsEvent, _| {
                captured.borrow_mut().push(event.clone());
            })
        });
        (events, subscription)
    }

    #[gpui::test]
    fn pane_navigates_opens_and_confirms_delete_in_both_themes(cx: &mut TestAppContext) {
        for theme in [Theme::Ferripost, Theme::Paper] {
            let env = ComposerEnv::new(theme, Mode::Light, Language::En);
            let (view, cx) = cx.add_window_view(|window, cx| {
                let pane = FerrisConversationsPane::new(env, cx);
                window.focus(&pane.focus_handle());
                pane
            });
            let (events, _subscription) = collect(&view, cx);
            cx.run_until_parked();

            // Empty state first.
            assert!(cx.debug_bounds("ferris-conv-empty").is_some());
            view.update(cx, |p, cx| p.set_rows(rows(), cx));
            cx.run_until_parked();
            assert!(cx.debug_bounds("ferris-conv-row-1").is_some());
            assert!(cx.debug_bounds("ferris-conv-row-2").is_some());

            // j/k moves the marker, clamped at both ends. From no marker the
            // first j marks the second row — the TS original's
            // `(index === -1 ? 0 : index) + dir` quirk, ported faithfully.
            view.update(cx, |p, cx| {
                p.move_selection(1, cx);
                assert_eq!(p.selected_id(), Some(2));
                p.move_selection(1, cx);
                assert_eq!(p.selected_id(), Some(2));
                p.move_selection(-1, cx);
                assert_eq!(p.selected_id(), Some(1));
                p.move_selection(-1, cx);
                assert_eq!(p.selected_id(), Some(1));
            });

            // ↵ opens the marked conversation.
            view.update(cx, |p, cx| p.open_marked(cx));
            cx.run_until_parked();
            assert_eq!(
                events.borrow().as_slice(),
                [FerrisConversationsEvent::OpenRequested { id: 1 }]
            );

            // A row click opens directly.
            view.update(cx, |p, cx| p.open_row(2, cx));
            cx.run_until_parked();
            assert_eq!(
                events.borrow().last(),
                Some(&FerrisConversationsEvent::OpenRequested { id: 2 })
            );

            // + New asks for a fresh question.
            view.update(cx, |p, cx| p.request_new(cx));
            cx.run_until_parked();
            assert_eq!(
                events.borrow().last(),
                Some(&FerrisConversationsEvent::NewRequested)
            );

            // Delete is two-step: arming alone never deletes.
            view.update(cx, |p, cx| p.ask_delete(2, cx));
            cx.run_until_parked();
            assert!(cx.debug_bounds("ferris-conv-delete-confirm").is_some());
            assert_eq!(events.borrow().len(), 3);
            view.update(cx, |p, cx| p.cancel_delete(cx));
            assert_eq!(view.read_with(cx, |p, _| p.pending_delete()), None);
            view.update(cx, |p, cx| {
                p.ask_delete(2, cx);
                p.confirm_delete(cx);
            });
            cx.run_until_parked();
            assert_eq!(
                events.borrow().last(),
                Some(&FerrisConversationsEvent::DeleteRequested { id: 2 })
            );

            // The marker follows the opened conversation when rows refresh.
            view.update(cx, |p, cx| {
                p.set_open_id(Some(1), cx);
                p.set_rows(rows(), cx);
            });
            assert_eq!(view.read_with(cx, |p, _| p.selected_id()), Some(1));
        }
    }
}
