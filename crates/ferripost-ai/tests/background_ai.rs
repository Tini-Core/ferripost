//! Background AI against a loopback server: sorting, appointments, follow-ups,
//! the job queue and the choice of provider and model.

mod common;

use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};

use common::{CapturedRequest, ScriptedResponse, spawn_server};
use ferripost_ai::apple_fm::AppleFmSidecar;
use ferripost_ai::events::run_event_extraction;
use ferripost_ai::followups::{FollowupModels, scan};
use ferripost_ai::model_test::{ModelProblem, test_decision_model, test_model};
use ferripost_ai::providers::ApiStyle;
use ferripost_ai::providers::registry::{ProfileInput, ProfileRegistry};
use ferripost_ai::queue::{AiQueue, JobReport};
use ferripost_ai::resource_gate::Lane;
use ferripost_ai::task_scan;
use ferripost_ai::tasks::{
    AiTask, BlockReason, choose_missing_local_models, resolve_decision, resolve_task,
};
use ferripost_ai::triage::{TriageEngine, TriageOutcome, TriageVerdict, run_triage};
use ferripost_core::AppError;
use ferripost_db::DbHandle;
use ferripost_db::repos::set_setting;
use ferripost_db::vault::MemoryVault;
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

/// A local model server and a mailbox with one inbox and one sent mail.
struct Fixture {
    db: Arc<DbHandle>,
    registry: Arc<ProfileRegistry>,
    requests: Arc<Mutex<Vec<CapturedRequest>>>,
    profile: String,
}

/// Mondays 2026-10-05, 09:00 UTC.
const MAIL_DATE: i64 = 1_791_190_800_000;
const DAY: i64 = 86_400_000;

fn decision_answer(name: &str, question: &Value) -> Value {
    match question["type"].as_str() {
        Some("choice") => json!({
            "type": "choice", "choice": "work", "probabilities": {"work": 0.9}, "confidence": 0.9
        }),
        Some("score") => json!({
            "type": "score", "score": if name == "priority" { 2.8 } else { 1.6 },
            "probabilities": {}, "confidence": 0.8
        }),
        _ => json!({ "type": "noul", "noul": 0.8 }),
    }
}

impl Fixture {
    /// `answers` are the texts of the chat model in order; the last repeats.
    async fn new(answers: &[&str]) -> Self {
        let answers: Vec<String> = answers.iter().map(|text| (*text).to_owned()).collect();
        let asked = Mutex::new(0usize);
        let handler = move |request: &CapturedRequest| {
            let body: Value = serde_json::from_str(&request.body).unwrap_or_default();
            if request.path.ends_with("/api/show") {
                let ability = if body["model"] == "brand-new:3b" {
                    "decision"
                } else {
                    "completion"
                };
                let details = json!({ "capabilities": [ability] });
                return ScriptedResponse::json(200, &details.to_string());
            }
            if request.path.ends_with("/models") {
                let models = json!({ "data": [
                    { "id": "brand-new:3b" }, { "id": "d3:4b" },
                    { "id": "qwen3:4b" }, { "id": "qwen3:14b" },
                ] });
                return ScriptedResponse::json(200, &models.to_string());
            }
            if request.path.ends_with("/systemone") {
                if body["model"] == "crashed-model" {
                    return ScriptedResponse::json(503, "{}");
                }
                if body["model"] == "not-a-decision-model" {
                    return ScriptedResponse::json(400, r#"{"error":"unsupported"}"#);
                }
                let answers: serde_json::Map<_, _> = body["questions"]
                    .as_object()
                    .into_iter()
                    .flatten()
                    .map(|(name, question)| (name.clone(), decision_answer(name, question)))
                    .collect();
                let response = json!({
                    "model": "clef-flash", "answers": answers,
                    "usage": { "input_tokens": 10, "output_tokens": 1 }
                });
                return ScriptedResponse::json(200, &response.to_string());
            }
            if request.path.ends_with("/audio/transcriptions") {
                if request.body.contains("deaf-model") {
                    return ScriptedResponse::json(404, "{}");
                }
                let response = json!({ "text": answers.first() });
                return ScriptedResponse::json(200, &response.to_string());
            }
            let mut asked = asked.lock().expect("value");
            let text = answers.get(*asked).or(answers.last());
            *asked += 1;
            let response = json!({
                "choices": [{ "message": { "content": text }, "finish_reason": "stop" }],
                "usage": { "prompt_tokens": 100, "completion_tokens": 20 }
            });
            ScriptedResponse::json(200, &response.to_string())
        };
        let (base, requests) = spawn_server(Arc::new(handler)).await;

        let db = Arc::new(DbHandle::open_in_memory().expect("db"));
        db.write(|tx| {
            Ok(tx.execute_batch(&format!(
                "INSERT INTO accounts(id,account_name,display_name,email,provider,credential_type,
                                      imap_host,imap_port,smtp_host,smtp_port,created_at)
                   VALUES(1,'Privat','Lena Hartmann','lena@example.invalid','imap','password',
                          'h',993,'h',465,1000);
                 INSERT INTO folders(id,account_id,path,special_use)
                   VALUES(1,1,'INBOX','\\Inbox'),(2,1,'Sent','\\Sent');
                 INSERT INTO messages(id,account_id,folder_id,uid,thread_key,subject,from_addr,
                                      from_name,to_json,date,internal_date,body_state)
                   VALUES(1,1,1,1,'t1','Treffen','boss@example.invalid','Boss',
                          '[{{\"address\":\"lena@example.invalid\"}}]',{MAIL_DATE},{MAIL_DATE},'full'),
                         (2,1,2,1,'t2','Angebot','lena@example.invalid','Lena',
                          '[{{\"address\":\"kunde@example.invalid\"}}]',{MAIL_DATE},{MAIL_DATE},'full'),
                         (3,1,2,2,'t3','Notiz','lena@example.invalid','Lena',
                          '[{{\"address\":\"lena@example.invalid\"}}]',{MAIL_DATE},{MAIL_DATE},'full');
                 INSERT INTO message_bodies(message_id,text_plain)
                   VALUES(1,'Hallo Lena, passt dir Dienstag um 14 Uhr für den Bericht?'),
                         (2,'Anbei das Angebot. Was meinen Sie dazu?'),
                         (3,'Milch kaufen');"
            ))?)
        })
        .expect("seed");
        let registry = Arc::new(ProfileRegistry::new(
            Arc::clone(&db),
            Arc::new(MemoryVault::default()),
            Arc::new(AtomicBool::new(false)),
        ));
        let profile = registry
            .create_profile(&ProfileInput {
                name: "Test".to_owned(),
                base_url: base,
                api_style: ApiStyle::Chat,
                is_local: true,
            })
            .expect("profile")
            .id;
        let fixture = Self {
            db,
            registry,
            requests,
            profile,
        };
        fixture.set("ai.triageProfile", &fixture.profile);
        fixture.set("ai.triageModel", "qwen3:4b");
        fixture
    }

