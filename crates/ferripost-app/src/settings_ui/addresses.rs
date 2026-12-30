//! Settings › Accounts: the addresses an account writes from, and the
//! mailboxes of others that its sign-in opens.

use ferripost_core::i18n::{StringKey, t};
use ferripost_db::repos::SharedRoot;
use gpui::{Context, Div, IntoElement, div, prelude::*, px, rgb};

use super::events::{AccountAction, SettingsAction};
use super::page::{SettingRow, setting};
use super::rows::{NoteTone, help, link_button, note_line, stack, strong_button};
use super::{AccountEntry, SettingsView, SharedOffer};
use crate::text_edit::TextField;
use crate::theme::Palette;
use crate::type_scale::TypeScale as _;
use crate::ui_kit::Look;

/// A sender name that is being typed. Without an address it belongs to the
/// address of the account itself.
struct NameEdit {
    account: u64,
    sender: Option<i64>,
    text: String,
}

/// An address that is about to be added.
struct NewSender {
    account: u64,
    email: String,
    name: String,
    error: Option<String>,
}

/// A mailbox that could be added.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MailboxChoice {
    /// What the server calls it. Empty when only its address opens it.
    pub name: String,
    /// The address, as far as it is known or typed.
    pub email: String,
    pub root: Option<SharedRoot>,
}

impl MailboxChoice {
    /// A mailbox that the server lists by its folder. Its name is often the
    /// address already.
    pub fn found(name: String, root: SharedRoot) -> Self {
        let mut found = Self {
            name,
            email: String::new(),
            root: Some(root),
        };
        if found.address_is_known() {
            found.email.clone_from(&found.name);
        }
        found
    }

    fn address_is_known(&self) -> bool {
        ferripost_core::EmailAddress::parse(&self.name).is_ok()
    }
}

enum Search {
    Running,
    Found(Vec<MailboxChoice>),
    Failed(String),
}

struct SharedPanel {
    account: u64,
    search: Search,
    /// The one that is being added.
    adding: Option<usize>,
    error: Option<String>,
}

#[derive(Default)]
pub(crate) struct AddressPanel {
    name: Option<NameEdit>,
    new_sender: Option<NewSender>,
    shared: Option<SharedPanel>,
}

impl SettingsView {
    #[cfg(test)]
    pub(crate) fn shared_failure(&self) -> Option<&str> {
        match &self.addresses.shared.as_ref()?.search {
            Search::Failed(error) => Some(error),
            _ => None,
        }
    }

    fn type_sender_name(
        &mut self,
        account: u64,
        sender: Option<i64>,
        text: &str,
        cx: &mut Context<Self>,
    ) {
        self.addresses.name = Some(NameEdit {
            account,
            sender,
            text: text.to_owned(),
        });
        let name = text.trim().to_owned();
        let timer = format!("sender-name-{account}-{}", sender.unwrap_or_default());
        self.save_soon(timer, cx, move |view, cx| {
            let entry = view.state.accounts.iter_mut().find(|a| a.id == account);
            if let Some(entry) = entry {
                let kept = match sender {
                    None => Some(&mut entry.sender_name),
                    Some(id) => {
                        let mut all = entry.senders.iter_mut();
                        all.find(|known| known.id == id)
                            .map(|known| known.name.get_or_insert_default())
                    }
                };
                if let Some(kept) = kept {
                    kept.clone_from(&name);
                }
            }
            cx.emit(SettingsAction::Account(AccountAction::NameSender {
                account_id: account as i64,
                sender_id: sender,
                name,
            }));
        });
    }

    fn submit_sender(&mut self, cx: &mut Context<Self>) {
        let Some(new) = &mut self.addresses.new_sender else {
            return;
        };
        if new.email.trim().is_empty() {
            return;
        }
        new.error = None;
        cx.emit(SettingsAction::Account(AccountAction::AddSender {
            account_id: new.account as i64,
            email: new.email.clone(),
            name: new.name.clone(),
        }));
        cx.notify();
    }

    /// The address is stored, or `error` says why not.
    pub(crate) fn sender_added(&mut self, error: Option<String>, cx: &mut Context<Self>) {
        match error {
            None => self.addresses.new_sender = None,
            error => {
                if let Some(new) = &mut self.addresses.new_sender {
                    new.error = error;
                }
            }
        }
        cx.notify();
    }

