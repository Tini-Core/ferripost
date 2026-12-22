//! The pane and overlay rendering of the interactive [`Shell`] (kept in a
//! focused submodule so `shell.rs` stays scannable): the responsive
//! three-pane layout driven by `chrome::pane_frame::layout_panes`
//! (auto-collapse, pinned columns, pane strips, drag resize handles with
//! double-click/arrow-key/Enter collapse and a visible collapse button), the
//! per-view left and center pane switching, Ferris rail with the agenda
//! rendered INSIDE it, and the global overlays (paper palette, help,
//! override menu, add-account and report-problem dialogs, update banner, the
//! bottom-center toast host).

use ferripost_core::Language;
use ferripost_core::i18n::{StringKey, fmt, t};
use gpui::{AnyElement, Context, FocusHandle, SharedString, Window, div, prelude::*, px, rgb};

use crate::chrome::pane_frame::{COLLAPSE_WIDTH, HANDLE_WIDTH, pane_collapse_button};
use crate::chrome::sidebar::tooltip_for;
use crate::chrome::{
    PaneId, PaneInput, PaneSide, SIDEBAR_COLLAPSED, SIDEBAR_OPEN, layout_panes, pane_resize_handle,
    pane_strip,
};
use crate::composer::ComposerEnv;
use crate::lists::{ListPaneKind, key_hints_footer};
use crate::reader::ReaderEnv;
use crate::shell::{CENTER, Shell, ShellView};
use crate::theme::Palette;
use crate::ui_kit::Look;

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

    let look = Look::new(theme, palette);
    let language = shell.state.read(cx).language;
    let strip_label = |key| t(language, key);

    let list = if layout.list.visible {
        div()
            .flex_none()
            .w(px(layout.list.width))
            .h_full()
            .child(left_pane(
                shell,
                view,
                look,
                language,
                shell.inbox_list.read(cx).single_keys,
            ))
            .into_any_element()
    } else {
        collapsed_pane(
            cx,
            look,
            language,
            PaneId::List,
            strip_label(pane_name(PaneId::List)),
            layout.list.auto_collapsed,
        )
    };
    let center = div()
        .debug_selector(|| "center".into())
        .flex_1()
        .min_w(px(CENTER))
        .h_full()
        .flex()
        .flex_col()
        .bg(rgb(palette.content))
        .child(center_pane(shell, view));
    let rail = if layout.rail.visible {
        div()
            .flex_none()
            .w(px(layout.rail.width))
            .h_full()
            .overflow_hidden()
            .border_l_1()
            .border_color(rgb(palette.border))
            .bg(rgb(palette.pane))
            .child(shell.ferris_rail.clone())
            .into_any_element()
    } else {
        collapsed_pane(
            cx,
            look,
            language,
            PaneId::Rail,
            strip_label(pane_name(PaneId::Rail)),
            layout.rail.auto_collapsed,
        )
    };

    div()
        .flex()
        .flex_1()
        .min_h_0()
        .child(shell.sidebar.clone())
        .child(
            div()
                .relative()
                .flex_1()
                .min_w_0()
                .h_full()
                .flex()
                .overflow_hidden()
                .rounded_tl(look.card())
                .border_t_1()
                .border_l_1()
                .border_color(rgb(palette.border))
                .bg(rgb(palette.content))
                .child(list)
                .child(center)
                .child(rail)
                // The grips lie over both neighbours, so they come last.
                .when(layout.list.visible, |el| {
                    el.children(pane_edge(
                        cx,
                        look,
                        language,
                        PaneId::List,
                        PaneSide::Left,
                        &list_focus,
                        layout.list.width,
                    ))
                })
                .when(layout.rail.visible, |el| {
                    el.children(pane_edge(
                        cx,
                        look,
                        language,
                        PaneId::Rail,
                        PaneSide::Right,
                        &rail_focus,
                        layout.rail.width,
                    ))
                }),
        )
        .into_any_element()
}

