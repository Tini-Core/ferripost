use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use ferripost_core::Language;
use gpui::{Modifiers, MouseButton, TestAppContext, VisualTestContext, point, px, size};

use super::*;
use crate::theme::{Mode, Theme};

fn rows(count: usize) -> Vec<MailRowData> {
    (0..count)
        .map(|i| MailRowData {
            thread_key: format!("t{i}"),
            account_id: 1,
            account_label: "Work".to_owned(),
            account_color: 0xc3b8e0,
            sender: format!("Sender {i}"),
            subject: "Subject".to_owned(),
            date_ms: Some(1_700_000_000_000),
            unread: true,
            flagged: false,
            has_attachments: false,
            ai_priority: None,
            ai_summary: None,
            task_chip: None,
            draft_chip: false,
            wake_chip: None,
        })
        .collect()
}

fn picked(group: &RowGroup) -> Vec<String> {
    let mut keys = group.keys();
    keys.sort();
    keys
}

#[test]
fn a_range_grows_and_shrinks_around_its_start() {
    let rows = rows(9);
    let mut group = RowGroup::default();
    group.toggle("t0");
    group.toggle("t4");
    group.extend_to("t6", None, &rows);
    assert_eq!(picked(&group), ["t0", "t4", "t5", "t6"]);
    group.extend_to("t3", None, &rows);
    assert_eq!(picked(&group), ["t0", "t3", "t4"]);
    // A second range adds to what is picked by then.
    group.toggle("t7");
    group.extend_to("t8", None, &rows);
    assert_eq!(picked(&group), ["t0", "t3", "t4", "t7", "t8"]);
    group.toggle("t3");
    assert_eq!(picked(&group), ["t0", "t4", "t7", "t8"]);
}

#[test]
fn a_first_range_starts_at_the_open_mail() {
    let rows = rows(5);
    let mut group = RowGroup::default();
    group.extend_to("t3", Some("t1"), &rows);
    assert_eq!(picked(&group), ["t1", "t2", "t3"]);
    // Rows that are not in the list neither start nor end a range.
    let mut group = RowGroup::default();
    group.extend_to("gone", Some("t1"), &rows);
    assert!(group.is_empty());
    group.extend_to("t2", Some("gone"), &rows);
    assert_eq!(picked(&group), ["t2"]);
}

#[test]
fn threads_that_are_gone_do_not_come_back_with_a_range() {
    let rows = rows(4);
    let mut group = RowGroup::default();
    group.toggle("t0");
    group.toggle("t2");
    group.remove(&HashSet::from(["t0".to_owned()]));
    group.extend_to("t3", None, &rows);
    assert_eq!(picked(&group), ["t2", "t3"]);
}

struct Screen<'a> {
    list: Entity<InboxList>,
    cx: &'a mut VisualTestContext,
}

fn screen(cx: &mut TestAppContext, mbox: Mbox) -> Screen<'_> {
    let (list, cx) = cx.add_window_view(|_, _| {
        let mut list = InboxList::new(Theme::Ferripost, Mode::Light, Language::En);
        list.rows = Arc::new(rows(6));
        list.selected_key = Some("t0".to_owned());
        list.mbox = mbox;
        list
    });
    cx.simulate_resize(size(px(380.), px(800.)));
    cx.run_until_parked();
    Screen { list, cx }
}

impl Screen<'_> {
    fn click(&mut self, selector: &'static str, keys: Modifiers) {
        let bounds = self.cx.debug_bounds(selector).expect(selector);
        self.cx.simulate_click(bounds.center(), keys);
        self.cx.run_until_parked();
    }

    fn picked(&mut self) -> Vec<String> {
        self.list.read_with(self.cx, |list, _| picked(&list.group))
    }

    fn open(&mut self) -> Option<String> {
        self.list
            .read_with(self.cx, |list, _| list.selected_key.clone())
    }
}

