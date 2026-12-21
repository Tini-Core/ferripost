//! The proposal, kept and event-suggestion cards: a guest's counter-proposal (COUNTER), the
//! organizer keeping the time (DECLINECOUNTER) and AI-extracted meeting
//! suggestions.

use std::rc::Rc;

use ferripost_core::i18n::StringKey;
use gpui::prelude::*;
use gpui::{App, Context, Div, FontWeight, Window, div, px, rgb};

use crate::calendar_ui::card_text::{
    card_note, day_strip, organizer_name, seconds_left, state_line, week_strip,
};
use crate::calendar_ui::format::{format_invitation_when, proposed_when};
use crate::calendar_ui::invitation_cards::{AnswerHandler, InviteIdHandler};
use crate::calendar_ui::types::{CounterStatus, InvitationView, RsvpPartstat};
use crate::reader::ReaderEnv;

/// A proposal-card decide callback: the partstat plus an optional comment
/// message (the "keep" decision tells the guest with a note).
pub type DecideHandler = Rc<dyn Fn(RsvpPartstat, &str, &mut Window, &mut App)>;

/// The proposal card (`ProposalCard`): a guest's counter-proposal on an event
/// the user organizes.
pub struct ProposalCard {
    env: ReaderEnv,
    inv: InvitationView,
    keeping: bool,
    busy: bool,
    /// The "keep" message to the guest (edited in the keeping form).
    message: String,
    message_focus: gpui::FocusHandle,
    on_decide: Option<DecideHandler>,
    on_undo: Option<InviteIdHandler>,
    on_send_now: Option<InviteIdHandler>,
    on_open_event: Option<InviteIdHandler>,
}

impl ProposalCard {
    pub fn new(env: ReaderEnv, inv: InvitationView, cx: &mut Context<Self>) -> Self {
        Self {
            env,
            inv,
            keeping: false,
            busy: false,
            message: String::new(),
            message_focus: cx.focus_handle(),
            on_decide: None,
            on_undo: None,
            on_send_now: None,
            on_open_event: None,
        }
    }

    pub fn on_decide(
        mut self,
        f: impl Fn(RsvpPartstat, &str, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_decide = Some(Rc::new(f));
        self
    }

    pub fn on_undo(mut self, f: impl Fn(i64, &mut Window, &mut App) + 'static) -> Self {
        self.on_undo = Some(Rc::new(f));
        self
    }

    pub fn on_send_now(mut self, f: impl Fn(i64, &mut Window, &mut App) + 'static) -> Self {
        self.on_send_now = Some(Rc::new(f));
        self
    }

    /// "Open in calendar": jump to the event in the calendar view.
    pub fn on_open_event(mut self, f: impl Fn(i64, &mut Window, &mut App) + 'static) -> Self {
        self.on_open_event = Some(Rc::new(f));
        self
    }

    pub fn set_keeping(&mut self, keeping: bool, cx: &mut Context<Self>) {
        self.keeping = keeping;
        cx.notify();
    }

    /// Whether the keep message form is showing (for tests).
    pub fn keeping(&self) -> bool {
        self.keeping
    }

    /// The current keep message (for tests / the composition root).
    pub fn message(&self) -> &str {
        &self.message
    }
}

impl gpui::Render for ProposalCard {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let env = self.env.clone();
        let p = env.palette();
        let inv = self.inv.clone();
        let counter = inv.counter.clone().unwrap_or_default();
        let name = counter
            .proposer_name
            .clone()
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| counter.proposer_email.clone());
        let first = name.split_whitespace().next().unwrap_or(&name).to_owned();
        let title = inv
            .summary
            .clone()
            .unwrap_or_else(|| env.t(StringKey::IcUntitled).to_owned());
        let open = counter.status == CounterStatus::Open;
        let pending = inv.pending.is_some();
        let now_ms = env.now.timestamp_millis();
        let secs = seconds_left(inv.pending.as_ref().map(|p| p.sends_at), now_ms);

