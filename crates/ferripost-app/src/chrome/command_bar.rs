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
        Mbox::Inbox => vec![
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

    fn button(&self, item: &CmdItem, density: CommandBarMode, palette: &Palette) -> AnyElement {
        let radius = super::control_radius(self.theme);
        let name = t(self.lang, label_for(item, &self.thread)).to_owned();
        let kbd = match density {
            CommandBarMode::Full => key_shown(item.kbd, self.single_keys),
            _ => None,
        };
        let labelled = item.labelled && density == CommandBarMode::Full;
        let color = if item.accent {
            palette.accent
        } else if self.has_thread {
            palette.text2
        } else {
            palette.text3
        };
        div()
            .id(SharedString::from(
                format!("cmd-{:?}", item.action).to_lowercase(),
            ))
            .flex()
            .items_center()
            .gap_1()
            .h(px(30.))
            .px_2()
            .rounded(px(radius))
            .cursor_pointer()
            .tooltip(tooltip_for(name.clone(), kbd, self.lang))
            // Labelled buttons absorb the shrink (their labels truncate) so
            // the icon-only buttons never overflow out of the bar; icon
            // buttons keep their size and stay clickable at any width.
            .when(labelled, |el| el.min_w(px(0.)))
            .when(!labelled, |el| el.flex_none())
            .when(self.has_thread, |el| {
                el.hover(|el| el.bg(rgb(palette.hover)))
            })
            .when(!self.has_thread, |el| el.opacity(0.45))
            .when(item.accent, |el| el.bg(rgb(palette.accent_subtle)))
            .child(div().flex_none().child(icon(item.icon, 18., rgb(color))))
            .when(labelled, |el| {
                el.child(
                    div()
                        .flex()
                        .items_center()
                        .gap_1()
                        .min_w(px(0.))
                        .overflow_hidden()
                        .child(
                            div()
                                .min_w(px(0.))
                                .overflow_hidden()
                                .text_ellipsis()
                                .whitespace_nowrap()
                                .fs_md()
                                .text_color(rgb(color))
                                .child(name.clone()),
                        )
                        .when_some(kbd, |el, kbd| {
                            el.child(crate::chrome::top_bar::kbd_hint(kbd, palette, radius))
                        }),
                )
            })
            .into_any_element()
    }
}

impl Render for CommandBar {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = self.palette();
        // The stored center-column width, clamped by the window so the
        // responsive density still engages when the host has not pushed an
        // updated width yet.
        let width = self.width.min(f32::from(window.viewport_size().width));
        let density = mode_for_width(width);
        let groups = items_for(self.mbox);
        let mut bar = div()
            .debug_selector(|| "command-bar".into())
            .id("command-bar")
            .when_some(self.focus.clone(), |el, focus| el.track_focus(&focus))
            .h(px(COMMAND_BAR_HEIGHT))
            .w_full()
            .flex_none()
            .flex()
            .items_center()
            .gap_1()
            .px_3()
            .overflow_hidden()
            .border_b_1()
            .border_color(rgb(palette.border))
            .bg(rgb(palette.content));

        for group in &groups {
            let mut group_el = div()
                .flex()
                .items_center()
                .gap_1()
                .h_full()
                .min_w(px(0.))
                .when(!group.is_empty(), |el| {
                    el.border_r_1().border_color(rgb(palette.border)).pr_2()
                });
            for item in group {
                let action = item.action;
                group_el = group_el.child(
                    div()
                        .id(SharedString::from(
                            format!("cmd-click-{action:?}").to_lowercase(),
                        ))
                        .debug_selector(move || format!("cmd-click-{action:?}").to_lowercase())
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.last_action = Some(action);
                            cx.emit(action);
                            cx.notify();
                        }))
                        .child(self.button(item, density, palette)),
                );
            }
            bar = bar.child(group_el);
        }
        bar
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
            window.focus(bar.focus.as_ref().expect("focus handle"));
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
                    window.focus(bar.focus.as_ref().expect("focus handle"));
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
}
