//! The list of events that were declined and removed from the calendar.

use ferripost_core::i18n::StringKey;
use gpui::prelude::*;
use gpui::{AnyElement, Context, Div, FontWeight, Stateful, anchored, deferred, div, px, rgb};

use super::calendar_sheet::{CalendarSheet, DeclinedAction};
use super::named_id;
use super::types::{DeclinedEvent, RsvpPartstat};
use crate::icons::{IconKind, icon};
use crate::type_scale::TypeScale as _;
use crate::ui_kit::Look;

/// Shares of the table: event, when, organizer. The rest has fixed widths.
const DECLINED_WIDTH: f32 = 130.;
const ACTIONS_WIDTH: f32 = 230.;

fn button(
    name: &'static str,
    i: impl Into<Option<usize>>,
    label: &str,
    look: Look,
) -> Stateful<Div> {
    let p = look.palette;
    let i = i.into();
    div()
        .id(named_id(name, i.unwrap_or(0)))
        .debug_selector(move || match i {
            Some(i) => format!("{name}-{i}"),
            None => name.into(),
        })
        .flex()
        .flex_none()
        .items_center()
        .gap(px(6.))
        .h(px(32.))
        .px(px(14.))
        .rounded(look.control())
        .border_1()
        .border_color(rgb(p.border))
        .fs_sm()
        .font_weight(FontWeight::MEDIUM)
        .text_color(rgb(p.text))
        .hover(|el| el.bg(rgb(p.selected)))
        .cursor_pointer()
        .child(label.to_owned())
}

fn link(name: &'static str, i: impl Into<Option<usize>>, label: &str, look: Look) -> Stateful<Div> {
    let p = look.palette;
    let i = i.into();
    div()
        .id(named_id(name, i.unwrap_or(0)))
        .debug_selector(move || match i {
            Some(i) => format!("{name}-{i}"),
            None => name.into(),
        })
        .flex_none()
        .fs_sm()
        .text_color(rgb(p.text2))
        .hover(|el| el.text_color(rgb(p.text)).underline())
        .cursor_pointer()
        .child(label.to_owned())
}

/// The three texts of a row, or the head above them.
fn columns(first: AnyElement, when: AnyElement, organizer: AnyElement, day: AnyElement) -> Div {
    let cell = |share: f32| {
        div()
            .flex_basis(gpui::relative(share))
            .flex_shrink(1.)
            .min_w_0()
    };
    div()
        .flex()
        .gap(px(24.))
        .px(px(18.))
        .child(cell(0.4).flex_grow_1().child(first))
        .child(cell(0.25).child(when))
        .child(cell(0.2).child(organizer))
        .child(div().flex_none().w(px(DECLINED_WIDTH)).child(day))
}

impl CalendarSheet {
    fn declined_look(&self) -> Look {
        Look::new(self.env.theme, self.env.palette())
    }

