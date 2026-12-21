//! Video-call link picker for `EventEditor`.
//!
//! Supports pasting an `https://` conference URL with provider recognition and
//! validation, choosing one of the user's saved personal meeting rooms,
//! generating a random Jitsi room on the configured server, and Copy / Change /
//! Remove controls when a link is set.

use ferripost_core::i18n::StringKey;
use ferripost_core::{
    MeetingRoom, conference_provider, host_of_address, https_address, jitsi_meeting_url,
    own_meeting_hosts,
};
use gpui::prelude::*;
use gpui::{ClipboardItem, Context, Div, FontWeight, div, px, rgb};

use crate::calendar_ui::event_editor::EventEditor;
use crate::calendar_ui::text_buffer::PlainTextBuffer;

/// User-configured invitation/meeting settings passed into `CalendarSheet` and `EventEditor`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InviteSettings {
    /// `"ask"` (default) or `"auto"`.
    pub guest_updates: String,
    pub jitsi_server: Option<String>,
    pub rooms: Vec<MeetingRoom>,
    /// True when the user's mail account/org policy requires encrypted mail.
    pub require_encryption: bool,
}

impl Default for InviteSettings {
    fn default() -> Self {
        Self {
            guest_updates: "ask".to_owned(),
            jitsi_server: None,
            rooms: Vec::new(),
            require_encryption: false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VideoCallMode {
    Closed,
    Menu,
    Paste,
}

#[derive(Debug, Clone)]
pub struct VideoCallState {
    pub mode: VideoCallMode,
    pub draft: PlainTextBuffer,
    pub touched: bool,
    pub copied: bool,
    pub settings: InviteSettings,
}

impl VideoCallState {
    pub fn new(settings: InviteSettings) -> Self {
        Self {
            mode: VideoCallMode::Closed,
            draft: PlainTextBuffer::new("", false, 2000),
            touched: false,
            copied: false,
            settings,
        }
    }

    pub fn only_paste(&self) -> bool {
        self.settings.rooms.is_empty() && self.settings.jitsi_server.is_none()
    }

    pub fn open_add(&mut self) {
        self.copied = false;
        if self.only_paste() {
            self.draft.set_text("");
            self.touched = false;
            self.mode = VideoCallMode::Paste;
        } else {
            self.mode = match self.mode {
                VideoCallMode::Menu => VideoCallMode::Closed,
                _ => VideoCallMode::Menu,
            };
        }
    }

    pub fn open_paste(&mut self, initial: &str) {
        self.draft.set_text(initial);
        self.touched = false;
        self.copied = false;
        self.mode = VideoCallMode::Paste;
    }

    pub fn close(&mut self) {
        self.mode = VideoCallMode::Closed;
        self.touched = false;
    }

    pub fn validated_draft(&self) -> Option<String> {
        https_address(Some(self.draft.text()))
    }

    pub fn draft_error(&self) -> Option<StringKey> {
        let raw = self.draft.text().trim();
        if raw.is_empty() || !self.touched || self.validated_draft().is_some() {
            return None;
        }
        let looks_like_url =
            raw.contains("://") || raw.contains(':') || (raw.contains('.') && !raw.contains(' '));
        Some(if looks_like_url {
            StringKey::IvCallHttpsOnly
        } else {
            StringKey::IvCallNotUrl
        })
    }

    pub fn generate_jitsi(&self) -> Option<String> {
        let server = self.settings.jitsi_server.as_deref()?;
        let mut bytes = [0u8; 18];
        if !fill_random_bytes(&mut bytes) {
            return None;
        }
        jitsi_meeting_url(server, &bytes)
    }

    pub fn provider_name(&self, url: &str) -> Option<String> {
        let rooms_json = serde_json::to_string(&self.settings.rooms).ok();
        let own = own_meeting_hosts(self.settings.jitsi_server.as_deref(), rooms_json.as_deref());
        conference_provider(url, &own).and_then(|p| p.name().map(str::to_owned))
    }
}

fn fill_random_bytes(buf: &mut [u8]) -> bool {
    use std::io::Read;
    std::fs::File::open("/dev/urandom")
        .and_then(|mut f| f.read_exact(buf))
        .is_ok()
}

/// Renders the full VideoCallField inside `EventEditor`.
pub fn render_video_call_field(
    editor: &EventEditor,
    paste_focus: &gpui::FocusHandle,
    window: &gpui::Window,
    cx: &mut Context<EventEditor>,
) -> Div {
    let env = &editor.env;
    let p = env.palette();
    let value = editor.form().conference.clone();
    let read_only = editor.is_read_only();
    let vc = editor.video_call();
    let has_value = !value.trim().is_empty();

    // Active set-value card (unless user clicked "Change" to open Paste).
    if has_value && vc.mode != VideoCallMode::Paste {
        let provider = vc.provider_name(&value);
        let label = match provider {
            Some(ref name) => env.fmt(StringKey::IvCallMeeting, &[("provider", name)]),
            None => env.t(StringKey::IvCallGeneric).to_owned(),
        };
        let copied = vc.copied;
        let has_location = !editor.form().location.trim().is_empty();
        let copy_url = value.clone();
        let change_url = value.clone();

        return div()
            .debug_selector(|| "video-call-set".into())
            .mt_2()
            .px_2p5()
            .py_2()
            .rounded_md()
            .border_1()
            .border_color(rgb(p.border))
            .bg(rgb(p.raised))
            .flex()
            .flex_col()
            .gap_1()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        div()
                            .text_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(p.accent))
                            .child(label),
                    )
                    .when(!read_only, |el| {
                        el.child(
                            div()
                                .flex()
                                .items_center()
                                .gap_2()
                                .child(
                                    div()
                                        .id("vc-copy")
                                        .debug_selector(|| "vc-copy".into())
                                        .cursor_pointer()
                                        .text_xs()
                                        .text_color(rgb(if copied { p.success } else { p.text2 }))
                                        .on_click(cx.listener(move |ed, _, _, cx| {
                                            cx.write_to_clipboard(ClipboardItem::new_string(
                                                copy_url.clone(),
                                            ));
                                            ed.set_video_call_copied(true, cx);
                                        }))
                                        .child(if copied {
                                            env.t(StringKey::IvCallCopied)
                                        } else {
                                            env.t(StringKey::IvCallCopy)
                                        }),
                                )
                                .child(
                                    div()
                                        .id("vc-change")
                                        .debug_selector(|| "vc-change".into())
                                        .cursor_pointer()
                                        .text_xs()
                                        .text_color(rgb(p.text2))
                                        .on_click(cx.listener(move |ed, _, window, cx| {
                                            ed.open_video_call_paste(&change_url, window, cx);
                                        }))
                                        .child(env.t(StringKey::IvCallChange)),
                                )
                                .child(
                                    div()
                                        .id("vc-remove")
                                        .debug_selector(|| "vc-remove".into())
                                        .cursor_pointer()
                                        .text_xs()
                                        .text_color(rgb(p.danger))
                                        .on_click(cx.listener(|ed, _, _, cx| {
                                            ed.clear_video_call(cx);
                                        }))
                                        .child(env.t(StringKey::IvCallRemove)),
                                ),
                        )
                    }),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(rgb(p.text2))
                    .overflow_x_hidden()
                    .child(value),
            )
            .when(has_location, |el| {
                el.child(
                    div()
                        .text_xs()
                        .text_color(rgb(p.text3))
                        .child(env.t(StringKey::IvCallRoomFirst)),
                )
            });
    }

