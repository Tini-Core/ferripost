//! The command bar above the open email provides a 48 px responsive toolbar with
//! context button sets for Inbox, Sent and Spam. At ≤ 700 px the key hints hide,
//! at ≤ 520 px only icons remain. It fires the same actions as the keys, so the
//! reading pane stays the only place that changes threads.

use crate::type_scale::TypeScale as _;
use gpui::{
    AnyElement, Context, FocusHandle, IntoElement, Render, SharedString, Window, div, prelude::*,
    px, rgb,
};

use ferripost_core::Language;
use ferripost_core::i18n::{StringKey, t};

use crate::chrome::sidebar::tooltip_for;
use crate::icons::{IconKind, icon};
use crate::theme::{Mode, Palette, Theme};
use crate::ui_kit::Look;

/// The bar height.
pub const COMMAND_BAR_HEIGHT: f32 = 48.;
/// Below this width the key hints hide.
pub const COMPACT_WIDTH: f32 = 700.;
/// Below this width only icons remain.
pub const ICON_ONLY_WIDTH: f32 = 520.;

/// The mailbox whose button set the bar shows.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Mbox {
    Inbox,
    Sent,
    Spam,
    /// Inbox mail that is hidden until its time comes.
    Snoozed,
}

impl Mbox {
    /// Whether its mail lies in the inbox on the server, hidden or not.
    pub fn holds_inbox_mail(self) -> bool {
        matches!(self, Self::Inbox | Self::Snoozed)
    }
}

/// The actions of the bar (`CmdAction`); they mirror the mail key actions.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CmdAction {
    Reply,
    ReplyAll,
    Forward,
    ScheduleMeeting,
    Dictate,
    File,
    Snooze,
    Move,
    Delete,
    Spam,
    NotSpam,
    ToggleRead,
    ToggleFlag,
}

/// One button of the bar (`CmdItem`).
#[derive(Clone, Copy, Debug)]
pub struct CmdItem {
    pub action: CmdAction,
    pub icon: IconKind,
    pub label: StringKey,
    /// Key hint; single-letter keys only show when single keys are on.
    pub kbd: Option<&'static str>,
    /// Labelled: the actions you take most; the rest are icons with a tooltip.
    pub labelled: bool,
    pub accent: bool,
}

const fn item(
    action: CmdAction,
    icon: IconKind,
    label: StringKey,
    kbd: Option<&'static str>,
    labelled: bool,
    accent: bool,
) -> CmdItem {
    CmdItem {
        action,
        icon,
        label,
        kbd,
        labelled,
        accent,
    }
}

/// The read/flag pair present in every mailbox (`READ_FLAG`).
const READ_FLAG: [CmdItem; 2] = [
    item(
        CmdAction::ToggleRead,
        IconKind::Unread,
        StringKey::BarMarkUnread,
        Some("U"),
        false,
        false,
    ),
    item(
        CmdAction::ToggleFlag,
        IconKind::Flag,
        StringKey::BarFlag,
        Some("S"),
        false,
        false,
    ),
];

