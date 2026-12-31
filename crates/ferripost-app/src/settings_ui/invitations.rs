//! Who sends invitations, video calls, and the task list that is kept in sync.

use crate::select::Select;
use crate::type_scale::TypeScale as _;
use ferripost_core::i18n::{self, StringKey, t};
use ferripost_core::{MAX_MEETING_ROOMS, MeetingRoom, https_address};
use gpui::{Context, Div, SharedString, div, prelude::*, px, rgb};

use super::SettingsView;
use super::events::{CalendarAction, SettingsAction, provider_name};
use super::rows::{block_help, block_label, radio_row, stack};
use crate::text_edit::TextField;
use crate::theme::Palette;
use crate::ui_kit::Look;

pub fn tasks_sync_choice(
    view: &SettingsView,
    p: &'static Palette,
    cx: &mut Context<SettingsView>,
) -> Select {
    let mut ids = vec![None];
    let mut names: Vec<SharedString> = vec![t(view.state.language, StringKey::TaskSyncOff).into()];
    for calendar in &view.vtodo_calendars {
        ids.push(Some(calendar.id));
        names.push(calendar.label.clone().into());
    }
    let chosen = ids.iter().position(|id| *id == view.tasks_sync_calendar);
    view.select("tasks-sync", p, names, chosen, cx, move |v, i, cx| {
        v.tasks_sync_calendar = ids[i];
        cx.emit(SettingsAction::Calendar(CalendarAction::SetTasksCalendar {
            calendar_id: ids[i],
        }));
    })
}

pub fn render_invitations_section(
    view: &SettingsView,
    p: &'static Palette,
    cx: &mut Context<SettingsView>,
) -> Div {
    div()
        .debug_selector(|| "invitations-section".into())
        .flex()
        .flex_col()
        .gap(px(22.))
        .w_full()
        .mt(px(14.))
        .child(sender(view, p, cx))
        .child(guest_updates(view, p, cx))
        .child(jitsi(view, p, cx))
        .child(rooms(view, p, cx))
}

fn sender(view: &SettingsView, p: &'static Palette, cx: &mut Context<SettingsView>) -> Div {
    let lang = view.state.language;
    let part = div().child(block_label(p, t(lang, StringKey::IvSetSender)));
    if view.cal_account_cards.is_empty() {
        return part.child(block_help(p, t(lang, StringKey::IvSetNoAccounts)));
    }
    let mut accounts = Vec::new();
    for account in &view.cal_account_cards {
        let id = account.id;
        let provider = provider_name(account.provider);
        let can_server = account.auto_schedule;
        // Google and Microsoft leave no choice: a second mail would come on top.
        let server = provider.is_some() || (can_server && account.itip_sender != "ferripost");
        let ferripost_note = match provider {
            Some(name) => i18n::fmt(lang, StringKey::IvSetSenderAlways, &[("provider", name)]),
            None => t(lang, StringKey::IvSetSenderFerripostSub).to_owned(),
        };
        let server_note = if can_server {
            StringKey::IvSetSenderServerSub
        } else {
            StringKey::IvSetSenderServerOff
        };
        let choices = [
            (
                "server",
                StringKey::IvSetSenderServer,
                t(lang, server_note).to_owned(),
                server,
                can_server,
            ),
            (
                "ferripost",
                StringKey::IvSetSenderFerripost,
                ferripost_note,
                !server,
                provider.is_none(),
            ),
        ];
        let choices = choices.map(|(sender, label, note, on, enabled)| {
            radio_row(p, t(lang, label), &note, on, enabled)
                .id(SharedString::from(format!("inv-sender-{sender}-{id}")))
                .debug_selector(move || format!("inv-sender-{sender}-{id}"))
                .when(enabled, |el| {
                    el.cursor_pointer()
                        .on_click(cx.listener(move |v, _, _, cx| {
                            if let Some(account) =
                                v.cal_account_cards.iter_mut().find(|a| a.id == id)
                            {
                                account.itip_sender = sender.into();
                            }
                            cx.emit(SettingsAction::Calendar(
                                CalendarAction::SetInvitationSender {
                                    account_id: id,
                                    sender: sender.into(),
                                },
                            ));
                            cx.notify();
                        }))
                })
        });
        accounts.push(
            div()
                .mb(px(10.))
                .child(block_label(p, &account.name))
                .children(choices),
        );
    }
    part.children(accounts)
}

