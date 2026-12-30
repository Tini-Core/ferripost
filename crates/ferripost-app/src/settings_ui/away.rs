//! Settings › Accounts: the out-of-office reply that the mail server sends.

use chrono::{Days, NaiveDate};
use ferripost_core::Language;
use ferripost_core::i18n::{StringKey, fmt, t};
use ferripost_mail::away::{AwayReply, AwayState, Clash};
use gpui::{Context, Div, div, prelude::*, px};

use super::events::{AccountAction, AwayRequest, SettingsAction};
use super::page::{SettingRow, setting};
use super::rows::{
    NoteTone, StatusTone, help, link_button, note_line, plain_button, stack, status_line,
    strong_button,
};
use super::{AccountEntry, AwayOffer, SettingsView};
use crate::calendar_ui::{day_input, letter_date, parse_day_input};
use crate::text_edit::TextField;
use crate::theme::Palette;
use crate::type_scale::TypeScale as _;
use crate::ui_kit::Look;

const MAX_SUBJECT_CHARS: usize = 200;
const MAX_TEXT_CHARS: usize = 5_000;
/// How many days after today a new reply ends, until the user says otherwise.
const SUGGESTED_DAYS: u64 = 7;

/// What the user types.
struct Form {
    first: String,
    last: String,
    subject: String,
    text: String,
    /// The last day as it stands in the text. A new one takes its place there.
    named: NaiveDate,
}

/// The open panel of one account.
pub(super) struct AwayPanel {
    account: u64,
    /// The server is being asked.
    busy: bool,
    /// What the server said, and the form that goes with it.
    known: Option<(AwayState, Form)>,
    error: Option<String>,
}

fn today() -> NaiveDate {
    chrono::Local::now().date_naive()
}

impl Form {
    fn new(state: &AwayState, account: &AccountEntry, lang: Language, today: NaiveDate) -> Self {
        let suggested = today + Days::new(SUGGESTED_DAYS);
        let Some(reply) = &state.reply else {
            let last = letter_date(lang, suggested);
            let words = [
                ("last", last.as_str()),
                ("name", account.sender_name.trim()),
            ];
            let text = fmt(lang, StringKey::SetAwayTextDefault, &words);
            return Self {
                first: day_input(lang, today),
                last: day_input(lang, suggested),
                subject: t(lang, StringKey::SetAwaySubjectDefault).to_owned(),
                text: text.trim_end().to_owned(),
                named: suggested,
            };
        };
        let mut form = Self {
            first: day_input(lang, reply.first_day),
            last: String::new(),
            subject: reply.subject.clone(),
            text: reply.text.clone(),
            named: reply.last_day,
        };
        if state.on && reply.last_day >= today {
            form.last = day_input(lang, reply.last_day);
        } else {
            // The words of the last time, with new days.
            form.first = day_input(lang, today);
            form.type_last(&day_input(lang, suggested));
        }
        form
    }

    /// Also changes the day in the text, so it never names an old one.
    fn type_last(&mut self, typed: &str) {
        typed.clone_into(&mut self.last);
        let Some(day) = parse_day_input(typed).filter(|day| *day != self.named) else {
            return;
        };
        for lang in [Language::De, Language::En] {
            let old = letter_date(lang, self.named);
            self.text = replace_date(&self.text, &old, &letter_date(lang, day));
        }
        self.named = day;
    }

    fn reply(&self, today: NaiveDate) -> Result<AwayReply, StringKey> {
        let days = parse_day_input(&self.first).zip(parse_day_input(&self.last));
        let days = days.filter(|(first, last)| first <= last && today <= *last);
        let (first_day, last_day) = days.ok_or(StringKey::SetAwayDaysWrong)?;
        let (subject, text) = (self.subject.trim(), self.text.trim());
        if subject.is_empty() || text.is_empty() {
            return Err(StringKey::SetAwayEmpty);
        }
        Ok(AwayReply {
            first_day,
            last_day,
            subject: subject.to_owned(),
            text: text.to_owned(),
        })
    }
}

/// Replaces a date, but not the end of another one: "5 May" is part of
/// "15 May".
fn replace_date(text: &str, old: &str, new: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find(old) {
        let (before, found) = rest.split_at(at);
        out.push_str(before);
        let part = out.ends_with(|c: char| c.is_ascii_digit());
        out.push_str(if part { old } else { new });
        rest = &found[old.len()..];
    }
    out + rest
}