/// The button groups per mailbox (`itemsFor`).
pub fn items_for(mbox: Mbox) -> Vec<Vec<CmdItem>> {
    match mbox {
        Mbox::Spam => vec![
            vec![item(
                CmdAction::NotSpam,
                IconKind::NotJunk,
                StringKey::BarNotJunk,
                None,
                true,
                false,
            )],
            vec![
                item(
                    CmdAction::Move,
                    IconKind::Folder,
                    StringKey::Move,
                    Some("O"),
                    false,
                    false,
                ),
                item(
                    CmdAction::Delete,
                    IconKind::Trash,
                    StringKey::BarDelete,
                    Some("⌫"),
                    false,
                    false,
                ),
                READ_FLAG[0],
                READ_FLAG[1],
            ],
        ],
        Mbox::Sent => vec![
            vec![item(
                CmdAction::Forward,
                IconKind::Forward,
                StringKey::MailActForward,
                Some("F"),
                true,
                false,
            )],
            vec![
                item(
                    CmdAction::ScheduleMeeting,
                    IconKind::Meeting,
                    StringKey::OtSchedule,
                    None,
                    false,
                    false,
                ),
                item(
                    CmdAction::Move,
                    IconKind::Folder,
                    StringKey::Move,
                    Some("O"),
                    false,
                    false,
                ),
                item(
                    CmdAction::Delete,
                    IconKind::Trash,
                    StringKey::BarDelete,
                    Some("⌫"),
                    false,
                    false,
                ),
                READ_FLAG[0],
                READ_FLAG[1],
            ],
        ],
        Mbox::Inbox | Mbox::Snoozed => vec![
            vec![
                item(
                    CmdAction::Reply,
                    IconKind::Reply,
                    StringKey::BarReply,
                    Some("R"),
                    true,
                    false,
                ),
                item(
                    CmdAction::ReplyAll,
                    IconKind::ReplyAll,
                    StringKey::BarReplyAll,
                    Some("A"),
                    true,
                    false,
                ),
                item(
                    CmdAction::Forward,
                    IconKind::Forward,
                    StringKey::MailActForward,
                    Some("F"),
                    true,
                    false,
                ),
                item(
                    CmdAction::Dictate,
                    IconKind::Mic,
                    StringKey::BarDictate,
                    Some("⌘D"),
                    true,
                    true,
                ),
            ],
            vec![
                item(
                    CmdAction::File,
                    IconKind::Archive,
                    StringKey::BarArchive,
                    Some("E"),
                    false,
                    false,
                ),
                item(
                    CmdAction::Snooze,
                    IconKind::Clock,
                    if matches!(mbox, Mbox::Snoozed) {
                        StringKey::SnoozeAgain
                    } else {
                        StringKey::Snooze
                    },
                    Some("B"),
                    false,
                    false,
                ),
                item(
                    CmdAction::Move,
                    IconKind::Folder,
                    StringKey::Move,
                    Some("O"),
                    false,
                    false,
                ),
                item(
                    CmdAction::Delete,
                    IconKind::Trash,
                    StringKey::BarDelete,
                    Some("⌫"),
                    false,
                    false,
                ),
                item(
                    CmdAction::Spam,
                    IconKind::Junk,
                    StringKey::BarJunk,
                    None,
                    false,
                    false,
                ),
                READ_FLAG[0],
                READ_FLAG[1],
                item(
                    CmdAction::ScheduleMeeting,
                    IconKind::Meeting,
                    StringKey::OtSchedule,
                    None,
                    false,
                    false,
                ),
            ],
        ],
    }
}

/// The open thread's state, for the read/flag labels (`ThreadState`).
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct ThreadState {
    pub unread: bool,
    pub flagged: bool,
}

/// Read and flag buttons say what they will do for the open thread
/// (`labelFor`).
pub fn label_for(item: &CmdItem, state: &ThreadState) -> StringKey {
    match item.action {
        CmdAction::ToggleRead => {
            if state.unread {
                StringKey::BarMarkRead
            } else {
                StringKey::BarMarkUnread
            }
        }
        CmdAction::ToggleFlag => {
            if state.flagged {
                StringKey::BarUnflag
            } else {
                StringKey::BarFlag
            }
        }
        _ => item.label,
    }
}

/// The hint shown under the WCAG toggle (`keyShown`): with single keys off,
/// only ⌘ chords keep their hint.
pub fn key_shown(kbd: Option<&'static str>, single_keys: bool) -> Option<&'static str> {
    kbd.filter(|kbd| single_keys || kbd.starts_with('⌘'))
}

/// The responsive density of the bar.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CommandBarMode {
    /// Full width: icons, labels and key hints.
    Full,
    /// ≤ 700 px: key hints hide.
    Compact,
    /// ≤ 520 px: icon-only.
    IconOnly,
}

pub fn mode_for_width(width: f32) -> CommandBarMode {
    if width <= ICON_ONLY_WIDTH {
        CommandBarMode::IconOnly
    } else if width <= COMPACT_WIDTH {
        CommandBarMode::Compact
    } else {
        CommandBarMode::Full
    }
}

/// The command bar view.
pub struct CommandBar {
    pub theme: Theme,
    pub mode: Mode,
    pub lang: Language,
    pub mbox: Mbox,
    pub single_keys: bool,
    pub thread: ThreadState,
    pub has_thread: bool,
    /// The width the bar lays out in (the center column), for the responsive
    /// density.
    pub width: f32,
    /// The last action fired, for tests and the owning shell.
    pub last_action: Option<CmdAction>,
    focus: Option<FocusHandle>,
}

