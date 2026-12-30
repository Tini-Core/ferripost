//! Unified search, commands and Ask Ferris.
//!
//! One overlay for `/` and `⌘K`: mail hits from the local index, asking the
//! ferris, and the commands. A leading `>` forces command-only mode. The routing
//! and selection logic lives in [`super::palette_router`] (pure, unit-tested);
//! this module renders the sections with roving selection.

use crate::one_line::one_line;
use crate::type_scale::TypeScale as _;
use chrono::{DateTime, Local};
use gpui::{
    Context, Div, Entity, FocusHandle, FontWeight, IntoElement, Render, SharedString, Stateful,
    Window, div, prelude::*, px, rgb,
};

use ferripost_core::Language;
use ferripost_core::i18n::{StringKey, fmt, format_row_time, t};

use crate::composer::{ComposerEnv, DictationState, DictationStrip};
use crate::icons::{IconKind, icon};
use crate::keyboard::EscapeCascade;
use crate::overlays::card::{card, footer, group_label, option_row, scrim};
use crate::overlays::palette_router::{
    MailboxKind, PaletteCommand, PaletteQueryRoute, PaletteSelection, reconcile_palette_selection,
    route_palette_query,
};
use crate::text_edit::TextField;
use crate::theme::{Mode, Palette, Theme};
use crate::ui_kit::Look;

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
    /// The attached file that the words stand in.
    pub file: Option<String>,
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
    /// Listen, or end what is running.
    Dictate,
    /// Stop listening and drop what was said.
    CancelDictation,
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
    /// A search is in flight for the current query (the host clears it when
    /// the hits arrive); shows "Searching…" in the empty mail section.
    pub search_pending: bool,
    dictation: Entity<DictationStrip>,
    focus: Option<FocusHandle>,
}