    /// A click that does `action` with a row.
    fn act_on(
        &self,
        id: i64,
        action: DeclinedAction,
        cx: &mut Context<Self>,
    ) -> impl Fn(&gpui::ClickEvent, &mut gpui::Window, &mut gpui::App) + 'static {
        cx.listener(move |sheet, _, window, cx| {
            sheet.restore_menu_open = None;
            cx.notify();
            if let Some(act) = sheet.on_declined_action.clone() {
                act(id, action, window, cx);
            }
        })
    }

    fn restore_menu(
        &self,
        i: usize,
        id: i64,
        organizer: &str,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let env = &self.env;
        let look = self.declined_look();
        let p = look.palette;
        let organizer = [("organizer", organizer)];
        let choices = [
            (
                env.fmt(StringKey::DcRestoreAccept, &organizer),
                Some(RsvpPartstat::Accepted),
            ),
            (
                env.fmt(StringKey::DcRestoreMaybe, &organizer),
                Some(RsvpPartstat::Tentative),
            ),
            (env.t(StringKey::DcRestoreSilent).to_owned(), None),
        ];
        let rows = choices.into_iter().enumerate().map(|(n, (label, answer))| {
            div()
                .id(named_id("dc-restore-opt", i * 10 + n))
                .debug_selector(move || format!("dc-restore-opt-{i}-{n}"))
                .px(px(12.))
                .py(px(7.))
                .fs_sm()
                .text_color(rgb(p.text))
                .hover(|el| el.bg(rgb(p.selected)))
                .cursor_pointer()
                .on_click(self.act_on(id, DeclinedAction::Restore(answer), cx))
                .child(label)
        });
        let menu = look
            .popup()
            .debug_selector(move || format!("dc-restore-menu-{i}"))
            .py(px(4.))
            .children(rows.collect::<Vec<_>>())
            .on_mouse_down_out(cx.listener(|sheet, _, _, cx| {
                sheet.restore_menu_open = None;
                cx.notify();
            }));
        div().absolute().top_full().left_0().mt(px(4.)).child(
            deferred(anchored().snap_to_window_with_margin(px(8.)).child(menu)).with_priority(2),
        )
    }

    fn declined_row(&self, i: usize, event: &DeclinedEvent, cx: &mut Context<Self>) -> Div {
        let env = &self.env;
        let look = self.declined_look();
        let p = look.palette;
        let id = event.id;
        let named = |s: &Option<String>| s.clone().filter(|s| !s.trim().is_empty());
        let organizer = named(&event.organizer_name)
            .or_else(|| event.organizer_email.clone())
            .unwrap_or_else(|| env.t(StringKey::IcSomeone).to_owned());
        let title = event
            .summary
            .clone()
            .unwrap_or_else(|| env.t(StringKey::IcUntitled).to_owned());
        let title = div()
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(rgb(p.text))
            .child(title);
        let row = div()
            .debug_selector(move || format!("dc-row-{i}"))
            .flex()
            .items_center()
            .py(px(9.))
            .pr(px(18.))
            .border_b_1()
            .border_color(rgb(p.border))
            .fs_md()
            .text_color(rgb(p.text));
        let actions = || {
            div()
                .flex()
                .flex_none()
                .items_center()
                .justify_end()
                .gap(px(12.))
        };

        if let Some(held) = &event.pending {
            let text = match held.partstat {
                Some(RsvpPartstat::Accepted) => StringKey::DcHeldAccept,
                Some(RsvpPartstat::Tentative) => StringKey::DcHeldMaybe,
                _ => StringKey::DcHeldSilent,
            };
            let now = env.now.timestamp_millis();
            let seconds = super::invitation::seconds_left(Some(held.sends_at), now).to_string();
            let text = env.fmt(text, &[("s", &seconds), ("organizer", &organizer)]);
            return row
                .gap(px(24.))
                .pl(px(18.))
                .child(div().flex_1().min_w_0().child(title))
                .child(
                    div()
                        .debug_selector(move || format!("dc-countdown-{i}"))
                        .flex_1()
                        .min_w_0()
                        .child(text),
                )
                .child(
                    actions()
                        .child(
                            button("dc-undo", i, env.t(StringKey::IcUndo), look)
                                .on_click(self.act_on(id, DeclinedAction::Undo, cx)),
                        )
                        .child(
                            link("dc-restore-now", i, env.t(StringKey::DcRestoreNow), look)
                                .on_click(self.act_on(id, DeclinedAction::RestoreNow, cx)),
                        ),
                );
        }

        let when = super::format::format_invitation_when(
            event.start_utc,
            event.end_utc,
            event.all_day,
            event.start_day,
            event.end_day,
            env.lang,
        );
        let day = chrono::DateTime::from_timestamp_millis(event.declined_at)
            .map(|at| at.with_timezone(&chrono::Local).date_naive())
            .map(|day| super::format::medium_date(env.lang, day))
            .unwrap_or_default();
        let first = div()
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(8.))
                    .child(title)
                    .when(event.repeats, |el| {
                        el.child(
                            div()
                                .px(px(6.))
                                .rounded(look.small())
                                .border_1()
                                .border_color(rgb(p.border))
                                .fs_xs()
                                .text_color(rgb(p.text2))
                                .child(env.t(StringKey::DcSeries)),
                        )
                    }),
            )
            .children(event.restore_error.as_ref().map(|reason| {
                div()
                    .mt(px(2.))
                    .fs_sm()
                    .text_color(rgb(p.danger))
                    .child(env.fmt(StringKey::DcRestoreFailed, &[("reason", reason)]))
            }));
        let open = self.restore_menu_open == Some(i);
        let restore = div()
            .relative()
            .child(
                button("dc-restore", i, env.t(StringKey::DcRestore), look)
                    .child(icon(IconKind::Down, 12., rgb(p.text2)))
                    // While it is open, the press beside the menu closes it.
                    .when(!open, |el| {
                        el.on_click(cx.listener(move |sheet, _, _, cx| {
                            sheet.restore_menu_open = Some(i);
                            cx.notify();
                        }))
                    }),
            )
            .when(open, |el| {
                el.child(self.restore_menu(i, id, &organizer, cx))
            });
        row.child(
            columns(
                first.into_any_element(),
                when.into_any_element(),
                organizer.into_any_element(),
                day.into_any_element(),
            )
            .flex_1()
            .min_w_0(),
        )
        .child(actions().w(px(ACTIONS_WIDTH)).child(restore).child(
            link("dc-delete", i, env.t(StringKey::DcDeleteNow), look).on_click(self.act_on(
                id,
                DeclinedAction::Delete,
                cx,
            )),
        ))
    }

    fn empty_button(&self, cx: &mut Context<Self>) -> Div {
        let env = &self.env;
        let look = self.declined_look();
        let p = look.palette;
        if !self.confirm_empty {
            return div().flex_none().child(
                button("dc-empty", None, env.t(StringKey::DcEmpty), look).on_click(cx.listener(
                    |sheet, _, _, cx| {
                        sheet.confirm_empty = true;
                        cx.notify();
                    },
                )),
            );
        }
        let count = self.declined.len().to_string();
        div()
            .debug_selector(|| "dc-empty-confirm".into())
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(10.))
            .fs_sm()
            .child(env.fmt(StringKey::DcEmptyConfirm, &[("n", &count)]))
            .child(
                button("dc-empty-yes", None, env.t(StringKey::DcEmptyYes), look)
                    .border_color(rgb(p.danger))
                    .text_color(rgb(p.danger))
                    .on_click(cx.listener(|sheet, _, window, cx| {
                        sheet.confirm_empty = false;
                        cx.notify();
                        if let Some(empty) = sheet.on_empty_declined.clone() {
                            empty(window, cx);
                        }
                    })),
            )
            .child(
                link("dc-empty-cancel", None, env.t(StringKey::DcCancel), look).on_click(
                    cx.listener(|sheet, _, _, cx| {
                        sheet.confirm_empty = false;
                        cx.notify();
                    }),
                ),
            )
    }

    pub(super) fn declined_list(&self, cx: &mut Context<Self>) -> Div {
        let env = &self.env;
        let look = self.declined_look();
        let p = look.palette;
        let empty = self.declined.is_empty();
        let head = div()
            .debug_selector(|| "dc-head".into())
            .flex()
            .flex_none()
            .flex_wrap()
            .items_start()
            .gap_x(px(16.))
            .gap_y(px(8.))
            .pt(px(14.))
            .px(px(18.))
            .pb(px(12.))
            .border_b_1()
            .border_color(rgb(p.border))
            .child(
                div()
                    .flex_1()
                    .min_w(px(320.))
                    .child(
                        div()
                            .fs_lg()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(env.t(StringKey::DcTitle)),
                    )
                    .child(
                        div()
                            .mt(px(4.))
                            .max_w(px(640.))
                            .fs_sm()
                            .text_color(rgb(p.text2))
                            .child(env.t(StringKey::DcExplain)),
                    ),
            )
            .child(
                link("dc-back", None, env.t(StringKey::DcBack), look)
                    .py(px(6.))
                    .on_click(cx.listener(|sheet, _, window, cx| {
                        if let Some(close) = sheet.on_close_declined.clone() {
                            close(window, cx);
                        }
                    })),
            )
            .when(!empty, |el| el.child(self.empty_button(cx)));
        let list = div()
            .debug_selector(|| "declined-list".into())
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .child(head);
        if empty {
            return list.child(
                div()
                    .debug_selector(|| "dc-none".into())
                    .px(px(18.))
                    .py(px(24.))
                    .fs_md()
                    .italic()
                    .text_color(rgb(p.text2))
                    .child(env.t(StringKey::DcEmptyList)),
            );
        }
        let label = |key: StringKey| env.t(key).into_any_element();
        let labels = columns(
            label(StringKey::DcColEvent),
            label(StringKey::DcColWhen),
            label(StringKey::DcColOrganizer),
            label(StringKey::DcColDeclined),
        );
        let rows: Vec<Div> = self
            .declined
            .iter()
            .enumerate()
            .map(|(i, event)| self.declined_row(i, event, cx))
            .collect();
        list.child(
            div()
                .flex()
                .flex_none()
                .pt(px(8.))
                .pb(px(6.))
                .pr(px(18.))
                .border_b_1()
                .border_color(rgb(p.border))
                .fs_sm()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(rgb(p.text2))
                .child(labels.flex_1().min_w_0())
                .child(div().flex_none().w(px(ACTIONS_WIDTH))),
        )
        .child(
            div()
                .id("dc-scroll")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .children(rows),
        )
    }
}
