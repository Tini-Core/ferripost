//! What the page knows about models: the lists of the providers, why a task
//! rests, and how the tests went.

use std::collections::{HashMap, HashSet};

use ferripost_ai::model_test::{DecisionTest, ModelProblem, ModelTest};
use ferripost_ai::providers::ModelInfo;
use ferripost_ai::providers::local_detect::is_decision_model_name;
use ferripost_ai::tasks::BlockReason;
use ferripost_core::Language;
use ferripost_core::i18n::{StringKey, fmt, t};
use gpui::{Context, Div, div, prelude::*, px, relative, rgb};

use super::events::{AiAction, SettingsAction};
use super::rows::help;
use super::task_models::ModelTask;
use super::{FerrisMode, SettingsView};
use crate::theme::Palette;
use crate::type_scale::TypeScale as _;

#[derive(Default)]
pub(crate) struct ModelPanel {
    /// The models that each provider offers, or why it did not tell.
    pub lists: HashMap<String, Result<Vec<ModelInfo>, String>>,
    /// The providers whose list the page asked for.
    asked: HashSet<String>,
    /// Why a task cannot run, by its key.
    pub blocks: HashMap<&'static str, BlockReason>,
    /// The last test of each place that has a button for one.
    pub tests: HashMap<&'static str, SlotTest>,
    /// The open boxes for a model of the user's own, and what is typed there.
    pub custom: HashMap<&'static str, String>,
    /// The first decision model is chosen as soon as the list is there.
    pub pick_decision: bool,
    /// What keeps Ferris from running on this Mac.
    pub local_problem: Option<StringKey>,
}

pub(crate) struct SlotTest {
    pub profile: String,
    pub model: String,
    pub outcome: Outcome,
}

pub(crate) enum Outcome {
    Running,
    Text(ModelTest),
    Decision(Result<DecisionTest, ModelProblem>),
}

impl ModelPanel {
    /// The test of a place. It only counts for the model that was tested.
    pub fn test(&self, slot: &str, profile: &str, model: &str) -> Option<&Outcome> {
        self.tests
            .get(slot)
            .filter(|test| test.profile == profile && test.model == model)
            .map(|test| &test.outcome)
    }

    /// The names that a provider offers for a task.
    pub fn names(&self, profile: &str, task: ModelTask) -> Vec<String> {
        let Some(Ok(models)) = self.lists.get(profile) else {
            return Vec::new();
        };
        let decide = task == ModelTask::Decide;
        models
            .iter()
            .filter(|model| decide == is_decision_model_name(&model.id))
            .map(|model| model.id.clone())
            .collect()
    }

    fn decision_model(&self, profile: &str) -> String {
        let names = self.names(profile, ModelTask::Decide);
        let first = names.iter().find(|name| name.starts_with("clef-flash"));
        first.or(names.first()).cloned().unwrap_or_default()
    }
}

impl SettingsView {
    /// Gives a task to a provider. A model belongs to its provider, so the
    /// old one goes.
    pub(crate) fn choose_provider(
        &mut self,
        task: ModelTask,
        profile: &str,
        cx: &mut Context<Self>,
    ) {
        if self.task_models.of(task.key()).0 == profile {
            return;
        }
        let model = if task == ModelTask::Decide {
            let model = self.models.decision_model(profile);
            self.models.pick_decision = !profile.is_empty() && model.is_empty();
            model
        } else {
            String::new()
        };
        self.assign_model(task, profile, &model, cx);
    }

    /// Asks the chosen providers for their models, each of them once.
    pub(super) fn load_missing_models(&mut self, cx: &mut Context<Self>) {
        use ModelTask::*;
        for task in [Sort, Write, Decide, Dictate] {
            let profile = self.task_models.of(task.key()).0.clone();
            if !self.models.lists.contains_key(&profile)
                && self.models.asked.insert(profile.clone())
            {
                self.load_models(&profile, cx);
            }
        }
    }

    /// Takes the models of a provider.
    pub(crate) fn set_models(
        &mut self,
        profile: String,
        models: Result<Vec<ModelInfo>, String>,
        cx: &mut Context<Self>,
    ) {
        self.models.lists.insert(profile.clone(), models);
        let (decides, model) = self.task_models.of(ModelTask::Decide.key());
        if self.models.pick_decision && *decides == profile && model.is_empty() {
            self.models.pick_decision = false;
            let model = self.models.decision_model(&profile);
            if !model.is_empty() {
                self.assign_model(ModelTask::Decide, &profile, &model, cx);
            }
        }
        cx.notify();
    }

    pub(super) fn run_model_test(
        &mut self,
        slot: &'static str,
        profile: &str,
        model: &str,
        cx: &mut Context<Self>,
    ) {
        let (profile, model) = (profile.to_owned(), model.to_owned());
        if matches!(
            self.models.test(slot, &profile, &model),
            Some(Outcome::Running)
        ) {
            return;
        }
        self.models.tests.insert(
            slot,
            SlotTest {
                profile: profile.clone(),
                model: model.clone(),
                outcome: Outcome::Running,
            },
        );
        cx.emit(SettingsAction::Ai(if slot == ModelTask::Decide.key() {
            AiAction::TestDecision {
                profile_id: profile,
                model,
            }
        } else {
            AiAction::TestModel {
                slot,
                profile_id: profile,
                model,
            }
        }));
        cx.notify();
    }

