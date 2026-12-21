//! Recipient chip input.
//!
//! Chips are validated with `ferripost_core::EmailAddress::parse`. "Doubtful"
//! addresses (@ without a dot in the domain) keep their chip but are marked in
//! accent; invalid input never becomes a chip and shows a warning instead of
//! silently keeping Send off. The autocomplete dropdown is a slot the parent
//! fills from the contact history.

use std::rc::Rc;
use std::sync::LazyLock;

use ferripost_core::{AppError, EmailAddress};
use gpui::{Context, FocusHandle, Window, actions, div, prelude::*, px, rgb};
use regex::Regex;

use super::ComposerEnv;

/// Fired with the address whenever a chip is removed (for `↺` restore).
pub type ChipRemovedHandler = Rc<dyn Fn(&str)>;

/// Address classification for the recipient chips (Design 3a).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AddressQuality {
    /// Looks like a complete address (@ with a dot in the domain).
    Ok,
    /// @ with something before and after it, but the domain lacks a dot —
    /// stays sendable, but is marked in accent.
    Doubtful,
    /// Everything else — never becomes a chip at all.
    Invalid,
}

static OK_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\S+@\S+\.\S+").expect("valid address regex"));
static DOUBTFUL_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\S@\S").expect("valid address regex"));
static SPLIT_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[,;\s]+").expect("valid split regex"));

/// Port of `classifyAddress`.
pub fn classify_address(raw: &str) -> AddressQuality {
    let value = raw.trim();
    if value.is_empty() {
        return AddressQuality::Invalid;
    }
    if OK_RE.is_match(value) {
        return AddressQuality::Ok;
    }
    if DOUBTFUL_RE.is_match(value) {
        return AddressQuality::Doubtful;
    }
    AddressQuality::Invalid
}

/// May become a chip — complete AND doubtful addresses.
pub fn is_chippable_address(raw: &str) -> bool {
    classify_address(raw) != AddressQuality::Invalid
}

/// Doubtful: @ present, but no dot in the domain.
pub fn is_doubtful_address(raw: &str) -> bool {
    classify_address(raw) == AddressQuality::Doubtful
}

/// Splits free-form input into address candidates (comma/semicolon/whitespace).
pub fn parse_addresses(raw: &str) -> Vec<String> {
    SPLIT_RE
        .split(raw)
        .map(str::trim)
        .filter(|part| part.contains('@'))
        .map(str::to_owned)
        .collect()
}

/// One validated recipient chip.
#[derive(Clone, Eq, PartialEq)]
pub struct RecipientChip {
    pub address: EmailAddress,
    /// @ without a dot in the domain: sendable, marked in accent.
    pub doubtful: bool,
}

impl RecipientChip {
    /// Parses raw input into a chip; trailing separators are stripped like the
    /// renderer's `addChip`. Invalid addresses are rejected.
    pub fn parse(raw: &str) -> Result<Self, AppError> {
        let cleaned = raw.trim().trim_end_matches([',', ';']).trim();
        let address = EmailAddress::parse(cleaned)?;
        Ok(Self {
            address,
            doubtful: is_doubtful_address(cleaned),
        })
    }
}

actions!(
    ferripost,
    [
        RecipientCommit,
        RecipientBackspace,
        RecipientSuggestionNext,
        RecipientSuggestionPrev
    ]
);

/// One recipient field (To, CC or BCC) with chips and an autocomplete slot.
pub struct RecipientInput {
    pub(crate) env: ComposerEnv,
    focus: FocusHandle,
    label: String,
    chips: Vec<RecipientChip>,
    /// Raw, not yet confirmed input text.
    text: String,
    /// Confirmed text that is no address (never becomes a chip).
    rejected: Option<String>,
    suggestions: Vec<String>,
    active: usize,
    open: bool,
    /// Keeps the blur-commit focus listener alive (created on first render).
    blur_subscription: Option<gpui::Subscription>,
    /// Fired with the address whenever a chip is removed (for `↺` restore).
    on_chip_removed: Option<ChipRemovedHandler>,
}