        let head = match counter.status {
            CounterStatus::Accepted => env.fmt(StringKey::OtPropAcceptedHead, &[("name", &name)]),
            CounterStatus::Kept => env.t(StringKey::OtPropKeptHead).to_owned(),
            CounterStatus::Open if self.keeping => env.t(StringKey::OtPropKeepHead).to_owned(),
            CounterStatus::Open => env.fmt(StringKey::OtPropFrom, &[("name", &name)]),
            _ => env.fmt(StringKey::OtPropFromPast, &[("name", &name)]),
        };

        let proposed = match (inv.start_utc, inv.end_utc) {
            (Some(s), Some(e)) => proposed_when(s, e, env.lang),
            _ => String::new(),
        };
        let current = counter
            .current
            .map(|(s, e)| proposed_when(s, e, env.lang))
            .unwrap_or_default();

        let show_times = !matches!(
            counter.status,
            CounterStatus::Untrusted | CounterStatus::Outdated | CounterStatus::Series
        );

        let on_decide = self.on_decide.clone();
        let on_undo = self.on_undo.clone();
        let on_send_now = self.on_send_now.clone();
        let on_open_event = self.on_open_event.clone();
        let id = inv.id;
        let busy = self.busy;

        let mut notes: Vec<Div> = Vec::new();
        if counter.status == CounterStatus::Untrusted {
            notes.push(card_note(env.t(StringKey::OtPropUntrusted), true, p));
        }
        if counter.status == CounterStatus::Series {
            notes.push(card_note(
                &env.fmt(StringKey::OtPropSeries, &[("name", &name)]),
                true,
                p,
            ));
        }
        if counter.status == CounterStatus::Outdated {
            notes.push(card_note(
                &env.fmt(StringKey::OtPropOutdated, &[("time", &current)]),
                false,
                p,
            ));
        }

