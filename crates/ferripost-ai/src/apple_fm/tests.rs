use super::*;
use std::os::unix::fs::PermissionsExt;

/// Writes a mock `ferripost-fm` shell script into a fresh tempdir and
/// returns (dir, binary path). The script implements the real NDJSON
/// protocol and counts its invocations in `counter` next to itself.
fn mock_helper(script_body: &str) -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("ferripost-fm");
    let full = format!("#!/bin/sh\n{script_body}");
    std::fs::write(&path, full).expect("write mock");
    let mut perms = std::fs::metadata(&path).expect("meta").permissions();
    perms.set_mode(0o755);
    std::fs::set_permissions(&path, perms).expect("chmod");
    (dir, path)
}

const MOCK: &str = r#"
counter="$(dirname "$0")/counter"
echo x >> "$counter"
mode="$1"
case "$mode" in
  check) echo '{"ok":true,"state":"available"}' ;;
  stt-check) echo '{"ok":true,"state":"available","engine":"speech-analyzer"}' ;;
  stt-install) echo '{"ok":true,"state":"available","engine":"speech-analyzer"}' ;;
  transcribe)
    stat -f '%Lp' "$2" > "$(dirname "$0")/wav_perms" 2>/dev/null || stat -c '%a' "$2" > "$(dirname "$0")/wav_perms"
    echo "$2" > "$(dirname "$0")/wav_path"
    echo '{"ok":true,"text":"mock transcript","engine":"speech-analyzer"}' ;;
  serve)
    while IFS= read -r line; do
      id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9][0-9]*\).*/\1/p')
      case "$line" in
        *HANG*) sleep 30 ;;
        *BIGLINE*) printf '{"id":%s,"ok":true,"result":"%s"}\n' "$id" "$(head -c 2000000 /dev/zero | tr '\0' 'x')" ;;
        *'"mode":"gate"'*) echo "{\"id\":$id,\"ok\":true,\"result\":{\"is_personal_request\":true,\"reason\":\"mock\"}}" ;;
        *GUARDRAIL*) echo "{\"id\":$id,\"ok\":false,\"error\":\"guardrail refusal\"}" ;;
        *) echo "{\"id\":$id,\"ok\":true,\"result\":{\"category\":\"personal\",\"priority\":3,\"summary\":\"mock summary\",\"action_items\":[],\"needs_reply\":true,\"addressed_to_me\":true,\"confidence\":0.9}}" ;;
      esac
    done
    # stdin EOF: exit gracefully with code 0
    exit 0
    ;;
esac
"#;

fn counter(path: &Path) -> usize {
    std::fs::read_to_string(path.parent().expect("parent").join("counter"))
        .map(|s| s.lines().count())
        .unwrap_or(0)
}

