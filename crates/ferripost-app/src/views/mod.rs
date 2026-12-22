//! Native GPUI views: Ferris chat, the 4-step onboarding
//! wizard, the add-account dialog, the app lock gate, the report-problem
//! dialog and the update notices.
//!
//! All views share [`ComposerEnv`] — the native app's view environment
//! (theme palette + UI language) — and emit typed events their host wires
//! to IPC/services at the composition root. Pure state machines live in
//! `ferris_state` and `onboarding` so the transitions are unit-testable
//! without GPUI; the `*_tests` siblings hold the headless rendering tests
//! so every view file stays well under the crate's 800-line limit.

pub mod add_account_dialog;
pub mod app_lock_gate;
pub mod ferris_conversations;
pub mod ferris_markdown;
pub mod ferris_state;
pub mod ferris_view;
pub mod onboarding;
pub mod onboarding_wizard;
pub mod report_problem;
pub mod update_notices;

#[cfg(test)]
mod app_lock_gate_tests;
#[cfg(test)]
mod ferris_state_tests;
#[cfg(test)]
mod ferris_view_tests;
#[cfg(test)]
mod onboarding_wizard_tests;

pub use add_account_dialog::{
    AccountKind, AddAccountDialog, AddAccountError, AddAccountEvent, SyncRange, validate_imap_form,
};
pub use app_lock_gate::{AppLockEvent, AppLockGate, LockScreenState, UnlockFailure};
pub use ferris_conversations::{
    FerrisConversationRow, FerrisConversationsEvent, FerrisConversationsPane,
};
pub use ferris_markdown::{
    FerrisBlock, FerrisInline, cited_source_indices, parse_ferris_markdown, parse_inlines,
    render_markdown,
};
pub use ferris_state::{
    DraftBlock, FerrisAskState, FerrisHistoryTurn, FerrisMessage, FerrisPhase, FerrisReadiness,
    FerrisRole, FerrisSource, FerrisStore, Mailbox, SemanticHit, enrich_sources, ferris_ask_state,
    ferris_phase, history_for_ask,
};
pub use ferris_view::{FerrisIndexStatus, FerrisView, FerrisViewEvent};
pub use onboarding::{
    AiChoice, AiStepCta, AiStepState, CloudKind, EnterAction, EnterContext, ObStep,
    OnboardingBootDecision, TrainRowFlags, TrainRowState, ai_step_cta, ai_step_ready,
    ai_training_runs, enter_action, finish_cta_enabled, local_only_default,
    onboarding_boot_decision, row_state,
};
pub use onboarding_wizard::{
    AccountProvider, EndpointKind, FormKind, ImapConnectForm, OAuthProvider, OnboardingAccount,
    OnboardingEvent, OnboardingWizard, OrgAiProfile, SyncProgress, TrainRow, org_mode_from_config,
};
pub use report_problem::{ReportProblemDialog, ReportProblemEvent, report_target};
pub use update_notices::{
    UpdateNotice, UpdateNoticeBanner, UpdateNoticeEvent, UpdateNotices, updates_suppressed,
};

pub use crate::composer::ComposerEnv;
use crate::type_scale::TypeScale as _;

use gpui::{div, prelude::*, rgb};

/// A field for a password or a key. The value stays in the zeroizing buffer
/// of its owner and only bullets reach the layout, so it has no selection.
struct SecretInput<'a> {
    focus: &'a gpui::FocusHandle,
    chars: usize,
    placeholder: gpui::SharedString,
    palette: &'static crate::theme::Palette,
}

impl SecretInput<'_> {
    fn render<V: 'static>(
        self,
        cx: &gpui::Context<V>,
        value: impl Fn(&mut V) -> &mut String + 'static,
    ) -> gpui::Stateful<gpui::Div> {
        let p = self.palette;
        let handle = self.focus.clone();
        div()
            .id(self.focus)
            .track_focus(self.focus)
            .w_full()
            .px(gpui::px(10.))
            .py(gpui::px(7.))
            .border_1()
            .border_color(rgb(p.border))
            .bg(rgb(p.content))
            .fs_xs()
            .line_tight()
            .text_color(rgb(if self.chars == 0 { p.text2 } else { p.text }))
            .cursor_text()
            .whitespace_nowrap()
            .overflow_hidden()
            .focus(move |el| el.border_color(rgb(p.accent)))
            .on_click(move |_, window, _| window.focus(&handle))
            .on_key_down(cx.listener(move |view, event: &gpui::KeyDownEvent, _, cx| {
                if event.keystroke.key == "backspace"
                    || crate::keyboard::typed_text(event).is_some()
                    || (event.keystroke.modifiers.platform && event.keystroke.key == "v")
                {
                    crate::keyboard::edit_form_field(value(view), event, cx);
                    cx.stop_propagation();
                    cx.notify();
                }
            }))
            // An empty line keeps its height.
            .child(match self.chars {
                0 if self.placeholder.is_empty() => " ".into(),
                0 => self.placeholder,
                n => "•".repeat(n).into(),
            })
    }
}
