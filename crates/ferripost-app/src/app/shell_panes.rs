//! The pane and overlay rendering of the interactive [`Shell`] (kept in a
//! focused submodule so `shell.rs` stays scannable): the responsive
//! three-pane layout driven by `chrome::pane_frame::layout_panes`
//! (auto-collapse, pinned columns, pane strips, drag resize handles with
//! double-click/arrow-key/Enter collapse and a visible collapse button), the
//! per-view left and center pane switching, Ferris rail with the agenda
//! rendered INSIDE it, and the global overlays (paper palette, help,
//! override menu, add-account and report-problem dialogs, update banner, the
//! bottom-center toast host).

use gpui::{AnyElement, Context, FocusHandle, Window, div, prelude::*, px, rgb};

use crate::chrome::pane_frame::pane_collapse_button;
use crate::chrome::{
    PaneId, PaneInput, PaneSide, SIDEBAR_COLLAPSED, SIDEBAR_OPEN, layout_panes, pane_resize_handle,
    pane_strip,
};
use crate::composer::ComposerEnv;
use crate::reader::ReaderEnv;
use crate::shell::{CENTER, Shell, ShellView};
use crate::theme::{Palette, Theme};

impl Shell {
    /// Keep view identity, focus, selection and unsaved content during repaints.
    pub(crate) fn refresh_envs(&mut self, cx: &mut Context<Self>) {
        let (theme, mode, language) = {
            let state = self.state.read(cx);
            (state.theme, state.mode, state.language)
        };
        let env = ComposerEnv::new(theme, mode, language);
        let reader_env = ReaderEnv::new(theme, mode, language);
        macro_rules! repaint {
            ($($field:ident),+) => { $(self.$field.update(cx, |view, cx| {
                view.theme = theme;
                view.mode = mode;
                view.lang = language;
                cx.notify();
            });)+ };
        }
        repaint!(
            top_bar,
            sidebar,
            command_bar,
            inbox_list,
            waiting_list,
            tasks_list,
            palette,
            help,
            override_menu
        );
        macro_rules! apply_env {
            ($env:ident, $($field:ident),+) => { $(self.$field.update(cx, |view, cx| {
                view.env = $env.clone();
                cx.notify();
            });)+ };
        }
        apply_env!(
            reader_env,
            email_sheet,
            waiting_sheet,
            task_sheet,
            calendar_sidebar,
            ferris_rail,
            rail_agenda
        );
        apply_env!(
            env,
            ferris_view,
            ferris_conversations,
            onboarding,
            add_account,
            report_problem,
            update_banner
        );
        self.calendar_sheet
            .update(cx, |sheet, cx| sheet.apply_env(reader_env, cx));
        self.compose_sheet
            .update(cx, |sheet, cx| sheet.apply_env(env, cx));
        let selected = self.inbox_list.read(cx).selected_key.clone();
        if let Some(key) = selected {
            self.open_thread(key, cx);
        }
        self.sync_overlay_active(cx);
        cx.notify();
    }
}

