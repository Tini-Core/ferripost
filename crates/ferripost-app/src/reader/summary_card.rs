//! Ferris's summary of the open conversation, above its emails.

use ferripost_ai::conversation::{ConversationSummary, Gaps, Point, Source};
use ferripost_core::i18n::StringKey;
use gpui::prelude::*;
use gpui::{Context, Div, FontWeight, SharedString, div, px, rgb};

use crate::calendar_ui::short_day_month;
use crate::chrome::sidebar::tooltip_for;
use crate::icons::{IconKind, icon_with_stroke};
use crate::lists::tasks_list::due_badge;
use crate::reader::{EmailSheet, EmailSheetEvent, ReaderEnv};
use crate::type_scale::TypeScale as _;
use crate::ui_kit::Look;

/// The summary of a conversation, once the user asked for it.
#[derive(Clone, Debug, PartialEq)]
pub enum SummaryView {
    Reading,
    Ready {
        summary: ConversationSummary,
        /// An email came after it.
        outdated: bool,
    },
    Failed(StringKey),
}

pub(super) fn summary_card(
    env: &ReaderEnv,
    view: &SummaryView,
    cx: &mut Context<EmailSheet>,
) -> Div {
    let p = env.palette();
    let look = Look::new(env.theme, p);
    let head = match view {
        SummaryView::Ready { summary, .. } if summary.read > 1 => {
            env.fmt(StringKey::SummaryOf, &[("n", &summary.read.to_string())])
        }
        _ => env.t(StringKey::SummaryHead).to_owned(),
    };
    div()
        .debug_selector(|| "conversation-summary".into())
        .mt(px(14.))
        .px(px(16.))
        .pt(px(10.))
        .pb(px(14.))
        .flex()
        .flex_col()
        .rounded(look.card())
        .border_1()
        .border_color(rgb(p.ferris_line))
        .bg(rgb(p.ferris_bg))
        .text_color(rgb(p.text))
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(8.))
                .child(icon_with_stroke(IconKind::Ferris, 16., 1.75, rgb(p.ferris)))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .fs_sm()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(head),
                )
                .child(
                    look.icon_button("summary-close", IconKind::X, 14., 24., false)
                        .debug_selector(|| "summary-close".into())
                        .tooltip(tooltip_for(
                            env.t(StringKey::SummaryClose).to_owned(),
                            None,
                            env.lang,
                        ))
                        .on_click(cx.listener(|_, _, _, cx| {
                            cx.emit(EmailSheetEvent::CloseSummary);
                        })),
                ),
        )
        .map(|card| match view {
            SummaryView::Reading => card.child(
                paragraph(env.t(StringKey::SummaryReading))
                    .debug_selector(|| "summary-reading".into())
                    .text_color(rgb(p.text2)),
            ),
            SummaryView::Failed(reason) => card
                .child(paragraph(env.t(*reason)).debug_selector(|| "summary-failed".into()))
                .child(again_button(look, env, cx)),
            SummaryView::Ready { summary, outdated } => card
                .child(paragraph(summary.gist.clone()))
                .children(section(
                    env,
                    "decided",
                    StringKey::SummaryDecided,
                    &summary.decided,
                    cx,
                ))
                .children(section(
                    env,
                    "open",
                    StringKey::SummaryOpen,
                    &summary.open,
                    cx,
                ))
                .children(section(
                    env,
                    "expected",
                    StringKey::SummaryExpected,
                    &summary.expected_of_user,
                    cx,
                ))
                .when(summary.expected_of_user.is_empty(), |card| {
                    card.child(
                        paragraph(env.t(StringKey::SummaryNothingExpected))
                            .debug_selector(|| "summary-nothing-expected".into()),
                    )
                })
                .child(note(env, &summary.gaps))
                .when(*outdated, |card| {
                    card.child(
                        div()
                            .debug_selector(|| "summary-outdated".into())
                            .flex()
                            .items_center()
                            .gap(px(10.))
                            .child(paragraph(env.t(StringKey::SummaryOutdated)))
                            .child(again_button(look, env, cx)),
                    )
                }),
        })
}

fn paragraph(text: impl Into<SharedString>) -> Div {
    div()
        .mt(px(6.))
        .fs_md()
        .line_height(gpui::relative(1.5))
        .child(text.into())
}