        div()
            .id("proposal-card")
            .debug_selector(|| "proposal-card".into())
            .flex()
            .flex_col()
            .w_full()
            .px_4()
            .py_3()
            .rounded_lg()
            .border_1()
            .border_color(rgb(p.border))
            .bg(rgb(p.raised))
            .child(
                div()
                    .debug_selector(|| "ot-kicker".into())
                    .text_xs()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(p.accent))
                    .child(head),
            )
            .child(
                div()
                    .debug_selector(|| "inv-title".into())
                    .text_lg()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(p.text))
                    .child(title),
            )
            // The user's hours/days around the event (availability strip).
            .when_some(inv.day.clone(), |el, day| {
                el.child(day_strip(&env, &day, p))
            })
            .when_some(inv.week.clone(), |el, week| {
                el.child(week_strip(&env, &week, p))
            })
            .when(show_times && !self.keeping, |el| {
                el.child(
                    div().debug_selector(|| "inv-rows".into()).mt_2().child(
                        div()
                            .flex()
                            .gap_2()
                            .child(
                                div()
                                    .w(px(72.))
                                    .text_xs()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(rgb(p.text3))
                                    .child(env.t(StringKey::IcRowWhen)),
                            )
                            .child(div().flex_1().text_sm().text_color(rgb(p.text)).child(
                                if counter.status == CounterStatus::Kept {
                                    current.clone()
                                } else {
                                    format!("{proposed} (was: {current})")
                                },
                            )),
                    ),
                )
            })
            .when_some(counter.comment.clone(), |el, comment| {
                if open && !self.keeping {
                    el.child(
                        div()
                            .debug_selector(|| "ot-card-quote".into())
                            .mt_2()
                            .px_2()
                            .py_1p5()
                            .rounded_md()
                            .bg(rgb(p.hover))
                            .text_sm()
                            .italic()
                            .text_color(rgb(p.text2))
                            .child(format!("“{comment}”")),
                    )
                } else {
                    el
                }
            })
            .children(notes)
            .when(open && !pending && !self.keeping, |el| {
                let on_decide = on_decide.clone();
                let on_open_event = on_open_event.clone();
                let local_id = inv.local_event.as_ref().map(|e| e.object_id);
                el.child(
                    div()
                        .debug_selector(|| "inv-acts".into())
                        .flex()
                        .items_center()
                        .gap_2()
                        .mt_3()
                        .flex_wrap()
                        .child(
                            div()
                                .id("proposal-accept")
                                .debug_selector(|| "proposal-accept".into())
                                .cursor_pointer()
                                .px_3()
                                .py_1p5()
                                .rounded_md()
                                .bg(rgb(p.accent))
                                .text_sm()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(rgb(p.on_accent))
                                .when(busy, |el| el.opacity(0.5))
                                .on_click(cx.listener(
                                    move |_, _: &gpui::ClickEvent, window, cx| {
                                        if let Some(cb) = &on_decide {
                                            cb(RsvpPartstat::Accepted, "", window, cx);
                                        }
                                    },
                                ))
                                .child(env.t(StringKey::OtPropAccept)),
                        )
                        .child(
                            div()
                                .id("proposal-keep")
                                .debug_selector(|| "proposal-keep".into())
                                .cursor_pointer()
                                .px_3()
                                .py_1p5()
                                .rounded_md()
                                .border_1()
                                .border_color(rgb(p.border))
                                .text_sm()
                                .text_color(rgb(p.text))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.set_keeping(true, cx);
                                }))
                                .child(env.t(StringKey::OtPropKeep)),
                        )
                        .when_some(local_id, |el, oid| {
                            let on_open_event = on_open_event.clone();
                            el.child(
                                div()
                                    .id("proposal-open")
                                    .debug_selector(|| "proposal-open".into())
                                    .cursor_pointer()
                                    .text_sm()
                                    .text_color(rgb(p.accent))
                                    .on_click(cx.listener(
                                        move |_, _: &gpui::ClickEvent, window, cx| {
                                            if let Some(cb) = &on_open_event {
                                                cb(oid, window, cx);
                                            }
                                        },
                                    ))
                                    .child(env.t(StringKey::IcOpenInCalendar)),
                            )
                        }),
                )
                .child(
                    div()
                        .debug_selector(|| "inv-tell".into())
                        .mt_2()
                        .text_xs()
                        .text_color(rgb(p.text3))
                        .child(env.fmt(
                            StringKey::OtPropDecideNote,
                            &[("n", &counter.guest_count.to_string()), ("name", &first)],
                        )),
                )
            })
            // The "keep" message form: tell the guest why the time stays.
            .when(open && self.keeping && !pending, |el| {
                let on_decide = on_decide.clone();
                let first = first.clone();
                el.child(
                    div()
                        .debug_selector(|| "proposal-keeping".into())
                        .flex()
                        .flex_col()
                        .gap_2()
                        .mt_3()
                        .child(
                            div()
                                .text_xs()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(rgb(p.text3))
                                .child(env.fmt(StringKey::OtPropMessageTo, &[("name", &first)])),
                        )
                        .child(
                            div()
                                .id("proposal-keep-message")
                                .debug_selector(|| "proposal-keep-message".into())
                                .w_full()
                                .min_h(px(60.))
                                .px_2()
                                .py_1p5()
                                .rounded_md()
                                .border_1()
                                .border_color(rgb(p.border))
                                .bg(rgb(p.raised))
                                .text_sm()
                                .cursor(gpui::CursorStyle::IBeam)
                                .track_focus(&self.message_focus)
                                .on_click(cx.listener(|this, _, window, _| {
                                    window.focus(&this.message_focus);
                                }))
                                .on_key_down(cx.listener(
                                    |this, event: &gpui::KeyDownEvent, _, cx| {
                                        if crate::keyboard::edit_form_field(
                                            &mut this.message,
                                            event,
                                            cx,
                                        ) {
                                            cx.stop_propagation();
                                            cx.notify();
                                        }
                                    },
                                ))
                                .child(if self.message.is_empty() {
                                    env.t(StringKey::IvOptional).to_owned()
                                } else {
                                    self.message.clone()
                                }),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_3()
                                .child(
                                    div()
                                        .id("proposal-keep-tell")
                                        .debug_selector(|| "proposal-keep-tell".into())
                                        .cursor_pointer()
                                        .px_3()
                                        .py_1p5()
                                        .rounded_md()
                                        .bg(rgb(p.accent))
                                        .text_sm()
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(rgb(p.on_accent))
                                        .when(busy, |el| el.opacity(0.5))
                                        .on_click(cx.listener(
                                            move |this, _: &gpui::ClickEvent, window, cx| {
                                                let msg = this.message.clone();
                                                this.set_keeping(false, cx);
                                                if let Some(cb) = &on_decide {
                                                    cb(RsvpPartstat::Declined, &msg, window, cx);
                                                }
                                            },
                                        ))
                                        .child(
                                            env.fmt(StringKey::OtPropKeepTell, &[("name", &first)]),
                                        ),
                                )
                                .child(
                                    div()
                                        .id("proposal-keep-back")
                                        .debug_selector(|| "proposal-keep-back".into())
                                        .cursor_pointer()
                                        .text_sm()
                                        .text_color(rgb(p.text3))
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.set_keeping(false, cx);
                                        }))
                                        .child(env.t(StringKey::OtBack)),
                                ),
                        ),
                )
            })
            .when(pending, |el| {
                let held_key = match inv.pending.as_ref().map(|p| p.partstat) {
                    Some(RsvpPartstat::Accepted) => StringKey::OtPropHeldAccept,
                    _ => StringKey::OtPropHeldKeep,
                };
                let on_undo = on_undo.clone();
                let on_send_now = on_send_now.clone();
                el.child(
                    div()
                        .id("inv-pending")
                        .debug_selector(|| "inv-pending".into())
                        .flex()
                        .items_center()
                        .gap_2()
                        .mt_2()
                        .px_2()
                        .py_1p5()
                        .rounded_md()
                        .bg(rgb(p.warning_subtle))
                        .child(div().text_xs().child("🕐"))
                        .child(
                            div()
                                .flex_1()
                                .text_xs()
                                .text_color(rgb(p.text2))
                                .child(env.fmt(
                                    held_key,
                                    &[
                                        ("time", &proposed),
                                        ("n", &counter.guest_count.to_string()),
                                        ("name", &first),
                                        ("s", &secs.to_string()),
                                    ],
                                )),
                        )
                        .child(
                            div()
                                .id("inv-undo")
                                .debug_selector(|| "inv-undo".into())
                                .cursor_pointer()
                                .text_xs()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(rgb(p.accent))
                                .on_click(cx.listener(
                                    move |_, _: &gpui::ClickEvent, window, cx| {
                                        if let Some(cb) = &on_undo {
                                            cb(id, window, cx);
                                        }
                                    },
                                ))
                                .child(env.t(StringKey::IcUndo)),
                        )
                        .child(
                            div()
                                .id("inv-send-now")
                                .debug_selector(|| "inv-send-now".into())
                                .cursor_pointer()
                                .text_xs()
                                .text_color(rgb(p.text3))
                                .on_click(cx.listener(
                                    move |_, _: &gpui::ClickEvent, window, cx| {
                                        if let Some(cb) = &on_send_now {
                                            cb(id, window, cx);
                                        }
                                    },
                                ))
                                .child(env.t(StringKey::IcSendNow)),
                        ),
                )
            })
            .when(counter.status == CounterStatus::Accepted, |el| {
                let date = counter
                    .decided_at
                    .and_then(chrono::DateTime::from_timestamp_millis)
                    .map(|dt| {
                        crate::calendar_ui::format::medium_date(
                            env.lang,
                            dt.with_timezone(&chrono::Local).date_naive(),
                        )
                    })
                    .unwrap_or_default();
                el.child(state_line(
                    "✓",
                    &env.fmt(StringKey::OtPropAcceptedNote, &[("date", &date)]),
                    p,
                ))
            })
            .when(counter.status == CounterStatus::Kept, |el| {
                let date = counter
                    .decided_at
                    .and_then(chrono::DateTime::from_timestamp_millis)
                    .map(|dt| {
                        crate::calendar_ui::format::medium_date(
                            env.lang,
                            dt.with_timezone(&chrono::Local).date_naive(),
                        )
                    })
                    .unwrap_or_default();
                el.child(state_line(
                    "✓",
                    &env.fmt(
                        StringKey::OtPropKeptNote,
                        &[("name", &first), ("date", &date)],
                    ),
                    p,
                ))
            })
            .text_color(rgb(p.text))
    }
}