    fn set(&self, key: &str, value: &str) {
        self.db
            .write(|tx| set_setting(tx, key, value))
            .expect("setting");
    }

    fn use_decision_model(&self, model: &str) {
        self.set("ai.decisionProfile", &self.profile);
        self.set("ai.decisionModel", model);
    }

    fn execute(&self, sql: &str) {
        self.db.write(|tx| Ok(tx.execute_batch(sql)?)).expect("sql");
    }

    fn text<T: rusqlite::types::FromSql>(&self, sql: &str) -> T {
        self.db
            .read(|conn| Ok(conn.query_row(sql, [], |row| row.get(0))?))
            .expect("query")
    }

    fn sent_to(&self, path: &str) -> Vec<Value> {
        self.requests
            .lock()
            .expect("value")
            .iter()
            .filter(|request| request.path.ends_with(path))
            .map(|request| serde_json::from_str(&request.body).expect("json"))
            .collect()
    }

    fn queue(&self) -> AiQueue {
        let queue = AiQueue::new(Arc::clone(&self.db), Arc::clone(&self.registry), None);
        queue.recover().expect("recover");
        queue.discover(MAIL_DATE).expect("discover");
        queue
    }

    fn job(&self) -> String {
        self.text(
            "SELECT kind || ' ' || status || ' ' || attempts || ' '
                    || coalesce(next_attempt_at, '-') || ' ' || coalesce(last_error, '-')
             FROM ai_jobs ORDER BY id DESC LIMIT 1",
        )
    }

    async fn sort(&self) -> Result<TriageOutcome, AppError> {
        let engine = TriageEngine::resolve(&self.registry, None, Lane::Background)?
            .expect("a model is set up");
        run_triage(&self.db, &engine, 1, &CancellationToken::new()).await
    }

    async fn sorted(&self) -> TriageVerdict {
        match self.sort().await.expect("triage") {
            TriageOutcome::Done(verdict) => verdict,
            other => panic!("not sorted: {other:?}"),
        }
    }
}

const FULL_ANSWER: &str = r#"Here you go: {"category":"work","priority":4,"summary":"Boss schlägt Dienstag vor",
"action_items":[{"title":"Termin bestätigen","due":null}],"needs_reply":true,"addressed_to_me":true,"confidence":0.9}"#;

