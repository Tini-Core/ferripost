//! The Guests section of the event editor. The organizer adds and removes
//! guests and sees who answered; everyone else sees the list and, when the
//! event came from an invitation, the answer buttons.

use std::collections::HashSet;

use ferripost_core::i18n::StringKey;
use gpui::prelude::*;
use gpui::{Context, Div, FontWeight, SharedString, div, px, rgb};

use super::address_input::AddressTarget;
use super::availability_strip::render_availability_strip;
use super::editor_fields::{chip, partstat_label, scope_button};
use super::event_editor::EventEditor;
use super::guest_tracking::{
    Tracking, delivery_failed, render_guest_lines, render_guest_tally, render_remind_button,
};
use super::types::{CalendarAttendee, RsvpPartstat};
use crate::chrome::sidebar::tooltip_for;
use crate::one_line::one_line;
use crate::select::Select;
use crate::type_scale::TypeScale as _;
use crate::ui_kit::Look;

pub fn render_attendees_section(
    editor: &EventEditor,
    unsaved: bool,
    cx: &mut Context<EventEditor>,
) -> Div {
    let env = &editor.env;
    let p = env.palette();
    let can_edit = editor.is_organizer() && !editor.is_read_only();
    let tracking = editor.tracking(unsaved);
    let organizer = editor.organizer();
    let is_organizer = |guest: &CalendarAttendee| {
        organizer
            .as_ref()
            .is_some_and(|organizer| organizer.email.eq_ignore_ascii_case(&guest.email))
    };
    let known: HashSet<String> = editor
        .baseline_attendees
        .iter()
        .filter(|_| editor.is_existing())
        .map(|guest| guest.email.to_lowercase())
        .collect();
    let is_known = |guest: &CalendarAttendee| known.contains(&guest.email.to_lowercase());
    let guests: Vec<&CalendarAttendee> = editor
        .attendees()
        .iter()
        .filter(|guest| !is_organizer(guest))
        .collect();
    // The tally is about guests who were invited before this edit.
    let invited: Vec<&CalendarAttendee> = guests.iter().copied().filter(|g| is_known(g)).collect();
    let tally = tracking.filter(|_| !invited.is_empty());

    let count = tally.is_none().then(|| {
        let accepted = guests
            .iter()
            .filter(|guest| guest.partstat.eq_ignore_ascii_case("ACCEPTED"))
            .count();
        let accepted = (accepted > 0)
            .then(|| env.fmt(StringKey::IvAcceptedN, &[("n", &accepted.to_string())]));
        let total = (!guests.is_empty()).then(|| guests.len().to_string());
        let parts: Vec<String> = total.into_iter().chain(accepted).collect();
        parts.join(" · ")
    });
    let head = div()
        .flex()
        .items_baseline()
        .justify_between()
        .mb(px(5.))
        .line_tight()
        .text_color(rgb(p.text2))
        .child(
            div()
                .fs_sm()
                .font_weight(FontWeight::SEMIBOLD)
                .child(env.t(StringKey::IvGuests)),
        )
        .children(count.map(|count| div().fs_xs().child(count)));

    let rows: Vec<Div> = guests
        .iter()
        .enumerate()
        .map(|(idx, guest)| guest_row(editor, guest, idx, is_known(guest), tracking, cx))
        .collect();
    let organizer_line = organizer.map(|organizer| {
        if editor.is_my_address(&organizer.email) {
            env.fmt(StringKey::IvOrganizerYou, &[("addr", &organizer.email)])
        } else {
            let who = match &organizer.name {
                Some(name) => format!("{name} ({})", organizer.email),
                None => organizer.email,
            };
            format!("{}: {who}", env.t(StringKey::CvOrganizer))
        }
    });
    let invitation = editor
        .scheduling_info()
        .and_then(|info| info.invitation.as_ref())
        .filter(|_| !can_edit);

    div()
        .debug_selector(|| "attendees-list".into())
        .mt(px(14.))
        .child(head)
        .when_some(tally, |el, tracking| {
            el.child(render_guest_tally(env, &invited, tracking))
                .children(render_remind_button(env, &invited, tracking, cx))
        })
        .when(can_edit, |el| {
            let placeholder = env.t(StringKey::CvAttendeeAddPh);
            el.child(editor.render_address_input(AddressTarget::Guests, placeholder, cx))
        })
        .children(rows)
        .children(organizer_line.map(|line| {
            div()
                .mt(px(6.))
                .fs_xs()
                .line_height(gpui::relative(1.45))
                .text_color(rgb(p.text2))
                .child(line)
        }))
        .when(!can_edit, |el| {
            el.child(
                div()
                    .mt(px(5.))
                    .fs_sm()
                    .line_height(gpui::relative(1.45))
                    .text_color(rgb(p.text3))
                    .child(env.t(StringKey::CvOrganizerOnly)),
            )
        })
        .children(invitation.map(|link| {
            render_inline_rsvp(editor, link.invitation_id, link.partstat.as_deref(), cx)
        }))
        .children(render_availability_strip(editor, editor.look(), cx))
}

