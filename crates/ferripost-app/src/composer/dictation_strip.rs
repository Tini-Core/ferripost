//! Shared dictation status bar.
//!
//! Reusable in the composer, Ferris view and the palette: pulsing red live
//! dot, `MM:SS` timer, animated audio level bars, Stop button, and a
//! deterministic skeleton shimmer while transcribing. Dictation audio is
//! carried as raw bytes ([`DictationAudio`]) — never as base64 JSON strings.

use std::path::Path;

use ferripost_core::AppError;
use gpui::{Context, FocusHandle, Window, actions, div, prelude::*, px, relative, rgb};

use super::ComposerEnv;

/// Dictation lifecycle of one input field.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DictationState {
    Idle,
    Listening,
    Transcribing,
}

/// Deterministic transcript skeleton (port of `estimateTranscriptSkeleton`).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TranscriptSkeleton {
    pub line_count: usize,
    pub widths: Vec<u8>,
}

const SKELETON_LINE_WIDTHS: [u8; 4] = [94, 86, 91, 79];

/// Estimates the text area of a dictation from its duration. Deliberately
/// deterministic so the skeleton does not jump while rendering.
pub fn estimate_transcript_skeleton(seconds: f64) -> TranscriptSkeleton {
    let safe = if seconds.is_finite() {
        seconds.max(0.0)
    } else {
        0.0
    };
    let line_count = ((safe.max(1.0) / 5.0).ceil() as usize).clamp(1, 12);
    let mut widths: Vec<u8> = (0..line_count)
        .map(|index| SKELETON_LINE_WIDTHS[index % SKELETON_LINE_WIDTHS.len()])
        .collect();
    let rounded = safe.round() as u64;
    let final_width = (38 + (rounded * 13) % 45).clamp(38, 82) as u8;
    if let Some(last) = widths.last_mut() {
        *last = final_width;
    }
    TranscriptSkeleton { line_count, widths }
}

/// Appends a finished transcript to the current text (port of
/// `appendTranscription`): paragraphs are separated by a blank line.
pub fn append_transcription(current: &str, transcript: &str) -> String {
    let current = current.trim_end();
    let spoken = transcript.trim();
    if spoken.is_empty() {
        return current.to_owned();
    }
    if current.is_empty() {
        spoken.to_owned()
    } else {
        format!("{current}\n\n{spoken}")
    }
}

/// Recorded dictation audio: raw WAV bytes (or a path to them), never base64.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DictationAudio {
    bytes: Vec<u8>,
}

impl DictationAudio {
    /// Validates the RIFF/WAVE magic and stores the raw bytes.
    pub fn from_wav_bytes(bytes: &[u8]) -> Result<Self, AppError> {
        if bytes.len() < 12 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
            return Err(AppError::InvalidInput);
        }
        Ok(Self {
            bytes: bytes.to_vec(),
        })
    }

    /// Loads a WAV file from disk into memory (raw bytes, no encoding bloat).
    pub fn from_path(path: &Path) -> Result<Self, AppError> {
        let bytes = std::fs::read(path).map_err(|_| AppError::InvalidInput)?;
        Self::from_wav_bytes(&bytes)
    }

    pub fn as_bytes(&self) -> &[u8] {
        &self.bytes
    }

    pub fn len(&self) -> usize {
        self.bytes.len()
    }

    pub fn is_empty(&self) -> bool {
        self.bytes.is_empty()
    }
}

/// Events the strip emits to its parent (composer, Ferris view, palette).
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum DictationEvent {
    /// The Stop button was pressed (or ⌘D while listening).
    StopRequested,
}

impl gpui::EventEmitter<DictationEvent> for DictationStrip {}

actions!(ferripost, [DictationStop]);

/// The shared voice recording/transcribing status bar.
pub struct DictationStrip {
    pub(crate) env: ComposerEnv,
    focus: FocusHandle,
    state: DictationState,
    seconds: u32,
    bars: Vec<f32>,
}

