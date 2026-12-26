//! Shared toast queue and presentation.
//!
//! Exactly one toast is visible; the priority order is
//! Countdown (3) > Error (2) > Action (1) > Info (0). The queue logic works
//! with a passed-in clock and is thus unit-testable without timers; the host
//! renders the current toast as a single bottom-center ink bar with a
//! countdown progress rail, ferris eyes for model-origin text, and
//! primary/secondary/dismiss buttons.

use crate::corners::Corners as _;
use crate::one_line::one_line;
use crate::type_scale::TypeScale as _;
use std::rc::Rc;

use gpui::{
    AnyElement, App, ElementId, IntoElement, SharedString, Window, div, prelude::*, px, relative,
    rgb,
};

use crate::theme::Palette;

/// The four toast variants (`ToastKind`).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ToastKind {
    Info,
    Action,
    Countdown,
    Error,
}

/// The display priority: countdown > error > action > info.
pub fn priority(kind: ToastKind) -> u8 {
    match kind {
        ToastKind::Countdown => 3,
        ToastKind::Error => 2,
        ToastKind::Action => 1,
        ToastKind::Info => 0,
    }
}

/// What a button on the toast does. Mails are named by their outbox id.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ToastCommand {
    /// Takes back the last archive, delete or snooze.
    UndoRemoval,
    UndoSend(i64),
    SendNow(i64),
    /// Takes back an answer to an invitation, named by its id.
    UndoAnswer(i64),
    /// Opens the draft of a mail that could not be sent.
    OpenFailed(i64),
    /// Brings back the new mail that made room for another one.
    BringBackDraft,
    /// Brings back the draft that was discarded last.
    UndoDiscard,
    /// Opens the suspicious link the user was warned about.
    OpenLink,
    ReportProblem,
    /// Opens the settings page of the mail accounts.
    OpenAccounts,
}

/// A button on the toast. The key chip acts identically to the button.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ToastAction {
    pub label: String,
    pub kbd: Option<String>,
    pub command: ToastCommand,
}

/// The undo-send countdown: runs until `until_ms`, shows `text_template`
/// (with `{n}` for the remaining seconds) and swaps to `done_text` at the end.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Countdown {
    pub until_ms: i64,
    pub text_template: String,
    pub done_text: String,
}

impl Countdown {
    /// The live text with the remaining seconds filled in.
    pub fn text_for(&self, seconds_left: i64) -> String {
        self.text_template.replace("{n}", &seconds_left.to_string())
    }
}

/// One toast (`Toast`). Times are milliseconds on the caller's clock.
#[derive(Clone, Debug, PartialEq)]
pub struct Toast {
    pub id: u64,
    pub kind: ToastKind,
    pub text: String,
    pub action: Option<ToastAction>,
    /// Second, quieter button before the action (countdown: "Send now").
    pub secondary: Option<ToastAction>,
    /// Text comes from Ferris (model) — the bar shows eyes instead of a square.
    pub ferris: bool,
    /// Show the dismiss button; the toast then lives until clicked.
    pub dismiss: bool,
    pub created_at_ms: i64,
    /// Display duration for infos; materialized into `expires_at_ms` when shown.
    pub duration_ms: Option<i64>,
    /// Absolute expiry: for action the end of the offer, for info the end of display.
    pub expires_at_ms: Option<i64>,
    pub countdown: Option<Countdown>,
}

impl Toast {
    /// A plain info toast.
    pub fn info(id: u64, text: impl Into<String>, created_at_ms: i64) -> Self {
        Self {
            id,
            kind: ToastKind::Info,
            text: text.into(),
            action: None,
            secondary: None,
            ferris: false,
            dismiss: false,
            created_at_ms,
            duration_ms: None,
            expires_at_ms: None,
            countdown: None,
        }
    }
}

/// Display duration of an info toast (the old PaperToast timing).
pub const INFO_TOAST_MS: i64 = 3600;
/// Longer errors take several lines.
const ONE_LINE_CHARS: usize = 60;
/// Displaced infos only come back as long as they are younger than 8 s.
pub const RESHOW_FRESH_MS: i64 = 8000;

