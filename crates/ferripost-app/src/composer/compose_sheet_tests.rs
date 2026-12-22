//! Headless tests for [`super::compose_sheet`] (kept in a sibling module so
//! the view file stays well under the crate's 800-line limit).

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, SystemTime};

use ferripost_core::Language;
use gpui::TestAppContext;

use super::ComposerEnv;
use super::attachments::{AddRejection, OutgoingAttachment};
use super::compose_sheet::{ComposeSheet, ComposeSheetEvent, RecipientField, ToggleBcc, ToggleCc};
use super::from_picker::AccountSummary;
use super::outgoing::SendBlocker;
use super::send_state::{CancelResult, ComposerPhase, PendingSend, RestoredDraft};
use crate::theme::{Mode, Theme};

fn accounts() -> Vec<AccountSummary> {
    vec![AccountSummary {
        id: 1,
        name: "Privat".to_owned(),
        email: "ferris@ferripost.example".to_owned(),
    }]
}

fn file(key: &str, size: u64) -> OutgoingAttachment {
    OutgoingAttachment::file(
        key.to_owned(),
        format!("{key}.pdf"),
        "application/pdf".to_owned(),
        size,
        PathBuf::from(format!("/tmp/{key}.pdf")),
    )
}

#[gpui::test]
fn sheet_renders_and_guards_send_in_both_themes(cx: &mut TestAppContext) {
    for theme in [Theme::Ferripost, Theme::Paper] {
        let env = ComposerEnv::new(theme, Mode::Light, Language::En);
        let (view, cx) = cx.add_window_view(|window, cx| {
            let sheet = ComposeSheet::new(env, accounts(), cx);
            window.focus(&sheet.focus_handle());
            sheet
        });
        let events = Rc::new(RefCell::new(Vec::new()));
        let captured = events.clone();
        let _subscription = view.update(cx, |_, cx| {
            cx.subscribe_self(move |_, event: &ComposeSheetEvent, _| {
                captured.borrow_mut().push(event.clone());
            })
        });
        cx.run_until_parked();
        for selector in [
            "compose-sheet",
            "compose-subject",
            "ferris-bar",
            "editor-body",
            "from-picker-trigger",
            "recipient-input",
            "compose-send",
            "toggle-cc",
        ] {
            assert!(cx.debug_bounds(selector).is_some(), "missing {selector}");
        }

        // ⌘⇧C / ⌘⇧B expand the CC/BCC rows.
        cx.dispatch_action(ToggleCc);
        cx.dispatch_action(ToggleBcc);
        cx.run_until_parked();

        // No recipient: the send is held back with a warning.
        view.update(cx, |sheet, cx| sheet.send(cx));
        cx.run_until_parked();
        view.read_with(cx, |sheet, _| {
            assert_eq!(sheet.last_send_blocked(), Some(SendBlocker::NoRecipient));
        });
        assert!(cx.debug_bounds("send-warning").is_some());
        assert!(events.borrow().is_empty());

        // With a recipient but an attachment mention and no attachment:
        // the first press warns, the second sends anyway.
        view.update(cx, |sheet, cx| {
            sheet
                .recipient_input(RecipientField::To)
                .update(cx, |input, cx| {
                    input.add_chip("lena@ferripost.example", cx);
                });
            sheet.set_subject("Plan", cx);
            sheet.editor().update(cx, |editor, cx| {
                editor.insert_text("Siehe Anhang", cx);
            });
            sheet.send(cx);
        });
        cx.run_until_parked();
        view.read_with(cx, |sheet, _| {
            assert_eq!(
                sheet.last_send_blocked(),
                Some(SendBlocker::AttachmentMentioned)
            );
        });
        assert!(events.borrow().is_empty());
        assert!(
            cx.debug_bounds("encryption-toggle").is_some(),
            "a mail with a recipient says how it is protected"
        );
        view.update(cx, |sheet, cx| sheet.send(cx));
        cx.run_until_parked();
        {
            let captured = events.borrow();
            assert_eq!(captured.len(), 1);
            let ComposeSheetEvent::Send(draft) = &captured[0] else {
                panic!("expected Send");
            };
            assert_eq!(draft.to, ["lena@ferripost.example"]);
            assert_eq!(draft.subject, "Plan");
            assert_eq!(draft.from_addr, "ferris@ferripost.example");
            assert_eq!(draft.text_body, "Siehe Anhang");
            // The safe-subset HTML survived the fail-closed sanitizer.
            assert!(draft.html_body.contains("Siehe Anhang"));
            assert!(!draft.html_body.contains("<script>"));
            assert!(draft.attachments.is_empty());
        }
        view.read_with(cx, |sheet, _| {
            assert_eq!(sheet.phase(), ComposerPhase::Sending);
        });
    }
}

