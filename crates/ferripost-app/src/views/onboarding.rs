//! Pure step and state logic of the 4-step onboarding. Separate from rendering so Enter
//! gating, CTA enablement and row states are testable without GPUI.

/// The four onboarding steps, in order.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub enum ObStep {
    Welcome,
    Connect,
    Ai,
    Training,
}

impl ObStep {
    /// The 1-based step number shown in the "Step n of 4" labels.
    pub fn number(self) -> u8 {
        match self {
            Self::Welcome => 1,
            Self::Connect => 2,
            Self::Ai => 3,
            Self::Training => 4,
        }
    }
}

/// Display state of a training row in step 4.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TrainRowState {
    Idle,
    Running,
    Done,
    Failed,
    Paused,
}

/// The raw flags of one training row.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TrainRowFlags {
    pub running: bool,
    pub failed: bool,
    pub pct: u8,
}

/// Derives the row state. Paused (no drafting AI) beats everything — then
/// there is neither progress nor error, only the empty track. After that:
/// failed before running before done; otherwise the row is still waiting.
pub fn row_state(row: &TrainRowFlags, paused: bool) -> TrainRowState {
    if paused {
        return TrainRowState::Paused;
    }
    if row.failed {
        return TrainRowState::Failed;
    }
    if row.running {
        return TrainRowState::Running;
    }
    if row.pct >= 100 {
        return TrainRowState::Done;
    }
    TrainRowState::Idle
}

/// Where the AI should run (step 3).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AiChoice {
    Local,
    Apple,
    Cloud,
    Skip,
}

/// The cloud provider kind (step 3, cloud option).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CloudKind {
    OpenRouter,
    Custom,
}

/// What the user has set up in step 3 so far.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AiStepState {
    pub apple_available: bool,
    /// Local server: profile is set.
    pub local_profile: bool,
    pub local_triage_model: String,
    pub local_draft_model: String,
    pub cloud_kind: CloudKind,
    /// OpenRouter: key saved (or already present).
    pub openrouter_key: bool,
    /// Custom cloud endpoint: profile is set.
    pub custom_profile: bool,
    pub custom_triage_model: String,
    pub custom_draft_model: String,
}

impl Default for AiStepState {
    fn default() -> Self {
        Self {
            apple_available: false,
            local_profile: false,
            local_triage_model: String::new(),
            local_draft_model: String::new(),
            cloud_kind: CloudKind::OpenRouter,
            openrouter_key: false,
            custom_profile: false,
            custom_triage_model: String::new(),
            custom_draft_model: String::new(),
        }
    }
}

/// Is the chosen option fully set up? Skip always counts (Ferripost as a pure
/// mail client); Apple only if the device supports it.
pub fn ai_step_ready(choice: AiChoice, s: &AiStepState) -> bool {
    match choice {
        AiChoice::Skip => true,
        AiChoice::Apple => s.apple_available,
        AiChoice::Local => {
            s.local_profile && !s.local_triage_model.is_empty() && !s.local_draft_model.is_empty()
        }
        AiChoice::Cloud => match s.cloud_kind {
            CloudKind::OpenRouter => s.openrouter_key,
            CloudKind::Custom => {
                s.custom_profile
                    && !s.custom_triage_model.is_empty()
                    && !s.custom_draft_model.is_empty()
            }
        },
    }
}

/// Can the style training (step 4) run? It needs a drafting AI: Apple
/// On-Device can only do triage, skip has none at all — then step 4 honestly
/// pauses.
pub fn ai_training_runs(choice: AiChoice, s: &AiStepState) -> bool {
    matches!(choice, AiChoice::Local | AiChoice::Cloud) && ai_step_ready(choice, s)
}

/// „Local only" is on by default for local options, otherwise off.
pub fn local_only_default(choice: AiChoice) -> bool {
    matches!(choice, AiChoice::Local | AiChoice::Apple)
}

/// Step 3 CTA: active as soon as the chosen option is ready (skip always).
/// `train` says what the click does: start training, or continue paused.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct AiStepCta {
    pub enabled: bool,
    pub train: bool,
}

pub fn ai_step_cta(choice: AiChoice, s: &AiStepState) -> AiStepCta {
    AiStepCta {
        enabled: ai_step_ready(choice, s),
        train: ai_training_runs(choice, s),
    }
}

/// Step 4 CTA (»ENTER YOUR MAIL«): active as soon as no row is running or
/// still pending. Paused and failed rows deliberately don't block entry —
/// mail works without Ferris too.
pub fn finish_cta_enabled(states: &[TrainRowState]) -> bool {
    states.iter().all(|s| {
        matches!(
            s,
            TrainRowState::Done | TrainRowState::Failed | TrainRowState::Paused
        )
    })
}

