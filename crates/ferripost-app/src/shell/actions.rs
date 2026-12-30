//! What the shell does for each keyboard shortcut, menu item and pointer event
//! that no view below it handled.

use gpui::{Context, Div, InteractiveElement as _};

use super::{NextTheme, Shell, ShellView, ToggleMode, ToggleSidebar};
use crate::app::menus::{OpenAddAccount, OpenReportProblem};
use crate::keyboard::{
    ArchiveMail, DeleteMail, Dictate, EscapeCascade, ForwardMail, GoCalendar, GoFerris, GoInbox,
    GoTasks, GoWaiting, NewCompose, OpenHelp, OpenOverrideMenu, OpenPalette, OpenSettings, Overlay,
    PickTemplate, ReplyAllMail, ReplyMail, SelectAllText, TextSizeDown, TextSizeReset, TextSizeUp,
    ToggleFerrisBar, UndoAction,
};
use crate::settings_ui::SettingsBack;
use crate::theme::Mode;

pub(super) fn with_actions(root: Div, cx: &mut Context<Shell>) -> Div {
    root.on_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, window, cx| {
        this.navigate(event, window, cx);
    }))
    .on_action(
        cx.listener(|this, _: &crate::keyboard::ToggleNeedsYou, _, cx| {
            this.set_view(ShellView::Inbox, cx);
            this.inbox_list.update(cx, |list, cx| {
                list.mbox = crate::lists::Mbox::Inbox;
                list.needs_you_only = !list.needs_you_only;
                cx.notify();
            });
            this.load_mailbox(cx);
        }),
    )
    .on_action(
        cx.listener(|this, clicked: &crate::reader::MailLinkClicked, _, cx| {
            this.follow_mail_link(&clicked.0, cx);
        }),
    )
    .on_action(cx.listener(|this, _: &ToggleSidebar, _, cx| {
        let open = !this.state.read(cx).sidebar_open;
        this.show_sidebar(open, cx);
        this.persist_setting("ui.sidebarOpen", if open { "1" } else { "0" }, cx);
    }))
    .on_action(cx.listener(|this, _: &NextTheme, _, cx| {
        this.settings.update(cx, |settings, cx| {
            settings.state.theme = settings.state.theme.next();
            cx.notify();
        });
    }))
    .on_action(cx.listener(|this, _: &ToggleMode, _, cx| {
        this.settings.update(cx, |settings, cx| {
            settings.state.color_mode = match settings.state.resolved_mode() {
                Mode::Dark => crate::settings_ui::ColorMode::Light,
                Mode::Light => crate::settings_ui::ColorMode::Dark,
            };
            cx.notify();
        });
    }))
    .on_action(cx.listener(|this, _: &OpenPalette, window, cx| {
        let commands = this.palette_commands(cx);
        this.palette
            .update(cx, |palette, cx| palette.open(commands, window, cx));
        this.show_overlay(Some(Overlay::Palette), cx);
    }))
    .on_action(cx.listener(|this, _: &OpenHelp, window, cx| {
        this.show_overlay(Some(Overlay::Help), cx);
        if let Some(focus) = this.help.read(cx).focus_handle() {
            window.focus(&focus, cx);
        }
    }))
    .on_action(cx.listener(|this, _: &OpenOverrideMenu, window, cx| {
        let subject = this
            .inbox_list
            .read(cx)
            .rows
            .iter()
            .find(|row| Some(&row.thread_key) == this.inbox_list.read(cx).selected_key.as_ref())
            .map(|row| row.subject.clone())
            .unwrap_or_default();
        let focus = this.override_menu.update(cx, |menu, cx| {
            menu.subject = subject;
            menu.selected = 0;
            menu.applied = None;
            cx.notify();
            menu.focus_handle()
        });
        if let Some(focus) = focus {
            window.focus(&focus, cx);
        }
        this.show_overlay(Some(Overlay::OverrideMenu), cx);
    }))
    .on_action(cx.listener(|this, _: &OpenAddAccount, window, cx| {
        let focus = this.add_account.update(cx, |dialog, cx| {
            dialog.open(cx);
            dialog.focus_handle()
        });
        window.focus(&focus, cx);
    }))
    .on_action(cx.listener(|this, _: &OpenReportProblem, window, cx| {
        let focus = this.report_problem.update(cx, |dialog, cx| {
            dialog.open(cx);
            dialog.focus_handle()
        });
        window.focus(&focus, cx);
    }))
    .on_action(cx.listener(|this, _: &OpenSettings, _, cx| {
        this.set_view(ShellView::Settings, cx);
    }))
    .on_action(
        cx.listener(|this, _: &crate::chrome::top_bar::OpenAiSettings, _, cx| {
            // The AI status pill opens Ferris settings.
            this.open_settings_page(crate::settings_ui::rows::SettingsPageId::Ferris, cx);
        }),
    )
    .on_action(cx.listener(|this, _: &SettingsBack, _, cx| {
        this.set_view(ShellView::Inbox, cx);
    }))
    .on_action(cx.listener(|this, _: &NewCompose, _, cx| {
        this.new_compose(cx);
    }))
    .on_action(cx.listener(|this, _: &ReplyMail, _, cx| {
        this.open_inline_reply(crate::composer::ReplyMode::Reply, cx);
    }))
    .on_action(cx.listener(|this, _: &ReplyAllMail, _, cx| {
        this.open_inline_reply(crate::composer::ReplyMode::ReplyAll, cx);
    }))
    .on_action(cx.listener(|this, _: &ToggleFerrisBar, _, cx| {
        this.focus_ferris_note(cx);
    }))
    .on_action(cx.listener(|this, _: &Dictate, _, cx| {
        this.dictate_mail(cx);
    }))
    .on_action(cx.listener(|this, _: &PickTemplate, _, cx| {
        this.pick_template(cx);
    }))
    .on_action(cx.listener(|this, _: &ForwardMail, _, cx| {
        this.forward_thread(cx);
    }))
    .on_action(cx.listener(|this, _: &ArchiveMail, _, cx| {
        this.archive_threads(&this.inbox_targets(cx), cx);
    }))
    .on_action(cx.listener(|this, _: &DeleteMail, _, cx| {
        this.delete_threads(&this.inbox_targets(cx), cx);
    }))
    // A text field takes this first when it has the focus.
    .on_action(cx.listener(|this, _: &SelectAllText, _, cx| {
        if this.view(cx) == ShellView::Inbox && !this.overlay_active(cx) {
            this.inbox_list.update(cx, |list, cx| list.group_all(cx));
        } else {
            cx.propagate();
        }
    }))
    .on_action(cx.listener(|this, _: &UndoAction, _, cx| {
        if this.view(cx) == ShellView::Inbox && !this.overlay_active(cx) {
            this.undo_last(cx);
        } else {
            cx.propagate();
        }
    }))
    .on_action(cx.listener(|this, _: &GoInbox, _, cx| {
        this.inbox_list.update(cx, |list, _| {
            list.account_filter.filter = None;
            list.needs_you_only = false;
        });
        this.show_mailbox(crate::lists::Mbox::Inbox, cx);
    }))
    .on_action(cx.listener(|this, _: &GoWaiting, _, cx| {
        this.set_view(ShellView::Waiting, cx);
    }))
    .on_action(cx.listener(|this, _: &GoTasks, _, cx| {
        this.set_view(ShellView::Tasks, cx);
    }))
    .on_action(cx.listener(|this, _: &GoCalendar, _, cx| {
        this.set_view(ShellView::Calendar, cx);
    }))
    .on_action(cx.listener(|this, _: &GoFerris, _, cx| {
        this.set_view(ShellView::Ferris, cx);
    }))
    .on_action(cx.listener(|this, _: &EscapeCascade, _, cx| {
        this.escape(cx);
    }))
    .on_action(cx.listener(|this, _: &TextSizeUp, _, cx| {
        this.change(cx, |state| {
            state.text_scale = (state.text_scale + 0.1).min(2.)
        });
    }))
    .on_action(cx.listener(|this, _: &TextSizeDown, _, cx| {
        this.change(cx, |state| {
            state.text_scale = (state.text_scale - 0.1).max(0.8)
        });
    }))
    .on_action(cx.listener(|this, _: &TextSizeReset, _, cx| {
        this.change(cx, |state| state.text_scale = 1.);
    }))
    .on_mouse_move(cx.listener(|this, event: &gpui::MouseMoveEvent, _, cx| {
        this.move_drag(event.position.x.into(), cx);
    }))
    .on_mouse_up(
        gpui::MouseButton::Left,
        cx.listener(|this, _: &gpui::MouseUpEvent, _, cx| {
            this.end_drag(cx);
        }),
    )
    .on_mouse_up_out(
        gpui::MouseButton::Left,
        cx.listener(|this, _: &gpui::MouseUpEvent, _, cx| {
            // Releasing the pointer outside the window still ends the drag.
            this.end_drag(cx);
        }),
    )
}