impl PaperPalette {
    pub fn new(theme: Theme, mode: Mode, lang: Language, cx: &mut Context<Self>) -> Self {
        let env = ComposerEnv::new(theme, mode, lang);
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
            search_pending: false,
            dictation: cx.new(|cx| DictationStrip::new(env, cx)),
            focus: None,
        }
    }

    /// Attach the view's focus handle so key actions reach its handlers.
    pub fn with_focus(mut self, cx: &mut Context<Self>) -> Self {
        self.focus = Some(cx.focus_handle());
        self
    }

    /// Every open starts fresh: no stale query, hits or selection.
    pub(crate) fn open(
        &mut self,
        commands: Vec<PaletteCommand>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.commands = commands;
        self.type_query("");
        if let Some(focus) = &self.focus {
            window.focus(focus, cx);
        }
        cx.notify();
    }

    pub(crate) fn dictation(&self) -> Entity<DictationStrip> {
        self.dictation.clone()
    }

    /// The spoken words become the query.
    pub(crate) fn insert_spoken(&mut self, text: &str, cx: &mut Context<Self>) {
        self.type_query(text);
        cx.notify();
    }

    /// Mail for the current query. With `more`, the search still goes on.
    pub(crate) fn show_hits(&mut self, hits: Vec<SearchHit>, more: bool, cx: &mut Context<Self>) {
        self.hits = hits;
        self.search_pending = more;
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

    /// A new query starts a new search.
    fn type_query(&mut self, text: &str) {
        self.query = text.to_owned();
        self.hits.clear();
        self.selection = PaletteSelection {
            id: None,
            manual: false,
        };
        self.search_pending = self.query.trim().chars().count() >= 2;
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

    fn look(&self) -> Look {
        Look::new(self.theme, self.palette())
    }

    fn render_entry(&self, entry: &PaletteEntry, active: bool) -> Div {
        let look = self.look();
        let p = look.palette;
        let row = option_row(active, look);
        let label = |text: String| div().min_w_0().child(one_line(text));
        let note = |text: String| div().fs_sm().text_color(rgb(p.text2)).child(one_line(text));
        match entry {
            PaletteEntry::Command(index) => {
                let command = &self.commands[*index];
                row.child(icon(IconKind::Command, 16., rgb(p.text2)))
                    .child(label(command.label.clone()))
                    .child(note(command.note.clone()).flex_1().min_w_0())
                    .children(command.key.clone().map(|key| look.kbd(key)))
            }
            PaletteEntry::Hit(index) => {
                let hit = &self.hits[*index];
                let when = hit
                    .date_ms
                    .map(|ms| format_row_time(self.lang, Some(ms), self.now));
                let meta = [
                    hit.from_name.clone(),
                    when.unwrap_or_default(),
                    hit.account_name.clone(),
                ]
                .into_iter()
                .filter(|part| !part.is_empty())
                .collect::<Vec<_>>()
                .join(" · ");
                let subject = if hit.subject.is_empty() {
                    "—".to_owned()
                } else {
                    hit.subject.clone()
                };
                // A hit in a file says so first, since the subject may not fit.
                let (kind, meta) = match &hit.file {
                    Some(file) => (IconKind::Clip, format!("{file} · {meta}")),
                    None => (IconKind::Inbox, meta),
                };
                row.child(icon(kind, 16., rgb(p.text2))).child(
                    div()
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_w_0()
                        .child(label(subject))
                        .child(note(meta).min_w_0()),
                )
            }
            PaletteEntry::Ask => {
                let text = fmt(
                    self.lang,
                    StringKey::SearchAskRow,
                    &[("q", self.question())],
                );
                row.child(icon(IconKind::Ferris, 16., rgb(p.ferris)))
                    .child(label(text).flex_1().text_color(rgb(p.ferris)))
                    .child(look.kbd("⌘↵"))
            }
        }
    }

    fn input_row(&self, cx: &mut Context<Self>) -> Div {
        let look = self.look();
        let p = look.palette;
        let listening = self.dictation.read(cx).state() == DictationState::Listening;
        div()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(12.))
            .min_h(px(54.))
            .pl(px(16.))
            .pr(px(12.))
            .border_b_1()
            .border_color(rgb(p.border))
            .child(icon(IconKind::Search, 18., rgb(p.text2)))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .fs_lg()
                    .children(self.focus.as_ref().map(|focus| {
                        TextField::bound(focus, &self.query, p, cx, |view, text, _| {
                            view.type_query(text);
                        })
                        .placeholder(t(self.lang, StringKey::FrameSearch))
                        .placeholder_color(p.text2)
                    })),
            )
            .when(self.route().forced_commands, |el| {
                el.child(
                    div()
                        .flex_none()
                        .px(px(7.))
                        .py(px(5.))
                        .border_1()
                        .border_color(rgb(p.accent))
                        .fs_xs()
                        .line_height(gpui::relative(1.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(rgb(p.accent))
                        .child(t(self.lang, StringKey::PalCommandMode)),
                )
            })
            .child(
                look.icon_button("palette-dictate", IconKind::Mic, 18., 32., listening)
                    .debug_selector(|| "palette-dictate".into())
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(PaletteAction::Dictate))),
            )
            .child(look.kbd("Esc"))
    }

    fn results(&self, cx: &mut Context<Self>) -> Stateful<Div> {
        let look = self.look();
        let p = look.palette;
        let sections = self.sections();
        let active = self.visible_selection().id;
        let empty = |key: StringKey| {
            div()
                .px(px(16.))
                .pt(px(6.))
                .pb(px(10.))
                .fs_sm()
                .line_tight()
                .text_color(rgb(p.text2))
                .child(t(self.lang, key))
        };
        let mut results = div()
            .id("palette-results")
            .flex()
            .flex_col()
            .min_h_0()
            .overflow_y_scroll();
        if sections.is_empty() {
            results = results.child(empty(StringKey::PalNoCommands));
        }
        for (index, section) in sections.into_iter().enumerate() {
            let rows: Vec<_> = section
                .entries
                .into_iter()
                .map(|entry| {
                    let id = entry.id(self);
                    let hovered = id.clone();
                    self.render_entry(&entry, active.as_ref() == Some(&id))
                        .id(SharedString::from(id))
                        .on_hover(cx.listener(move |view, inside: &bool, _, cx| {
                            if *inside {
                                view.selection = PaletteSelection {
                                    id: Some(hovered.clone()),
                                    manual: true,
                                };
                                cx.notify();
                            }
                        }))
                        .on_click(cx.listener(move |view, _, _, cx| {
                            view.activate(entry.clone(), cx);
                        }))
                })
                .collect();
            results = results.child(
                div()
                    .flex()
                    .flex_col()
                    .flex_none()
                    .when(index > 0, |el| el.border_t_1().border_color(rgb(p.border)))
                    .child(
                        group_label(t(self.lang, section.label), look)
                            .px(px(16.))
                            .pt(px(10.))
                            .pb(px(4.)),
                    )
                    .when(rows.is_empty(), |el| {
                        el.child(empty(if self.search_pending {
                            StringKey::SearchSearching
                        } else {
                            StringKey::SearchNoMail
                        }))
                    })
                    .children(rows),
            );
        }
        results
    }

    fn footer(&self) -> Div {
        let look = self.look();
        footer(look).children(
            [
                ("↑↓", StringKey::SearchFooterMove),
                ("↵", StringKey::SearchFooterOpen),
                ("⌘↵", StringKey::SearchFooterAsk),
                ("⌘D", StringKey::SearchFooterDictate),
            ]
            .map(|(key, label)| {
                div()
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    .child(look.kbd(key))
                    .child(t(self.lang, label))
            }),
        )
    }

    fn key_down(&mut self, event: &gpui::KeyDownEvent, cx: &mut Context<Self>) {
        let stroke = &event.keystroke;
        let command = stroke.modifiers.platform;
        let listening = self.dictation.read(cx).state() == DictationState::Listening;
        match stroke.key.as_str() {
            "d" if command => cx.emit(PaletteAction::Dictate),
            "enter" if listening => cx.emit(PaletteAction::Dictate),
            _ if listening => return,
            "down" => self.move_selection(1),
            "up" => self.move_selection(-1),
            "enter" if command => self.activate(PaletteEntry::Ask, cx),
            "enter" => {
                if let Some(entry) = self.run_active() {
                    self.activate(entry, cx);
                }
            }
            _ => return,
        }
        cx.stop_propagation();
        cx.notify();
    }
}

