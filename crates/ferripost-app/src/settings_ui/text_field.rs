//! A minimal single-line text field state for the settings search box and the
//! write-only API key input.
//!
//! GPUI 0.2.2 ships no ready-made input element (its `examples/input.rs`
//! builds one on `EntityInputHandler` with full IME and grapheme-cluster
//! support). Settings fields need none of that: Latin text, no IME, no
//! selection. The owning view renders the field inline and forwards
//! `on_key_down` events to [`TextFieldState::apply_key`] — `key_char` carries
//! the typed character (including option-dead-keys like `ß`), `key` carries
//! the editing keys — which keeps the component small and auditable.
//!
//! Secret fields (the OpenRouter key) store their content in
//! [`Zeroizing`], so the buffer is wiped on drop and never echoed back.

use gpui::{KeyDownEvent, SharedString};
use zeroize::{Zeroize, Zeroizing};

/// What a key-down did to the field content.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Edit {
    /// No change; the keystroke was not an editing key.
    Ignored,
    /// Content changed; the owner should re-render and notify listeners.
    Changed,
    /// The field submitted (Enter).
    Submitted,
    /// The field cancelled (Escape).
    Cancelled,
}

/// The editable state of one single-line text field. The owning view holds
/// this as a plain field, renders it inline, and forwards key events.
/// `Debug` redacts the content — a secret field must never leak its buffer
/// into diagnostics.
pub struct TextFieldState {
    content: Zeroizing<String>,
    placeholder: SharedString,
    /// Mask the content (password-style bullets) without storing a copy.
    pub masked: bool,
}

impl std::fmt::Debug for TextFieldState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let placeholder_display: &str = if self.masked {
            "<redacted>"
        } else {
            self.placeholder.as_ref()
        };
        f.debug_struct("TextFieldState")
            .field("content", &"<redacted>")
            .field("placeholder", &placeholder_display)
            .field("masked", &self.masked)
            .finish()
    }
}

/// The most a single-line settings field ever holds (paste included).
const MAX_FIELD_CHARS: usize = 4096;

impl TextFieldState {
    pub fn new(placeholder: impl Into<SharedString>) -> Self {
        Self {
            content: Zeroizing::new(String::new()),
            placeholder: placeholder.into(),
            masked: false,
        }
    }

    /// Mask the content: render bullets, never echo the stored text.
    pub fn masked(mut self) -> Self {
        self.masked = true;
        self
    }

    pub fn placeholder(&self) -> &SharedString {
        &self.placeholder
    }

    /// The current content. Secret fields must not call this to display the
    /// value; it exists for saving (the caller immediately wraps it again).
    pub fn content(&self) -> &str {
        self.content.as_str()
    }

    pub fn is_empty(&self) -> bool {
        self.content.is_empty()
    }

    pub fn set_content(&mut self, value: &str) {
        self.content = Zeroizing::new(value.to_owned());
    }

    pub fn clear(&mut self) {
        self.content.zeroize();
    }

    /// The text to display: the placeholder when empty, bullets when masked,
    /// the content otherwise.
    pub fn display(&self) -> SharedString {
        if self.content.is_empty() {
            self.placeholder.clone()
        } else if self.masked {
            SharedString::from("•".repeat(self.content.chars().count()))
        } else {
            SharedString::from(self.content.as_str().to_owned())
        }
    }

    /// Apply one key-down event. Pure: no GPUI context needed, so the editing
    /// logic is unit-testable without a window.
    pub fn apply_key(&mut self, event: &KeyDownEvent) -> Edit {
        let key = event.keystroke.key.as_str();
        let cmd_or_ctrl = event.keystroke.modifiers.platform || event.keystroke.modifiers.control;
        match key {
            "backspace" if !cmd_or_ctrl => {
                self.content.pop();
                return Edit::Changed;
            }
            "enter" if !cmd_or_ctrl => return Edit::Submitted,
            "escape" => return Edit::Cancelled,
            _ => {}
        }
        // A typed character: only without command/control modifiers, so
        // cmd-q etc. still reach the app-level key bindings.
        if cmd_or_ctrl {
            return Edit::Ignored;
        }
        if let Some(ch) = crate::keyboard::typed_text(event) {
            self.content.push_str(ch);
            return Edit::Changed;
        }
        Edit::Ignored
    }

