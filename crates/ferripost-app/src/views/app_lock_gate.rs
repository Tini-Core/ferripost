//! The root security gate.
//!
//! When locked, the gate **completely unmounts** the underlying workspace
//! view — the child entity is dropped, never just covered by an overlay — and
//! renders only the lock screen: Touch ID trigger button, masked password
//! input with Enter submit, and a live persistent lockout countdown
//! (`retry_after_secs`). The password lives in [`Zeroizing`]`<String>` and is
//! cleared immediately on submit.
//!
//! The host wires the gate to `ferripost_security::AppLockManager` (unlock
//! attempts, `lockout_remaining_ms`, biometrics availability) and pushes the
//! results back through [`AppLockGate::unlock_result`].

use crate::type_scale::TypeScale as _;
use std::cell::Cell;

use ferripost_core::AppError;
use ferripost_core::i18n::{self, StringKey};
use gpui::{
    App, ClickEvent, Context, ElementId, Entity, FocusHandle, Window, actions, div, prelude::*, px,
    rgb,
};
use zeroize::{Zeroize, Zeroizing};

use crate::composer::ComposerEnv;

use super::input_box;

actions!(ferripost, [AppLockSubmit, AppLockTouchId]);

/// Why an unlock attempt failed (host-derived from the AppLockManager result).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum UnlockFailure {
    WrongPassword,
    /// Locked out: retry after `retry_after_secs` seconds (live countdown).
    Wait {
        retry_after_secs: u32,
    },
    /// Biometrics unavailable — hide the Touch ID button.
    Unavailable,
    /// The lock state file is missing/corrupted while the enrollment anchor
    /// says the lock was enrolled. Fails closed; cannot be silently bypassed.
    EnrollmentLost,
    Failed,
}

impl UnlockFailure {
    /// Maps a password-unlock result of the AppLockManager to the lock-screen
    /// message. `enrollment_lost` comes from `AppLockManager::enrollment_lost()`:
    /// when the state file was deleted after enrollment, `PolicyDenied` means
    /// the enrollment is lost — not a wrong password.
    pub fn from_password_result(
        err: &AppError,
        lockout_remaining_ms: Option<i64>,
        enrollment_lost: bool,
    ) -> Self {
        match err {
            AppError::PolicyDenied => {
                if enrollment_lost {
                    return Self::EnrollmentLost;
                }
                match lockout_remaining_ms {
                    Some(ms) if ms > 0 => Self::Wait {
                        retry_after_secs: u32::try_from(ms.saturating_add(999) / 1000)
                            .unwrap_or(u32::MAX),
                    },
                    _ => Self::WrongPassword,
                }
            }
            AppError::Unavailable => Self::Unavailable,
            _ => Self::Failed,
        }
    }

    /// Maps a biometric-unlock result: unavailable biometrics hide Touch ID.
    pub fn from_biometric_result(err: &AppError) -> Self {
        match err {
            AppError::Unavailable => Self::Unavailable,
            _ => Self::Failed,
        }
    }

    /// The localized lock-screen message. The wait
    /// message renders the live countdown value. `EnrollmentLost` carries
    /// inline bilingual copy (no renderer string key exists for it).
    pub fn label(&self, env: &ComposerEnv, retry_after_secs: u32) -> String {
        match self {
            Self::WrongPassword => env.t(StringKey::AppLockWrongPassword).to_owned(),
            Self::Wait { .. } => i18n::fmt(
                env.language,
                StringKey::AppLockWait,
                &[("n", &retry_after_secs.to_string())],
            ),
            Self::Unavailable => env.t(StringKey::AppLockNoTouchId).to_owned(),
            Self::EnrollmentLost => match env.language {
                ferripost_core::Language::De => "Die Sperr-Konfiguration fehlt oder ist beschädigt. Ferripost kann nicht still entsperrt werden — bitte wende dich an deinen Administrator.".to_owned(),
                ferripost_core::Language::En => "The lock configuration is missing or corrupted. Ferripost cannot silently unlock — please contact your administrator.".to_owned(),
            },
            Self::Failed => env.t(StringKey::AppLockFailed).to_owned(),
        }
    }
}

