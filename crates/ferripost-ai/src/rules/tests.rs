use super::*;

fn facts() -> MessageFacts {
    MessageFacts {
        from_addr: Some("news@shop.example.com".to_owned()),
        from_name: Some("Shop News".to_owned()),
        subject: Some("Ihre wöchentliche Übersicht".to_owned()),
        list_unsubscribe: true,
        category: Some("newsletter".to_owned()),
        priority: Some(2),
        account_id: 1,
        folder_id: 10,
        uid: 42,
    }
}

#[test]
fn parse_rule_json_shape() {
    let json = r#"{
            "match": {"fromContains": ["shop"], "listUnsubscribe": true},
            "actions": {"archive": true, "markRead": true, "setCategory": "newsletter"}
        }"#;
    let rule = RuleDefinition::parse(json).expect("parse");
    assert!(!rule.needs_ai());
    assert!(rule.has_deterministic_criteria());
    assert!(rule.actions.archive);
    assert_eq!(rule.actions.set_category.as_deref(), Some("newsletter"));

    // Broken JSON is inert.
    assert!(RuleDefinition::parse("not json").is_none());
    // Empty match is inert.
    assert!(RuleDefinition::parse(r#"{"match": {}, "actions": {"flag": true}}"#).is_none());
    // Empty actions are inert.
    assert!(
        RuleDefinition::parse(r#"{"match": {"listUnsubscribe": true}, "actions": {}}"#).is_none()
    );
    // Invalid category violates the CHECK constraint: inert.
    assert!(
        RuleDefinition::parse(r#"{"match": {"category": ["bogus"]}, "actions": {"flag": true}}"#)
            .is_none()
    );
}

#[test]
fn needs_ai_detection() {
    let ai = RuleDefinition::parse(
        r#"{"match": {"aiCondition": "Is this an invoice?"}, "actions": {"flag": true}}"#,
    )
    .expect("parse");
    assert!(ai.needs_ai());
    let category =
        RuleDefinition::parse(r#"{"match": {"category": ["work"]}, "actions": {"flag": true}}"#)
            .expect("parse");
    assert!(category.needs_ai());
    let deterministic = RuleDefinition::parse(
        r#"{"match": {"subjectContains": ["offer"]}, "actions": {"flag": true}}"#,
    )
    .expect("parse");
    assert!(!deterministic.needs_ai());
}

#[test]
fn deterministic_matching() {
    let rule = RuleDefinition::parse(
        r#"{"match": {"fromDomain": ["example.com"], "subjectContains": ["übersicht"]},
                "actions": {"archive": true}}"#,
    )
    .expect("parse");
    assert!(matches(&rule, &facts(), false));
    let mut other = facts();
    other.from_addr = Some("news@other.invalid".to_owned());
    assert!(!matches(&rule, &other, false));
    let mut other = facts();
    other.subject = Some("Something else".to_owned());
    assert!(!matches(&rule, &other, false));
}

#[test]
fn list_unsubscribe_and_priority_matching() {
    let rule = RuleDefinition::parse(
        r#"{"match": {"listUnsubscribe": true, "minPriority": 1, "maxPriority": 3},
                "actions": {"markRead": true}}"#,
    )
    .expect("parse");
    assert!(matches(&rule, &facts(), false));
    let mut no_unsub = facts();
    no_unsub.list_unsubscribe = false;
    assert!(!matches(&rule, &no_unsub, false));
    let mut high = facts();
    high.priority = Some(5);
    assert!(!matches(&rule, &high, false));
}

#[test]
fn ai_condition_threshold() {
    let rule = RuleDefinition::parse(
        r#"{"match": {"aiCondition": "Is this an invoice?"}, "actions": {"flag": true}}"#,
    )
    .expect("parse");
    // Below threshold: no match.
    assert!(!matches(&rule, &facts(), false));
    // At/above threshold: match.
    assert!(matches(&rule, &facts(), true));
}

/// File-backed fixture with one message + annotation.
struct Fixture {
    _dir: tempfile::TempDir,
    db: Arc<DbHandle>,
    message: i64,
}

impl Fixture {
    fn new() -> Self {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("test.db");
        let db = Arc::new(DbHandle::open(&path, Default::default()).expect("db"));
        let message = db
                .write(|tx| {
                    tx.execute(
                        "INSERT INTO accounts(account_name,email,provider,credential_type,imap_host,imap_port,smtp_host,smtp_port,created_at)
                         VALUES('a','me@example.invalid','imap','password','localhost',993,'localhost',465,0)",
                        [],
                    )?;
                    tx.execute(
                        "INSERT INTO folders(account_id,path,special_use) VALUES(1,'INBOX','\\Inbox')",
                        [],
                    )?;
                    tx.execute(
                        "INSERT INTO folders(account_id,path,special_use) VALUES(1,'Archive','\\Archive')",
                        [],
                    )?;
                    let message: i64 = tx.query_row(
                        "INSERT INTO messages(account_id,folder_id,uid,thread_key,subject,from_addr,from_name,list_unsubscribe)
                         VALUES(1,1,1,'t1','Wochenübersicht','news@shop.example.com','Shop News',1) RETURNING id",
                        [],
                        |r| r.get(0),
                    )?;
                    tx.execute(
                        "INSERT INTO ai_annotations(message_id,category,priority,prompt_version,created_at)
                         VALUES(?1,'newsletter',2,1,0)",
                        params![message],
                    )?;
                    Ok(message)
                })
                .expect("seed");
        Self {
            _dir: dir,
            db,
            message,
        }
    }

    fn add_rule(&self, name: &str, rule_json: &str, needs_ai: bool) -> i64 {
        self.db
            .write(|tx| {
                rules_followups::insert_rule(tx, name, None, name, rule_json, needs_ai).map_err(
                    |e| match e {
                        ferripost_db::DbError::Sql(inner) => inner,
                        _ => rusqlite::Error::InvalidQuery,
                    },
                )
            })
            .expect("rule")
    }
}

#[test]
fn ingest_phase_applies_deterministic_rules_with_actions() {
    let fixture = Fixture::new();
    fixture.add_rule(
        "Newsletters archivieren",
        r#"{"match": {"fromDomain": ["example.com"], "listUnsubscribe": true},
                "actions": {"archive": true, "markRead": true, "flag": true,
                            "setCategory": "promotions", "createTask": true}}"#,
        false,
    );
    let engine = RulesEngine::new(Arc::clone(&fixture.db));
    let message = MessageId::try_from(fixture.message).expect("id");
    let applied = engine.apply_ingest_with_actions(message).expect("apply");
    assert_eq!(applied, 1);

    fixture
        .db
        .read(|conn| {
            // P0 #06: mailbox-identity actions are enqueued as op_queue ops,
            // NOT applied as direct messages table mutations. The local
            // (folder_id, uid) pair is untouched.
            let (folder_id, seen, flagged): (i64, i64, i64) = conn.query_row(
                "SELECT folder_id, seen, flagged FROM messages WHERE id = ?1",
                params![fixture.message],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )?;
            assert_eq!(folder_id, 1, "folder_id must NOT be fabricated locally");
            assert_eq!(seen, 0, "seen must NOT be set locally");
            assert_eq!(flagged, 0, "flagged must NOT be set locally");

            // The ops are in the queue: one setFlags (flag+read) + one move.
            let ops: Vec<(String, String)> = conn
                .prepare("SELECT kind, payload_json FROM op_queue ORDER BY id")?
                .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            assert_eq!(ops.len(), 2, "expected setFlags + move ops, got {ops:?}");
            assert_eq!(ops[0].0, "setFlags");
            assert!(ops[0].1.contains("\\Flagged"));
            assert!(ops[0].1.contains("\\Seen"));
            assert_eq!(ops[1].0, "move");
            assert!(ops[1].1.contains("\\Archive"));

            let override_category: Option<String> = conn.query_row(
                "SELECT user_override_category FROM ai_annotations WHERE message_id = ?1",
                params![fixture.message],
                |r| r.get(0),
            )?;
            assert_eq!(override_category.as_deref(), Some("promotions"));
            let task_count: i64 = conn.query_row(
                "SELECT count(*) FROM tasks WHERE source_kind = 'mail' AND source_id = ?1",
                params![fixture.message],
                |r| r.get(0),
            )?;
            assert_eq!(task_count, 1);
            let hits: i64 = conn.query_row("SELECT hits FROM rules", [], |r| r.get(0))?;
            assert_eq!(hits, 1);
            Ok(())
        })
        .expect("assert");
}

#[test]
fn ingest_phase_skips_ai_rules() {
    let fixture = Fixture::new();
    fixture.add_rule(
        "AI-Regel",
        r#"{"match": {"aiCondition": "Is this an invoice?"}, "actions": {"flag": true}}"#,
        true,
    );
    let engine = RulesEngine::new(Arc::clone(&fixture.db));
    let message = MessageId::try_from(fixture.message).expect("id");
    assert_eq!(engine.apply_ingest_with_actions(message).expect("apply"), 0);
}

#[test]
fn post_triage_phase_applies_ai_rules_at_threshold() {
    let fixture = Fixture::new();
    let rule_id = fixture.add_rule(
        "AI-Regel",
        r#"{"match": {"aiCondition": "Is this an invoice?"}, "actions": {"flag": true}}"#,
        true,
    );
    let engine = RulesEngine::new(Arc::clone(&fixture.db));
    let message = MessageId::try_from(fixture.message).expect("id");

    // The question is built for the rule (deterministic prefilter passes:
    // no other criteria).
    let questions = engine.ai_condition_questions(message).expect("questions");
    assert_eq!(questions.len(), 1);
    assert_eq!(questions[0].0, rule_id);

    // Below threshold: no match.
    let mut scores = std::collections::HashMap::new();
    scores.insert(rule_id, 0.5);
    assert_eq!(
        engine.apply_post_triage(message, &scores).expect("apply"),
        0
    );
    // At threshold 0.6: match, flag enqueued as op.
    scores.insert(rule_id, 0.6);
    assert_eq!(
        engine.apply_post_triage(message, &scores).expect("apply"),
        1
    );
    fixture
        .db
        .read(|conn| {
            // P0 #06: flag is enqueued as a setFlags op, not a direct update.
            let flagged: i64 = conn.query_row(
                "SELECT flagged FROM messages WHERE id = ?1",
                params![fixture.message],
                |r| r.get(0),
            )?;
            assert_eq!(flagged, 0, "flagged must NOT be set locally");
            let op_count: i64 = conn.query_row(
                "SELECT count(*) FROM op_queue WHERE kind = 'setFlags'",
                [],
                |r| r.get(0),
            )?;
            assert_eq!(op_count, 1, "setFlags op must be enqueued");
            Ok(())
        })
        .expect("assert");
    // Without a score the rule never matches.
    let rule_id2 = fixture.add_rule(
        "Zweite AI-Regel",
        r#"{"match": {"aiCondition": "Anything?"}, "actions": {"markRead": true}}"#,
        true,
    );
    let _ = rule_id2;
    let mut scores = std::collections::HashMap::new();
    scores.insert(rule_id, 0.9);
    // Only the scored rule matches; the unscored one is skipped.
    assert_eq!(
        engine.apply_post_triage(message, &scores).expect("apply"),
        1
    );
}

#[test]
fn post_triage_category_rules_use_annotation() {
    let fixture = Fixture::new();
    fixture.add_rule(
        "Newsletter-Regel",
        r#"{"match": {"category": ["newsletter"], "maxPriority": 3},
                "actions": {"markRead": true}}"#,
        true,
    );
    let engine = RulesEngine::new(Arc::clone(&fixture.db));
    let message = MessageId::try_from(fixture.message).expect("id");
    let applied = engine
        .apply_post_triage(message, &std::collections::HashMap::new())
        .expect("apply");
    assert_eq!(applied, 1);
}

