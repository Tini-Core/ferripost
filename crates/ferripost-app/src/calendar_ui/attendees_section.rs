//! Attendees section for `EventEditor`:
//! - `GuestTally` + `RemindButton`
//! - Attendee list with Required/Optional role toggle, PARTSTAT chip, delivery line,
//!   Send-again & Copy-address actions, and proposal links
//! - Contact autocomplete dropdown under the add-guest input
//! - Inline RSVP buttons for foreign events (when `!editable` and linked to an invitation)
//! - `AvailabilityStrip` for timed events with guests

use crate::type_scale::TypeScale as _;
use ferripost_core::i18n::StringKey;
use ferripost_dav::itip::EventSchedulingInfo;
use gpui::prelude::*;
use gpui::{Context, Div, FontWeight, div, px, rgb};

use crate::calendar_ui::availability_strip::render_availability_strip;
use crate::calendar_ui::editor_fields::{field, partstat_label};
use crate::calendar_ui::event_editor::EventEditor;
use crate::calendar_ui::guest_tracking::{render_guest_subline, render_guest_tally};
use crate::calendar_ui::send_preview::guests_besides_organizer;
use crate::calendar_ui::types::RsvpPartstat;
use crate::text_edit::TextField;
use crate::theme::Palette;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContactSuggestion {
    pub email: String,
    pub name: Option<String>,
}

