//! Unified search, commands and Ask Ferris.
//!
//! One overlay for `/` and `⌘K`: mail hits from the local index, asking the
//! ferris, and the commands. A leading `>` forces command-only mode. The routing
//! and selection logic lives in [`super::palette_router`] (pure, unit-tested);
//! this module renders the sections with roving selection.

use chrono::{DateTime, Local};
use gpui::{
    AnyElement, Context, FocusHandle, IntoElement, Render, Window, div, prelude::*, px, rgb,
};

use ferripost_core::Language;
use ferripost_core::i18n::{StringKey, fmt, format_row_time, t};

use crate::chrome::top_bar::kbd_hint;
use crate::icons::{IconKind, icon};
use crate::keyboard::EscapeCascade;
use crate::overlays::palette_router::{
    MailboxKind, PaletteCommand, PaletteQueryRoute, PaletteSelection, reconcile_palette_selection,
    route_palette_query,
};
use crate::theme::{Mode, Palette, Theme};

/// One mail search hit (`SemanticSearchHit`, as far as the palette reads it).
#[derive(Clone, Debug, PartialEq)]
pub struct SearchHit {
    pub message_id: String,
    pub thread_key: String,
    pub subject: String,
    pub from_name: String,
    pub account_name: String,
    pub mailbox: MailboxKind,
    pub date_ms: Option<i64>,
}

/// One selectable row of the palette.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum PaletteEntry {
    Command(usize),
    Hit(usize),
    /// Ask Ferris with the current question.
    Ask,
}

impl PaletteEntry {
    pub fn id(&self, palette_view: &PaperPalette) -> String {
        match self {
            Self::Command(index) => format!("command:{}", palette_view.commands[*index].id),
            Self::Hit(index) => format!("hit:{}", palette_view.hits[*index].message_id),
            Self::Ask => "ask".to_owned(),
        }
    }
}

/// A results section with its label.
pub struct PaletteSection {
    pub label: StringKey,
    pub entries: Vec<PaletteEntry>,
}

pub(crate) enum PaletteAction {
    OpenThread(String),
    Ask(String),
    Command(String),
}

impl gpui::EventEmitter<PaletteAction> for PaperPalette {}

/// The palette view.
pub struct PaperPalette {
    pub theme: Theme,
    pub mode: Mode,
    pub lang: Language,
    pub query: String,
    pub commands: Vec<PaletteCommand>,
    pub hits: Vec<SearchHit>,
    pub selection: PaletteSelection,
    /// The clock for hit times.
    pub now: DateTime<Local>,
    /// The last entry run, for the owning shell and tests.
    pub last_run: Option<String>,
    /// Set when EscapeCascade reached the palette.
    pub closed: bool,
    /// A search is in flight for the current query (the host clears it when
    /// the hits arrive); shows "Searching…" in the empty mail section.
    pub search_pending: bool,
    /// Dictation is armed in the palette (⌘D); the host runs the engine.
    pub dictating: bool,
    focus: Option<FocusHandle>,
}

impl PaperPalette {
    pub fn new(theme: Theme, mode: Mode, lang: Language) -> Self {
        Self {
            theme,
            mode,
            lang,
            query: String::new(),
            commands: Vec::new(),
            hits: Vec::new(),
            selection: PaletteSelection {
                id: None,
                manual: false,
            },
            now: Local::now(),
            last_run: None,
            closed: false,
            search_pending: false,
            dictating: false,
            focus: None,
        }
    }

    /// Attach the view's focus handle so key actions reach its handlers.
    pub fn with_focus(mut self, cx: &mut Context<Self>) -> Self {
        self.focus = Some(cx.focus_handle());
        self
    }