impl Render for PaperPalette {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let look = self.look();
        let env = ComposerEnv::new(self.theme, self.mode, self.lang);
        self.dictation.update(cx, |strip, _| strip.env = env);
        let window_height = window.viewport_size().height;
        scrim("palette", 64.)
            .on_action(cx.listener(|this, _: &EscapeCascade, _, cx| {
                // Esc first drops a running dictation, then closes.
                if this.dictation.read(cx).state() != DictationState::Idle {
                    cx.emit(PaletteAction::CancelDictation);
                    return;
                }
                cx.propagate();
            }))
            .on_key_down(cx.listener(|view, event, _, cx| view.key_down(event, cx)))
            .child(
                card("palette-card", 680., look)
                    .rounded(look.card())
                    .max_w(gpui::relative(0.96))
                    .max_h(window_height - px(110.))
                    .overflow_hidden()
                    .child(self.input_row(cx))
                    .child(self.dictation.clone())
                    .child(self.results(cx))
                    .child(self.footer()),
            )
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

    #[gpui::test]
    fn ask_entry_appears_for_questions_unless_forced(cx: &mut gpui::TestAppContext) {
        let palette =
            cx.new(|cx| PaperPalette::new(Theme::Ferripost, Mode::Light, Language::En, cx));
        palette.update(cx, |palette, _| {
            palette.commands = commands();
            palette.query = "hello".to_owned();
            let entries = palette.entries();
            assert!(entries.contains(&PaletteEntry::Ask));
            palette.query = ">hello".to_owned();
            let entries = palette.entries();
            assert!(!entries.contains(&PaletteEntry::Ask));
        });
    }

    #[gpui::test]
    fn command_named_query_puts_commands_first(cx: &mut gpui::TestAppContext) {
        let palette =
            cx.new(|cx| PaperPalette::new(Theme::Ferripost, Mode::Light, Language::En, cx));
        palette.update(cx, |palette, _| {
            palette.commands = commands();
            palette.hits = vec![SearchHit {
                message_id: "m1".to_owned(),
                thread_key: "t1".to_owned(),
                subject: "Hello".to_owned(),
                from_name: "Ada".to_owned(),
                account_name: "Private".to_owned(),
                mailbox: MailboxKind::Inbox,
                date_ms: None,
                file: None,
            }];
            // A query that prefixes a command label runs commands first.
            palette.query = "new".to_owned();
            let sections = palette.sections();
            assert_eq!(sections[0].label, StringKey::PalCommandSection);
            // A query that names no command looks for mail first.
            palette.query = "hello".to_owned();
            let sections = palette.sections();
            assert_eq!(sections[0].label, StringKey::SearchMailSection);
        });
    }