fn guest_updates(view: &SettingsView, p: &'static Palette, cx: &mut Context<SettingsView>) -> Div {
    let lang = view.state.language;
    let auto = view.state.guest_updates == "auto";
    let choices = [
        ("ask", StringKey::IvSetAsk, StringKey::IvSetAskSub, !auto),
        ("auto", StringKey::IvSetAuto, StringKey::IvSetAutoSub, auto),
    ]
    .map(|(value, label, note, on)| {
        radio_row(p, t(lang, label), t(lang, note), on, true)
            .id(value)
            .debug_selector(move || format!("inv-updates-{value}"))
            .cursor_pointer()
            .on_click(cx.listener(move |v, _, _, cx| {
                v.state.guest_updates = value.into();
                v.emit_invite_prefs(cx);
                cx.notify();
            }))
    });
    stack()
        .child(block_label(p, t(lang, StringKey::IvSetChanges)))
        .children(choices)
        .child(block_help(p, t(lang, StringKey::IvSetChangesNote)))
}

fn https_only(view: &SettingsView, p: &'static Palette) -> Div {
    div()
        .mt(px(4.))
        .fs_sm()
        .text_color(rgb(p.danger))
        .child(t(view.state.language, StringKey::IvCallHttpsOnly))
}

fn jitsi(view: &SettingsView, p: &'static Palette, cx: &mut Context<SettingsView>) -> Div {
    let lang = view.state.language;
    let value = &view.state.jitsi_server;
    // Not while the address is still being typed.
    let wrong = !view.timers.contains_key("calls")
        && !value.trim().is_empty()
        && https_address(Some(value)).is_none();
    stack()
        .child(block_label(p, t(lang, StringKey::IvSetJitsi)))
        .child(
            stack().debug_selector(|| "inv-jitsi-input".into()).child(
                TextField::bound(&view.jitsi_focus, value, p, cx, |v, text, cx| {
                    let text = text.to_owned();
                    v.edit_calls(cx, |state| state.jitsi_server = text);
                })
                .placeholder(t(lang, StringKey::IvSetJitsiPh))
                .boxed(),
            ),
        )
        .when(wrong, |el| el.child(https_only(view, p)))
        .child(block_help(p, t(lang, StringKey::IvSetJitsiSub)))
}

fn rooms(view: &SettingsView, p: &'static Palette, cx: &mut Context<SettingsView>) -> Div {
    let lang = view.state.language;
    let look = Look::new(view.state.theme, p);
    let mut part = div().child(block_label(p, t(lang, StringKey::IvSetRooms)));
    for (i, room) in view.state.meeting_rooms.iter().enumerate() {
        let name = TextField::bound(
            &view.field(format!("room-name-{i}"), cx),
            &room.name,
            p,
            cx,
            move |v, text, cx| {
                let text = text.to_owned();
                v.edit_calls(cx, |state| state.meeting_rooms[i].name = text);
            },
        )
        .max_chars(80)
        .placeholder(t(lang, StringKey::IvSetRoomName))
        .boxed();
        let url = TextField::bound(
            &view.field(format!("room-url-{i}"), cx),
            &room.url,
            p,
            cx,
            move |v, text, cx| {
                let text = text.to_owned();
                v.edit_calls(cx, |state| state.meeting_rooms[i].url = text);
            },
        )
        .max_chars(2000)
        .placeholder(t(lang, StringKey::IvSetRoomUrl))
        .boxed();
        part = part.child(
            div()
                .flex()
                .items_center()
                .gap(px(6.))
                .mb(px(6.))
                .child(
                    div()
                        .debug_selector(move || format!("inv-room-name-{i}"))
                        .w(px(200.))
                        .child(name),
                )
                .child(
                    div()
                        .debug_selector(move || format!("inv-room-url-{i}"))
                        .flex_1()
                        .min_w_0()
                        .child(url),
                )
                .child(
                    look.text_button("inv-room-remove", t(lang, StringKey::IvCallRemove))
                        .id(("inv-room-remove", i))
                        .debug_selector(move || format!("inv-room-remove-{i}"))
                        .on_click(cx.listener(move |v, _, _, cx| {
                            v.edit_calls(cx, |state| {
                                state.meeting_rooms.remove(i);
                            });
                        })),
                ),
        );
    }
    let wrong = view.rooms_error && !view.timers.contains_key("calls");
    part.when(wrong, |el| el.child(https_only(view, p)))
        .when(view.state.meeting_rooms.len() < MAX_MEETING_ROOMS, |el| {
            let label = format!("+ {}", t(lang, StringKey::IvSetRoomAdd));
            el.child(
                div().flex().child(
                    look.text_button("inv-room-add", &label)
                        .on_click(cx.listener(|v, _, window, cx| {
                            let i = v.state.meeting_rooms.len();
                            v.state.meeting_rooms.push(MeetingRoom {
                                name: String::new(),
                                url: String::new(),
                            });
                            window.focus(&v.field(format!("room-name-{i}"), cx), cx);
                            cx.notify();
                        })),
                ),
            )
        })
        .child(block_help(
            p,
            &i18n::fmt(
                lang,
                StringKey::IvSetRoomsSub,
                &[("n", &MAX_MEETING_ROOMS.to_string())],
            ),
        ))
}
