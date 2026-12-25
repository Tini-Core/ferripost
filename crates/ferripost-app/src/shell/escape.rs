//! What Esc closes.

use gpui::Context;

use super::{Shell, ShellView};
use crate::composer::Composer as _;
use crate::keyboard::{
    CalendarState, ComposerState, EscapeState, EscapeTarget, View as KeyView, resolve_escape,
};

impl Shell {
    /// The full Esc cascade: palette, help or override menu →
    /// modal dialogs (confirm → add-account → report) → update notices →
    /// onboarding → ferris query → calendar sub-states → compose → settings →
    /// waiting. An open dialog always takes precedence over the view behind.
    pub(super) fn escape(&mut self, cx: &mut Context<Self>) {
        if !self.overlay_active(cx) && self.stop_ferris_or_dictation(cx) {
            return;
        }
        let ferris_query = !self.ferris_view.read(cx).query().is_empty();
        let composer = if let Some(card) = self.email_sheet.read(cx).reply_card() {
            let editor = card.read(cx).editor();
            let text_empty = editor.read(cx).document().to_plain_text().trim().is_empty();
            ComposerState {
                mode_active: true,
                thread_open: self.drafts.reply.is_some(),
                text_empty,
            }
        } else {
            ComposerState::default()
        };
        let target = {
            let state = self.state.read(cx);
            let calendar = &self.calendar.view;
            let view = match state.view {
                ShellView::Inbox => Some(KeyView::Inbox),
                ShellView::Waiting => Some(KeyView::Waiting),
                ShellView::Tasks => Some(KeyView::Tasks),
                ShellView::Calendar => Some(KeyView::Calendar),
                ShellView::Ferris => Some(KeyView::Chat),
                ShellView::Compose => Some(KeyView::Compose),
                ShellView::Settings => Some(KeyView::Settings),
            };
            let escape = EscapeState {
                overlay: state.overlay,
                onboarding_open: self.shows_onboarding(),
                update_notices_open: self.update_banner.read(cx).notices().current().is_some(),
                report_problem_open: self.report_problem.read(cx).is_open(),
                add_account_open: self.add_account.read(cx).is_open(),
                confirm_dialog_open: calendar.delete_target.is_some(),
                view,
                ferris_query,
                calendar: CalendarState {
                    delete_target: calendar.delete_target.is_some(),
                    quick: calendar.quick_create.is_some(),
                    editor: calendar.editor_state.is_some(),
                    sel_key: calendar.selected_key.is_some(),
                },
                composer,
                group_picked: !self.inbox_list.read(cx).group.is_empty(),
                typing: false,
            };
            resolve_escape(&escape)
        };
        match target {
            EscapeTarget::CloseOverlay => {
                self.focused_once = false;
                self.show_overlay(None, cx);
            }
            EscapeTarget::CloseConfirmDialog => {
                // The calendar delete confirmation is the confirm dialog.
                self.calendar.view.delete_target = None;
                self.sync_calendar_state(cx);
            }
            EscapeTarget::CloseAddAccount => {
                self.add_account.update(cx, |dialog, cx| dialog.close(cx));
            }
            EscapeTarget::CloseReportProblem => {
                self.report_problem
                    .update(cx, |dialog, cx| dialog.close(cx));
            }
            EscapeTarget::CloseUpdateNotices => {
                self.update_banner
                    .update(cx, |banner, cx| banner.dismiss(cx));
            }
            EscapeTarget::OnboardingEscape => {
                // The onboarding wizard handles Esc itself; nothing to close
                // at the shell level.
            }
            EscapeTarget::FerrisQueryClear => {
                self.ferris_view
                    .update(cx, |view, cx| view.set_query("", cx));
            }
            EscapeTarget::CalendarDeleteTarget => {
                self.calendar.view.delete_target = None;
                self.sync_calendar_state(cx);
            }
            EscapeTarget::CalendarQuickCreate => {
                self.calendar.view.quick_create = None;
                self.sync_calendar_state(cx);
            }
            EscapeTarget::CalendarEditor => {
                if self
                    .calendar_sheet
                    .update(cx, |sheet, cx| sheet.dismiss_editor_dialog(cx))
                {
                    return;
                }
                self.calendar.view.close_editor();
                self.sync_calendar_state(cx);
            }
            EscapeTarget::CalendarSelection => {
                self.calendar.view.selected_key = None;
                self.sync_calendar_state(cx);
            }
            EscapeTarget::ComposeEscape => {
                let draft = self.compose_sheet.read(cx).snapshot(cx);
                self.set_view(ShellView::Inbox, cx);
                if !draft.is_empty() {
                    self.toast_key(ferripost_core::i18n::StringKey::ComposeDraftFiled, cx);
                }
            }
            EscapeTarget::SettingsBack | EscapeTarget::WaitingEscape => {
                self.set_view(ShellView::Inbox, cx);
            }
            EscapeTarget::InboxComposerClose => {
                self.close_inline_reply(true, cx);
            }
            EscapeTarget::GroupClear => {
                self.inbox_list.update(cx, |list, cx| list.clear_group(cx));
            }
            // The open composer handles Esc itself; nothing left to close.
            EscapeTarget::ComposerEscape | EscapeTarget::None => {}
        }
        cx.notify();
    }
}
