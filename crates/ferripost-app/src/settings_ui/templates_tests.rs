use std::cell::RefCell;
use std::rc::Rc;

use gpui::{TestAppContext, VisualTestContext};

use super::*;
use crate::settings_ui::rows::SettingsPageId;

type Saved = Rc<RefCell<Vec<TemplateAction>>>;

fn view(cx: &mut TestAppContext) -> (Entity<SettingsView>, Saved, &mut VisualTestContext) {
    let (view, cx) = cx.add_window_view(|_, cx| {
        let mut view = SettingsView::new(cx);
        view.page = SettingsPageId::Mail;
        view.templates.show(vec![MailTemplate {
            id: 4,
            name: "Thanks".to_owned(),
            body_text: "Thank you".to_owned(),
            ..MailTemplate::default()
        }]);
        view
    });
    let saved = Saved::default();
    let seen = saved.clone();
    view.update(cx, |_, cx| {
        cx.subscribe_self(move |_, action: &SettingsAction, _| {
            if let SettingsAction::Template(action) = action {
                seen.borrow_mut().push(action.clone());
            }
        })
        .detach();
    });
    cx.simulate_resize(gpui::size(px(1200.), px(1400.)));
    cx.run_until_parked();
    (view, saved, cx)
}

fn click(id: &'static str, cx: &mut VisualTestContext) {
    let bounds = cx.debug_bounds(id).expect(id);
    cx.simulate_click(bounds.center(), gpui::Modifiers::default());
    cx.run_until_parked();
}

fn pause(cx: &mut VisualTestContext) {
    let pause = std::time::Duration::from_millis(500);
    cx.executor().advance_clock(pause);
    cx.run_until_parked();
}

fn stored(saved: &Saved) -> Vec<MailTemplate> {
    let actions = saved.take();
    let stored = actions.into_iter().map(|action| match action {
        TemplateAction::Save(template) => template,
        TemplateAction::Delete(id) => panic!("deleted {id}"),
    });
    stored.collect()
}

#[gpui::test]
fn a_new_template_is_stored_while_it_is_typed(cx: &mut TestAppContext) {
    let (view, saved, cx) = view(cx);
    click("template-new", cx);
    pause(cx);
    assert!(stored(&saved).is_empty(), "an empty one is not stored");
    click("template-name", cx);
    cx.simulate_input("Offer");
    assert!(stored(&saved).is_empty(), "not with every letter");
    pause(cx);
    let first = stored(&saved);
    assert_eq!((first.len(), first[0].id), (1, 0));
    assert_eq!(first[0].name, "Offer");
    view.update(cx, |view, cx| view.template_saved(&first[0], Some(9), cx));

    click("editor-body", cx);
    cx.simulate_input("Hello ");
    click("{first name}", cx);
    cx.simulate_input("!");
    // Leaving does not wait for the pause.
    click("template-done", cx);
    let second = stored(&saved);
    assert_eq!((second.len(), second[0].id), (1, 9));
    assert_eq!(second[0].body_text, "Hello {first name}!");
    view.read_with(cx, |view, _| assert!(view.templates.open.is_none()));
    pause(cx);
    assert!(stored(&saved).is_empty());
}

#[gpui::test]
fn what_could_not_be_stored_is_tried_again(cx: &mut TestAppContext) {
    let (view, saved, cx) = view(cx);
    click("template-row-4", cx);
    pause(cx);
    assert!(stored(&saved).is_empty(), "opening changes nothing");
    click("editor-body", cx);
    cx.simulate_input("x");
    pause(cx);
    let first = stored(&saved);
    view.update(cx, |view, cx| view.template_saved(&first[0], None, cx));
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert_eq!(stored(&saved), first);
}

#[gpui::test]
fn deleting_takes_two_clicks(cx: &mut TestAppContext) {
    let (view, saved, cx) = view(cx);
    click("template-row-4", cx);
    click("template-delete", cx);
    assert!(saved.borrow().is_empty());
    // Going on with the text takes the first click back.
    click("template-name", cx);
    cx.simulate_input("a");
    click("template-delete", cx);
    let only_saved = |saved: &Saved| stored(saved).len() <= 1;
    assert!(only_saved(&saved));
    click("template-delete", cx);
    let actions = saved.take();
    assert!(matches!(actions[..], [TemplateAction::Delete(4)]));
    pause(cx);
    assert!(saved.borrow().is_empty(), "it does not come back");
    view.read_with(cx, |view, _| assert!(view.templates.list.is_empty()));
}
