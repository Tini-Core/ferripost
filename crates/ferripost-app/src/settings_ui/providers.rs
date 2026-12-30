//! The providers of models and the editor for one of them (Settings › Ferris,
//! expert mode).

use ferripost_ai::providers::ApiStyle;
use ferripost_ai::providers::registry::is_loopback_url;
use ferripost_core::i18n::{StringKey, fmt, t};
use gpui::{Context, Div, FocusHandle, FontWeight, Window, div, prelude::*, px, rgb};
use zeroize::Zeroizing;

use super::SettingsView;
use super::events::{AiAction, AiProfileView, SettingsAction};
use super::rows::{help, plain_button, strong_button};
use crate::calendar_ui::input_div;
use crate::chrome::sidebar::tooltip_for;
use crate::text_edit::TextField;
use crate::theme::Palette;
use crate::type_scale::TypeScale as _;
use crate::ui_kit::Look;

/// The fields of the editor, in the order of the tab key.
const FIELDS: [&str; 3] = ["profile-name", "profile-url", "profile-key"];

#[derive(Clone)]
pub struct ProfileDraft {
    /// `None` until a new provider is saved.
    pub id: Option<String>,
    pub name: String,
    pub base_url: String,
    pub api_style: ApiStyle,
    pub is_local: bool,
    /// The user decided it, so the address no longer does.
    pub local_chosen: bool,
    pub api_key: Zeroizing<String>,
    pub failed: bool,
    pub test: Option<ProfileTest>,
}

/// How the test of a connection went.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProfileTest {
    Running,
    Works { models: usize, ms: u128 },
    Failed(String),
}

impl Default for ProfileDraft {
    fn default() -> Self {
        Self {
            id: None,
            name: String::new(),
            base_url: "http://127.0.0.1:11434/v1".to_owned(),
            api_style: ApiStyle::Chat,
            is_local: true,
            local_chosen: false,
            api_key: Zeroizing::default(),
            failed: false,
            test: None,
        }
    }
}

impl ProfileDraft {
    fn of(profile: &AiProfileView) -> Self {
        Self {
            id: Some(profile.id.clone()),
            name: profile.name.clone(),
            base_url: profile.base_url.clone(),
            api_style: profile.api_style,
            is_local: profile.is_local,
            local_chosen: true,
            ..Self::default()
        }
    }

    fn ready(&self) -> bool {
        !self.name.trim().is_empty()
            && !self.base_url.trim().is_empty()
            && self.test != Some(ProfileTest::Running)
    }
}

impl SettingsView {
    fn toggle_profile_editor(
        &mut self,
        id: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let open = self.profile_draft.take().map(|draft| draft.id);
        if open.as_ref().map(Option::as_deref) != Some(id) {
            let profile = id.and_then(|id| self.ai_profiles.iter().find(|p| p.id == id));
            self.profile_draft = Some(profile.map(ProfileDraft::of).unwrap_or_default());
            // Of a provider by the organization only the key can change.
            let managed = profile.is_some_and(|profile| profile.managed);
            let first = FIELDS[if managed { 2 } else { 0 }];
            window.focus(&self.field(first, cx), cx);
        }
        cx.notify();
    }

    /// Changes the editor. An older result no longer counts.
    fn edit_profile(&mut self, edit: impl FnOnce(&mut ProfileDraft)) {
        if let Some(draft) = &mut self.profile_draft {
            draft.test = None;
            draft.failed = false;
            edit(draft);
        }
    }

    fn save_profile(&mut self, test: bool, cx: &mut Context<Self>) {
        let Some(draft) = self.profile_draft.as_mut().filter(|draft| draft.ready()) else {
            return;
        };
        draft.failed = false;
        draft.test = test.then_some(ProfileTest::Running);
        let key = draft.api_key.trim();
        let key = (!key.is_empty()).then(|| Zeroizing::new(key.to_owned()));
        cx.emit(SettingsAction::Ai(AiAction::SaveProfile {
            id: draft.id.clone(),
            name: draft.name.trim().to_owned(),
            base_url: draft.base_url.trim().to_owned(),
            api_style: draft.api_style,
            is_local: draft.is_local,
            api_key: key,
            test,
        }));
        cx.notify();
    }