/// May a waiting toast (still) be shown? (`toastAlive`)
pub fn toast_alive(toast: &Toast, now: i64) -> bool {
    if toast.kind == ToastKind::Error || toast.dismiss {
        return true;
    }
    if toast.kind == ToastKind::Countdown {
        return true;
    }
    if toast.kind == ToastKind::Action {
        // Action lives exactly as long as its offer (absolute window).
        return toast.expires_at_ms.is_none_or(|expires| now < expires);
    }
    now - toast.created_at_ms < RESHOW_FRESH_MS
}

/// Countdown → its done info text: same id, the action expires with the
/// window (`swapToDone`).
pub fn swap_to_done(toast: &Toast, now: i64) -> Toast {
    Toast {
        id: toast.id,
        kind: ToastKind::Info,
        text: toast
            .countdown
            .as_ref()
            .map_or_else(|| toast.text.clone(), |cd| cd.done_text.clone()),
        action: None,
        secondary: None,
        ferris: false,
        dismiss: false,
        created_at_ms: now,
        duration_ms: None,
        expires_at_ms: Some(now + INFO_TOAST_MS),
        countdown: None,
    }
}

/// Concretize when showing: infos get their expiry date (fresh, even after
/// displacement), an already expired countdown gets its done text.
fn materialize(toast: &Toast, now: i64) -> Toast {
    if let Some(cd) = &toast.countdown
        && now >= cd.until_ms
    {
        return swap_to_done(toast, now);
    }
    if toast.kind == ToastKind::Info && !toast.dismiss {
        let mut toast = toast.clone();
        toast.expires_at_ms = Some(now + toast.duration_ms.unwrap_or(INFO_TOAST_MS));
        return toast;
    }
    toast.clone()
}

/// The queue state: the visible toast and the waiting ones (`ToastQueueState`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ToastQueue {
    pub current: Option<Toast>,
    pub queue: Vec<Toast>,
    given_ids: u64,
}

/// Lower ids belong to toasts that replace themselves.
const FIRST_FREE_ID: u64 = 101;

impl ToastQueue {
    /// An id for a new toast.
    pub fn next_id(&mut self) -> u64 {
        self.given_ids += 1;
        FIRST_FREE_ID + self.given_ids - 1
    }

    /// New toast: displaces equal or lower rank, otherwise queues at the back
    /// (`pushToast`). It takes the place of an older one with the same id.
    pub fn push(&mut self, toast: Toast, now: i64) {
        self.queue.retain(|waiting| waiting.id != toast.id);
        if self
            .current
            .as_ref()
            .is_some_and(|shown| shown.id == toast.id)
        {
            self.advance(now);
        }
        let Some(current) = self.current.take() else {
            self.current = Some(materialize(&toast, now));
            return;
        };
        if priority(toast.kind) >= priority(current.kind) {
            // The displaced one waits at the front and may come back while it lives.
            self.current = Some(materialize(&toast, now));
            self.queue.insert(0, current);
        } else {
            self.current = Some(current);
            self.queue.push(toast);
        }
    }

    /// Clear the visible toast and show the best still-living waiting one
    /// (`advanceQueue`). Ties keep the earliest queued toast.
    pub fn advance(&mut self, now: i64) {
        let candidates: Vec<Toast> = self
            .queue
            .drain(..)
            .filter(|toast| toast_alive(toast, now))
            .collect();
        let mut best_index: Option<usize> = None;
        for (index, toast) in candidates.iter().enumerate() {
            let better = best_index
                .is_none_or(|best| priority(toast.kind) > priority(candidates[best].kind));
            if better {
                best_index = Some(index);
            }
        }
        let Some(best_index) = best_index else {
            self.current = None;
            self.queue = Vec::new();
            return;
        };
        let mut candidates = candidates;
        let best = candidates.remove(best_index);
        self.current = Some(materialize(&best, now));
        self.queue = candidates;
    }