/// Renders the sidebar + three-pane body for the current view.
pub(crate) fn render_panes(
    shell: &mut Shell,
    window: &mut Window,
    cx: &mut Context<Shell>,
    palette: &'static Palette,
) -> AnyElement {
    // Reconcile the shell's agenda entity into the rail's interior slot
    // (a no-op unless app/calendar.rs's loader replaced the entity).
    shell.sync_rail_agenda(cx);
    let (
        view,
        sidebar_open,
        list_open,
        list_width,
        rail_open,
        rail_width,
        theme,
        pinned,
        list_focus,
        rail_focus,
    ) = {
        let state = shell.state.read(cx);
        (
            state.view,
            state.sidebar_open,
            state.list_open,
            state.list_width,
            state.rail_open(),
            state.rail_width,
            state.theme,
            state.pinned_panes.clone(),
            shell.list_handle_focus.clone(),
            shell.rail_handle_focus.clone(),
        )
    };
    let sidebar_width = if sidebar_open {
        SIDEBAR_OPEN
    } else {
        SIDEBAR_COLLAPSED
    };
    let available = f32::from(window.viewport_size().width) - sidebar_width;
    let layout = layout_panes(
        &[
            PaneInput {
                id: PaneId::List,
                open: list_open,
                width: list_width,
            },
            PaneInput {
                id: PaneId::Rail,
                open: rail_open,
                width: rail_width,
            },
        ],
        available,
        &pinned,
    );

    if view == ShellView::Inbox {
        let list_used = if layout.list.visible {
            layout.list.width
        } else {
            crate::chrome::STRIP_WIDTH
        };
        let rail_used = if layout.rail.visible {
            layout.rail.width
        } else {
            crate::chrome::STRIP_WIDTH
        };
        let center_w = (available - list_used - rail_used).max(CENTER);
        shell.command_bar.update(cx, |bar, _| {
            bar.width = center_w;
        });
    }

    let sidebar = div()
        .debug_selector(|| "sidebar".into())
        .flex_none()
        .w(px(sidebar_width))
        .h_full()
        .bg(rgb(palette.sidebar()))
        .border_r_1()
        .border_color(rgb(palette.border))
        .child(shell.sidebar.clone());

    let list_column = pane_column(
        cx,
        palette,
        theme,
        PaneId::List,
        &list_focus,
        "list",
        layout.list.visible,
        layout.list.width,
        layout.list.auto_collapsed,
        "List",
        left_pane(shell, view, palette),
        PaneSide::Left,
    );

    let center = div()
        .debug_selector(|| "center".into())
        .flex_1()
        .min_w(px(CENTER))
        .h_full()
        .flex()
        .flex_col()
        .bg(rgb(palette.content))
        .child(center_pane(shell, view));

    // The rail column holds ONLY FerrisRail — the agenda renders inside the
    // rail (between Tasks and Waiting), so it can no longer be pushed off
    // the bottom by the rail's full height.
    let rail = div()
        .flex_1()
        .min_w_0()
        .overflow_hidden()
        .flex()
        .flex_col()
        .h_full()
        .child(shell.ferris_rail.clone())
        .into_any_element();
    let rail_column = pane_column(
        cx,
        palette,
        theme,
        PaneId::Rail,
        &rail_focus,
        "rail",
        layout.rail.visible,
        layout.rail.width,
        layout.rail.auto_collapsed,
        "Ferris",
        rail,
        PaneSide::Right,
    );

    div()
        .flex()
        .flex_1()
        .min_h_0()
        .child(sidebar)
        .child(list_column)
        .child(center)
        .child(rail_column)
        .into_any_element()
}

/// The left pane switches by view: the mail lists, the calendar sidebar or
/// Ferris conversations.
fn left_pane(shell: &Shell, view: ShellView, palette: &Palette) -> AnyElement {
    let content: AnyElement = match view {
        ShellView::Inbox | ShellView::Compose | ShellView::Settings => {
            shell.inbox_list.clone().into_any_element()
        }
        ShellView::Waiting => shell.waiting_list.clone().into_any_element(),
        ShellView::Tasks => shell.tasks_list.clone().into_any_element(),
        ShellView::Calendar => shell.calendar_sidebar.clone().into_any_element(),
        ShellView::Ferris => shell.ferris_conversations.clone().into_any_element(),
    };
    div()
        .debug_selector(|| "list".into())
        .size_full()
        .flex()
        .flex_col()
        .min_h_0()
        .min_w_0()
        .bg(rgb(palette.pane))
        .border_r_1()
        .border_color(rgb(palette.border))
        .child(content)
        .into_any_element()
}

/// The center pane switches by view: command bar + email sheet, the waiting
/// and task sheets, the composer, the calendar sheet or Ferris.
fn center_pane(shell: &Shell, view: ShellView) -> AnyElement {
    match view {
        ShellView::Inbox => div()
            .size_full()
            .flex()
            .flex_col()
            .child(shell.command_bar.clone())
            .child(shell.email_sheet.clone())
            .into_any_element(),
        ShellView::Waiting => shell.waiting_sheet.clone().into_any_element(),
        ShellView::Tasks => shell.task_sheet.clone().into_any_element(),
        ShellView::Compose => shell.compose_sheet.clone().into_any_element(),
        ShellView::Calendar => shell.calendar_sheet.clone().into_any_element(),
        ShellView::Ferris => shell.ferris_view.clone().into_any_element(),
        ShellView::Settings => div().into_any_element(),
    }
}