impl RecipientInput {
    pub fn new(env: ComposerEnv, label: &str, cx: &mut Context<Self>) -> Self {
        Self {
            env,
            focus: cx.focus_handle(),
            label: label.to_owned(),
            chips: Vec::new(),
            text: String::new(),
            rejected: None,
            suggestions: Vec::new(),
            active: 0,
            open: false,
            blur_subscription: None,
            on_chip_removed: None,
        }
    }

    /// Registers a callback fired with the address of each removed chip.
    pub fn on_chip_removed(mut self, f: impl Fn(&str) + 'static) -> Self {
        self.on_chip_removed = Some(Rc::new(f));
        self
    }

    pub fn focus_handle(&self) -> FocusHandle {
        self.focus.clone()
    }

    pub fn chips(&self) -> &[RecipientChip] {
        &self.chips
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn rejected(&self) -> Option<&str> {
        self.rejected.as_deref()
    }

    /// All chip addresses plus the uncommitted text parsed into candidates —
    /// what sending must honor (the composer parses the raw text too).
    pub fn all_addresses(&self) -> Vec<String> {
        let mut addresses: Vec<String> = self
            .chips
            .iter()
            .map(|chip| chip.address.as_str().to_owned())
            .collect();
        addresses.extend(parse_addresses(&self.text));
        addresses
    }

    pub fn set_text(&mut self, text: &str, cx: &mut Context<Self>) {
        self.text = text.to_owned();
        self.rejected = None;
        self.active = 0;
        self.open = !text.trim().is_empty() && !self.suggestions.is_empty();
        cx.notify();
    }

    /// Fills the autocomplete dropdown slot (from the contact history).
    /// Addresses already chipped are filtered out.
    pub fn set_suggestions(&mut self, suggestions: Vec<String>, cx: &mut Context<Self>) {
        let taken: Vec<String> = self
            .chips
            .iter()
            .map(|chip| chip.address.as_str().to_lowercase())
            .collect();
        self.suggestions = suggestions
            .into_iter()
            .filter(|s| !taken.contains(&s.to_lowercase()))
            .collect();
        self.active = 0;
        self.open = !self.text.trim().is_empty() && !self.suggestions.is_empty();
        cx.notify();
    }

    /// Adds a chip; returns false when the input is not a chippable address.
    pub fn add_chip(&mut self, raw: &str, cx: &mut Context<Self>) -> bool {
        let cleaned = raw.trim().trim_end_matches([',', ';']).trim();
        if cleaned.is_empty() {
            return false;
        }
        let duplicate = self
            .chips
            .iter()
            .any(|chip| chip.address.as_str().eq_ignore_ascii_case(cleaned));
        if !duplicate {
            let Ok(chip) = RecipientChip::parse(cleaned) else {
                return false;
            };
            self.chips.push(chip);
        }
        self.text.clear();
        self.rejected = None;
        self.open = false;
        cx.notify();
        true
    }

    /// Enter/comma on the raw text: chippable input becomes a chip, anything
    /// else is reported as rejected instead of silently keeping Send off.
    pub fn commit_text(&mut self, cx: &mut Context<Self>) {
        let text = self.text.clone();
        if self.add_chip(&text, cx) {
            return;
        }
        if !text.trim().is_empty() {
            self.rejected = Some(text.trim().to_owned());
            cx.notify();
        }
    }

    /// Picks the active suggestion (Enter/Tab with the dropdown open).
    pub fn commit_active_suggestion(&mut self, cx: &mut Context<Self>) -> bool {
        if !self.open {
            return false;
        }
        let Some(suggestion) = self.suggestions.get(self.active).cloned() else {
            return false;
        };
        self.add_chip(&suggestion, cx)
    }

    pub fn remove_chip(&mut self, index: usize, cx: &mut Context<Self>) {
        if index < self.chips.len() {
            let removed = self.chips.remove(index);
            if let Some(callback) = &self.on_chip_removed {
                callback(removed.address.as_str());
            }
            cx.notify();
        }
    }

    /// Removes all chips (when recomputing reply recipients or restoring).
    pub fn clear_chips(&mut self, cx: &mut Context<Self>) {
        self.chips.clear();
        self.text.clear();
        self.rejected = None;
        self.open = false;
        cx.notify();
    }

    /// Backspace on empty input removes the last chip.
    pub fn backspace(&mut self, cx: &mut Context<Self>) {
        if self.text.is_empty() && !self.chips.is_empty() {
            if let Some(removed) = self.chips.pop()
                && let Some(callback) = &self.on_chip_removed
            {
                callback(removed.address.as_str());
            }
            cx.notify();
        }
    }

    pub fn move_active(&mut self, delta: isize, cx: &mut Context<Self>) {
        if !self.open || self.suggestions.is_empty() {
            return;
        }
        let last = self.suggestions.len() - 1;
        self.active = if delta >= 0 {
            (self.active + 1).min(last)
        } else {
            self.active.saturating_sub(1)
        };
        cx.notify();
    }

    /// Whether the autocomplete popup is open.
    pub fn is_open(&self) -> bool {
        self.open
    }

    /// Dismisses the autocomplete popup without committing or closing the
    /// composer (Escape).
    pub fn dismiss_suggestions(&mut self, cx: &mut Context<Self>) {
        if self.open {
            self.open = false;
            cx.notify();
        }
    }

    /// Applies one key press to the field. Returns `true` when the key was
    /// consumed. Adds Tab (commit), Escape (dismiss the popup only) and ⌘V
    /// (paste) to the existing Enter/comma/arrows/Backspace/typing handling.
    pub fn handle_key(&mut self, event: &gpui::KeyDownEvent, cx: &mut Context<Self>) -> bool {
        let key = &event.keystroke;
        // ⌘V pastes clipboard text into the field.
        if key.modifiers.platform && key.key == "v" {
            let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) else {
                return false;
            };
            let mut current = self.text.clone();
            current.push_str(&text);
            self.set_text(&current, cx);
            return true;
        }
        if key.modifiers.platform || key.modifiers.control {
            return false;
        }
        match key.key.as_str() {
            "enter" | "tab" => {
                // Enter/Tab pick the active suggestion, else commit the text.
                if !self.commit_active_suggestion(cx) {
                    self.commit_text(cx);
                }
                true
            }
            "escape" => {
                // Only consume Escape when the popup is open; otherwise let
                // the composer's Esc cascade close the composer.
                if self.open {
                    self.dismiss_suggestions(cx);
                    true
                } else {
                    false
                }
            }
            "," | ";" => {
                self.commit_text(cx);
                true
            }
            "up" => {
                self.move_active(-1, cx);
                true
            }
            "down" => {
                self.move_active(1, cx);
                true
            }
            "backspace" if self.text.is_empty() => {
                self.backspace(cx);
                true
            }
            _ => {
                let mut text = self.text.clone();
                if !crate::keyboard::edit_line(&mut text, event) {
                    return false;
                }
                self.set_text(&text, cx);
                true
            }
        }
    }

