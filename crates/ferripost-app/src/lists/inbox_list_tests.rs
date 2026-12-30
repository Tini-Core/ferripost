use super::*;
use crate::lists::mail_row::EchoState;
use gpui::{Entity, TestAppContext, px, size};
use std::cell::RefCell;
use std::rc::Rc;

fn synthetic_rows(count: usize) -> Vec<MailRowData> {
    (0..count)
        .map(|i| MailRowData {
            thread_key: format!("thread-{i}"),
            account_id: (i % 3) as u64,
            account_label: format!("Account{}", i % 3),
            account_color: 0xc3b8e0,
            sender: format!("Sender {i} <sender{i}@example.com>"),
            subject: format!("Subject line number {i}"),
            date_ms: Some(1_700_000_000_000 + i as i64 * 60_000),
            unread: i % 2 == 0,
            flagged: i % 7 == 0,
            has_attachments: i % 5 == 0,
            ai_priority: match i % 6 {
                0 => Some(5),
                1 => Some(4),
                _ => None,
            },
            ai_summary: (i % 3 == 0).then(|| format!("AI summary for thread {i}")),
            task_chip: (i % 11 == 0).then(|| format!("Task · due {i}")),
            draft_chip: i % 13 == 0,
            wake_chip: (i % 17 == 0).then(|| "Back since 08:00".to_owned()),
        })
        .collect()
}

fn collect_actions(
    view: &Entity<InboxList>,
    cx: &mut gpui::VisualTestContext,
) -> (Rc<RefCell<Vec<InboxActionEvent>>>, gpui::Subscription) {
    let events = Rc::new(RefCell::new(Vec::new()));
    let captured = events.clone();
    let subscription = view.update(cx, |_, cx| {
        cx.subscribe_self(move |_, event: &InboxActionEvent, _| {
            captured.borrow_mut().push(event.clone());
        })
    });
    (events, subscription)
}

#[gpui::test]
fn inbox_list_virtualizes_a_thousand_rows_in_both_themes(cx: &mut TestAppContext) {
    for theme in [Theme::Ferripost, Theme::Paper] {
        for density in [Density::Comfortable, Density::Compact] {
            let (view, cx) = cx.add_window_view(|window, cx| {
                let mut list = InboxList::new(theme, Mode::Light, Language::En).with_focus(cx);
                list.rows = Arc::new(synthetic_rows(1000));
                list.location_label = "Inbox".to_owned();
                list.counts = MailboxCounts {
                    inbox: 1000,
                    sent: 12,
                    spam: 3,
                    snoozed: 1,
                };
                list.selected_key = Some("thread-5".to_owned());
                window.focus(list.focus.as_ref().expect("focus handle"), cx);
                list
            });
            cx.simulate_resize(size(px(1440.), px(900.)));
            cx.run_until_parked();
            assert!(
                cx.debug_bounds("inbox-list").is_some(),
                "inbox list must render {theme:?} {density:?}"
            );
            assert_eq!(view.read_with(cx, |list, _| list.item_count()), 1000);
            view.update(cx, |_, cx| cx.notify());
            cx.run_until_parked();
        }
    }
}

#[gpui::test]
fn new_mail_shows_at_the_top_but_never_moves_a_scrolled_list(cx: &mut TestAppContext) {
    let all = synthetic_rows(100);
    let (view, cx) = cx.add_window_view(|_, _| {
        let mut list = InboxList::new(Theme::Ferripost, Mode::Light, Language::En);
        list.rows = Arc::new(all[10..].to_vec());
        list
    });
    cx.simulate_resize(size(px(400.), px(700.)));
    cx.run_until_parked();
    let arrive = |from: usize, cx: &mut gpui::VisualTestContext| {
        view.update(cx, |list, cx| {
            list.rows = Arc::new(all[from..].to_vec());
            cx.notify();
        });
        cx.run_until_parked();
        view.read_with(cx, |list, _| list.scroll.logical_scroll_top().item_ix)
    };
    assert_eq!(arrive(5, cx), 0);
    view.read_with(cx, |list, _| {
        list.scroll.scroll_to(ListOffset {
            item_ix: 20,
            offset_in_item: px(0.),
        });
    });
    assert_eq!(arrive(0, cx), 25);
}