fn guest_row(
    editor: &EventEditor,
    guest: &CalendarAttendee,
    idx: usize,
    // Invited before this edit.
    known: bool,
    tracking: Option<Tracking<'_>>,
    cx: &mut Context<EventEditor>,
) -> Div {
    let env = &editor.env;
    let can_edit = editor.is_organizer() && !editor.is_read_only();
    let tracking = tracking.filter(|_| known);
    let look = Look::new(env.theme, env.palette());
    let p = look.palette;
    let open = editor.is_guest_open(&guest.email);
    let shown_name = guest.name.as_ref().unwrap_or(&guest.email).clone();
    let has_actions = tracking.is_some_and(|tracking| tracking.has_actions(guest));

    let name = div()
        .fs_md()
        .line_tight()
        .when(open && has_actions, |el| el.underline())
        .child(one_line(shown_name.clone()));
    let address = guest.name.is_some().then(|| {
        div()
            .fs_xs()
            .line_tight()
            .text_color(rgb(p.text2))
            .child(one_line(guest.email.clone()))
    });
    let email = guest.email.clone();
    let who = div()
        .id(("guest-who", idx))
        .debug_selector(move || format!("guest-who-{idx}"))
        .flex_1()
        .min_w(px(140.))
        .child(name)
        .children(address)
        .when(has_actions, |el| {
            let label = env.fmt(StringKey::OtActionsFor, &[("name", &shown_name)]);
            el.cursor_pointer()
                .tooltip(tooltip_for(label, None, env.lang))
                .on_click(cx.listener(move |editor, _, _, cx| {
                    editor.toggle_guest_open(&email, cx);
                }))
        });

    let row = div()
        .debug_selector(move || format!("attendee-chip-{idx}"))
        .flex()
        .flex_wrap()
        .items_center()
        .justify_end()
        .gap_x(px(8.))
        .gap_y(px(4.))
        .py(px(7.))
        .when(idx > 0, |el| el.border_t_1().border_color(rgb(p.border)))
        .child(who)
        .child(
            div()
                .flex()
                .flex_none()
                .items_center()
                .gap(px(8.))
                .child(role_field(editor, guest, idx, can_edit, look, cx))
                .child(status_chip(editor, guest, known, tracking, look))
                .when(can_edit, |el| {
                    let label = env.fmt(StringKey::CvAttendeeRemove, &[("addr", &shown_name)]);
                    let email = guest.email.clone();
                    el.child(
                        div()
                            .id(("attendee-remove", idx))
                            .debug_selector(move || format!("attendee-remove-{idx}"))
                            .flex()
                            .items_center()
                            .justify_center()
                            .size(px(24.))
                            .fs_md()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(rgb(p.text3))
                            .hover(|el| el.text_color(rgb(p.text)))
                            .cursor_pointer()
                            .tooltip(tooltip_for(label, None, env.lang))
                            .on_click(cx.listener(move |editor, _, _, cx| {
                                editor.remove_guest(&email, cx);
                            }))
                            .child("×"),
                    )
                }),
        );
    match tracking {
        Some(tracking) => row.children(render_guest_lines(editor, guest, idx, tracking, cx)),
        None => row,
    }
}

const ROLES: [(&str, StringKey); 2] = [
    ("REQ-PARTICIPANT", StringKey::CvRoleReq),
    ("OPT-PARTICIPANT", StringKey::CvRoleOpt),
];

