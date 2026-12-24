//! The providers and models in Settings › Ferris, clicked through against a
//! model server on this computer.

use std::io::{BufRead, BufReader, Read, Write};
use std::sync::Arc;
use std::time::{Duration, Instant};

use ferripost_ai::dictation::Writer;
use ferripost_core::i18n::{StringKey, fmt};
use ferripost_db::DbHandle;
use gpui::{Entity, TestAppContext, VisualTestContext, point, px, size};
use tempfile::TempDir;

use super::background;
use super::services::LiveAppServices;
use super::wiring_tests::{seed_mail, test_services, test_shell};
use crate::settings_ui::rows::SettingsPageId;
use crate::settings_ui::{
    AiAction, ModelState, ModelTask, Outcome, ProfileTest, SettingsAction, SettingsView,
};
use crate::shell::{Shell, ShellView};

const ANSWER: &str = r#"{"category":"work","priority":2}"#;

/// Lists two models, and answers every chat with [`ANSWER`].
fn serve() -> String {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
    let url = format!("http://{}/v1", listener.local_addr().expect("address"));
    std::thread::spawn(move || {
        for socket in listener.incoming() {
            let Ok(mut socket) = socket else { return };
            let mut reader = BufReader::new(&socket);
            let (mut first, mut length) = (String::new(), 0);
            let _ = reader.read_line(&mut first);
            loop {
                let mut line = String::new();
                if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                    break;
                }
                if let Some(size) = line.to_ascii_lowercase().strip_prefix("content-length: ") {
                    length = size.trim().parse().unwrap_or(0);
                }
            }
            let _ = reader.read_exact(&mut vec![0; length]);
            let body = if first.contains("/models") {
                serde_json::json!({"data": [{"id": "qwen4:8b"}, {"id": "clef-flash:latest"}]})
            } else if first.contains("/chat/completions") {
                let message = serde_json::json!({"content": ANSWER});
                serde_json::json!({"choices": [{"message": message, "finish_reason": "stop"}]})
            } else {
                serde_json::json!({})
            };
            let body = body.to_string();
            let _ = write!(
                socket,
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\n\
                 Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
        }
    });
    url
}

struct Page {
    shell: Entity<Shell>,
    view: Entity<SettingsView>,
    services: Arc<LiveAppServices>,
    db: Arc<DbHandle>,
    _runtime: Arc<tokio::runtime::Runtime>,
    _dir: TempDir,
}

/// Settings › Ferris for experts, in a window that shows every row.
fn page(cx: &mut TestAppContext) -> (Page, &mut VisualTestContext) {
    page_with(cx, true)
}

fn page_with(cx: &mut TestAppContext, ferris: bool) -> (Page, &mut VisualTestContext) {
    cx.executor().allow_parking();
    let dir = tempfile::tempdir().expect("dir");
    let (services, _lock, db) = test_services(&dir).expect("services");
    seed_mail(&db).expect("seed");
    let runtime = background::build_tokio_runtime().expect("runtime");
    services.set_tokio(runtime.handle().clone());
    // Nothing in here may reach a real provider.
    db.write(|tx| {
        ferripost_db::repos::set_setting(tx, "ai.enabled", if ferris { "1" } else { "0" })?;
        ferripost_db::repos::set_setting(tx, "privacy.localOnly", "1")
    })
    .expect("local only");
    services.ai_registry().set_local_only(true);
    let (shell, cx) = test_shell(cx, services.clone());
    cx.simulate_resize(size(px(1200.), px(4000.)));
    shell.update(cx, |shell, cx| shell.set_view(ShellView::Settings, cx));
    let view = shell.read_with(cx, |shell, _| shell.settings.clone());
    view.update(cx, |view, cx| {
        view.state.expert = true;
        view.page = SettingsPageId::Ferris;
        cx.notify();
    });
    cx.run_until_parked();
    let page = Page {
        shell,
        view,
        services,
        db,
        _runtime: runtime,
        _dir: dir,
    };
    (page, cx)
}