#[tokio::test]
async fn a_text_model_sorts_alone() {
    let fixture = Fixture::new(&["I cannot do that.", FULL_ANSWER]).await;
    let verdict = fixture.sorted().await;
    assert_eq!((verdict.category.as_str(), verdict.priority), ("work", 4));
    // The first answer had no JSON, so the model was asked once more.
    let requests = fixture.sent_to("/chat/completions");
    assert_eq!(requests.len(), 2);
    let retry = requests[1]["messages"][1]["content"]
        .as_str()
        .expect("value");
    assert!(retry.contains("Your last answer was invalid (no JSON)"));
    assert_eq!(
        fixture.text::<String>("SELECT model FROM ai_annotations"),
        "qwen3:4b"
    );
    assert_eq!(
        fixture.text::<i64>("SELECT input_tokens FROM ai_annotations"),
        200
    );
    assert_eq!(fixture.text::<i64>("SELECT count(*) FROM tasks"), 2);
    assert_eq!(fixture.text::<i64>("SELECT count(*) FROM ai_decisions"), 0);
}

#[tokio::test]
async fn two_unusable_answers_fail_without_storing_anything() {
    let fixture = Fixture::new(&["no"]).await;
    assert_eq!(fixture.sort().await, Err(AppError::InvalidInput));
    assert_eq!(
        fixture.text::<i64>("SELECT count(*) FROM ai_annotations"),
        0
    );
}

#[tokio::test]
async fn a_decision_model_decides_and_the_text_model_only_writes() {
    let fixture = Fixture::new(&[
        r#"{"summary":"Boss fragt nach Dienstag","action_items":[{"title":"Zusagen","due":"2026-10-06"}]}"#,
    ])
    .await;
    fixture.use_decision_model("clef-flash");
    let verdict = fixture.sorted().await;
    assert_eq!(verdict.priority, 4);
    assert_eq!(verdict.summary, "Boss fragt nach Dienstag");
    assert_eq!(verdict.action_items[0].due.as_deref(), Some("2026-10-06"));
    // One request per question, each with only its own evidence.
    assert_eq!(fixture.sent_to("/systemone").len(), 8);
    assert_eq!(fixture.text::<f64>("SELECT spam FROM ai_decisions"), 1.6);
    assert_eq!(
        fixture.text::<String>("SELECT model FROM ai_annotations"),
        "clef-flash+qwen3:4b"
    );

    fixture.set("ai.decisionMode", "single");
    fixture.sorted().await;
    assert_eq!(fixture.sent_to("/systemone").len(), 9);
}

#[tokio::test]
async fn a_decision_model_works_without_a_text_model() {
    let fixture = Fixture::new(&[""]).await;
    fixture.use_decision_model("clef-flash");
    fixture.set("ai.triageModel", "");
    let verdict = fixture.sorted().await;
    assert!(verdict.summary.contains("passt dir Dienstag"));
    assert!(verdict.action_items.is_empty());
}

#[tokio::test]
async fn a_wrong_decision_model_leaves_sorting_to_the_text_model() {
    let fixture = Fixture::new(&[FULL_ANSWER]).await;
    fixture.use_decision_model("not-a-decision-model");
    assert_eq!(fixture.sorted().await.summary, "Boss schlägt Dienstag vor");
}

#[tokio::test]
async fn encrypted_mail_respects_the_policy() {
    let fixture = Fixture::new(&[FULL_ANSWER]).await;
    fixture.execute(
        "INSERT INTO message_security(message_id,format,encrypted,decryption,signature,checked_at)
           VALUES(1,'pgp-mime',1,'ok','none',0)",
    );
    fixture.set("pgp.aiPolicy", "off");
    assert_eq!(fixture.sort().await, Err(AppError::PolicyDenied));
    assert!(fixture.requests.lock().expect("value").is_empty());
}