/// What the server does today, in one line.
fn status(days: Option<(NaiveDate, NaiveDate)>, lang: Language) -> (StatusTone, String) {
    let Some((first, last)) = days else {
        return (StatusTone::Off, t(lang, StringKey::SetAwayOff).to_owned());
    };
    let today = today();
    let (tone, key) = if today > last {
        (StatusTone::Off, StringKey::SetAwayOver)
    } else if today < first {
        (StatusTone::Ok, StringKey::SetAwayPlanned)
    } else {
        (StatusTone::Ok, StringKey::SetAwayRunning)
    };
    let (first, last) = (letter_date(lang, first), letter_date(lang, last));
    (tone, fmt(lang, key, &[("first", &first), ("last", &last)]))
}

impl SettingsView {
    pub(crate) fn show_away(&mut self, account: u64) {
        self.away = Some(AwayPanel {
            account,
            busy: true,
            known: None,
            error: None,
        });
    }

    /// The reply as it stands in the form.
    #[cfg(test)]
    pub(crate) fn typed_away(&self) -> Option<AwayReply> {
        let (_, form) = self.away.as_ref()?.known.as_ref()?;
        form.reply(today()).ok()
    }

    fn open_away(&mut self, account: u64, cx: &mut Context<Self>) {
        self.show_away(account);
        self.ask_for_away(account, AwayRequest::Read, cx);
    }

    fn ask_for_away(&mut self, account: u64, request: AwayRequest, cx: &mut Context<Self>) {
        if let Some(panel) = &mut self.away {
            panel.busy = true;
            panel.error = None;
        }
        cx.emit(SettingsAction::Account(AccountAction::Away {
            account_id: account as i64,
            request,
        }));
        cx.notify();
    }

    /// The server did what it was asked for, or `answer` says why not.
    pub(crate) fn away_answered(
        &mut self,
        account: u64,
        answer: Result<AwayState, String>,
        cx: &mut Context<Self>,
    ) {
        let lang = self.state.language;
        let entry = self.state.accounts.iter().find(|a| a.id == account);
        let panel = self.away.as_mut().filter(|panel| panel.account == account);
        let Some((panel, entry)) = panel.zip(entry) else {
            return;
        };
        panel.busy = false;
        match answer {
            Ok(state) => {
                panel.error = None;
                // What was typed in the meantime stays.
                let form = panel.known.take().map(|(_, form)| form);
                let form = form.unwrap_or_else(|| Form::new(&state, entry, lang, today()));
                panel.known = Some((state, form));
            }
            Err(error) => panel.error = Some(error),
        }
        cx.notify();
    }

    fn turn_away_on(&mut self, cx: &mut Context<Self>) {
        let lang = self.state.language;
        let Some(panel) = self.away.as_mut().filter(|panel| !panel.busy) else {
            return;
        };
        let Some((state, form)) = &panel.known else {
            return;
        };
        if state.clash.is_some() {
            return;
        }
        match form.reply(today()) {
            Ok(reply) => {
                let account = panel.account;
                self.ask_for_away(account, AwayRequest::TurnOn(reply), cx);
            }
            Err(key) => {
                panel.error = Some(t(lang, key).to_owned());
                cx.notify();
            }
        }
    }

    fn edit_away(&mut self, edit: impl FnOnce(&mut Form)) {
        if let Some(panel) = &mut self.away
            && let Some((_, form)) = &mut panel.known
        {
            edit(form);
            panel.error = None;
        }
    }
}