impl gpui::EventEmitter<CmdAction> for CommandBar {}

impl CommandBar {
    pub fn new(theme: Theme, mode: Mode, lang: Language) -> Self {
        Self {
            theme,
            mode,
            lang,
            mbox: Mbox::Inbox,
            single_keys: true,
            thread: ThreadState::default(),
            has_thread: true,
            width: 900.,
            last_action: None,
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

    /// The density for this width. Where the labels need more room than there
    /// is, such as the longer German ones, the bar goes one step narrower
    /// instead of cutting off its last buttons.
    fn density(&self, width: f32, groups: &[Vec<CmdItem>], window: &mut Window) -> CommandBarMode {
        let mut density = mode_for_width(width);
        while density != CommandBarMode::IconOnly
            && self.needed_width(density, groups, window) > width
        {
            density = match density {
                CommandBarMode::Full => CommandBarMode::Compact,
                _ => CommandBarMode::IconOnly,
            };
        }
        density
    }

    /// The width of all buttons, with the same measures as `render`.
    fn needed_width(
        &self,
        density: CommandBarMode,
        groups: &[Vec<CmdItem>],
        window: &mut Window,
    ) -> f32 {
        let measure = |text: &str, size: f32| {
            let style = window.text_style();
            let run = style.to_run(text.len());
            let line = window.text_system().shape_line(
                SharedString::from(text.to_owned()),
                px(size),
                &[run],
                None,
            );
            f32::from(line.width)
        };
        let mut needed = 20.;
        for (index, group) in groups.iter().enumerate() {
            // The gap, margin, line and padding before a group.
            needed += if index > 0 { 16. } else { 0. };
            for item in group {
                // The button with its icon, and the gap after it.
                needed += 35.;
                if item.labelled && density != CommandBarMode::IconOnly {
                    needed += 3. + measure(t(self.lang, label_for(item, &self.thread)), 14.);
                    if let Some(key) = key_shown(item.kbd, self.single_keys)
                        .filter(|_| density == CommandBarMode::Full)
                    {
                        needed += 17. + measure(key, 12.);
                    }
                }
            }
        }
        needed
    }

    fn button(
        &self,
        item: &CmdItem,
        density: CommandBarMode,
        narrowest: f32,
        look: Look,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let palette = look.palette;
        let name = t(self.lang, label_for(item, &self.thread)).to_owned();
        let key = key_shown(item.kbd, self.single_keys);
        let labelled = item.labelled && density != CommandBarMode::IconOnly;
        let usable = self.has_thread;
        let icon_color = if !usable {
            palette.text3
        } else if item.accent {
            palette.accent
        } else {
            palette.text2
        };
        let action = item.action;
        let id = SharedString::from(format!("cmd-click-{action:?}").to_lowercase());
        let selector = id.to_string();
        div()
            .id(id)
            .debug_selector(move || selector)
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .gap(px(5.))
            .h(px(34.))
            .min_w(px(narrowest))
            // The icon is 18 px wide.
            .px(px((narrowest - 18.).min(14.) / 2.))
            .rounded(look.control())
            .fs_md()
            .whitespace_nowrap()
            .text_color(rgb(if usable { palette.text } else { palette.text3 }))
            .tooltip(tooltip_for(name.clone(), key, self.lang))
            .when(usable, |el| {
                el.cursor_pointer()
                    .hover(|el| el.bg(rgb(palette.hover)))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.last_action = Some(action);
                        cx.emit(action);
                        cx.notify();
                    }))
            })
            .child(icon(item.icon, 18., rgb(icon_color)))
            .when(labelled, |el| {
                el.child(name).when_some(
                    key.filter(|_| density == CommandBarMode::Full),
                    |el, key| el.child(look.kbd(key)),
                )
            })
            .into_any_element()
    }
}