    /// The editor stays open and now belongs to the saved provider.
    pub(crate) fn profile_saved(&mut self, saved: Option<&str>, cx: &mut Context<Self>) {
        if let Some(draft) = &mut self.profile_draft {
            match saved {
                Some(id) => {
                    draft.id = Some(id.to_owned());
                    draft.local_chosen = true;
                    draft.api_key = Zeroizing::default();
                }
                None => {
                    draft.failed = true;
                    draft.test = None;
                }
            }
        }
        cx.notify();
    }

    pub(crate) fn profile_tested(&mut self, id: &str, test: ProfileTest, cx: &mut Context<Self>) {
        let draft = self.profile_draft.as_mut();
        if let Some(draft) = draft.filter(|draft| draft.id.as_deref() == Some(id)) {
            draft.test = Some(test);
            cx.notify();
        }
    }

    fn profile_key_down(
        &mut self,
        event: &gpui::KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event.keystroke.key.as_str() {
            "escape" => self.profile_draft = None,
            "enter" => self.save_profile(false, cx),
            "tab" => {
                let step = if event.keystroke.modifiers.shift {
                    2
                } else {
                    1
                };
                let fields = FIELDS.map(|id| self.field(id, cx));
                let at = fields.iter().position(|field| field.is_focused(window));
                let at = at.unwrap_or(2);
                window.focus(&fields[(at + step) % 3], cx);
            }
            _ => return,
        }
        cx.stop_propagation();
        cx.notify();
    }
}

pub fn render_providers_card(
    view: &SettingsView,
    p: &'static Palette,
    cx: &mut Context<SettingsView>,
) -> Div {
    let lang = view.state.language;
    let look = Look::new(view.state.theme, p);
    let editing = view.profile_draft.as_ref().map(|draft| draft.id.as_deref());
    let mut card = div()
        .debug_selector(|| "providers-card".into())
        .flex()
        .flex_col()
        .gap(px(6.))
        .child(
            div()
                .flex()
                .flex_wrap()
                .items_baseline()
                .gap(px(8.))
                .mb(px(4.))
                .child(
                    div()
                        .fs_base()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(p.accent))
                        .child(t(lang, StringKey::ProfilesHead)),
                )
                .child(quiet(p, t(lang, StringKey::ProfilesSub))),
        );
    for (i, profile) in view.ai_profiles.iter().enumerate() {
        card = card.child(profile_row(view, i, profile, p, cx));
        if editing == Some(Some(profile.id.as_str())) {
            card = card.child(profile_editor(view, Some(profile), p, cx));
        }
    }
    if editing == Some(None) {
        card.child(profile_editor(view, None, p, cx))
    } else {
        let add = look
            .text_button("prof-add", t(lang, StringKey::ProfileAdd))
            .border_b_1()
            .border_color(rgb(p.border))
            .on_click(cx.listener(|v, _, window, cx| v.toggle_profile_editor(None, window, cx)));
        card.child(div().mt(px(2.)).flex().child(add))
    }
}

fn quiet(p: &'static Palette, text: &str) -> Div {
    div()
        .fs_xs()
        .text_color(rgb(p.text3))
        .child(text.to_owned())
}

fn tag(text: &'static str, color: u32, line: u32) -> Div {
    div()
        .flex_none()
        .px(px(5.))
        .py(px(1.))
        .border_1()
        .border_color(rgb(line))
        .font_weight(FontWeight::MEDIUM)
        .text_color(rgb(color))
        .child(text)
}