fn again_button(look: Look, env: &ReaderEnv, cx: &mut Context<EmailSheet>) -> Div {
    let button = look
        .small_outline("summary-again", env.t(StringKey::SummaryAgain))
        .on_click(cx.listener(|_, _, _, cx| cx.emit(EmailSheetEvent::Summarize)));
    div().mt(px(8.)).flex().child(button)
}

fn section(
    env: &ReaderEnv,
    name: &'static str,
    title: StringKey,
    points: &[Point],
    cx: &mut Context<EmailSheet>,
) -> Option<Div> {
    let p = env.palette();
    let rows: Vec<Div> = points
        .iter()
        .enumerate()
        .map(|(index, point)| point_row(env, name, index, point, cx))
        .collect();
    (!rows.is_empty()).then(|| {
        div()
            .debug_selector(move || format!("summary-{name}"))
            .mt(px(12.))
            .child(
                div()
                    .fs_sm()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(p.text2))
                    .child(env.t(title)),
            )
            .children(rows)
    })
}

fn point_row(
    env: &ReaderEnv,
    section: &'static str,
    index: usize,
    point: &Point,
    cx: &mut Context<EmailSheet>,
) -> Div {
    let p = env.palette();
    // Without the clock a lone "Fri" would look like a part of the source.
    let due = point.due.map(|due| {
        div()
            .flex()
            .items_center()
            .gap(px(4.))
            .child(icon_with_stroke(IconKind::Clock, 13., 1.75, rgb(p.text2)))
            .child(due_badge(env.lang, &due.to_string(), false, &env.now, p))
    });
    let link = point.source.as_ref().map(|source| {
        let id = source.message_id;
        div()
            .id((section, index))
            .debug_selector(move || format!("summary-source-{section}-{index}"))
            .flex_none()
            .max_w(px(220.))
            .overflow_hidden()
            .cursor_pointer()
            .fs_xs()
            .text_color(rgb(p.text2))
            .hover(|el| el.text_color(rgb(p.text)))
            .border_b_1()
            .border_color(rgb(p.border_strong))
            .on_click(cx.listener(move |sheet, _, _, cx| sheet.scroll_to_message(id, cx)))
            .child(source_label(env, source))
    });
    div()
        .mt(px(5.))
        .flex()
        .items_start()
        .gap(px(8.))
        .child(
            div()
                .flex_none()
                .mt(px(9.))
                .size(px(4.))
                .rounded_full()
                .bg(rgb(p.ferris)),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .child(
                    div()
                        .fs_md()
                        .line_height(gpui::relative(1.5))
                        .child(point.text.clone()),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(10.))
                        .children(link)
                        .children(due),
                ),
        )
}

/// `Anna Berg, 3 Dec`
fn source_label(env: &ReaderEnv, source: &Source) -> SharedString {
    let who = source
        .sender
        .clone()
        .unwrap_or_else(|| env.t(StringKey::SummaryYou).to_owned());
    let day = source
        .date
        .and_then(chrono::DateTime::from_timestamp_millis)
        .map(|at| short_day_month(env.lang, at.with_timezone(&chrono::Local).date_naive()));
    match day {
        Some(day) => format!("{who}, {day}").into(),
        None => who.into(),
    }
}

/// How far the summary can be trusted, with everything that Ferris did not read.
fn note(env: &ReaderEnv, gaps: &Gaps) -> Div {
    let count = |key, n: usize| (n > 0).then(|| env.fmt(key, &[("n", &n.to_string())]));
    let left_out: Vec<String> = [
        count(StringKey::SummaryGapOlder, gaps.older),
        count(StringKey::SummaryGapText, gaps.without_text),
        count(StringKey::SummaryGapPhishing, gaps.dangerous),
    ]
    .into_iter()
    .flatten()
    .collect();
    let mut text = vec![env.t(StringKey::SummaryCheck).to_owned()];
    if !left_out.is_empty() {
        let list = left_out.join(", ");
        text.push(env.fmt(StringKey::SummaryNotRead, &[("list", &list)]));
    }
    text.extend(count(StringKey::SummaryGapShortened, gaps.shortened));
    div()
        .debug_selector(|| "summary-note".into())
        .mt(px(12.))
        .fs_xs()
        .line_height(gpui::relative(1.5))
        .text_color(rgb(env.palette().text2))
        .child(text.join(" "))
}
