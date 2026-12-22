//! One short-lived, bundled microphone helper per explicit recording.
//! Dropping the GPUI task cancels the helper on navigation or lock.
use crate::{composer::DictationState, shell::Shell};
use gpui::Context;
use std::{process::Stdio, time::Duration};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    sync::{mpsc, oneshot},
};
use tokio_util::sync::CancellationToken;

fn transcript(line: &str) -> Option<String> {
    let value: serde_json::Value = serde_json::from_str(line).ok()?;
    if value["ok"] != true {
        return None;
    }
    let text = value["text"].as_str()?.trim();
    (!text.is_empty()).then(|| text.to_owned())
}

async fn record(
    locale: &str,
    mut stop: oneshot::Receiver<()>,
    updates: mpsc::UnboundedSender<(DictationState, u32)>,
) -> Option<String> {
    let exe = std::env::current_exe().ok()?;
    let macos = exe.parent()?;
    if !macos.ends_with("Contents/MacOS") {
        return None;
    }
    let helper = macos.parent()?.join("Resources/ferripost-fm");
    let mut child = tokio::process::Command::new(helper)
        .args(["dictate", locale])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .ok()?;
    let mut input = child.stdin.take()?;
    let mut lines = BufReader::new(child.stdout.take()?.take(65536)).lines();
    let first = lines.next_line().await.ok()??;
    if serde_json::from_str::<serde_json::Value>(&first).ok()?["listening"] != true {
        return None;
    }
    let mut seconds = 0;
    let mut timer = tokio::time::interval(Duration::from_secs(1));
    loop {
        tokio::select! {
            line=lines.next_line()=>return transcript(&line.ok()??),
            result=&mut stop=>{result.ok()?;break;}
            _=timer.tick()=>{
                if seconds>=60{break;}
                updates.send((DictationState::Listening,seconds)).ok()?;
                seconds+=1;
            }
        }
    }
    input.write_all(b"\n").await.ok()?;
    updates.send((DictationState::Transcribing, seconds)).ok()?;
    let line = tokio::time::timeout(Duration::from_secs(20), lines.next_line())
        .await
        .ok()?
        .ok()??;
    transcript(&line)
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
            Some(text) => insert(&text, cx),
            None => {
                let message = shell.state.read(cx).language.pick(
                    "Diktat fehlgeschlagen. Sprachmodul und Berechtigungen prüfen.",
                    "Dictation failed. Check the speech helper and microphone permissions.",
                );
                let now = chrono::Local::now().timestamp_millis();
                shell.push_info_toast(message.to_owned(), now, cx);
            }
        });
    }

    fn start_dictation_into(
        &mut self,
        strip: gpui::Entity<crate::composer::DictationStrip>,
        locale: &'static str,
        cx: &mut Context<Self>,
        on_finish: impl FnOnce(&mut Shell, Option<String>, &mut Context<Self>) + 'static,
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
        let task = self.services.tokio().map(|runtime| {
            runtime.spawn(async move {
                tokio::select! {
                    _ = cancel.cancelled() => None,
                    result = tokio::time::timeout(Duration::from_secs(150), record(locale, rx, tx)) => result.ok().flatten(),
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
                Some(task) => task.await.ok().flatten(),
                None => None,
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
    #[test]
    fn only_final_successful_transcripts_are_inserted() {
        assert_eq!(
            super::transcript(r#"{"ok":true,"text":" Test "}"#).as_deref(),
            Some("Test")
        );
        for line in [
            "",
            r#"{"listening":true}"#,
            r#"{"ok":false,"text":"unused"}"#,
            r#"{"ok":true,"text":" "}"#,
        ] {
            assert!(super::transcript(line).is_none());
        }
    }
}