#[tokio::test]
async fn appointments_are_suggested_once_per_conversation() {
    let proposed = r#"{"events":[{"title":"Bericht","start":"2026-10-06T14:00","status":"proposed","confidence":0.9}]}"#;
    let confirmed = proposed.replace("proposed", "confirmed");
    let fixture = Fixture::new(&[proposed, &confirmed]).await;
    let text = resolve_task(&fixture.registry, AiTask::Triage, Lane::Background)
        .expect("resolve")
        .expect("model");
    let cancel = CancellationToken::new();
    let extract = || run_event_extraction(&fixture.db, &text, 1, &cancel);
    // Without a calendar there is nothing to suggest for.
    assert_eq!(extract().await, Ok(false));
    fixture.execute(
        "INSERT INTO cal_accounts(id,name,server_url,home_url,username,created_at)
           VALUES(1,'Kalender','https://dav.example.invalid','/home','lena',0)",
    );
    assert_eq!(extract().await, Ok(true));
    let prompt = fixture.sent_to("/chat/completions")[0]["messages"][1]["content"].clone();
    assert!(
        prompt
            .as_str()
            .expect("value")
            .contains("Tuesday 2026-10-06")
    );
    assert_eq!(extract().await, Ok(false));
    assert_eq!(
        fixture.text::<String>("SELECT kind || ' ' || end_local FROM event_suggestions"),
        "confirmed 2026-10-06T15:00:00"
    );
    // The decision model saw no appointment.
    fixture.execute(
        "INSERT INTO ai_decisions(message_id,model,proposes_meeting,created_at) VALUES(1,'m',0.2,0)",
    );
    assert_eq!(extract().await, Ok(false));
    assert_eq!(fixture.sent_to("/chat/completions").len(), 2);
}

