//! Recipient chip input.
//!
//! Chips are validated with `ferripost_core::EmailAddress::parse`. "Doubtful"
//! addresses (@ without a dot in the domain) keep their chip but are marked in
//! accent; invalid input never becomes a chip and shows a warning instead of
//! silently keeping Send off. The autocomplete dropdown is a slot the parent
//! fills from the contact history.

use crate::one_line::one_line;
use crate::type_scale::TypeScale as _;
use std::rc::Rc;
use std::sync::LazyLock;

use ferripost_core::i18n::{StringKey, fmt};
use ferripost_core::{AppError, EmailAddress};
use gpui::{Context, FocusHandle, Window, actions, div, prelude::*, px, rgb};
use regex::Regex;

use super::ComposerEnv;
use crate::chrome::sidebar::tooltip_for;
use crate::text_edit::TextField;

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

/// A known contact offered while typing.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Suggestion {
    pub address: String,
    pub name: Option<String>,
}

/// What the shell needs to know about a recipient field.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum RecipientEvent {
    /// The unconfirmed text changed: look up contacts.
    Typed(String),
    /// Addresses were added or removed.
    Changed,
}

impl gpui::EventEmitter<RecipientEvent> for RecipientInput {}

/// One recipient field (To, CC or BCC) with chips and an autocomplete slot.
pub struct RecipientInput {
    pub(crate) env: ComposerEnv,
    focus: FocusHandle,
    placeholder: Option<StringKey>,
    /// Shows chips only, without a text field.
    fixed: bool,
    chips: Vec<RecipientChip>,
    /// Raw, not yet confirmed input text.
    text: String,
    /// Confirmed text that is no address (never becomes a chip).
    rejected: Option<String>,
    suggestions: Vec<Suggestion>,
    active: usize,
    open: bool,
    /// Keeps the blur-commit focus listener alive (created on first render).
    blur: crate::ui_kit::BlurWatch,
    /// Fired with the address whenever a chip is removed (for `↺` restore).
    on_chip_removed: Option<ChipRemovedHandler>,
}

impl RecipientInput {
    pub fn new(env: ComposerEnv, cx: &mut Context<Self>) -> Self {
        Self {
            env,
            focus: cx.focus_handle(),
            placeholder: None,
            fixed: false,
            chips: Vec::new(),
            text: String::new(),
            rejected: None,
            suggestions: Vec::new(),
            active: 0,
            open: false,
            blur: Default::default(),
            on_chip_removed: None,
        }
    }

    pub fn placeholder(mut self, placeholder: StringKey) -> Self {
        self.placeholder = Some(placeholder);
        self
    }

