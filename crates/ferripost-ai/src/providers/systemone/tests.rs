use super::*;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

#[test]
fn ollama_root_strips_v1() {
    assert_eq!(
        ollama_root("http://127.0.0.1:11434/v1"),
        "http://127.0.0.1:11434"
    );
    assert_eq!(
        ollama_root("http://127.0.0.1:11434/v1/"),
        "http://127.0.0.1:11434"
    );
    assert_eq!(
        ollama_root("http://127.0.0.1:11434"),
        "http://127.0.0.1:11434"
    );
    assert_eq!(
        ollama_root("https://example.com/api/v1"),
        "https://example.com/api"
    );
}

#[test]
fn cut_text_is_utf8_byte_safe() {
    // 40 KiB of multi-byte characters must not split a code point.
    let text = "ä".repeat(30_000); // 60_000 bytes
    let cut = cut_text(&text, MAX_STATE_BYTES);
    assert!(cut.len() <= MAX_STATE_BYTES);
    assert!(cut.ends_with(TRUNCATION_MARKER));
    assert!(cut.is_char_boundary(cut.len() - TRUNCATION_MARKER.len()));
    // Short text passes through unchanged.
    assert_eq!(cut_text("short", 100), "short");
    // Emoji (4-byte) at the boundary.
    let emoji = "a".repeat(100) + "😀" + &"b".repeat(100);
    let cut = cut_text(&emoji, 102);
    assert!(cut.len() <= 102);
    assert!(std::str::from_utf8(cut.as_bytes()).is_ok());
}

#[test]
fn fit_state_respects_body_limit() {
    let build = |state: &str| {
        json!({"model": "m", "state": state, "questions": {"q": {"type": "noul", "instructions": "i"}}})
                .to_string()
    };
    // Huge state with heavy JSON escaping (quotes inflate).
    let state = "\"\\\n".repeat(30_000);
    let (fitted, truncated) = fit_state(&state, build, MAX_BODY_BYTES);
    assert!(truncated);
    assert!(build(&fitted).len() <= MAX_BODY_BYTES);
    // Small state is untouched.
    let (fitted, truncated) = fit_state("kurz", build, MAX_BODY_BYTES);
    assert!(!truncated);
    assert_eq!(fitted, "kurz");
}

#[test]
fn question_validation() {
    let bad = Question::Choice {
        instructions: "x".to_owned(),
        criteria: BTreeMap::new(),
    };
    assert!(bad.validate().is_err());
    let good = Question::Choice {
        instructions: "x".to_owned(),
        criteria: [
            ("a".to_owned(), "A".to_owned()),
            ("b".to_owned(), "B".to_owned()),
        ]
        .into_iter()
        .collect(),
    };
    assert!(good.validate().is_ok());
    let empty_instructions = Question::Noul {
        instructions: "  ".to_owned(),
        criteria: None,
    };
    assert!(empty_instructions.validate().is_err());
}

#[test]
fn answer_parsing_validates_ranges() {
    let choice = json!({
        "type": "choice", "choice": "a",
        "probabilities": {"a": 0.7, "b": 0.3}, "confidence": 0.8
    });
    let Answer::Choice {
        choice: c,
        confidence,
        ..
    } = parse_answer(&choice).expect("choice answer")
    else {
        panic!("wrong variant");
    };
    assert_eq!(c, "a");
    assert!((confidence - 0.8).abs() < 1e-12);
    // Probability out of range is rejected.
    let bad = json!({
        "type": "choice", "choice": "a",
        "probabilities": {"a": 1.5}, "confidence": 0.8
    });
    assert!(parse_answer(&bad).is_none());
    // Noul out of range is rejected.
    let bad_noul = json!({"type": "noul", "noul": 2.0});
    assert!(parse_answer(&bad_noul).is_none());
    let noul = json!({"type": "noul", "noul": 0.6});
    assert_eq!(parse_answer(&noul).expect("noul").noul_value(), 0.6);
    // Score above 25 is rejected.
    let bad_score = json!({
        "type": "score", "score": 26.0, "probabilities": {}, "confidence": 0.5
    });
    assert!(parse_answer(&bad_score).is_none());
}

#[test]
fn non_loopback_http_root_is_rejected() {
    let gate = || crate::providers::LocalOnlyGate::new(Arc::new(AtomicBool::new(false)));
    let result = SystemOneClient::new("http://192.168.1.5:11434", None, "clef", gate(), false);
    assert!(matches!(result, Err(ProviderError::PolicyDenied(_))));
    let ok = SystemOneClient::new("http://127.0.0.1:11434/v1", None, "clef", gate(), false);
    assert!(ok.is_ok());
}

#[tokio::test]
async fn decide_rejects_empty_and_too_many_questions() {
    let gate = crate::providers::LocalOnlyGate::new(Arc::new(AtomicBool::new(false)));
    let client =
        SystemOneClient::new("http://127.0.0.1:11434", None, "clef", gate, false).expect("client");
    let cancel = CancellationToken::new();
    let ctx = DispatchContext::plain(ferripost_core::TargetLocality::Local);
    let empty: BTreeMap<String, Question> = BTreeMap::new();
    let result = client.decide("state", &empty, ctx, &cancel).await;
    assert!(matches!(result, Err(ProviderError::InvalidRequest(_))));
    let too_many: BTreeMap<String, Question> = (0..65)
        .map(|i| {
            (
                format!("q{i}"),
                Question::Noul {
                    instructions: "i".to_owned(),
                    criteria: None,
                },
            )
        })
        .collect();
    let result = client.decide("state", &too_many, ctx, &cancel).await;
    assert!(matches!(result, Err(ProviderError::InvalidRequest(_))));
    // Empty state is rejected before any network I/O.
    let one: BTreeMap<String, Question> = [(
        "q".to_owned(),
        Question::Noul {
            instructions: "i".to_owned(),
            criteria: None,
        },
    )]
    .into_iter()
    .collect();
    let result = client.decide("   ", &one, ctx, &cancel).await;
    assert!(matches!(result, Err(ProviderError::InvalidRequest(_))));
}

#[test]
fn http_error_mapping() {
    let e = map_systemone_http_error(404, "{\"error\":\"model not found\"}");
    assert_eq!(e.status(), Some(404));
    let e = map_systemone_http_error(400, "{\"error\":\"context length exceeded\"}");
    assert!(e.to_string().contains("context window"));
    let e = map_systemone_http_error(400, "{\"error\":\"not supported\"}");
    assert!(e.to_string().contains("not a decision model"));
    let e = map_systemone_http_error(500, "boom");
    assert_eq!(e.status(), Some(500));
}

#[test]
fn noul_of_helpers() {
    let answers: BTreeMap<String, Answer> = [("q".to_owned(), Answer::Noul { noul: 0.6 })]
        .into_iter()
        .collect();
    assert_eq!(noul_of(&answers, "q"), 0.6);
    assert_eq!(noul_of(&answers, "missing"), 0.0);
    assert!(choice_of(&answers, "q").is_none());
    assert!(score_of(&answers, "q").is_none());
}

#[test]
fn duration_constant_is_60s() {
    assert_eq!(COMPLETION_TIMEOUT, std::time::Duration::from_secs(60));
}