fn profile_row(
    view: &SettingsView,
    i: usize,
    profile: &AiProfileView,
    p: &'static Palette,
    cx: &mut Context<SettingsView>,
) -> Div {
    let lang = view.state.language;
    let look = Look::new(view.state.theme, p);
    let blocked = view.state.local_only && !profile.on_device();
    let (place, color, line) = if profile.is_local {
        (StringKey::ProfileLocal, p.accent, p.accent)
    } else {
        (StringKey::ProfileExternal, p.text2, p.border)
    };
    let style = match profile.api_style {
        ApiStyle::Chat => "chat",
        ApiStyle::Responses => "responses",
    };
    let url = profile.base_url.as_str();
    let short = url.split_once("://").map_or(url, |(_, rest)| rest);
    let (key, key_color, key_note) = if profile.has_key {
        ("✓ KEY", p.accent, StringKey::ProfileKeySaved)
    } else {
        ("— KEY", p.text3, StringKey::ProfileNoKey)
    };
    let id = profile.id.clone();
    div()
        .debug_selector(move || format!("provider-row-{i}"))
        .flex()
        .items_center()
        .gap(px(10.))
        .px(px(10.))
        .py(px(7.))
        .border_1()
        .border_color(rgb(p.border))
        .fs_xs()
        .when(blocked, |el| el.opacity(0.55))
        .child(
            div()
                .flex_none()
                .font_weight(FontWeight::MEDIUM)
                .text_color(rgb(p.text))
                .child(profile.name.clone()),
        )
        .child(tag(t(lang, place), color, line))
        .when(profile.managed, |el| {
            let note = t(lang, StringKey::ProfileManagedNote).to_owned();
            el.child(
                tag(t(lang, StringKey::ProfileManaged), p.text, p.border)
                    .id(("prof-managed", i))
                    .tooltip(tooltip_for(note, None, lang)),
            )
        })
        .child(
            div()
                .id(("prof-url", i))
                .flex_1()
                .min_w_0()
                .truncate()
                .text_color(rgb(p.text3))
                .tooltip(tooltip_for(profile.base_url.clone(), None, lang))
                .child(format!("{short} · {style}")),
        )
        .when(blocked, |el| {
            let text = t(lang, StringKey::ProfileBlockedLocalOnly);
            el.child(div().flex_none().text_color(rgb(p.text2)).child(text))
        })
        .child(
            div()
                .id(("prof-key", i))
                .flex_none()
                .text_color(rgb(key_color))
                .tooltip(tooltip_for(t(lang, key_note).to_owned(), None, lang))
                .child(key),
        )
        .child(
            look.text_button("prof-edit", t(lang, StringKey::ProfileEdit))
                .id(("prof-edit", i))
                .debug_selector(move || format!("prof-edit-{i}"))
                .on_click(cx.listener(move |v, _, window, cx| {
                    v.toggle_profile_editor(Some(&id), window, cx);
                })),
        )
}