/// The left pane switches by view: the mail lists, the calendar sidebar or
/// Ferris conversations.
fn left_pane(
    shell: &Shell,
    view: ShellView,
    look: Look,
    language: Language,
    single_keys: bool,
) -> AnyElement {
    let palette = look.palette;
    let (content, kind): (AnyElement, _) = match view {
        ShellView::Inbox | ShellView::Compose | ShellView::Settings => (
            shell.inbox_list.clone().into_any_element(),
            ListPaneKind::Inbox,
        ),
        ShellView::Waiting => (
            shell.waiting_list.clone().into_any_element(),
            ListPaneKind::Waiting,
        ),
        ShellView::Tasks => (
            shell.tasks_list.clone().into_any_element(),
            ListPaneKind::Tasks,
        ),
        ShellView::Calendar => (
            shell.calendar_sidebar.clone().into_any_element(),
            ListPaneKind::Calendar,
        ),
        ShellView::Ferris => (
            shell.ferris_conversations.clone().into_any_element(),
            ListPaneKind::Chat,
        ),
    };
    div()
        .debug_selector(|| "list".into())
        .size_full()
        .flex()
        .flex_col()
        .min_h_0()
        .min_w_0()
        .rounded_tl(look.card())
        .bg(rgb(palette.pane))
        .border_r_1()
        .border_color(rgb(palette.border))
        .child(div().flex().flex_col().flex_1().min_h_0().child(content))
        .child(key_hints_footer(kind, single_keys, language, palette))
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

/// What a column is called in tooltips and on its strip.
fn pane_name(id: PaneId) -> StringKey {
    match id {
        PaneId::List => StringKey::PaneList,
        PaneId::Rail => StringKey::ClassicFerris,
    }
}

/// A folded column. One click opens it again.
fn collapsed_pane(
    cx: &mut Context<Shell>,
    look: Look,
    language: Language,
    id: PaneId,
    label: &str,
    squeezed: bool,
) -> AnyElement {
    let (name, side) = match id {
        PaneId::List => ("pane-strip-list", PaneSide::Left),
        PaneId::Rail => ("pane-strip-rail", PaneSide::Right),
    };
    let tip = if squeezed {
        t(language, StringKey::PaneAutoCollapsedTip).to_owned()
    } else {
        fmt(language, StringKey::PaneExpandAria, &[("name", label)])
    };
    div()
        .id(name)
        .debug_selector(move || name.into())
        .flex_none()
        .h_full()
        .tooltip(tooltip_for(tip, None, language))
        .on_click(cx.listener(move |this, _, _, cx| this.expand_pane(id, cx)))
        .child(pane_strip(side, label, look.palette))
        .into_any_element()
}

/// The grip and the fold tab on the inner edge of an open column. The grip
/// takes focus on click: double-click or Enter folds the column, the arrow
/// keys change its width.
fn pane_edge(
    cx: &mut Context<Shell>,
    look: Look,
    language: Language,
    id: PaneId,
    side: PaneSide,
    focus: &FocusHandle,
    width: f32,
) -> [AnyElement; 2] {
    let name = match id {
        PaneId::List => "list",
        PaneId::Rail => "rail",
    };
    let at_edge = |el: gpui::Div, size: f32| match side {
        PaneSide::Left => el.left(px(width - size / 2.)),
        PaneSide::Right => el.right(px(width - size / 2.)),
    };
    let clicked = focus.clone();
    let handle = at_edge(div().absolute().top_0().bottom_0(), HANDLE_WIDTH).child(
        div()
            .id(SharedString::from(format!("pane-handle-{name}")))
            .h_full()
            .track_focus(focus)
            .on_mouse_down(
                gpui::MouseButton::Left,
                cx.listener(move |this, event: &gpui::MouseDownEvent, window, cx| {
                    if event.click_count >= 2 {
                        this.collapse_pane(id, cx);
                        return;
                    }
                    window.focus(&clicked);
                    this.begin_drag(id, side, event.position.x.into(), cx);
                }),
            )
            .on_key_down(cx.listener(move |this, event: &gpui::KeyDownEvent, _, cx| {
                this.pane_handle_key(id, side, event, cx);
            }))
            .tooltip(tooltip_for(
                t(language, StringKey::PaneResizeTip).to_owned(),
                None,
                language,
            ))
            .child(pane_resize_handle(look.palette)),
    );
    let collapse = at_edge(
        div().absolute().top(gpui::relative(0.5)).mt(px(-20.)),
        COLLAPSE_WIDTH,
    )
    .child(pane_collapse_button(
        side,
        name,
        fmt(
            language,
            StringKey::PaneCollapseAria,
            &[("name", t(language, pane_name(id)))],
        ),
        look,
        language,
        cx.listener(move |this, _, _, cx| this.collapse_pane(id, cx)),
    ));
    [handle.into_any_element(), collapse.into_any_element()]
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