    /// Shows how a test went, unless another one started since.
    pub(crate) fn finish_model_test(
        &mut self,
        slot: &'static str,
        profile: &str,
        model: &str,
        outcome: Outcome,
        cx: &mut Context<Self>,
    ) {
        let test = self.models.tests.get_mut(slot);
        if let Some(test) = test.filter(|test| test.profile == profile && test.model == model) {
            test.outcome = outcome;
            cx.notify();
        }
    }

    /// Why a task rests, in one sentence.
    pub(super) fn block_text(&self, task: ModelTask) -> Option<&'static str> {
        let (profile, model) = self.task_models.of(task.key());
        let block = match task {
            ModelTask::Dictate => self.dictation_block(profile, model),
            _ => self.models.blocks.get(task.key()).copied(),
        };
        let key = match block? {
            BlockReason::Off => StringKey::TaskBlockedOff,
            BlockReason::LocalOnly => StringKey::TaskBlockedLocalOnly,
            BlockReason::NoKey => StringKey::TaskBlockedNoKey,
            BlockReason::NoModel => StringKey::TaskBlockedNoModel,
            BlockReason::NoProfile => StringKey::TaskBlockedNoProfile,
        };
        Some(t(self.state.language, key))
    }

    /// Dictation also works while Ferris is off.
    fn dictation_block(&self, profile: &str, model: &str) -> Option<BlockReason> {
        if matches!(profile, "" | "apple" | "local") {
            return None;
        }
        let Some(profile) = self.ai_profiles.iter().find(|p| p.id == profile) else {
            return Some(BlockReason::NoProfile);
        };
        if self.state.local_only && !profile.on_device() {
            Some(BlockReason::LocalOnly)
        } else if profile.builtin && !profile.has_key {
            Some(BlockReason::NoKey)
        } else if !profile.builtin && model.is_empty() {
            Some(BlockReason::NoModel)
        } else {
            None
        }
    }

    pub(super) fn ferris_on(&self) -> bool {
        self.state.ferris_mode != FerrisMode::Off
    }
}

/// What went wrong, and what to do about it.
pub(super) fn problem_text(
    lang: Language,
    problem: &ModelProblem,
    thought: usize,
) -> (String, Option<&'static str>) {
    use StringKey::*;
    let (text, hint) = match problem {
        ModelProblem::Request(err) => return (err.clone(), None),
        ModelProblem::NoJsonMode(err) => {
            return (
                fmt(lang, ModelNoJsonMode, &[("err", err)]),
                Some(t(lang, ModelNoJsonModeHint)),
            );
        }
        ModelProblem::OnlyThinking => {
            return (
                fmt(lang, ModelOnlyThinks, &[("n", &thought.to_string())]),
                Some(t(lang, ModelOnlyThinksHint)),
            );
        }
        ModelProblem::NoProvider => (TaskBlockedNoProfile, None),
        ModelProblem::LocalOnly => (TaskBlockedLocalOnly, None),
        ModelProblem::NoKey => (TaskBlockedNoKey, None),
        ModelProblem::CutOff => (ModelCutOff, Some(ModelCutOffHint)),
        ModelProblem::Empty => (ModelEmpty, Some(ModelNoJsonHint)),
        ModelProblem::NoJson => (ModelNoJson, Some(ModelNoJsonHint)),
        ModelProblem::BrokenJson => (ModelBrokenJson, Some(ModelNoJsonHint)),
        ModelProblem::WrongFields => (ModelWrongFields, Some(ModelWrongFieldsHint)),
    };
    (t(lang, text).to_owned(), hint.map(|hint| t(lang, hint)))
}

/// The result of a test in one line: a check mark or a cross and why.
pub(super) fn verdict(
    lang: Language,
    outcome: &Outcome,
    with_cost: bool,
) -> Option<(bool, String)> {
    let failed = |problem, thought| {
        (
            false,
            format!("✗ {}", problem_text(lang, problem, thought).0),
        )
    };
    Some(match outcome {
        Outcome::Running => return None,
        Outcome::Text(test) => match &test.problem {
            Some(problem) => failed(problem, test.reasoning_chars),
            None if with_cost => {
                let ms = test.took.as_millis().to_string();
                let cost = test
                    .cost_usd
                    .map_or("?".to_owned(), |cost| format!("${cost:.4}"));
                let values = [("ms", ms.as_str()), ("cost", cost.as_str())];
                (true, fmt(lang, StringKey::CustomModelOk, &values))
            }
            None => (true, t(lang, StringKey::CustomModelOkShort).to_owned()),
        },
        Outcome::Decision(Err(problem)) => failed(problem, 0),
        Outcome::Decision(Ok(test)) => {
            let ms = test.took.as_millis().to_string();
            let invoice = format!("{:.0} %", test.invoice * 100.);
            let urgency = test
                .urgency
                .map_or("–".to_owned(), |score| format!("{score:.2} / 2"));
            let values = [
                ("ms", ms.as_str()),
                ("invoice", invoice.as_str()),
                ("urgency", urgency.as_str()),
            ];
            (true, fmt(lang, StringKey::DecisionTestOk, &values))
        }
    })
}