/// The out-of-office reply of an account.
pub(super) fn away_row(
    view: &SettingsView,
    account: &AccountEntry,
    p: &'static Palette,
    cx: &mut Context<SettingsView>,
) -> Option<SettingRow> {
    let lang = view.state.language;
    let id = account.id;
    let row = setting(&view.state, "away", t(lang, StringKey::SetAway));
    match account.away {
        AwayOffer::None => return None,
        AwayOffer::Website(url) => {
            let link = link_button(p, ("away-web", id), t(lang, StringKey::SetAwayWebsite))
                .on_click(move |_, _, cx| cx.open_url(url));
            let desc = t(lang, StringKey::SetAwayWebsiteDesc);
            return Some(row.desc(desc).control(link));
        }
        AwayOffer::Server => {}
    }
    let panel = view.away.as_ref().filter(|panel| panel.account == id);
    let desc = match account.away_days {
        Some(days) if panel.is_none() => status(Some(days), lang).1,
        _ => t(lang, StringKey::SetAwayDesc).to_owned(),
    };
    let open = panel.is_some();
    let label = match (open, account.away_days) {
        (true, _) => StringKey::SetAwayClose,
        (false, Some(_)) => StringKey::SetEdit,
        (false, None) => StringKey::SetAwaySetUp,
    };
    let button = link_button(p, ("away-open", id), t(lang, label))
        .debug_selector(move || format!("away-open-{id}"))
        .on_click(cx.listener(move |view, _, _, cx| {
            if open {
                view.away = None;
                cx.notify();
            } else {
                view.open_away(id, cx);
            }
        }));
    let row = row.desc(desc).control(button);
    Some(match panel {
        Some(panel) => row.below(away_panel(view, account, panel, p, cx)),
        None => row,
    })
}

fn away_panel(
    view: &SettingsView,
    account: &AccountEntry,
    panel: &AwayPanel,
    p: &'static Palette,
    cx: &mut Context<SettingsView>,
) -> Div {
    let lang = view.state.language;
    let error = panel.error.as_ref().map(|error| {
        note_line(p, error, NoteTone::Danger)
            .debug_selector(|| "away-error".into())
            .mt_0()
            .pt(px(0.))
    });
    let body = stack().debug_selector(|| "away-panel".into()).gap(px(10.));
    let Some((state, form)) = &panel.known else {
        let asking = help(p, t(lang, StringKey::SetAwayAsking));
        return body.when(panel.busy, |el| el.child(asking)).children(error);
    };
    let days = state.reply.as_ref().filter(|_| state.on);
    let (tone, title) = status(days.map(|reply| (reply.first_day, reply.last_day)), lang);
    let rules = state.rules.as_deref().unwrap_or_default();
    let clash = state.clash.map(|clash| {
        let key = match clash {
            Clash::Reply => StringKey::SetAwayClashReply,
            Clash::Reject => StringKey::SetAwayClashReject,
        };
        note_line(p, &fmt(lang, key, &[("name", rules)]), NoteTone::Danger)
            .debug_selector(|| "away-clash".into())
            .mt_0()
            .pt(px(0.))
    });
    if state.clash.is_some() && !state.on {
        // There is nothing to fill in until the other one is gone.
        let id = panel.account;
        let again = if panel.busy {
            StringKey::SetAwayAsking
        } else {
            StringKey::SetAwayAgain
        };
        let again = plain_button(p, "away-again", t(lang, again), !panel.busy).on_click(
            cx.listener(move |view, _, _, cx| {
                if view.away.as_ref().is_some_and(|panel| !panel.busy) {
                    view.ask_for_away(id, AwayRequest::Read, cx);
                }
            }),
        );
        return body
            .children(clash)
            .children(error)
            .child(div().flex().child(again));
    }
    let mut addresses = vec![account.email.as_str()];
    addresses.extend(account.senders.iter().map(|sender| sender.email.as_str()));
    let who = [("addresses", addresses.join(", "))];
    let who = fmt(
        lang,
        StringKey::SetAwayWho,
        &who.each_ref().map(|(k, v)| (*k, v.as_str())),
    );
    let keeps_rules = state.clash.is_none() && state.rules.is_some();
    let rules = keeps_rules.then(|| fmt(lang, StringKey::SetAwayRules, &[("name", rules)]));
    body.child(status_line(p, tone, &title, None, None).py(px(0.)))
        .children(clash)
        .child(fields(view, form, p, cx))
        .child(help(p, &who))
        .children(rules.map(|rules| help(p, &rules)))
        .children(error)
        .child(buttons(view, panel, state, p, cx))
}

