//! One short-lived, bundled microphone helper per explicit recording.
//! Dropping the GPUI task cancels the helper on navigation or lock.
use crate::{composer::DictationState, shell::Shell};
use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64};
use ferripost_ai::dictation::{self, DictationProblem};
use ferripost_ai::providers::registry::ProfileRegistry;
use ferripost_ai::tasks::{AiTask, task_block};
use ferripost_core::Language;
use ferripost_core::i18n::{StringKey, fmt, t};
use gpui::Context;
use std::{process::Stdio, sync::Arc, time::Duration};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    sync::{mpsc, oneshot},
};
use tokio_util::sync::CancellationToken;

/// Longer than this, a recording ends by itself.
const LONGEST_RECORDING: u32 = 60;
/// Room for a minute of sound (16 kHz, 16 bit) in base64, and for its frame.
const MAX_HELPER_OUTPUT: u64 = 4 * 1024 * 1024;

/// Why nothing was written down.
#[derive(Debug)]
enum Failure {
    /// The microphone helper is missing, or macOS refused.
    Helper,
    Provider(DictationProblem),
}

impl From<DictationProblem> for Failure {
    fn from(problem: DictationProblem) -> Self {
        Self::Provider(problem)
    }
}

/// What the helper does with the voice.
#[derive(Clone, Copy)]
enum Listening {
    /// Apple writes it down in this language.
    Recognize(&'static str),
    /// It only records, for the provider the user chose.
    Record,
}

/// The value of the helper's last line, when it says that it worked.
fn answer(line: &str, field: &str) -> Option<String> {
    let value: serde_json::Value = serde_json::from_str(line).ok()?;
    if value["ok"] != true {
        return None;
    }
    Some(value[field].as_str()?.trim().to_owned())
}

fn transcript(line: &str) -> Result<String, Failure> {
    let text = answer(line, "text").ok_or(Failure::Helper)?;
    if text.is_empty() {
        return Err(DictationProblem::NothingHeard.into());
    }
    Ok(text)
}

fn recording(line: &str) -> Result<Vec<u8>, Failure> {
    answer(line, "audio")
        .and_then(|audio| BASE64.decode(audio).ok())
        .ok_or(Failure::Helper)
}

/// Runs the helper until the user stops it. Returns its last line.
async fn listen(
    listening: Listening,
    mut stop: oneshot::Receiver<()>,
    updates: &mpsc::UnboundedSender<(DictationState, u32)>,
) -> Option<String> {
    let exe = std::env::current_exe().ok()?;
    let macos = exe.parent()?;
    if !macos.ends_with("Contents/MacOS") {
        return None;
    }
    let helper = macos.parent()?.join("Resources/ferripost-fm");
    let mut command = tokio::process::Command::new(helper);
    match listening {
        Listening::Recognize(locale) => command.args(["dictate", locale]),
        Listening::Record => command.arg("record"),
    };
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .ok()?;
    let mut input = child.stdin.take()?;
    let mut lines = BufReader::new(child.stdout.take()?.take(MAX_HELPER_OUTPUT)).lines();
    let first = lines.next_line().await.ok()??;
    if serde_json::from_str::<serde_json::Value>(&first).ok()?["listening"] != true {
        return None;
    }
    let mut seconds = 0;
    let mut timer = tokio::time::interval(Duration::from_secs(1));
    loop {
        tokio::select! {
            line = lines.next_line() => return line.ok()?,
            result = &mut stop => {
                result.ok()?;
                break;
            }
            _ = timer.tick() => {
                if seconds >= LONGEST_RECORDING {
                    break;
                }
                updates.send((DictationState::Listening, seconds)).ok()?;
                seconds += 1;
            }
        }
    }
    input.write_all(b"\n").await.ok()?;
    updates.send((DictationState::Transcribing, seconds)).ok()?;
    tokio::time::timeout(Duration::from_secs(20), lines.next_line())
        .await
        .ok()?
        .ok()?
}

/// Listens and writes it down, with Apple or with the chosen provider.
async fn write_down(
    registry: Arc<ProfileRegistry>,
    locale: &'static str,
    stop: oneshot::Receiver<()>,
    updates: mpsc::UnboundedSender<(DictationState, u32)>,
    cancel: &CancellationToken,
) -> Result<String, Failure> {
    if dictation::uses_apple(&registry).map_err(DictationProblem::from)? {
        let line = listen(Listening::Recognize(locale), stop, &updates).await;
        return transcript(&line.ok_or(Failure::Helper)?);
    }
    // Before the user speaks for a minute to nobody.
    if let Some(reason) = task_block(&registry, AiTask::Dictate).map_err(DictationProblem::from)? {
        return Err(DictationProblem::Blocked(reason).into());
    }
    let line = listen(Listening::Record, stop, &updates).await;
    let wav = recording(&line.ok_or(Failure::Helper)?)?;
    Ok(dictation::transcribe(&registry, &wav, cancel).await?)
}

fn failure_text(lang: Language, failure: &Failure) -> String {
    match failure {
        Failure::Helper => lang
            .pick(
                "Diktat fehlgeschlagen. Sprachmodul und Berechtigungen prüfen.",
                "Dictation failed. Check the speech helper and microphone permissions.",
            )
            .to_owned(),
        Failure::Provider(DictationProblem::NothingHeard) => {
            t(lang, StringKey::VoiceNothingHeard).to_owned()
        }
        Failure::Provider(DictationProblem::Blocked(_)) => {
            t(lang, StringKey::DictationBlocked).to_owned()
        }
        Failure::Provider(DictationProblem::Failed(error)) => {
            fmt(lang, StringKey::DictationFailed, &[("error", error)])
        }
    }
}

/// The running dictation.
#[derive(Default)]
pub(crate) struct Dictation {
    task: Option<gpui::Task<()>>,
    stop: Option<tokio::sync::oneshot::Sender<()>>,
    strip: Option<gpui::Entity<crate::composer::DictationStrip>>,
}

impl Shell {
    pub(super) fn stop_dictation(&mut self) {
        if let Some(stop) = self.dictation.stop.take() {
            let _ = stop.send(());
        }
    }