#[gpui::test]
fn empty_list_shows_the_empty_state(cx: &mut TestAppContext) {
    let (view, cx) = cx.add_window_view(|window, cx| {
        let mut list = InboxList::new(Theme::Paper, Mode::Dark, Language::De).with_focus(cx);
        list.location_label = "Posteingang".to_owned();
        window.focus(list.focus.as_ref().expect("focus handle"), cx);
        list
    });
    cx.simulate_resize(size(px(1440.), px(900.)));
    cx.run_until_parked();
    assert!(cx.debug_bounds("inbox-list").is_some());
    assert_eq!(view.read_with(cx, |list, _| list.item_count()), 0);
}

#[gpui::test]
fn sent_echoes_render_above_the_rows(cx: &mut TestAppContext) {
    let (view, cx) = cx.add_window_view(|window, cx| {
        let mut list = InboxList::new(Theme::Ferripost, Mode::Dark, Language::En).with_focus(cx);
        list.mbox = Mbox::Sent;
        list.rows = Arc::new(synthetic_rows(3));
        list.echoes = Arc::new(vec![
            SentEcho {
                outbox_id: 1,
                account_label: "A".to_owned(),
                account_color: 0xc3b8e0,
                to_name: "Ada".to_owned(),
                subject: "Hello".to_owned(),
                server: String::new(),
                state: EchoState::Sending,
            },
            SentEcho {
                outbox_id: 2,
                account_label: "A".to_owned(),
                account_color: 0xc3b8e0,
                to_name: "Bob".to_owned(),
                subject: String::new(),
                server: String::new(),
                state: EchoState::Unknown,
            },
        ]);
        list.location_label = "Sent".to_owned();
        window.focus(list.focus.as_ref().expect("focus handle"), cx);
        list
    });
    cx.simulate_resize(size(px(1440.), px(900.)));
    cx.run_until_parked();
    assert!(cx.debug_bounds("inbox-list").is_some());
    assert_eq!(view.read_with(cx, |list, _| list.item_count()), 5);
}

#[gpui::test]
fn mail_keys_emit_row_actions_for_the_selected_thread(cx: &mut TestAppContext) {
    let (view, cx) = cx.add_window_view(|window, cx| {
        let mut list = InboxList::new(Theme::Ferripost, Mode::Light, Language::En).with_focus(cx);
        list.rows = Arc::new(synthetic_rows(10));
        list.selected_key = Some("thread-3".to_owned());
        window.focus(list.focus.as_ref().expect("focus handle"), cx);
        list
    });
    let (events, _subscription) = collect_actions(&view, cx);
    cx.simulate_resize(size(px(1440.), px(900.)));
    cx.run_until_parked();

    cx.dispatch_action(ArchiveMail);
    cx.dispatch_action(DeleteMail);
    cx.dispatch_action(ToggleFlag);
    cx.run_until_parked();
    // Only the row actions are asserted; a fully visible short list also
    // fires one LoadMore on first layout.
    let row_actions: Vec<InboxActionEvent> = events
        .borrow()
        .iter()
        .filter(|e| matches!(e, InboxActionEvent::RowAction { .. }))
        .cloned()
        .collect();
    assert_eq!(
        row_actions,
        [
            InboxActionEvent::RowAction {
                thread_keys: vec!["thread-3".to_owned()],
                action: RowAction::File,
            },
            InboxActionEvent::RowAction {
                thread_keys: vec!["thread-3".to_owned()],
                action: RowAction::Delete,
            },
            InboxActionEvent::RowAction {
                thread_keys: vec!["thread-3".to_owned()],
                action: RowAction::ToggleFlag,
            },
        ]
    );
}