/// A failing model must be debuggable: what it answered, word for word, and
/// what to do about it.
pub(super) fn failure_details(
    lang: Language,
    test: &ModelTest,
    p: &'static Palette,
) -> Option<Div> {
    let problem = test.problem.as_ref()?;
    let hint = problem_text(lang, problem, test.reasoning_chars).1;
    let finish = test.finish_reason.as_deref();
    let answered = test.attempts > 0;
    let quiet = |text: String| div().fs_xs().text_color(rgb(p.text3)).child(text);
    let details = div()
        .debug_selector(|| "model-test-details".into())
        .flex()
        .flex_col()
        .gap(px(4.))
        .max_w(px(600.))
        .children(hint.map(|hint| {
            let label = t(lang, StringKey::CustomModelHint);
            quiet(format!("{label}: {hint}")).text_color(rgb(p.text2))
        }))
        .when(answered || finish.is_some(), |el| {
            el.child(quiet(fmt(
                lang,
                StringKey::CustomModelMeta,
                &[
                    ("n", &test.attempts.to_string()),
                    ("finish", finish.unwrap_or("–")),
                    ("reasoning", &test.reasoning_chars.to_string()),
                ],
            )))
        });
    Some(if !test.excerpt.is_empty() {
        details
            .child(help(p, t(lang, StringKey::CustomModelAnswer)))
            .child(
                div()
                    .px(px(8.))
                    .py(px(6.))
                    .border_l_2()
                    .border_color(rgb(p.border))
                    .bg(rgb(p.pane))
                    .fs_xs()
                    .line_height(relative(1.45))
                    .text_color(rgb(p.text))
                    .child(test.excerpt.clone()),
            )
    } else if answered {
        details.child(quiet(t(lang, StringKey::CustomModelNoAnswer).to_owned()))
    } else {
        details
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn a_result_names_the_reason_in_both_languages() {
        let test = ModelTest {
            problem: Some(ModelProblem::OnlyThinking),
            reasoning_chars: 812,
            ..ModelTest::default()
        };
        for lang in [Language::En, Language::De] {
            let (ok, text) = verdict(lang, &Outcome::Text(test.clone()), true).expect("done");
            assert!(
                !ok && text.starts_with("✗ ") && text.contains("812"),
                "{text}"
            );
        }
        assert!(verdict(Language::En, &Outcome::Running, true).is_none());
        let refused = ModelProblem::NoJsonMode("HTTP 400".to_owned());
        let (text, hint) = problem_text(Language::En, &refused, 0);
        assert!(text.contains("HTTP 400") && hint.is_some());
    }

    #[test]
    fn a_result_shows_time_cost_and_answers() {
        let text = |outcome: Outcome, cost| {
            let (ok, text) = verdict(Language::En, &outcome, cost).expect("done");
            assert!(ok);
            text
        };
        let works = ModelTest {
            took: Duration::from_millis(1234),
            cost_usd: Some(0.00042),
            ..ModelTest::default()
        };
        let line = text(Outcome::Text(works.clone()), true);
        assert!(
            line.contains("1234 ms") && line.contains("$0.0004"),
            "{line}"
        );
        assert_eq!(text(Outcome::Text(works), false), "✓ works");
        let decision = DecisionTest {
            invoice: 0.8,
            urgency: Some(1.6),
            took: Duration::from_millis(90),
        };
        let line = text(Outcome::Decision(Ok(decision)), false);
        assert!(line.contains("80 %") && line.contains("1.60 / 2"), "{line}");
    }

    #[test]
    fn a_test_counts_only_for_its_model() {
        let mut panel = ModelPanel::default();
        panel.tests.insert(
            "triage",
            SlotTest {
                profile: "p".to_owned(),
                model: "small".to_owned(),
                outcome: Outcome::Running,
            },
        );
        assert!(panel.test("triage", "p", "small").is_some());
        assert!(panel.test("triage", "p", "large").is_none());
        assert!(panel.test("draft", "p", "small").is_none());
    }

    #[test]
    fn decision_models_are_kept_apart() {
        let mut panel = ModelPanel::default();
        let models = ["qwen4:8b", "nimble:1b", "clef-flash:latest"];
        let models = models.map(|id| ModelInfo::from(id.to_owned()));
        panel.lists.insert("p".to_owned(), Ok(models.to_vec()));
        assert_eq!(panel.names("p", ModelTask::Sort), ["qwen4:8b"]);
        assert_eq!(panel.decision_model("p"), "clef-flash:latest");
        assert_eq!(panel.decision_model("other"), "");
    }
}
