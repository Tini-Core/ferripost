//! The native macOS menu bar (Ferripost/File/Edit/View/Mail/Window/Help) and the
//! keyboard binding table, built from the same GPUI actions — one action, one
//! behavior, whether it comes from a key chord or a menu item. Installed once
//! at startup via `cx.set_menus(app_menus())` and `cx.bind_keys(key_bindings(..))`.

use gpui::{KeyBinding, Menu, MenuItem, OsAction, SystemMenuType, actions};

use crate::Quit;
use crate::keyboard::{
    ArchiveMail, CopyText, CutText, DeleteMail, Dictate, EscapeCascade, ForwardMail, GoCalendar,
    GoFerris, GoInbox, GoTasks, GoWaiting, NewCompose, OpenHelp, OpenPalette, OpenSettings,
    PasteText, PickTemplate, ReplyAllMail, ReplyMail, SelectAllText, TextSizeDown, TextSizeReset,
    TextSizeUp, ToggleFerrisBar, UndoAction,
};
use crate::shell::{NextTheme, ToggleMode, ToggleSidebar};

actions!(
    ferripost,
    [
        AboutFerripost,
        LockNow,
        CloseWindow,
        MinimizeWindow,
        ZoomWindow,
        ToggleFullScreen,
        OpenAddAccount,
        OpenReportProblem
    ]
);

/// The shortcuts with ⌘ and Esc. Single letters are in `single_keys.rs`.
pub fn key_bindings() -> Vec<KeyBinding> {
    vec![
        KeyBinding::new("cmd-b", ToggleSidebar, None),
        KeyBinding::new("cmd-alt-t", NextTheme, None),
        KeyBinding::new("cmd-shift-l", ToggleMode, None),
        KeyBinding::new("cmd-k", OpenPalette, None),
        KeyBinding::new("cmd-f", OpenPalette, None),
        KeyBinding::new("cmd-,", OpenSettings, None),
        KeyBinding::new("cmd-n", NewCompose, None),
        KeyBinding::new("cmd-w", CloseWindow, None),
        KeyBinding::new("cmd-j", ToggleFerrisBar, None),
        KeyBinding::new("cmd-d", Dictate, None),
        KeyBinding::new("cmd-shift-t", PickTemplate, None),
        KeyBinding::new("cmd-1", GoInbox, None),
        KeyBinding::new("cmd-2", GoWaiting, None),
        KeyBinding::new("cmd-3", GoTasks, None),
        KeyBinding::new("cmd-4", GoCalendar, None),
        KeyBinding::new("cmd-5", GoFerris, None),
        KeyBinding::new("cmd-/", OpenHelp, None),
        KeyBinding::new("escape", EscapeCascade, None),
        KeyBinding::new("cmd-x", CutText, None),
        KeyBinding::new("cmd-c", CopyText, None),
        KeyBinding::new("cmd-v", PasteText, None),
        KeyBinding::new("cmd-a", SelectAllText, None),
        KeyBinding::new("cmd-=", TextSizeUp, None),
        KeyBinding::new("cmd--", TextSizeDown, None),
        KeyBinding::new("cmd-0", TextSizeReset, None),
    ]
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
            disabled: false,
        },
        Menu {
            name: "File".into(),
            items: vec![
                MenuItem::action("New Message", NewCompose),
                MenuItem::separator(),
                MenuItem::action("Report Problem…", OpenReportProblem),
                MenuItem::separator(),
                MenuItem::action("Close Window", CloseWindow),
            ],
            disabled: false,
        },
        Menu {
            name: "Edit".into(),
            items: vec![
                MenuItem::os_action("Undo", UndoAction, OsAction::Undo),
                MenuItem::separator(),
                MenuItem::os_action("Cut", CutText, OsAction::Cut),
                MenuItem::os_action("Copy", CopyText, OsAction::Copy),
                MenuItem::os_action("Paste", PasteText, OsAction::Paste),
                MenuItem::os_action("Select All", SelectAllText, OsAction::SelectAll),
                MenuItem::separator(),
                MenuItem::action("Text Size Up", TextSizeUp),
                MenuItem::action("Text Size Down", TextSizeDown),
                MenuItem::action("Actual Size", TextSizeReset),
            ],
            disabled: false,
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
            disabled: false,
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
                MenuItem::action("Insert Template…", PickTemplate),
            ],
            disabled: false,
        },
        Menu {
            name: "Window".into(),
            items: vec![
                MenuItem::action("Minimize", MinimizeWindow),
                MenuItem::action("Zoom", ZoomWindow),
                MenuItem::separator(),
                MenuItem::action("Enter Full Screen", ToggleFullScreen),
            ],
            disabled: false,
        },
        Menu {
            name: "Help".into(),
            items: vec![
                MenuItem::action("Ferripost Help", OpenHelp),
                MenuItem::action("Report Problem…", OpenReportProblem),
            ],
            disabled: false,
        },
    ]
}