    /// Remove specifically — visible or waiting (`dismissToast`).
    pub fn dismiss(&mut self, id: u64, now: i64) {
        if self.current.as_ref().is_some_and(|toast| toast.id == id) {
            self.advance(now);
            return;
        }
        self.queue.retain(|toast| toast.id != id);
    }
}

/// Eyes only for ferris origin — and never on the countdown (the rec dot wins).
pub fn show_ferris_eyes(toast: &Toast) -> bool {
    toast.ferris && toast.countdown.is_none()
}

/// The remaining seconds of a countdown, ceiling like the renderer.
pub fn seconds_left(countdown: &Countdown, now: i64) -> i64 {
    ((countdown.until_ms - now) as f64 / 1000.).ceil().max(0.) as i64
}

/// The drained fraction of the countdown rail (1 = full, 0 = expired).
pub fn remaining_fraction(toast: &Toast, now: i64) -> f32 {
    let Some(cd) = &toast.countdown else {
        return 0.;
    };
    let total = (cd.until_ms - toast.created_at_ms).max(1) as f32;
    ((cd.until_ms - now) as f32 / total).clamp(0., 1.)
}

/// The ink-bar colors (`--ink`/`--on-ink` tokens resolved against the palette).
#[derive(Clone, Copy)]
struct ToastColors {
    ink: gpui::Hsla,
    on_ink: gpui::Hsla,
    on_ink_muted: gpui::Hsla,
    accent: gpui::Hsla,
}

/// One toast button callback (the owner reads the current toast from its
/// queue).
pub type ToastButtonHandler = Rc<dyn Fn(&mut Window, &mut App)>;

/// The host's button callbacks, wired by the owning view (`ToastHost`'s
/// runAction/runSecondary/dismiss). Each receives the window and app context;
/// the owner reads the current toast from its queue.
#[derive(Clone, Default)]
pub struct ToastHandlers {
    /// The primary (action) button — the countdown's "Undo".
    pub on_primary: Option<ToastButtonHandler>,
    /// The quieter secondary button — the countdown's "Send now".
    pub on_secondary: Option<ToastButtonHandler>,
    /// The dismiss button of errors and dismissible toasts.
    pub on_dismiss: Option<ToastButtonHandler>,
}

