use chrono::NaiveDate;
use ferripost_core::{Language, person_name};
use gpui::{Entity, TestAppContext, VisualTestContext};

use super::*;
use crate::composer::{
    ComposeSheet, ComposerEnv, ForwardMessage, RecipientField, SendBlocker, forward_body,
};
use crate::theme::{Mode, Theme};

fn template(html: &str, text: &str) -> MailTemplate {
    MailTemplate {
        body_text: text.to_owned(),
        body_html: html.to_owned(),
        ..MailTemplate::default()
    }
}

fn values(name: &str) -> TemplateValues {
    TemplateValues {
        person: person_name(name, "cw@kunde.example"),
        today: NaiveDate::from_ymd_opt(2026, 3, 5).expect("date"),
    }
}

fn forwarded(own: &str) -> String {
    let message = ForwardMessage {
        body_text: Some("Take {this} out".to_owned()),
        ..ForwardMessage::default()
    };
    format!("{own}{}", forward_body(&message, Language::En))
}

#[test]
fn a_template_stands_at_the_cursor_and_its_first_gap_is_selected() {
    let mut doc = RichDocument::from_plain_text("Start End");
    doc.set_cursor(6);
    let offer = template(
        "<p>Hallo <b>{Vorname}</b>, {Betrag} bis {Tag}. </p>",
        "Hallo {Vorname}, {Betrag} bis {Tag}. ",
    );
    insert(&mut doc, &offer, &values("Clara Weber"));
    assert_eq!(
        doc.to_safe_html(),
        "<p>Start Hallo <b>Clara</b>, {Betrag} bis {Tag}. End</p>"
    );
    assert_eq!(doc.selected_text(), "{Betrag}");
    // Typing replaces the gap, and Tab goes on to the next one.
    doc.insert_text("5 €");
    let next = next_gap(&doc).expect("a gap");
    doc.select(next);
    assert_eq!(doc.selected_text(), "{Tag}");
    let first = next_gap(&doc).expect("a gap");
    assert_eq!(
        doc.selection(),
        Some(first),
        "the last one is the first one"
    );
    doc.insert_text("Montag");
    assert_eq!(next_gap(&doc), None);
    while doc.undo() {}
    assert_eq!(doc.to_plain_text(), "Start End");
}

#[test]
fn a_forwarded_mail_stays_below_the_template_and_has_no_gaps() {
    let hello = template("", "Hello {name}");
    let body = forwarded("");
    for own in ["", "For you."] {
        let mut doc = RichDocument::from_plain_text(&forwarded(own));
        insert(&mut doc, &hello, &values("Clara Weber"));
        let head = if own.is_empty() {
            "Hello Clara Weber"
        } else {
            "For you.\n\nHello Clara Weber"
        };
        assert_eq!(doc.to_plain_text(), format!("{head}{body}"));
        assert_eq!(doc.selection(), None);
        assert!(open_gaps(doc.to_plain_text()).is_empty());
    }
}

fn sheet(cx: &mut TestAppContext) -> (Entity<ComposeSheet>, &mut VisualTestContext) {
    let env = ComposerEnv::new(Theme::Ferripost, Mode::Light, Language::En);
    let (sheet, cx) = cx.add_window_view(|_, cx| {
        let mut sheet = ComposeSheet::new(env, Vec::new(), cx);
        sheet.look_up_names_with(Rc::new(|address| {
            person_name(address.split('@').next()?, address)
        }));
        sheet
    });
    cx.simulate_resize(gpui::size(gpui::px(900.), gpui::px(900.)));
    (sheet, cx)
}

fn address(sheet: &Entity<ComposeSheet>, to: &[&str], cx: &mut VisualTestContext) {
    let field = sheet.read_with(cx, |sheet, _| sheet.recipient_input(RecipientField::To));
    let to: Vec<String> = to
        .iter()
        .map(|name| format!("{name}@kunde.example"))
        .collect();
    field.update(cx, |field, cx| field.set_chips(&to, cx));
}

fn text(sheet: &Entity<ComposeSheet>, cx: &mut VisualTestContext) -> String {
    sheet.read_with(cx, |sheet, cx| {
        let editor = sheet.editor();
        editor.read(cx).document().to_plain_text().to_owned()
    })
}

fn hello() -> MailTemplate {
    MailTemplate {
        subject: "For {first name}".to_owned(),
        ..template("", "Hello {first name}, see you {day}")
    }
}