#[tokio::test]
async fn follow_ups_wait_for_mail_that_expects_a_reply() {
    let fixture = Fixture::new(&[r#"{"expects_reply": true}"#]).await;
    let text = resolve_task(&fixture.registry, AiTask::Triage, Lane::Background)
        .expect("resolve")
        .expect("model");
    let models = FollowupModels {
        decision: None,
        text: Some(&text),
    };
    let cancel = CancellationToken::new();
    let scan_at = |days: i64| scan(&fixture.db, models, MAIL_DATE + days * DAY, &cancel);
    let states = || {
        fixture.text::<Option<String>>(
            "SELECT group_concat(message_id || state, ' ') FROM (SELECT * FROM followups ORDER BY 1)",
        )
    };
    assert_eq!(scan_at(2).await, Ok(false));
    assert_eq!(states(), None);
    assert_eq!(scan_at(4).await, Ok(true));
    // The note to herself needed no model.
    assert_eq!(states().as_deref(), Some("2waiting 3dismissed"));
    assert_eq!(fixture.sent_to("/chat/completions").len(), 1);
    // Checked once, and closed by an answer.
    assert_eq!(scan_at(5).await, Ok(false));
    fixture.execute(&format!(
        "INSERT INTO messages(id,account_id,folder_id,uid,thread_key,from_addr,date)
           VALUES(9,1,1,9,'t2','kunde@example.invalid',{})",
        MAIL_DATE + 5 * DAY
    ));
    assert_eq!(scan_at(6).await, Ok(true));
    assert_eq!(states().as_deref(), Some("2resolved 3dismissed"));
}

#[tokio::test]
async fn follow_ups_are_shown_when_in_doubt_and_can_be_switched_off() {
    let fixture = Fixture::new(&["maybe"]).await;
    let cancel = CancellationToken::new();
    let now = MAIL_DATE + 4 * DAY;
    fixture.set("followup.enabled", "0");
    let none = FollowupModels::default();
    assert_eq!(scan(&fixture.db, none, now, &cancel).await, Ok(false));
    fixture.set("followup.enabled", "1");
    assert_eq!(scan(&fixture.db, none, now, &cancel).await, Ok(true));
}

#[tokio::test]
async fn a_decision_model_checks_follow_ups() {
    let fixture = Fixture::new(&[""]).await;
    fixture.use_decision_model("clef-flash");
    let decision = resolve_decision(&fixture.registry, Lane::Background)
        .expect("resolve")
        .expect("model");
    let models = FollowupModels {
        decision: Some(&decision),
        text: None,
    };
    let now = MAIL_DATE + 4 * DAY;
    let cancel = CancellationToken::new();
    assert_eq!(scan(&fixture.db, models, now, &cancel).await, Ok(true));
    assert_eq!(fixture.sent_to("/systemone").len(), 1);
}

#[tokio::test]
async fn blocked_tasks_say_why_and_never_switch_provider() {
    let fixture = Fixture::new(&[""]).await;
    let reason = || {
        resolve_task(&fixture.registry, AiTask::Triage, Lane::Background)
            .expect("resolve")
            .err()
    };
    assert_eq!(reason(), None);
    fixture.set("ai.triageModel", "");
    assert_eq!(reason(), Some(BlockReason::NoModel));
    fixture.set("ai.enabled", "0");
    assert_eq!(reason(), Some(BlockReason::Off));
    fixture.set("ai.enabled", "1");
    fixture.set("ai.triageProfile", "openrouter");
    assert_eq!(reason(), Some(BlockReason::NoKey));
    fixture.registry.set_local_only(true);
    assert_eq!(reason(), Some(BlockReason::LocalOnly));
    fixture.set("ai.triageProfile", "gone");
    assert_eq!(reason(), Some(BlockReason::NoProfile));
}

#[tokio::test]
async fn a_running_local_server_supplies_missing_models() {
    let fixture = Fixture::new(&[""]).await;
    let cancel = CancellationToken::new();
    // An older version chose this one, which cannot chat.
    fixture.set("ai.triageModel", "d3:4b");
    fixture.set("ai.draftProfile", &fixture.profile);
    assert_eq!(
        choose_missing_local_models(&fixture.registry, &cancel).await,
        Ok(true)
    );
    let model = |task: &str| {
        fixture.text::<String>(&format!(
            "SELECT value FROM settings WHERE key = 'ai.{task}Model'"
        ))
    };
    assert_eq!(model("triage"), "qwen3:4b");
    assert_eq!(model("draft"), "qwen3:14b");
    // A chosen model stays.
    assert_eq!(
        choose_missing_local_models(&fixture.registry, &cancel).await,
        Ok(false)
    );
}

#[tokio::test]
async fn the_queue_sorts_new_inbox_mail_once() {
    let fixture = Fixture::new(&[FULL_ANSWER]).await;
    let queue = fixture.queue();
    let cancel = CancellationToken::new();
    let report = queue.run_next(MAIL_DATE, &cancel).await.expect("run");
    let sorted = JobReport {
        message_id: 1,
        annotated: true,
        announce: true,
        moved: false,
    };
    assert_eq!(report, Some(sorted));
    assert_eq!(fixture.job(), "triage done 0 - -");
    // Sent mail is not sorted, and sorted mail does not come back.
    queue.discover(MAIL_DATE).expect("discover");
    assert_eq!(queue.run_next(MAIL_DATE, &cancel).await, Ok(None));
}

#[tokio::test]
async fn only_recent_complete_mail_of_allowed_accounts_is_queued() {
    for change in [
        "UPDATE accounts SET ai_enabled = 0",
        "UPDATE messages SET body_state = 'none'",
        "UPDATE messages SET date = 1",
        "UPDATE messages SET folder_id = 2, uid = 9 WHERE id = 1",
    ] {
        let fixture = Fixture::new(&[FULL_ANSWER]).await;
        fixture.execute(change);
        fixture.queue();
        assert_eq!(
            fixture.text::<i64>("SELECT count(*) FROM ai_jobs"),
            0,
            "{change}"
        );
    }
}

#[tokio::test]
async fn unusable_answers_are_retried_and_then_given_up() {
    let fixture = Fixture::new(&["no"]).await;
    let queue = fixture.queue();
    let cancel = CancellationToken::new();
    let mut now = MAIL_DATE;
    queue.run_next(now, &cancel).await.expect("run");
    assert_eq!(
        fixture.job(),
        format!("triage pending 1 {} unusable answer", now + 60_000)
    );
    assert_eq!(queue.run_next(now, &cancel).await, Ok(None));
    for _ in 0..4 {
        now += DAY;
        queue.run_next(now, &cancel).await.expect("run");
    }
    assert_eq!(fixture.job(), "triage error 5 - unusable answer");
    // A later version with new prompts tries again.
    fixture.queue();
    assert!(fixture.job().starts_with("triage error"));
    fixture.set("ai.queuePromptVersion", "1");
    fixture.queue();
    assert_eq!(fixture.job(), "triage pending 0 - unusable answer");
}

#[tokio::test]
async fn an_outage_costs_no_attempts_and_pauses_the_queue() {
    let fixture = Fixture::new(&[""]).await;
    fixture.use_decision_model("crashed-model");
    let queue = fixture.queue();
    let cancel = CancellationToken::new();
    let mut now = MAIL_DATE;
    for _ in 0..5 {
        assert!(queue.run_next(now, &cancel).await.expect("run").is_some());
        assert!(fixture.job().starts_with("triage pending 0"));
        fixture.execute("UPDATE ai_jobs SET next_attempt_at = NULL");
    }
    assert_eq!(queue.run_next(now, &cancel).await, Ok(None));
    now += 5 * 60_000;
    assert!(queue.run_next(now, &cancel).await.expect("run").is_some());
}

#[tokio::test]
async fn jobs_wait_for_a_model_and_survive_a_crash() {
    let fixture = Fixture::new(&[FULL_ANSWER]).await;
    fixture.set("ai.enabled", "0");
    let queue = fixture.queue();
    let cancel = CancellationToken::new();
    queue.run_next(MAIL_DATE, &cancel).await.expect("run");
    assert_eq!(
        fixture.job(),
        format!("triage pending 0 {} -", MAIL_DATE + 5 * 60_000)
    );
    fixture.execute("UPDATE ai_jobs SET status = 'running', next_attempt_at = NULL");
    // No model is chosen yet, but the local server has one.
    fixture.set("ai.enabled", "1");
    fixture.set("ai.triageModel", "");
    let queue = fixture.queue();
    let report = queue.run_next(MAIL_DATE, &cancel).await.expect("run");
    assert!(report.is_some_and(|report| report.annotated));
}

/// Stands in for the helper of Apple's on-device model.
#[cfg(unix)]
fn apple_helper(dir: &std::path::Path) -> Arc<AppleFmSidecar> {
    use std::os::unix::fs::PermissionsExt;
    let path = dir.join("ferripost-fm");
    let script = r#"#!/bin/sh
if [ "$1" = check ]; then echo '{"ok":true,"state":"available"}'; exit 0; fi
while IFS= read -r line; do
  id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9][0-9]*\).*/\1/p')
  echo "{\"id\":$id,\"ok\":true,\"result\":{\"category\":\"personal\",\"priority\":3,\"summary\":\"From Apple\",\"action_items\":[],\"needs_reply\":true,\"addressed_to_me\":true,\"confidence\":0.9}}"
done
"#;
    std::fs::write(&path, script).expect("helper");
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).expect("executable");
    Arc::new(AppleFmSidecar::new(path))
}

