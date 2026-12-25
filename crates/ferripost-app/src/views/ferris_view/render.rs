//! The look of the Ferris view: one field for search and questions, the hits
//! or the conversation below it.

use crate::type_scale::TypeScale as _;

use ferripost_core::Language;
use ferripost_core::i18n::{self, StringKey};
use gpui::{
    ClickEvent, Context, Div, FontWeight, Stateful, Window, div, prelude::*, px, relative, rgb,
};

use crate::composer::DictationState;
use crate::icons::{FerrisPose, IconKind, ferris_animated, icon};
use crate::one_line::one_line;
use crate::text_edit::TextField;
use crate::theme::Palette;
use crate::ui_kit::Look;

use super::super::ferris_markdown::render_markdown;
use super::super::ferris_state::{
    FerrisMessage, FerrisPhase, FerrisRole, FerrisSource, SemanticHit,
};
use super::{
    FerrisView, FerrisViewClearQuery, FerrisViewDictate, FerrisViewEvent, FerrisViewMoveDown,
    FerrisViewMoveUp, FerrisViewSubmit,
};

/// The width of questions, answers and their sources.
const READING_WIDTH: f32 = 640.;

/// A small outlined word at the end of a row.
fn key_box(p: &Palette, label: &str) -> Div {
    div()
        .flex_none()
        .px(px(5.))
        .py(px(1.))
        .border_1()
        .border_color(rgb(p.border))
        .text_color(rgb(p.text2))
        .fs_xs()
        .line_height(relative(1.25))
        .child(label.to_owned())
}

impl FerrisView {
    fn look(&self) -> Look {
        Look {
            palette: self.env.palette(),
            theme: self.env.theme,
        }
    }

