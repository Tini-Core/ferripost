//! Left column of Ferris view: persisted
//! conversations (`ferris_conversations`) with `+ New`, `j`/`k` + Enter
//! navigation and a two-step delete confirmation.
//!
//! The pane emits events; loading/deleting conversations via IPC lives in
//! the host. The keyboard marker follows the opened conversation.

use crate::type_scale::TypeScale as _;

use ferripost_core::i18n::{self, StringKey};
use gpui::{
    ClickEvent, Context, Div, FocusHandle, ScrollHandle, Stateful, Window, actions, div,
    prelude::*, px, relative, rgb,
};

use crate::composer::ComposerEnv;
use crate::one_line::one_line;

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

impl FerrisConversationsPane {
    fn render_row(&self, row: &FerrisConversationRow, cx: &Context<Self>) -> Stateful<Div> {
        let p = self.env.palette();
        let id = row.id;
        let selected = self.selected_id == Some(id);
        let confirming = self.pending_delete == Some(id);
        let small = |name: &'static str, label: &'static str| {
            div()
                .id(name)
                .debug_selector(move || name.into())
                .flex_none()
                .px(px(2.))
                .cursor_pointer()
                .hover(|el| el.text_color(rgb(p.accent)))
                .child(label)
        };
        div()
            .id(("ferris-conv-row", id as u64))
            .debug_selector(move || format!("ferris-conv-row-{id}"))
            .relative()
            .cursor_pointer()
            .flex()
            .flex_col()
            .px(px(18.))
            .py(px(10.))
            .border_b_1()
            .border_color(rgb(p.border))
            .bg(rgb(if selected { p.selected } else { p.content }))
            .when(selected, |el| {
                let bar = div().absolute().left_0().top_0().bottom_0().w(px(3.));
                el.child(bar.bg(rgb(p.accent)))
            })
            .when(!selected, |el| el.hover(|el| el.bg(rgb(p.hover))))
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.open_row(id, cx)))
            .child(
                div()
                    .flex()
                    .items_baseline()
                    .gap(px(6.))
                    .text_color(rgb(p.text2))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .fs_md()
                            .line_tight()
                            .child(one_line(row.title.clone())),
                    )
                    .child(
                        div()
                            .flex_none()
                            .fs_sm()
                            .child(self.row_time(row.updated_at_ms)),
                    )
                    .when(!confirming, |el| {
                        el.child(
                            small("ferris-conv-delete", "×")
                                .fs_sm()
                                .text_color(rgb(p.text3))
                                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                    cx.stop_propagation();
                                    this.ask_delete(id, cx);
                                })),
                        )
                    }),
            )
            .children(row.answer_gist.as_ref().map(|gist| {
                div()
                    .mt(px(2.))
                    .fs_sm()
                    .line_tight()
                    .italic()
                    .text_color(rgb(p.text2))
                    .child(one_line(format!("↳ {gist}")))
            }))
            .when(confirming, |el| {
                el.child(
                    div()
                        .debug_selector(|| "ferris-conv-delete-confirm".into())
                        .mt(px(4.))
                        .flex()
                        .gap(px(12.))
                        .fs_xs()
                        .text_color(rgb(p.text2))
                        .child(
                            small(
                                "ferris-conv-delete-yes",
                                self.env.t(StringKey::FerrisDeleteConv),
                            )
                            .text_color(rgb(p.danger))
                            .on_click(cx.listener(
                                |this, _: &ClickEvent, _, cx| {
                                    cx.stop_propagation();
                                    this.confirm_delete(cx);
                                },
                            )),
                        )
                        .child(
                            small("ferris-conv-delete-no", self.env.t(StringKey::Cancel)).on_click(
                                cx.listener(|this, _: &ClickEvent, _, cx| {
                                    cx.stop_propagation();
                                    this.cancel_delete(cx);
                                }),
                            ),
                        ),
                )
            })
    }
}

impl gpui::Render for FerrisConversationsPane {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.env.palette();
        let rows: Vec<_> = self
            .rows
            .iter()
            .map(|row| self.render_row(row, cx))
            .collect();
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
                    .flex_none()
                    .items_center()
                    .px(px(18.))
                    .pt(px(9.))
                    .pb(px(7.))
                    .border_b_1()
                    .border_color(rgb(p.border))
                    .fs_xs()
                    .line_tight()
                    .child(
                        div()
                            .fs_sm()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(rgb(p.text2))
                            .child(self.env.t(StringKey::FerrisConvHead)),
                    )
                    .child(
                        div()
                            .id("ferris-conv-new")
                            .debug_selector(|| "ferris-conv-new".into())
                            .ml(px(8.))
                            .px(px(2.))
                            .cursor_pointer()
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .text_color(rgb(p.accent))
                            .hover(|el| el.text_color(rgb(p.text)))
                            .tooltip(crate::chrome::sidebar::tooltip_for(
                                self.env.t(StringKey::FerrisNewChatHint).to_owned(),
                                None,
                                self.env.language,
                            ))
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                this.request_new(cx);
                            }))
                            .child(format!("+ {}", self.env.t(StringKey::FerrisNewChat))),
                    )
                    .child(div().flex_1())
                    .child(
                        div()
                            .flex_none()
                            .fs_sm()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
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
                    .children(rows)
                    .when(self.rows.is_empty(), |el| {
                        el.child(
                            div()
                                .debug_selector(|| "ferris-conv-empty".into())
                                .px(px(24.))
                                .py(px(48.))
                                .flex()
                                .flex_col()
                                .items_center()
                                .child(
                                    div()
                                        .fs_lg()
                                        .line_tight()
                                        .italic()
                                        .text_color(rgb(p.text2))
                                        .child(self.env.t(StringKey::FerrisConvEmpty)),
                                )
                                .child(
                                    div()
                                        .mt(px(8.))
                                        .fs_sm()
                                        .line_height(relative(1.45))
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
