//! The sidebar:
//! the primary-accent Compose CTA (40 px), six nav items with inline counts
//! and key hints when open (`99+` pills when collapsed to the 64 px icon
//! rail), the expandable folder tree, and Settings at the bottom.

use crate::one_line::one_line;
use crate::type_scale::TypeScale as _;
use gpui::{
    AnyElement, App, Context, FocusHandle, IntoElement, Render, SharedString, Window, div,
    prelude::*, px, rgb,
};

use ferripost_core::Language;
use ferripost_core::i18n::{StringKey, fmt, t};

use crate::chrome::folder_tree::{FolderRole, FolderTree};
use crate::icons::{IconKind, icon, icon_with_stroke};
use crate::keyboard::{
    GoCalendar, GoFerris, GoInbox, GoTasks, GoWaiting, NewCompose, OpenSettings, ToggleNeedsYou,
};
use crate::theme::{Mode, Palette, Theme};
use crate::ui_kit::Look;

/// A one-line hover tooltip (`title` in the renderer). Shared by the chrome
/// and the lists; `chrome/mod.rs` is owned by another worker, so it lives
/// here as frame chrome.
pub(crate) struct TooltipLabel {
    text: String,
    bg: u32,
    fg: u32,
}

impl TooltipLabel {
    pub(crate) fn new(text: String, bg: u32, fg: u32) -> Self {
        Self { text, bg, fg }
    }
}

impl Render for TooltipLabel {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .px_2()
            .py_1()
            .rounded(px(4.))
            .bg(rgb(self.bg))
            .fs_xs()
            .text_color(rgb(self.fg))
            .child(crate::native_cover::notice())
            .child(self.text.clone())
    }
}

/// The fixed tooltip colors (dark ink over paper in both themes).
pub(crate) const TOOLTIP_BG: u32 = 0x2b2620;
pub(crate) const TOOLTIP_FG: u32 = 0xf4f1ea;

/// Build the hover tooltip of a labelled control (`title` in the renderer):
/// the label, plus the key hint when one works (`frameKeyHint`).
pub(crate) fn tooltip_for(
    label: String,
    kbd: Option<&str>,
    lang: Language,
) -> impl Fn(&mut Window, &mut App) -> gpui::AnyView {
    let text = match kbd {
        Some(kbd) => fmt(
            lang,
            StringKey::FrameKeyHint,
            &[("label", label.as_str()), ("key", kbd)],
        ),
        None => label,
    };
    move |_window, cx| {
        cx.new(|_| TooltipLabel::new(text.clone(), TOOLTIP_BG, TOOLTIP_FG))
            .into()
    }
}

/// The sidebar widths (CSS `.sidebar`).
pub const SIDEBAR_WIDTH_OPEN: f32 = 208.;
pub const SIDEBAR_WIDTH_COLLAPSED: f32 = 64.;
/// The Compose CTA height.
pub const COMPOSE_HEIGHT: f32 = 40.;

/// The nav destinations of the sidebar.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum NavId {
    Inbox,
    NeedsYou,
    Waiting,
    Tasks,
    Calendar,
    AskFerris,
    Settings,
}

/// Events the sidebar emits to its host.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SidebarEvent {
    /// A folder row was clicked: the
    /// account (None = unified), the folder (None = the account's inbox or a
    /// unified row) and the special role when the row is a fixed folder.
    SelectFolder {
        account_id: Option<u64>,
        folder_id: Option<u64>,
        special_use: Option<FolderRole>,
    },
    /// The "Show folders" toggle flipped.
    ToggleShowFolders(bool),
}

impl gpui::EventEmitter<SidebarEvent> for Sidebar {}

/// One nav item (`ViewItem`): label, icon, optional key hint and count.
#[derive(Clone, Debug)]
pub struct SidebarItem {
    pub id: NavId,
    pub label: StringKey,
    pub icon: IconKind,
    /// Key hint, shown only when it works (single keys can be off).
    pub kbd: Option<&'static str>,
    /// Whether the hint is a single-character key (WCAG 2.1.4).
    pub kbd_single_char: bool,
    pub count: Option<usize>,
}

