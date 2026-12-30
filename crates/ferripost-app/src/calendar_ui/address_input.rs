//! A field for addresses with suggestions from the address book and the mail
//! history: for guests, and for people an event is sent to for information.

use ferripost_core::EmailAddress;
use gpui::prelude::*;
use gpui::{
    App, Context, Div, FocusHandle, FontWeight, MouseButton, Window, deferred, div, px, rgb,
};

use super::event_editor::EventEditor;
use crate::one_line::one_line;
use crate::text_edit::TextField;
use crate::type_scale::TypeScale as _;
use crate::ui_kit::Look;

const MAX_SUGGESTIONS: usize = 6;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContactSuggestion {
    pub email: String,
    pub name: Option<String>,
}

/// Which of the editor's two address fields.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AddressTarget {
    Guests,
    Information,
}

pub struct AddressInput {
    text: String,
    focus: FocusHandle,
    was_focused: bool,
    suggestions: Vec<ContactSuggestion>,
    active: usize,
}

impl AddressInput {
    pub fn new(cx: &mut Context<EventEditor>) -> Self {
        Self {
            text: String::new(),
            focus: cx.focus_handle(),
            was_focused: false,
            suggestions: Vec::new(),
            active: 0,
        }
    }

    pub fn clear(&mut self) {
        self.text.clear();
        self.suggestions.clear();
        self.active = 0;
    }

    pub fn focus(&self, window: &mut Window, cx: &mut App) {
        window.focus(&self.focus, cx);
    }

    fn chosen(&self) -> Option<&ContactSuggestion> {
        self.suggestions.get(self.active)
    }
}

/// The address in lower case, if it is one.
pub(super) fn valid_address(text: &str) -> Option<String> {
    let text = text.trim();
    let text = text
        .get(..7)
        .filter(|scheme| scheme.eq_ignore_ascii_case("mailto:"))
        .map_or(text, |_| &text[7..]);
    let address = EmailAddress::parse(text).ok()?;
    let (_, domain) = text.rsplit_once('@')?;
    domain
        .contains('.')
        .then(|| address.as_str().to_lowercase())
}

impl EventEditor {
    fn address_input(&mut self, target: AddressTarget) -> &mut AddressInput {
        match target {
            AddressTarget::Guests => &mut self.guest_input,
            AddressTarget::Information => &mut self.information_input,
        }
    }

    /// Suggestions for the field that asked last.
    pub fn set_contact_suggestions(
        &mut self,
        suggestions: Vec<ContactSuggestion>,
        cx: &mut Context<Self>,
    ) {
        let target = self.address_target;
        let fresh: Vec<ContactSuggestion> = suggestions
            .into_iter()
            .filter(|contact| !self.is_taken(target, &contact.email))
            .take(MAX_SUGGESTIONS)
            .collect();
        let input = self.address_input(target);
        input.suggestions = fresh;
        input.active = 0;
        cx.notify();
    }

    fn address_typed(
        &mut self,
        target: AddressTarget,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.address_target = target;
        let input = self.address_input(target);
        input.text = text.to_owned();
        let query = text.trim();
        if query.is_empty() {
            input.suggestions.clear();
        } else if let Some(ask) = self.on_query_contacts.clone() {
            ask(query, window, cx);
        }
        cx.notify();
    }

    fn pick_address(&mut self, target: AddressTarget, email: &str, name: Option<&str>) {
        self.address_input(target).clear();
        match target {
            AddressTarget::Guests => self.add_guest(email, name),
            AddressTarget::Information => self.add_information_recipient(email),
        }
    }

    /// Leaving a field does not lose a complete address.
    pub(super) fn commit_left_addresses(&mut self, window: &Window) {
        for target in [AddressTarget::Guests, AddressTarget::Information] {
            let input = self.address_input(target);
            let focused = input.focus.is_focused(window);
            let left = std::mem::replace(&mut input.was_focused, focused) && !focused;
            if !left {
                continue;
            }
            input.suggestions.clear();
            if let Some(email) = valid_address(&input.text) {
                self.pick_address(target, &email, None);
            }
        }
    }