    pub(crate) fn search_shared(&mut self, account: &AccountEntry, cx: &mut Context<Self>) {
        let by_address = account.shared_offer == SharedOffer::ByAddress;
        self.addresses.shared = Some(SharedPanel {
            account: account.id,
            search: if by_address {
                Search::Found(vec![MailboxChoice {
                    name: String::new(),
                    email: String::new(),
                    root: None,
                }])
            } else {
                Search::Running
            },
            adding: None,
            error: None,
        });
        if !by_address {
            cx.emit(SettingsAction::Account(AccountAction::FindShared {
                account_id: account.id as i64,
            }));
        }
        cx.notify();
    }

    /// The server's answer to [`AccountAction::FindShared`].
    pub(crate) fn shared_found(
        &mut self,
        account: u64,
        found: Result<Vec<MailboxChoice>, String>,
        cx: &mut Context<Self>,
    ) {
        let panel = self.addresses.shared.as_mut();
        if let Some(panel) = panel.filter(|panel| panel.account == account) {
            panel.search = match found {
                Ok(found) => Search::Found(found),
                Err(error) => Search::Failed(error),
            };
            cx.notify();
        }
    }

    fn add_shared(&mut self, position: usize, cx: &mut Context<Self>) {
        let Some(panel) = &mut self.addresses.shared else {
            return;
        };
        let Search::Found(found) = &panel.search else {
            return;
        };
        let choice = found.get(position);
        let Some(choice) = choice.filter(|choice| !choice.email.trim().is_empty()) else {
            return;
        };
        if panel.adding.is_some() {
            return;
        }
        panel.adding = Some(position);
        panel.error = None;
        cx.emit(SettingsAction::Account(AccountAction::AddShared {
            account_id: panel.account as i64,
            mailbox: choice.clone(),
        }));
        cx.notify();
    }

    /// The mailbox was added, or `error` says why not.
    pub(crate) fn shared_added(
        &mut self,
        account: u64,
        error: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let panel = self.addresses.shared.as_mut();
        let Some(panel) = panel.filter(|panel| panel.account == account) else {
            return;
        };
        let added = panel.adding.take();
        panel.error = error;
        if let (None, Some(added), Search::Found(found)) = (&panel.error, added, &mut panel.search)
        {
            if added < found.len() {
                found.remove(added);
            }
            if found.is_empty() {
                self.addresses.shared = None;
            }
        }
        cx.notify();
    }
}

/// The addresses of an account with the name that goes along with each.
pub(super) fn senders_row(
    view: &SettingsView,
    account: &AccountEntry,
    p: &'static Palette,
    cx: &mut Context<SettingsView>,
) -> SettingRow {
    let lang = view.state.language;
    let id = account.id;
    let new = view.addresses.new_sender.as_ref();
    let new = new.filter(|new| new.account == id);
    let label = if new.is_some() {
        StringKey::Cancel
    } else {
        StringKey::SetSenderAdd
    };
    let open = new.is_some();
    let add = link_button(p, ("sender-add", id), t(lang, label))
        .debug_selector(move || format!("sender-add-{id}"))
        .on_click(cx.listener(move |view, _, window, cx| {
            view.addresses.new_sender = (!open).then(|| NewSender {
                account: id,
                email: String::new(),
                name: String::new(),
                error: None,
            });
            if !open {
                window.focus(&view.field(format!("new-sender-{id}"), cx), cx);
            }
            cx.notify();
        }));
    let own = sender_line(
        view,
        account,
        None,
        &account.email,
        &account.sender_name,
        p,
        cx,
    );
    let more = account.senders.iter().map(|sender| {
        let name = sender.name.as_deref().unwrap_or_default();
        sender_line(view, account, Some(sender.id), &sender.email, name, p, cx)
    });
    let more: Vec<Div> = more.collect();
    let form = new.map(|new| new_sender_form(view, new, p, cx));
    setting(&view.state, "senders", t(lang, StringKey::SetSenders))
        .desc(t(lang, StringKey::SetSendersDesc))
        .control(add)
        .below(stack().gap(px(6.)).child(own).children(more).children(form))
}