fn profile_editor(
    view: &SettingsView,
    saved: Option<&AiProfileView>,
    p: &'static Palette,
    cx: &mut Context<SettingsView>,
) -> Div {
    let Some(draft) = &view.profile_draft else {
        return div();
    };
    let lang = view.state.language;
    let look = Look::new(view.state.theme, p);
    let builtin = saved.is_some_and(|profile| profile.builtin);
    let managed = saved.is_some_and(|profile| profile.managed);
    let fixed = builtin || managed;
    let has_key = saved.is_some_and(|profile| profile.has_key);
    let labelled = |key, field: gpui::AnyElement| {
        div()
            .flex()
            .flex_col()
            .gap(px(4.))
            .child(
                div()
                    .fs_base()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(p.text2))
                    .child(t(lang, key)),
            )
            .child(field)
    };
    let name = if managed {
        input_div(&draft.name, "", p).into_any_element()
    } else {
        let focus = view.field(FIELDS[0], cx);
        TextField::bound(&focus, &draft.name, p, cx, |v, text, _| {
            v.edit_profile(|draft| draft.name = text.to_owned());
        })
        .placeholder("Ollama")
        .max_chars(60)
        .compact()
        .into_any_element()
    };
    let url = if fixed {
        input_div(&draft.base_url, "", p).into_any_element()
    } else {
        let focus = view.field(FIELDS[1], cx);
        TextField::bound(&focus, &draft.base_url, p, cx, |v, text, _| {
            v.edit_profile(|draft| {
                draft.base_url = text.to_owned();
                if !draft.local_chosen {
                    draft.is_local = is_loopback_url(text.trim());
                }
            });
        })
        .placeholder("http://127.0.0.1:11434/v1")
        .compact()
        .into_any_element()
    };
    let styles = [
        (ApiStyle::Chat, StringKey::ProfileStyleChat),
        (ApiStyle::Responses, StringKey::ProfileStyleResponses),
    ];
    let chosen = styles
        .iter()
        .position(|(style, _)| *style == draft.api_style);
    let names = styles.map(|(_, name)| t(lang, name).into()).to_vec();
    let style = view
        .boxed_select("profile-style", p, names, chosen, cx, move |v, i, _| {
            v.edit_profile(|draft| draft.api_style = styles[i].0);
        })
        .enabled(!fixed);
    let key = div()
        .flex()
        .items_center()
        .gap(px(8.))
        .child(key_field(view.field(FIELDS[2], cx), view, has_key, p, cx))
        .when(has_key && !builtin, |el| {
            let id = draft.id.clone().unwrap_or_default();
            let label = t(lang, StringKey::ProfileKeyRemove);
            el.child(
                look.text_button("prof-key-remove", label)
                    .on_click(cx.listener(move |_, _, _, cx| {
                        let id = id.clone();
                        cx.emit(SettingsAction::Ai(AiAction::ClearProfileKey { id }));
                    })),
            )
        });

    div()
        .debug_selector(|| "profile-editor".into())
        .flex()
        .flex_col()
        .gap(px(10.))
        .mt(px(4.))
        .p(px(12.))
        .border_1()
        .border_dashed()
        .border_color(rgb(p.border))
        .on_key_down(cx.listener(|v, ev, window, cx| v.profile_key_down(ev, window, cx)))
        .when(managed, |el| {
            el.child(quiet(p, t(lang, StringKey::ProfileManagedNote)).text_color(rgb(p.text2)))
        })
        .child(labelled(StringKey::ProfileName, name))
        .child(labelled(StringKey::ProfileUrl, url))
        .child(labelled(
            StringKey::ProfileStyle,
            div().w(px(260.)).child(style).into_any_element(),
        ))
        .child(labelled(StringKey::ProfileKey, key.into_any_element()))
        .when(!fixed, |el| {
            el.child(local_box(view, draft.is_local, p, cx))
        })
        .when(draft.failed, |el| {
            let text = format!("✗ {}", t(lang, StringKey::ProfileSaveFailed));
            el.child(
                quiet(p, &text)
                    .debug_selector(|| "prof-failed".into())
                    .text_color(rgb(p.danger)),
            )
        })
        .children(draft.test.as_ref().and_then(|test| {
            let (color, text) = match test {
                ProfileTest::Running => return None,
                ProfileTest::Works { models, ms } => (
                    p.accent,
                    fmt(
                        lang,
                        StringKey::ProfileTestOk,
                        &[("n", &models.to_string()), ("ms", &ms.to_string())],
                    ),
                ),
                ProfileTest::Failed(problem) => (p.text2, format!("✗ {problem}")),
            };
            Some(
                quiet(p, &text)
                    .debug_selector(|| "prof-tested".into())
                    .text_color(rgb(color)),
            )
        }))
        .child(editor_buttons(
            view,
            draft,
            saved.is_some() && !fixed,
            p,
            cx,
        ))
}

