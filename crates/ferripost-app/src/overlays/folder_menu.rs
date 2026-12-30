//! Asks for a folder to move mail into: a search field over the folders of one
//! account, those that were used last on top.

use ferripost_core::Language;
use ferripost_core::i18n::{StringKey, fmt, t};
use ferripost_db::repos::FolderRecord;
use gpui::prelude::*;
use gpui::{Context, FocusHandle, FontWeight, ScrollHandle, SharedString, Window, div, px, rgb};

use crate::icons::{IconKind, icon};
use crate::keyboard::EscapeCascade;
use crate::one_line::one_line;
use crate::overlays::card::{card, footer, group_label, option_row, scrim};
use crate::overlays::searchable;
use crate::text_edit::TextField;
use crate::theme::{Mode, Theme};
use crate::type_scale::TypeScale as _;
use crate::ui_kit::Look;

/// How many of the folders used last stand on top.
const RECENT: usize = 3;
/// Below this the top places would only repeat a list that fits on one look.
const ENOUGH_FOR_RECENT: usize = 7;

/// A folder that mail can be moved into.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FolderChoice {
    pub id: i64,
    pub name: String,
    /// The folders around it, from the outside in.
    parents: String,
    role: Option<String>,
    filed_at: Option<i64>,
    /// Name and parents for the search.
    text: String,
}

impl FolderChoice {
    /// The path of the folder is readable text already.
    pub fn new(folder: &FolderRecord, lang: Language) -> Self {
        let role_name = match folder.role.as_deref() {
            Some("\\Inbox") => Some(StringKey::FolderInbox),
            Some("\\Archive") => Some(StringKey::FolderArchive),
            _ => None,
        };
        let path = folder.path.as_str();
        let delimiter = folder.delimiter.as_deref().filter(|d| !d.is_empty());
        let mut parts: Vec<&str> = match delimiter {
            Some(delimiter) => path.split(delimiter).collect(),
            None => vec![path],
        };
        let own_name = parts.pop().unwrap_or_default();
        // Some servers put every folder below the inbox.
        if parts
            .first()
            .is_some_and(|part| part.eq_ignore_ascii_case("INBOX"))
        {
            parts.remove(0);
        }
        let name = role_name.map_or(own_name, |key| t(lang, key));
        let parents = if role_name.is_some() {
            String::new()
        } else {
            parts.join(" › ")
        };
        Self {
            id: folder.id,
            name: name.to_owned(),
            // Whoever knows the name on the server finds it too.
            text: searchable(&format!("{name} {parents} {own_name}")),
            parents,
            role: folder.role.clone(),
            filed_at: folder.filed_at,
        }
    }

    /// Inbox and archive first, then by path as in the sidebar.
    fn order(&self) -> (u8, String, String) {
        let rank = match self.role.as_deref() {
            Some("\\Inbox") => 0,
            Some(_) => 1,
            None => 2,
        };
        let whole = if self.parents.is_empty() {
            self.name.to_lowercase()
        } else {
            format!("{} › {}", self.parents, self.name).to_lowercase()
        };
        (rank, whole, self.name.clone())
    }
}