pub fn render_attendees_section(
    editor: &EventEditor,
    unsaved: bool,
    cx: &mut Context<EventEditor>,
) -> Div {
    let env = &editor.env;
    let p = env.palette();
    let can_edit = editor.is_organizer() && !editor.is_read_only();
    let info: Option<&EventSchedulingInfo> = editor.scheduling_info();
    let my_addresses: &[String] = info.map(|i| i.my_addresses.as_slice()).unwrap_or(&[]);
    let other_guests = guests_besides_organizer(editor.attendees(), my_addresses);

    let mut content = div()
        .debug_selector(|| "attendees-list".into())
        .flex()
        .flex_col()
        .gap_1p5();

    // Organizer-you subtitle when organizer.
    if editor.is_organizer()
        && let Some(own) = editor.own_address()
    {
        content = content.child(
            div()
                .fs_xs()
                .text_color(rgb(p.text3))
                .child(env.fmt(StringKey::IvOrganizerYou, &[("addr", own)])),
        );
    }

    // Inline RSVP bar when viewing someone else's invitation in the calendar.
    if !can_edit && let Some(inv_link) = info.and_then(|i| i.invitation.as_ref()) {
        content = content.child(render_inline_rsvp(
            editor,
            inv_link.invitation_id,
            inv_link.partstat.as_deref(),
            p,
            cx,
        ));
    }

    // GuestTally + RemindButton.
    if let Some(tally) = render_guest_tally(editor, &other_guests, info, unsaved, cx) {
        content = content.child(tally);
    }

    // Guest rows.
    for (idx, guest) in editor.attendees().iter().enumerate() {
        let is_self = my_addresses
            .iter()
            .any(|m| m.eq_ignore_ascii_case(&guest.email));
        let label = match &guest.name {
            Some(n) if !n.is_empty() => format!("{n} <{}>", guest.email),
            _ => guest.email.clone(),
        };
        let role_upper = guest.role.to_ascii_uppercase();
        let (role_text, toggleable_role) = match role_upper.as_str() {
            "OPT-PARTICIPANT" => (env.t(StringKey::CvRoleOpt), true),
            "REQ-PARTICIPANT" | "" => (env.t(StringKey::CvRoleReq), true),
            _ => (env.t(StringKey::CvRoleOther), false),
        };
        let ps_text = partstat_label(env, &guest.partstat);
        let ps_color = match guest.partstat.to_ascii_uppercase().as_str() {
            "ACCEPTED" => p.success,
            "DECLINED" => p.danger,
            "TENTATIVE" => p.warning,
            _ => p.text3,
        };
        let email_for_role = guest.email.clone();
        let email_for_remove = guest.email.clone();

        let mut row = div()
            .debug_selector(move || format!("attendee-chip-{idx}"))
            .flex()
            .flex_col()
            .py_1()
            .border_b_1()
            .border_color(rgb(p.border))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .flex()
                            .items_center()
                            .gap_1p5()
                            .overflow_x_hidden()
                            .child(div().fs_md().text_color(rgb(p.text)).child(if is_self {
                                format!("{label} ({})", env.t(StringKey::CvYou))
                            } else {
                                label
                            }))
                            .child(div().fs_xs().text_color(rgb(ps_color)).child(ps_text)),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .id(("attendee-role", idx))
                                    .debug_selector(move || format!("attendee-role-{idx}"))
                                    .px_1p5()
                                    .py_0p5()
                                    .rounded_sm()
                                    .border_1()
                                    .border_color(rgb(p.border))
                                    .fs_xs()
                                    .text_color(rgb(if role_upper == "OPT-PARTICIPANT" {
                                        p.text3
                                    } else {
                                        p.text2
                                    }))
                                    .when(can_edit && toggleable_role && !is_self, |el| {
                                        el.cursor_pointer().on_click(cx.listener(
                                            move |ed, _, _, cx| {
                                                ed.toggle_attendee_role(&email_for_role, cx);
                                            },
                                        ))
                                    })
                                    .child(role_text),
                            )
                            .when(can_edit && !is_self, |el| {
                                el.child(
                                    div()
                                        .id(("attendee-remove", idx))
                                        .debug_selector(move || format!("attendee-remove-{idx}"))
                                        .cursor_pointer()
                                        .fs_xs()
                                        .text_color(rgb(p.text3))
                                        .on_click(cx.listener(move |ed, _, window, cx| {
                                            ed.remove_attendee_clicked(
                                                &email_for_remove,
                                                window,
                                                cx,
                                            );
                                        }))
                                        .child("×"),
                                )
                            }),
                    ),
            );

        if !is_self && let Some(sub) = render_guest_subline(editor, guest, idx, info, unsaved, cx) {
            row = row.child(sub);
        }

        content = content.child(row);
    }

    // Add-guest input + contact autocomplete dropdown.
    if can_edit {
        let suggestions = editor.contact_suggestions();
        let active_idx = editor.active_suggestion();

        content = content.child(
            div()
                .flex()
                .flex_col()
                .gap_1()
                .mt_1()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_1p5()
                        .child(
                            div().flex_1().child(
                                div()
                                    .debug_selector(|| "attendee-add".into())
                                    .on_key_down(cx.listener(
                                        |ed, ev: &gpui::KeyDownEvent, window, cx| {
                                            ed.handle_attendee_input_key(ev, window, cx);
                                        },
                                    ))
                                    .child(attendee_input(editor, p, cx)),
                            ),
                        )
                        .child(
                            div()
                                .id("attendee-add-btn")
                                .debug_selector(|| "attendee-add-btn".into())
                                .cursor_pointer()
                                .px_2p5()
                                .py_1p5()
                                .rounded_md()
                                .border_1()
                                .border_color(rgb(p.border))
                                .fs_xs()
                                .text_color(rgb(p.text))
                                .on_click(cx.listener(|ed, _, window, cx| {
                                    ed.commit_attendee_draft(window, cx);
                                }))
                                .child("+"),
                        ),
                )
                .when(!suggestions.is_empty(), |el| {
                    el.child(
                        div()
                            .debug_selector(|| "attendee-autocomplete".into())
                            .p_1()
                            .rounded_md()
                            .border_1()
                            .border_color(rgb(p.border))
                            .bg(rgb(p.raised))
                            .flex()
                            .flex_col()
                            .gap_0p5()
                            .children(suggestions.iter().enumerate().map(|(i, s)| {
                                let email = s.email.clone();
                                let name = s.name.clone();
                                let selected = i == active_idx;
                                div()
                                    .id(("contact-suggest", i))
                                    .debug_selector(move || format!("contact-suggest-{i}"))
                                    .cursor_pointer()
                                    .px_2()
                                    .py_1()
                                    .rounded_sm()
                                    .bg(rgb(if selected { p.accent_subtle } else { p.raised }))
                                    .on_click(cx.listener(move |ed, _, window, cx| {
                                        ed.pick_contact_suggestion(
                                            &email,
                                            name.as_deref(),
                                            window,
                                            cx,
                                        );
                                    }))
                                    .child(
                                        div()
                                            .fs_xs()
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(rgb(p.text))
                                            .child(
                                                s.name.clone().unwrap_or_else(|| s.email.clone()),
                                            ),
                                    )
                                    .when(s.name.is_some(), |row| {
                                        row.child(
                                            div()
                                                .fs_xs()
                                                .text_color(rgb(p.text3))
                                                .child(s.email.clone()),
                                        )
                                    })
                            })),
                    )
                }),
        );
    } else if !editor.is_organizer() {
        content = content.child(
            div()
                .fs_xs()
                .text_color(rgb(p.text3))
                .child(env.t(StringKey::CvOrganizerOnly)),
        );
    }

    // AvailabilityStrip beneath attendees when timed & has guests.
    if let Some(strip) = render_availability_strip(editor, env, cx) {
        content = content.child(strip);
    }

    field(env.t(StringKey::CvAttendees), p, content)
}