/// Safe liveness check via `kill -0` (no unsafe libc).
fn process_alive(pid: u32) -> bool {
    std::process::Command::new("kill")
        .arg("-0")
        .arg(pid.to_string())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

#[tokio::test]
async fn check_is_cached_for_60s() {
    let (_dir, binary) = mock_helper(MOCK);
    let sidecar = AppleFmSidecar::new(binary.clone());
    let first = sidecar.check().await;
    assert_eq!(first.state, AppleFmState::Available);
    let second = sidecar.check().await;
    assert_eq!(second.state, AppleFmState::Available);
    // Two checks, one process invocation (60 s cache).
    assert_eq!(counter(&binary), 1);
    // Forced refetch bypasses the cache.
    let _ = sidecar.check_cached(true).await;
    assert_eq!(counter(&binary), 2);
}

#[tokio::test]
async fn missing_helper_reports_helper_missing() {
    let dir = tempfile::tempdir().expect("tempdir");
    let sidecar = AppleFmSidecar::new(dir.path().join("no-such-binary"));
    let status = sidecar.check().await;
    assert_eq!(status.state, AppleFmState::HelperMissing);
}

#[tokio::test]
async fn serve_protocol_gate_and_triage() {
    let (_dir, binary) = mock_helper(MOCK);
    let sidecar = AppleFmSidecar::new(binary);
    let cancel = CancellationToken::new();
    let gate = sidecar
        .gate_question(Lane::Foreground, "instr", "is this personal?", &cancel)
        .await
        .expect("gate");
    assert!(gate);
    let triage = sidecar
        .triage(Lane::Background, "instr", "classify this mail", &cancel)
        .await
        .expect("triage");
    assert_eq!(triage["category"], "personal");
    assert_eq!(triage["summary"], "mock summary");
    sidecar.shutdown().await;
}

#[tokio::test]
async fn clean_shutdown_exits_gracefully_on_stdin_eof() {
    let (_dir, binary) = mock_helper(MOCK);
    let sidecar = AppleFmSidecar::new(binary);
    let cancel = CancellationToken::new();
    let _ = sidecar
        .triage(Lane::Foreground, "instr", "hello", &cancel)
        .await
        .expect("triage");
    // shutdown() closes stdin: the mock's read loop hits EOF and exits 0
    // within the grace window — no SIGKILL needed, no orphan.
    sidecar.shutdown().await;
    // The serve connection is gone; a new request spawns a fresh helper.
    let _ = sidecar
        .triage(Lane::Foreground, "instr", "again", &cancel)
        .await
        .expect("triage after shutdown");
    sidecar.shutdown().await;
}

#[tokio::test]
async fn drop_kills_the_helper_so_no_orphan_lingers() {
    let (_dir, binary) = mock_helper(MOCK);
    let sidecar = AppleFmSidecar::new(binary);
    let cancel = CancellationToken::new();
    let _ = sidecar
        .triage(Lane::Foreground, "instr", "hello", &cancel)
        .await
        .expect("triage");
    let child_pid = {
        let guard = sidecar.serve.lock().await;
        guard.as_ref().and_then(|c| c.child.id())
    };
    drop(sidecar);
    // The Drop backstop closed stdin and reaped the child.
    if let Some(pid) = child_pid {
        let alive = process_alive(pid);
        assert!(!alive, "helper process {pid} must not linger after drop");
    }
}

#[tokio::test]
async fn request_timeout_kills_stuck_helper() {
    let (_dir, binary) = mock_helper(MOCK);
    let sidecar = AppleFmSidecar::new(binary).with_request_timeout(Duration::from_millis(300));
    let cancel = CancellationToken::new();
    let result = sidecar
        .triage(Lane::Foreground, "instr", "HANG please", &cancel)
        .await;
    assert!(matches!(result, Err(AppleFmError::Timeout)));
    // The stuck process was killed; the next request gets a fresh helper.
    let result = sidecar
        .triage(Lane::Foreground, "instr", "hello", &cancel)
        .await;
    assert!(result.is_ok());
    sidecar.shutdown().await;
}

#[tokio::test]
async fn oversized_helper_line_is_rejected() {
    let (_dir, binary) = mock_helper(MOCK);
    let sidecar = AppleFmSidecar::new(binary);
    let cancel = CancellationToken::new();
    let result = sidecar
        .triage(Lane::Foreground, "instr", "BIGLINE", &cancel)
        .await;
    assert!(matches!(result, Err(AppleFmError::Protocol(_))));
    sidecar.shutdown().await;
}

#[tokio::test]
async fn guardrail_refusal_has_its_own_error() {
    let (_dir, binary) = mock_helper(MOCK);
    let sidecar = AppleFmSidecar::new(binary);
    let cancel = CancellationToken::new();
    let result = sidecar
        .triage(Lane::Foreground, "instr", "GUARDRAIL", &cancel)
        .await;
    assert!(matches!(result, Err(AppleFmError::Guardrail(_))));
    sidecar.shutdown().await;
}

#[test]
fn gate_outcome_is_conservative() {
    // Guardrail refusals and context overflows count as "no".
    assert!(!gate_outcome(Err(AppleFmError::Guardrail("refusal".to_owned()))).expect("gate"));
    assert!(
        !gate_outcome(Err(AppleFmError::Helper(
            "context length exceeded".to_owned()
        )))
        .expect("gate")
    );
    assert!(gate_outcome(Ok(json!({"is_personal_request": true}))).expect("gate"));
    assert!(!gate_outcome(Ok(json!({"is_personal_request": false}))).expect("gate"));
    // Other errors propagate.
    assert!(gate_outcome(Err(AppleFmError::Timeout)).is_err());
}

#[tokio::test]
async fn stt_check_is_cached_and_transcribe_uses_0600_temp_wav() {
    let (_dir, binary) = mock_helper(MOCK);
    let sidecar = AppleFmSidecar::new(binary.clone());
    let first = sidecar.stt_check("de-DE").await.expect("stt-check");
    assert_eq!(first.state, "available");
    let _ = sidecar.stt_check("de-DE").await.expect("stt-check cached");
    // One stt-check invocation for two calls (60 s cache).
    assert_eq!(counter(&binary), 1);

    let text = sidecar
        .transcribe(b"RIFF....WAVEfmt mock", "de-DE")
        .await
        .expect("transcribe");
    assert_eq!(text, "mock transcript");
    // The temp WAV was 0o600…
    let perms = std::fs::read_to_string(binary.parent().expect("parent").join("wav_perms"))
        .expect("wav_perms")
        .trim()
        .to_owned();
    assert_eq!(perms, "600");
    // …and unlinked after the call.
    let wav_path = std::fs::read_to_string(binary.parent().expect("parent").join("wav_path"))
        .expect("wav_path");
    assert!(!Path::new(wav_path.trim()).exists());
}

#[test]
fn speech_locale_mapping() {
    assert_eq!(apple_speech_locale(Some("de")), "de-DE");
    assert_eq!(apple_speech_locale(Some("de-CH")), "de-DE");
    assert_eq!(apple_speech_locale(Some("en")), "en-US");
    assert_eq!(apple_speech_locale(Some("en-GB")), "en-GB");
    assert_eq!(apple_speech_locale(Some("fr-FR")), "fr-FR");
    assert_eq!(apple_speech_locale(None), "en-US");
    assert_eq!(apple_speech_locale(Some("auto")), "en-US");
}

#[tokio::test]
async fn apple_fm_client_trait_available() {
    let (_dir, binary) = mock_helper(MOCK);
    let sidecar = AppleFmSidecar::new(binary);
    let available = crate::AppleFmClient::available(&sidecar)
        .await
        .expect("available");
    assert!(available);
    let text = crate::AiProvider::complete(&sidecar, "hello".to_owned())
        .await
        .expect("complete");
    assert_eq!(text, "mock summary");
    sidecar.shutdown().await;
}

// --- P1 #27 regression tests ------------------------------------------------

/// P1 #27: cancellation mid-response must retire and reap the poisoned
/// child; the NEXT request spawns a clean helper and succeeds.
#[tokio::test]
async fn mid_response_cancellation_recovers_on_next_request() {
    let (_dir, binary) = mock_helper(MOCK);
    let sidecar = AppleFmSidecar::new(binary.clone()).with_request_timeout(Duration::from_secs(30));
    let cancel = CancellationToken::new();

    // Start a request that HANGs (mock sleeps 30 s before responding).
    let sidecar = Arc::new(sidecar);
    let s2 = Arc::clone(&sidecar);
    let c2 = cancel.clone();
    let handle = tokio::spawn(async move {
        s2.triage(Lane::Foreground, "instr", "HANG please", &c2)
            .await
    });
    // Let the request reach the helper, then cancel mid-response.
    tokio::time::sleep(Duration::from_millis(200)).await;
    cancel.cancel();
    let result = handle.await.expect("join");
    assert!(result.is_err(), "cancelled request must fail");

    // The poisoned child was reaped. The next request spawns a clean helper.
    let cancel2 = CancellationToken::new();
    let result = sidecar
        .triage(Lane::Foreground, "instr", "hello", &cancel2)
        .await;
    assert!(
        result.is_ok(),
        "next request after cancellation must succeed"
    );
    sidecar.shutdown().await;
}

/// P1 #27: a malformed/oversized helper line poisons the connection; the
/// next request must get a clean helper (not reuse the poisoned one).
#[tokio::test]
async fn poisoned_connection_recovers_on_next_request() {
    let (_dir, binary) = mock_helper(MOCK);
    let sidecar = AppleFmSidecar::new(binary);
    let cancel = CancellationToken::new();

    // BIGLINE triggers an oversized line → Protocol error → connection killed.
    let result = sidecar
        .triage(Lane::Foreground, "instr", "BIGLINE", &cancel)
        .await;
    assert!(matches!(result, Err(AppleFmError::Protocol(_))));

    // The poisoned connection was retired. Next request spawns a clean helper.
    let result = sidecar
        .triage(Lane::Foreground, "instr", "hello", &cancel)
        .await;
    assert!(
        result.is_ok(),
        "next request after protocol error must succeed on a clean helper"
    );
    sidecar.shutdown().await;
}

/// P1 #27: the speech availability cache is keyed by locale. Alternating
/// de-DE / en-US within 60 s must produce separate cache entries (one helper
/// invocation per locale), not a single global timestamp.
#[tokio::test]
async fn stt_cache_is_keyed_by_locale() {
    // Mock returns a locale-specific engine name so we can tell them apart.
    const LOCALE_MOCK: &str = r#"
counter="$(dirname "$0")/counter"
echo x >> "$counter"
mode="$1"
case "$mode" in
  stt-check)
    case "$2" in
      de-DE) echo '{"ok":true,"state":"available","engine":"speech-de"}' ;;
      en-US) echo '{"ok":true,"state":"available","engine":"speech-en"}' ;;
      *) echo '{"ok":false,"error":"unknown-locale"}' ;;
    esac
    ;;
esac
"#;
    let (_dir, binary) = mock_helper(LOCALE_MOCK);
    let sidecar = AppleFmSidecar::new(binary.clone());

    let de1 = sidecar.stt_check("de-DE").await.expect("de-DE");
    assert_eq!(de1.engine.as_deref(), Some("speech-de"));
    let en1 = sidecar.stt_check("en-US").await.expect("en-US");
    assert_eq!(en1.engine.as_deref(), Some("speech-en"));
    // Two distinct locales = two helper invocations (NOT one shared cache).
    assert_eq!(counter(&binary), 2, "each locale needs its own probe");

    // Cached within 60 s: repeating either locale adds no invocation.
    let de2 = sidecar.stt_check("de-DE").await.expect("de-DE cached");
    assert_eq!(de2.engine.as_deref(), Some("speech-de"));
    let en2 = sidecar.stt_check("en-US").await.expect("en-US cached");
    assert_eq!(en2.engine.as_deref(), Some("speech-en"));
    assert_eq!(counter(&binary), 2, "cached locales must not re-probe");
}