#[gpui::test]
fn scrolling_near_the_bottom_emits_load_more_once_per_approach(cx: &mut TestAppContext) {
    let (view, cx) = cx.add_window_view(|window, cx| {
        let mut list = InboxList::new(Theme::Ferripost, Mode::Light, Language::En).with_focus(cx);
        list.rows = Arc::new(synthetic_rows(40));
        window.focus(list.focus.as_ref().expect("focus handle"), cx);
        list
    });
    let (events, _subscription) = collect_actions(&view, cx);
    // A short viewport shows only the first rows: no request.
    cx.simulate_resize(size(px(1440.), px(400.)));
    cx.run_until_parked();
    assert!(events.borrow().is_empty());
    // A tall viewport reaches near the bottom: exactly one request, and
    // re-layouts while still near the bottom do not repeat it.
    cx.simulate_resize(size(px(1440.), px(4000.)));
    cx.run_until_parked();
    view.update(cx, |_, cx| cx.notify());
    cx.run_until_parked();
    assert_eq!(
        events
            .borrow()
            .iter()
            .filter(|e| matches!(e, InboxActionEvent::LoadMore))
            .count(),
        1
    );
}

#[gpui::test]
fn filter_menu_opens_and_toggles_needs_you(cx: &mut TestAppContext) {
    let (view, cx) = cx.add_window_view(|window, cx| {
        let mut list = InboxList::new(Theme::Ferripost, Mode::Light, Language::En).with_focus(cx);
        list.rows = Arc::new(synthetic_rows(12));
        window.focus(list.focus.as_ref().expect("focus handle"), cx);
        list
    });
    let (events, _subscription) = collect_actions(&view, cx);
    cx.simulate_resize(size(px(1440.), px(900.)));
    cx.run_until_parked();
    assert!(cx.debug_bounds("inbox-filter-trigger").is_some());
    assert!(cx.debug_bounds("inbox-filter-popover").is_none());

    // Open the popover through the view (click simulation needs hit
    // testing; the state transition is what this test pins).
    view.update(cx, |list, cx| {
        list.filter_menu_open = true;
        cx.notify();
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("inbox-filter-popover").is_some());
    assert!(cx.debug_bounds("inbox-filter-all").is_some());
    assert!(cx.debug_bounds("inbox-filter-needsyou").is_some());

    // The needs-you checkbox toggles the filter and emits.
    view.update(cx, |list, cx| {
        let next = !list.needs_you_only;
        list.set_needs_you(next, cx);
    });
    cx.run_until_parked();
    assert!(view.read_with(cx, |list, _| list.needs_you_only));
    assert!(
        events
            .borrow()
            .contains(&InboxActionEvent::FilterNeedsYou(true))
    );
    assert!(cx.debug_bounds("inbox-filter-chip-needsyou").is_some());

    // Clear all resets and emits.
    view.update(cx, |list, cx| list.clear_filters(cx));
    cx.run_until_parked();
    assert!(!view.read_with(cx, |list, _| list.needs_you_only));
    assert!(events.borrow().contains(&InboxActionEvent::ClearFilters));
}

#[gpui::test]
fn account_filter_opens_selects_and_dismisses_with_clicks(cx: &mut TestAppContext) {
    use crate::lists::account_filter::AccountFilterEntry;
    let (view, cx) = cx.add_window_view(|window, cx| {
        let mut list = InboxList::new(Theme::Ferripost, Mode::Light, Language::En).with_focus(cx);
        list.rows = Arc::new(synthetic_rows(6));
        list.account_filter.accounts = vec![
            AccountFilterEntry {
                id: 1,
                account_name: "Private".to_owned(),
                email: "p@example.com".to_owned(),
                color: 0xc3b8e0,
            },
            AccountFilterEntry {
                id: 2,
                account_name: "Work".to_owned(),
                email: "w@example.com".to_owned(),
                color: 0xb8e0c3,
            },
        ];
        window.focus(list.focus.as_ref().expect("focus handle"), cx);
        list
    });
    let events = Rc::new(RefCell::new(Vec::new()));
    let captured = events.clone();
    let _subscription = view.update(cx, |_, cx| {
        cx.subscribe_self(move |_, event: &AccountFilterEvent, _| {
            captured.borrow_mut().push(*event);
        })
    });
    cx.simulate_resize(size(px(1440.), px(900.)));
    cx.run_until_parked();
    assert!(cx.debug_bounds("account-filter-menu").is_none());

    // The trigger opens the menu.
    let trigger = cx.debug_bounds("account-filter-trigger").expect("trigger");
    cx.simulate_click(trigger.center(), gpui::Modifiers::default());
    cx.run_until_parked();
    assert!(view.read_with(cx, |list, _| list.account_filter.open));
    assert!(cx.debug_bounds("account-filter-menu").is_some());

    // A menu row selects the account, closes the menu and emits.
    let row = cx
        .debug_bounds("account-filter-option-2")
        .expect("work row");
    cx.simulate_click(row.center(), gpui::Modifiers::default());
    cx.run_until_parked();
    view.read_with(cx, |list, _| {
        assert_eq!(list.account_filter.filter, Some(2));
        assert!(!list.account_filter.open);
    });
    assert_eq!(
        events.borrow().as_slice(),
        [AccountFilterEvent::Select(Some(2))]
    );

    // Reopen, then an outside click dismisses the menu.
    let trigger = cx.debug_bounds("account-filter-trigger").expect("trigger");
    cx.simulate_click(trigger.center(), gpui::Modifiers::default());
    cx.run_until_parked();
    assert!(view.read_with(cx, |list, _| list.account_filter.open));
    let refresh = cx.debug_bounds("refresh").expect("refresh");
    cx.simulate_click(refresh.center(), gpui::Modifiers::default());
    cx.run_until_parked();
    assert!(!view.read_with(cx, |list, _| list.account_filter.open));

    // Escape dismisses too.
    let trigger = cx.debug_bounds("account-filter-trigger").expect("trigger");
    cx.simulate_click(trigger.center(), gpui::Modifiers::default());
    cx.run_until_parked();
    assert!(view.read_with(cx, |list, _| list.account_filter.open));
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert!(!view.read_with(cx, |list, _| list.account_filter.open));
}

#[gpui::test]
fn folder_view_hides_the_account_filter_and_tabs(cx: &mut TestAppContext) {
    let (view, cx) = cx.add_window_view(|window, cx| {
        let mut list = InboxList::new(Theme::Ferripost, Mode::Light, Language::En).with_focus(cx);
        list.rows = Arc::new(synthetic_rows(5));
        list.show_folders = true;
        window.focus(list.focus.as_ref().expect("focus handle"), cx);
        list
    });
    cx.simulate_resize(size(px(1440.), px(900.)));
    cx.run_until_parked();
    assert!(cx.debug_bounds("account-filter").is_none());
    assert!(cx.debug_bounds("tab-mboxinbox").is_none());
    // The filter menu still shows in the inbox mailbox.
    assert!(cx.debug_bounds("inbox-filter-trigger").is_some());
    view.update(cx, |list, cx| {
        list.show_folders = false;
        cx.notify();
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("account-filter").is_some());
    // An open folder label hides them too.
    view.update(cx, |list, cx| {
        list.folder_label = Some("Projects".to_owned());
        cx.notify();
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("account-filter").is_none());
    assert!(cx.debug_bounds("tab-mboxinbox").is_none());
}

#[test]
fn unread_count_ignores_the_filter_state() {
    let mut list = InboxList::new(Theme::Ferripost, Mode::Light, Language::En);
    list.rows = Arc::new(synthetic_rows(10));
    let unread = list.unread_count();
    assert_eq!(unread, 5);
    list.needs_you_only = true;
    assert_eq!(list.unread_count(), unread);
    // Priority 4+ rows: indices 0, 1, 6, 7 of every six.
    assert_eq!(list.needs_you_match_count(), 4);
    // The host-provided exact counts win when wired.
    list.unfiltered_unread = Some(42);
    list.total_rows = Some(1000);
    assert_eq!(list.unread_count(), 42);
    assert_eq!(list.total_row_count(), 1000);
}
