//! InvitationsSection and TasksSyncRow for Settings › Calendar

use ferripost_core::i18n::{self, StringKey, t};
use ferripost_core::{MAX_MEETING_ROOMS, https_address};
use gpui::{Context, Div, FontWeight, div, prelude::*, px, rgb};

use super::SettingsView;
use super::events::SettingsAction;
use super::rows::{MIN_FONT, link_text, segment, segmented_track};
use crate::theme::Palette;

pub fn render_tasks_sync_control(
    view: &SettingsView,
    p: &Palette,
    cx: &mut Context<SettingsView>,
) -> gpui::AnyElement {
    let lang = view.state.language;
    let selected = view.tasks_sync_calendar;
    let current_label = match selected {
        None => t(lang, StringKey::TechNetOff).to_owned(),
        Some(id) => view
            .vtodo_calendars
            .iter()
            .find(|c| c.id == id)
            .map(|c| c.label.clone())
            .unwrap_or_else(|| format!("#{id}")),
    };

    let mut choices: Vec<Option<i64>> = vec![None];
    for c in &view.vtodo_calendars {
        choices.push(Some(c.id));
    }
    let pos = choices.iter().position(|c| *c == selected).unwrap_or(0);
    let next = choices[(pos + 1) % choices.len()];
    let clickable = choices.len() > 1;

    div()
        .id("tasks-sync-picker")
        .debug_selector(|| "tasks-sync-picker".into())
        .px_2p5()
        .py_1()
        .rounded_md()
        .border_1()
        .border_color(rgb(p.border))
        .bg(rgb(p.raised))
        .text_size(px(MIN_FONT))
        .text_color(rgb(if clickable { p.text } else { p.text3 }))
        .when(clickable, |el| {
            el.cursor_pointer()
                .on_click(cx.listener(move |v, _, _, cx| {
                    v.tasks_sync_calendar = next;
                    cx.emit(SettingsAction::SetTasksSyncCalendar { calendar_id: next });
                    cx.notify();
                }))
        })
        .child(current_label)
        .into_any_element()
}

