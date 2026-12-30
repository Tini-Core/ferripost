use std::cell::RefCell;
use std::rc::Rc;

use gpui::{Entity, TestAppContext, VisualTestContext, size};

use super::*;

fn template(id: i64, name: &str, body: &str) -> MailTemplate {
    MailTemplate {
        id,
        name: name.to_owned(),
        body_text: body.to_owned(),
        ..MailTemplate::default()
    }
}

fn templates() -> Vec<MailTemplate> {
    vec![
        template(1, "Absage", "Leider passt es nicht."),
        template(2, "Angebot", "Anbei unser Angebot."),
        template(3, "Danke", "Vielen Dank für die Prüfung."),
        template(4, "Mahnung", "Die Rechnung ist offen."),
        template(5, "Rechnung", "Anbei die Rechnung."),
        template(6, "Termin", "Passt es Ihnen am {Tag}?"),
        template(7, "", "Bis morgen\nViele Grüße"),
    ]
}

type Events = Rc<RefCell<Vec<TemplateMenuEvent>>>;

fn menu(cx: &mut TestAppContext) -> (Entity<TemplateMenu>, Events, &mut VisualTestContext) {
    let (view, cx) = cx.add_window_view(|window, cx| {
        let mut menu = TemplateMenu::new(Theme::Ferripost, Mode::Light, Language::De, cx);
        menu.open(templates(), vec![6, 99, 2], true, cx);
        window.focus(&menu.focus, cx);
        menu
    });
    let events = Events::default();
    let seen = events.clone();
    view.update(cx, |_, cx| {
        cx.subscribe_self(move |_, event: &TemplateMenuEvent, _| {
            seen.borrow_mut().push(event.clone());
        })
        .detach();
    });
    cx.simulate_resize(size(px(1000.), px(800.)));
    cx.run_until_parked();
    (view, events, cx)
}

fn picked(events: &Events) -> Option<i64> {
    match events.borrow_mut().pop()? {
        TemplateMenuEvent::Insert(template) => Some(template.id),
        other => panic!("{other:?}"),
    }
}

#[gpui::test]
fn the_last_used_are_on_top_and_a_few_letters_find_the_rest(cx: &mut TestAppContext) {
    let (view, events, cx) = menu(cx);
    let ids = |cx: &mut VisualTestContext| {
        view.read_with(cx, |menu, _| {
            let (recent, others) = menu.matching();
            let ids = |list: Vec<&MailTemplate>| list.iter().map(|t| t.id).collect::<Vec<_>>();
            (ids(recent), ids(others))
        })
    };
    assert_eq!(ids(cx), (vec![6, 2], vec![1, 3, 4, 5, 7]));
    cx.simulate_keystrokes("enter");
    assert_eq!(picked(&events), Some(6));
    cx.simulate_keystrokes("down down enter");
    assert_eq!(picked(&events), Some(1));
    // The name counts more than the text, and umlauts are found without dots.
    cx.simulate_input("rech");
    assert_eq!(ids(cx), (vec![], vec![5, 4]));
    cx.simulate_keystrokes("enter");
    assert_eq!(picked(&events), Some(5));
    view.read_with(cx, |menu, _| {
        assert!(menu.ways().is_empty(), "a search is about templates");
    });
    view.update(cx, |menu, _| menu.search("pruf".to_owned()));
    assert_eq!(ids(cx), (vec![], vec![3]));
    view.update(cx, |menu, cx| {
        menu.search("xyz".to_owned());
        cx.notify();
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("template-no-match").is_some());
    cx.simulate_keystrokes("enter");
    assert!(events.borrow().is_empty(), "nothing fits, nothing happens");
}

#[gpui::test]
fn the_ways_below_the_templates_depend_on_what_is_there(cx: &mut TestAppContext) {
    let (view, events, cx) = menu(cx);
    for _ in 0..20 {
        cx.simulate_keystrokes("down");
    }
    cx.simulate_keystrokes("enter up enter");
    assert_eq!(
        events.take(),
        [TemplateMenuEvent::Manage, TemplateMenuEvent::FromMail]
    );
    view.update(cx, |menu, cx| menu.open(Vec::new(), Vec::new(), false, cx));
    cx.run_until_parked();
    assert!(cx.debug_bounds("template-empty").is_some());
    view.read_with(cx, |menu, _| assert_eq!(menu.ways().len(), 1));
    let create = cx.debug_bounds("template-create").expect("create");
    cx.simulate_click(create.center(), gpui::Modifiers::default());
    assert_eq!(events.take(), [TemplateMenuEvent::Create]);
}

#[test]
fn a_template_without_a_name_shows_its_first_words() {
    let unnamed = &templates()[6];
    assert_eq!(template_title(unnamed, Language::De), "Bis morgen");
    assert_eq!(template_preview(unnamed), "Viele Grüße");
    let empty = MailTemplate::default();
    assert_eq!(template_title(&empty, Language::De), "Ohne Namen");
}