fn render_inline_rsvp(
    editor: &EventEditor,
    invitation_id: i64,
    current_partstat: Option<&str>,
    p: &Palette,
    cx: &mut Context<EventEditor>,
) -> Div {
    let env = &editor.env;
    let cur = current_partstat.unwrap_or("").to_ascii_uppercase();
    let busy = editor.rsvp_busy();

    let btn = |label: &'static str, ps: RsvpPartstat, active: bool, id: &'static str| {
        div()
            .id(id)
            .debug_selector(|| id.into())
            .cursor_pointer()
            .px_2p5()
            .py_1()
            .rounded_md()
            .border_1()
            .border_color(rgb(if active { p.accent } else { p.border }))
            .bg(rgb(if active { p.accent_subtle } else { p.raised }))
            .fs_xs()
            .font_weight(if active {
                FontWeight::SEMIBOLD
            } else {
                FontWeight::NORMAL
            })
            .text_color(rgb(if active { p.accent } else { p.text }))
            .when(busy, |el| el.opacity(0.5))
            .on_click(cx.listener(move |ed, _, window, cx| {
                ed.send_inline_rsvp(invitation_id, ps, window, cx);
            }))
            .child(label)
    };

    div()
        .debug_selector(|| "editor-inline-rsvp".into())
        .mb_2()
        .p_2()
        .rounded_md()
        .border_1()
        .border_color(rgb(p.border))
        .bg(rgb(p.raised))
        .flex()
        .flex_col()
        .gap_1p5()
        .child(
            div()
                .fs_xs()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(rgb(p.text3))
                .child(env.t(StringKey::CvRsvpHead)),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .min_h(px(24.))
                .child(btn(
                    env.t(StringKey::CvRsvpYes),
                    RsvpPartstat::Accepted,
                    cur == "ACCEPTED",
                    "editor-rsvp-yes",
                ))
                .child(btn(
                    env.t(StringKey::CvRsvpMaybe),
                    RsvpPartstat::Tentative,
                    cur == "TENTATIVE",
                    "editor-rsvp-maybe",
                ))
                .child(btn(
                    env.t(StringKey::CvRsvpNo),
                    RsvpPartstat::Declined,
                    cur == "DECLINED",
                    "editor-rsvp-no",
                )),
        )
}

fn attendee_input(
    editor: &EventEditor,
    p: &'static crate::theme::Palette,
    cx: &Context<EventEditor>,
) -> TextField {
    let view = cx.weak_entity();
    TextField::new(editor.attendee_focus(), editor.attendee_text(), p)
        .focus_handle(editor.attendee_focus())
        .placeholder(editor.env.t(StringKey::CvAttendeeAddPh))
        .max_chars(200)
        .compact()
        .on_change(move |text, window, cx| {
            let _ = view.update(cx, |editor, cx| {
                editor.set_attendee_text(text, window, cx);
                cx.notify();
            });
        })
}