    // Paste-link box.
    if vc.mode == VideoCallMode::Paste && !read_only {
        let valid = vc.validated_draft();
        let recognized = valid.as_deref().and_then(|u| vc.provider_name(u));
        let err = vc.draft_error();
        let focused = paste_focus.is_focused(window);
        let can_add = valid.is_some();

        return div()
            .debug_selector(|| "video-call-paste".into())
            .mt_2()
            .px_2p5()
            .py_2()
            .rounded_md()
            .border_1()
            .border_color(rgb(p.border))
            .bg(rgb(p.content))
            .flex()
            .flex_col()
            .gap_1p5()
            .child(
                div()
                    .text_xs()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(p.text3))
                    .child(env.t(StringKey::IvCallAddress)),
            )
            .child(
                vc.draft
                    .render_box("https://…", focused, p)
                    .id("vc-paste-input")
                    .debug_selector(|| "vc-paste-input".into())
                    .track_focus(paste_focus)
                    .cursor(gpui::CursorStyle::IBeam)
                    .on_click(cx.listener(|ed, _, window, _| {
                        ed.focus_video_call_paste(window);
                    }))
                    .on_key_down(cx.listener(|ed, ev: &gpui::KeyDownEvent, _, cx| {
                        ed.handle_video_call_paste_key(ev, cx);
                    })),
            )
            .when_some(recognized, |el, prov| {
                el.child(
                    div()
                        .debug_selector(|| "vc-recognized".into())
                        .text_xs()
                        .text_color(rgb(p.success))
                        .child(format!(
                            "✓ {}",
                            env.fmt(StringKey::IvCallRecognised, &[("provider", &prov)])
                        )),
                )
            })
            .when_some(err, |el, key| {
                el.child(
                    div()
                        .debug_selector(|| "vc-error".into())
                        .text_xs()
                        .text_color(rgb(p.danger))
                        .child(env.t(key)),
                )
            })
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .id("vc-paste-submit")
                            .debug_selector(|| "vc-paste-submit".into())
                            .px_2p5()
                            .py_1()
                            .rounded_md()
                            .text_xs()
                            .font_weight(FontWeight::MEDIUM)
                            .bg(rgb(if can_add { p.accent } else { p.border }))
                            .text_color(rgb(if can_add { p.on_accent } else { p.text3 }))
                            .when(can_add, |el| el.cursor_pointer())
                            .on_click(cx.listener(|ed, _, _, cx| {
                                ed.commit_video_call_paste(cx);
                            }))
                            .child(env.t(StringKey::IvCallAddLink)),
                    )
                    .child(
                        div()
                            .id("vc-paste-cancel")
                            .debug_selector(|| "vc-paste-cancel".into())
                            .cursor_pointer()
                            .text_xs()
                            .text_color(rgb(p.text3))
                            .on_click(cx.listener(|ed, _, _, cx| {
                                ed.close_video_call_menu(cx);
                            }))
                            .child(env.t(StringKey::Cancel)),
                    ),
            );
    }

    // Empty state: "+ Add video call" button + optional dropdown menu.
    let mut wrap = div()
        .debug_selector(|| "video-call-empty".into())
        .mt_1p5()
        .flex()
        .flex_col()
        .gap_1();

    if !read_only {
        wrap = wrap.child(
            div()
                .id("vc-add-trigger")
                .debug_selector(|| "vc-add-trigger".into())
                .cursor_pointer()
                .text_xs()
                .font_weight(FontWeight::MEDIUM)
                .text_color(rgb(p.accent))
                .on_click(cx.listener(|ed, _, window, cx| {
                    ed.toggle_video_call_menu(window, cx);
                }))
                .child(format!("+ {}", env.t(StringKey::IvCallAdd))),
        );
    }

    if vc.mode == VideoCallMode::Menu && !read_only {
        let rooms = vc.settings.rooms.clone();
        let jitsi_host = vc
            .settings
            .jitsi_server
            .as_deref()
            .and_then(|s| host_of_address(Some(s)));
        let has_settings_cb = editor.has_open_invite_settings();

        let mut menu = div()
            .debug_selector(|| "video-call-menu".into())
            .mt_1()
            .p_1p5()
            .rounded_md()
            .border_1()
            .border_color(rgb(p.border))
            .bg(rgb(p.raised))
            .flex()
            .flex_col()
            .gap_1();

        // 1. Paste a link
        menu = menu.child(
            div()
                .id("vc-menu-paste")
                .debug_selector(|| "vc-menu-paste".into())
                .cursor_pointer()
                .px_2()
                .py_1()
                .rounded_sm()
                .hover(|s| s.bg(rgb(p.accent_subtle)))
                .on_click(cx.listener(|ed, _, window, cx| {
                    ed.open_video_call_paste("", window, cx);
                }))
                .child(
                    div()
                        .text_xs()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(rgb(p.text))
                        .child(env.t(StringKey::IvCallPaste)),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(rgb(p.text3))
                        .child(env.t(StringKey::IvCallPasteSub)),
                ),
        );

        // 2. Personal rooms
        if !rooms.is_empty() {
            menu = menu.child(
                div()
                    .px_2()
                    .pt_1()
                    .text_xs()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(p.text3))
                    .child(env.t(StringKey::IvCallRooms)),
            );
            for (i, room) in rooms.into_iter().enumerate() {
                let url = room.url.clone();
                menu = menu.child(
                    div()
                        .id(("vc-room", i))
                        .debug_selector(move || format!("vc-room-{i}"))
                        .cursor_pointer()
                        .px_2()
                        .py_1()
                        .rounded_sm()
                        .hover(|s| s.bg(rgb(p.accent_subtle)))
                        .on_click(cx.listener(move |ed, _, _, cx| {
                            ed.set_video_call_url(&url, cx);
                        }))
                        .child(
                            div()
                                .text_xs()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(rgb(p.text))
                                .child(room.name),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(rgb(p.text3))
                                .overflow_x_hidden()
                                .child(room.url),
                        ),
                );
            }
        }

        // 3. Jitsi room generator
        if let Some(host) = jitsi_host {
            menu = menu.child(
                div()
                    .id("vc-menu-jitsi")
                    .debug_selector(|| "vc-menu-jitsi".into())
                    .cursor_pointer()
                    .px_2()
                    .py_1()
                    .rounded_sm()
                    .hover(|s| s.bg(rgb(p.accent_subtle)))
                    .on_click(cx.listener(|ed, _, _, cx| {
                        ed.insert_jitsi_video_call(cx);
                    }))
                    .child(
                        div()
                            .text_xs()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(rgb(p.text))
                            .child(env.t(StringKey::IvCallJitsi)),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(rgb(p.text3))
                            .child(env.fmt(StringKey::IvCallJitsiSub, &[("server", &host)])),
                    ),
            );
        }

        // 4. Settings footer link
        if has_settings_cb {
            menu = menu.child(
                div()
                    .id("vc-menu-settings")
                    .debug_selector(|| "vc-menu-settings".into())
                    .mt_1()
                    .pt_1()
                    .px_2()
                    .border_t_1()
                    .border_color(rgb(p.border))
                    .cursor_pointer()
                    .text_xs()
                    .text_color(rgb(p.accent))
                    .on_click(cx.listener(|ed, _, window, cx| {
                        ed.open_invite_settings(window, cx);
                    }))
                    .child(env.t(StringKey::IvCallSettings)),
            );
        }

        wrap = wrap.child(menu.min_w(px(220.)));
    }

    wrap
}