impl SidebarItem {
    /// The six primary items, in sidebar order. Single-character hints are
    /// marked so they can hide when single keys are off.
    pub fn primary() -> Vec<Self> {
        vec![
            Self {
                id: NavId::Inbox,
                label: StringKey::FrameInbox,
                icon: IconKind::Inbox,
                kbd: Some("⌘1"),
                kbd_single_char: false,
                count: None,
            },
            Self {
                id: NavId::NeedsYou,
                label: StringKey::FrameNeedsYou,
                icon: IconKind::Alert,
                kbd: Some("I"),
                kbd_single_char: true,
                count: None,
            },
            Self {
                id: NavId::Waiting,
                label: StringKey::FrameWaiting,
                icon: IconKind::Clock,
                kbd: Some("⌘2"),
                kbd_single_char: false,
                count: None,
            },
            Self {
                id: NavId::Tasks,
                label: StringKey::FrameTasks,
                icon: IconKind::Tasks,
                kbd: Some("⌘3"),
                kbd_single_char: false,
                count: None,
            },
            Self {
                id: NavId::Calendar,
                label: StringKey::FrameCalendar,
                icon: IconKind::Calendar,
                kbd: Some("⌘4"),
                kbd_single_char: false,
                count: None,
            },
            Self {
                id: NavId::AskFerris,
                label: StringKey::FrameAskFerris,
                icon: IconKind::Ferris,
                kbd: Some("N"),
                kbd_single_char: true,
                count: None,
            },
        ]
    }

    pub fn settings() -> Self {
        Self {
            id: NavId::Settings,
            label: StringKey::FrameSettings,
            icon: IconKind::Settings,
            kbd: Some("⌘,"),
            kbd_single_char: false,
            count: None,
        }
    }

    /// The hint shown under the WCAG toggle: single-character keys hide when
    /// single keys are off, ⌘ chords always show.
    pub fn visible_kbd(&self, single_keys: bool) -> Option<&'static str> {
        self.kbd.filter(|_| single_keys || !self.kbd_single_char)
    }
}

/// The sidebar view.
pub struct Sidebar {
    pub theme: Theme,
    pub mode: Mode,
    pub lang: Language,
    pub open: bool,
    pub single_keys: bool,
    pub active: NavId,
    pub items: Vec<SidebarItem>,
    pub show_folders: bool,
    pub folder_tree: FolderTree,
    focus: Option<FocusHandle>,
}

impl Sidebar {
    pub fn new(theme: Theme, mode: Mode, lang: Language) -> Self {
        Self {
            theme,
            mode,
            lang,
            open: true,
            single_keys: true,
            active: NavId::Inbox,
            items: SidebarItem::primary(),
            show_folders: false,
            folder_tree: FolderTree::default(),
            focus: None,
        }
    }

    /// Attach the view's focus handle so key actions reach its handlers.
    pub fn with_focus(mut self, cx: &mut Context<Self>) -> Self {
        self.focus = Some(cx.focus_handle());
        self
    }

