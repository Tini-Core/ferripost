//! The question before a newsletter is left: who hears of it, in what way, and
//! whether its old issues leave the inbox too. Nothing goes out before the
//! main button is pressed.

use chrono::DateTime;
use ferripost_core::Language;
use ferripost_core::i18n::{StringKey, fmt, format_long_date, t};
use ferripost_mail::unsubscribe::UnsubscribeRoute;
use gpui::{
    Context, EventEmitter, FocusHandle, FontWeight, KeyDownEvent, Render, SharedString, Window,
    div, prelude::*, px, rgb,
};
use url::Url;

use crate::keyboard::EscapeCascade;
use crate::overlays::card::{card, scrim};
use crate::theme::{Mode, Palette, Theme};
use crate::type_scale::TypeScale as _;
use crate::ui_kit::{Button, ButtonKind, Look};

/// What the user is asked about.
#[derive(Clone, Debug, PartialEq)]
pub struct UnsubscribeQuestion {
    pub account_id: i64,
    /// The address of the user that gets the newsletter.
    pub account_addr: String,
    pub sender_name: String,
    pub sender_addr: String,
    pub route: UnsubscribeRoute,
    /// Where the user can finish it when the request fails.
    pub page: Option<Url>,
    /// The mail looks like spam or phishing.
    pub suspicious: bool,
    pub unsubscribed_at: Option<i64>,
    /// The conversations in the inbox that would be archived.
    pub issues: Vec<String>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum UnsubscribePhase {
    #[default]
    Asking,
    /// The request is on its way.
    Working,
    Failed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UnsubscribeEvent {
    /// Leave the newsletter in the way that the dialog names.
    Confirm,
    /// Open the website after the request failed.
    OpenPage,
}

impl EventEmitter<UnsubscribeEvent> for UnsubscribeDialog {}

pub struct UnsubscribeDialog {
    pub theme: Theme,
    pub mode: Mode,
    pub lang: Language,
    question: Option<UnsubscribeQuestion>,
    phase: UnsubscribePhase,
    archive: bool,
    focus: FocusHandle,
    /// The keyboard goes to the dialog with its first frame.
    take_focus: bool,
}

/// The day of a time stamp, in words.
pub fn day_of(lang: Language, at_ms: i64) -> String {
    let at = DateTime::from_timestamp_millis(at_ms).unwrap_or_default();
    format_long_date(lang, at.with_timezone(&chrono::Local).date_naive())
}

/// The name of a website for the user, or an empty text.
pub fn host_of(url: &Url) -> &str {
    url.host_str().unwrap_or_default()
}

impl UnsubscribeDialog {
    pub fn new(theme: Theme, mode: Mode, lang: Language, cx: &mut Context<Self>) -> Self {
        Self {
            theme,
            mode,
            lang,
            question: None,
            phase: UnsubscribePhase::Asking,
            archive: true,
            focus: cx.focus_handle(),
            take_focus: false,
        }
    }

    pub fn ask(&mut self, question: UnsubscribeQuestion, cx: &mut Context<Self>) {
        self.question = Some(question);
        self.phase = UnsubscribePhase::Asking;
        self.archive = true;
        self.take_focus = true;
        cx.notify();
    }

    pub fn question(&self) -> Option<&UnsubscribeQuestion> {
        self.question.as_ref()
    }

    pub fn phase(&self) -> UnsubscribePhase {
        self.phase
    }

    pub fn set_phase(&mut self, phase: UnsubscribePhase, cx: &mut Context<Self>) {
        self.phase = phase;
        cx.notify();
    }

    /// The conversations that the user wants to archive.
    pub fn issues_to_archive(&self) -> Vec<String> {
        let question = self.question.as_ref().filter(|_| self.archive);
        question.map_or_else(Vec::new, |question| question.issues.clone())
    }

    /// The main button with its label, or none while the request is out.
    fn main_action(&self) -> Option<(StringKey, UnsubscribeEvent)> {
        let question = self.question.as_ref()?;
        match self.phase {
            UnsubscribePhase::Working => None,
            UnsubscribePhase::Failed => question
                .page
                .is_some()
                .then_some((StringKey::UnsubOpenPage, UnsubscribeEvent::OpenPage)),
            UnsubscribePhase::Asking => {
                let label = match question.route {
                    UnsubscribeRoute::Page(_) => StringKey::UnsubOpenPage,
                    _ => StringKey::MailUnsubscribe,
                };
                Some((label, UnsubscribeEvent::Confirm))
            }
        }
    }

    fn key_down(&mut self, event: &KeyDownEvent, cx: &mut Context<Self>) {
        // Enter that is still held from the palette is no answer.
        if event.keystroke.key == "enter"
            && !event.is_held
            && !event.keystroke.modifiers.modified()
            && let Some((_, action)) = self.main_action()
        {
            cx.stop_propagation();
            cx.emit(action);
        }
    }

    /// What happens on a click, with everyone who hears of it.
    fn explanation(&self, question: &UnsubscribeQuestion) -> String {
        let addr = question.account_addr.as_str();
        match &question.route {
            UnsubscribeRoute::OneClick(url) => {
                let host = host_of(url);
                let key = match self.phase {
                    UnsubscribePhase::Failed => StringKey::UnsubFailed,
                    _ => StringKey::UnsubByRequest,
                };
                fmt(self.lang, key, &[("host", host), ("addr", addr)])
            }
            UnsubscribeRoute::Mail(mail) => fmt(
                self.lang,
                StringKey::UnsubByMail,
                &[("addr", addr), ("to", &mail.to)],
            ),
            UnsubscribeRoute::Page(url) => {
                fmt(self.lang, StringKey::UnsubByPage, &[("host", host_of(url))])
            }
        }
    }

    fn archive_row(
        &self,
        count: usize,
        look: Look,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let label = match count {
            1 => t(self.lang, StringKey::UnsubArchiveOne).to_owned(),
            _ => fmt(
                self.lang,
                StringKey::UnsubArchive,
                &[("n", &count.to_string())],
            ),
        };
        div()
            .id("unsubscribe-archive")
            .debug_selector(|| "unsubscribe-archive".into())
            .flex()
            .items_start()
            .gap(px(8.))
            .fs_sm()
            .line_height(gpui::relative(1.45))
            .when(self.phase != UnsubscribePhase::Working, |row| {
                row.cursor_pointer().on_click(cx.listener(|this, _, _, cx| {
                    this.archive = !this.archive;
                    cx.notify();
                }))
            })
            .child(div().mt(px(3.)).child(look.check_box(self.archive)))
            .child(div().flex_1().min_w_0().child(label))
    }

    fn render_card(
        &self,
        question: &UnsubscribeQuestion,
        p: &'static Palette,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let look = Look::new(self.theme, p);
        let note = |id: &'static str, text: SharedString| {
            div()
                .debug_selector(move || id.into())
                .fs_sm()
                .line_height(gpui::relative(1.5))
                .text_color(rgb(p.text2))
                .child(text)
        };
        let again = question.unsubscribed_at.map(|at| {
            fmt(
                self.lang,
                StringKey::UnsubAgain,
                &[("date", &day_of(self.lang, at))],
            )
        });
        let working = self.phase == UnsubscribePhase::Working;
        let weak = cx.weak_entity();
        let main = self.main_action().map(|(label, action)| {
            Button::new(
                look,
                ButtonKind::Primary,
                "unsubscribe-confirm",
                t(self.lang, label),
            )
            .dialog()
            .on_click(move |_, cx| {
                let _ = weak.update(cx, |_, cx| cx.emit(action));
            })
        });
        let close = Button::new(
            look,
            ButtonKind::Quiet,
            "unsubscribe-cancel",
            t(
                self.lang,
                match self.phase {
                    UnsubscribePhase::Failed => StringKey::ToastDismiss,
                    _ => StringKey::Cancel,
                },
            ),
        )
        .dialog()
        .on_click(|window, cx| window.dispatch_action(Box::new(EscapeCascade), cx));
        let has_sender = question.sender_name != question.sender_addr;
        card("unsubscribe-dialog", 420., look)
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|this, event, _, cx| this.key_down(event, cx)))
            .gap(px(12.))
            .px(px(20.))
            .py(px(18.))
            .text_color(rgb(p.text))
            .child(
                div()
                    .fs_sm()
                    .line_tight()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(p.text2))
                    .child(t(self.lang, StringKey::UnsubTitle)),
            )
            .child(
                div()
                    .child(
                        div()
                            .fs_lg()
                            .line_tight()
                            .font_weight(FontWeight::MEDIUM)
                            .child(question.sender_name.clone()),
                    )
                    .when(has_sender, |el| {
                        el.child(
                            div()
                                .mt(px(3.))
                                .fs_sm()
                                .text_color(rgb(p.text2))
                                .child(question.sender_addr.clone()),
                        )
                    }),
            )
            .child(
                note("unsubscribe-how", self.explanation(question).into()).text_color(rgb(p.text)),
            )
            .children(again.map(|text| note("unsubscribe-again", text.into())))
            .when(question.suspicious, |el| {
                el.child(
                    div()
                        .debug_selector(|| "unsubscribe-suspicious".into())
                        .pl(px(10.))
                        .border_l_2()
                        .border_color(rgb(p.accent))
                        .fs_sm()
                        .line_height(gpui::relative(1.5))
                        .child(t(self.lang, StringKey::UnsubSuspicious)),
                )
            })
            .when(!question.issues.is_empty(), |el| {
                el.child(self.archive_row(question.issues.len(), look, cx))
            })
            .child(
                div()
                    .mt(px(4.))
                    .min_h(px(32.))
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .children(main)
                    .when(working, |el| {
                        el.child(note(
                            "unsubscribe-working",
                            t(self.lang, StringKey::UnsubWorking).into(),
                        ))
                    })
                    .when(!working, |el| el.child(close)),
            )
    }
}

impl Render for UnsubscribeDialog {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if std::mem::take(&mut self.take_focus) {
            window.focus(&self.focus, cx);
        }
        let p = self.theme.palette(self.mode);
        let question = self.question.clone();
        scrim("unsubscribe-scrim", 110.)
            .children(question.map(|question| self.render_card(&question, p, cx)))
    }
}
