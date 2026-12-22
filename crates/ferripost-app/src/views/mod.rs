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
    AccountKind, AddAccountDialog, AddAccountError, AddAccountEvent, ImapAccountForm, SyncRange,
    validate_imap_form,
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
use crate::text_edit::TextField;
use crate::type_scale::TypeScale as _;

use std::cell::Cell;

use gpui::{ElementId, div, prelude::*, rgb};

/// A bordered text field, shared by the views. Give it to [`editable`], or
/// show it as it is.
pub(crate) struct InputBox {
    palette: &'static crate::theme::Palette,
    placeholder: String,
    value: zeroize::Zeroizing<String>,
    masked: bool,
    id: ElementId,
}

/// Each box takes a unique integer id from the render pass.
pub(crate) fn input_box(
    env: &ComposerEnv,
    placeholder: &str,
    value: &str,
    masked: bool,
    ids: &Cell<u64>,
) -> InputBox {
    let id = ids.get();
    ids.set(id + 1);
    InputBox {
        palette: env.palette(),
        placeholder: placeholder.to_owned(),
        value: value.to_owned().into(),
        masked,
        id: ElementId::Integer(id),
    }
}

impl InputBox {
    fn frame(&self) -> gpui::Stateful<gpui::Div> {
        let p = self.palette;
        div()
            .id(self.id.clone())
            .px_3()
            .py_2()
            .rounded_md()
            .border_1()
            .border_color(rgb(p.border))
            .bg(rgb(p.raised))
            .fs_md()
            .text_color(rgb(p.text))
    }

    /// Only displays the value.
    pub(crate) fn show(self) -> gpui::Stateful<gpui::Div> {
        let frame = self.frame();
        if self.value.is_empty() {
            let color = rgb(self.palette.text3);
            frame.text_color(color).child(self.placeholder)
        } else if self.masked {
            frame.child("•".repeat(self.value.chars().count()))
        } else {
            frame.child(self.value.to_string())
        }
    }
}

/// Makes the box editable. Secret values stay in their owner's zeroizing
/// buffer and only bullets reach layout.
fn editable<V: 'static>(
    input: InputBox,
    focus: &gpui::FocusHandle,
    cx: &gpui::Context<V>,
    field: fn(&mut V) -> &mut String,
) -> gpui::Stateful<gpui::Div> {
    if !input.masked {
        let text = TextField::bound(
            focus,
            &input.value,
            input.palette,
            cx,
            move |view, text, _| {
                *field(view) = text.to_owned();
            },
        );
        return div()
            .id(input.id)
            .child(text.placeholder(input.placeholder).boxed());
    }
    let handle = focus.clone();
    let accent = rgb(input.palette.accent);
    input
        .show()
        .track_focus(focus)
        .cursor_text()
        .whitespace_nowrap()
        .overflow_hidden()
        .focus(move |el| el.border_color(accent))
        .on_click(move |_, window, _| window.focus(&handle))
        .on_key_down(cx.listener(move |view, event: &gpui::KeyDownEvent, _, cx| {
            if event.keystroke.key == "backspace"
                || crate::keyboard::typed_text(event).is_some()
                || (event.keystroke.modifiers.platform && event.keystroke.key == "v")
            {
                let value = field(view);
                crate::keyboard::edit_form_field(value, event, cx);
                cx.stop_propagation();
                cx.notify();
            }
        }))
}