    fn render_input_row(&self, cx: &Context<Self>) -> Div {
        let p = self.env.palette();
        let query = self.store.query();
        let placeholder = self.env.t(match self.phase() {
            FerrisPhase::Conversation => StringKey::FerrisFollowUpPh,
            _ => StringKey::FerrisInputPh,
        });
        let listening = self.dictation.read(cx).state() == DictationState::Listening;
        let label = self.env.t(StringKey::VoiceQueryStart).to_owned();
        div()
            .debug_selector(|| "ferris-input-row".into())
            .flex()
            .flex_none()
            .items_center()
            .gap(px(12.))
            .px(px(20.))
            .py(px(15.))
            .border_b_1()
            .border_color(rgb(p.border_strong))
            .child(
                div()
                    .flex_none()
                    .fs_lg()
                    .line_height(relative(1.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(p.text2))
                    .child("›"),
            )
            .child(
                div()
                    .id("ferris-input")
                    .debug_selector(|| "ferris-input".into())
                    .flex_1()
                    .min_w(px(80.))
                    .fs_base()
                    .line_height(px(20.))
                    .font_weight(FontWeight::MEDIUM)
                    .child(
                        TextField::bound(&self.focus, query, p, cx, |view, text, cx| {
                            view.set_query(text, cx);
                        })
                        .max_chars(super::MAX_QUERY_CHARS)
                        .placeholder(placeholder)
                        .placeholder_color(p.text2),
                    ),
            )
            .child(
                div()
                    .id("ferris-mic")
                    .debug_selector(|| "ferris-mic".into())
                    .flex_none()
                    .cursor_pointer()
                    .fs_xs()
                    .line_tight()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(rgb(if listening { p.accent } else { p.text2 }))
                    .tooltip(crate::chrome::sidebar::tooltip_for(
                        label,
                        None,
                        self.env.language,
                    ))
                    .on_click(cx.listener(|_, _: &ClickEvent, _, cx| {
                        cx.emit(FerrisViewEvent::DictateRequested);
                    }))
                    .child("◉ ⌘D"),
            )
            .when(!query.is_empty(), |el| {
                el.child(
                    div()
                        .flex_none()
                        .fs_xs()
                        .line_tight()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(rgb(p.text3))
                        .child(self.env.t(StringKey::FerrisEscClear)),
                )
            })
    }

    fn render_empty(&self, cx: &Context<Self>) -> Div {
        let p = self.env.palette();
        let suggestions = [
            StringKey::ChatSuggestion1,
            StringKey::ChatSuggestion2,
            StringKey::ChatSuggestion3,
        ];
        div()
            .debug_selector(|| "ferris-empty".into())
            .size_full()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .p(px(24.))
            .child(
                div()
                    .debug_selector(|| "ferris-mascot".into())
                    .child(ferris_animated(
                        "ferris-chat-empty",
                        FerrisPose::Awake,
                        64.,
                        rgb(p.ferris),
                    )),
            )
            .child(
                div()
                    .mt(px(16.))
                    .fs_xl()
                    .line_tight()
                    .italic()
                    .text_color(rgb(p.text2))
                    .child(self.env.t(StringKey::ChatEmptyTitle)),
            )
            .child(
                div()
                    .mt(px(6.))
                    .fs_xs()
                    .line_tight()
                    .text_color(rgb(p.text3))
                    .child(self.env.t(StringKey::FerrisEmptySub)),
            )
            .child(
                div()
                    .debug_selector(|| "ferris-suggestions".into())
                    .mt(px(22.))
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(8.))
                    .children(suggestions.into_iter().enumerate().map(|(i, key)| {
                        div()
                            .id(("ferris-chip", i))
                            .debug_selector(move || format!("ferris-chip-{i}"))
                            .cursor_pointer()
                            .px(px(12.))
                            .py(px(6.))
                            .border_1()
                            .border_color(rgb(p.border))
                            .fs_xs()
                            .line_height(relative(1.2))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(rgb(p.text2))
                            .hover(|el| el.border_color(rgb(p.text2)).text_color(rgb(p.text)))
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                this.choose_suggestion(key, cx);
                            }))
                            .child(self.env.t(key))
                    })),
            )
    }

    /// A row that `↑↓` reach, with a bar at the left while it is chosen.
    fn entry_row(&self, id: String, active: bool, bar: u32) -> Stateful<Div> {
        let p = self.env.palette();
        div()
            .id(gpui::SharedString::from(id.clone()))
            .debug_selector(move || id.clone())
            .cursor_pointer()
            .w_full()
            .border_l(px(3.))
            .border_color(gpui::transparent_black())
            .when(active, |el| el.border_color(rgb(bar)).bg(rgb(p.app)))
            .hover(|el| el.bg(rgb(p.app)))
            .pl(px(17.))
            .pr(px(20.))
    }

    fn render_ask_row(&self, cx: &Context<Self>) -> Stateful<Div> {
        let p = self.env.palette();
        let asleep = self.ask_state.asleep;
        let query = self.store.query().trim();
        let label = self.env.t(StringKey::FerrisAskLabel);
        let question = match self.env.language {
            Language::De => format!("{label} „{query}“"),
            Language::En => format!("{label} “{query}”"),
        };
        self.entry_row("ferris-ask-row".into(), self.active_entry == 0, p.accent)
            .flex()
            .items_center()
            .gap(px(11.))
            .pt(px(12.))
            .pb(px(13.))
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.ask(cx)))
            .child(
                div()
                    .min_w_0()
                    .fs_base()
                    .line_height(relative(1.3))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(rgb(if asleep { p.text3 } else { p.text }))
                    .child(one_line(question)),
            )
            .child(
                div()
                    .debug_selector(|| "ferris-ask-note".into())
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(px(6.))
                    .fs_xs()
                    .line_height(relative(1.25))
                    .text_color(rgb(p.accent))
                    .when(asleep, |el| {
                        el.child(ferris_animated(
                            "ferris-ask-asleep",
                            FerrisPose::Asleep,
                            24.,
                            rgb(p.ferris),
                        ))
                    })
                    .child(self.env.t(self.ask_state.note_key)),
            )
            .child(div().flex_1())
            .child(key_box(p, "↵"))
    }

    fn render_hit_row(&self, hit: &SemanticHit, index: usize, cx: &Context<Self>) -> Stateful<Div> {
        let p = self.env.palette();
        let active = self.active_entry == index + 1;
        let name = hit.from_name.as_deref().map(str::trim);
        let sender = match (name.filter(|name| !name.is_empty()), &hit.from_addr) {
            (Some(name), Some(address)) if name != address => format!("{name} ‹{address}›"),
            (Some(name), _) => name.to_owned(),
            (None, Some(address)) => address.clone(),
            (None, None) => self.env.t(StringKey::PalUnknownSender).to_owned(),
        };
        let subject = match hit.subject.as_str() {
            "" => self.env.t(StringKey::PalNoSubject).to_owned(),
            subject => subject.to_owned(),
        };
        let place = format!("{} / {}", hit.account_name, self.mailbox_label(hit.mailbox));
        let (fit, faded) = if hit.confidence_clear {
            (StringKey::PalHitClear, 1.)
        } else {
            (StringKey::PalHitPossible, 0.65)
        };
        self.entry_row(format!("ferris-hit-{index}"), active, p.border_strong)
            .flex()
            .flex_col()
            .gap(px(4.))
            .pt(px(11.))
            .pb(px(12.))
            .text_color(rgb(if active { p.text } else { p.text2 }))
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                this.open_hit(index, cx);
            }))
            .child(
                div()
                    .flex()
                    .items_baseline()
                    .gap(px(14.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .fs_base()
                            .line_height(relative(1.25))
                            .font_weight(FontWeight(550.))
                            .child(one_line(subject)),
                    )
                    .child(
                        div()
                            .flex_none()
                            .fs_xs()
                            .line_height(relative(1.2))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(rgb(p.text2))
                            .child(self.row_time(Some(hit.date_ms))),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_baseline()
                    .gap(px(10.))
                    .fs_xs()
                    .line_height(relative(1.3))
                    .text_color(rgb(p.text2))
                    .child(
                        div()
                            .min_w_0()
                            .max_w(relative(0.42))
                            .child(one_line(sender)),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .text_color(rgb(p.text3))
                            .child(one_line(place)),
                    )
                    .child(div().flex_1())
                    .child(
                        div()
                            .flex_none()
                            .text_color(rgb(p.accent))
                            .opacity(faded)
                            .child(self.env.t(fit)),
                    )
                    .when(active, |el| {
                        el.child(key_box(p, self.env.t(StringKey::FerrisHitOpen)))
                    }),
            )
            .children(hit.file.as_ref().map(|file| {
                div()
                    .debug_selector(|| "ferris-hit-file".into())
                    .flex()
                    .items_center()
                    .gap(px(5.))
                    .fs_xs()
                    .line_height(relative(1.3))
                    .text_color(rgb(p.accent))
                    .child(icon(IconKind::Clip, 12., rgb(p.accent)))
                    .child(div().flex_1().min_w_0().child(one_line(file.clone())))
            }))
            .child(
                div()
                    .w_full()
                    .fs_sm()
                    .line_height(relative(1.35))
                    .line_clamp(2)
                    .text_color(rgb(p.text2))
                    .child(hit.excerpt.clone()),
            )
    }

    fn render_typing(&self, cx: &Context<Self>) -> Div {
        let p = self.env.palette();
        let hits = self.visible_hits();
        let searched = self.store.query().trim().chars().count() >= 2;
        let note = |selector: &'static str, key, color| {
            div()
                .debug_selector(move || selector.into())
                .px(px(17.))
                .pt(px(13.))
                .pb(px(16.))
                .fs_sm()
                .line_height(relative(1.4))
                .italic()
                .text_color(rgb(color))
                .child(self.env.t(key))
        };
        let list = if self.search_error {
            vec![
                note("ferris-search-error", StringKey::PalSearchError, p.danger).into_any_element(),
            ]
        } else if hits.is_empty() && searched && !self.hits_pending {
            vec![note("ferris-no-hits", StringKey::PalNoMail, p.text3).into_any_element()]
        } else {
            let rows = hits.iter().enumerate().map(|(i, hit)| {
                div()
                    .border_t_1()
                    .border_color(rgb(p.border))
                    .child(self.render_hit_row(hit, i, cx))
                    .into_any_element()
            });
            rows.collect()
        };
        div()
            .debug_selector(|| "ferris-typing".into())
            .flex()
            .flex_col()
            .child(self.render_ask_row(cx))
            .child(
                div()
                    .debug_selector(|| "ferris-hits-label".into())
                    .flex()
                    .gap(px(4.))
                    .pl(px(17.))
                    .pr(px(20.))
                    .pt(px(9.))
                    .pb(px(5.))
                    .border_t_1()
                    .border_color(rgb(p.border))
                    .fs_xs()
                    .line_height(relative(1.2))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(rgb(p.accent))
                    .child(self.env.t(StringKey::FerrisHitsLabel))
                    .child(
                        div()
                            .text_color(rgb(p.text3))
                            .child(format!("· {}", self.env.t(StringKey::FerrisHitsNote))),
                    ),
            )
            .children(list)
    }

    fn render_turn(&self, message: &FerrisMessage, cx: &Context<Self>) -> Div {
        let p = self.env.palette();
        let pending = message.pending;
        let (shown, from_citations) = message.shown_sources();
        let label = match (shown.len(), from_citations) {
            _ if pending => Some(StringKey::FerrisAnswering),
            (0, _) => None,
            (1, true) => Some(StringKey::FerrisAnsweredFromOneSource),
            (_, true) => Some(StringKey::FerrisAnsweredFromSources),
            (1, false) => Some(StringKey::FerrisAnsweredFromOne),
            (_, false) => Some(StringKey::FerrisAnsweredFrom),
        };
        let count = shown.len().to_string();
        let label = label.map(|key| i18n::fmt(self.env.language, key, &[("n", &count)]));
        let sources = message.sources.clone();
        div()
            .flex()
            .flex_col()
            .child(
                div()
                    .mt(px(16.))
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .when(pending, |el| {
                        el.child(ferris_animated(
                            "ferris-chat-answering",
                            FerrisPose::Scan,
                            24.,
                            rgb(p.ferris),
                        ))
                    })
                    .child(
                        div()
                            .fs_sm()
                            .line_tight()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(p.accent))
                            .child(self.env.t(StringKey::TheFerris)),
                    )
                    .children(label.map(|label| {
                        div()
                            .fs_xs()
                            .line_tight()
                            .text_color(rgb(p.text2))
                            .child(label)
                    })),
            )
            .child(
                div()
                    .debug_selector(|| "ferris-answer".into())
                    .flex()
                    .flex_col()
                    .w_full()
                    .max_w(px(READING_WIDTH))
                    .mt(px(8.))
                    .fs_base()
                    .line_height(relative(1.7))
                    .child(render_markdown(
                        &self.env,
                        &message.content,
                        cx,
                        move |view: &mut FerrisView, n: u32, cx: &mut Context<FerrisView>| {
                            view.jump_to_source(&sources, n, cx);
                        },
                    ))
                    .when(pending && self.caret_visible, |el| {
                        el.child(
                            div()
                                .debug_selector(|| "ferris-caret".into())
                                .w(px(8.))
                                .h(px(15.))
                                .bg(rgb(p.accent)),
                        )
                    }),
            )
            .when(pending, |el| {
                el.child(
                    div().mt(px(10.)).flex().child(
                        self.look()
                            .small_outline("ferris-cancel", self.env.t(StringKey::Cancel))
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                this.cancel_ask(cx);
                            })),
                    ),
                )
            })
            .when(!pending && !shown.is_empty(), |el| {
                let unused = message.sources.len() - shown.len();
                el.child(self.render_sources(&shown, unused, cx))
            })
    }

    fn render_sources(&self, shown: &[&FerrisSource], unused: usize, cx: &Context<Self>) -> Div {
        let p = self.env.palette();
        let rows = shown.iter().enumerate().map(|(i, source)| {
            let index = source.index;
            let sources = vec![(*source).clone()];
            let subject = source
                .subject
                .clone()
                .unwrap_or_else(|| self.env.t(StringKey::PalNoSubject).to_owned());
            let place = source.account_name.as_ref().zip(source.mailbox);
            let place = place.map(|(account, mailbox)| {
                let mut text = format!("{account} / {}", self.mailbox_label(mailbox));
                if source.date_ms.is_some() {
                    text.push_str(&format!(" · {}", self.row_time(source.date_ms)));
                }
                div().flex_none().text_color(rgb(p.text2)).child(text)
            });
            div()
                .debug_selector(move || format!("ferris-source-{index}"))
                .flex()
                .items_baseline()
                .gap(px(10.))
                .px(px(14.))
                .py(px(10.))
                .when(i > 0, |el| el.border_t_1().border_color(rgb(p.border)))
                .child(
                    div()
                        .flex_none()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(rgb(p.accent))
                        .child(format!("[{index}]")),
                )
                .child(
                    div()
                        .min_w_0()
                        .fs_md()
                        .font_weight(FontWeight(550.))
                        .child(one_line(subject)),
                )
                .children(place)
                .child(div().flex_1())
                .child(
                    div()
                        .id(("ferris-source-open", i))
                        .flex_none()
                        .cursor_pointer()
                        .text_color(rgb(p.text2))
                        .hover(|el| el.text_color(rgb(p.text)))
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            this.jump_to_source(&sources, index, cx);
                        }))
                        .child(self.env.t(StringKey::FerrisSourceOpen)),
                )
        });
        div()
            .debug_selector(|| "ferris-sources".into())
            .w_full()
            .max_w(px(READING_WIDTH))
            .child(
                div()
                    .mt(px(20.))
                    .fs_sm()
                    .line_tight()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(p.text2))
                    .child(self.env.t(StringKey::FerrisSources)),
            )
            .child(
                div()
                    .mt(px(8.))
                    .flex()
                    .flex_col()
                    .border_1()
                    .border_color(rgb(p.border))
                    .bg(rgb(p.pane))
                    .fs_xs()
                    .line_height(relative(1.2))
                    .children(rows)
                    .when(unused > 0, |el| {
                        el.child(
                            div()
                                .px(px(14.))
                                .py(px(8.))
                                .border_t_1()
                                .border_color(rgb(p.border))
                                .text_color(rgb(p.text2))
                                .child(i18n::fmt(
                                    self.env.language,
                                    StringKey::FerrisSourcesAlsoChecked,
                                    &[("n", &unused.to_string())],
                                )),
                        )
                    }),
            )
    }

    /// The questions with their answers, the newest at the top.
    fn render_conversation(&self, cx: &Context<Self>) -> Div {
        let p = self.env.palette();
        let rule = || div().h(px(1.)).w_full().bg(rgb(p.border_strong));
        let mut exchanges: Vec<Div> = Vec::new();
        for message in self.store.messages() {
            if message.role == FerrisRole::Assistant
                && let Some(exchange) = exchanges.pop()
            {
                exchanges.push(exchange.child(self.render_turn(message, cx)));
                continue;
            }
            let time = self.row_time(Some(message.at_ms).filter(|at| *at > 0));
            exchanges.push(
                div()
                    .debug_selector(|| "ferris-question".into())
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .w_full()
                            .fs_xl()
                            .line_tight()
                            .font_weight(FontWeight::MEDIUM)
                            .child(message.content.clone()),
                    )
                    .child(
                        div()
                            .mt(px(5.))
                            .fs_sm()
                            .line_height(relative(1.45))
                            .text_color(rgb(p.text2))
                            .child(i18n::fmt(
                                self.env.language,
                                StringKey::FerrisYouAsked,
                                &[("time", &time)],
                            )),
                    )
                    .child(rule().mt(px(18.)))
                    .child(rule().mt(px(2.))),
            );
        }
        div()
            .debug_selector(|| "ferris-conversation".into())
            .flex()
            .flex_col()
            .gap(px(34.))
            .px(px(28.))
            .py(px(24.))
            .children(exchanges.into_iter().rev())
    }

    fn render_footer(&self) -> Div {
        let p = self.env.palette();
        let index_status = match self.index_status {
            Some(status) if status.files_waiting > 0 => i18n::fmt(
                self.env.language,
                StringKey::FerrisFilesWaiting,
                &[("n", &status.files_waiting.to_string())],
            ),
            Some(status) => i18n::fmt(
                self.env.language,
                StringKey::FerrisIndexStatus,
                &[
                    ("n", &status.searchable_messages.to_string()),
                    ("coverage", &status.coverage_percent.to_string()),
                ],
            ),
            None => self.env.t(StringKey::PalIndexLocal).to_owned(),
        };
        let hint = |key: &'static str, label| {
            div()
                .flex()
                .flex_none()
                .gap(px(4.))
                .child(div().text_color(rgb(p.text)).child(key))
                .child(self.env.t(label))
        };
        div()
            .debug_selector(|| "ferris-footer".into())
            .flex()
            .flex_none()
            .gap(px(14.))
            .px(px(20.))
            .py(px(9.))
            .border_t_1()
            .border_color(rgb(p.border))
            .fs_xs()
            .line_height(relative(1.2))
            .text_color(rgb(p.text3))
            .child(hint("↑↓", StringKey::FerrisFooterHits))
            .child(hint("↵", StringKey::FerrisFooterOpen))
            .child(div().flex_1())
            .child(div().min_w_0().child(one_line(index_status)))
    }
}