impl DictationStrip {
    pub fn new(env: ComposerEnv, cx: &mut Context<Self>) -> Self {
        Self {
            env,
            focus: cx.focus_handle(),
            state: DictationState::Idle,
            seconds: 0,
            bars: Vec::new(),
        }
    }

    pub fn state(&self) -> DictationState {
        self.state
    }

    pub fn set_state(&mut self, state: DictationState, cx: &mut Context<Self>) {
        self.state = state;
        cx.notify();
    }

    pub fn set_seconds(&mut self, seconds: u32, cx: &mut Context<Self>) {
        self.seconds = seconds;
        cx.notify();
    }

    /// Audio level bars (0.0–1.0), one bar per bucket.
    pub fn set_levels(&mut self, bars: Vec<f32>, cx: &mut Context<Self>) {
        self.bars = bars;
        cx.notify();
    }

    pub fn focus_handle(&self) -> FocusHandle {
        self.focus.clone()
    }

    fn timer_label(&self) -> String {
        format!("{:02}:{:02}", self.seconds / 60, self.seconds % 60)
    }
}

impl gpui::Render for DictationStrip {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.env.palette();
        let root = div()
            .debug_selector(|| "dictation-strip".into())
            .track_focus(&self.focus)
            .flex_none()
            .flex()
            .flex_col()
            .gap_1()
            .text_sm()
            .text_color(rgb(p.text2))
            .on_action(cx.listener(|this, _: &DictationStop, _, cx| {
                if this.state == DictationState::Listening {
                    cx.emit(DictationEvent::StopRequested);
                }
            }));
        match self.state {
            DictationState::Idle => root,
            DictationState::Transcribing => {
                let skeleton = estimate_transcript_skeleton(f64::from(self.seconds));
                root.child(
                    div()
                        .debug_selector(|| "dictation-transcribing".into())
                        .flex()
                        .flex_col()
                        .gap_1()
                        .child(
                            div()
                                .debug_selector(|| "dictation-status-label".into())
                                .child(
                                    self.env
                                        .t(ferripost_core::i18n::StringKey::ComposerTranscribing),
                                ),
                        )
                        .child(
                            div()
                                .debug_selector(|| "dictation-skeleton".into())
                                .flex()
                                .flex_col()
                                .gap_1()
                                .children(skeleton.widths.iter().map(|width| {
                                    // The live app shimmers these bars; the
                                    // headless platform renders them static.
                                    div()
                                        .h(px(6.))
                                        .w(relative(f32::from(*width) / 100.0))
                                        .rounded_full()
                                        .bg(rgb(p.hover))
                                })),
                        ),
                )
            }
            DictationState::Listening => {
                let bars: Vec<f32> = if self.bars.is_empty() {
                    vec![0.3; 5]
                } else {
                    self.bars.clone()
                };
                root.child(
                    div()
                        .debug_selector(|| "dictation-recording".into())
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(
                            // The live app pulses this dot; headless it is static.
                            div()
                                .debug_selector(|| "dictation-live-dot".into())
                                .size(px(8.))
                                .rounded_full()
                                .bg(rgb(p.danger)),
                        )
                        .child(
                            div()
                                .debug_selector(|| "dictation-status-label".into())
                                .child(format!(
                                    "{} {}",
                                    self.env
                                        .t(ferripost_core::i18n::StringKey::ComposerListening),
                                    self.timer_label()
                                )),
                        )
                        .child(
                            div()
                                .debug_selector(|| "dictation-meter".into())
                                .flex()
                                .items_end()
                                .gap_1()
                                .h(px(12.))
                                .children(bars.iter().map(|level| {
                                    let height = (level.clamp(0.0, 1.0) * 12.0).max(2.0);
                                    div()
                                        .w(px(3.))
                                        .h(px(height))
                                        .rounded_full()
                                        .bg(rgb(p.danger))
                                })),
                        )
                        .child(
                            div()
                                .debug_selector(|| "dictation-stop".into())
                                .id("dictation-stop")
                                .cursor_pointer()
                                .px_2()
                                .py_1()
                                .rounded_md()
                                .text_color(rgb(p.danger))
                                .hover(|el| el.bg(rgb(p.danger_subtle)))
                                .on_click(cx.listener(|_, _: &gpui::ClickEvent, _, cx| {
                                    cx.emit(DictationEvent::StopRequested);
                                }))
                                .child(
                                    self.env
                                        .t(ferripost_core::i18n::StringKey::ComposerStopRecording),
                                ),
                        ),
                )
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::{Mode, Theme};
    use ferripost_core::Language;
    use gpui::TestAppContext;

    #[test]
    fn skeleton_is_deterministic() {
        let skeleton = estimate_transcript_skeleton(0.0);
        assert_eq!(skeleton.line_count, 1);
        assert_eq!(skeleton.widths.len(), 1);
        let a = estimate_transcript_skeleton(12.0);
        let b = estimate_transcript_skeleton(12.0);
        assert_eq!(a, b);
        assert_eq!(a.line_count, 3);
        assert_eq!(a.widths[0], 94);
        assert_eq!(a.widths[1], 86);
        // The final line width is derived from the duration.
        assert!((38..=82).contains(&a.widths[2]));
        assert_eq!(estimate_transcript_skeleton(f64::NAN).line_count, 1);
        assert_eq!(estimate_transcript_skeleton(600.0).line_count, 12);
    }

    #[test]
    fn transcription_appends_with_blank_line() {
        assert_eq!(append_transcription("", "  Hallo  "), "Hallo");
        assert_eq!(append_transcription("Text ", " "), "Text");
        assert_eq!(append_transcription("Text", "Mehr"), "Text\n\nMehr");
    }

    #[test]
    fn dictation_audio_is_raw_bytes() {
        let mut wav = b"RIFF\x24\x00\x00\x00WAVEfmt ".to_vec();
        wav.extend_from_slice(&[0u8; 16]);
        let audio = DictationAudio::from_wav_bytes(&wav).expect("valid wav");
        assert_eq!(audio.as_bytes(), wav.as_slice());
        assert_eq!(audio.len(), wav.len());
        assert!(DictationAudio::from_wav_bytes(b"not a wav").is_err());
        assert!(DictationAudio::from_wav_bytes(b"RIFF").is_err());
    }

    #[gpui::test]
    fn strip_renders_in_both_themes(cx: &mut TestAppContext) {
        for theme in [Theme::Ferripost, Theme::Paper] {
            let env = ComposerEnv::new(theme, Mode::Light, Language::En);
            let (view, cx) = cx.add_window_view(|_, cx| DictationStrip::new(env, cx));
            cx.run_until_parked();
            // Idle: the strip renders empty.
            let idle = cx.debug_bounds("dictation-strip").expect("strip");
            assert_eq!(idle.size.height, px(0.));
            view.update(cx, |strip, cx| {
                strip.set_state(DictationState::Listening, cx);
                strip.set_seconds(65, cx);
                strip.set_levels(vec![0.2, 0.5, 0.9, 0.4], cx);
            });
            cx.run_until_parked();
            assert!(cx.debug_bounds("dictation-recording").is_some());
            assert!(cx.debug_bounds("dictation-live-dot").is_some());
            assert!(cx.debug_bounds("dictation-meter").is_some());
            assert!(cx.debug_bounds("dictation-stop").is_some());
            let recording = cx.debug_bounds("dictation-recording").expect("recording");
            assert!(recording.size.height > px(0.));
            view.update(cx, |strip, cx| {
                strip.set_state(DictationState::Transcribing, cx);
            });
            cx.run_until_parked();
            // First time this selector renders, so its presence is fresh
            // (GPUI 0.2.2 retains removed debug selectors across frames).
            assert!(cx.debug_bounds("dictation-skeleton").is_some());
        }
    }
}