/// The single bottom-center ink toast host (`ToastHost`). `now` is the
/// caller's clock in ms; button callbacks come from `handlers`.
pub fn toast_host(
    queue: &ToastQueue,
    now: i64,
    palette: &Palette,
    lang: ferripost_core::Language,
    handlers: &ToastHandlers,
) -> Option<AnyElement> {
    let current = queue.current.as_ref()?;
    let colors = ToastColors {
        ink: rgb(palette.text).into(),
        on_ink: rgb(palette.content).into(),
        on_ink_muted: rgb(mix(palette.content, palette.text, 0.72)).into(),
        accent: rgb(palette.accent).into(),
    };
    let is_countdown = current.countdown.is_some();
    let text = match &current.countdown {
        Some(cd) => cd.text_for(seconds_left(cd, now)),
        None => current.text.clone(),
    };
    let show_dismiss = current.kind == ToastKind::Error || current.dismiss;
    let has_buttons = current.action.is_some() || current.secondary.is_some() || show_dismiss;
    let is_error = current.kind == ToastKind::Error;
    // What went wrong has to be readable to the end. Such a text needs a bar
    // of known width, or GPUI breaks it after each letter.
    let wraps = is_error && text.chars().count() > ONE_LINE_CHARS;

    let dot = if show_ferris_eyes(current) {
        // Ferris origin: two accent eyes instead of a square.
        div()
            .flex()
            .flex_none()
            .gap(px(3.))
            .children((0..2).map(|_| {
                div()
                    .w(px(3.))
                    .h(px(3.))
                    .corner_full()
                    .bg(colors.accent)
                    .flex_none()
            }))
            .into_any_element()
    } else {
        div()
            .w(px(7.))
            .h(px(7.))
            .flex_none()
            .bg(colors.accent)
            .when(is_countdown, |el| el.corner_full())
            .into_any_element()
    };

    let mut row = div()
        .flex()
        .items_center()
        .gap(px(10.))
        .min_w_0()
        .px(px(16.))
        .py(px(10.))
        .when(has_buttons, |el| el.pr(px(10.)).py(px(8.)))
        .child(dot)
        .child(
            div()
                .debug_selector(|| "toast-text".into())
                .flex()
                .min_w_0()
                .fs_sm()
                .line_tight()
                .text_color(colors.on_ink)
                .map(|el| {
                    if wraps {
                        el.flex_1().child(div().min_w_0().child(text))
                    } else {
                        el.child(one_line(text))
                    }
                }),
        );

    if let Some(secondary) = &current.secondary {
        row = row.child(toast_button(
            "toast-secondary",
            &secondary.label,
            None,
            true,
            colors,
            is_error,
            handlers.on_secondary.clone(),
        ));
    }
    if let Some(action) = &current.action {
        row = row.child(toast_button(
            "toast-primary",
            &action.label,
            action.kbd.as_deref(),
            false,
            colors,
            is_error,
            handlers.on_primary.clone(),
        ));
    }
    if show_dismiss {
        row = row.child(toast_button(
            "toast-dismiss",
            ferripost_core::i18n::t(lang, ferripost_core::i18n::StringKey::ToastDismiss),
            None,
            true,
            colors,
            is_error,
            handlers.on_dismiss.clone(),
        ));
    }

    let mut bar = div()
        .id("toast-bar")
        .debug_selector(|| "toast-bar".into())
        .flex()
        .flex_col()
        .bg(colors.ink)
        .border_1()
        .border_color(rgb(if is_error {
            palette.accent
        } else {
            palette.border
        }))
        .shadow(crate::ui_kit::drop_shadow(1., 3., 0.08))
        .child(row);

    if current.countdown.is_some() {
        // Countdown rail: remaining time drains as an accent fill.
        let fraction = remaining_fraction(current, now);
        bar = bar.child(
            div()
                .h(px(2.))
                .w_full()
                .bg(colors.on_ink.opacity(0.18))
                .child(div().h(px(2.)).w(relative(fraction)).bg(colors.accent)),
        );
    }

    Some(
        div()
            .id("toast-host")
            .debug_selector(|| "toast-host".into())
            .absolute()
            .bottom(px(26.))
            .left(px(0.))
            .right(px(0.))
            .flex()
            .justify_center()
            .child(
                div()
                    .relative()
                    .max_w(relative(0.7))
                    .when(wraps, |el| el.w(px(640.)))
                    .child(bar)
                    .child(crate::native_cover::notice()),
            )
            .into_any_element(),
    )
}

/// `share` of the first color and the rest of the second.
fn mix(a: u32, b: u32, share: f32) -> u32 {
    [16, 8, 0].into_iter().fold(0, |color, shift| {
        let channel = |c: u32| (c >> shift & 0xff) as f32;
        let mixed = channel(a) * share + channel(b) * (1. - share);
        color | (mixed.round() as u32) << shift
    })
}