/// The folders that fit `query`: first those used last, then the others.
/// Folders whose name starts with the query come first.
fn matching(folders: &[FolderChoice], query: &str) -> (Vec<FolderChoice>, Vec<FolderChoice>) {
    let query = searchable(query);
    let words: Vec<&str> = query.split_whitespace().collect();
    let mut found: Vec<FolderChoice> = folders
        .iter()
        .filter(|folder| words.iter().all(|word| folder.text.contains(word)))
        .cloned()
        .collect();
    if let Some(first) = words.first() {
        found.sort_by_key(|folder| (!folder.text.starts_with(first), folder.order()));
        return (Vec::new(), found);
    }
    found.sort_by_key(FolderChoice::order);
    let mut recent = Vec::new();
    if found.len() >= ENOUGH_FOR_RECENT {
        recent = found
            .iter()
            .filter(|folder| folder.filed_at.is_some())
            .cloned()
            .collect();
        recent.sort_by_key(|folder| std::cmp::Reverse(folder.filed_at));
        recent.truncate(RECENT);
        found.retain(|folder| !recent.contains(folder));
    }
    (recent, found)
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum FolderMenuEvent {
    Pick(FolderChoice),
    Close,
}

pub struct FolderMenu {
    pub theme: Theme,
    pub mode: Mode,
    pub lang: Language,
    subject: String,
    folders: Vec<FolderChoice>,
    query: String,
    selected: usize,
    focus: FocusHandle,
    scroll: ScrollHandle,
}

impl gpui::EventEmitter<FolderMenuEvent> for FolderMenu {}

impl FolderMenu {
    pub fn new(theme: Theme, mode: Mode, lang: Language, cx: &mut Context<Self>) -> Self {
        Self {
            theme,
            mode,
            lang,
            subject: String::new(),
            folders: Vec::new(),
            query: String::new(),
            selected: 0,
            focus: cx.focus_handle(),
            scroll: ScrollHandle::new(),
        }
    }

    /// Starts anew for other mails.
    pub fn open(&mut self, subject: String, folders: Vec<FolderChoice>, cx: &mut Context<Self>) {
        self.subject = subject;
        self.folders = folders;
        self.search(String::new());
        cx.notify();
    }

    /// The search field.
    pub fn focus_handle(&self) -> FocusHandle {
        self.focus.clone()
    }

    fn search(&mut self, query: String) {
        self.query = query;
        self.selected = 0;
        self.scroll.scroll_to_item(0);
    }

    fn key(&mut self, event: &gpui::KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let (recent, others) = matching(&self.folders, &self.query);
        let count = recent.len() + others.len();
        match event.keystroke.key.as_str() {
            "up" => self.selected = self.selected.saturating_sub(1),
            "down" => self.selected = (self.selected + 1).min(count.saturating_sub(1)),
            // A held key belongs to whatever opened the menu.
            "enter" if event.is_held => {}
            "enter" => {
                if let Some(folder) = recent.into_iter().chain(others).nth(self.selected) {
                    cx.emit(FolderMenuEvent::Pick(folder));
                }
            }
            _ => return,
        }
        // The headings are rows of the list too.
        let headings = match recent_rows(&self.folders, &self.query) {
            0 => 0,
            recent if self.selected < recent => 1,
            _ => 2,
        };
        self.scroll.scroll_to_item(match self.selected {
            0 => 0,
            row => row + headings,
        });
        cx.stop_propagation();
        cx.notify();
    }

    fn row(
        &self,
        index: usize,
        folder: &FolderChoice,
        look: Look,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let p = look.palette;
        let id = format!("folder-choice-{}", folder.id);
        let selector = id.clone();
        let picked = folder.clone();
        let kind = match folder.role.as_deref() {
            Some("\\Inbox") => IconKind::Inbox,
            Some("\\Archive") => IconKind::Archive,
            _ => IconKind::Folder,
        };
        option_row(index == self.selected, look)
            .id(SharedString::from(id))
            .debug_selector(move || selector)
            .pl(px(14.))
            .on_click(cx.listener(move |_, _, _, cx| {
                cx.emit(FolderMenuEvent::Pick(picked.clone()));
            }))
            .child(icon(kind, 16., rgb(p.text2)))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(one_line(folder.name.clone())),
            )
            .when(!folder.parents.is_empty(), |el| {
                el.child(
                    div()
                        .max_w(px(190.))
                        .min_w_0()
                        .fs_sm()
                        .text_color(rgb(p.text2))
                        .child(one_line(folder.parents.clone())),
                )
            })
            .into_any_element()
    }
}

/// How many folders stand under "Last used".
fn recent_rows(folders: &[FolderChoice], query: &str) -> usize {
    matching(folders, query).0.len()
}

/// What the notice says once mail is on its way to `folder`.
pub fn moved_text(lang: Language, count: usize, folder: &str) -> String {
    let text = if count > 1 {
        StringKey::ToastGroupMoved
    } else {
        StringKey::ToastMoved
    };
    fmt(lang, text, &[("n", &count.to_string()), ("folder", folder)])
}

