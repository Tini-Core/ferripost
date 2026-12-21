//! Native GPUI rendering of Ferris view (split from `ferris_view.rs` to keep
//! every file well under the crate's 800-line limit). A child module, so it
//! sees the view's private fields; the state and events live in the parent.

use std::cell::Cell;

use ferripost_core::Language;
use ferripost_core::i18n::{self, StringKey};
use gpui::{ClickEvent, Context, ElementId, Window, div, prelude::*, px, rgb};

use crate::chrome::{control_radius, font_size};
use crate::composer::DictationState;

use super::super::ferris_markdown::{cited_source_indices, render_markdown};
use super::super::ferris_state::{
    FerrisMessage, FerrisPhase, FerrisRole, FerrisSource, SemanticHit,
};
use super::{
    FerrisView, FerrisViewClearQuery, FerrisViewDictate, FerrisViewEvent, FerrisViewMoveDown,
    FerrisViewMoveUp, FerrisViewSubmit,
};

/// Blends two 0xRRGGBB colors (`t` = share of `b`) — the on-ink muted label
/// of Ferris-turn-you chip (`color-mix(in srgb, content 72%, text)`).
fn mix(a: u32, b: u32, t: f32) -> u32 {
    let channel = |shift: u32| {
        let ca = ((a >> shift) & 0xff) as f32;
        let cb = ((b >> shift) & 0xff) as f32;
        (ca + (cb - ca) * t).round().clamp(0., 255.) as u32
    };
    (channel(16) << 16) | (channel(8) << 8) | channel(0)
}

impl super::FerrisView {
    fn render_input_row(&self, cx: &Context<Self>, ids: &Cell<u64>) -> impl IntoElement {
        let p = self.env.palette();
        let query = self.store.query().to_owned();
        let placeholder = match self.phase() {
            FerrisPhase::Conversation => self.env.t(StringKey::FerrisFollowUpPh),
            _ => self.env.t(StringKey::FerrisInputPh),
        };
        let listening = self.dictation.read(cx).state() == DictationState::Listening;
        let mic_id = ids.get();
        ids.set(mic_id + 1);
        div()
            .debug_selector(|| "ferris-input-row".into())
            .flex()
            .items_center()
            .gap_2()
            .px_3()
            .py_2()
            .border_b_1()
            .border_color(rgb(p.border))
            .child(div().text_color(rgb(p.text3)).child("›"))
            .child(
                div()
                    .id("ferris-input")
                    .debug_selector(|| "ferris-input".into())
                    .on_click(cx.listener(|this, _, window, _| window.focus(&this.focus)))
                    .flex_1()
                    .min_w(px(80.))
                    .text_sm()
                    .text_color(rgb(if query.is_empty() { p.text3 } else { p.text }))
                    .child(if query.is_empty() {
                        placeholder.to_owned()
                    } else {
                        query.clone()
                    }),
            )
            .child(
                div()
                    .debug_selector(|| "ferris-mic".into())
                    .id(ElementId::Integer(mic_id))
                    .cursor_pointer()
                    .px_2()
                    .py_1()
                    .rounded(px(control_radius(self.env.theme)))
                    .text_xs()
                    .text_color(rgb(if listening { p.accent } else { p.text3 }))
                    .hover(|el| el.bg(rgb(p.hover)))
                    .on_click(cx.listener(|_, _: &ClickEvent, _, cx| {
                        cx.emit(FerrisViewEvent::DictateRequested);
                    }))
                    .child(self.env.t(StringKey::VoiceQueryStart)),
            )
            .when(!query.is_empty(), |el| {
                el.child(
                    div()
                        .text_xs()
                        .text_color(rgb(p.text3))
                        .child(self.env.t(StringKey::FerrisEscClear)),
                )
            })
    }