/// What the lock screen asks the host to do. The password is zeroized on
/// drop; the `Debug` impl redacts it.
#[derive(Clone, Eq, PartialEq)]
pub enum AppLockEvent {
    UnlockTouchId,
    UnlockPassword { password: Zeroizing<String> },
}

impl std::fmt::Debug for AppLockEvent {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::UnlockTouchId => f.write_str("UnlockTouchId"),
            Self::UnlockPassword { .. } => f.write_str("UnlockPassword { password: <redacted> }"),
        }
    }
}

/// The lock-screen state (held while locked; reset on unlock).
#[derive(Default)]
pub struct LockScreenState {
    pub touch_id_available: bool,
    pub busy: bool,
    pub error: Option<UnlockFailure>,
    /// Live lockout countdown in seconds; 0 means no lockout.
    pub retry_after_secs: u32,
    /// Whether the automatic Touch ID prompt already ran for this lock
    /// cycle (it asks exactly once per lock, never in a retry loop).
    touch_id_attempted: bool,
    password: Zeroizing<String>,
    countdown: Option<gpui::Task<()>>,
}

impl LockScreenState {
    pub fn password_is_empty(&self) -> bool {
        self.password.is_empty()
    }

    /// Append a typed character to the password buffer (stays Zeroizing).
    pub fn push_password_char(&mut self, c: char) {
        self.password.push(c);
    }

    /// Delete the last character (Backspace).
    pub fn pop_password_char(&mut self) {
        self.password.pop();
    }

    /// Clear the whole input (Escape).
    pub fn clear_password(&mut self) {
        self.password.zeroize();
    }
}

/// Builds the workspace view; the gate calls it on mount and on every
/// unlock, so a locked gate holds no workspace entity at all.
type ChildFactory<V> = Box<dyn Fn(&mut App) -> Entity<V>>;

/// The root gate. `V` is the workspace view it mounts while unlocked.
pub struct AppLockGate<V: gpui::Render> {
    env: ComposerEnv,
    focus: FocusHandle,
    /// Focus handle of the lock-screen password input.
    password_focus: FocusHandle,
    locked: bool,
    make_child: ChildFactory<V>,
    child: Option<Entity<V>>,
    lock: LockScreenState,
    manager: Option<std::sync::Arc<ferripost_security::AppLockManager>>,
    idle_timer: Option<gpui::Task<()>>,
}

impl<V: gpui::Render> gpui::EventEmitter<AppLockEvent> for AppLockGate<V> {}

impl<V: gpui::Render> AppLockGate<V> {
    /// `make_child` is the factory the gate mounts while unlocked.
    pub fn new(
        env: ComposerEnv,
        locked: bool,
        make_child: impl Fn(&mut App) -> Entity<V> + 'static,
        cx: &mut Context<Self>,
    ) -> Self {
        cx.bind_keys([
            gpui::KeyBinding::new("enter", AppLockSubmit, Some("AppLock")),
            gpui::KeyBinding::new("cmd-t", AppLockTouchId, Some("AppLock")),
        ]);
        let mut gate = Self {
            env,
            focus: cx.focus_handle(),
            password_focus: cx.focus_handle(),
            locked: false,
            make_child: Box::new(make_child),
            child: None,
            lock: LockScreenState::default(),
            manager: None,
            idle_timer: None,
        };
        if !locked {
            gate.mount_child(cx);
        }
        gate.locked = locked;
        gate
    }

    pub fn bind_manager(
        &mut self,
        manager: std::sync::Arc<ferripost_security::AppLockManager>,
        cx: &mut Context<Self>,
    ) {
        self.set_touch_id_available(manager.biometrics_available(), cx);
        self.manager = Some(manager);
        self.record_activity(cx);
    }

    fn record_activity(&mut self, cx: &mut Context<Self>) {
        let Some(manager) = &self.manager else { return };
        let minutes = manager.idle_minutes();
        if self.locked || !manager.is_enabled() || minutes == 0 {
            return;
        }
        let manager = manager.clone();
        let timer = cx
            .background_executor()
            .timer(std::time::Duration::from_secs(u64::from(minutes) * 60));
        self.idle_timer = Some(cx.spawn(async move |gate, cx| {
            timer.await;
            let _ = gate.update(cx, |gate, cx| {
                if manager.is_enabled() {
                    let _ = manager.lock_now();
                    gate.set_locked(true, cx);
                }
            });
        }));
    }