#[cfg(unix)]
#[tokio::test]
async fn the_model_of_the_mac_helps_out_while_no_local_server_runs() {
    let fixture = Fixture::new(&[FULL_ANSWER]).await;
    let dir = tempfile::tempdir().expect("folder");
    fixture.set("ai.triageModel", "");
    fixture.execute("UPDATE ai_profiles SET base_url = 'http://127.0.0.1:1/v1'");
    let queue = AiQueue::new(
        Arc::clone(&fixture.db),
        Arc::clone(&fixture.registry),
        Some(apple_helper(dir.path())),
    );
    queue.discover(MAIL_DATE).expect("discover");
    let cancel = CancellationToken::new();
    let report = queue.run_next(MAIL_DATE, &cancel).await.expect("run");
    assert!(report.is_some_and(|report| report.annotated));
    assert!(fixture.sent_to("/chat/completions").is_empty());
    // It stays a stopgap: nothing is chosen for good.
    let model: String = fixture.text("SELECT value FROM settings WHERE key = 'ai.triageModel'");
    assert_eq!(model, "");
}

#[tokio::test]
async fn appointments_are_searched_only_in_mail_that_arrives_later() {
    let event = r#"{"events":[{"title":"Bericht","start":"2026-10-06T14:00","confidence":0.9}]}"#;
    let fixture = Fixture::new(&[FULL_ANSWER, event]).await;
    fixture.execute(
        "INSERT INTO cal_accounts(id,name,server_url,home_url,username,created_at)
           VALUES(1,'Kalender','https://dav.example.invalid','/home','lena',0)",
    );
    let cancel = CancellationToken::new();
    let queue = fixture.queue();
    queue.run_next(MAIL_DATE, &cancel).await.expect("run");
    queue.discover(MAIL_DATE + 1).expect("discover");
    let report = queue.run_next(MAIL_DATE, &cancel).await.expect("run");
    assert!(report.is_some_and(|report| report.annotated && !report.announce));
    assert_eq!(fixture.job(), "events done 0 - -");

    let fixture = Fixture::new(&[FULL_ANSWER]).await;
    fixture.execute(
        "INSERT INTO cal_accounts(id,name,server_url,home_url,username,created_at)
           VALUES(1,'Kalender','https://dav.example.invalid','/home','lena',0)",
    );
    fixture.set("ai.eventsSince", &(MAIL_DATE + 1).to_string());
    let queue = fixture.queue();
    queue.run_next(MAIL_DATE, &cancel).await.expect("run");
    queue.discover(MAIL_DATE + 1).expect("discover");
    assert_eq!(queue.run_next(MAIL_DATE, &cancel).await, Ok(None));
}

#[tokio::test]
async fn rules_with_an_ai_condition_run_after_sorting() {
    let fixture = Fixture::new(&[FULL_ANSWER]).await;
    fixture.use_decision_model("clef-flash");
    fixture.execute(
        r#"INSERT INTO rules(id,name,source_text,rule_json,enabled,needs_ai,created_at)
           VALUES(7,'Berichte','x',
                  '{"match":{"aiCondition":"Is this about a report?"},"actions":{"createTask":true}}',1,1,0)"#,
    );
    let cancel = CancellationToken::new();
    fixture
        .queue()
        .run_next(MAIL_DATE, &cancel)
        .await
        .expect("run");
    assert_eq!(fixture.text::<i64>("SELECT hits FROM rules"), 1);
    assert_eq!(
        fixture.text::<i64>("SELECT count(*) FROM tasks WHERE title = 'Regel: Treffen'"),
        1
    );
}