#[gpui::test]
fn attachment_caps_and_undo_send_restore(cx: &mut TestAppContext) {
    let env = ComposerEnv::new(Theme::Ferripost, Mode::Light, Language::De);
    let (view, cx) = cx.add_window_view(|_, cx| ComposeSheet::new(env, accounts(), cx));
    cx.run_until_parked();

    // 21 offered files: 20 fit, the rest is reported, never dropped silently.
    let offered: Vec<OutgoingAttachment> = (0..21).map(|i| file(&format!("f{i}"), 1024)).collect();
    view.update(cx, |sheet, cx| {
        assert_eq!(
            sheet.add_attachments(offered, cx),
            Some(AddRejection::TooMany)
        );
        assert_eq!(sheet.attachments().len(), 20);
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("compose-attachments").is_some());
    assert!(cx.debug_bounds("attachment-warning").is_some());
    // A too-large offer is rejected as well (after freeing a slot).
    view.update(cx, |sheet, cx| {
        sheet.remove_attachment("f0", cx);
        assert_eq!(sheet.attachments().len(), 19);
        assert_eq!(
            sheet.add_attachments(vec![file("big", 18 * 1024 * 1024)], cx),
            Some(AddRejection::TooLarge)
        );
        assert_eq!(sheet.attachments().len(), 19);
    });

    // Undo-send: begin a countdown, then undo inside the window.
    let now = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000);
    view.update(cx, |sheet, cx| {
        sheet.set_subject("Entwurf", cx);
        sheet.begin_send(
            PendingSend {
                outbox_id: 5,
                send_at: now + Duration::from_secs(30),
                account_id: 1,
                from_addr: "ferris@ferripost.example".to_owned(),
                subject: "Entwurf".to_owned(),
                to: vec!["lena@ferripost.example".to_owned()],
                archive: None,
                draft: RestoredDraft {
                    account_id: Some(1),
                    to: vec!["lena@ferripost.example".to_owned()],
                    subject: "Entwurf".to_owned(),
                    text_body: "Zurückholtext".to_owned(),
                    ..RestoredDraft::default()
                },
            },
            now,
            cx,
        );
        assert_eq!(sheet.phase(), ComposerPhase::Sending);
        let result = sheet.undo_send(now + Duration::from_secs(5), cx);
        assert!(matches!(result, CancelResult::Undone(_)));
        assert_eq!(sheet.phase(), ComposerPhase::Ready);
        assert_eq!(sheet.subject(), "Entwurf");
        assert_eq!(
            sheet.editor().read(cx).document().to_plain_text(),
            "Zurückholtext"
        );
        // After the window the undo is too late.
        sheet.begin_send(
            PendingSend {
                outbox_id: 6,
                send_at: now + Duration::from_secs(30),
                account_id: 1,
                from_addr: "ferris@ferripost.example".to_owned(),
                subject: "Weg".to_owned(),
                to: vec![],
                archive: None,
                draft: RestoredDraft::default(),
            },
            now,
            cx,
        );
        assert_eq!(
            sheet.undo_send(now + Duration::from_secs(31), cx),
            CancelResult::TooLate
        );
    });
}

#[gpui::test]
fn keyboard_editing_and_encryption_guard(cx: &mut TestAppContext) {
    let (sheet, cx) = cx.add_window_view(|window, cx| {
        let view = ComposeSheet::new(
            ComposerEnv::new(Theme::Ferripost, Mode::Dark, Language::En),
            accounts(),
            cx,
        );
        window.focus(&view.editor().read(cx).focus_handle());
        view
    });
    cx.run_until_parked();
    cx.simulate_keystrokes("cmd-b a b backspace c cmd-shift-f");
    cx.run_until_parked();
    sheet.read_with(cx, |sheet, cx| {
        let editor = sheet.editor();
        assert_eq!(
            editor.read(cx).document().to_safe_html(),
            "<p><b>ac</b></p>"
        );
        assert!(editor.read(cx).is_format_bar_visible());
    });
    sheet.update(cx, |sheet, cx| {
        sheet
            .recipient_input(RecipientField::To)
            .update(cx, |input, cx| {
                input.add_chip("recipient@example.invalid", cx)
            });
        sheet.encryption().update(cx, |toggle, cx| {
            toggle
                .set_encrypt(Some(true), cx)
                .expect("enable encryption")
        });
        sheet.send(cx);
        assert_eq!(
            sheet.last_send_blocked(),
            Some(SendBlocker::EncryptionBlocked)
        );
    });
}