    pub(crate) fn cancel_dictation(&mut self, cx: &mut Context<Self>) {
        self.dictation.task = None;
        self.dictation.stop = None;
        if let Some(strip) = self.dictation.strip.take() {
            strip.update(cx, |strip, cx| strip.set_state(DictationState::Idle, cx));
        }
    }

    /// Esc: stops what is running in a composer. Returns whether there was
    /// anything to stop.
    pub(crate) fn stop_ferris_or_dictation(&mut self, cx: &mut Context<Self>) -> bool {
        if self.dictation.task.is_some() {
            self.cancel_dictation(cx);
            return true;
        }
        self.stop_ferris_writing(cx)
    }

    pub(super) fn toggle_dictation(&mut self, cx: &mut Context<Self>) {
        let view = self.ferris_view.clone();
        let strip = view.read(cx).dictation();
        self.dictate(strip, cx, move |text, cx| {
            view.update(cx, |view, cx| {
                view.insert_text(text, cx);
                cx.notify();
            });
        });
    }

    /// Starts to listen, or ends what is running. `insert` gets the text.
    pub(super) fn dictate(
        &mut self,
        strip: gpui::Entity<crate::composer::DictationStrip>,
        cx: &mut Context<Self>,
        insert: impl FnOnce(&str, &mut Context<Self>) + 'static,
    ) {
        let locale = strip.read(cx).env.label("de-DE", "en-US");
        self.start_dictation_into(strip, locale, cx, move |shell, text, cx| match text {
            Ok(text) => insert(&text, cx),
            Err(failure) => {
                let message = failure_text(shell.state.read(cx).language, &failure);
                let now = chrono::Local::now().timestamp_millis();
                shell.push_info_toast(message, now, cx);
            }
        });
    }

    fn start_dictation_into(
        &mut self,
        strip: gpui::Entity<crate::composer::DictationStrip>,
        locale: &'static str,
        cx: &mut Context<Self>,
        on_finish: impl FnOnce(&mut Shell, Result<String, Failure>, &mut Context<Self>) + 'static,
    ) {
        if self.dictation.stop.is_some() {
            self.stop_dictation();
            return;
        }
        if strip.read(cx).state() != DictationState::Idle {
            return;
        }
        let (stop, rx) = oneshot::channel();
        self.dictation.stop = Some(stop);
        self.dictation.strip = Some(strip.clone());
        let (tx, mut updates) = mpsc::unbounded_channel();
        let cancel = CancellationToken::new();
        let guard = cancel.clone().drop_guard();
        let registry = Arc::clone(self.services.ai_registry());
        let task = self.services.tokio().map(|runtime| {
            runtime.spawn(async move {
                let words = write_down(registry, locale, rx, tx, &cancel);
                tokio::select! {
                    _ = cancel.cancelled() => Err(Failure::Helper),
                    result = tokio::time::timeout(Duration::from_secs(150), words) => {
                        result.unwrap_or(Err(Failure::Helper))
                    }
                }
            })
        });
        let mut on_finish = Some(on_finish);
        self.dictation.task = Some(cx.spawn(async move |shell, cx| {
            let _guard = guard;
            while let Some((state, seconds)) = updates.recv().await {
                let _ = strip.update(cx, |strip, cx| {
                    strip.set_state(state, cx);
                    strip.set_seconds(seconds, cx);
                });
            }
            let text = match task {
                Some(task) => task.await.unwrap_or(Err(Failure::Helper)),
                None => Err(Failure::Helper),
            };
            let _ = shell.update(cx, |shell, cx| {
                shell.dictation.stop = None;
                shell.dictation.strip = None;
                shell.dictation.task = None;
                strip.update(cx, |strip, cx| strip.set_state(DictationState::Idle, cx));
                if let Some(cb) = on_finish.take() {
                    cb(shell, text, cx);
                }
                cx.notify();
            });
        }));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_final_successful_transcripts_are_inserted() {
        assert_eq!(
            transcript(r#"{"ok":true,"text":" Test "}"#).ok().as_deref(),
            Some("Test")
        );
        for line in [
            "",
            r#"{"listening":true}"#,
            r#"{"ok":false,"text":"unused"}"#,
        ] {
            assert!(matches!(transcript(line), Err(Failure::Helper)), "{line}");
        }
        assert!(matches!(
            transcript(r#"{"ok":true,"text":" "}"#),
            Err(Failure::Provider(DictationProblem::NothingHeard))
        ));
    }

    #[test]
    fn a_recording_comes_back_as_bytes() {
        let line = r#"{"ok":true,"audio":"UklGRg=="}"#;
        assert_eq!(recording(line).ok().as_deref(), Some(b"RIFF".as_slice()));
        for line in [
            r#"{"ok":true}"#,
            r#"{"ok":true,"audio":"%"}"#,
            r#"{"ok":false}"#,
        ] {
            assert!(recording(line).is_err(), "{line}");
        }
    }
}