pub fn render_invitations_section(
    view: &SettingsView,
    p: &Palette,
    cx: &mut Context<SettingsView>,
) -> Div {
    let lang = view.state.language;
    let mut sec = div()
        .debug_selector(|| "invitations-section".into())
        .w_full()
        .flex()
        .flex_col()
        .gap_3()
        .mt_1();

    // 1. Per-account sender preference (server vs Ferripost email)
    if view.cal_account_cards.is_empty() {
        sec = sec.child(
            div()
                .text_size(px(MIN_FONT))
                .italic()
                .text_color(rgb(p.text3))
                .child(t(lang, StringKey::IvSetNoAccounts)),
        );
    } else {
        for acc in &view.cal_account_cards {
            let acc_id = acc.id;
            let auto_sched = acc.auto_schedule;
            let is_server = acc.itip_sender != "ferripost" && auto_sched;
            sec = sec.child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .child(
                                div()
                                    .text_size(px(MIN_FONT))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(rgb(p.text))
                                    .child(format!(
                                        "{} — {}",
                                        acc.name,
                                        t(lang, StringKey::IvSetSender)
                                    )),
                            )
                            .when(!auto_sched, |el| {
                                el.child(
                                    div()
                                        .text_size(px(MIN_FONT))
                                        .text_color(rgb(p.text3))
                                        .child(t(lang, StringKey::IvSetSenderServerOff)),
                                )
                            }),
                    )
                    .child(segmented_track(
                        p,
                        view.state.theme,
                        vec![
                            segment(
                                p,
                                view.state.theme,
                                t(lang, StringKey::IvSetSenderServer),
                                is_server,
                                !auto_sched,
                            )
                            .id(("inv-sender-srv", acc_id as u64))
                            .when(auto_sched, |el| {
                                el.cursor_pointer()
                                    .on_click(cx.listener(move |v, _, _, cx| {
                                        if let Some(a) =
                                            v.cal_account_cards.iter_mut().find(|a| a.id == acc_id)
                                        {
                                            a.itip_sender = "server".into();
                                        }
                                        cx.emit(SettingsAction::SetInvitationSender {
                                            account_id: acc_id,
                                            sender: "server".into(),
                                        });
                                        cx.notify();
                                    }))
                            })
                            .into_any_element(),
                            segment(
                                p,
                                view.state.theme,
                                t(lang, StringKey::IvSetSenderFerripost),
                                !is_server,
                                false,
                            )
                            .id(("inv-sender-noc", acc_id as u64))
                            .cursor_pointer()
                            .on_click(cx.listener(move |v, _, _, cx| {
                                if let Some(a) =
                                    v.cal_account_cards.iter_mut().find(|a| a.id == acc_id)
                                {
                                    a.itip_sender = "ferripost".into();
                                }
                                cx.emit(SettingsAction::SetInvitationSender {
                                    account_id: acc_id,
                                    sender: "ferripost".into(),
                                });
                                cx.notify();
                            }))
                            .into_any_element(),
                        ],
                    )),
            );
        }
    }

    // 2. Changes to events with guests (ask vs auto)
    let is_ask = view.state.guest_updates != "auto";
    sec = sec.child(
        div()
            .flex()
            .items_center()
            .justify_between()
            .gap_2()
            .child(
                div()
                    .flex_1()
                    .child(
                        div()
                            .text_size(px(MIN_FONT))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(rgb(p.text))
                            .child(t(lang, StringKey::IvSetChanges)),
                    )
                    .child(
                        div()
                            .text_size(px(MIN_FONT))
                            .text_color(rgb(p.text3))
                            .child(t(lang, StringKey::IvSetChangesNote)),
                    ),
            )
            .child(segmented_track(
                p,
                view.state.theme,
                vec![
                    segment(
                        p,
                        view.state.theme,
                        t(lang, StringKey::IvSetAsk),
                        is_ask,
                        false,
                    )
                    .id("inv-updates-ask")
                    .cursor_pointer()
                    .on_click(cx.listener(|v, _, _, cx| {
                        v.state.guest_updates = "ask".into();
                        v.emit_invite_prefs(cx);
                        cx.notify();
                    }))
                    .into_any_element(),
                    segment(
                        p,
                        view.state.theme,
                        t(lang, StringKey::IvSetAuto),
                        !is_ask,
                        false,
                    )
                    .id("inv-updates-auto")
                    .cursor_pointer()
                    .on_click(cx.listener(|v, _, _, cx| {
                        v.state.guest_updates = "auto".into();
                        v.emit_invite_prefs(cx);
                        cx.notify();
                    }))
                    .into_any_element(),
                ],
            )),
    );

    // 3. Jitsi server URL (HTTPS validated)
    let jitsi_val = view.state.jitsi_server.clone();
    let jitsi_bad = !jitsi_val.trim().is_empty() && https_address(Some(&jitsi_val)).is_none();
    sec = sec.child(
        div()
            .flex()
            .flex_col()
            .gap_1()
            .child(
                div()
                    .text_size(px(MIN_FONT))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(rgb(p.text))
                    .child(t(lang, StringKey::IvSetJitsi)),
            )
            .child(
                div()
                    .id("inv-jitsi-input")
                    .debug_selector(|| "inv-jitsi-input".into())
                    .track_focus(&view.jitsi_focus)
                    .px_2p5()
                    .py_1p5()
                    .rounded_md()
                    .border_1()
                    .border_color(rgb(if jitsi_bad { p.danger } else { p.border }))
                    .bg(rgb(p.raised))
                    .text_size(px(MIN_FONT))
                    .text_color(rgb(if jitsi_val.is_empty() {
                        p.text3
                    } else {
                        p.text
                    }))
                    .cursor_text()
                    .on_click(cx.listener(|v, _, window, _| {
                        window.focus(&v.jitsi_focus);
                    }))
                    .on_key_down(cx.listener(|v, ev: &gpui::KeyDownEvent, _, cx| {
                        if ev.keystroke.key == "enter" {
                            cx.stop_propagation();
                            v.emit_invite_prefs(cx);
                            return;
                        }
                        if crate::keyboard::edit_form_field(&mut v.state.jitsi_server, ev, cx) {
                            cx.stop_propagation();
                            v.emit_invite_prefs(cx);
                            cx.notify();
                        }
                    }))
                    .child(if jitsi_val.is_empty() {
                        t(lang, StringKey::IvSetJitsiPh).to_owned()
                    } else {
                        jitsi_val
                    }),
            )
            .when(jitsi_bad, |el| {
                el.child(
                    div()
                        .text_size(px(MIN_FONT))
                        .text_color(rgb(p.danger))
                        .child(t(lang, StringKey::IvCallHttpsOnly)),
                )
            }),
    );

    // 4. Personal meeting rooms (up to MAX_MEETING_ROOMS)
    let rooms = view.state.meeting_rooms.clone();
    let mut rooms_box = div()
        .flex()
        .flex_col()
        .gap_1p5()
        .child(
            div()
                .text_size(px(MIN_FONT))
                .font_weight(FontWeight::MEDIUM)
                .text_color(rgb(p.text))
                .child(t(lang, StringKey::IvSetRooms)),
        )
        .child(
            div()
                .text_size(px(MIN_FONT))
                .text_color(rgb(p.text3))
                .child(i18n::fmt(
                    lang,
                    StringKey::IvSetRoomsSub,
                    &[("n", &MAX_MEETING_ROOMS.to_string())],
                )),
        );

    for (ri, room) in rooms.iter().enumerate() {
        rooms_box = rooms_box.child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap_2()
                .px_2()
                .py_1()
                .rounded_sm()
                .border_1()
                .border_color(rgb(p.border))
                .bg(rgb(p.raised))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .child(
                            div()
                                .text_size(px(MIN_FONT))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(rgb(p.text))
                                .child(room.name.clone()),
                        )
                        .child(
                            div()
                                .text_size(px(MIN_FONT))
                                .text_color(rgb(p.text3))
                                .child(room.url.clone()),
                        ),
                )
                .child(
                    div()
                        .id(("inv-room-rm", ri))
                        .cursor_pointer()
                        .text_size(px(MIN_FONT))
                        .text_color(rgb(p.danger))
                        .on_click(cx.listener(move |v, _, _, cx| {
                            if ri < v.state.meeting_rooms.len() {
                                v.state.meeting_rooms.remove(ri);
                                v.emit_invite_prefs(cx);
                                cx.notify();
                            }
                        }))
                        .child("×"),
                ),
        );
    }

    if rooms.len() < MAX_MEETING_ROOMS {
        let draft_name = view.room_draft_name.clone();
        let draft_url = view.room_draft_url.clone();
        let can_add = !draft_name.trim().is_empty() && https_address(Some(&draft_url)).is_some();
        rooms_box = rooms_box.child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(
                    div()
                        .id("inv-room-name")
                        .track_focus(&view.room_draft_focus[0])
                        .w(px(140.))
                        .px_2()
                        .py_1()
                        .rounded_sm()
                        .border_1()
                        .border_color(rgb(p.border))
                        .bg(rgb(p.raised))
                        .text_size(px(MIN_FONT))
                        .text_color(rgb(if draft_name.is_empty() {
                            p.text3
                        } else {
                            p.text
                        }))
                        .cursor_text()
                        .on_click(cx.listener(|v, _, window, _| {
                            window.focus(&v.room_draft_focus[0]);
                        }))
                        .on_key_down(cx.listener(|v, ev: &gpui::KeyDownEvent, _, cx| {
                            if crate::keyboard::edit_form_field(&mut v.room_draft_name, ev, cx) {
                                cx.stop_propagation();
                                cx.notify();
                            }
                        }))
                        .child(if draft_name.is_empty() {
                            t(lang, StringKey::IvSetRoomName).to_owned()
                        } else {
                            draft_name
                        }),
                )
                .child(
                    div()
                        .id("inv-room-url")
                        .track_focus(&view.room_draft_focus[1])
                        .flex_1()
                        .px_2()
                        .py_1()
                        .rounded_sm()
                        .border_1()
                        .border_color(rgb(p.border))
                        .bg(rgb(p.raised))
                        .text_size(px(MIN_FONT))
                        .text_color(rgb(if draft_url.is_empty() {
                            p.text3
                        } else {
                            p.text
                        }))
                        .cursor_text()
                        .on_click(cx.listener(|v, _, window, _| {
                            window.focus(&v.room_draft_focus[1]);
                        }))
                        .on_key_down(cx.listener(|v, ev: &gpui::KeyDownEvent, _, cx| {
                            if ev.keystroke.key == "enter" {
                                cx.stop_propagation();
                                v.add_meeting_room_draft(cx);
                                return;
                            }
                            if crate::keyboard::edit_form_field(&mut v.room_draft_url, ev, cx) {
                                cx.stop_propagation();
                                cx.notify();
                            }
                        }))
                        .child(if draft_url.is_empty() {
                            t(lang, StringKey::IvSetRoomUrl).to_owned()
                        } else {
                            draft_url
                        }),
                )
                .child(
                    div()
                        .id("inv-room-add")
                        .debug_selector(|| "inv-room-add".into())
                        .when(can_add, |el| {
                            el.cursor_pointer().on_click(cx.listener(|v, _, _, cx| {
                                v.add_meeting_room_draft(cx);
                            }))
                        })
                        .child(link_text(
                            p,
                            t(lang, StringKey::IvSetRoomAdd),
                            false,
                            !can_add,
                        )),
                ),
        );
    }

    sec.child(rooms_box)
}