fn fields(
    view: &SettingsView,
    form: &Form,
    p: &'static Palette,
    cx: &mut Context<SettingsView>,
) -> Div {
    let lang = view.state.language;
    let field = |key: &'static str, label, value: &str, edit: fn(&mut Form, &str)| {
        let focus = view.field(key.to_owned(), cx);
        let field = TextField::bound(&focus, value, p, cx, move |view, text, _| {
            view.edit_away(|form| edit(form, text));
        });
        (key, t(lang, label), field)
    };
    let labelled = |(key, label, field): (&'static str, &str, TextField)| {
        div()
            .debug_selector(move || key.to_owned())
            .flex()
            .flex_col()
            .gap(px(4.))
            .child(help(p, label).fs_sm())
            .child(field.boxed())
    };
    let (key, label, first) = field(
        "away-first",
        StringKey::SetAwayFirst,
        &form.first,
        |form, text| {
            text.clone_into(&mut form.first);
        },
    );
    let first = labelled((key, label, first.max_chars(10)));
    let (key, label, last) = field(
        "away-last",
        StringKey::SetAwayLast,
        &form.last,
        Form::type_last,
    );
    let last = labelled((key, label, last.max_chars(10)));
    let (key, label, subject) = field(
        "away-subject",
        StringKey::ComposeSubject,
        &form.subject,
        |form, text| {
            text.clone_into(&mut form.subject);
        },
    );
    let subject = labelled((key, label, subject.max_chars(MAX_SUBJECT_CHARS)));
    let (key, label, text) = field(
        "away-text",
        StringKey::SetAwayText,
        &form.text,
        |form, text| {
            text.clone_into(&mut form.text);
        },
    );
    let text = text.multiline().max_chars(MAX_TEXT_CHARS).min_height(130.);
    let text = labelled((key, label, text));
    stack()
        .gap(px(10.))
        .child(
            div()
                .flex()
                .gap(px(12.))
                .child(first.w(px(130.)))
                .child(last.w(px(130.)))
                .child(subject.flex_1().min_w_0()),
        )
        .child(text)
}

fn buttons(
    view: &SettingsView,
    panel: &AwayPanel,
    state: &AwayState,
    p: &'static Palette,
    cx: &mut Context<SettingsView>,
) -> Div {
    let lang = view.state.language;
    let account = panel.account;
    let ready = !panel.busy;
    let look = Look::new(view.state.theme, p);
    let label = if panel.busy {
        StringKey::SetAwayAsking
    } else if state.on {
        StringKey::SetAwayChange
    } else {
        StringKey::SetAwayTurnOn
    };
    let on = strong_button(
        look,
        "away-on",
        t(lang, label),
        ready && state.clash.is_none(),
    )
    .on_click(cx.listener(|view, _, _, cx| view.turn_away_on(cx)));
    let off = state.on.then(|| {
        plain_button(p, "away-off", t(lang, StringKey::SetAwayTurnOff), ready).on_click(
            cx.listener(move |view, _, _, cx| {
                if view.away.as_ref().is_some_and(|panel| !panel.busy) {
                    view.ask_for_away(account, AwayRequest::TurnOff, cx);
                }
            }),
        )
    });
    div()
        .flex()
        .items_center()
        .gap(px(12.))
        .child(on)
        .children(off)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn day(text: &str) -> NaiveDate {
        text.parse().expect("day")
    }

    fn form(text: &str) -> Form {
        Form {
            first: "30.12.2026".to_owned(),
            last: "05.01.2027".to_owned(),
            subject: "Weg".to_owned(),
            text: text.to_owned(),
            named: day("2027-01-05"),
        }
    }

    #[test]
    fn the_text_follows_the_last_day() {
        let mut form = form("Bis 5. Januar 2027. Neu ab 15. Januar 2027. Until 5 January 2027.");
        // The year passes through values that are no day yet.
        for typed in ["08.01.202", "08.01.2027"] {
            form.type_last(typed);
        }
        assert_eq!(
            form.text,
            "Bis 8. Januar 2027. Neu ab 15. Januar 2027. Until 8 January 2027."
        );
    }

    #[test]
    fn only_a_complete_reply_is_sent_to_the_server() {
        let now = day("2026-12-31");
        assert!(form("Weg").reply(now).is_ok(), "it may have begun already");
        assert_eq!(
            form("Weg").reply(day("2027-01-06")),
            Err(StringKey::SetAwayDaysWrong)
        );
        assert_eq!(form(" \n").reply(now), Err(StringKey::SetAwayEmpty));
        for (first, last) in [
            ("", "05.01.2027"),
            ("06.01.2027", "05.01.2027"),
            ("1.1.2027", "x"),
        ] {
            let mut form = form("Weg");
            (form.first, form.last) = (first.to_owned(), last.to_owned());
            assert_eq!(form.reply(now), Err(StringKey::SetAwayDaysWrong));
        }
    }
}