/// The kept card (`KeptCard`): the organizer keeps the time (DECLINECOUNTER).
pub struct KeptCard {
    env: ReaderEnv,
    inv: InvitationView,
    busy: bool,
    on_answer: Option<AnswerHandler>,
}

impl KeptCard {
    pub fn new(env: ReaderEnv, inv: InvitationView, _cx: &mut Context<Self>) -> Self {
        Self {
            env,
            inv,
            busy: false,
            on_answer: None,
        }
    }

    pub fn on_answer(mut self, f: impl Fn(RsvpPartstat, &mut Window, &mut App) + 'static) -> Self {
        self.on_answer = Some(Rc::new(f));
        self
    }
}

impl gpui::Render for KeptCard {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let env = self.env.clone();
        let p = env.palette();
        let inv = self.inv.clone();
        let kept = inv.kept.clone().unwrap_or_default();
        let organizer = organizer_name(&env, &inv);
        let title = inv
            .summary
            .clone()
            .unwrap_or_else(|| env.t(StringKey::IcUntitled).to_owned());
        let when = format_invitation_when(
            inv.start_utc,
            inv.end_utc,
            inv.all_day,
            inv.start_day,
            inv.end_day,
            env.lang,
        );
        let on_answer = self.on_answer.clone();
        let busy = self.busy;