/// One toast button; `ghost` is the quieter variant (secondary/dismiss).
/// `id` keeps the element id unique and gives tests a debug selector;
/// `on_click` is the owner's callback for this button.
#[allow(clippy::too_many_arguments)]
fn toast_button(
    id: &'static str,
    label: &str,
    kbd: Option<&str>,
    ghost: bool,
    colors: ToastColors,
    is_error: bool,
    on_click: Option<ToastButtonHandler>,
) -> AnyElement {
    let border = if ghost {
        gpui::transparent_black()
    } else if is_error {
        colors.accent
    } else {
        colors.on_ink_muted
    };
    div()
        .id(ElementId::Name(SharedString::from(id)))
        .debug_selector(move || id.into())
        .flex()
        .items_center()
        .flex_none()
        .border_1()
        .border_color(border)
        .px(px(10.))
        .py(px(5.))
        .when(ghost, |el| el.px(px(4.)))
        .fs_xs()
        .line_tight()
        .font_weight(gpui::FontWeight::MEDIUM)
        .whitespace_nowrap()
        .cursor_pointer()
        .text_color(if ghost {
            colors.on_ink_muted
        } else {
            colors.on_ink
        })
        .hover(|el| {
            if ghost {
                el.text_color(colors.on_ink)
            } else {
                el.bg(colors.on_ink).text_color(colors.ink)
            }
        })
        .on_click(move |_, window, cx| {
            if let Some(callback) = &on_click {
                callback(window, cx);
            }
        })
        .child(label.to_owned())
        .when_some(kbd, |el, kbd| {
            el.child(
                div()
                    .ml_1()
                    .border_1()
                    .border_color(colors.on_ink_muted)
                    .px(px(4.))
                    .fs_xs()
                    .child(kbd.to_owned()),
            )
        })
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn toast(id: u64, kind: ToastKind, created_at_ms: i64) -> Toast {
        Toast {
            id,
            kind,
            text: format!("toast {id}"),
            action: None,
            secondary: None,
            ferris: false,
            dismiss: kind == ToastKind::Error,
            created_at_ms,
            duration_ms: None,
            expires_at_ms: None,
            countdown: None,
        }
    }

    #[test]
    fn priority_order_is_countdown_error_action_info() {
        assert!(priority(ToastKind::Countdown) > priority(ToastKind::Error));
        assert!(priority(ToastKind::Error) > priority(ToastKind::Action));
        assert!(priority(ToastKind::Action) > priority(ToastKind::Info));
    }

    #[test]
    fn higher_priority_displaces_and_waits_at_the_front() {
        let mut queue = ToastQueue::default();
        queue.push(toast(1, ToastKind::Info, 0), 0);
        assert_eq!(queue.current.as_ref().map(|t| t.id), Some(1));

        // Error displaces the info; the info waits at the front.
        queue.push(toast(2, ToastKind::Error, 1000), 1000);
        assert_eq!(queue.current.as_ref().map(|t| t.id), Some(2));
        assert_eq!(queue.queue.len(), 1);
        assert_eq!(queue.queue[0].id, 1);

        // A lower-priority info queues at the back instead of displacing.
        queue.push(toast(3, ToastKind::Info, 2000), 2000);
        assert_eq!(queue.current.as_ref().map(|t| t.id), Some(2));
        assert_eq!(queue.queue.len(), 2);
        assert_eq!(queue.queue[1].id, 3);

        // Countdown preempts the error.
        let mut countdown = toast(4, ToastKind::Countdown, 3000);
        countdown.countdown = Some(Countdown {
            until_ms: 8000,
            text_template: "Sending in {n} s".to_owned(),
            done_text: "Sent".to_owned(),
        });
        countdown.dismiss = false;
        queue.push(countdown, 3000);
        assert_eq!(queue.current.as_ref().map(|t| t.id), Some(4));
        assert_eq!(queue.queue[0].id, 2);
    }

    #[test]
    fn equal_priority_displaces() {
        let mut queue = ToastQueue::default();
        queue.push(toast(1, ToastKind::Info, 0), 0);
        queue.push(toast(2, ToastKind::Info, 100), 100);
        assert_eq!(queue.current.as_ref().map(|t| t.id), Some(2));
        assert_eq!(queue.queue[0].id, 1);
    }

    #[test]
    fn a_toast_replaces_the_one_with_its_id() {
        let mut queue = ToastQueue::default();
        queue.push(toast(1, ToastKind::Info, 0), 0);
        for at in 1..4 {
            queue.push(toast(5, ToastKind::Error, at), at);
        }
        assert_eq!(queue.current.as_ref().map(|t| t.created_at_ms), Some(3));
        assert_eq!(queue.queue.len(), 1);
        queue.dismiss(5, 100);
        assert_eq!(queue.current.as_ref().map(|t| t.id), Some(1));

        // Also while it waits behind something more important.
        queue.push(toast(7, ToastKind::Error, 5), 5);
        queue.push(toast(1, ToastKind::Info, 6), 6);
        assert_eq!(queue.current.as_ref().map(|t| t.id), Some(7));
        assert_eq!(queue.queue.len(), 1);
        assert_eq!(queue.queue[0].created_at_ms, 6);
    }

    #[test]
    fn advance_shows_the_best_living_waiting_toast() {
        let mut queue = ToastQueue::default();
        queue.push(toast(1, ToastKind::Error, 0), 0);
        queue.push(toast(2, ToastKind::Action, 100), 100);
        queue.push(toast(3, ToastKind::Info, 200), 200);
        // Dismissing the error advances to the action (higher rank than info).
        queue.dismiss(1, 1000);
        assert_eq!(queue.current.as_ref().map(|t| t.id), Some(2));
        assert_eq!(queue.queue.len(), 1);

        // A stale displaced info does not come back after 8 s.
        queue.dismiss(2, 20_000);
        assert_eq!(queue.current, None);
        assert!(queue.queue.is_empty());
    }

    #[test]
    fn expired_action_offer_is_not_reshown() {
        let mut action = toast(1, ToastKind::Action, 0);
        action.expires_at_ms = Some(5000);
        assert!(toast_alive(&action, 4999));
        assert!(!toast_alive(&action, 5000));
        // Errors and dismissible toasts live until closed.
        assert!(toast_alive(&toast(2, ToastKind::Error, 0), 100_000));
    }

    #[test]
    fn expired_countdown_materializes_to_its_done_text() {
        let mut queue = ToastQueue::default();
        let mut countdown = toast(1, ToastKind::Countdown, 0);
        countdown.dismiss = false;
        countdown.countdown = Some(Countdown {
            until_ms: 5000,
            text_template: "Sending in {n}".to_owned(),
            done_text: "Sent".to_owned(),
        });
        queue.push(countdown, 0);
        assert_eq!(
            queue.current.as_ref().map(|t| t.kind),
            Some(ToastKind::Countdown)
        );

        // A second push after the window materializes the done text instead.
        let mut late = toast(1, ToastKind::Countdown, 0);
        late.dismiss = false;
        late.countdown = Some(Countdown {
            until_ms: 5000,
            text_template: "Sending in {n}".to_owned(),
            done_text: "Sent".to_owned(),
        });
        let mut queue = ToastQueue::default();
        queue.push(late, 6000);
        let current = queue.current.expect("current toast");
        assert_eq!(current.kind, ToastKind::Info);
        assert_eq!(current.text, "Sent");
        assert_eq!(current.expires_at_ms, Some(6000 + INFO_TOAST_MS));
    }

    #[test]
    fn countdown_text_and_rail_fraction() {
        let cd = Countdown {
            until_ms: 10_000,
            text_template: "Sending in {n} s".to_owned(),
            done_text: "Sent".to_owned(),
        };
        assert_eq!(cd.text_for(3), "Sending in 3 s");
        assert_eq!(seconds_left(&cd, 7_200), 3);
        assert_eq!(seconds_left(&cd, 11_000), 0);

        let mut toast = toast(1, ToastKind::Countdown, 0);
        toast.countdown = Some(cd);
        assert_eq!(remaining_fraction(&toast, 0), 1.);
        assert_eq!(remaining_fraction(&toast, 5_000), 0.5);
        assert_eq!(remaining_fraction(&toast, 10_000), 0.);
    }

    #[test]
    fn ferris_eyes_never_on_the_countdown() {
        let mut ferris = toast(1, ToastKind::Info, 0);
        ferris.ferris = true;
        assert!(show_ferris_eyes(&ferris));
        ferris.countdown = Some(Countdown {
            until_ms: 1000,
            text_template: String::new(),
            done_text: String::new(),
        });
        assert!(!show_ferris_eyes(&ferris));
        assert!(!show_ferris_eyes(&toast(2, ToastKind::Info, 0)));
    }

    #[test]
    fn info_toasts_get_a_fresh_expiry_when_shown() {
        let mut queue = ToastQueue::default();
        queue.push(toast(1, ToastKind::Info, 0), 1000);
        let current = queue.current.expect("current");
        assert_eq!(current.expires_at_ms, Some(1000 + INFO_TOAST_MS));

        // A custom duration wins.
        let mut custom = toast(2, ToastKind::Info, 0);
        custom.duration_ms = Some(500);
        let mut queue = ToastQueue::default();
        queue.push(custom, 2000);
        assert_eq!(queue.current.expect("current").expires_at_ms, Some(2500));
    }

    /// The host renders the countdown with its rail and wires the primary /
    /// secondary buttons to the owner's handlers (`ToastHost`).
    #[gpui::test]
    fn toast_host_renders_countdown_and_wires_buttons(cx: &mut gpui::TestAppContext) {
        use std::cell::Cell;
        use std::rc::Rc;

        use crate::theme::Mode;
        use ferripost_core::Language;

        struct Host {
            queue: ToastQueue,
            clicks: Rc<Cell<u8>>,
        }

        impl gpui::Render for Host {
            fn render(
                &mut self,
                _window: &mut Window,
                _cx: &mut Context<Self>,
            ) -> impl IntoElement {
                let palette = crate::theme::Theme::Ferripost.palette(Mode::Light);
                let clicks = self.clicks.clone();
                let handlers = ToastHandlers {
                    on_primary: Some(Rc::new({
                        let clicks = clicks.clone();
                        move |_, _| clicks.set(clicks.get() | 1)
                    })),
                    on_secondary: Some(Rc::new({
                        let clicks = clicks.clone();
                        move |_, _| clicks.set(clicks.get() | 2)
                    })),
                    on_dismiss: None,
                };
                let host = toast_host(&self.queue, 1_000, palette, Language::En, &handlers)
                    .unwrap_or_else(|| div().into_any_element());
                // The host is absolutely positioned — it needs a sized parent
                // (the shell root is size_full in the app).
                div().size_full().child(host)
            }
        }

        let mut countdown = toast(1, ToastKind::Countdown, 0);
        countdown.dismiss = false;
        countdown.action = Some(ToastAction {
            label: "Undo".to_owned(),
            kbd: Some("Z".to_owned()),
            command: ToastCommand::UndoSend(1),
        });
        countdown.secondary = Some(ToastAction {
            label: "Send now".to_owned(),
            kbd: None,
            command: ToastCommand::SendNow(1),
        });
        countdown.countdown = Some(Countdown {
            until_ms: 10_000,
            text_template: "Sending in {n}s".to_owned(),
            done_text: "Sent".to_owned(),
        });
        let mut queue = ToastQueue::default();
        queue.push(countdown, 1_000);

        let clicks = Rc::new(Cell::new(0u8));
        let (_view, cx) = cx.add_window_view(|_, _| Host {
            queue,
            clicks: clicks.clone(),
        });
        cx.run_until_parked();
        assert!(
            cx.debug_bounds("toast-host").is_some(),
            "bottom-center host"
        );
        assert!(cx.debug_bounds("toast-bar").is_some(), "ink bar");
        assert!(cx.debug_bounds("toast-primary").is_some(), "Undo button");
        assert!(
            cx.debug_bounds("toast-secondary").is_some(),
            "Send now button"
        );

        let primary = cx.debug_bounds("toast-primary").expect("primary");
        cx.simulate_click(primary.center(), gpui::Modifiers::default());
        cx.run_until_parked();
        assert_eq!(clicks.get() & 1, 1, "primary button runs on_primary");

        let secondary = cx.debug_bounds("toast-secondary").expect("secondary");
        cx.simulate_click(secondary.center(), gpui::Modifiers::default());
        cx.run_until_parked();
        assert_eq!(clicks.get() & 2, 2, "secondary button runs on_secondary");
    }
}
