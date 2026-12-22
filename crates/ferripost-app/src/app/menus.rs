//! The native macOS menu bar (Ferripost/File/Edit/View/Mail/Window/Help) and the
//! keyboard binding table, built from the same GPUI actions — one action, one
//! behavior, whether it comes from a key chord or a menu item. Installed once
//! at startup via `cx.set_menus(app_menus())` and `cx.bind_keys(key_bindings(..))`.

use gpui::{KeyBinding, Menu, MenuItem, OsAction, SystemMenuType, actions};

use crate::Quit;
use crate::keyboard::{
    ArchiveMail, DeleteMail, Dictate, EscapeCascade, ForwardMail, GoCalendar, GoFerris, GoInbox,
    GoTasks, GoWaiting, NewCompose, OpenHelp, OpenOverrideMenu, OpenPalette, OpenSettings,
    ReplyAllMail, ReplyMail, TextSizeDown, TextSizeReset, TextSizeUp, ToggleFerrisBar, UndoAction,
    key_allowed,
};
use crate::shell::{NextTheme, ToggleMode, ToggleSidebar};

actions!(
    ferripost,
    [
        AboutFerripost,
        LockNow,
        MinimizeWindow,
        ZoomWindow,
        ToggleFullScreen,
        OpenAddAccount,
        OpenReportProblem
    ]
);

/// The keyboard binding table. Character chords are dropped while
/// `single_keys` is off (WCAG 2.1.4) — `key_allowed` is the same predicate
/// the help overlay's `SHORTCUTS` table uses, so a key that works is a key
/// that is listed.
pub fn key_bindings(single_keys: bool) -> Vec<KeyBinding> {
    let mut bindings: Vec<KeyBinding> = vec![
        KeyBinding::new("cmd-b", ToggleSidebar, None),
        KeyBinding::new("cmd-alt-t", NextTheme, None),
        KeyBinding::new("cmd-shift-l", ToggleMode, None),
        KeyBinding::new("cmd-k", OpenPalette, None),
        KeyBinding::new("cmd-f", OpenPalette, None),
        KeyBinding::new("cmd-,", OpenSettings, None),
        KeyBinding::new("cmd-n", NewCompose, None),
        KeyBinding::new("cmd-j", ToggleFerrisBar, None),
        KeyBinding::new("cmd-d", Dictate, None),
        KeyBinding::new("cmd-1", GoInbox, None),
        KeyBinding::new("cmd-2", GoWaiting, None),
        KeyBinding::new("cmd-3", GoTasks, None),
        KeyBinding::new("cmd-4", GoCalendar, None),
        KeyBinding::new("cmd-5", GoFerris, None),
        KeyBinding::new("cmd-/", OpenHelp, None),
        KeyBinding::new("escape", EscapeCascade, None),
        KeyBinding::new("cmd-=", TextSizeUp, None),
        KeyBinding::new("cmd--", TextSizeDown, None),
        KeyBinding::new("cmd-0", TextSizeReset, None),
    ];
    if key_allowed("/", single_keys) {
        bindings.push(KeyBinding::new("/", OpenPalette, Some("SingleKeys")));
    }
    if key_allowed("?", single_keys) {
        bindings.push(KeyBinding::new("?", OpenHelp, Some("SingleKeys")));
    }
    if key_allowed("l", single_keys) {
        bindings.push(KeyBinding::new("l", OpenOverrideMenu, Some("SingleKeys")));
    }
    bindings
}

/// The application menu bar. Menu items dispatch the shared actions; the
/// window controls (minimize/zoom/full screen) and the app lock are handled
/// at the composition root in `main`.
pub fn app_menus() -> Vec<Menu> {
    vec![
        Menu {
            name: "Ferripost".into(),
            items: vec![
                MenuItem::action("About Ferripost", AboutFerripost),
                MenuItem::separator(),
                MenuItem::action("Settings…", OpenSettings),
                MenuItem::action("Add Account…", OpenAddAccount),
                MenuItem::action("Lock Screen", LockNow),
                MenuItem::separator(),
                MenuItem::os_submenu("Services", SystemMenuType::Services),
                MenuItem::separator(),
                MenuItem::action("Quit Ferripost", Quit),
            ],
        },
        Menu {
            name: "File".into(),
            items: vec![
                MenuItem::action("New Message", NewCompose),
                MenuItem::separator(),
                MenuItem::action("Report Problem…", OpenReportProblem),
            ],
        },
        Menu {
            name: "Edit".into(),
            items: vec![
                MenuItem::os_action("Undo", UndoAction, OsAction::Undo),
                MenuItem::separator(),
                MenuItem::action("Text Size Up", TextSizeUp),
                MenuItem::action("Text Size Down", TextSizeDown),
                MenuItem::action("Actual Size", TextSizeReset),
            ],
        },
        Menu {
            name: "View".into(),
            items: vec![
                MenuItem::action("Open Palette", OpenPalette),
                MenuItem::action("Show Help", OpenHelp),
                MenuItem::separator(),
                MenuItem::action("Toggle Sidebar", ToggleSidebar),
                MenuItem::action("Next Theme", NextTheme),
                MenuItem::action("Toggle Light/Dark", ToggleMode),
            ],
        },
        Menu {
            name: "Mail".into(),
            items: vec![
                MenuItem::action("Inbox", GoInbox),
                MenuItem::action("Waiting", GoWaiting),
                MenuItem::action("Tasks", GoTasks),
                MenuItem::action("Calendar", GoCalendar),
                MenuItem::action("Ask Ferris", GoFerris),
                MenuItem::separator(),
                MenuItem::action("Archive", ArchiveMail),
                MenuItem::action("Delete", DeleteMail),
                MenuItem::separator(),
                MenuItem::action("Reply", ReplyMail),
                MenuItem::action("Reply All", ReplyAllMail),
                MenuItem::action("Forward", ForwardMail),
            ],
        },
        Menu {
            name: "Window".into(),
            items: vec![
                MenuItem::action("Minimize", MinimizeWindow),
                MenuItem::action("Zoom", ZoomWindow),
                MenuItem::separator(),
                MenuItem::action("Enter Full Screen", ToggleFullScreen),
            ],
        },
        Menu {
            name: "Help".into(),
            items: vec![
                MenuItem::action("Ferripost Help", OpenHelp),
                MenuItem::action("Report Problem…", OpenReportProblem),
            ],
        },
    ]
}