        let answer_btn = |label: &'static str, partstat: RsvpPartstat, id: &'static str| {
            let on_answer = on_answer.clone();
            let active = kept.my_partstat.as_deref() == Some(partstat.as_str());
            div()
                .id(id)
                .debug_selector(|| id.into())
                .cursor_pointer()
                .px_3()
                .py_1p5()
                .rounded_md()
                .border_1()
                .border_color(rgb(p.border))
                .text_sm()
                .font_weight(FontWeight::MEDIUM)
                .when(active, |el| {
                    el.bg(rgb(p.accent_subtle)).text_color(rgb(p.accent))
                })
                .when(!active, |el| el.text_color(rgb(p.text)))
                .when(busy, |el| el.opacity(0.5))
                .on_click(cx.listener(move |_, _: &gpui::ClickEvent, window, cx| {
                    if let Some(cb) = &on_answer {
                        cb(partstat, window, cx);
                    }
                }))
                .child(label)
        };

        div()
            .id("kept-card")
            .debug_selector(|| "kept-card".into())
            .flex()
            .flex_col()
            .w_full()
            .px_4()
            .py_3()
            .rounded_lg()
            .border_1()
            .border_color(rgb(p.border))
            .bg(rgb(p.raised))
            .child(
                div()
                    .debug_selector(|| "ot-kicker".into())
                    .text_xs()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(p.accent))
                    .child(env.fmt(StringKey::OtKeepsHead, &[("name", &organizer)])),
            )
            .child(
                div()
                    .debug_selector(|| "inv-title".into())
                    .text_lg()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(p.text))
                    .child(title),
            )
            .when(!when.is_empty(), |el| {
                el.child(
                    div()
                        .debug_selector(|| "inv-sub".into())
                        .text_sm()
                        .text_color(rgb(p.text3))
                        .child(when),
                )
            })
            .when_some(kept.comment.clone(), |el, comment| {
                el.child(
                    div()
                        .debug_selector(|| "ot-card-quote".into())
                        .mt_2()
                        .px_2()
                        .py_1p5()
                        .rounded_md()
                        .bg(rgb(p.hover))
                        .text_sm()
                        .italic()
                        .text_color(rgb(p.text2))
                        .child(format!("“{comment}”")),
                )
            })
            .when(!kept.trusted, |el| {
                el.child(card_note(env.t(StringKey::OtKeepsUntrusted), true, p))
            })
            .when(kept.trusted && kept.invitation_id.is_none(), |el| {
                el.child(card_note(env.t(StringKey::OtKeepsNoInvitation), false, p))
            })
            .when(kept.trusted && kept.invitation_id.is_some(), |el| {
                el.child(
                    div()
                        .debug_selector(|| "inv-acts".into())
                        .flex()
                        .items_center()
                        .gap_2()
                        .mt_3()
                        .child(answer_btn(
                            env.t(StringKey::IcAccept),
                            RsvpPartstat::Accepted,
                            "kept-accept",
                        ))
                        .child(answer_btn(
                            env.t(StringKey::IcMaybe),
                            RsvpPartstat::Tentative,
                            "kept-maybe",
                        ))
                        .child(answer_btn(
                            env.t(StringKey::IcDecline),
                            RsvpPartstat::Declined,
                            "kept-decline",
                        )),
                )
                .child(
                    div()
                        .debug_selector(|| "inv-tell".into())
                        .mt_2()
                        .text_xs()
                        .text_color(rgb(p.text3))
                        .child(env.t(StringKey::OtKeepsNote)),
                )
            })
            .text_color(rgb(p.text))
    }
}