#[tokio::test]
async fn confirmed_phishing_is_filed_as_spam_only_when_allowed() {
    let phishing = "UPDATE messages SET from_name = 'PayPal', from_addr = 'service@paypa1.com',
         reply_to = '[{\"address\":\"x@elsewhere.example\"}]' WHERE id = 1";
    let cancel = CancellationToken::new();
    for (allowed, known, moved) in [
        (false, false, false),
        (true, false, true),
        (true, true, false),
    ] {
        let fixture = Fixture::new(&[FULL_ANSWER]).await;
        fixture.use_decision_model("clef-flash");
        fixture.execute(phishing);
        fixture.set("security.autoJunk", if allowed { "1" } else { "0" });
        if known {
            fixture.execute(
                "INSERT INTO contact_stats(account_id,addr,sent_count)
                   VALUES(1,'service@paypa1.com',2)",
            );
        }
        let report = fixture
            .queue()
            .run_next(MAIL_DATE, &cancel)
            .await
            .expect("run")
            .expect("job");
        assert_eq!((report.moved, report.announce), (moved, !moved));
        assert_eq!(
            fixture.text::<i64>("SELECT count(*) FROM op_queue"),
            i64::from(moved)
        );
    }
}

#[tokio::test]
async fn a_scan_finds_tasks_in_old_mail_and_leaves_it_where_it_is() {
    let half_a_year_later = MAIL_DATE + 180 * 24 * 3_600_000;
    let fixture = Fixture::new(&[FULL_ANSWER]).await;
    fixture.use_decision_model("clef-flash");
    fixture.set("security.autoJunk", "1");
    fixture.execute(
        "UPDATE messages SET from_name = 'PayPal', from_addr = 'service@paypa1.com',
           reply_to = '[{\"address\":\"x@elsewhere.example\"}]' WHERE id = 1",
    );
    let queue = AiQueue::new(Arc::clone(&fixture.db), Arc::clone(&fixture.registry), None);
    queue.discover(half_a_year_later).expect("discover");
    assert!(!queue.has_work(half_a_year_later).expect("work"), "too old");
    let found = fixture
        .db
        .write_err(|tx| task_scan::start(tx, half_a_year_later))
        .expect("scan");
    assert_eq!(found, 1);
    let report = queue
        .run_next(half_a_year_later, &CancellationToken::new())
        .await
        .expect("run")
        .expect("job");
    assert!(report.annotated && !report.moved && !report.announce);
    assert_eq!(fixture.text::<i64>("SELECT count(*) FROM op_queue"), 0);
}

#[tokio::test]
async fn an_open_mail_can_be_checked_for_phishing_once() {
    let fixture = Fixture::new(&[""]).await;
    fixture.use_decision_model("clef-flash");
    let queue = fixture.queue();
    let cancel = CancellationToken::new();
    assert_eq!(queue.check_threats(1, 5, &cancel).await, Ok(true));
    assert_eq!(
        fixture.text::<String>("SELECT phishing || ' ' || spam FROM mail_threat_checks"),
        "1.6 1.6"
    );
    assert_eq!(queue.check_threats(1, 6, &cancel).await, Ok(false));
    assert_eq!(fixture.sent_to("/systemone").len(), 2);
}