    pub fn env(&self) -> ComposerEnv {
        self.env
    }
    pub fn focus_handle(&self) -> FocusHandle {
        self.focus.clone()
    }
    /// The focus handle of the lock-screen password input.
    pub fn password_focus_handle(&self) -> FocusHandle {
        self.password_focus.clone()
    }
    pub fn is_locked(&self) -> bool {
        self.locked
    }
    /// The mounted workspace entity — `None` while locked (unmounted).
    pub fn child(&self) -> Option<&Entity<V>> {
        self.child.as_ref()
    }
    pub fn lock_state(&self) -> &LockScreenState {
        &self.lock
    }

    fn mount_child(&mut self, cx: &mut Context<Self>) {
        let child = (self.make_child)(cx);
        self.child = Some(child);
    }

    /// Lock/unlock transition. Locking drops the child entity — the workspace
    /// is completely unmounted, never just covered. Unlocking rebuilds it
    /// fresh through the factory and resets the lock screen (the old password
    /// is zeroized on drop).
    pub fn set_locked(&mut self, locked: bool, cx: &mut Context<Self>) {
        if locked == self.locked {
            return;
        }
        self.locked = locked;
        if locked {
            self.idle_timer = None;
            self.child.take();
            // A fresh lock cycle: the automatic Touch ID prompt may ask once.
            self.lock.touch_id_attempted = false;
            cx.notify();
            self.auto_touch_id(cx);
        } else {
            self.lock = LockScreenState {
                touch_id_available: self.lock.touch_id_available,
                ..Default::default()
            };
            self.mount_child(cx);
            self.record_activity(cx);
            cx.notify();
        }
    }

    /// Asks Touch ID right away where it exists (port of the LockScreen
    /// mount effect) — exactly once per lock cycle, never while busy, and
    /// never when biometrics are unavailable.
    pub fn auto_touch_id(&mut self, cx: &mut Context<Self>) {
        if !self.locked
            || self.lock.busy
            || !self.lock.touch_id_available
            || self.lock.touch_id_attempted
        {
            return;
        }
        self.lock.touch_id_attempted = true;
        self.request_touch_id(cx);
    }

    pub fn set_touch_id_available(&mut self, available: bool, cx: &mut Context<Self>) {
        self.lock.touch_id_available = available;
        cx.notify();
    }

    pub fn set_password(&mut self, password: &str, cx: &mut Context<Self>) {
        self.lock.password = Zeroizing::new(password.to_owned());
        cx.notify();
    }