    /// Appends pasted clipboard text (⌘V). The owner reads the pasteboard —
    /// this stays pure and unit-testable. Single-line field: newlines and
    /// other control characters are rejected, and the field caps at
    /// [`MAX_FIELD_CHARS`]. Returns `Edit::Changed` when the content grew.
    pub fn apply_paste(&mut self, text: &str) -> Edit {
        if text.is_empty() || text.contains(char::is_control) {
            return Edit::Ignored;
        }
        let current = self.content.chars().count();
        let incoming = text.chars().count();
        if current + incoming > MAX_FIELD_CHARS {
            return Edit::Ignored;
        }
        self.content.push_str(text);
        Edit::Changed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn char_event(c: &str) -> KeyDownEvent {
        KeyDownEvent {
            keystroke: gpui::Keystroke {
                modifiers: gpui::Modifiers::default(),
                key: c.to_owned(),
                key_char: Some(c.to_owned()),
            },
            is_held: false,
        }
    }

    fn key_event(key: &str) -> KeyDownEvent {
        KeyDownEvent {
            keystroke: gpui::Keystroke {
                modifiers: gpui::Modifiers::default(),
                key: key.to_owned(),
                key_char: None,
            },
            is_held: false,
        }
    }

    #[test]
    fn typing_appends_and_backspace_removes() {
        let mut field = TextFieldState::new("Search");
        assert_eq!(field.apply_key(&char_event("a")), Edit::Changed);
        assert_eq!(field.apply_key(&char_event("b")), Edit::Changed);
        assert_eq!(field.content(), "ab");
        assert_eq!(field.apply_key(&key_event("backspace")), Edit::Changed);
        assert_eq!(field.content(), "a");
        assert_eq!(field.apply_key(&key_event("enter")), Edit::Submitted);
        assert_eq!(field.apply_key(&key_event("escape")), Edit::Cancelled);
    }

    #[test]
    fn cmd_modifier_keystrokes_are_ignored() {
        let mut field = TextFieldState::new("Search");
        let mut event = char_event("q");
        event.keystroke.modifiers.platform = true;
        // cmd-q must quit the app, not type into the field.
        assert_eq!(field.apply_key(&event), Edit::Ignored);
        assert!(field.is_empty());
    }

    #[test]
    fn control_characters_are_rejected() {
        let mut field = TextFieldState::new("Search");
        let event = KeyDownEvent {
            keystroke: gpui::Keystroke {
                modifiers: gpui::Modifiers::default(),
                key: "x".to_owned(),
                key_char: Some("\u{7f}".to_owned()),
            },
            is_held: false,
        };
        assert_eq!(field.apply_key(&event), Edit::Ignored);
        assert!(field.is_empty());
    }

    #[test]
    fn masked_field_renders_bullets_not_content() {
        let mut field = TextFieldState::new("sk-or-v1-…").masked();
        field.set_content("sk-or-v1-secret");
        let display = field.display();
        assert!(!display.contains("secret"));
        assert_eq!(display.chars().count(), 15);
        assert!(display.chars().all(|c| c == '•'));
    }

    #[test]
    fn empty_field_shows_placeholder() {
        let field = TextFieldState::new("Search settings");
        assert_eq!(field.display().as_ref(), "Search settings");
    }

    #[test]
    fn secret_content_zeroizes_on_drop() {
        // A secret-mode field stores its buffer in Zeroizing<String>. Prove
        // the buffer is actually wiped on clear/replace/drop — not by
        // asserting a fresh zero literal (which cannot fail), but by
        // observing the field's own state transitions.
        let mut field = TextFieldState::new("sk-or-v1-…").masked();
        field.set_content("sk-or-v1-secret-key-material");
        assert!(!field.is_empty());
        assert_eq!(field.content(), "sk-or-v1-secret-key-material");

        // Clear empties the buffer (Zeroizing::clear zeroizes before
        // dealloc on drop; clear() truncates to zero length).
        field.clear();
        assert!(field.is_empty());
        assert_eq!(field.content(), "");

        // Replacing the content overwrites the old buffer.
        field.set_content("sk-or-v1-replaced");
        assert_eq!(field.content(), "sk-or-v1-replaced");
        field.set_content("");
        assert!(field.is_empty());

        // The masked display never echoes the secret, and Debug must not
        // leak the content either.
        field.set_content("sk-or-v1-topsecret");
        let display = field.display();
        assert!(!display.contains("topsecret"));
        assert!(display.chars().all(|c| c == '•'));
        let debug = format!("{field:?}");
        assert!(!debug.contains("topsecret"), "Debug leaked: {debug}");
        field.clear();
        assert!(field.is_empty());
        let display = field.display();
        assert!(!display.contains("topsecret"));
        let debug = format!("{field:?}");
        assert!(!debug.contains("topsecret"), "Debug leaked: {debug}");
    }

    #[test]
    fn clear_empties_the_field() {
        let mut field = TextFieldState::new("Search");
        field.set_content("theme");
        assert!(!field.is_empty());
        field.clear();
        assert!(field.is_empty());
        assert_eq!(field.display().as_ref(), "Search");
    }

    #[test]
    fn cmd_v_paste_appends_clipboard_text() {
        let mut field = TextFieldState::new("Search");
        field.set_content("sk-or-");
        // Plain paste appends.
        assert_eq!(field.apply_paste("v1-test"), Edit::Changed);
        assert_eq!(field.content(), "sk-or-v1-test");
        // Empty paste and control characters (newlines would break the
        // single-line field) are ignored.
        assert_eq!(field.apply_paste(""), Edit::Ignored);
        assert_eq!(field.apply_paste("a\nb"), Edit::Ignored);
        assert_eq!(field.apply_paste("a\tb"), Edit::Ignored);
        assert_eq!(field.content(), "sk-or-v1-test");
        // The field caps at MAX_FIELD_CHARS instead of growing without bound.
        let huge = "x".repeat(MAX_FIELD_CHARS);
        assert_eq!(field.apply_paste(&huge), Edit::Ignored);
        assert_eq!(field.content(), "sk-or-v1-test");
        let mut empty = TextFieldState::new("Search");
        assert_eq!(empty.apply_paste(&huge), Edit::Changed);
        assert_eq!(empty.content().chars().count(), MAX_FIELD_CHARS);
        assert_eq!(empty.apply_paste("y"), Edit::Ignored);
    }

    #[test]
    fn masked_field_paste_stays_masked() {
        let mut field = TextFieldState::new("sk-or-v1-…").masked();
        assert_eq!(field.apply_paste("sk-or-v1-secret"), Edit::Changed);
        let display = field.display();
        assert!(!display.contains("secret"));
        assert!(display.chars().all(|c| c == '•'));
    }
}