impl Render for CommandBar {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = self.palette();
        let look = Look::new(self.theme, palette);
        // The stored center-column width, clamped by the window so the
        // responsive density still engages when the host has not pushed an
        // updated width yet.
        let width = self.width.min(f32::from(window.viewport_size().width));
        let groups = items_for(self.mbox);
        let density = self.density(width, &groups, window);
        // In a very narrow window the icons move closer together.
        let buttons = groups.iter().map(Vec::len).sum::<usize>().max(1) as f32;
        let missing = self.needed_width(density, &groups, window) - width;
        let narrowest = (34. - missing.max(0.) / buttons).floor().max(26.);
        div()
            .debug_selector(|| "command-bar".into())
            .id("command-bar")
            .when_some(self.focus.clone(), |el, focus| el.track_focus(&focus))
            .h(px(COMMAND_BAR_HEIGHT))
            .w_full()
            .flex_none()
            .flex()
            .items_center()
            .gap(px(2.))
            .px(px(10.))
            .overflow_hidden()
            .border_b_1()
            .border_color(rgb(palette.border))
            .bg(rgb(palette.content))
            .children(groups.iter().enumerate().map(|(index, group)| {
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(px(1.))
                    .when(index > 0, |el| {
                        el.ml(px(6.))
                            .pl(px(7.))
                            .border_l_1()
                            .border_color(rgb(palette.border))
                    })
                    .children(
                        group
                            .iter()
                            .map(|item| self.button(item, density, narrowest, look, cx)),
                    )
            }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{TestAppContext, px, size};
    use std::cell::RefCell;
    use std::rc::Rc;

    #[test]
    fn responsive_density_switches_at_the_breakpoints() {
        assert_eq!(mode_for_width(900.), CommandBarMode::Full);
        assert_eq!(mode_for_width(701.), CommandBarMode::Full);
        assert_eq!(mode_for_width(700.), CommandBarMode::Compact);
        assert_eq!(mode_for_width(521.), CommandBarMode::Compact);
        assert_eq!(mode_for_width(520.), CommandBarMode::IconOnly);
        assert_eq!(mode_for_width(400.), CommandBarMode::IconOnly);
    }

    #[test]
    fn key_hints_hide_with_single_keys_off_except_cmd_chords() {
        assert_eq!(key_shown(Some("R"), true), Some("R"));
        assert_eq!(key_shown(Some("R"), false), None);
        assert_eq!(key_shown(Some("⌘D"), false), Some("⌘D"));
        assert_eq!(key_shown(Some("⌫"), false), None);
        assert_eq!(key_shown(None, true), None);
    }

    #[test]
    fn read_and_flag_labels_follow_the_thread_state() {
        let groups = items_for(Mbox::Inbox);
        let read = groups
            .iter()
            .flatten()
            .find(|i| i.action == CmdAction::ToggleRead)
            .expect("read button");
        let flag = groups
            .iter()
            .flatten()
            .find(|i| i.action == CmdAction::ToggleFlag)
            .expect("flag button");
        let mut state = ThreadState {
            unread: true,
            flagged: false,
        };
        assert_eq!(label_for(read, &state), StringKey::BarMarkRead);
        assert_eq!(label_for(flag, &state), StringKey::BarFlag);
        state.unread = false;
        state.flagged = true;
        assert_eq!(label_for(read, &state), StringKey::BarMarkUnread);
        assert_eq!(label_for(flag, &state), StringKey::BarUnflag);
    }

    #[test]
    fn each_mailbox_has_its_own_button_sets() {
        let inbox: Vec<CmdAction> = items_for(Mbox::Inbox)
            .iter()
            .flatten()
            .map(|i| i.action)
            .collect();
        assert!(inbox.contains(&CmdAction::Reply));
        for mbox in [Mbox::Inbox, Mbox::Sent, Mbox::Spam] {
            let mut all = items_for(mbox).into_iter().flatten();
            assert!(all.any(|i| i.action == CmdAction::Move), "{mbox:?}");
        }
        assert!(inbox.contains(&CmdAction::Dictate));
        assert!(inbox.contains(&CmdAction::Spam));
        let sent: Vec<CmdAction> = items_for(Mbox::Sent)
            .iter()
            .flatten()
            .map(|i| i.action)
            .collect();
        assert!(!sent.contains(&CmdAction::Reply));
        assert!(sent.contains(&CmdAction::Forward));
        let spam: Vec<CmdAction> = items_for(Mbox::Spam)
            .iter()
            .flatten()
            .map(|i| i.action)
            .collect();
        assert!(spam.contains(&CmdAction::NotSpam));
        assert!(!spam.contains(&CmdAction::Reply));
    }

    #[gpui::test]
    fn clicking_a_button_emits_its_cmd_action(cx: &mut TestAppContext) {
        let (view, cx) = cx.add_window_view(|window, cx| {
            let mut bar =
                CommandBar::new(Theme::Ferripost, Mode::Light, Language::En).with_focus(cx);
            bar.width = 640.;
            window.focus(bar.focus.as_ref().expect("focus handle"), cx);
            bar
        });
        let events = Rc::new(RefCell::new(Vec::new()));
        let captured = events.clone();
        let _subscription = view.update(cx, |_, cx| {
            cx.subscribe_self(move |_, event: &CmdAction, _| {
                captured.borrow_mut().push(*event);
            })
        });
        cx.simulate_resize(size(px(1440.), px(900.)));
        cx.run_until_parked();
        // Every button of the inbox set is present and clickable, including
        // the secondary icon-only actions.
        for action in [
            "cmd-click-reply",
            "cmd-click-dictate",
            "cmd-click-file",
            "cmd-click-snooze",
            "cmd-click-move",
            "cmd-click-delete",
            "cmd-click-spam",
            "cmd-click-toggleread",
            "cmd-click-toggleflag",
            "cmd-click-schedulemeeting",
        ] {
            assert!(cx.debug_bounds(action).is_some(), "missing button {action}");
        }
        let delete = cx.debug_bounds("cmd-click-delete").expect("delete button");
        cx.simulate_click(delete.center(), gpui::Modifiers::default());
        cx.run_until_parked();
        assert_eq!(events.borrow().as_slice(), [CmdAction::Delete]);
        assert_eq!(
            view.read_with(cx, |bar, _| bar.last_action),
            Some(CmdAction::Delete)
        );

        let flag = cx
            .debug_bounds("cmd-click-toggleflag")
            .expect("flag button");
        cx.simulate_click(flag.center(), gpui::Modifiers::default());
        cx.run_until_parked();
        assert_eq!(
            events.borrow().as_slice(),
            [CmdAction::Delete, CmdAction::ToggleFlag]
        );
    }

    #[gpui::test]
    fn command_bar_renders_in_both_themes_and_densities(cx: &mut TestAppContext) {
        for theme in [Theme::Ferripost, Theme::Paper] {
            for width in [900., 640., 480.] {
                let (view, cx) = cx.add_window_view(|window, cx| {
                    let mut bar = CommandBar::new(theme, Mode::Light, Language::En).with_focus(cx);
                    bar.width = width;
                    bar.thread = ThreadState {
                        unread: true,
                        flagged: true,
                    };
                    window.focus(bar.focus.as_ref().expect("focus handle"), cx);
                    bar
                });
                cx.simulate_resize(size(px(1440.), px(900.)));
                cx.run_until_parked();
                assert!(
                    cx.debug_bounds("command-bar").is_some(),
                    "command bar must render {theme:?} at {width}"
                );
                assert_eq!(
                    cx.debug_bounds("command-bar")
                        .expect("command bar")
                        .size
                        .height,
                    px(COMMAND_BAR_HEIGHT)
                );
                view.update(cx, |_, cx| cx.notify());
                cx.run_until_parked();
            }
        }
    }

    #[gpui::test]
    fn no_button_is_cut_off_where_the_labels_are_long(cx: &mut TestAppContext) {
        for lang in [Language::En, Language::De] {
            for width in [380., 525., 535., 560., 640., 705., 760., 900.] {
                let (view, cx) = cx.add_window_view(|_, _| {
                    let mut bar = CommandBar::new(Theme::Ferripost, Mode::Light, lang);
                    bar.width = width;
                    bar
                });
                cx.simulate_resize(size(px(width), px(200.)));
                cx.run_until_parked();
                view.update(cx, |_, cx| cx.notify());
                cx.run_until_parked();
                let last = cx
                    .debug_bounds("cmd-click-schedulemeeting")
                    .expect("last button");
                assert!(
                    last.right() <= px(width),
                    "{lang:?} at {width}: the bar ends at {:?}",
                    last.right()
                );
            }
        }
    }
}