impl Render for FolderMenu {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let look = Look::new(self.theme, self.theme.palette(self.mode));
        let p = look.palette;
        let subject = if self.subject.trim().is_empty() {
            t(self.lang, StringKey::NoSubject).to_owned()
        } else {
            self.subject.clone()
        };
        let head = div()
            .flex()
            .flex_col()
            .flex_none()
            .px(px(14.))
            .pt(px(16.))
            .pb(px(11.))
            .gap(px(6.))
            .border_b_1()
            .border_color(rgb(p.border))
            .child(
                group_label(t(self.lang, StringKey::MoveTitle), look)
                    .fs_sm()
                    .text_color(rgb(p.accent)),
            )
            .child(
                div()
                    .min_w_0()
                    .fs_md()
                    .line_tight()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(rgb(p.text))
                    .child(one_line(subject)),
            )
            .child(
                div().debug_selector(|| "folder-search".into()).child(
                    TextField::bound(
                        &self.focus,
                        &self.query,
                        p,
                        cx,
                        |menu: &mut Self, text, _| {
                            menu.search(text.to_owned());
                        },
                    )
                    .boxed()
                    .placeholder(t(self.lang, StringKey::MoveSearch))
                    .placeholder_color(p.text2)
                    .max_chars(200),
                ),
            );
        let (recent, others) = matching(&self.folders, &self.query);
        let heading = |key: StringKey| {
            group_label(t(self.lang, key), look)
                .flex_none()
                .px(px(14.))
                .pt(px(10.))
                .pb(px(4.))
                .into_any_element()
        };
        let mut rows = Vec::new();
        if !recent.is_empty() {
            rows.push(heading(StringKey::MoveRecent));
        }
        for (index, folder) in recent.iter().enumerate() {
            rows.push(self.row(index, folder, look, cx));
        }
        if !recent.is_empty() && !others.is_empty() {
            rows.push(heading(StringKey::MoveAll));
        }
        for (index, folder) in others.iter().enumerate() {
            rows.push(self.row(recent.len() + index, folder, look, cx));
        }
        if rows.is_empty() {
            rows.push(
                div()
                    .debug_selector(|| "folder-no-match".into())
                    .px(px(14.))
                    .py(px(12.))
                    .fs_sm()
                    .text_color(rgb(p.text2))
                    .child(t(self.lang, StringKey::MoveNoMatch))
                    .into_any_element(),
            );
        }
        scrim("folder-menu", 128.)
            .on_action(cx.listener(|_, _: &EscapeCascade, _, cx| {
                cx.emit(FolderMenuEvent::Close);
                // Let the shell resolve its own escape cascade too.
                cx.propagate();
            }))
            .on_key_down(cx.listener(Self::key))
            .child(
                card("folder-card", 420., look)
                    .overflow_hidden()
                    .child(head)
                    .child(
                        div()
                            .id("folder-choices")
                            .track_scroll(&self.scroll)
                            .max_h(px(330.))
                            .overflow_y_scroll()
                            .children(rows),
                    )
                    .child(
                        footer(look)
                            .child(t(self.lang, StringKey::PalChoose))
                            .child(t(self.lang, StringKey::OverrideFooterClose)),
                    ),
            )
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use ferripost_db::repos::SyncMode;
    use gpui::{Entity, TestAppContext, VisualTestContext, size};

    use super::*;

    fn folder(id: i64, path: &str, role: Option<&str>, filed_at: Option<i64>) -> FolderChoice {
        let record = FolderRecord {
            id,
            account_id: 1,
            path: path.to_owned(),
            delimiter: Some(".".to_owned()),
            role: role.map(str::to_owned),
            uidvalidity: None,
            uidnext: None,
            highest_modseq: None,
            sync_mode: SyncMode::Off,
            last_synced_at: None,
            envelope_backfill_since: None,
            body_backfill_since: None,
            filed_at,
        };
        FolderChoice::new(&record, Language::De)
    }

    fn folders() -> Vec<FolderChoice> {
        vec![
            folder(1, "INBOX", Some("\\Inbox"), None),
            folder(2, "INBOX.Archive", Some("\\Archive"), None),
            folder(3, "INBOX.Rechnungen", None, Some(5)),
            folder(4, "INBOX.Kunden.M&APw-ller", None, Some(9)),
            folder(5, "INBOX.Kunden", None, None),
            folder(6, "INBOX.Angebote", None, Some(1)),
            folder(7, "INBOX.Kunden.Rechnungen", None, Some(2)),
            folder(8, "INBOX.Zeugnisse", None, None),
        ]
    }

    fn ids(folders: &[FolderChoice]) -> Vec<i64> {
        folders.iter().map(|folder| folder.id).collect()
    }

    #[test]
    fn names_are_shown_as_people_know_them() {
        let customer = folder(4, "INBOX.Kunden.M&APw-ller", None, None);
        assert_eq!(
            (customer.name.as_str(), customer.parents.as_str()),
            ("Müller", "Kunden")
        );
        let inbox = folder(1, "INBOX", Some("\\Inbox"), None);
        assert_eq!(
            (inbox.name.as_str(), inbox.parents.as_str()),
            ("Posteingang", "")
        );
    }

