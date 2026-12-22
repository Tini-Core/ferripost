//! The rules for every mail, checked in the new-mail sheet and in the reply
//! card with the same code.

use std::cell::RefCell;
use std::rc::Rc;

use ferripost_core::Language;
use gpui::{Entity, Render, TestAppContext, VisualTestContext};

use super::attachments::{AddRejection, OutgoingAttachment};
use super::mail_core::{Composer, ComposerEvent};
use super::outgoing::{OutgoingDraft, SendBlocker};
use super::send_guard::CONFIRM_DELAY;
use super::send_state::ComposerPhase;
use super::{
    AccountSummary, ComposeSheet, ComposerEnv, RecipientField, RecipientInput, ReplyComposerCard,
    ReplyMessage, ReplyMode,
};
use crate::theme::{Mode, Theme};

fn env() -> ComposerEnv {
    ComposerEnv::new(Theme::Ferripost, Mode::Light, Language::En)
}

fn message(from: &str, to: &str) -> ReplyMessage {
    ReplyMessage {
        id: 7,
        from_addr: Some(from.to_owned()),
        to: vec![to.to_owned()],
        cc: Vec::new(),
        reply_to: Vec::new(),
        subject: Some("Plan".to_owned()),
    }
}

/// Runs a mail through every rule. `field` is an empty address field.
fn check_rules<C: Composer + Render>(
    composer: &Entity<C>,
    field: &Entity<RecipientInput>,
    cx: &mut VisualTestContext,
) -> OutgoingDraft {
    let sent = Rc::new(RefCell::new(Vec::new()));
    let seen = sent.clone();
    let _events = composer.update(cx, |_, cx| {
        cx.subscribe_self(move |_, event: &ComposerEvent, _| {
            if let ComposerEvent::Send(draft) = event {
                seen.borrow_mut().push((**draft).clone());
            }
        })
    });
    let press = |cx: &mut VisualTestContext| {
        composer.update(cx, |composer, cx| composer.send(cx));
        cx.run_until_parked();
        composer.read_with(cx, |composer, _| composer.last_send_blocked())
    };
    let write = |text: &str, cx: &mut VisualTestContext| {
        let editor = composer.read_with(cx, |composer, _| composer.editor());
        editor.update(cx, |editor, cx| editor.insert_text(text, cx));
    };

    assert_eq!(press(cx), Some(SendBlocker::NoRecipient));
    field.update(cx, |field, cx| field.set_text("lena@", cx));
    assert_eq!(press(cx), Some(SendBlocker::HalfTypedAddress));
    field.update(cx, |field, cx| {
        field.set_chips(&["lena@example.invalid".to_owned()], cx);
    });
    assert_eq!(press(cx), Some(SendBlocker::EmptyText));
    write("see attachment", cx);
    assert_eq!(press(cx), Some(SendBlocker::AttachmentMentioned));
    assert!(cx.debug_bounds("send-warning").is_some());
    assert_eq!(press(cx), Some(SendBlocker::AttachmentMentioned), "held");
    let encryption = composer.read_with(cx, |composer, _| composer.encryption());
    encryption.update(cx, |toggle, cx| {
        toggle.set_encrypt(Some(true), cx).expect("allowed");
    });
    assert_eq!(press(cx), Some(SendBlocker::EncryptionBlocked));
    encryption.update(cx, |toggle, cx| {
        toggle.set_encrypt(None, cx).expect("allowed");
    });

    // Files that don't fit are named, and the warning can't be missed.
    let huge = OutgoingAttachment::forward("k".into(), "a".into(), "x/y".into(), u64::MAX / 2, 1);
    let rejected = composer.update(cx, |composer, cx| composer.add_attachments(vec![huge], cx));
    cx.run_until_parked();
    assert_eq!(rejected, Some(AddRejection::TooLarge));
    assert!(cx.debug_bounds("attachment-warning").is_some());
    assert!(sent.borrow().is_empty());

    assert_eq!(press(cx), Some(SendBlocker::AttachmentMentioned));
    cx.executor().advance_clock(CONFIRM_DELAY);
    assert_eq!(press(cx), None);
    assert_eq!(press(cx), None);
    assert_eq!(sent.borrow().len(), 1, "a second press sends nothing");

    // What could not be queued stays and asks again.
    composer.update(cx, |composer, cx| {
        composer.block(SendBlocker::SendFailed, cx);
        assert_eq!(composer.phase(), ComposerPhase::Ready);
        assert_eq!(composer.snapshot(cx).text_body, "see attachment");
    });
    assert_eq!(press(cx), Some(SendBlocker::AttachmentMentioned));
    let draft = sent.borrow_mut().remove(0);
    assert_eq!(draft.to, ["lena@example.invalid"]);
    assert_eq!(draft.typed_text, "see attachment");
    assert!(draft.html_body.contains("see attachment"));
    draft
}

#[gpui::test]
fn a_new_mail_and_a_reply_follow_the_same_rules(cx: &mut TestAppContext) {
    let accounts = vec![AccountSummary {
        id: 3,
        name: "Private".to_owned(),
        email: "ferris@example.invalid".to_owned(),
    }];
    {
        let (sheet, cx) = cx.add_window_view(|_, cx| ComposeSheet::new(env(), accounts, cx));
        sheet.update(cx, |sheet, cx| sheet.set_subject("Plan", cx));
        let to = sheet.read_with(cx, |sheet, _| sheet.recipient_input(RecipientField::To));
        let draft = check_rules(&sheet, &to, cx);
        assert_eq!(draft.account_id, Some(3));
        assert_eq!(draft.from_addr, "ferris@example.invalid");
        assert_eq!((draft.thread_key, draft.reply_to_message_id), (None, None));
    }
    let (card, cx) = cx.add_window_view(|_, cx| {
        let messages = vec![message("lena@example.invalid", "ferris@example.invalid")];
        let own = vec!["ferris@example.invalid".to_owned()];
        ReplyComposerCard::new(env(), "thread-1", messages, own, ReplyMode::Reply, cx)
    });
    let to = card.read_with(cx, |card, _| card.recipient_input(false));
    to.update(cx, |field, cx| field.clear_chips(cx));
    let draft = check_rules(&card, &to, cx);
    assert_eq!(draft.subject, "Re: Plan");
    assert_eq!(draft.thread_key.as_deref(), Some("thread-1"));
    assert_eq!(draft.reply_to_message_id, Some(7));
}

/// Somebody named twice counts once on the button "Send to 2".
#[gpui::test]
fn a_reply_names_nobody_twice(cx: &mut TestAppContext) {
    let (card, cx) = cx.add_window_view(|_, cx| {
        let messages = vec![message("lena@example.invalid", "ferris@example.invalid")];
        ReplyComposerCard::new(
            env(),
            "thread-1",
            messages,
            Vec::new(),
            ReplyMode::Reply,
            cx,
        )
    });
    card.update(cx, |card, cx| {
        let to = card.recipient_addresses(cx);
        assert_eq!(to.len(), 1);
        let extra = card.recipient_fields()[2].clone();
        extra.update(cx, |field, cx| field.set_chips(&[to[0].to_uppercase()], cx));
        assert_eq!(card.recipient_addresses(cx), to);
    });
}