/// One responsive column: the full pane while visible, the collapsed strip
/// otherwise, with the drag resize handle on its inner edge. The handle
/// takes focus on click: double-click or Enter collapses, the arrow keys
/// step the width. A visible collapse button sits on the
/// column's inner edge.
#[allow(clippy::too_many_arguments)]
fn pane_column(
    cx: &mut Context<Shell>,
    palette: &'static Palette,
    theme: Theme,
    id: PaneId,
    focus: &FocusHandle,
    name: &'static str,
    visible: bool,
    width: f32,
    auto_collapsed: bool,
    label: &str,
    content: AnyElement,
    side: PaneSide,
) -> AnyElement {
    if !visible {
        let strip = div()
            .id(if id == PaneId::List {
                "pane-strip-list"
            } else {
                "pane-strip-rail"
            })
            .debug_selector(move || {
                if id == PaneId::List {
                    "pane-strip-list".into()
                } else {
                    "pane-strip-rail".into()
                }
            })
            .on_click(cx.listener(move |this, _, _, cx| this.expand_pane(id, cx)))
            .child(pane_strip(side, label, auto_collapsed, theme, palette));
        return div().flex_none().h_full().child(strip).into_any_element();
    }
    let focus = focus.clone();
    let handle = div()
        .id(if id == PaneId::List {
            "pane-handle-list"
        } else {
            "pane-handle-rail"
        })
        .track_focus(&focus)
        .on_mouse_down(
            gpui::MouseButton::Left,
            cx.listener(move |this, event: &gpui::MouseDownEvent, window, cx| {
                if event.click_count >= 2 {
                    // Double-click collapses the column (`onDoubleClick`).
                    this.collapse_pane(id, cx);
                    return;
                }
                window.focus(&focus);
                this.begin_drag(id, side, event.position.x.into(), cx);
            }),
        )
        .on_key_down(cx.listener(move |this, event: &gpui::KeyDownEvent, _, cx| {
            this.pane_handle_key(id, side, event, cx);
        }))
        .child(pane_resize_handle(side, palette));
    let collapse = pane_collapse_button(
        side,
        name,
        theme,
        palette,
        cx.listener(move |this, _, _, cx| this.collapse_pane(id, cx)),
    );
    div()
        .relative()
        .flex_none()
        .w(px(width))
        .h_full()
        .flex()
        .when(side == PaneSide::Right, |el| el.flex_row_reverse())
        .child(content)
        .child(handle)
        .child(collapse)
        .into_any_element()
}

/// The global overlays, topmost last: palette, help, override menu, the
/// modal dialogs (only while open — they render a full-window scrim), the
/// update banner and the current toast.
pub(crate) fn render_overlays(
    shell: &Shell,
    cx: &mut Context<Shell>,
    palette: &'static Palette,
) -> Vec<AnyElement> {
    let (palette_open, help_open, override_menu_open) = {
        let state = shell.state.read(cx);
        (
            state.palette_open,
            state.help_open,
            state.override_menu_open,
        )
    };
    let mut overlays: Vec<AnyElement> = Vec::new();
    if palette_open {
        overlays.push(
            div()
                .debug_selector(|| "palette-overlay".into())
                .absolute()
                .size_full()
                .child(shell.palette.clone())
                .into_any_element(),
        );
    }
    if help_open {
        overlays.push(
            div()
                .debug_selector(|| "help-overlay".into())
                .absolute()
                .size_full()
                .child(shell.help.clone())
                .into_any_element(),
        );
    }
    if override_menu_open {
        overlays.push(
            div()
                .debug_selector(|| "override-menu-overlay".into())
                .absolute()
                .size_full()
                .child(shell.override_menu.clone())
                .into_any_element(),
        );
    }
    if shell.add_account.read(cx).is_open() {
        overlays.push(
            div()
                .debug_selector(|| "add-account-overlay".into())
                .absolute()
                .size_full()
                .child(shell.add_account.clone())
                .into_any_element(),
        );
    }
    if shell.report_problem.read(cx).is_open() {
        overlays.push(
            div()
                .debug_selector(|| "report-problem-overlay".into())
                .absolute()
                .size_full()
                .child(shell.report_problem.clone())
                .into_any_element(),
        );
    }
    overlays.push(shell.update_banner.clone().into_any_element());

    // The one toast host, bottom-center (`ToastHost`): the undo-send
    // countdown lives in the queue as a `ToastKind::Countdown` toast with
    // "Send now" / "Undo" and live seconds — the old standalone bottom-right
    // pill is gone. The ticker (rail_wire) expires toasts and keeps the
    // countdown seconds fresh; the buttons run through the shell.
    let (theme, lang) = {
        let state = shell.state.read(cx);
        (state.theme, state.language)
    };
    let now = chrono::Local::now().timestamp_millis();
    let weak = cx.weak_entity();
    let handlers = crate::chrome::toast::ToastHandlers {
        on_primary: Some(std::rc::Rc::new({
            let weak = weak.clone();
            move |_, cx: &mut gpui::App| {
                let _ = weak.update(cx, |shell, cx| shell.toast_primary(cx));
            }
        })),
        on_secondary: Some(std::rc::Rc::new({
            let weak = weak.clone();
            move |_, cx: &mut gpui::App| {
                let _ = weak.update(cx, |shell, cx| shell.toast_secondary(cx));
            }
        })),
        on_dismiss: Some(std::rc::Rc::new(move |_, cx: &mut gpui::App| {
            let _ = weak.update(cx, |shell, cx| shell.toast_dismiss(cx));
        })),
    };
    if let Some(host) =
        crate::chrome::toast::toast_host(&shell.toasts, now, theme, palette, lang, &handlers)
    {
        overlays.push(host);
    }
    overlays
}