#[gpui::test]
fn clicks_pick_rows_as_in_finder(cx: &mut TestAppContext) {
    let mut screen = screen(cx, Mbox::Inbox);
    let secondary = screen.cx.update(|_, cx| Modifiers::secondary_key(cx));
    screen.click("mail-row-t2", secondary);
    assert_eq!(screen.picked(), ["t0", "t2"], "the open mail is part of it");
    screen.click("mail-row-t4", Modifiers::shift());
    assert_eq!(screen.picked(), ["t0", "t2", "t3", "t4"]);
    screen.click("mail-row-t3", secondary);
    assert_eq!(screen.picked(), ["t0", "t2", "t4"]);
    assert_eq!(
        screen.open().as_deref(),
        Some("t0"),
        "picking opens nothing"
    );
    screen.click("mail-row-t5", Modifiers::none());
    assert!(screen.picked().is_empty(), "a plain click ends the group");
    assert_eq!(screen.open().as_deref(), Some("t5"));
}

#[gpui::test]
fn the_box_picks_a_row_without_the_open_mail(cx: &mut TestAppContext) {
    let mut screen = screen(cx, Mbox::Inbox);
    assert!(screen.cx.debug_bounds("group-bar").is_none());
    let before = screen.cx.debug_bounds("mail-row-t3").expect("row");
    screen.click("row-box-t3", Modifiers::none());
    assert_eq!(screen.picked(), ["t3"]);
    assert_eq!(screen.open().as_deref(), Some("t0"));
    assert!(screen.cx.debug_bounds("group-bar").is_some());
    // The next click must hit the row the user aimed at.
    assert_eq!(screen.cx.debug_bounds("mail-row-t3"), Some(before));
    screen.click("row-box-t5", Modifiers::shift());
    assert_eq!(screen.picked(), ["t3", "t4", "t5"]);
    screen.click("group-clear", Modifiers::none());
    assert!(screen.picked().is_empty());
}

#[gpui::test]
fn the_bar_acts_on_the_whole_group(cx: &mut TestAppContext) {
    let mut screen = screen(cx, Mbox::Inbox);
    let events = Rc::new(RefCell::new(Vec::new()));
    let seen = events.clone();
    let _events = screen.list.update(screen.cx, |_, cx| {
        cx.subscribe_self(move |_, event: &InboxActionEvent, _| {
            if let InboxActionEvent::RowAction {
                thread_keys,
                action,
            } = event
            {
                seen.borrow_mut().push((thread_keys.len(), *action));
            } else if *event == InboxActionEvent::GroupSenders {
                seen.borrow_mut().push((0, RowAction::File));
            }
        })
    });
    screen.click("row-box-t3", Modifiers::none());
    screen.click("group-all", Modifiers::none());
    assert_eq!(screen.picked().len(), 6);
    for button in [
        "group-File",
        "group-Delete",
        "group-Spam",
        "group-ToggleRead",
        "group-ToggleFlag",
    ] {
        screen.click(button, Modifiers::none());
    }
    screen.click("group-senders", Modifiers::none());
    // The buttons over a picked row mean the group, over another one only it.
    let over = |screen: &mut Screen, row: &'static str| {
        let row = screen.cx.debug_bounds(row).expect("row");
        // The first of the four buttons at the right edge of the row.
        let button = point(row.right() - px(116.), row.top() + px(25.));
        screen
            .cx
            .simulate_mouse_move(button, None::<MouseButton>, Modifiers::none());
        screen.cx.run_until_parked();
        screen.cx.simulate_click(button, Modifiers::none());
        screen.cx.run_until_parked();
    };
    over(&mut screen, "mail-row-t1");
    screen.click("row-box-t1", Modifiers::none());
    over(&mut screen, "mail-row-t1");
    assert_eq!(
        *events.borrow(),
        [
            (6, RowAction::File),
            (6, RowAction::Delete),
            (6, RowAction::Spam),
            (6, RowAction::ToggleRead),
            (6, RowAction::ToggleFlag),
            (0, RowAction::File),
            (6, RowAction::File),
            (1, RowAction::File),
        ]
    );
}

#[gpui::test]
fn sent_and_spam_offer_what_fits(cx: &mut TestAppContext) {
    let mut screen = screen(cx, Mbox::Sent);
    screen.click("row-box-t1", Modifiers::none());
    assert!(screen.cx.debug_bounds("group-File").is_none());
    assert!(screen.cx.debug_bounds("group-senders").is_none());
    assert!(screen.cx.debug_bounds("group-Delete").is_some());
    screen.list.update(screen.cx, |list, cx| {
        list.mbox = Mbox::Spam;
        cx.notify();
    });
    screen.cx.run_until_parked();
    assert!(screen.cx.debug_bounds("group-NotSpam").is_some());
}