impl Page {
    fn wait(&self, cx: &mut VisualTestContext, done: impl Fn(&SettingsView) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            cx.run_until_parked();
            if self.view.read_with(cx, |view, _| done(view)) {
                return;
            }
            assert!(Instant::now() < deadline, "nothing happened");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn notice(&self, cx: &mut VisualTestContext) -> Option<String> {
        self.shell.update(cx, |shell, _| {
            shell.toasts.current.take().map(|toast| toast.text)
        })
    }

    fn says(&self, cx: &mut VisualTestContext, key: StringKey, values: &[(&str, &str)]) {
        let language = self.view.read_with(cx, |view, _| view.state.language);
        assert_eq!(self.notice(cx), Some(fmt(language, key, values)));
    }

    fn setting(&self, key: &str) -> Option<String> {
        self.db
            .read_err(|conn| ferripost_db::repos::get_setting(conn, key))
            .expect("read")
    }

    /// Chooses an entry of a list by its position.
    fn choose(&self, cx: &mut VisualTestContext, list: &'static str, entry: String) {
        click(cx, list);
        click(cx, Box::leak(entry.into_boxed_str()));
    }

    /// Adds a provider through the editor.
    fn add_provider(&self, cx: &mut VisualTestContext) -> String {
        let url = serve();
        click(cx, "prof-add");
        cx.simulate_input("Box");
        cx.simulate_keystrokes("tab");
        self.view.update(cx, |view, cx| {
            let draft = view.profile_draft.as_mut().expect("open");
            assert_eq!(draft.name, "Box");
            draft.base_url = url;
            cx.notify();
        });
        click(cx, "prof-test");
        self.wait(cx, |view| {
            let draft = view.profile_draft.as_ref().expect("stays open");
            matches!(draft.test, Some(ProfileTest::Works { models: 2, .. }))
        });
        self.says(cx, StringKey::ToastProfileSaved, &[("name", "Box")]);
        let id = self.view.read_with(cx, |view, _| {
            let draft = view.profile_draft.as_ref().expect("open");
            draft.id.clone().expect("saved")
        });
        click(cx, "prof-close");
        let closed = |view: &SettingsView, _: &gpui::App| view.profile_draft.is_none();
        assert!(self.view.read_with(cx, closed));
        id
    }
}

fn click(cx: &mut VisualTestContext, selector: &'static str) {
    cx.run_until_parked();
    let at = cx.debug_bounds(selector).expect(selector);
    // Text links are easier to hit near their start.
    let at = at.origin + point(at.size.width / 3., at.size.height / 2.);
    cx.simulate_click(at, gpui::Modifiers::default());
    cx.run_until_parked();
}

#[gpui::test]
fn a_task_gets_a_provider_and_a_tested_model(cx: &mut TestAppContext) {
    let (page, cx) = page(cx);
    let box_id = page.add_provider(cx);
    // OpenRouter is hidden with "Local only", unless it is the current one.
    let at = page.view.read_with(cx, |view, _| {
        let current = view.task_models.draft_profile.clone();
        let shown = view
            .ai_profiles
            .iter()
            .filter(|p| p.on_device() || p.id == current);
        shown.clone().position(|p| p.id == box_id).expect("listed")
    });
    page.choose(
        cx,
        "task-provider-draft",
        format!("task-provider-draft-{at}"),
    );
    page.says(cx, StringKey::ToastTaskProfile, &[("name", "Box")]);
    // A server on this Mac gets a model without a question, but not one that
    // can only decide.
    page.wait(cx, |view| view.task_models.draft_model == "qwen4:8b");
    assert_eq!(page.setting("ai.draftModel").as_deref(), Some("qwen4:8b"));
    assert_eq!(page.setting("ai.draftProfile"), Some(box_id.clone()));
    page.view.read_with(cx, |view, _| {
        assert!(!view.models.blocks.contains_key("draft"));
    });

    click(cx, "model-test-draft");
    page.wait(cx, |view| {
        let test = view.models.test("draft", &box_id, "qwen4:8b");
        matches!(test, Some(Outcome::Text(test)) if test.problem.is_none())
    });
    assert!(cx.debug_bounds("model-verdict-draft").is_some());

    // The result does not count for another model.
    click(cx, "task-model-id-draft");
    cx.simulate_input("other:7b");
    click(cx, "task-model-apply-draft");
    page.says(cx, StringKey::ToastWriteModel, &[("model", "other:7b")]);
    page.view.read_with(cx, |view, _| {
        assert!(view.models.test("draft", &box_id, "other:7b").is_none());
    });
}

#[gpui::test]
fn a_decision_provider_brings_its_model_and_can_be_switched_off(cx: &mut TestAppContext) {
    let (page, cx) = page(cx);
    let box_id = page.add_provider(cx);
    let at = page.view.read_with(cx, |view, _| {
        let own = view.ai_profiles.iter().filter(|p| !p.builtin);
        1 + own.clone().position(|p| p.id == box_id).expect("listed")
    });
    page.choose(
        cx,
        "task-provider-decision",
        format!("task-provider-decision-{at}"),
    );
    let name = "clef-flash:latest";
    page.says(cx, StringKey::ToastDecisionModel, &[("model", name)]);
    assert_eq!(page.setting("ai.decisionModel").as_deref(), Some(name));

    page.choose(
        cx,
        "task-provider-decision",
        "task-provider-decision-0".to_owned(),
    );
    page.says(cx, StringKey::ToastDecisionOff, &[]);
    assert_eq!(page.setting("ai.decisionModel"), None);
}

#[gpui::test]
fn a_list_that_comes_later_still_brings_a_decision_model(cx: &mut TestAppContext) {
    let (page, cx) = page(cx);
    let box_id = page.add_provider(cx);
    page.view.update(cx, |view, cx| {
        view.models.lists.clear();
        view.choose_provider(ModelTask::Decide, &box_id, cx);
    });
    page.wait(cx, |view| {
        view.task_models.decision_model == "clef-flash:latest"
    });
}

#[gpui::test]
fn an_address_without_https_is_refused_and_the_editor_stays(cx: &mut TestAppContext) {
    let (page, cx) = page(cx);
    let before = page.view.read_with(cx, |view, _| view.ai_profiles.len());
    click(cx, "prof-add");
    cx.simulate_input("Far away");
    page.view.update(cx, |view, cx| {
        let draft = view.profile_draft.as_mut().expect("open");
        draft.base_url = "http://models.example.invalid/v1".to_owned();
        cx.notify();
    });
    click(cx, "prof-save");
    assert!(cx.debug_bounds("prof-failed").is_some());
    page.view.read_with(cx, |view, _| {
        let draft = view.profile_draft.as_ref().expect("stays open");
        assert_eq!(
            (draft.id.as_deref(), draft.name.as_str()),
            (None, "Far away")
        );
        assert_eq!(view.ai_profiles.len(), before);
    });
}

#[gpui::test]
fn a_key_that_is_none_is_not_saved(cx: &mut TestAppContext) {
    let (page, cx) = page(cx);
    let save = |cx: &mut VisualTestContext, key: &str| {
        let key = zeroize::Zeroizing::new(key.to_owned());
        let action = SettingsAction::Ai(AiAction::SaveOpenRouterKey(key));
        page.view.update(cx, |_, cx| cx.emit(action));
        cx.run_until_parked();
        page.services
            .ai_registry()
            .api_key_for("openrouter")
            .expect("vault")
            .is_some()
    };
    assert!(!save(cx, "synthetic"));
    page.says(cx, StringKey::ToastKeyInvalid, &[]);
    assert!(save(cx, "sk-or-synthetic-key"));
    page.says(cx, StringKey::ToastKeySaved, &[]);
    let has_key = |view: &SettingsView, _: &gpui::App| view.state.openrouter_has_key;
    assert!(page.view.read_with(cx, has_key));
}

#[gpui::test]
fn sorting_with_apple_stays_chosen(cx: &mut TestAppContext) {
    let (page, cx) = page(cx);
    page.view.update(cx, |_, cx| {
        cx.emit(SettingsAction::Ai(AiAction::SetTaskModel {
            task: "triage".to_owned(),
            profile_id: "apple".to_owned(),
            model: String::new(),
        }));
    });
    cx.run_until_parked();
    page.view.read_with(cx, |view, _| {
        assert_eq!(view.task_models.triage_profile, "apple");
        assert!(!view.models.blocks.contains_key("triage"));
    });
}

#[gpui::test]
fn apple_writes_down_dictations_unless_something_else_is_chosen(cx: &mut TestAppContext) {
    let (page, cx) = page(cx);
    let shown = |cx: &mut VisualTestContext, id| {
        cx.run_until_parked();
        cx.debug_bounds(id).is_some()
    };
    let writer = || ferripost_ai::dictation::writer(page.services.ai_registry()).expect("setting");
    let choose = |cx: &mut VisualTestContext, id: &str| {
        page.view.update(cx, |view, cx| {
            view.choose_provider(ModelTask::Dictate, id, cx);
        });
        cx.run_until_parked();
    };
    page.view.read_with(cx, |view, _| {
        assert_eq!(view.task_models.stt_profile, "apple");
        assert_eq!(view.speech_model, ModelState::Missing);
    });
    assert_eq!(writer(), Writer::Apple);
    // There is nothing to download.
    assert!(!shown(cx, "speech-model"));

    choose(cx, "local");
    assert_eq!(writer(), Writer::Model);
    let name = &[("name", "Speech model, on this Mac")];
    page.says(cx, StringKey::ToastTaskProfile, name);
    assert!(shown(cx, "speech-model"));
    // With "Local only" a dictation fetches nothing by itself.
    page.shell
        .update(cx, |shell, cx| shell.toggle_dictation(cx));
    cx.run_until_parked();
    let state = page.services.speech.state();
    assert_eq!(state, ModelState::Missing);
    choose(cx, "apple");
    assert_eq!(writer(), Writer::Apple);
}

#[gpui::test]
fn without_ferris_there_are_no_models_to_choose(cx: &mut TestAppContext) {
    let (_page, cx) = page_with(cx, false);
    let shown = |cx: &mut VisualTestContext, id| cx.debug_bounds(id).is_some();
    assert!(!shown(cx, "setting-modelSort"));
    // Dictation goes on without Ferris.
    assert!(shown(cx, "setting-modelDictation") && shown(cx, "providers-card"));
}