fn sender_line(
    view: &SettingsView,
    account: &AccountEntry,
    sender: Option<i64>,
    email: &str,
    name: &str,
    p: &'static Palette,
    cx: &mut Context<SettingsView>,
) -> Div {
    let lang = view.state.language;
    let id = account.id;
    let key = sender.map_or_else(|| format!("own-{id}"), |sender| sender.to_string());
    let typed = view.addresses.name.as_ref();
    let typed = typed.filter(|edit| (edit.account, edit.sender) == (id, sender));
    let name = typed.map_or(name, |edit| edit.text.as_str());
    // Without a name of its own, an address goes out with that of the account.
    let placeholder = match (sender, account.sender_name.as_str()) {
        (Some(_), name) if !name.is_empty() => name,
        _ => t(lang, StringKey::SetSenderName),
    };
    let field = TextField::bound(
        &view.field(format!("sender-name-{key}"), cx),
        name,
        p,
        cx,
        move |view, text, cx| view.type_sender_name(id, sender, text, cx),
    )
    .max_chars(80)
    .placeholder(placeholder.to_owned())
    .boxed();
    let remove = sender.map(|sender| {
        let label = t(lang, StringKey::IvCallRemove);
        link_button(p, ("sender-remove", sender.unsigned_abs()), label)
            .debug_selector(move || format!("sender-remove-{sender}"))
            .on_click(cx.listener(move |_, _, _, cx| {
                cx.emit(SettingsAction::Account(AccountAction::RemoveSender {
                    sender_id: sender,
                }));
            }))
    });
    div()
        .flex()
        .items_center()
        .gap(px(12.))
        .child(
            div()
                .debug_selector(move || format!("sender-name-{key}"))
                .flex_none()
                .w(px(220.))
                .child(field),
        )
        .child(address_text(email, p))
        .children(remove)
}

fn address_text(email: &str, p: &'static Palette) -> Div {
    div()
        .flex_1()
        .min_w_0()
        .fs_md()
        .text_color(rgb(p.text))
        .child(crate::one_line::one_line(email.to_owned()))
}

fn new_sender_form(
    view: &SettingsView,
    new: &NewSender,
    p: &'static Palette,
    cx: &mut Context<SettingsView>,
) -> Div {
    let lang = view.state.language;
    let id = new.account;
    let field = |key: &str, value: &str, placeholder, set: fn(&mut NewSender) -> &mut String| {
        let selector = format!("{key}-{id}");
        let focus = view.field(selector.clone(), cx);
        let field = TextField::bound(&focus, value, p, cx, move |view, text, _| {
            if let Some(new) = &mut view.addresses.new_sender {
                text.clone_into(set(new));
                new.error = None;
            }
        })
        .max_chars(254)
        .placeholder(t(lang, placeholder))
        .boxed();
        div().debug_selector(move || selector).child(field)
    };
    let name = field(
        "new-sender-name",
        &new.name,
        StringKey::SetSenderName,
        |n| &mut n.name,
    );
    let email = field("new-sender", &new.email, StringKey::SetSenderAddress, |n| {
        &mut n.email
    });
    let ready = !new.email.trim().is_empty();
    let look = Look::new(view.state.theme, p);
    let add = strong_button(
        look,
        "sender-save",
        t(lang, StringKey::SetSenderSave),
        ready,
    )
    .on_click(cx.listener(move |view, _, window, cx| {
        // An address that was refused can be corrected right away.
        window.focus(&view.field(format!("new-sender-{id}"), cx), cx);
        view.submit_sender(cx);
    }));
    let error = new.error.as_ref();
    stack()
        .gap(px(6.))
        .pt(px(4.))
        .on_key_down(cx.listener(|view, event: &gpui::KeyDownEvent, window, cx| {
            match event.keystroke.key.as_str() {
                "enter" => view.submit_sender(cx),
                "escape" => {
                    view.addresses.new_sender = None;
                    window.focus(&view.focus, cx);
                }
                _ => return,
            }
            cx.stop_propagation();
            cx.notify();
        }))
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(12.))
                .child(name.flex_none().w(px(220.)))
                .child(email.flex_1().min_w_0())
                .child(add),
        )
        .children(error.map(|error| {
            note_line(p, error, NoteTone::Danger)
                .debug_selector(|| "sender-error".into())
                .mt_0()
                .pt(px(0.))
        }))
        .child(help(p, t(lang, StringKey::SetSenderHint)))
}

