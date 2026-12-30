//! Ferris model status shows a 10 px dot in the top bar (green local, purple
//! cloud, red unreachable, grey off) that expands into a status pill on hover or
//! focus; a click opens the AI settings.

use crate::type_scale::TypeScale as _;
use gpui::{AnyElement, App, IntoElement, Window, div, prelude::*, px, rgb};

use ferripost_core::Language;
use ferripost_core::i18n::{StringKey, t};

use crate::icons::{IconKind, icon};
use crate::theme::Palette;

/// The health of Ferris's models.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AiHealth {
    /// off: no model set up · ok: every model in use answers · unreachable: at least one doesn't.
    pub state: AiHealthState,
    /// At least one model in use is a cloud service.
    pub remote: bool,
    pub providers: Vec<AiProvider>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AiHealthState {
    Off,
    Ok,
    Unreachable,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AiProvider {
    pub name: String,
    pub local: bool,
    pub ok: bool,
}

/// green: local and working · purple: a cloud model, working · red: not
/// reachable · grey: off or unknown.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AiStatusTone {
    Local,
    Cloud,
    Down,
    Off,
}

impl AiStatusTone {
    /// The dot color role for the tone.
    pub fn color(self, palette: &Palette) -> u32 {
        match self {
            Self::Local => palette.success,
            Self::Cloud => palette.ferris,
            Self::Down => palette.danger,
            Self::Off => palette.text3,
        }
    }
}

/// One localized line of the status pill: a string key plus optional provider
/// names substituted into `{names}`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StatusLine {
    pub key: StringKey,
    pub names: Option<String>,
}

/// What the top bar dot shows for Ferris's models (`AiStatusView`).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AiStatusView {
    pub tone: AiStatusTone,
    pub label: StatusLine,
    pub status: StatusLine,
}

fn names(providers: &[AiProvider]) -> String {
    providers
        .iter()
        .map(|p| p.name.as_str())
        .collect::<Vec<_>>()
        .join(", ")
}

/// `aiStatusView`: the pure mapping from health to the dot's tone and words.
pub fn ai_status_view(health: Option<&AiHealth>, local_only: bool) -> AiStatusView {
    let local = StatusLine {
        key: if local_only {
            StringKey::LocalOnlyBadge
        } else {
            StringKey::AiStatusLocal
        },
        names: None,
    };
    let Some(health) = health else {
        return AiStatusView {
            tone: AiStatusTone::Off,
            label: local,
            status: StatusLine {
                key: StringKey::AiStatusChecking,
                names: None,
            },
        };
    };
    if health.state == AiHealthState::Off {
        return AiStatusView {
            tone: AiStatusTone::Off,
            label: StatusLine {
                key: StringKey::AiStatusOff,
                names: None,
            },
            status: StatusLine {
                key: StringKey::AiStatusOffHint,
                names: None,
            },
        };
    }
    let cloud: Vec<AiProvider> = health
        .providers
        .iter()
        .filter(|p| !p.local)
        .cloned()
        .collect();
    let label = if health.remote {
        StatusLine {
            key: StringKey::AiStatusCloud,
            names: Some(names(&cloud)),
        }
    } else {
        local
    };
    if health.state == AiHealthState::Unreachable {
        let down: Vec<AiProvider> = health.providers.iter().filter(|p| !p.ok).cloned().collect();
        return AiStatusView {
            tone: AiStatusTone::Down,
            label,
            status: StatusLine {
                key: StringKey::AiStatusUnreachable,
                names: Some(names(&down)),
            },
        };
    }
    AiStatusView {
        tone: if health.remote {
            AiStatusTone::Cloud
        } else {
            AiStatusTone::Local
        },
        label,
        status: StatusLine {
            key: StringKey::AiStatusReady,
            names: None,
        },
    }
}

impl StatusLine {
    fn resolve(&self, lang: Language) -> String {
        match &self.names {
            Some(names) => ferripost_core::i18n::fmt(lang, self.key, &[("names", names)]),
            None => t(lang, self.key).to_owned(),
        }
    }
}

/// The click callback of the status pill (opens Ferris settings page).
pub type AiStatusClick = std::rc::Rc<dyn Fn(&mut Window, &mut App)>;