    fn render_empty(&self, cx: &Context<Self>, ids: &Cell<u64>) -> gpui::Div {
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
            .p_5()
            .child(div().debug_selector(|| "ferris-mascot".into()).child(
                crate::icons::ferris_animated(
                    "ferris-chat-empty",
                    crate::icons::FerrisPose::Awake,
                    56.,
                    rgb(p.ferris),
                ),
            ))
            .child(
                div()
                    .mt_4()
                    .text_xl()
                    .italic()
                    .text_color(rgb(p.text2))
                    .child(self.env.t(StringKey::ChatEmptyTitle)),
            )
            .child(
                div()
                    .mt_2()
                    .text_xs()
                    .text_color(rgb(p.text3))
                    .child(self.env.t(StringKey::FerrisEmptySub)),
            )
            .child(
                div()
                    .debug_selector(|| "ferris-suggestions".into())
                    .mt_4()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap_2()
                    .children(suggestions.iter().enumerate().map(|(i, key)| {
                        let chip_id = ids.get();
                        ids.set(chip_id + 1);
                        let key = *key;
                        div()
                            .debug_selector(move || format!("ferris-chip-{i}"))
                            .id(ElementId::Integer(chip_id))
                            .cursor_pointer()
                            .px_3()
                            .py_2()
                            .rounded(px(control_radius(self.env.theme)))
                            .border_1()
                            .border_color(rgb(p.ferris_line))
                            .text_sm()
                            .text_color(rgb(p.ferris))
                            .hover(|el| el.bg(rgb(p.ferris_bg)))
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                this.choose_suggestion(key, cx);
                            }))
                            .child(self.env.t(key))
                    })),
            )
    }

    fn render_ask_row(&self, cx: &Context<Self>, ids: &Cell<u64>) -> impl IntoElement {
        let p = self.env.palette();
        let active = self.active_entry == 0;
        let asleep = self.ask_state.asleep;
        let query = self.store.query().trim().to_owned();
        let (open_quote, close_quote) = match self.env.language {
            Language::De => ('„', '“'),
            Language::En => ('“', '”'),
        };
        let row_id = ids.get();
        ids.set(row_id + 1);
        div()
            .debug_selector(|| "ferris-ask-row".into())
            .id(ElementId::Integer(row_id))
            .cursor_pointer()
            .flex()
            .items_center()
            .gap_2()
            .px_3()
            .py_2()
            .rounded(px(control_radius(self.env.theme)))
            .when(active, |el| el.bg(rgb(p.selected)))
            .hover(|el| el.bg(rgb(p.hover)))
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.ask(cx)))
            .child(div().flex_1().text_sm().child(format!(
                "{} {open_quote}{query}{close_quote}",
                self.env.t(StringKey::FerrisAskLabel)
            )))
            .child(
                div()
                    .debug_selector(|| "ferris-ask-note".into())
                    .text_xs()
                    .text_color(rgb(if asleep { p.text3 } else { p.text2 }))
                    .child(if asleep {
                        format!("💤 {}", self.env.t(self.ask_state.note_key))
                    } else {
                        self.env.t(self.ask_state.note_key).to_owned()
                    }),
            )
            .child(div().text_xs().text_color(rgb(p.text3)).child("↵"))
    }

    fn render_hit_row(
        &self,
        hit: &SemanticHit,
        index: usize,
        cx: &Context<Self>,
        ids: &Cell<u64>,
    ) -> impl IntoElement {
        let p = self.env.palette();
        let active = self.active_entry == index + 1;
        let sender = hit
            .from_name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or(hit.from_addr.as_deref())
            .unwrap_or_else(|| self.env.t(StringKey::PalUnknownSender))
            .to_owned();
        let subject = if hit.subject.is_empty() {
            self.env.t(StringKey::PalNoSubject).to_owned()
        } else {
            hit.subject.clone()
        };
        let row_id = ids.get();
        ids.set(row_id + 1);
        div()
            .debug_selector(move || format!("ferris-hit-{index}"))
            .id(ElementId::Integer(row_id))
            .cursor_pointer()
            .flex()
            .flex_col()
            .gap_1()
            .px_3()
            .py_2()
            .rounded(px(control_radius(self.env.theme)))
            .when(active, |el| el.bg(rgb(p.selected)))
            .hover(|el| el.bg(rgb(p.hover)))
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                this.open_hit(index, cx);
            }))
            .child(
                div()
                    .flex()
                    .items_baseline()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .text_sm()
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .child(subject),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(rgb(p.text3))
                            .child(self.row_time(Some(hit.date_ms))),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_baseline()
                    .gap_2()
                    .text_xs()
                    .text_color(rgb(p.text2))
                    .child(if hit.from_addr.as_deref() == Some(sender.as_str()) {
                        sender.clone()
                    } else {
                        format!("{sender} ‹{}›", hit.from_addr.as_deref().unwrap_or(""))
                    })
                    .child(format!(
                        "{} / {}",
                        hit.account_name,
                        self.mailbox_label(hit.mailbox)
                    ))
                    .child(
                        div()
                            .text_color(rgb(if hit.confidence_clear {
                                p.success
                            } else {
                                p.warning
                            }))
                            .child(self.env.t(if hit.confidence_clear {
                                StringKey::PalHitClear
                            } else {
                                StringKey::PalHitPossible
                            })),
                    )
                    .when(active, |el| {
                        el.child(
                            div()
                                .text_color(rgb(p.accent))
                                .child(self.env.t(StringKey::FerrisHitOpen)),
                        )
                    }),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(rgb(p.text3))
                    .child(hit.excerpt.clone()),
            )
    }

    fn render_typing(&self, cx: &Context<Self>, ids: &Cell<u64>) -> gpui::Div {
        let p = self.env.palette();
        let hits = self.visible_hits().to_vec();
        let query_len = self.store.query().trim().chars().count();
        div()
            .debug_selector(|| "ferris-typing".into())
            .flex()
            .flex_col()
            .gap_1()
            .p_3()
            .child(self.render_ask_row(cx, ids))
            .child(
                div()
                    .debug_selector(|| "ferris-hits-label".into())
                    .mt_2()
                    .text_xs()
                    .text_color(rgb(p.text3))
                    .child(format!(
                        "{} · {}",
                        self.env.t(StringKey::FerrisHitsLabel),
                        self.env.t(StringKey::FerrisHitsNote)
                    )),
            )
            .when(self.search_error, |el| {
                el.child(
                    div()
                        .debug_selector(|| "ferris-search-error".into())
                        .text_sm()
                        .text_color(rgb(p.danger))
                        .child(self.env.t(StringKey::PalSearchError)),
                )
            })
            .children(
                hits.iter()
                    .enumerate()
                    .map(|(i, hit)| self.render_hit_row(hit, i, cx, ids)),
            )
            .when(
                hits.is_empty() && !self.search_error && !self.hits_pending && query_len >= 2,
                |el| {
                    el.child(
                        div()
                            .debug_selector(|| "ferris-no-hits".into())
                            .text_sm()
                            .text_color(rgb(p.text3))
                            .child(self.env.t(StringKey::PalNoMail)),
                    )
                },
            )
    }

    fn render_turn(
        &self,
        message: &FerrisMessage,
        cx: &Context<Self>,
        ids: &Cell<u64>,
    ) -> gpui::Div {
        let p = self.env.palette();
        let pending = message.pending;
        let retrieved = message.sources.len();
        let cited_idx = if pending {
            Vec::new()
        } else {
            cited_source_indices(&message.content)
        };
        let cited = message
            .sources
            .iter()
            .filter(|s| cited_idx.contains(&s.index))
            .count();
        let shown: Vec<&FerrisSource> = if cited > 0 {
            message
                .sources
                .iter()
                .filter(|s| cited_idx.contains(&s.index))
                .collect()
        } else {
            message.sources.iter().collect()
        };
        let answered_label = if shown.is_empty() {
            String::new()
        } else if cited > 0 {
            if shown.len() == 1 {
                self.env
                    .t(StringKey::FerrisAnsweredFromOneSource)
                    .to_owned()
            } else {
                i18n::fmt(
                    self.env.language,
                    StringKey::FerrisAnsweredFromSources,
                    &[("n", &shown.len().to_string())],
                )
            }
        } else if shown.len() == 1 {
            self.env.t(StringKey::FerrisAnsweredFromOne).to_owned()
        } else {
            i18n::fmt(
                self.env.language,
                StringKey::FerrisAnsweredFrom,
                &[("n", &shown.len().to_string())],
            )
        };
        let sources = message.sources.clone();
        let content = message.content.clone();
        let cancel_id = ids.get();
        ids.set(cancel_id + 1);
        div()
            .flex()
            .flex_col()
            .gap_1()
            .mt_4()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .when(pending, |el| {
                        el.child(crate::icons::ferris_animated(
                            "ferris-chat-answering",
                            crate::icons::FerrisPose::Scan,
                            18.,
                            rgb(p.ferris),
                        ))
                    })
                    .child(
                        div()
                            .text_xs()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(rgb(p.accent))
                            .child(self.env.t(StringKey::TheFerris)),
                    )
                    .child(div().text_xs().text_color(rgb(p.text3)).child(if pending {
                        self.env.t(StringKey::FerrisAnswering).to_owned()
                    } else {
                        answered_label
                    })),
            )
            .child(
                div()
                    .debug_selector(|| "ferris-answer".into())
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(render_markdown(
                        &self.env,
                        &content,
                        cx,
                        move |view: &mut FerrisView, n: u32, cx: &mut Context<FerrisView>| {
                            view.jump_to_source(&sources, n, cx);
                        },
                    )),
            )
            .when(pending && self.caret_visible, |el| {
                el.child(
                    div()
                        .debug_selector(|| "ferris-caret".into())
                        .w(px(8.))
                        .h(px(15.))
                        .bg(rgb(p.accent)),
                )
            })
            .when(pending, |el| {
                el.child(
                    div()
                        .debug_selector(|| "ferris-cancel".into())
                        .id(ElementId::Integer(cancel_id))
                        .cursor_pointer()
                        .px_3()
                        .py_1()
                        .rounded(px(control_radius(self.env.theme)))
                        .border_1()
                        .border_color(rgb(p.border))
                        .text_xs()
                        .text_color(rgb(p.text2))
                        .hover(|el| el.bg(rgb(p.hover)))
                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                            this.cancel_ask(cx);
                        }))
                        .child(self.env.t(StringKey::Cancel)),
                )
            })
            .when(!pending && !shown.is_empty(), |el| {
                el.child(self.render_sources(&shown, retrieved, cx, ids))
            })
    }

    fn render_sources(
        &self,
        shown: &[&FerrisSource],
        retrieved: usize,
        cx: &Context<Self>,
        ids: &Cell<u64>,
    ) -> impl IntoElement {
        let p = self.env.palette();
        let also_checked = retrieved.saturating_sub(shown.len());
        let rows: Vec<gpui::Div> = shown
            .iter()
            .map(|source| {
                let open_id = ids.get();
                ids.set(open_id + 1);
                let index = source.index;
                let sources = shown
                    .iter()
                    .map(|s| (*s).clone())
                    .collect::<Vec<FerrisSource>>();
                let subject = source
                    .subject
                    .clone()
                    .unwrap_or_else(|| self.env.t(StringKey::PalNoSubject).to_owned());
                let meta = match (&source.account_name, source.mailbox) {
                    (Some(account), Some(mailbox)) => {
                        let time = source
                            .date_ms
                            .map(|ts| format!(" · {}", self.row_time(Some(ts))))
                            .unwrap_or_default();
                        format!("{account} / {}{time}", self.mailbox_label(mailbox))
                    }
                    _ => String::new(),
                };
                div()
                    .debug_selector(move || format!("ferris-source-{index}"))
                    .flex()
                    .items_baseline()
                    .gap_2()
                    .text_xs()
                    .child(div().text_color(rgb(p.accent)).child(format!("[{index}]")))
                    .child(div().flex_1().child(subject))
                    .when(!meta.is_empty(), |el| {
                        el.child(div().text_color(rgb(p.text3)).child(meta))
                    })
                    .child(
                        div()
                            .id(ElementId::Integer(open_id))
                            .cursor_pointer()
                            .text_color(rgb(p.accent))
                            .hover(|el| el.text_color(rgb(p.accent_hover)))
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                this.jump_to_source(&sources, index, cx);
                            }))
                            .child(self.env.t(StringKey::FerrisSourceOpen)),
                    )
            })
            .collect();
        div()
            .debug_selector(|| "ferris-sources".into())
            .mt_2()
            .flex()
            .flex_col()
            .gap_1()
            .child(
                div()
                    .text_xs()
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(rgb(p.text3))
                    .child(self.env.t(StringKey::FerrisSources)),
            )
            .children(rows)
            .when(also_checked > 0, |el| {
                el.child(div().text_xs().text_color(rgb(p.text3)).child(i18n::fmt(
                    self.env.language,
                    StringKey::FerrisSourcesAlsoChecked,
                    &[("n", &also_checked.to_string())],
                )))
            })
    }

    fn render_conversation(&self, cx: &Context<Self>, ids: &Cell<u64>) -> gpui::Div {
        let p = self.env.palette();
        let messages = self.store.messages().to_vec();
        // Group into question+answer exchanges; the newest exchange is on top.
        let mut starts: Vec<usize> = Vec::new();
        for (i, message) in messages.iter().enumerate() {
            if message.role == FerrisRole::User || starts.is_empty() {
                starts.push(i);
            }
        }
        let mut blocks: Vec<gpui::Div> = Vec::new();
        for (position, start) in starts.iter().rev().enumerate() {
            let end = starts
                .iter()
                .find(|s| **s > *start)
                .copied()
                .unwrap_or(messages.len());
            let exchange = &messages[*start..end];
            let question = &exchange[0];
            // The conversation's first question stays the big serif heading;
            // every follow-up turn renders as the inverted-ink ferris-turn-you
            // chip (port of `ferris-turn-you`: ink background, on-ink text).
            let heading = if *start == starts[0] {
                div()
                    .text_lg()
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .child(question.content.clone())
                    .into_any_element()
            } else {
                let label = i18n::fmt(
                    self.env.language,
                    StringKey::FerrisYou,
                    &[("time", &self.row_time(Some(question.at_ms)))],
                );
                div()
                    .debug_selector(|| "ferris-turn-you".into())
                    .flex()
                    .items_baseline()
                    .gap_2()
                    .max_w(px(640.))
                    .mt_4()
                    .px_3()
                    .py_2()
                    .bg(rgb(p.text))
                    .text_color(rgb(p.content))
                    .child(
                        div()
                            .debug_selector(|| "ferris-turn-you-label".into())
                            .flex_none()
                            .text_size(px(font_size::XS))
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .text_color(rgb(mix(p.content, p.text, 0.28)))
                            .child(label),
                    )
                    .child(
                        div()
                            .debug_selector(|| "ferris-turn-you-text".into())
                            .text_size(px(font_size::MD))
                            .child(question.content.clone()),
                    )
                    .into_any_element()
            };
            let mut block = div().when(position > 0, |el| el.mt_4()).child(heading);
            if *start == starts[0] {
                block = block
                    .child(
                        div()
                            .mt_1()
                            .text_xs()
                            .text_color(rgb(p.text3))
                            .child(i18n::fmt(
                                self.env.language,
                                StringKey::FerrisYouAsked,
                                &[("time", &self.row_time(Some(question.at_ms)))],
                            )),
                    )
                    .child(div().mt_2().border_b_1().border_color(rgb(p.border)))
                    .child(div().mt_1().border_b_1().border_color(rgb(p.border)));
            }
            for answer in &exchange[1..] {
                let turn = self.render_turn(answer, cx, ids);
                block = block.child(turn);
            }
            blocks.push(block);
        }
        div()
            .debug_selector(|| "ferris-conversation".into())
            .flex()
            .flex_col()
            .p_5()
            .children(blocks)
    }

    fn render_footer(&self) -> impl IntoElement {
        let p = self.env.palette();
        let index_status = match self.index_status {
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
        div()
            .debug_selector(|| "ferris-footer".into())
            .flex()
            .items_center()
            .gap_3()
            .px_3()
            .py_2()
            .border_t_1()
            .border_color(rgb(p.border))
            .text_xs()
            .text_color(rgb(p.text3))
            .child(format!("↑↓ {}", self.env.t(StringKey::FerrisFooterHits)))
            .child(format!("↵ {}", self.env.t(StringKey::FerrisFooterOpen)))
            .child(div().flex_1())
            .child(index_status)
    }
}

impl gpui::Render for super::FerrisView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.env.palette();
        let phase = self.phase();
        let ask_error = self.store.ask_error().map(str::to_owned);
        let ids = Cell::new(0u64);
        let body = match phase {
            FerrisPhase::Empty => self.render_empty(cx, &ids),
            FerrisPhase::Typing => self.render_typing(cx, &ids),
            FerrisPhase::Asking | FerrisPhase::Conversation => self.render_conversation(cx, &ids),
        };
        div()
            .debug_selector(|| "ferris-view".into())
            .track_focus(&self.focus)
            .key_context("FerrisQuery")
            .on_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, _, cx| {
                let mut query = this.query().to_owned();
                if crate::keyboard::edit_line(&mut query, event) {
                    this.set_query(&query, cx);
                    cx.stop_propagation();
                }
            }))
            .size_full()
            .flex()
            .flex_col()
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
            .child(self.render_input_row(cx, &ids))
            .child(self.dictation.clone())
            .when_some(ask_error, |el, error| {
                el.child(
                    div()
                        .debug_selector(|| "ferris-ask-error".into())
                        .px_3()
                        .py_2()
                        .text_sm()
                        .text_color(rgb(p.danger))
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