    /// Handle one key-down on the focused password input: characters append,
    /// Backspace deletes, Escape clears, Enter submits. The buffer stays
    /// `Zeroizing` throughout — never copied into a plain `String`.
    fn handle_password_key(&mut self, event: &gpui::KeyDownEvent, cx: &mut Context<Self>) {
        if self.lock.busy
            || self.lock.retry_after_secs > 0
            || self.lock.error == Some(UnlockFailure::EnrollmentLost)
        {
            return;
        }
        let key = event.keystroke.key.as_str();
        let cmd_or_ctrl = event.keystroke.modifiers.platform || event.keystroke.modifiers.control;
        // ⌘V pastes clipboard text into the password field (single-line:
        // control characters rejected, length capped).
        if cmd_or_ctrl && key == "v" {
            if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
                let current = self.lock.password.chars().count();
                if !text.is_empty()
                    && !text.contains(char::is_control)
                    && current + text.chars().count() <= 4096
                {
                    self.lock.password.push_str(&text);
                    cx.notify();
                }
            }
            return;
        }
        match key {
            "backspace" if !cmd_or_ctrl => {
                self.lock.pop_password_char();
                cx.notify();
                return;
            }
            "escape" => {
                self.lock.clear_password();
                cx.notify();
                return;
            }
            "enter" if !cmd_or_ctrl => {
                self.submit_password(cx);
                return;
            }
            _ => {}
        }
        if cmd_or_ctrl {
            return;
        }
        if let Some(ch) = crate::keyboard::typed_text(event) {
            self.lock.password.push_str(ch);
            cx.notify();
        }
    }

    /// Enter / the open button: emit the attempt and clear the password
    /// immediately (the old buffer is zeroized on replace). Refused while
    /// busy or during the lockout countdown.
    pub fn submit_password(&mut self, cx: &mut Context<Self>) {
        if !self.locked
            || self.lock.error == Some(UnlockFailure::EnrollmentLost)
            || self.lock.busy
            || self.lock.password.is_empty()
            || self.lock.retry_after_secs > 0
        {
            return;
        }
        self.lock.busy = true;
        self.lock.error = None;
        let password = std::mem::take(&mut self.lock.password);
        cx.emit(AppLockEvent::UnlockPassword { password });
        cx.notify();
    }

    /// The Touch ID trigger button.
    pub fn request_touch_id(&mut self, cx: &mut Context<Self>) {
        if self.lock.busy || !self.lock.touch_id_available {
            return;
        }
        self.lock.busy = true;
        self.lock.error = None;
        cx.emit(AppLockEvent::UnlockTouchId);
        cx.notify();
    }

    /// The host's unlock result: success unlocks (remounting the workspace),
    /// failure shows the message and arms the lockout countdown.
    pub fn unlock_result(&mut self, result: Result<(), UnlockFailure>, cx: &mut Context<Self>) {
        self.lock.busy = false;
        match result {
            Ok(()) => self.set_locked(false, cx),
            Err(failure) => {
                if let UnlockFailure::Wait { retry_after_secs } = failure {
                    self.lock.retry_after_secs = retry_after_secs;
                    self.lock.countdown = Some(cx.spawn(async move |gate, cx| {
                        for _ in 0..retry_after_secs {
                            cx.background_executor()
                                .timer(std::time::Duration::from_secs(1))
                                .await;
                            if gate.update(cx, |gate, cx| gate.tick_countdown(cx)).is_err() {
                                break;
                            }
                        }
                    }));
                }
                if matches!(failure, UnlockFailure::Unavailable) {
                    self.lock.touch_id_available = false;
                }
                self.lock.error = Some(failure);
                cx.notify();
            }
        }
    }

    /// The host's countdown tick: decrements the lockout and clears the wait
    /// error when it elapses.
    pub fn tick_countdown(&mut self, cx: &mut Context<Self>) {
        if self.lock.retry_after_secs == 0 {
            return;
        }
        self.lock.retry_after_secs -= 1;
        if self.lock.retry_after_secs == 0
            && matches!(self.lock.error, Some(UnlockFailure::Wait { .. }))
        {
            self.lock.error = None;
        }
        cx.notify();
    }

    fn render_lock_screen(
        &self,
        cx: &Context<Self>,
        ids: &Cell<u64>,
        password_focused: bool,
    ) -> gpui::Div {
        let p = self.env.palette();
        let control_r = crate::chrome::control_radius(self.env.theme);
        let card_r = crate::chrome::card_radius(self.env.theme);
        let touch_id = self.lock.touch_id_available;
        let busy = self.lock.busy;
        let password_empty = self.lock.password_is_empty();
        let locked_out = self.lock.retry_after_secs > 0;
        let touch_id_id = ids.get();
        ids.set(touch_id_id + 1);
        let submit_id = ids.get();
        ids.set(submit_id + 1);
        div()
            .debug_selector(|| "app-lock".into())
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .child(
                div()
                    .debug_selector(|| "app-lock-card".into())
                    .w(px(380.))
                    .flex()
                    .flex_col()
                    .gap_2()
                    .rounded(px(card_r))
                    .border_1()
                    .border_color(rgb(p.border))
                    .bg(rgb(p.content))
                    .p_5()
                    .child(
                        div()
                            .debug_selector(|| "app-lock-title".into())
                            .fs_lg()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .child(self.env.t(StringKey::AppLockTitle)),
                    )
                    .child(
                        div()
                            .fs_md()
                            .text_color(rgb(p.text2))
                            .child(self.env.t(if touch_id {
                                StringKey::AppLockScreenNote
                            } else {
                                StringKey::AppLockScreenNotePassword
                            })),
                    )
                    .when(touch_id, |el| {
                        el.child(
                            div()
                                .debug_selector(|| "app-lock-touchid".into())
                                .id(ElementId::Integer(touch_id_id))
                                .cursor_pointer()
                                .px_3()
                                .py_2()
                                .rounded(px(control_r))
                                .fs_md()
                                .font_weight(gpui::FontWeight::MEDIUM)
                                .when(busy, |el| {
                                    el.border_1()
                                        .border_color(rgb(p.border))
                                        .text_color(rgb(p.text3))
                                })
                                .when(!busy, |el| {
                                    el.bg(rgb(p.accent)).text_color(rgb(p.on_accent))
                                })
                                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                    this.request_touch_id(cx);
                                }))
                                .child(self.env.t(StringKey::AppLockUnlock)),
                        )
                    })
                    .child(
                        div()
                            .fs_xs()
                            .text_color(rgb(p.text3))
                            .child(self.env.t(if touch_id {
                                StringKey::AppLockOrPassword
                            } else {
                                StringKey::AppLockPassword
                            })),
                    )
                    .child({
                        let pw_id = ids.get();
                        ids.set(pw_id + 1);
                        div()
                            .id(ElementId::Integer(pw_id))
                            .debug_selector(|| "app-lock-password".into())
                            .track_focus(&self.password_focus)
                            .key_context("AppLock")
                            .rounded(px(control_r))
                            .border_1()
                            .border_color(rgb(if password_focused {
                                p.accent
                            } else {
                                p.border_strong
                            }))
                            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                                window.focus(&this.password_focus);
                                cx.notify();
                            }))
                            .on_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, _, cx| {
                                this.handle_password_key(event, cx);
                            }))
                            .child(input_box(&self.env, "", &self.lock.password, true, ids).show())
                    })
                    .child(
                        div()
                            .debug_selector(|| "app-lock-submit".into())
                            .id(ElementId::Integer(submit_id))
                            .cursor_pointer()
                            .px_3()
                            .py_2()
                            .rounded(px(control_r))
                            .fs_md()
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .when(busy || password_empty || locked_out, |el| {
                                el.border_1()
                                    .border_color(rgb(p.border))
                                    .text_color(rgb(p.text3))
                            })
                            .when(!busy && !password_empty && !locked_out, |el| {
                                el.bg(rgb(p.accent)).text_color(rgb(p.on_accent))
                            })
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                this.submit_password(cx);
                            }))
                            .child(self.env.t(StringKey::AppLockOpen)),
                    )
                    .when_some(self.lock.error, |el, error| {
                        el.child(
                            div()
                                .debug_selector(|| "app-lock-error".into())
                                .fs_md()
                                .text_color(rgb(p.danger))
                                .child(error.label(&self.env, self.lock.retry_after_secs)),
                        )
                    }),
            )
    }
}

impl<V: gpui::Render> gpui::Render for AppLockGate<V> {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.env.palette();
        let ids = Cell::new(0u64);
        let locked = self.locked;
        if locked && !self.password_focus.is_focused(window) {
            window.focus(&self.password_focus);
        }
        div()
            .debug_selector(|| "app-lock-gate".into())
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(p.app))
            .text_color(rgb(p.text))
            .on_action(cx.listener(|this, _: &AppLockSubmit, _, cx| this.submit_password(cx)))
            .on_action(cx.listener(|this, _: &AppLockTouchId, _, cx| this.request_touch_id(cx)))
            .when(locked, |el| {
                el.child(self.render_lock_screen(cx, &ids, self.password_focus.is_focused(window)))
            })
            .when(!locked, |el| {
                el.capture_key_down(cx.listener(|gate, _, _, cx| gate.record_activity(cx)))
                    .capture_any_mouse_down(cx.listener(|gate, _, _, cx| gate.record_activity(cx)))
                    .on_scroll_wheel(cx.listener(|gate, _, _, cx| gate.record_activity(cx)))
                    .when_some(self.child.clone(), |el, child| el.child(child))
            })
    }
}