/// The status dot with its expanding pill (`AiStatus`). Rendered inside the
/// top bar; the click action is wired by the owning view through `on_click`.
///
/// The pill lives in a fixed 28×28 relative slot and is anchored
/// `absolute().right_0()` (`frame.css` `.ai-status-slot`/`.ai-status`): the
/// expanded text grows leftward over the bar, so hovering never shifts the
/// search trigger next to it.
pub fn ai_status(
    view: &AiStatusView,
    lang: Language,
    palette: &Palette,
    on_click: Option<AiStatusClick>,
) -> AnyElement {
    let label = view.label.resolve(lang);
    let status = view.status.resolve(lang);
    let dot_color = rgb(view.tone.color(palette));
    let show_cloud = view.tone == AiStatusTone::Cloud;

    div()
        .id("ai-status-slot")
        .debug_selector(|| "ai-status-slot".into())
        .relative()
        .flex_none()
        .w(px(28.))
        .h(px(28.))
        .child(
            div()
                .id("ai-status")
                .group("ai-status")
                .absolute()
                .top_0()
                .right_0()
                .flex()
                .items_center()
                .justify_center()
                .min_w(px(28.))
                .h(px(28.))
                .px(px(8.))
                .rounded_full()
                .border_1()
                .border_color(gpui::transparent_black())
                .cursor_pointer()
                .hover(|el| {
                    el.bg(rgb(palette.raised))
                        .border_color(rgb(palette.border_strong))
                })
                .on_click(move |_, window, cx| {
                    if let Some(callback) = &on_click {
                        callback(window, cx);
                    }
                })
                .child(
                    div()
                        .w(px(10.))
                        .h(px(10.))
                        .flex_none()
                        .rounded_full()
                        .bg(dot_color)
                        .shadow(vec![gpui::BoxShadow {
                            color: gpui::Hsla::from(dot_color).opacity(0.18),
                            offset: gpui::point(px(0.), px(0.)),
                            blur_radius: px(0.),
                            spread_radius: px(3.),
                            inset: false,
                        }]),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .max_w(px(0.))
                        .overflow_hidden()
                        .opacity(0.)
                        .group_hover("ai-status", |el| el.max_w(px(560.)).opacity(1.).ml_2())
                        .when(show_cloud, |el| {
                            el.child(icon(IconKind::Cloud, 16., rgb(palette.ferris)))
                        })
                        .child(
                            div()
                                .fs_sm()
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .whitespace_nowrap()
                                .text_color(rgb(palette.text))
                                .child(label),
                        )
                        .child(
                            div()
                                .fs_sm()
                                .whitespace_nowrap()
                                .text_color(rgb(palette.text2))
                                .child(status),
                        ),
                ),
        )
        .into_any_element()
}

/// The view wrapper used by the top bar and the headless render tests.
pub struct AiStatus {
    pub health: Option<AiHealth>,
    pub local_only: bool,
}

impl AiStatus {
    pub fn view(&self) -> AiStatusView {
        ai_status_view(self.health.as_ref(), self.local_only)
    }

    pub fn render(
        &self,
        lang: Language,
        palette: &Palette,
        on_click: Option<AiStatusClick>,
    ) -> AnyElement {
        ai_status(&self.view(), lang, palette, on_click)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn provider(name: &str, local: bool, ok: bool) -> AiProvider {
        AiProvider {
            name: name.to_owned(),
            local,
            ok,
        }
    }

    #[test]
    fn no_health_is_off_and_checking() {
        let view = ai_status_view(None, false);
        assert_eq!(view.tone, AiStatusTone::Off);
        assert_eq!(view.label.key, StringKey::AiStatusLocal);
        assert_eq!(view.status.key, StringKey::AiStatusChecking);
        // Local-only changes the label even without health.
        let view = ai_status_view(None, true);
        assert_eq!(view.label.key, StringKey::LocalOnlyBadge);
    }

    #[test]
    fn switched_off_shows_the_off_hint() {
        let health = AiHealth {
            state: AiHealthState::Off,
            remote: false,
            providers: vec![],
        };
        let view = ai_status_view(Some(&health), false);
        assert_eq!(view.tone, AiStatusTone::Off);
        assert_eq!(view.label.key, StringKey::AiStatusOff);
        assert_eq!(view.status.key, StringKey::AiStatusOffHint);
    }

    #[test]
    fn local_ready_is_green() {
        let health = AiHealth {
            state: AiHealthState::Ok,
            remote: false,
            providers: vec![provider("Ferris-3B", true, true)],
        };
        let view = ai_status_view(Some(&health), false);
        assert_eq!(view.tone, AiStatusTone::Local);
        assert_eq!(view.label.key, StringKey::AiStatusLocal);
        assert_eq!(view.status.key, StringKey::AiStatusReady);
    }

    #[test]
    fn cloud_ready_is_purple_with_provider_names() {
        let health = AiHealth {
            state: AiHealthState::Ok,
            remote: true,
            providers: vec![
                provider("Ferris-3B", true, true),
                provider("Cloud", false, true),
            ],
        };
        let view = ai_status_view(Some(&health), false);
        assert_eq!(view.tone, AiStatusTone::Cloud);
        assert_eq!(view.label.key, StringKey::AiStatusCloud);
        assert_eq!(view.label.names.as_deref(), Some("Cloud"));
    }

    #[test]
    fn unreachable_is_red_and_names_the_down_providers() {
        let health = AiHealth {
            state: AiHealthState::Unreachable,
            remote: true,
            providers: vec![
                provider("Ferris-3B", true, true),
                provider("Cloud", false, false),
            ],
        };
        let view = ai_status_view(Some(&health), false);
        assert_eq!(view.tone, AiStatusTone::Down);
        assert_eq!(view.status.key, StringKey::AiStatusUnreachable);
        assert_eq!(view.status.names.as_deref(), Some("Cloud"));
    }
}