/// The key is only ever shown as dots and never comes back from the keychain.
fn key_field(
    focus: FocusHandle,
    view: &SettingsView,
    has_key: bool,
    p: &'static Palette,
    cx: &mut Context<SettingsView>,
) -> impl IntoElement {
    let typed = view
        .profile_draft
        .as_ref()
        .map_or(0, |draft| draft.api_key.chars().count());
    let hint = if has_key {
        StringKey::ProfileKeySaved
    } else {
        StringKey::ProfileKeyPh
    };
    let to = focus.clone();
    input_div(&"•".repeat(typed), t(view.state.language, hint), p)
        .bg(rgb(p.raised))
        .id(FIELDS[2])
        .debug_selector(|| FIELDS[2].into())
        .flex_1()
        .min_w_0()
        .overflow_hidden()
        .whitespace_nowrap()
        .track_focus(&focus)
        .focus(|el| el.border_color(rgb(p.accent)))
        .cursor_text()
        .on_click(move |_, window, cx| window.focus(&to, cx))
        .on_key_down(cx.listener(|v, ev: &gpui::KeyDownEvent, _, cx| {
            // The editor around it takes these.
            if matches!(ev.keystroke.key.as_str(), "enter" | "tab" | "escape") {
                return;
            }
            let Some(draft) = &mut v.profile_draft else {
                return;
            };
            if crate::keyboard::edit_form_field(&mut draft.api_key, ev, cx) {
                draft.test = None;
                cx.stop_propagation();
                cx.notify();
            }
        }))
}

fn local_box(
    view: &SettingsView,
    local: bool,
    p: &'static Palette,
    cx: &mut Context<SettingsView>,
) -> impl IntoElement {
    let lang = view.state.language;
    div()
        .id("prof-local")
        .debug_selector(|| "prof-local".into())
        .flex()
        .items_start()
        .gap(px(8.))
        .fs_xs()
        .cursor_pointer()
        .on_click(cx.listener(|v, _, _, cx| {
            v.edit_profile(|draft| {
                draft.is_local = !draft.is_local;
                draft.local_chosen = true;
            });
            cx.notify();
        }))
        .child(Look::new(view.state.theme, p).check_box(local).mt(px(2.)))
        .child(
            div()
                .flex()
                .flex_col()
                .flex_1()
                .min_w_0()
                .gap(px(2.))
                .child(
                    div()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(rgb(p.text))
                        .child(t(lang, StringKey::ProfileIsLocal)),
                )
                .child(help(p, t(lang, StringKey::ProfileIsLocalNote)).fs_xs()),
        )
}

fn editor_buttons(
    view: &SettingsView,
    draft: &ProfileDraft,
    can_delete: bool,
    p: &'static Palette,
    cx: &mut Context<SettingsView>,
) -> Div {
    let lang = view.state.language;
    let look = Look::new(view.state.theme, p);
    let ready = draft.ready();
    let testing = draft.test == Some(ProfileTest::Running);
    let test = if testing {
        "···"
    } else {
        t(lang, StringKey::ProfileTest)
    };
    let close = if draft.id.is_some() {
        StringKey::ProfileClose
    } else {
        StringKey::Cancel
    };
    div()
        .flex()
        .flex_wrap()
        .items_center()
        .gap(px(12.))
        .child(
            strong_button(look, "prof-save", t(lang, StringKey::Save), ready).when(ready, |el| {
                el.on_click(cx.listener(|v, _, _, cx| v.save_profile(false, cx)))
            }),
        )
        .child(plain_button(p, "prof-test", test, ready).when(ready, |el| {
            el.on_click(cx.listener(|v, _, _, cx| v.save_profile(true, cx)))
        }))
        .child(
            look.text_button("prof-close", t(lang, close))
                .on_click(cx.listener(|v, _, _, cx| {
                    v.profile_draft = None;
                    cx.notify();
                })),
        )
        .child(div().flex_1())
        .when(can_delete, |el| {
            let id = draft.id.clone().unwrap_or_default();
            el.child(
                look.text_button("prof-delete", t(lang, StringKey::ProfileDelete))
                    .on_click(cx.listener(move |v, _, _, cx| {
                        v.profile_draft = None;
                        let id = id.clone();
                        cx.emit(SettingsAction::Ai(AiAction::DeleteProfile { id }));
                        cx.notify();
                    })),
            )
        })
}