#[gpui::test]
fn a_name_is_filled_in_only_for_one_recipient(cx: &mut TestAppContext) {
    let (sheet, cx) = sheet(cx);
    address(&sheet, &["clara", "tom"], cx);
    sheet.update(cx, |sheet, cx| sheet.insert_template(&hello(), cx));
    assert_eq!(text(&sheet, cx), "Hello {first name}, see you {day}");
    sheet.update(cx, |sheet, cx| sheet.clear_fields(cx));
    address(&sheet, &["clara"], cx);
    sheet.update(cx, |sheet, cx| sheet.insert_template(&hello(), cx));
    assert_eq!(text(&sheet, cx), "Hello Clara, see you {day}");
    sheet.read_with(cx, |sheet, _| assert_eq!(sheet.subject(), "For Clara"));
    // A subject that the user wrote stays.
    sheet.update(cx, |sheet, cx| {
        sheet.set_subject("Mine", cx);
        sheet.insert_template(&hello(), cx);
        assert_eq!(sheet.subject(), "Mine");
    });
}

#[gpui::test]
fn a_mail_with_gaps_asks_and_fill_in_leads_to_them(cx: &mut TestAppContext) {
    let (sheet, cx) = sheet(cx);
    sheet.update(cx, |sheet, cx| sheet.insert_template(&hello(), cx));
    address(&sheet, &["clara"], cx);
    let press = |cx: &mut VisualTestContext| {
        sheet.update(cx, |sheet, cx| sheet.send(cx));
        cx.run_until_parked();
        sheet.read_with(cx, |sheet, _| sheet.last_send_blocked())
    };
    let open = |gaps: &[&str]| {
        let gaps = gaps.iter().map(|gap| (*gap).to_owned()).collect();
        Some(SendBlocker::OpenPlaceholders(gaps))
    };
    let click = |id: &'static str, cx: &mut VisualTestContext| {
        let button = cx.debug_bounds(id).expect(id);
        cx.simulate_click(button.center(), gpui::Modifiers::default());
        cx.run_until_parked();
    };
    assert_eq!(press(cx), open(&["{first name}", "{day}"]));
    click("fill-gaps", cx);
    sheet.read_with(cx, |sheet, _| {
        assert_eq!(sheet.last_send_blocked(), None);
        assert_eq!(sheet.phase(), ComposerPhase::Idle, "nothing was sent");
        assert_eq!(sheet.subject(), "For Clara");
    });
    // The gap has the keyboard: what is typed replaces it.
    cx.simulate_input("on Monday");
    assert_eq!(text(&sheet, cx), "Hello Clara, see you on Monday");
    sheet.update(cx, |sheet, cx| sheet.set_subject("About {topic}", cx));
    assert_eq!(press(cx), open(&["{topic}"]));
    click("fill-gaps", cx);
    cx.simulate_input("!");
    sheet.read_with(cx, |sheet, _| {
        assert_ne!(
            sheet.subject(),
            "About {topic}",
            "the subject has the keyboard"
        );
    });
    assert_eq!(text(&sheet, cx), "Hello Clara, see you on Monday");
}

#[gpui::test]
fn tab_goes_from_gap_to_gap(cx: &mut TestAppContext) {
    let (sheet, cx) = sheet(cx);
    let two = template("", "{one} and {two}");
    sheet.update(cx, |sheet, cx| sheet.insert_template(&two, cx));
    cx.run_until_parked();
    cx.simulate_input("1");
    cx.simulate_keystrokes("tab");
    cx.simulate_input("2");
    assert_eq!(text(&sheet, cx), "1 and 2");
}

#[gpui::test]
fn only_the_own_words_become_a_template(cx: &mut TestAppContext) {
    let (sheet, cx) = sheet(cx);
    sheet.update(cx, |sheet, cx| {
        sheet.set_subject("Fwd: Plan", cx);
        sheet.editor().update(cx, |editor, cx| {
            let doc = RichDocument::from_plain_text(&forwarded("For you."));
            editor.set_document(doc, cx);
        });
        let kept = sheet.as_template(cx);
        assert_eq!((&*kept.body_text, &*kept.subject), ("For you.", ""));
        assert_eq!(kept.body_html, "<p>For you.</p>");
        sheet.editor().update(cx, |editor, cx| {
            editor.set_document(RichDocument::from_plain_text("Hi\n"), cx);
        });
        let kept = sheet.as_template(cx);
        assert_eq!((&*kept.body_text, &*kept.subject), ("Hi", "Fwd: Plan"));
    });
}