    pub(crate) fn open(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // Every open starts fresh: no stale query, hits or selection.
        self.closed = false;
        self.query.clear();
        self.hits.clear();
        self.selection = PaletteSelection {
            id: None,
            manual: false,
        };
        self.search_pending = false;
        self.dictating = false;
        self.commands = [
            ("compose", StringKey::ComposeHead, None),
            ("inbox", StringKey::CmdGoInbox, Some("⌘1")),
            ("waiting", StringKey::CmdGoWaiting, Some("⌘2")),
            ("tasks", StringKey::CmdGoTasks, Some("⌘3")),
            ("go-calendar", StringKey::CmdGoCalendar, Some("⌘4")),
            ("dictate", StringKey::BarDictate, Some("⌘D")),
            ("schedule-meeting", StringKey::OtSchedule, None),
            ("summarize", StringKey::CmdSummarize, Some("⇧S")),
            ("task-accept", StringKey::CmdAcceptTask, Some("t")),
            ("style", StringKey::CmdYourStyle, None),
            ("signature", StringKey::CmdSig, None),
            ("refresh", StringKey::CmdRefresh, None),
            ("settings", StringKey::CmdOpenSettings, Some("⌘,")),
            ("add-account", StringKey::CmdAddAddress, None),
            ("shortcuts", StringKey::CmdShortcuts, Some("?")),
            ("language", StringKey::CmdLanguage, None),
        ]
        .into_iter()
        .map(|(id, label, key)| PaletteCommand {
            id: id.into(),
            label: t(self.lang, label).into(),
            note: String::new(),
            key: key.map(Into::into),
        })
        .collect();
        if let Some(focus) = &self.focus {
            window.focus(focus);
        }
        cx.notify();
    }

    fn activate(&mut self, entry: PaletteEntry, cx: &mut Context<Self>) {
        let action = match entry {
            PaletteEntry::Hit(i) => PaletteAction::OpenThread(self.hits[i].thread_key.clone()),
            PaletteEntry::Command(i) => PaletteAction::Command(self.commands[i].id.clone()),
            PaletteEntry::Ask => {
                let Some(question) = self.ask_ferris() else {
                    return;
                };
                PaletteAction::Ask(question)
            }
        };
        cx.emit(action);
    }