/// Boot decision at app start: what happens with the onboarding?
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum OnboardingBootDecision {
    /// Already completed.
    None,
    /// Real first start.
    Show,
    /// Interrupted mid-flow — resume, even if accounts are connected.
    Resume,
    /// Accounts exist but onboarding never ran — silently mark it done.
    LegacyMarkOnboarded,
}

pub fn onboarding_boot_decision(
    onboarded: bool,
    started: bool,
    account_count: usize,
) -> OnboardingBootDecision {
    if onboarded {
        return OnboardingBootDecision::None;
    }
    if started {
        return OnboardingBootDecision::Resume;
    }
    if account_count > 0 {
        return OnboardingBootDecision::LegacyMarkOnboarded;
    }
    OnboardingBootDecision::Show
}

/// What Enter does outside an input on the current step.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EnterAction {
    ToConnect,
    ToastConnectOne,
    ToKey,
    ToTraining,
    ToTrainingPaused,
    Finish,
}

/// The context Enter gating derives from.
pub struct EnterContext<'a> {
    pub connected_count: usize,
    /// Step 3 CTA active (chosen option fully set up).
    pub ai_ready: bool,
    /// After step 3 the training runs (drafting AI available).
    pub ai_trains: bool,
    /// Chosen option is „Skip".
    pub ai_skip: bool,
    pub row_states: &'a [TrainRowState],
}