    fn palette(&self) -> &'static Palette {
        self.theme.palette(self.mode)
    }

    /// One view: icon, label, count and key when open; the icon with a small
    /// count when collapsed.
    fn nav_button(&self, item: &SidebarItem, look: Look) -> AnyElement {
        let palette = look.palette;
        let active = self.active == item.id;
        let label = t(self.lang, item.label).to_owned();
        let kbd = item.visible_kbd(self.single_keys);
        let count = item.count.filter(|&c| c > 0);
        let id = item.id;
        let color = if active { palette.text } else { palette.text2 };
        let name = SharedString::from(format!("nav-{id:?}").to_lowercase());
        let selector = name.to_string();

        div()
            .debug_selector(move || selector)
            .id(name)
            .relative()
            .flex_none()
            .flex()
            .items_center()
            .h(px(36.))
            .rounded(look.control())
            .cursor_pointer()
            .fs_md()
            .text_color(rgb(color))
            .tooltip(tooltip_for(label.clone(), kbd, self.lang))
            .on_click(move |_, window, cx| dispatch_nav(id, window, cx))
            .map(|el| {
                if active {
                    el.bg(rgb(palette.selected))
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                } else {
                    el.hover(|el| el.bg(rgb(palette.hover)).text_color(rgb(palette.text)))
                }
            })
            .child(icon(item.icon, 20., rgb(color)))
            .map(|el| {
                if self.open {
                    return el
                        .gap(px(12.))
                        .px(px(10.))
                        .child(div().flex_1().min_w_0().child(one_line(label)))
                        .when_some(count, |el, count| {
                            el.child(
                                div()
                                    .flex_none()
                                    .fs_sm()
                                    .font_weight(gpui::FontWeight::NORMAL)
                                    .text_color(rgb(palette.text2))
                                    .child(count.to_string()),
                            )
                        })
                        .when_some(kbd, |el, kbd| el.child(look.kbd(kbd)));
                }
                el.w(px(44.))
                    .justify_center()
                    .when_some(count, |el, count| {
                        let shown = if count > 99 {
                            "99+".to_owned()
                        } else {
                            count.to_string()
                        };
                        el.child(
                            div()
                                .absolute()
                                .top(px(2.))
                                .right_0()
                                .min_w(px(16.))
                                .px(px(4.))
                                .flex()
                                .justify_center()
                                .when(self.theme != Theme::Paper, |el| el.rounded(px(8.)))
                                .bg(rgb(palette.accent))
                                .text_color(rgb(palette.on_accent))
                                .text_size(gpui::rems(11. / 16.))
                                .line_height(px(16.))
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .child(shown),
                        )
                    })
            })
            .into_any_element()
    }
}

impl Render for Sidebar {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = self.palette();
        let look = Look::new(self.theme, palette);
        let open = self.open;
        let entity = cx.entity();
        let new_email = t(self.lang, StringKey::FrameNewEmail);

        div()
            .debug_selector(|| "sidebar".into())
            .id("sidebar")
            .when_some(self.focus.clone(), |el, focus| el.track_focus(&focus))
            .w(px(if open {
                SIDEBAR_WIDTH_OPEN
            } else {
                SIDEBAR_WIDTH_COLLAPSED
            }))
            .h_full()
            .flex_none()
            .flex()
            .flex_col()
            .when(!open, |el| el.items_center())
            .gap(px(2.))
            .pt(px(4.))
            .px(px(10.))
            .pb(px(12.))
            .bg(rgb(palette.app))
            .child(
                div()
                    .id("sidebar-compose")
                    .debug_selector(|| "sidebar-compose".into())
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_center()
                    .gap(px(8.))
                    .h(px(COMPOSE_HEIGHT))
                    .mb(px(10.))
                    .when(!open, |el| el.w(px(COMPOSE_HEIGHT)))
                    .rounded(look.control())
                    .bg(rgb(palette.accent))
                    .text_color(rgb(palette.on_accent))
                    .fs_md()
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .cursor_pointer()
                    .tooltip(tooltip_for(new_email.to_owned(), Some("⌘N"), self.lang))
                    .hover(|el| el.bg(rgb(palette.accent_hover)))
                    .on_click(|_, window, cx| {
                        window.dispatch_action(Box::new(NewCompose), cx);
                    })
                    .child(icon_with_stroke(
                        IconKind::Pen,
                        18.,
                        1.9,
                        rgb(palette.on_accent),
                    ))
                    .when(open, |el| el.child(new_email)),
            )
            .children(self.items.iter().map(|item| self.nav_button(item, look)))
            .when(open, |el| {
                el.child(self.folders_toggle(look, cx))
                    .when(self.show_folders, |el| {
                        // A long tree scrolls and never pushes Settings out.
                        el.child(
                            div()
                                .id("sidebar-folders")
                                .flex()
                                .flex_col()
                                .min_h_0()
                                .flex_shrink()
                                .overflow_y_scroll()
                                .mt(px(2.))
                                .mx(px(-4.))
                                .child(self.folder_tree.render(self.lang, look, &entity)),
                        )
                    })
            })
            .child(div().flex_1().min_h(px(8.)))
            .child(self.nav_button(&SidebarItem::settings(), look))
    }
}