    fn palette(&self) -> &'static Palette {
        self.theme.palette(self.mode)
    }

    /// The route of the current query.
    pub fn route(&self) -> PaletteQueryRoute {
        route_palette_query(&self.query, &self.commands)
    }

    /// The question text (trimmed query).
    pub fn question(&self) -> &str {
        self.query.trim()
    }

    /// The sections in display order: commands
    /// first when the query names a command, otherwise mail first.
    pub fn sections(&self) -> Vec<PaletteSection> {
        let route = self.route();
        let question = self.question();
        let searching = !route.forced_commands && question.chars().count() >= 2;

        let command_entries: Vec<PaletteEntry> = route
            .command_ids
            .iter()
            .filter_map(|id| {
                self.commands
                    .iter()
                    .position(|command| &command.id == id)
                    .map(PaletteEntry::Command)
            })
            .take(if question.is_empty() { 10 } else { 6 })
            .collect();
        let hit_entries: Vec<PaletteEntry> = if searching {
            (0..self.hits.len().min(5)).map(PaletteEntry::Hit).collect()
        } else {
            Vec::new()
        };
        let ask_entries: Vec<PaletteEntry> = if !question.is_empty() && !route.forced_commands {
            vec![PaletteEntry::Ask]
        } else {
            Vec::new()
        };

        // A query that names a command runs it first; anything else looks for
        // mail first.
        let command_first = route.forced_commands
            || question.is_empty()
            || command_entries.first().is_some_and(|entry| match entry {
                PaletteEntry::Command(index) => self.commands[*index]
                    .label
                    .to_lowercase()
                    .starts_with(&question.to_lowercase()),
                _ => false,
            });

        let commands_section = PaletteSection {
            label: StringKey::PalCommandSection,
            entries: command_entries,
        };
        let mail_section = PaletteSection {
            label: StringKey::SearchMailSection,
            entries: hit_entries,
        };
        let ask_section = PaletteSection {
            label: StringKey::SearchAskSection,
            entries: ask_entries,
        };

        let mut sections = if command_first {
            vec![commands_section, mail_section, ask_section]
        } else {
            vec![mail_section, ask_section, commands_section]
        };
        sections.retain(|section| {
            !section.entries.is_empty()
                || (section.label == StringKey::SearchMailSection && searching)
        });
        sections
    }

    /// All entries across the sections, in display order.
    pub fn entries(&self) -> Vec<PaletteEntry> {
        self.sections()
            .into_iter()
            .flat_map(|section| section.entries)
            .collect()
    }

    /// The visible selection, reconciled against the current entries.
    pub fn visible_selection(&self) -> PaletteSelection {
        let ids: Vec<String> = self.entries().iter().map(|entry| entry.id(self)).collect();
        reconcile_palette_selection(&self.selection, &ids)
    }

    /// Roving selection: move by `delta` within the entries.
    pub fn move_selection(&mut self, delta: i64) {
        let entries = self.entries();
        if entries.is_empty() {
            return;
        }
        let current = self.visible_selection();
        let active = current
            .id
            .as_ref()
            .and_then(|id| entries.iter().position(|entry| entry.id(self) == *id))
            .unwrap_or(0) as i64;
        let next = (active + delta).clamp(0, entries.len() as i64 - 1) as usize;
        self.selection = PaletteSelection {
            id: Some(entries[next].id(self)),
            manual: true,
        };
    }

    /// Run the active entry; returns what happened for the owning shell.
    pub fn run_active(&mut self) -> Option<PaletteEntry> {
        let entries = self.entries();
        let selection = self.visible_selection();
        let active = selection
            .id
            .as_ref()
            .and_then(|id| entries.iter().position(|entry| entry.id(self) == *id))
            .or(entries.first().map(|_| 0))?;
        let entry = entries[active].clone();
        self.last_run = Some(entry.id(self));
        Some(entry)
    }

    /// Ask Ferris with the current question (⌘↵).
    pub fn ask_ferris(&mut self) -> Option<String> {
        let question = self.question().to_owned();
        if question.is_empty() {
            return None;
        }
        self.last_run = Some("ask".to_owned());
        Some(question)
    }

    fn render_entry(&self, entry: &PaletteEntry, active: bool, palette: &Palette) -> AnyElement {
        let radius = crate::chrome::control_radius(self.theme);
        let mut row = div()
            .flex()
            .items_center()
            .gap_2()
            .w_full()
            .px_3()
            .py_1()
            .rounded(px(radius.min(6.)))
            .cursor_pointer()
            .when(active, |el| el.bg(rgb(palette.selected)))
            .when(!active, |el| el.hover(|el| el.bg(rgb(palette.hover))));

        match entry {
            PaletteEntry::Command(index) => {
                let command = &self.commands[*index];
                row = row
                    .child(icon(IconKind::Command, 16., rgb(palette.text3)))
                    .child(
                        div()
                            .text_sm()
                            .text_color(rgb(palette.text))
                            .child(command.label.clone()),
                    )
                    .when(!command.note.is_empty(), |el| {
                        el.child(
                            div()
                                .flex_1()
                                .min_w(px(0.))
                                .overflow_hidden()
                                .text_ellipsis()
                                .whitespace_nowrap()
                                .text_xs()
                                .text_color(rgb(palette.text3))
                                .child(command.note.clone()),
                        )
                    })
                    .when_some(command.key.clone(), |el, key| {
                        el.child(kbd_hint(&key, palette, radius))
                    });
            }
            PaletteEntry::Hit(index) => {
                let hit = &self.hits[*index];
                let meta = [
                    hit.from_name.clone(),
                    hit.date_ms
                        .map(|ms| format_row_time(self.lang, Some(ms), self.now))
                        .unwrap_or_default(),
                    hit.account_name.clone(),
                ]
                .into_iter()
                .filter(|part| !part.is_empty())
                .collect::<Vec<_>>()
                .join(" · ");
                row = row
                    .child(icon(IconKind::Inbox, 16., rgb(palette.text3)))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_w(px(0.))
                            .child(
                                div()
                                    .text_sm()
                                    .text_color(rgb(palette.text))
                                    .overflow_hidden()
                                    .text_ellipsis()
                                    .whitespace_nowrap()
                                    .child(if hit.subject.is_empty() {
                                        "—".to_owned()
                                    } else {
                                        hit.subject.clone()
                                    }),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(rgb(palette.text3))
                                    .overflow_hidden()
                                    .text_ellipsis()
                                    .whitespace_nowrap()
                                    .child(meta),
                            ),
                    );
            }
            PaletteEntry::Ask => {
                row = row
                    .child(icon(IconKind::Ferris, 16., rgb(palette.ferris)))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .text_sm()
                            .text_color(rgb(palette.text))
                            .overflow_hidden()
                            .text_ellipsis()
                            .whitespace_nowrap()
                            .child(fmt(
                                self.lang,
                                StringKey::SearchAskRow,
                                &[("q", self.question())],
                            )),
                    )
                    .child(kbd_hint("⌘↵", palette, radius));
            }
        }
        row.into_any_element()
    }
}