/// The AI event-suggestion card (`EventSuggestionCard`): "Add to calendar" /
/// "Edit…" / "Dismiss", with a kind badge and a cleanly formatted when.
pub struct EventSuggestionCard {
    env: ReaderEnv,
    suggestion: crate::calendar_ui::types::EventSuggestionView,
    on_accept: Option<InviteIdHandler>,
    on_dismiss: Option<InviteIdHandler>,
    on_edit: Option<InviteIdHandler>,
}

impl EventSuggestionCard {
    pub fn new(
        env: ReaderEnv,
        suggestion: crate::calendar_ui::types::EventSuggestionView,
        _cx: &mut Context<Self>,
    ) -> Self {
        Self {
            env,
            suggestion,
            on_accept: None,
            on_dismiss: None,
            on_edit: None,
        }
    }

    pub fn on_accept(mut self, f: impl Fn(i64, &mut Window, &mut App) + 'static) -> Self {
        self.on_accept = Some(Rc::new(f));
        self
    }

    pub fn on_dismiss(mut self, f: impl Fn(i64, &mut Window, &mut App) + 'static) -> Self {
        self.on_dismiss = Some(Rc::new(f));
        self
    }

    /// "Edit before adding": open the editor prefilled from the suggestion.
    pub fn on_edit(mut self, f: impl Fn(i64, &mut Window, &mut App) + 'static) -> Self {
        self.on_edit = Some(Rc::new(f));
        self
    }
}

impl gpui::Render for EventSuggestionCard {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let env = self.env.clone();
        let p = env.palette();
        let s = self.suggestion.clone();
        let on_accept = self.on_accept.clone();
        let on_dismiss = self.on_dismiss.clone();
        let on_edit = self.on_edit.clone();
        let id = s.id;
        let accepted = s.state == crate::calendar_ui::types::SuggestionState::Accepted;
        let no_calendar = s.calendar_id.is_none();
        let system_tz = iana_time_zone::get_timezone().unwrap_or_else(|_| "UTC".to_owned());

        // Cleanly formatted wall time as named in the mail (no conversion).
        let when = crate::calendar_ui::format::format_suggestion_when(
            s.all_day,
            &s.start_local,
            &s.end_local,
            s.tzid.as_deref(),
            env.lang,
            &system_tz,
        );
        // Where: location and link joined.
        let where_ = [s.location.clone(), s.link.clone()]
            .into_iter()
            .flatten()
            .filter(|v| !v.trim().is_empty())
            .collect::<Vec<_>>()
            .join(" · ");
        let kind_key = match s.kind {
            crate::calendar_ui::types::SuggestionKind::Confirmed => {
                StringKey::EventSuggestConfirmed
            }
            crate::calendar_ui::types::SuggestionKind::Proposed => StringKey::EventSuggestProposed,
        };