    #[gpui::test]
    fn open_resets_query_hits_and_selection(cx: &mut gpui::TestAppContext) {
        let (view, cx) = cx.add_window_view(|window, cx| {
            let mut palette =
                PaperPalette::new(Theme::Ferripost, Mode::Light, Language::En, cx).with_focus(cx);
            palette.query = "stale query".to_owned();
            palette.hits = vec![SearchHit {
                message_id: "m1".to_owned(),
                thread_key: "t1".to_owned(),
                subject: "Old".to_owned(),
                from_name: "Ada".to_owned(),
                account_name: "Private".to_owned(),
                mailbox: MailboxKind::Inbox,
                date_ms: None,
                file: None,
            }];
            palette.selection = PaletteSelection {
                id: Some("hit:m1".to_owned()),
                manual: true,
            };
            palette.search_pending = true;
            window.focus(palette.focus.as_ref().expect("focus handle"), cx);
            palette
        });
        cx.simulate_resize(gpui::size(px(1440.), px(900.)));
        cx.run_until_parked();
        cx.update(|window, cx| {
            view.update(cx, |palette, view_cx| {
                palette.open(commands(), window, view_cx)
            });
        });
        cx.run_until_parked();
        view.read_with(cx, |palette, _| {
            assert!(palette.query.is_empty());
            assert!(palette.hits.is_empty());
            assert_eq!(palette.selection.id, None);
            assert!(!palette.selection.manual);
            assert!(!palette.search_pending);
            assert_eq!(palette.commands, commands());
        });
    }

    #[gpui::test]
    fn enter_runs_the_ask_row_without_arrowing_to_it(cx: &mut gpui::TestAppContext) {
        let (view, cx) = cx.add_window_view(|window, cx| {
            let mut palette =
                PaperPalette::new(Theme::Ferripost, Mode::Light, Language::En, cx).with_focus(cx);
            palette.commands = commands();
            palette.query = "hello".to_owned();
            window.focus(palette.focus.as_ref().expect("focus handle"), cx);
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
                    PaletteAction::Dictate | PaletteAction::CancelDictation => return,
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
        let escapes = cx.update(super::super::card::count_escapes);
        let (view, cx) = cx.add_window_view(|window, cx| {
            let mut palette =
                PaperPalette::new(Theme::Ferripost, Mode::Light, Language::En, cx).with_focus(cx);
            palette.commands = commands();
            window.focus(palette.focus.as_ref().expect("focus handle"), cx);
            palette
        });
        let asked = Rc::new(std::cell::Cell::new(0));
        let count = asked.clone();
        let _subscription = view.update(cx, |_, cx| {
            cx.subscribe_self(move |_, event: &PaletteAction, _| {
                if matches!(event, PaletteAction::Dictate) {
                    count.set(count.get() + 1);
                }
            })
        });
        cx.simulate_resize(gpui::size(px(1440.), px(900.)));
        cx.run_until_parked();

        // The dictate button asks the shell to listen.
        let mic = cx.debug_bounds("palette-dictate").expect("dictate button");
        cx.simulate_click(mic.center(), gpui::Modifiers::default());
        cx.run_until_parked();
        assert_eq!(asked.get(), 1);

        // Esc drops the dictation and keeps the palette.
        view.update(cx, |palette, cx| {
            palette.dictation.update(cx, |strip, cx| {
                strip.set_state(DictationState::Listening, cx);
            });
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("dictation-recording").is_some());
        cx.dispatch_action(EscapeCascade);
        assert_eq!(escapes.get(), 0, "the dictation ends first");
        view.update(cx, |palette, cx| {
            palette.dictation.update(cx, |strip, cx| {
                strip.set_state(DictationState::Idle, cx);
            });
        });

        // A click on the scrim (away from the card) closes the palette.
        let scrim = cx.debug_bounds("palette").expect("scrim");
        let corner = scrim.origin + gpui::point(px(8.), px(8.));
        cx.simulate_click(corner, gpui::Modifiers::default());
        cx.run_until_parked();
        assert_eq!(escapes.get(), 1);
    }

    #[gpui::test]
    fn palette_renders_in_both_themes(cx: &mut gpui::TestAppContext) {
        for theme in [Theme::Ferripost, Theme::Paper] {
            let escapes = cx.update(super::super::card::count_escapes);
            let (view, cx) = cx.add_window_view(|window, cx| {
                let mut palette =
                    PaperPalette::new(theme, Mode::Light, Language::En, cx).with_focus(cx);
                palette.commands = commands();
                palette.query = ">".to_owned();
                window.focus(palette.focus.as_ref().expect("focus handle"), cx);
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
            assert_eq!(escapes.get(), 1);
        }
    }
}