fn role_field(
    editor: &EventEditor,
    guest: &CalendarAttendee,
    idx: usize,
    can_edit: bool,
    look: Look,
    cx: &mut Context<EventEditor>,
) -> Div {
    let env = &editor.env;
    let role = guest.role.to_uppercase();
    // Without a role a guest is required.
    let chosen = ROLES
        .iter()
        .position(|(id, _)| *id == role || (role.is_empty() && *id == ROLES[0].0));
    let label = chosen.map_or(StringKey::CvRoleOther, |i| ROLES[i].1);
    if !can_edit || chosen.is_none() {
        return div()
            .fs_sm()
            .line_height(gpui::relative(1.45))
            .text_color(rgb(look.palette.text2))
            .child(env.t(label));
    }
    let id = SharedString::from(format!("attendee-role-{idx}"));
    let (toggled, picked) = (cx.weak_entity(), cx.weak_entity());
    let (menu, email) = (id.clone(), guest.email.clone());
    let select = Select::new(
        id.clone(),
        look,
        ROLES.map(|(_, label)| env.t(label).into()).to_vec(),
    )
    .chosen(chosen)
    .small()
    .open(editor.fields.is_menu_open(&id))
    .on_toggle(move |open, _, cx| {
        let _ = toggled.update(cx, |editor, cx| {
            editor.fields.set_menu(open.then(|| menu.clone()));
            cx.notify();
        });
    })
    .on_pick(move |i, _, cx| {
        let _ = picked.update(cx, |editor, cx| {
            editor.fields.set_menu(None);
            editor.set_guest_role(&email, ROLES[i].0, cx);
        });
    });
    div().child(select)
}

/// Where the guest stands: a proposal and a failed invitation come before
/// the plain answer.
fn status_chip(
    editor: &EventEditor,
    guest: &CalendarAttendee,
    known: bool,
    tracking: Option<Tracking<'_>>,
    look: Look,
) -> Div {
    let env = &editor.env;
    let p = look.palette;
    if !known {
        let label = if editor.is_from_thread(&guest.email) {
            StringKey::OtFromThread
        } else {
            StringKey::CvPartNew
        };
        return chip(env.t(label), look).bg(rgb(p.selected));
    }
    let status = guest.partstat.to_uppercase();
    if tracking.is_some_and(|t| t.proposal(&guest.email).is_some()) {
        return chip(env.t(StringKey::OtProposes), look)
            .bg(rgb(p.selected))
            .text_color(rgb(p.accent));
    }
    let failed = tracking
        .and_then(|t| t.delivery(&guest.email).map(delivery_failed))
        .unwrap_or(false);
    if failed && status == "NEEDS-ACTION" {
        return chip(env.t(StringKey::IvDelNotDelivered), look)
            .border_1()
            .border_color(rgb(p.danger))
            .text_color(rgb(p.danger));
    }
    answer_chip(editor, &status, look)
}

fn answer_chip(editor: &EventEditor, status: &str, look: Look) -> Div {
    let p = look.palette;
    let label = partstat_label(&editor.env, status);
    chip(&label, look)
        .text_color(rgb(match status {
            "DECLINED" => p.accent,
            "ACCEPTED" => p.text,
            _ => p.text2,
        }))
        .when(status == "ACCEPTED", |el| {
            el.border_1().border_color(rgb(p.border))
        })
}

fn render_inline_rsvp(
    editor: &EventEditor,
    invitation_id: i64,
    current: Option<&str>,
    cx: &mut Context<EventEditor>,
) -> Div {
    let env = &editor.env;
    let p = env.palette();
    let current = current.unwrap_or_default().to_uppercase();
    let busy = editor.rsvp_busy();
    let answers = [
        (
            "editor-rsvp-yes",
            StringKey::CvRsvpYes,
            RsvpPartstat::Accepted,
            "ACCEPTED",
        ),
        (
            "editor-rsvp-maybe",
            StringKey::CvRsvpMaybe,
            RsvpPartstat::Tentative,
            "TENTATIVE",
        ),
        (
            "editor-rsvp-no",
            StringKey::CvRsvpNo,
            RsvpPartstat::Declined,
            "DECLINED",
        ),
    ];
    div()
        .debug_selector(|| "editor-inline-rsvp".into())
        .mt(px(10.))
        .child(
            div()
                .mb(px(5.))
                .fs_sm()
                .line_tight()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(rgb(p.text2))
                .child(env.t(StringKey::CvRsvpHead)),
        )
        .child(
            div()
                .flex()
                .gap(px(6.))
                .children(answers.map(|(id, label, answer, status)| {
                    scope_button(id, env.t(label), p)
                        .flex_1()
                        .text_center()
                        .when(current == status, |el| {
                            el.bg(rgb(p.selected)).border_color(rgb(p.accent))
                        })
                        .when(busy, |el| el.opacity(0.5))
                        .on_click(cx.listener(move |editor, _, window, cx| {
                            editor.send_inline_rsvp(invitation_id, answer, window, cx);
                        }))
                })),
        )
}