impl Render for PaperPalette {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = self.palette();
        let radius = crate::chrome::card_radius(self.theme);
        let control = crate::chrome::control_radius(self.theme);
        let route = self.route();
        let selection = self.visible_selection();
        let sections = self.sections();
        let entries = self.entries();
        let active_id = selection.id.clone();

        let mut card = div()
            .id("palette-card")
            .flex()
            .flex_col()
            .w(px(640.))
            .max_w(px(640.))
            .rounded(px(radius))
            .border_1()
            .border_color(rgb(palette.border_strong))
            .bg(rgb(palette.raised))
            .shadow_lg()
            .overflow_hidden()
            // Clicks inside the card never reach the scrim's close.
            .on_click(|_, _, cx: &mut gpui::App| cx.stop_propagation());

        // Input row: prompt icon, the query, the command-mode badge, Esc.
        card = card.child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .w_full()
                .px_3()
                .py_2()
                .border_b_1()
                .border_color(rgb(palette.border))
                .child(icon(IconKind::Search, 18., rgb(palette.text3)))
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.))
                        .text_sm()
                        .when(self.query.is_empty(), |el| {
                            el.text_color(rgb(palette.text3))
                        })
                        .when(!self.query.is_empty(), |el| {
                            el.text_color(rgb(palette.text))
                        })
                        .child(if self.query.is_empty() {
                            t(self.lang, StringKey::FrameSearch).to_owned()
                        } else {
                            self.query.clone()
                        }),
                )
                .when(route.forced_commands, |el| {
                    el.child(
                        div()
                            .text_xs()
                            .text_color(rgb(palette.accent))
                            .child(t(self.lang, StringKey::PalCommandMode)),
                    )
                })
                // The dictation trigger (⌘D), accent while listening.
                .child(
                    div()
                        .id("palette-dictate")
                        .debug_selector(|| "palette-dictate".into())
                        .p_1()
                        .rounded(px(control))
                        .cursor_pointer()
                        .hover(|el| el.bg(rgb(palette.hover)))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.dictating = !this.dictating;
                            cx.notify();
                        }))
                        .child(icon(
                            IconKind::Mic,
                            18.,
                            rgb(if self.dictating {
                                palette.accent
                            } else {
                                palette.text3
                            }),
                        )),
                )
                .child(kbd_hint("Esc", palette, control)),
        );

        // The dictation strip under the input row (`DictationStrip`).
        if self.dictating {
            card = card.child(
                div()
                    .debug_selector(|| "palette-dictation-strip".into())
                    .flex()
                    .items_center()
                    .gap_2()
                    .w_full()
                    .px_3()
                    .py_2()
                    .border_b_1()
                    .border_color(rgb(palette.border))
                    .child(
                        div()
                            .w(px(8.))
                            .h(px(8.))
                            .rounded_full()
                            .bg(rgb(palette.accent)),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(rgb(palette.accent))
                            .child(t(self.lang, StringKey::VoiceQueryStart)),
                    )
                    .child(div().flex_1())
                    .child(kbd_hint("⌘D", palette, control)),
            );
        }

        // Results.
        let searching = !route.forced_commands && self.question().chars().count() >= 2;
        let show_searching = searching && self.search_pending && self.hits.is_empty();
        let mut results = div()
            .id("palette-results")
            .flex()
            .flex_col()
            .w_full()
            .p_2()
            .gap_1()
            .max_h(px(420.))
            .overflow_y_scroll();
        for section in &sections {
            results = results.child(
                div()
                    .px_2()
                    .pt_1()
                    .text_xs()
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .text_color(rgb(palette.text3))
                    .child(t(self.lang, section.label)),
            );
            if section.entries.is_empty() {
                results = results.child(
                    div()
                        .px_2()
                        .py_1()
                        .text_xs()
                        .text_color(rgb(palette.text3))
                        .child(t(
                            self.lang,
                            if show_searching && section.label == StringKey::SearchMailSection {
                                StringKey::SearchSearching
                            } else {
                                StringKey::SearchNoMail
                            },
                        )),
                );
            }
            for entry in &section.entries {
                let entry_id = entry.id(self);
                let active = active_id.as_deref() == Some(entry_id.as_str());
                let entry = entry.clone();
                let row = self.render_entry(&entry, active, palette);
                results = results.child(
                    div()
                        .id(gpui::SharedString::from(entry_id))
                        .child(row)
                        .on_click(
                            cx.listener(move |view, _, _, cx| view.activate(entry.clone(), cx)),
                        ),
                );
            }
        }
        if entries.is_empty() && self.question().is_empty() {
            results = results.child(
                div()
                    .px_2()
                    .py_1()
                    .text_xs()
                    .text_color(rgb(palette.text3))
                    .child(t(self.lang, StringKey::PalNoCommands)),
            );
        }
        card = card.child(results);

        // Footer hints.
        card = card.child(
            div()
                .flex()
                .items_center()
                .gap_3()
                .w_full()
                .px_3()
                .py_2()
                .border_t_1()
                .border_color(rgb(palette.border))
                .text_xs()
                .text_color(rgb(palette.text3))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_1()
                        .child(kbd_hint("↑↓", palette, control))
                        .child(t(self.lang, StringKey::SearchFooterMove)),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_1()
                        .child(kbd_hint("↵", palette, control))
                        .child(t(self.lang, StringKey::SearchFooterOpen)),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_1()
                        .child(kbd_hint("⌘↵", palette, control))
                        .child(t(self.lang, StringKey::SearchFooterAsk)),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_1()
                        .child(kbd_hint("⌘D", palette, control))
                        .child(t(self.lang, StringKey::SearchFooterDictate)),
                ),
        );

        // The scrim behind the card.
        div()
            .debug_selector(|| "palette".into())
            .id("palette-scrim")
            .when_some(self.focus.clone(), |el, focus| el.track_focus(&focus))
            .on_action(cx.listener(|this, _: &EscapeCascade, _, cx| {
                this.closed = true;
                cx.notify();
                cx.propagate();
            }))
            .on_click(cx.listener(|_, _, window, cx| {
                // The shell owns the overlay state; route the scrim close
                // through its escape cascade.
                window.dispatch_action(Box::new(EscapeCascade), cx);
            }))
            .on_key_down(cx.listener(|view, event: &gpui::KeyDownEvent, _, cx| {
                let stroke = &event.keystroke;
                match stroke.key.as_str() {
                    "down" => view.move_selection(1),
                    "up" => view.move_selection(-1),
                    // ⌘D arms dictation in the palette.
                    "d" if stroke.modifiers.platform => {
                        view.dictating = !view.dictating;
                    }
                    "enter" if stroke.modifiers.platform => view.activate(PaletteEntry::Ask, cx),
                    "enter" => {
                        // Enter runs whatever is active — including the Ask
                        // row when it is the automatic first entry.
                        if let Some(entry) = view.run_active() {
                            view.activate(entry, cx);
                        }
                    }
                    _ if crate::keyboard::edit_line(&mut view.query, event) => {
                        view.hits.clear();
                        view.selection = PaletteSelection {
                            id: None,
                            manual: false,
                        };
                        view.search_pending = !view.query.trim().is_empty();
                    }
                    _ => return,
                }
                cx.stop_propagation();
                cx.notify();
            }))
            .absolute()
            .top(px(0.))
            .left(px(0.))
            .right(px(0.))
            .bottom(px(0.))
            .flex()
            .justify_center()
            .items_start()
            .pt(px(120.))
            .bg(gpui::black().opacity(0.32))
            .child(card)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::rc::Rc;

    fn command(id: &str, label: &str, note: &str) -> PaletteCommand {
        PaletteCommand {
            id: id.to_owned(),
            label: label.to_owned(),
            note: note.to_owned(),
            key: None,
        }
    }

    fn commands() -> Vec<PaletteCommand> {
        vec![
            command("compose", "New email", ""),
            command("go-inbox", "Go to inbox", ""),
            command("settings", "Open settings", "Accounts, ferris, help"),
            command("shortcuts", "Keyboard shortcuts", ""),
        ]
    }

    #[test]
    fn ask_entry_appears_for_questions_unless_forced() {
        let mut palette = PaperPalette::new(Theme::Ferripost, Mode::Light, Language::En);
        palette.commands = commands();
        palette.query = "hello".to_owned();
        let entries = palette.entries();
        assert!(entries.contains(&PaletteEntry::Ask));
        palette.query = ">hello".to_owned();
        let entries = palette.entries();
        assert!(!entries.contains(&PaletteEntry::Ask));
    }

    #[test]
    fn command_named_query_puts_commands_first() {
        let mut palette = PaperPalette::new(Theme::Ferripost, Mode::Light, Language::En);
        palette.commands = commands();
        palette.hits = vec![SearchHit {
            message_id: "m1".to_owned(),
            thread_key: "t1".to_owned(),
            subject: "Hello".to_owned(),
            from_name: "Ada".to_owned(),
            account_name: "Private".to_owned(),
            mailbox: MailboxKind::Inbox,
            date_ms: None,
        }];
        // A query that prefixes a command label runs commands first.
        palette.query = "new".to_owned();
        let sections = palette.sections();
        assert_eq!(sections[0].label, StringKey::PalCommandSection);
        // A query that names no command looks for mail first.
        palette.query = "hello".to_owned();
        let sections = palette.sections();
        assert_eq!(sections[0].label, StringKey::SearchMailSection);
    }

    #[gpui::test]
    fn open_resets_query_hits_and_selection(cx: &mut gpui::TestAppContext) {
        let (view, cx) = cx.add_window_view(|window, cx| {
            let mut palette =
                PaperPalette::new(Theme::Ferripost, Mode::Light, Language::En).with_focus(cx);
            palette.query = "stale query".to_owned();
            palette.hits = vec![SearchHit {
                message_id: "m1".to_owned(),
                thread_key: "t1".to_owned(),
                subject: "Old".to_owned(),
                from_name: "Ada".to_owned(),
                account_name: "Private".to_owned(),
                mailbox: MailboxKind::Inbox,
                date_ms: None,
            }];
            palette.selection = PaletteSelection {
                id: Some("hit:m1".to_owned()),
                manual: true,
            };
            palette.search_pending = true;
            palette.dictating = true;
            window.focus(palette.focus.as_ref().expect("focus handle"));
            palette
        });
        cx.simulate_resize(gpui::size(px(1440.), px(900.)));
        cx.run_until_parked();
        cx.update(|window, cx| {
            view.update(cx, |palette, view_cx| palette.open(window, view_cx));
        });
        cx.run_until_parked();
        view.read_with(cx, |palette, _| {
            assert!(palette.query.is_empty());
            assert!(palette.hits.is_empty());
            assert_eq!(palette.selection.id, None);
            assert!(!palette.selection.manual);
            assert!(!palette.search_pending);
            assert!(!palette.dictating);
            assert!(!palette.closed);
            // The expanded command list is present.
            let ids: Vec<&str> = palette.commands.iter().map(|c| c.id.as_str()).collect();
            for id in [
                "compose",
                "go-calendar",
                "dictate",
                "schedule-meeting",
                "summarize",
                "task-accept",
                "style",
                "signature",
                "refresh",
                "add-account",
                "shortcuts",
                "language",
            ] {
                assert!(ids.contains(&id), "missing command {id}");
            }
        });
    }

    #[gpui::test]
    fn enter_runs_the_ask_row_without_arrowing_to_it(cx: &mut gpui::TestAppContext) {
        let (view, cx) = cx.add_window_view(|window, cx| {
            let mut palette =
                PaperPalette::new(Theme::Ferripost, Mode::Light, Language::En).with_focus(cx);
            palette.commands = commands();
            palette.query = "hello".to_owned();
            window.focus(palette.focus.as_ref().expect("focus handle"));
            palette
        });
        let events = Rc::new(RefCell::new(Vec::new()));
        let captured = events.clone();
        let _subscription = view.update(cx, |_, cx| {
            cx.subscribe_self(move |_, event: &PaletteAction, _| {
                captured.borrow_mut().push(match event {
                    PaletteAction::OpenThread(key) => format!("thread:{key}"),
                    PaletteAction::Ask(q) => format!("ask:{q}"),
                    PaletteAction::Command(id) => format!("cmd:{id}"),
                });
            })
        });
        cx.simulate_resize(gpui::size(px(1440.), px(900.)));
        cx.run_until_parked();
        // The Ask row is the automatic first entry (no hits, no command
        // match); Enter must run it without pressing ↓ first.
        view.read_with(cx, |palette, _| {
            assert_eq!(palette.entries(), vec![PaletteEntry::Ask]);
            assert!(!palette.selection.manual);
        });
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert_eq!(events.borrow().as_slice(), ["ask:hello".to_owned()]);
    }

    #[gpui::test]
    fn scrim_click_and_dictate_button_work(cx: &mut gpui::TestAppContext) {
        let (view, cx) = cx.add_window_view(|window, cx| {
            let mut palette =
                PaperPalette::new(Theme::Ferripost, Mode::Light, Language::En).with_focus(cx);
            palette.commands = commands();
            window.focus(palette.focus.as_ref().expect("focus handle"));
            palette
        });
        cx.simulate_resize(gpui::size(px(1440.), px(900.)));
        cx.run_until_parked();

        // The dictate button arms the strip.
        let mic = cx.debug_bounds("palette-dictate").expect("dictate button");
        cx.simulate_click(mic.center(), gpui::Modifiers::default());
        cx.run_until_parked();
        assert!(view.read_with(cx, |palette, _| palette.dictating));
        assert!(cx.debug_bounds("palette-dictation-strip").is_some());

        // A click on the scrim (away from the card) closes the palette.
        let scrim = cx.debug_bounds("palette").expect("scrim");
        let corner = scrim.origin + gpui::point(px(8.), px(8.));
        cx.simulate_click(corner, gpui::Modifiers::default());
        cx.run_until_parked();
        assert!(view.read_with(cx, |palette, _| palette.closed));
    }

    #[gpui::test]
    fn palette_renders_in_both_themes(cx: &mut gpui::TestAppContext) {
        for theme in [Theme::Ferripost, Theme::Paper] {
            let (view, cx) = cx.add_window_view(|window, cx| {
                let mut palette =
                    PaperPalette::new(theme, Mode::Light, Language::En).with_focus(cx);
                palette.commands = commands();
                palette.query = ">".to_owned();
                window.focus(palette.focus.as_ref().expect("focus handle"));
                palette
            });
            cx.simulate_resize(gpui::size(px(1440.), px(900.)));
            cx.run_until_parked();
            assert!(
                cx.debug_bounds("palette").is_some(),
                "palette must render {theme:?}"
            );
            // Roving selection moves through the entries.
            view.update(cx, |palette, cx| {
                palette.query.clear();
                palette.move_selection(1);
                cx.notify();
            });
            cx.run_until_parked();
            view.read_with(cx, |palette, _| {
                assert!(palette.selection.manual);
                assert!(palette.selection.id.is_some());
            });
            // EscapeCascade closes the palette.
            cx.dispatch_action(EscapeCascade);
            view.read_with(cx, |palette, _| assert!(palette.closed));
        }
    }
}