    /// Blur-commit: losing focus confirms the raw text. When the popup is
    /// open the user is picking a suggestion, so only the popup is dismissed.
    pub fn commit_on_blur(&mut self, cx: &mut Context<Self>) {
        if self.open {
            self.dismiss_suggestions(cx);
            return;
        }
        if !self.text.trim().is_empty() {
            self.commit_text(cx);
        }
    }
}

impl gpui::Render for RecipientInput {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // Blur-commit: when the field loses focus, confirm the raw text (or
        // just dismiss the popup when the user is picking a suggestion).
        // Wired once; the subscription lives in the struct.
        if self.blur_subscription.is_none() {
            self.blur_subscription =
                Some(cx.on_focus_out(&self.focus, window, |this, _, _, cx| {
                    this.commit_on_blur(cx);
                }));
        }
        let p = self.env.palette();
        let chips = self.chips.clone();
        let suggestions = self.suggestions.clone();
        let active = self.active;
        let open = self.open;
        div()
            .debug_selector(|| "recipient-input".into())
            .track_focus(&self.focus)
            .on_mouse_down(
                gpui::MouseButton::Left,
                cx.listener(|this, _, window, _| window.focus(&this.focus)),
            )
            .on_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, _, cx| {
                if this.handle_key(event, cx) {
                    cx.stop_propagation();
                }
            }))
            .flex_none()
            .flex()
            .flex_col()
            .gap_1()
            .on_action(cx.listener(|this, _: &RecipientCommit, _, cx| {
                if !this.commit_active_suggestion(cx) {
                    this.commit_text(cx);
                }
            }))
            .on_action(cx.listener(|this, _: &RecipientBackspace, _, cx| {
                this.backspace(cx);
            }))
            .on_action(cx.listener(|this, _: &RecipientSuggestionNext, _, cx| {
                this.move_active(1, cx);
            }))
            .on_action(cx.listener(|this, _: &RecipientSuggestionPrev, _, cx| {
                this.move_active(-1, cx);
            }))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_1()
                    .child(
                        div()
                            .w(px(32.))
                            .flex_none()
                            .text_sm()
                            .text_color(rgb(p.text3))
                            .child(self.label.clone()),
                    )
                    .children(chips.iter().enumerate().map(|(index, chip)| {
                        let address = chip.address.as_str().to_owned();
                        div()
                            .debug_selector(|| "recipient-chip".into())
                            .id(("recipient-chip", index))
                            .flex()
                            .items_center()
                            .gap_1()
                            .px_2()
                            .py_1()
                            .rounded_md()
                            .bg(rgb(if chip.doubtful {
                                p.accent_subtle
                            } else {
                                p.hover
                            }))
                            .text_sm()
                            .text_color(rgb(if chip.doubtful { p.accent } else { p.text }))
                            .child(address.clone())
                            .child(
                                div()
                                    .debug_selector(|| "recipient-chip-remove".into())
                                    .id(("recipient-chip-remove", index))
                                    .cursor_pointer()
                                    .text_color(rgb(p.text3))
                                    .hover(|el| el.text_color(rgb(p.danger)))
                                    .on_click(cx.listener(
                                        move |this, _: &gpui::ClickEvent, _, cx| {
                                            this.remove_chip(index, cx);
                                        },
                                    ))
                                    .child("×"),
                            )
                    }))
                    .child(
                        div()
                            .debug_selector(|| "recipient-text".into())
                            .flex_1()
                            .min_w(px(120.))
                            .text_sm()
                            .text_color(rgb(if self.text.is_empty() {
                                p.text3
                            } else {
                                p.text
                            }))
                            .child(if self.text.is_empty() {
                                self.env.label("E-Mail-Adresse", "Email address").to_owned()
                            } else {
                                self.text.clone()
                            }),
                    ),
            )
            .when_some(self.rejected.clone(), |el, rejected| {
                el.child(
                    div()
                        .debug_selector(|| "recipient-rejected".into())
                        .text_sm()
                        .text_color(rgb(p.danger))
                        .child(format!(
                            "{}: {rejected}",
                            self.env
                                .label("Keine gültige Adresse", "Not a valid address")
                        )),
                )
            })
            .when(open && !suggestions.is_empty(), |el| {
                el.child(
                    div()
                        .debug_selector(|| "recipient-suggestions".into())
                        .flex()
                        .flex_col()
                        .rounded_md()
                        .border_1()
                        .border_color(rgb(p.border))
                        .bg(rgb(p.raised))
                        .overflow_hidden()
                        .children(suggestions.iter().enumerate().map(|(index, suggestion)| {
                            let suggestion = suggestion.clone();
                            let label = suggestion.clone();
                            div()
                                .debug_selector(|| "recipient-suggestion".into())
                                .id(("recipient-suggestion", index))
                                .cursor_pointer()
                                .px_3()
                                .py_1()
                                .text_sm()
                                .bg(rgb(if index == active {
                                    p.selected
                                } else {
                                    p.raised
                                }))
                                .hover(|el| el.bg(rgb(p.hover)))
                                .on_click(cx.listener(move |this, _: &gpui::ClickEvent, _, cx| {
                                    this.add_chip(&suggestion, cx);
                                }))
                                .child(label)
                        })),
                )
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::{Mode, Theme};
    use ferripost_core::Language;
    use gpui::TestAppContext;

    #[test]
    fn address_classification_matches_the_renderer() {
        assert_eq!(
            classify_address("ferris@ferripost.example"),
            AddressQuality::Ok
        );
        assert_eq!(classify_address("  a@b.c  "), AddressQuality::Ok);
        assert_eq!(
            classify_address("ferris@localhost"),
            AddressQuality::Doubtful
        );
        assert_eq!(classify_address("a@b"), AddressQuality::Doubtful);
        assert_eq!(classify_address("no-at-sign"), AddressQuality::Invalid);
        assert_eq!(classify_address(""), AddressQuality::Invalid);
        assert!(is_chippable_address("ferris@localhost"));
        assert!(!is_chippable_address("nope"));
        assert!(is_doubtful_address("ferris@localhost"));
        assert!(!is_doubtful_address("ferris@ferripost.example"));
    }

    #[test]
    fn parse_addresses_splits_free_form_input() {
        assert_eq!(
            parse_addresses("a@x.example, b@y.example; c@z.example\nnot-an-address"),
            ["a@x.example", "b@y.example", "c@z.example"]
        );
        assert!(parse_addresses("nothing here").is_empty());
    }

    #[test]
    fn chips_are_validated_email_addresses() {
        let chip = RecipientChip::parse("ferris@ferripost.example,").expect("valid chip");
        assert_eq!(chip.address.as_str(), "ferris@ferripost.example");
        assert!(!chip.doubtful);
        let doubtful = RecipientChip::parse("ferris@localhost").expect("doubtful chip");
        assert!(doubtful.doubtful);
        assert!(RecipientChip::parse("not-an-address").is_err());
        assert!(RecipientChip::parse("a b@c.example").is_err());
    }

    #[gpui::test]
    fn recipient_input_renders_chips_warnings_and_suggestions(cx: &mut TestAppContext) {
        for theme in [Theme::Ferripost, Theme::Paper] {
            let env = ComposerEnv::new(theme, Mode::Light, Language::En);
            let (view, cx) = cx.add_window_view(|_, cx| RecipientInput::new(env, "To", cx));
            cx.run_until_parked();
            assert!(cx.debug_bounds("recipient-input").is_some());

            view.update(cx, |input, cx| {
                assert!(input.add_chip("ferris@ferripost.example", cx));
                assert!(input.add_chip("lena@localhost", cx));
                // Duplicates are ignored, invalid input is not a chip.
                assert!(input.add_chip("FERRIS@ferripost.example", cx));
                assert!(!input.add_chip("not-an-address", cx));
                input.set_text("nope", cx);
                input.commit_text(cx);
            });
            cx.run_until_parked();
            view.read_with(cx, |input, _| {
                assert_eq!(input.chips().len(), 2);
                assert!(input.chips()[1].doubtful);
                assert_eq!(input.rejected(), Some("nope"));
                // The rejected raw text has no '@', so it parses to no candidate.
                assert_eq!(
                    input.all_addresses(),
                    ["ferris@ferripost.example", "lena@localhost"]
                );
            });
            assert!(cx.debug_bounds("recipient-chip").is_some());
            assert!(cx.debug_bounds("recipient-rejected").is_some());

            view.update(cx, |input, cx| {
                input.set_text("len", cx);
                input.set_suggestions(
                    vec![
                        "lena@ferripost.example".to_owned(),
                        "ferris@ferripost.example".to_owned(),
                    ],
                    cx,
                );
            });
            cx.run_until_parked();
            // The already-chipped ferris address is filtered out of the dropdown.
            view.read_with(cx, |input, _| {
                assert_eq!(input.suggestions.len(), 1);
                assert!(input.open);
            });
            assert!(cx.debug_bounds("recipient-suggestions").is_some());
            view.update(cx, |input, cx| {
                assert!(input.commit_active_suggestion(cx));
                assert_eq!(input.chips().len(), 3);
                // Backspace on empty input removes the last chip.
                input.backspace(cx);
                assert_eq!(input.chips().len(), 2);
                input.remove_chip(0, cx);
                assert_eq!(input.chips().len(), 1);
            });
        }
    }

    fn char_event(c: &str) -> gpui::KeyDownEvent {
        gpui::KeyDownEvent {
            keystroke: gpui::Keystroke {
                modifiers: gpui::Modifiers::default(),
                key: c.to_owned(),
                key_char: Some(c.to_owned()),
            },
            is_held: false,
        }
    }

    fn key_event(key: &str) -> gpui::KeyDownEvent {
        gpui::KeyDownEvent {
            keystroke: gpui::Keystroke {
                modifiers: gpui::Modifiers::default(),
                key: key.to_owned(),
                key_char: None,
            },
            is_held: false,
        }
    }

    #[gpui::test]
    fn recipient_input_tab_commits_and_escape_dismisses_popup(cx: &mut TestAppContext) {
        let env = ComposerEnv::new(Theme::Ferripost, Mode::Light, Language::En);
        let (view, cx) = cx.add_window_view(|_, cx| RecipientInput::new(env, "To", cx));
        cx.run_until_parked();

        // Typing then Tab commits the raw text as a chip.
        view.update(cx, |input, cx| {
            for c in ["a", "@", "b", ".", "c"] {
                assert!(input.handle_key(&char_event(c), cx));
            }
            assert_eq!(input.text(), "a@b.c");
            assert!(input.handle_key(&key_event("tab"), cx));
        });
        view.read_with(cx, |input, _| {
            assert_eq!(input.chips().len(), 1);
            assert_eq!(input.chips()[0].address.as_str(), "a@b.c");
            assert!(input.text().is_empty());
        });

        // With the popup open, Escape dismisses only the popup (consumed).
        view.update(cx, |input, cx| {
            input.set_text("len", cx);
            input.set_suggestions(vec!["lena@ferripost.example".to_owned()], cx);
            assert!(input.is_open());
            assert!(input.handle_key(&key_event("escape"), cx));
            assert!(!input.is_open());
            // The text is preserved; the composer stays open.
            assert_eq!(input.text(), "len");
        });

        // With the popup closed, Escape is NOT consumed (Esc cascade closes).
        view.update(cx, |input, cx| {
            assert!(!input.handle_key(&key_event("escape"), cx));
        });

        // Tab with the popup open picks the active suggestion.
        view.update(cx, |input, cx| {
            input.set_text("len", cx);
            input.set_suggestions(vec!["lena@ferripost.example".to_owned()], cx);
            assert!(input.handle_key(&key_event("tab"), cx));
        });
        view.read_with(cx, |input, _| {
            assert!(
                input
                    .chips()
                    .iter()
                    .any(|chip| chip.address.as_str() == "lena@ferripost.example")
            );
        });

        // Blur with raw text and no popup commits it. Clear the (now stale)
        // suggestions first so the popup stays closed.
        view.update(cx, |input, cx| {
            input.set_suggestions(Vec::new(), cx);
            input.set_text("solo@example.com", cx);
            assert!(!input.is_open());
            input.commit_on_blur(cx);
        });
        view.read_with(cx, |input, _| {
            assert!(
                input
                    .chips()
                    .iter()
                    .any(|chip| chip.address.as_str() == "solo@example.com")
            );
        });

        // Blur with the popup open only dismisses it (suggestion picking).
        view.update(cx, |input, cx| {
            input.set_text("new", cx);
            input.set_suggestions(vec!["new@ferripost.example".to_owned()], cx);
            assert!(input.is_open());
            input.commit_on_blur(cx);
            assert!(!input.is_open());
            // The raw text is NOT committed while picking a suggestion.
            assert_eq!(input.text(), "new");
        });
    }
}