impl Sidebar {
    /// Shows or hides the folders of every account.
    fn folders_toggle(&self, look: Look, cx: &mut Context<Self>) -> AnyElement {
        let palette = look.palette;
        let (kind, label) = if self.show_folders {
            (IconKind::Down, StringKey::FrameHideFolders)
        } else {
            (IconKind::Right, StringKey::FrameShowFolders)
        };
        div()
            .id("sidebar-folders-toggle")
            .debug_selector(|| "sidebar-folders-toggle".into())
            .flex_none()
            .flex()
            .items_center()
            .gap(px(12.))
            .h(px(32.))
            .mt(px(14.))
            .px(px(10.))
            .rounded(look.control())
            .cursor_pointer()
            .fs_sm()
            .font_weight(gpui::FontWeight::SEMIBOLD)
            .text_color(rgb(palette.text2))
            .hover(|el| el.bg(rgb(palette.hover)).text_color(rgb(palette.text)))
            .on_click(cx.listener(|this, _, _, cx| {
                this.show_folders = !this.show_folders;
                cx.emit(SidebarEvent::ToggleShowFolders(this.show_folders));
                cx.notify();
            }))
            .child(icon_with_stroke(kind, 16., 2., rgb(palette.text2)))
            .child(t(self.lang, label))
            .into_any_element()
    }
}