impl gpui::Render for super::FerrisView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.env.palette();
        let phase = self.phase();
        let ask_error = self.store.ask_error().map(str::to_owned);
        let body = match phase {
            FerrisPhase::Empty => self.render_empty(cx),
            FerrisPhase::Typing => self.render_typing(cx),
            FerrisPhase::Asking | FerrisPhase::Conversation => self.render_conversation(cx),
        };
        div()
            .debug_selector(|| "ferris-view".into())
            .key_context("FerrisQuery")
            .size_full()
            .flex()
            .flex_col()
            .p(px(20.))
            .bg(rgb(p.content))
            .text_color(rgb(p.text))
            .on_action(cx.listener(|this, _: &FerrisViewMoveUp, _, cx| this.move_selection(-1, cx)))
            .on_action(
                cx.listener(|this, _: &FerrisViewMoveDown, _, cx| this.move_selection(1, cx)),
            )
            .on_action(cx.listener(|this, _: &FerrisViewSubmit, _, cx| this.run_active(cx)))
            .on_action(cx.listener(|this, _: &FerrisViewClearQuery, _, cx| {
                // Esc cascade, step 1: a non-empty field clears first and
                // consumes the keystroke; an empty field propagates to the
                // shell's escape cascade (key bindings dispatch actions
                // before key-down listeners, so this decides the cascade).
                if this.query().is_empty() {
                    cx.propagate();
                } else {
                    this.clear_query(cx);
                }
            }))
            .on_action(cx.listener(|_, _: &FerrisViewDictate, _, cx| {
                cx.emit(FerrisViewEvent::DictateRequested);
            }))
            .child(self.render_input_row(cx))
            .child(self.dictation.clone())
            .when_some(ask_error, |el, error| {
                el.child(
                    div()
                        .debug_selector(|| "ferris-ask-error".into())
                        .flex_none()
                        .px(px(20.))
                        .py(px(9.))
                        .border_b_1()
                        .border_color(rgb(p.border))
                        .fs_sm()
                        .line_height(relative(1.4))
                        .italic()
                        .text_color(rgb(p.accent))
                        .child(i18n::fmt(
                            self.env.language,
                            StringKey::ChatError,
                            &[("msg", &error)],
                        )),
                )
            })
            .child(
                div()
                    .id("ferris-body-scroll")
                    .flex_1()
                    .flex()
                    .flex_col()
                    .overflow_y_scroll()
                    .track_scroll(&self.scroll)
                    .child(body),
            )
            .child(self.render_footer())
    }
}