    /// Shows the addresses only, without a text field.
    pub fn fixed(mut self) -> Self {
        self.fixed = true;
        self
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

    /// Whether the field holds text that is no address and would be left out.
    pub fn is_half_typed(&self) -> bool {
        SPLIT_RE
            .split(&self.text)
            .map(str::trim)
            .any(|part| !part.is_empty() && EmailAddress::parse(part).is_err())
    }

    pub fn set_text(&mut self, text: &str, cx: &mut Context<Self>) {
        self.text = text.to_owned();
        self.rejected = None;
        self.active = 0;
        // The old suggestions stay until the new ones arrive, unless the field
        // is empty.
        self.open = !text.trim().is_empty() && !self.suggestions.is_empty();
        cx.emit(RecipientEvent::Typed(text.trim().to_owned()));
        cx.notify();
    }

    /// Fills the autocomplete dropdown slot (from the contact history).
    /// Addresses already chipped are filtered out.
    pub fn set_suggestions(&mut self, suggestions: Vec<Suggestion>, cx: &mut Context<Self>) {
        let taken: Vec<String> = self
            .chips
            .iter()
            .map(|chip| chip.address.as_str().to_lowercase())
            .collect();
        self.suggestions = suggestions
            .into_iter()
            .filter(|s| !taken.contains(&s.address.to_lowercase()))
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
        self.suggestions.clear();
        self.rejected = None;
        self.open = false;
        cx.emit(RecipientEvent::Changed);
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
        self.add_chip(&suggestion.address, cx)
    }

    pub fn remove_chip(&mut self, index: usize, cx: &mut Context<Self>) {
        if index < self.chips.len() {
            let removed = self.chips.remove(index);
            if let Some(callback) = &self.on_chip_removed {
                callback(removed.address.as_str());
            }
            cx.emit(RecipientEvent::Changed);
            cx.notify();
        }
    }

    /// Puts `new` in the place of an address, or takes the address out.
    pub(super) fn replace_address(&mut self, old: &str, new: Option<&str>, cx: &mut Context<Self>) {
        let is_old = |address: &str| address.eq_ignore_ascii_case(old);
        // It may still be in the text field.
        let typed = parse_addresses(&self.text);
        if typed.iter().any(|address| is_old(address)) {
            for address in typed {
                self.add_chip(&address, cx);
            }
        }
        let found = |chip: &RecipientChip| is_old(chip.address.as_str());
        if let Some(index) = self.chips.iter().position(found) {
            self.remove_chip(index, cx);
            if let Some(new) = new {
                self.add_chip(new, cx);
            }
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

    /// Replaces the chips and what was typed.
    pub fn set_chips(&mut self, addresses: &[String], cx: &mut Context<Self>) {
        self.clear_chips(cx);
        for address in addresses {
            self.add_chip(address, cx);
        }
    }

    /// Backspace on empty input removes the last chip.
    pub fn backspace(&mut self, cx: &mut Context<Self>) {
        if self.text.is_empty() && !self.chips.is_empty() {
            if let Some(removed) = self.chips.pop()
                && let Some(callback) = &self.on_chip_removed
            {
                callback(removed.address.as_str());
            }
            cx.emit(RecipientEvent::Changed);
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

    /// Enter, Tab and separators confirm the text; the arrow keys walk
    /// through the suggestions. Returns `true` when the key was used.
    fn handle_key(&mut self, event: &gpui::KeyDownEvent, cx: &mut Context<Self>) -> bool {
        if event.keystroke.modifiers.platform || event.keystroke.modifiers.control {
            return false;
        }
        match event.keystroke.key.as_str() {
            // Pick the active suggestion, else commit the text.
            "enter" if !self.commit_active_suggestion(cx) => self.commit_text(cx),
            "enter" => {}
            "tab" if self.text.trim().is_empty() => return false,
            "tab" if !self.commit_active_suggestion(cx) => self.commit_text(cx),
            "tab" => {}
            // Without a popup the composer closes.
            "escape" if self.open => self.dismiss_suggestions(cx),
            "," | ";" => self.commit_text(cx),
            "up" => self.move_active(-1, cx),
            "down" => self.move_active(1, cx),
            "backspace" if self.text.is_empty() => self.backspace(cx),
            _ => return false,
        }
        true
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
        self.blur.keep(window, |window| {
            cx.on_focus_out(&self.focus, window, |this, _, _, cx| {
                this.commit_on_blur(cx);
            })
        });
        if self.fixed {
            return self.render_fixed(cx).into_any_element();
        }
        let look = self.env.look();
        let p = look.palette;
        let placeholder = self
            .placeholder
            .filter(|_| self.chips.is_empty())
            .map_or("", |key| self.env.t(key));
        div()
            .debug_selector(|| "recipient-input".into())
            .relative()
            .on_mouse_down(
                gpui::MouseButton::Left,
                cx.listener(|this, _, window, cx| window.focus(&this.focus, cx)),
            )
            .on_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, _, cx| {
                if this.handle_key(event, cx) {
                    cx.stop_propagation();
                }
            }))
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
                    .gap(px(6.))
                    .children(self.render_chips(cx))
                    .child(
                        div()
                            .debug_selector(|| "recipient-text".into())
                            .flex_1()
                            .min_w(px(140.))
                            .py(px(2.))
                            .fs_md()
                            .child(
                                TextField::bound(
                                    &self.focus,
                                    &self.text,
                                    p,
                                    cx,
                                    |input, text, cx| {
                                        input.set_text(text, cx);
                                    },
                                )
                                .placeholder(placeholder),
                            ),
                    ),
            )
            .when_some(self.rejected.clone(), |el, rejected| {
                el.child(
                    div()
                        .debug_selector(|| "recipient-rejected".into())
                        .fs_sm()
                        .text_color(rgb(p.accent))
                        .child(fmt(
                            self.env.language,
                            StringKey::ComposeInvalidAddr,
                            &[("addr", rejected.as_str())],
                        )),
                )
            })
            .when(self.open && !self.suggestions.is_empty(), |el| {
                el.child(gpui::deferred(self.render_suggestions(cx)).with_priority(1))
            })
            .into_any_element()
    }
}

impl RecipientInput {
    fn render_chips(&self, cx: &mut Context<Self>) -> Vec<gpui::AnyElement> {
        let look = self.env.look();
        let p = look.palette;
        let chip_element = |(index, chip): (usize, &RecipientChip)| {
            let address = chip.address.as_str().to_owned();
            let (border, text) = if chip.doubtful {
                (p.accent, p.accent)
            } else {
                (p.border, p.text)
            };
            let label = fmt(
                self.env.language,
                StringKey::ComposeDoubtfulAddr,
                &[("addr", address.as_str())],
            );
            div()
                .debug_selector(|| "recipient-chip".into())
                .id(("recipient-chip", index))
                .max_w_full()
                .flex()
                .items_center()
                .gap(px(4.))
                .pl(px(if self.fixed { 5. } else { 8. }))
                .pr(px(4.))
                .py(px(1.))
                .border_1()
                .border_color(rgb(border))
                .rounded(look.small())
                .bg(rgb(p.pane))
                .fs_xs()
                .text_color(rgb(if self.fixed { p.text2 } else { text }))
                .when(chip.doubtful, |el| {
                    el.tooltip(tooltip_for(label, None, self.env.language))
                })
                .child(div().min_w_0().child(one_line(address)))
                .child(
                    div()
                        .debug_selector(|| "recipient-chip-remove".into())
                        .id(("recipient-chip-remove", index))
                        .flex_none()
                        .px(px(2.))
                        .cursor_pointer()
                        .text_color(rgb(if chip.doubtful { p.accent } else { p.text2 }))
                        .hover(|el| el.text_color(rgb(p.accent)))
                        .on_click(cx.listener(move |this, _: &gpui::ClickEvent, _, cx| {
                            this.remove_chip(index, cx);
                        }))
                        .when(self.fixed, |el| {
                            let hint = fmt(
                                self.env.language,
                                StringKey::ReplyDropRecipient,
                                &[("addr", chip.address.as_str())],
                            );
                            el.tooltip(tooltip_for(hint, None, self.env.language))
                        })
                        .child("×"),
                )
                .into_any_element()
        };
        self.chips.iter().enumerate().map(chip_element).collect()
    }

    /// Chips without a text field, as on the first line of a reply.
    fn render_fixed(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.env.palette();
        div()
            .debug_selector(|| "recipient-input".into())
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(4.))
            .children(self.render_chips(cx))
            .when(self.chips.is_empty(), |el| {
                el.child(
                    div()
                        .debug_selector(|| "recipient-none".into())
                        .fs_xs()
                        .italic()
                        .text_color(rgb(p.text2))
                        .child(self.env.t(StringKey::ReplyNoRecipient)),
                )
            })
    }

    fn render_suggestions(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let look = self.env.look();
        let p = look.palette;
        let rows = self.suggestions.iter().enumerate().map(|(index, contact)| {
            let address = contact.address.clone();
            let name = contact.name.clone();
            div()
                .debug_selector(|| "recipient-suggestion".into())
                .id(("recipient-suggestion", index))
                .cursor_pointer()
                .flex()
                .items_baseline()
                .gap(px(8.))
                .px(px(12.))
                .py(px(8.))
                .when(index == self.active, |el| el.bg(rgb(p.accent_subtle)))
                .on_mouse_move(cx.listener(move |this, _, _, cx| {
                    if this.active != index {
                        this.active = index;
                        cx.notify();
                    }
                }))
                // Mouse down comes before the field loses the keyboard.
                .on_mouse_down(gpui::MouseButton::Left, {
                    let address = address.clone();
                    cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        window.prevent_default();
                        this.add_chip(&address, cx);
                        window.focus(&this.focus, cx);
                    })
                })
                .map(|el| match name {
                    Some(name) => el
                        .child(
                            div()
                                .min_w_0()
                                .fs_md()
                                .font_weight(gpui::FontWeight::MEDIUM)
                                .child(one_line(name)),
                        )
                        .child(
                            div()
                                .min_w_0()
                                .fs_sm()
                                .text_color(rgb(p.text2))
                                .child(one_line(address)),
                        ),
                    None => el.child(div().min_w_0().fs_md().child(one_line(address))),
                })
        });
        div()
            .absolute()
            .top_full()
            .left_0()
            .mt(px(6.))
            .w(px(448.))
            .max_w_full()
            .child(
                look.popup()
                    .debug_selector(|| "recipient-suggestions".into())
                    .children(rows),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::{Mode, Theme};
    use ferripost_core::Language;
    use gpui::TestAppContext;

    fn contact(address: &str) -> Suggestion {
        Suggestion {
            address: address.to_owned(),
            name: None,
        }
    }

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
            let (view, cx) = cx.add_window_view(|_, cx| RecipientInput::new(env, cx));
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
                        contact("lena@ferripost.example"),
                        contact("ferris@ferripost.example"),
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

    #[gpui::test]
    fn recipient_input_tab_commits_and_escape_dismisses_popup(cx: &mut TestAppContext) {
        let env = ComposerEnv::new(Theme::Ferripost, Mode::Light, Language::En);
        let (view, cx) = cx.add_window_view(|_, cx| RecipientInput::new(env, cx));
        cx.run_until_parked();

        let focus = view.read_with(cx, |input, _| input.focus_handle());
        cx.update(|window, cx| window.focus(&focus, cx));
        // Typing then Tab commits the raw text as a chip.
        cx.simulate_input("a@b.c");
        view.read_with(cx, |input, _| assert_eq!(input.text(), "a@b.c"));
        cx.simulate_keystrokes("tab");
        view.read_with(cx, |input, _| {
            assert_eq!(input.chips().len(), 1);
            assert_eq!(input.chips()[0].address.as_str(), "a@b.c");
            assert!(input.text().is_empty());
        });

        // With the popup open, Escape dismisses only the popup (consumed).
        view.update(cx, |input, cx| {
            input.set_text("len", cx);
            input.set_suggestions(vec![contact("lena@ferripost.example")], cx);
            assert!(input.is_open());
        });
        cx.simulate_keystrokes("escape");
        view.read_with(cx, |input, _| {
            assert!(!input.is_open());
            // The text is preserved; the composer stays open.
            assert_eq!(input.text(), "len");
        });

        // Tab with the popup open picks the active suggestion.
        view.update(cx, |input, cx| {
            input.set_text("len", cx);
            input.set_suggestions(vec![contact("lena@ferripost.example")], cx);
        });
        cx.simulate_keystrokes("tab");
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
            input.set_suggestions(vec![contact("new@ferripost.example")], cx);
            assert!(input.is_open());
            input.commit_on_blur(cx);
            assert!(!input.is_open());
            // The raw text is NOT committed while picking a suggestion.
            assert_eq!(input.text(), "new");
        });
    }
}