pub fn enter_action(step: ObStep, ctx: &EnterContext) -> Option<EnterAction> {
    match step {
        ObStep::Welcome => Some(EnterAction::ToConnect),
        ObStep::Connect => Some(if ctx.connected_count > 0 {
            EnterAction::ToKey
        } else {
            EnterAction::ToastConnectOne
        }),
        // Step 3: Enter only advances when the chosen option is ready.
        // „Skip" is chosen deliberately by click — never by Enter reflex.
        ObStep::Ai => {
            if !ctx.ai_ready || ctx.ai_skip {
                return None;
            }
            Some(if ctx.ai_trains {
                EnterAction::ToTraining
            } else {
                EnterAction::ToTrainingPaused
            })
        }
        ObStep::Training => finish_cta_enabled(ctx.row_states).then_some(EnterAction::Finish),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn flags(running: bool, failed: bool, pct: u8) -> TrainRowFlags {
        TrainRowFlags {
            running,
            failed,
            pct,
        }
    }

    #[test]
    fn row_state_precedence() {
        assert_eq!(
            row_state(&flags(false, false, 0), false),
            TrainRowState::Idle
        );
        assert_eq!(
            row_state(&flags(true, false, 40), false),
            TrainRowState::Running
        );
        assert_eq!(
            row_state(&flags(false, false, 100), false),
            TrainRowState::Done
        );
        assert_eq!(
            row_state(&flags(false, true, 0), false),
            TrainRowState::Failed
        );
        // Failed beats running; paused beats everything.
        assert_eq!(
            row_state(&flags(true, true, 50), false),
            TrainRowState::Failed
        );
        assert_eq!(
            row_state(&flags(true, true, 100), true),
            TrainRowState::Paused
        );
        assert_eq!(
            row_state(&flags(false, false, 100), true),
            TrainRowState::Paused
        );
    }

    #[test]
    fn ai_step_readiness_per_choice() {
        let mut s = AiStepState::default();
        assert!(ai_step_ready(AiChoice::Skip, &s));
        assert!(!ai_step_ready(AiChoice::Apple, &s));
        s.apple_available = true;
        assert!(ai_step_ready(AiChoice::Apple, &s));
        assert!(!ai_step_ready(AiChoice::Local, &s));
        s.local_profile = true;
        assert!(!ai_step_ready(AiChoice::Local, &s));
        s.local_triage_model = "qwen".to_owned();
        s.local_draft_model = "llama".to_owned();
        assert!(ai_step_ready(AiChoice::Local, &s));
        // Cloud: OpenRouter needs a key, custom needs profile + both models.
        assert!(!ai_step_ready(AiChoice::Cloud, &s));
        s.openrouter_key = true;
        assert!(ai_step_ready(AiChoice::Cloud, &s));
        s.cloud_kind = CloudKind::Custom;
        assert!(!ai_step_ready(AiChoice::Cloud, &s));
        s.custom_profile = true;
        s.custom_triage_model = "t".to_owned();
        s.custom_draft_model = "d".to_owned();
        assert!(ai_step_ready(AiChoice::Cloud, &s));
    }

    #[test]
    fn training_runs_only_with_a_drafting_ai() {
        let mut s = AiStepState::default();
        assert!(!ai_training_runs(AiChoice::Skip, &s));
        assert!(!ai_training_runs(AiChoice::Apple, &s));
        s.apple_available = true;
        assert!(!ai_training_runs(AiChoice::Apple, &s));
        s.local_profile = true;
        s.local_triage_model = "t".to_owned();
        s.local_draft_model = "d".to_owned();
        assert!(ai_training_runs(AiChoice::Local, &s));
        assert!(ai_training_runs(AiChoice::Cloud, &s) == ai_step_ready(AiChoice::Cloud, &s));
    }

    #[test]
    fn local_only_defaults_and_cta() {
        assert!(local_only_default(AiChoice::Local));
        assert!(local_only_default(AiChoice::Apple));
        assert!(!local_only_default(AiChoice::Cloud));
        assert!(!local_only_default(AiChoice::Skip));
        let s = AiStepState::default();
        assert_eq!(
            ai_step_cta(AiChoice::Skip, &s),
            AiStepCta {
                enabled: true,
                train: false,
            }
        );
        assert_eq!(
            ai_step_cta(AiChoice::Local, &s),
            AiStepCta {
                enabled: false,
                train: false,
            }
        );
    }

    #[test]
    fn finish_cta_ignores_paused_and_failed_rows() {
        assert!(finish_cta_enabled(&[]));
        assert!(finish_cta_enabled(&[
            TrainRowState::Done,
            TrainRowState::Failed,
            TrainRowState::Paused,
        ]));
        assert!(!finish_cta_enabled(&[
            TrainRowState::Done,
            TrainRowState::Running
        ]));
        assert!(!finish_cta_enabled(&[TrainRowState::Idle]));
    }

    #[test]
    fn boot_decision_covers_all_four_cases() {
        assert_eq!(
            onboarding_boot_decision(true, false, 0),
            OnboardingBootDecision::None
        );
        assert_eq!(
            onboarding_boot_decision(false, true, 2),
            OnboardingBootDecision::Resume
        );
        assert_eq!(
            onboarding_boot_decision(false, false, 1),
            OnboardingBootDecision::LegacyMarkOnboarded
        );
        assert_eq!(
            onboarding_boot_decision(false, false, 0),
            OnboardingBootDecision::Show
        );
    }

    #[test]
    fn enter_gating_per_step() {
        let no_rows: &[TrainRowState] = &[];
        let ctx = EnterContext {
            connected_count: 0,
            ai_ready: false,
            ai_trains: false,
            ai_skip: false,
            row_states: no_rows,
        };
        assert_eq!(
            enter_action(ObStep::Welcome, &ctx),
            Some(EnterAction::ToConnect)
        );
        assert_eq!(
            enter_action(ObStep::Connect, &ctx),
            Some(EnterAction::ToastConnectOne)
        );
        let connected = EnterContext {
            connected_count: 1,
            ..ctx
        };
        assert_eq!(
            enter_action(ObStep::Connect, &connected),
            Some(EnterAction::ToKey)
        );
        // Step 3: not ready, or skip chosen, never advances on Enter.
        assert_eq!(enter_action(ObStep::Ai, &connected), None);
        let skip = EnterContext {
            ai_ready: true,
            ai_skip: true,
            ..connected
        };
        assert_eq!(enter_action(ObStep::Ai, &skip), None);
        let ready = EnterContext {
            ai_ready: true,
            ai_trains: true,
            ..connected
        };
        assert_eq!(
            enter_action(ObStep::Ai, &ready),
            Some(EnterAction::ToTraining)
        );
        let paused = EnterContext {
            ai_ready: true,
            ai_trains: false,
            ..connected
        };
        assert_eq!(
            enter_action(ObStep::Ai, &paused),
            Some(EnterAction::ToTrainingPaused)
        );
        // Step 4: finish only when no row is running or pending.
        let running = EnterContext {
            row_states: &[TrainRowState::Running],
            ..connected
        };
        assert_eq!(enter_action(ObStep::Training, &running), None);
        let done = EnterContext {
            row_states: &[TrainRowState::Done],
            ..connected
        };
        assert_eq!(
            enter_action(ObStep::Training, &done),
            Some(EnterAction::Finish)
        );
    }

    #[test]
    fn step_numbers() {
        assert_eq!(ObStep::Welcome.number(), 1);
        assert_eq!(ObStep::Connect.number(), 2);
        assert_eq!(ObStep::Ai.number(), 3);
        assert_eq!(ObStep::Training.number(), 4);
        assert!(ObStep::Welcome < ObStep::Connect && ObStep::Connect < ObStep::Ai);
    }
}