        div()
            .id("event-suggestion-card")
            .debug_selector(|| "event-suggestion-card".into())
            .flex()
            .flex_col()
            .w_full()
            .px_4()
            .py_3()
            .rounded_lg()
            .border_1()
            .border_color(rgb(p.border))
            .bg(rgb(p.raised))
            .child(
                div()
                    .debug_selector(|| "suggestion-kicker".into())
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1p5()
                            .text_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(p.ferris))
                            .child(crate::icons::ferris_static(
                                crate::icons::FerrisPose::Awake,
                                16.,
                                rgb(p.ferris),
                            ))
                            .child(env.t(StringKey::EventSuggestHead)),
                    )
                    .child(
                        div()
                            .debug_selector(|| "suggestion-kind".into())
                            .text_xs()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(rgb(p.text3))
                            .border_1()
                            .border_color(rgb(p.border))
                            .rounded_sm()
                            .px_1p5()
                            .py_0p5()
                            .child(env.t(kind_key)),
                    ),
            )
            .child(
                div()
                    .debug_selector(|| "suggestion-title".into())
                    .text_lg()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(p.text))
                    .child(s.title.clone()),
            )
            .child(
                div()
                    .debug_selector(|| "suggestion-when".into())
                    .flex()
                    .gap_2()
                    .text_sm()
                    .child(
                        div()
                            .flex_none()
                            .w(px(52.))
                            .text_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(p.text3))
                            .child(env.t(StringKey::EventSuggestWhen)),
                    )
                    .child(div().flex_1().text_color(rgb(p.text)).child(when)),
            )
            .when(!where_.is_empty(), |el| {
                el.child(
                    div()
                        .debug_selector(|| "suggestion-where".into())
                        .flex()
                        .gap_2()
                        .text_sm()
                        .child(
                            div()
                                .flex_none()
                                .w(px(52.))
                                .text_xs()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(rgb(p.text3))
                                .child(env.t(StringKey::EventSuggestWhere)),
                        )
                        .child(
                            div()
                                .flex_1()
                                .text_color(rgb(p.text3))
                                .child(where_.clone()),
                        ),
                )
            })
            .when(!accepted, |el| {
                el.child(
                    div()
                        .debug_selector(|| "suggestion-acts".into())
                        .flex()
                        .items_center()
                        .gap_2()
                        .mt_3()
                        .flex_wrap()
                        .child(
                            div()
                                .id("suggestion-accept")
                                .debug_selector(|| "suggestion-accept".into())
                                .px_3()
                                .py_1p5()
                                .rounded_md()
                                .bg(rgb(p.accent))
                                .text_sm()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(rgb(p.on_accent))
                                .when(no_calendar, |el| el.opacity(0.5))
                                .when(!no_calendar, |el| {
                                    el.cursor_pointer().on_click(cx.listener(
                                        move |_, _: &gpui::ClickEvent, window, cx| {
                                            if let Some(cb) = &on_accept {
                                                cb(id, window, cx);
                                            }
                                        },
                                    ))
                                })
                                .child(env.t(StringKey::EventSuggestAdd)),
                        )
                        .child(
                            div()
                                .id("suggestion-edit")
                                .debug_selector(|| "suggestion-edit".into())
                                .cursor_pointer()
                                .text_sm()
                                .text_color(rgb(p.accent))
                                .on_click(cx.listener(
                                    move |_, _: &gpui::ClickEvent, window, cx| {
                                        if let Some(cb) = &on_edit {
                                            cb(id, window, cx);
                                        }
                                    },
                                ))
                                .child(env.t(StringKey::EventSuggestEdit)),
                        )
                        .child(
                            div()
                                .id("suggestion-dismiss")
                                .debug_selector(|| "suggestion-dismiss".into())
                                .cursor_pointer()
                                .text_sm()
                                .text_color(rgb(p.text3))
                                .on_click(cx.listener(
                                    move |_, _: &gpui::ClickEvent, window, cx| {
                                        if let Some(cb) = &on_dismiss {
                                            cb(id, window, cx);
                                        }
                                    },
                                ))
                                .child(env.t(StringKey::EventSuggestDismiss)),
                        ),
                )
            })
            .when(no_calendar && !accepted, |el| {
                el.child(
                    div()
                        .debug_selector(|| "suggestion-no-calendar".into())
                        .mt_1()
                        .text_xs()
                        .text_color(rgb(p.text3))
                        .child(env.t(StringKey::EventSuggestNoCalendar)),
                )
            })
            .when(accepted, |el| {
                el.child(state_line("✓", env.t(StringKey::EventSuggestAdded), p))
            })
            .text_color(rgb(p.text))
    }
}

/// The day of one meeting of a series, from its RECURRENCE-ID.
pub fn meeting_day_label(recurrence_id: &str, env: &ReaderEnv) -> String {
    crate::calendar_ui::format::meeting_day(recurrence_id, env.lang)
}