    fn address_key(
        &mut self,
        target: AddressTarget,
        event: &gpui::KeyDownEvent,
        cx: &mut Context<Self>,
    ) {
        let input = self.address_input(target);
        let last = input.suggestions.len().checked_sub(1);
        match (event.keystroke.key.as_str(), last) {
            ("down", Some(last)) => input.active = (input.active + 1).min(last),
            ("up", Some(_)) => input.active = input.active.saturating_sub(1),
            ("escape", Some(_)) => input.suggestions.clear(),
            ("enter" | "," | ";", _) if !event.keystroke.modifiers.secondary(cx) => {
                if let Some(contact) = input.chosen().cloned() {
                    self.pick_address(target, &contact.email, contact.name.as_deref());
                } else if let Some(email) = valid_address(&input.text) {
                    self.pick_address(target, &email, None);
                }
            }
            _ => return,
        }
        // The key must not save or close the editor, nor land in the text.
        cx.stop_propagation();
        cx.notify();
    }

    pub(super) fn render_address_input(
        &self,
        target: AddressTarget,
        placeholder: &'static str,
        cx: &mut Context<Self>,
    ) -> Div {
        let input = match target {
            AddressTarget::Guests => &self.guest_input,
            AddressTarget::Information => &self.information_input,
        };
        let look = Look::new(self.env.theme, self.env.palette());
        let view = cx.weak_entity();
        let field = TextField::new(&input.focus, &input.text, look.palette)
            .focus_handle(&input.focus)
            .placeholder(placeholder)
            .max_chars(200)
            .compact()
            .on_change(move |text, window, cx| {
                let _ = view.update(cx, |editor, cx| {
                    editor.address_typed(target, text, window, cx);
                });
            });
        let selector = match target {
            AddressTarget::Guests => "attendee-add",
            AddressTarget::Information => "publish-to-input",
        };
        div()
            .debug_selector(move || selector.into())
            .relative()
            .mb(px(6.))
            .capture_key_down(cx.listener(move |editor, event, _, cx| {
                editor.address_key(target, event, cx);
            }))
            .child(field)
            .when(!input.suggestions.is_empty(), |el| {
                el.child(deferred(render_suggestions(target, input, look, cx)).with_priority(2))
            })
    }
}

fn render_suggestions(
    target: AddressTarget,
    input: &AddressInput,
    look: Look,
    cx: &mut Context<EventEditor>,
) -> impl IntoElement {
    let p = look.palette;
    let rows = input.suggestions.iter().enumerate().map(|(i, contact)| {
        let picked = contact.clone();
        let name = contact.name.clone();
        div()
            .id(("contact-suggest", i))
            .debug_selector(move || format!("contact-suggest-{i}"))
            .flex()
            .items_baseline()
            .gap(px(8.))
            .px(px(12.))
            .py(px(6.))
            .fs_sm()
            .line_tight()
            .cursor_pointer()
            .when(i == input.active, |el| el.bg(rgb(p.selected)))
            .on_mouse_move(cx.listener(move |editor, _, _, cx| {
                let input = editor.address_input(target);
                if input.active != i {
                    input.active = i;
                    cx.notify();
                }
            }))
            // Mouse down comes before the field loses the keyboard.
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |editor, _, window, cx| {
                    cx.stop_propagation();
                    window.prevent_default();
                    editor.pick_address(target, &picked.email, picked.name.as_deref());
                    editor.address_input(target).focus(window, cx);
                    cx.notify();
                }),
            )
            .map(|el| match name {
                Some(name) => el
                    .child(
                        div()
                            .min_w_0()
                            .font_weight(FontWeight::MEDIUM)
                            .child(one_line(name)),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .text_color(rgb(p.text2))
                            .child(one_line(contact.email.clone())),
                    ),
                None => el.child(div().min_w_0().child(one_line(contact.email.clone()))),
            })
    });
    look.popup()
        .debug_selector(|| "attendee-autocomplete".into())
        .absolute()
        .top_full()
        .left_0()
        .mt(px(4.))
        .w_full()
        .children(rows)
}

#[cfg(test)]
mod tests {
    use super::valid_address;

    #[test]
    fn only_complete_addresses_become_guests() {
        assert_eq!(
            valid_address(" mailto:Ada@Example.test "),
            Some("ada@example.test".into())
        );
        for text in ["", "ada", "ada@", "ada@host", "Ada <ada@example.test>", "ä"] {
            assert_eq!(valid_address(text), None, "{text}");
        }
    }
}