/// Finds and adds the mailboxes that others share with this account.
pub(super) fn shared_row(
    view: &SettingsView,
    account: &AccountEntry,
    p: &'static Palette,
    cx: &mut Context<SettingsView>,
) -> Option<SettingRow> {
    if account.shared_offer == SharedOffer::None {
        return None;
    }
    let lang = view.state.language;
    let id = account.id;
    let panel = view.addresses.shared.as_ref();
    let panel = panel.filter(|panel| panel.account == id);
    let label = match (panel, account.shared_offer) {
        (Some(_), _) => StringKey::Cancel,
        (None, SharedOffer::ByAddress) => StringKey::SetSharedAdd,
        (None, _) => StringKey::SetSharedFind,
    };
    let button = link_button(p, ("shared-find", id), t(lang, label))
        .debug_selector(move || format!("shared-find-{id}"))
        .on_click(cx.listener(move |view, _, _, cx| {
            if view
                .addresses
                .shared
                .take_if(|panel| panel.account == id)
                .is_some()
            {
                cx.notify();
                return;
            }
            let account = view.state.accounts.iter().find(|a| a.id == id).cloned();
            if let Some(account) = account {
                view.search_shared(&account, cx);
            }
        }));
    let row = setting(
        &view.state,
        "sharedMailboxes",
        t(lang, StringKey::SetShared),
    )
    .desc(t(lang, StringKey::SetSharedDesc))
    .control(button);
    Some(match panel {
        Some(panel) => row.below(shared_panel(view, panel, p, cx)),
        None => row,
    })
}

fn shared_panel(
    view: &SettingsView,
    panel: &SharedPanel,
    p: &'static Palette,
    cx: &mut Context<SettingsView>,
) -> Div {
    let lang = view.state.language;
    let body = match &panel.search {
        Search::Running => stack().child(help(p, t(lang, StringKey::SearchSearching))),
        Search::Failed(error) => {
            stack().child(note_line(p, error, NoteTone::Danger).mt_0().pt(px(0.)))
        }
        Search::Found(found) if found.is_empty() => {
            stack().child(help(p, t(lang, StringKey::SetSharedNone)))
        }
        Search::Found(found) => {
            let lines = found
                .iter()
                .enumerate()
                .map(|(i, choice)| shared_line(view, panel, i, choice, p, cx));
            let lines: Vec<Div> = lines.collect();
            stack().gap(px(6.)).children(lines)
        }
    };
    body.debug_selector(|| "shared-mailboxes".into())
        .children(panel.error.as_ref().map(|error| {
            note_line(p, error, NoteTone::Danger)
                .debug_selector(|| "shared-error".into())
                .mt_0()
                .pt(px(0.))
        }))
}

/// One mailbox: its name, its address when the server does not tell it, and
/// the button that adds it.
fn shared_line(
    view: &SettingsView,
    panel: &SharedPanel,
    position: usize,
    choice: &MailboxChoice,
    p: &'static Palette,
    cx: &mut Context<SettingsView>,
) -> Div {
    let lang = view.state.language;
    let adding = panel.adding == Some(position);
    let field = (!choice.address_is_known()).then(|| {
        let focus = view.field(format!("shared-address-{position}"), cx);
        let field = TextField::bound(&focus, &choice.email, p, cx, move |view, text, _| {
            if let Some(panel) = &mut view.addresses.shared {
                panel.error = None;
                if let Search::Found(found) = &mut panel.search
                    && let Some(choice) = found.get_mut(position)
                {
                    text.clone_into(&mut choice.email);
                }
            }
        })
        .max_chars(254)
        .placeholder(t(lang, StringKey::SetSharedAddress))
        .boxed();
        div()
            .debug_selector(move || format!("shared-address-{position}"))
            .flex_1()
            .min_w_0()
            .on_key_down(cx.listener(move |view, event: &gpui::KeyDownEvent, _, cx| {
                if event.keystroke.key == "enter" {
                    cx.stop_propagation();
                    view.add_shared(position, cx);
                }
            }))
            .child(field)
    });
    let ready = panel.adding.is_none() && !choice.email.trim().is_empty();
    let label = if adding {
        StringKey::SetSharedOpening
    } else {
        StringKey::SetSenderSave
    };
    let look = Look::new(view.state.theme, p);
    let add = strong_button(
        look,
        format!("shared-add-{position}"),
        t(lang, label),
        ready,
    )
    .on_click(cx.listener(move |view, _, _, cx| view.add_shared(position, cx)));
    div()
        .flex()
        .items_center()
        .gap(px(12.))
        .when(!choice.name.is_empty(), |el| {
            let name = address_text(&choice.name, p);
            el.child(if field.is_some() {
                div().flex().flex_none().w(px(220.)).child(name)
            } else {
                name
            })
        })
        .children(field)
        .child(add)
        .into_element()
}