    #[test]
    fn the_last_used_folders_are_on_top_and_nowhere_else() {
        let (recent, others) = matching(&folders(), "");
        assert_eq!(ids(&recent), [4, 3, 7]);
        assert_eq!(ids(&others), [1, 2, 6, 5, 8]);
        // A short list needs no top places.
        let (recent, others) = matching(&folders()[..5], "");
        assert!(recent.is_empty());
        assert_eq!(ids(&others), [1, 2, 5, 4, 3]);
    }

    #[test]
    fn the_search_knows_parents_and_letters_with_dots() {
        let found = |query: &str| ids(&matching(&folders(), query).1);
        assert_eq!(found("müller"), [4]);
        assert_eq!(found("rech"), [7, 3]);
        assert_eq!(found("RECH kund"), [7]);
        assert_eq!(found("kunden"), [5, 4, 7], "the name counts more");
        assert_eq!(found("eingang"), [1]);
        assert_eq!(found("inbox"), [1]);
        assert!(found("xyz").is_empty());
    }

    type Events = Rc<RefCell<Vec<FolderMenuEvent>>>;

    fn menu(cx: &mut TestAppContext) -> (Entity<FolderMenu>, Events, &mut VisualTestContext) {
        let (view, cx) = cx.add_window_view(|window, cx| {
            let mut menu = FolderMenu::new(Theme::Ferripost, Mode::Light, Language::De, cx);
            menu.open("Angebot".to_owned(), folders(), cx);
            window.focus(&menu.focus);
            menu
        });
        let events = Events::default();
        let seen = events.clone();
        view.update(cx, |_, cx| {
            cx.subscribe_self(move |_, event: &FolderMenuEvent, _| {
                seen.borrow_mut().push(event.clone());
            })
            .detach();
        });
        cx.simulate_resize(size(px(1000.), px(800.)));
        cx.run_until_parked();
        (view, events, cx)
    }

    fn picked(events: &Events) -> Vec<i64> {
        events
            .borrow_mut()
            .drain(..)
            .map(|event| match event {
                FolderMenuEvent::Pick(folder) => folder.id,
                FolderMenuEvent::Close => 0,
            })
            .collect()
    }

    #[gpui::test]
    fn typing_arrows_enter_and_a_click_pick_a_folder(cx: &mut TestAppContext) {
        let (view, events, cx) = menu(cx);
        cx.simulate_keystrokes("enter");
        assert_eq!(picked(&events), [4]);
        cx.simulate_keystrokes("down down down enter");
        assert_eq!(picked(&events), [1]);
        cx.simulate_keystrokes("down down down down down down down down enter up enter");
        assert_eq!(picked(&events), [8, 5], "the end of the list");

        cx.simulate_input("zeug");
        cx.simulate_keystrokes("enter");
        assert_eq!(picked(&events), [8]);
        cx.simulate_input("x");
        cx.simulate_keystrokes("down enter");
        assert!(picked(&events).is_empty(), "nothing fits, nothing moves");
        assert!(cx.debug_bounds("folder-no-match").is_some());

        view.update(cx, |menu, cx| menu.open("Neu".to_owned(), folders(), cx));
        cx.run_until_parked();
        let row = cx.debug_bounds("folder-choice-3").expect("row");
        cx.simulate_click(row.center(), gpui::Modifiers::default());
        assert_eq!(picked(&events), [3]);
    }

    #[gpui::test]
    fn the_chosen_row_stays_in_sight(cx: &mut TestAppContext) {
        let (view, _events, cx) = menu(cx);
        view.update(cx, |menu, cx| {
            let many = (1..60).map(|id| folder(id, &format!("F{id:02}"), None, Some(id)));
            menu.open("Viele".to_owned(), many.collect(), cx);
        });
        cx.run_until_parked();
        let list = cx.debug_bounds("folder-card").expect("card");
        for (keys, id) in [("down", 40), ("up", 20)] {
            for _ in 0..id {
                cx.simulate_keystrokes(keys);
            }
            cx.run_until_parked();
            let selected = view.read_with(cx, |menu, _| {
                let (recent, others) = matching(&menu.folders, "");
                recent.into_iter().chain(others).nth(menu.selected)
            });
            let name = format!("folder-choice-{}", selected.expect("a folder").id);
            let row = cx
                .debug_bounds(Box::leak(name.into_boxed_str()))
                .expect("row");
            assert!(row.top() >= list.top() && row.bottom() <= list.bottom());
        }
    }
}