/// Dispatch the action of one nav destination.
fn dispatch_nav(id: NavId, window: &mut Window, cx: &mut gpui::App) {
    match id {
        NavId::Inbox => window.dispatch_action(Box::new(GoInbox), cx),
        NavId::NeedsYou => window.dispatch_action(Box::new(ToggleNeedsYou), cx),
        NavId::Waiting => window.dispatch_action(Box::new(GoWaiting), cx),
        NavId::Tasks => window.dispatch_action(Box::new(GoTasks), cx),
        NavId::Calendar => window.dispatch_action(Box::new(GoCalendar), cx),
        NavId::AskFerris => window.dispatch_action(Box::new(GoFerris), cx),
        NavId::Settings => window.dispatch_action(Box::new(OpenSettings), cx),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chrome::folder_tree::{AccountEntry, FolderEntry};
    use gpui::{TestAppContext, px, size};
    use std::cell::RefCell;
    use std::rc::Rc;

    #[gpui::test]
    fn sidebar_renders_open_and_collapsed_in_both_themes(cx: &mut TestAppContext) {
        for theme in [Theme::Ferripost, Theme::Paper] {
            for open in [true, false] {
                let (view, cx) = cx.add_window_view(|window, cx| {
                    let mut sidebar = Sidebar::new(theme, Mode::Light, Language::En).with_focus(cx);
                    sidebar.open = open;
                    sidebar.items[0].count = Some(12);
                    sidebar.items[1].count = Some(150);
                    window.focus(sidebar.focus.as_ref().expect("focus handle"));
                    sidebar
                });
                cx.simulate_resize(size(px(1440.), px(900.)));
                cx.run_until_parked();
                let bounds = cx.debug_bounds("sidebar");
                assert!(
                    bounds.is_some(),
                    "sidebar must render {theme:?} open={open}"
                );
                let expected = if open {
                    SIDEBAR_WIDTH_OPEN
                } else {
                    SIDEBAR_WIDTH_COLLAPSED
                };
                assert_eq!(bounds.expect("sidebar").size.width, px(expected));
                view.update(cx, |_, cx| cx.notify());
                cx.run_until_parked();
            }
        }
    }

    #[gpui::test]
    fn folder_rows_and_the_toggle_emit_sidebar_events(cx: &mut TestAppContext) {
        let (view, cx) = cx.add_window_view(|window, cx| {
            let mut sidebar =
                Sidebar::new(Theme::Ferripost, Mode::Light, Language::En).with_focus(cx);
            sidebar.show_folders = true;
            sidebar.folder_tree.show_user_folders = true;
            sidebar.folder_tree.accounts = vec![
                AccountEntry {
                    id: 1,
                    account_name: "Private".to_owned(),
                    email: "p@example.com".to_owned(),
                    color: 0xc3b8e0,
                },
                AccountEntry {
                    id: 2,
                    account_name: "Work".to_owned(),
                    email: "w@example.com".to_owned(),
                    color: 0xb8e0c3,
                },
            ];
            sidebar.folder_tree.folders = vec![
                FolderEntry {
                    id: 11,
                    account_id: 1,
                    name: "INBOX".to_owned(),
                    path: "INBOX".to_owned(),
                    delimiter: Some("/".to_owned()),
                    role: FolderRole::Inbox,
                    unread_count: 3,
                    thread_count: 0,
                },
                FolderEntry {
                    id: 12,
                    account_id: 1,
                    name: "Projects".to_owned(),
                    path: "Projects".to_owned(),
                    delimiter: Some("/".to_owned()),
                    role: FolderRole::Other,
                    unread_count: 0,
                    thread_count: 0,
                },
            ];
            window.focus(sidebar.focus.as_ref().expect("focus handle"));
            sidebar
        });
        let events = Rc::new(RefCell::new(Vec::new()));
        let captured = events.clone();
        let _subscription = view.update(cx, |_, cx| {
            cx.subscribe_self(move |_, event: &SidebarEvent, _| {
                captured.borrow_mut().push(*event);
            })
        });
        cx.simulate_resize(size(px(1440.), px(900.)));
        cx.run_until_parked();

        // The unified inbox row (multi-account).
        let unified = cx
            .debug_bounds("folder-unified-inbox")
            .expect("unified inbox");
        cx.simulate_click(unified.center(), gpui::Modifiers::default());
        cx.run_until_parked();
        assert!(events.borrow().contains(&SidebarEvent::SelectFolder {
            account_id: None,
            folder_id: None,
            special_use: Some(FolderRole::Inbox),
        }));

        // An account's inbox: account filter semantics (folder_id None).
        let inbox = cx.debug_bounds("folder-11").expect("account inbox");
        cx.simulate_click(inbox.center(), gpui::Modifiers::default());
        cx.run_until_parked();
        assert!(events.borrow().contains(&SidebarEvent::SelectFolder {
            account_id: Some(1),
            folder_id: None,
            special_use: Some(FolderRole::Inbox),
        }));

        // A user folder opens by id.
        let row = cx.debug_bounds("folder-12").expect("user folder");
        cx.simulate_click(row.center(), gpui::Modifiers::default());
        cx.run_until_parked();
        assert!(events.borrow().contains(&SidebarEvent::SelectFolder {
            account_id: Some(1),
            folder_id: Some(12),
            special_use: None,
        }));

        // The folders toggle emits its new state.
        let toggle = cx
            .debug_bounds("sidebar-folders-toggle")
            .expect("folders toggle");
        cx.simulate_click(toggle.center(), gpui::Modifiers::default());
        cx.run_until_parked();
        assert!(
            events
                .borrow()
                .contains(&SidebarEvent::ToggleShowFolders(false))
        );
        assert!(!view.read_with(cx, |sidebar, _| sidebar.show_folders));
    }

    #[test]
    fn single_character_hints_hide_when_single_keys_are_off() {
        let items = SidebarItem::primary();
        let needs_you = &items[1];
        let inbox = &items[0];
        assert_eq!(needs_you.visible_kbd(true), Some("I"));
        assert_eq!(needs_you.visible_kbd(false), None);
        assert_eq!(inbox.visible_kbd(false), Some("⌘1"));
        assert_eq!(SidebarItem::settings().visible_kbd(false), Some("⌘,"));
    }
}
