//! The top of the inbox list: where the mail comes from, the button that looks
//! for new mail, the mailbox tabs and the filters.

use std::time::Duration;

use gpui::{
    Animation, AnimationExt as _, AnyElement, App, Context, Div, Entity, IntoElement, SharedString,
    Stateful, div, prelude::*, px, rgb,
};

use ferripost_core::i18n::{StringKey, fmt, t};

use super::inbox_list::{InboxEvent, InboxList};
use crate::chrome::command_bar::Mbox;
use crate::chrome::sidebar::tooltip_for;
use crate::icons::{IconKind, icon_with_stroke, turned_icon};
use crate::one_line::one_line;
use crate::theme::Palette;
use crate::type_scale::TypeScale as _;
use crate::ui_kit::Look;

/// How long the refresh arrows turn after a click.
const REFRESH_SPIN: Duration = Duration::from_millis(2500);

impl InboxList {
    /// Where the mail comes from, the filters and the mailbox tabs. An open
    /// folder and the folder view replace the account filter and the tabs.
    pub(super) fn controls(&self, look: Look, entity: &Entity<Self>) -> AnyElement {
        let palette = look.palette;
        let unread = self.unread_count();
        let folder_view = self.show_folders || self.folder_label.is_some();
        let title = self
            .folder_label
            .clone()
            .unwrap_or_else(|| self.location_label.clone());
        div()
            .flex_none()
            .flex()
            .flex_col()
            .gap(px(10.))
            .pt(px(14.))
            .px(px(16.))
            .pb(px(10.))
            .border_b_1()
            .border_color(rgb(palette.border))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        div()
                            .min_w_0()
                            .fs_lg()
                            .line_tight()
                            .font_weight(gpui::FontWeight(650.))
                            .child(one_line(title)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .fs_sm()
                            .whitespace_nowrap()
                            .text_color(rgb(palette.text2))
                            .when(unread > 0, |el| {
                                el.child(fmt(
                                    self.lang,
                                    StringKey::FrameUnread,
                                    &[("n", &unread.to_string())],
                                ))
                            }),
                    )
                    .child(self.refresh_button(look, entity)),
            )
            .when(!folder_view, |el| {
                el.child(self.account_filter.render(self.lang, look, entity))
                    .child(self.mailbox_tabs(palette, entity))
            })
            .when(self.mbox.holds_inbox_mail(), |el| {
                el.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .min_h(px(22.))
                        .when(self.mbox == Mbox::Inbox, |el| {
                            el.child(div().flex_1().child(self.filter_menu(look, entity)))
                        })
                        .children(self.snoozed_toggle(look, entity)),
                )
            })
            .into_any_element()
    }

    fn mailbox_tabs(&self, palette: &Palette, entity: &Entity<Self>) -> AnyElement {
        let tabs = [
            (Mbox::Inbox, StringKey::MboxInbox, self.counts.inbox),
            (Mbox::Sent, StringKey::MboxSent, self.counts.sent),
            (Mbox::Spam, StringKey::MboxSpam, self.counts.spam),
        ];
        div()
            .relative()
            .flex()
            .gap(px(18.))
            // The line under all tabs; the active tab draws over it.
            .child(
                div()
                    .absolute()
                    .left_0()
                    .right_0()
                    .bottom_0()
                    .h(px(1.))
                    .bg(rgb(palette.border)),
            )
            .children(tabs.map(|(mbox, label, count)| {
                // Snoozed mail is a part of the inbox and has no tab of its own.
                let active =
                    self.mbox == mbox || (mbox == Mbox::Inbox && self.mbox == Mbox::Snoozed);
                let entity = entity.clone();
                let id = format!("tab-{label:?}").to_lowercase();
                let selector = id.clone();
                div()
                    .id(SharedString::from(id))
                    .debug_selector(move || selector)
                    .flex()
                    .items_baseline()
                    .gap(px(4.))
                    .pt(px(4.))
                    .pb(px(8.))
                    .border_b_2()
                    .border_color(if active {
                        gpui::Hsla::from(rgb(palette.accent))
                    } else {
                        gpui::transparent_black()
                    })
                    .cursor_pointer()
                    .fs_md()
                    .line_tight()
                    .font_weight(gpui::FontWeight(if active { 650. } else { 500. }))
                    .text_color(rgb(if active { palette.text } else { palette.text2 }))
                    .hover(|el| el.text_color(rgb(palette.text)))
                    .on_click(move |_, _, cx: &mut App| {
                        entity.update(cx, |this, cx| this.show(mbox, cx));
                    })
                    .child(t(self.lang, label))
                    .child(
                        div()
                            .fs_xs()
                            .font_weight(gpui::FontWeight::NORMAL)
                            .text_color(rgb(palette.text2))
                            .child(count.to_string()),
                    )
            }))
            .into_any_element()
    }

    /// Looks for new mail. The turning arrows only answer the click: new mail
    /// arrives on its own.
    fn refresh(&mut self, cx: &mut Context<Self>) {
        cx.emit(InboxEvent::Refresh);
        self.refreshing = Some(cx.spawn(async move |list, cx| {
            cx.background_executor().timer(REFRESH_SPIN).await;
            let _ = list.update(cx, |list, cx| {
                list.refreshing = None;
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn refresh_button(&self, look: Look, entity: &Entity<Self>) -> Stateful<Div> {
        let palette = look.palette;
        let refresh = entity.clone();
        div()
            .id("refresh")
            .debug_selector(|| "refresh".into())
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .size(px(33.))
            .border_1()
            .border_color(rgb(palette.border))
            .rounded(look.small())
            .bg(rgb(palette.content))
            .cursor_pointer()
            .hover(|el| el.bg(rgb(palette.hover)))
            .tooltip(tooltip_for(
                t(self.lang, StringKey::RefreshTitle).to_owned(),
                None,
                self.lang,
            ))
            .on_click(move |_, _, cx| {
                refresh.update(cx, |list, cx| list.refresh(cx));
            })
            .child(self.refresh_icon(palette))
    }

    fn refresh_icon(&self, palette: &Palette) -> AnyElement {
        let color = rgb(palette.text2);
        if self.refreshing.is_none() {
            return icon_with_stroke(IconKind::Refresh, 13., 1.5, color).into_any_element();
        }
        div()
            .size(px(13.))
            .with_animation(
                "refresh-spin",
                Animation::new(Duration::from_millis(900)).repeat(),
                move |el, turn| el.child(turned_icon(IconKind::Refresh, 13., 1.5, color, turn)),
            )
            .into_any_element()
    }
}