#[tokio::test]
async fn a_model_is_tried_out_with_a_made_up_mail() {
    let cancel = CancellationToken::new();
    let fixture = Fixture::new(&["A work mail.", r#"{"category":"work","priority":4}"#]).await;
    let test = test_model(&fixture.registry, &fixture.profile, "qwen3:4b", &cancel).await;
    assert_eq!(test.problem, None);
    assert_eq!(
        (test.attempts, test.cost_usd),
        (2, None),
        "the second try passes"
    );

    let requests = fixture.requests.lock().expect("requests");
    let asked: Vec<Value> = requests
        .iter()
        .filter(|request| request.path.ends_with("/chat/completions"))
        .map(|request| serde_json::from_str(&request.body).expect("JSON"))
        .collect();
    assert_eq!(asked.len(), 2);
    assert_eq!(asked[0]["response_format"]["type"], "json_object");
    let mail = asked[0]["messages"][1]["content"].as_str().expect("text");
    assert!(mail.contains("anna@example.org"), "never a real mail");
}

#[tokio::test]
async fn a_failed_model_test_keeps_the_answer() {
    let cancel = CancellationToken::new();
    let fixture = Fixture::new(&["A work mail."]).await;
    let test = test_model(&fixture.registry, &fixture.profile, "qwen3:4b", &cancel).await;
    assert_eq!(test.problem, Some(ModelProblem::NoJson));
    assert_eq!((test.attempts, test.excerpt.as_str()), (2, "A work mail."));
}

#[tokio::test]
async fn a_model_test_never_asks_a_blocked_provider() {
    let cancel = CancellationToken::new();
    let fixture = Fixture::new(&[]).await;
    let test = async |id: &str| {
        test_model(&fixture.registry, id, "a/b", &cancel)
            .await
            .problem
    };
    assert_eq!(test("gone").await, Some(ModelProblem::NoProvider));
    assert_eq!(test("openrouter").await, Some(ModelProblem::NoKey));
    fixture.registry.set_local_only(true);
    assert_eq!(test("openrouter").await, Some(ModelProblem::LocalOnly));
    let decided = test_decision_model(&fixture.registry, "openrouter", "a/b", &cancel).await;
    assert_eq!(decided, Err(ModelProblem::LocalOnly));
}

#[tokio::test]
async fn a_decision_model_is_tried_out_with_a_made_up_invoice() {
    let cancel = CancellationToken::new();
    let fixture = Fixture::new(&[]).await;
    let (registry, profile) = (&fixture.registry, &fixture.profile);
    let test = test_decision_model(registry, profile, "clef-flash", &cancel)
        .await
        .expect("it answers");
    assert_eq!((test.invoice, test.urgency), (0.8, Some(1.6)));
    let refused = test_decision_model(registry, profile, "not-a-decision-model", &cancel).await;
    assert!(matches!(refused, Err(ModelProblem::Request(_))));
}

/// A WAV file in which somebody speaks, or nobody.
fn wav(sample: i16) -> Vec<u8> {
    let mut wav = b"RIFF\0\0\0\0WAVE".to_vec();
    wav.resize(44, 0);
    wav.extend(sample.to_le_bytes().repeat(200));
    wav
}

#[tokio::test]
async fn dictation_goes_to_the_chosen_server() {
    use ferripost_ai::dictation::{DictationProblem, Writer, transcribe, writer};
    let fixture = Fixture::new(&[" Hallo Lena "]).await;
    let cancel = CancellationToken::new();
    let chosen = || writer(&fixture.registry).expect("setting");
    assert_eq!(chosen(), Writer::Apple);
    fixture.set("ai.sttProfile", "local");
    assert_eq!(chosen(), Writer::Model);
    fixture.set("ai.sttProfile", &fixture.profile);
    assert_eq!(chosen(), Writer::Provider);

    let words = transcribe(&fixture.registry, &wav(9000), &cancel).await;
    assert!(matches!(
        words,
        Err(DictationProblem::Blocked(BlockReason::NoModel))
    ));
    fixture.set("ai.sttModel", "whisper-1");
    // Dictation is not Ferris, it works without.
    fixture.set("ai.enabled", "0");
    let words = transcribe(&fixture.registry, &wav(9000), &cancel).await;
    assert_eq!(words.expect("words"), "Hallo Lena");
    // A muted microphone asks nobody.
    let words = transcribe(&fixture.registry, &wav(0), &cancel).await;
    assert!(matches!(words, Err(DictationProblem::NothingHeard)));

    let requests = fixture.requests.lock().expect("requests");
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].path, "/v1/audio/transcriptions");
    let form = requests[0].header("content-type").expect("content type");
    assert!(form.starts_with("multipart/form-data"), "{form}");
    assert!(requests[0].body.contains("whisper-1"));
    assert!(requests[0].body.contains("RIFF"));
}

#[tokio::test]
async fn dictation_says_what_went_wrong() {
    use ferripost_ai::dictation::{DictationProblem, transcribe};
    let cancel = CancellationToken::new();
    for (model, answer, silent) in [
        ("whisper-1", "[EMPTY]", true),
        ("whisper-1", "  ", true),
        ("deaf-model", "Hallo", false),
    ] {
        let fixture = Fixture::new(&[answer]).await;
        fixture.set("ai.sttProfile", &fixture.profile);
        fixture.set("ai.sttModel", model);
        let problem = transcribe(&fixture.registry, &wav(9000), &cancel)
            .await
            .expect_err(answer);
        assert_eq!(
            matches!(problem, DictationProblem::NothingHeard),
            silent,
            "{answer}: {problem:?}"
        );
    }
}