#[test]
fn rules_service_trait_runs_ingest() {
    let fixture = Fixture::new();
    fixture.add_rule(
        "Flag-Regel",
        r#"{"match": {"subjectContains": ["übersicht"]}, "actions": {"flag": true}}"#,
        false,
    );
    let engine = RulesEngine::new(Arc::clone(&fixture.db));
    let message = MessageId::try_from(fixture.message).expect("id");
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime");
    runtime.block_on(async {
        crate::RulesService::apply(&engine, message)
            .await
            .expect("apply");
    });
    fixture
        .db
        .read(|conn| {
            let flagged: i64 = conn.query_row(
                "SELECT flagged FROM messages WHERE id = ?1",
                params![fixture.message],
                |r| r.get(0),
            )?;
            assert_eq!(flagged, 0, "flagged must NOT be set locally (P0 #06)");
            let op_count: i64 = conn.query_row(
                "SELECT count(*) FROM op_queue WHERE kind = 'setFlags'",
                [],
                |r| r.get(0),
            )?;
            assert_eq!(op_count, 1, "setFlags op must be enqueued");
            Ok(())
        })
        .expect("assert");
}

#[test]
fn drafted_rules_use_the_keys_that_the_engine_reads() {
    let prompt = draft_prompt(OutputLanguage::English, true);
    let start = prompt.find('{').expect("example");
    let example: serde_json::Value =
        serde_json::from_str(crate::triage::extract_json_slice(&prompt[start..]).expect("json"))
            .expect("valid example");
    let draft = parse_draft(&example).expect("rule");
    let found = &draft.definition.match_;
    assert_eq!(found.from_domain, ["example.com"]);
    assert_eq!(found.list_unsubscribe, Some(true));
    assert_eq!(found.max_priority, Some(5));
    assert!(draft.definition.actions.create_task);

    let mut unknown = example;
    unknown["rule"]["actions"]["setCategory"] = "important".into();
    assert!(parse_draft(&unknown).is_err());
}
