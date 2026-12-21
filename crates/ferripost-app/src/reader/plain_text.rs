//! Native plain-text mail renderer.
//!
//! Plain-text mails render as native GPUI text — zero web view overhead.
//! `https://`, `http://` and `mailto:` tokens are auto-linkified; clicks are
//! routed through [`evaluate_link_click`] (`ferripost_core::link_check`), so a
//! punycode, userinfo or bare-IP target still ends in a
//! [`LinkClickDecision::ConfirmSuspicious`] instead of a silent open.

use std::ops::Range;
use std::rc::Rc;
use std::sync::LazyLock;

use gpui::prelude::*;
use gpui::{
    App, HighlightStyle, InteractiveText, StyledText, UnderlineStyle, Window, div, px, rgb,
};
use regex::Regex;

use crate::reader::LinkHandler;
use crate::reader::ReaderEnv;
use crate::reader::webview_bridge::{LinkClickDecision, evaluate_link_click};

/// The auto-link pattern: the renderer's `/(https?:\/\/[^\s<>"]+)/g` plus
/// `mailto:` (the task requires mailto links to be clickable too).
static LINK_PATTERN: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"https?://[^\s<>"]+|mailto:[^\s<>"]+"#).expect("valid link regex")
});

/// One piece of linkified plain text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TextPart {
    Text(String),
    Link(String),
}

/// Splits plain text into text and link parts, like the renderer's
/// `text.split(/(https?:\/\/[^\s<>"]+)/g)`.
pub fn linkify_text(text: &str) -> Vec<TextPart> {
    let mut parts = Vec::new();
    let mut last = 0;
    for found in LINK_PATTERN.find_iter(text) {
        if found.start() > last {
            parts.push(TextPart::Text(text[last..found.start()].to_owned()));
        }
        parts.push(TextPart::Link(found.as_str().to_owned()));
        last = found.end();
    }
    if last < text.len() {
        parts.push(TextPart::Text(text[last..].to_owned()));
    }
    parts
}

/// Auto-linkified plain-text body. Link clicks are classified by
/// [`evaluate_link_click`] and handed to the `on_link` callback (open
/// externally or ask for confirmation first).
pub struct PlainTextBody {
    env: ReaderEnv,
    text: String,
    /// Byte range in `text` plus href for every link, in document order.
    links: Vec<(Range<usize>, String)>,
    strip_tracking: bool,
    on_link: Option<LinkHandler>,
}

impl PlainTextBody {
    pub fn new(
        env: ReaderEnv,
        text: impl Into<String>,
        strip_tracking: bool,
        _cx: &mut Context<Self>,
    ) -> Self {
        let text = text.into();
        let mut links: Vec<(Range<usize>, String)> = Vec::new();
        let mut offset = 0;
        for part in linkify_text(&text) {
            match part {
                TextPart::Text(piece) => offset += piece.len(),
                TextPart::Link(url) => {
                    links.push((offset..offset + url.len(), url.clone()));
                    offset += url.len();
                }
            }
        }
        Self {
            env,
            text,
            links,
            strip_tracking,
            on_link: None,
        }
    }

    pub fn on_link(
        mut self,
        f: impl Fn(&LinkClickDecision, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_link = Some(Rc::new(f));
        self
    }

    /// Sets the link handler after construction (for parent event wiring).
    pub fn set_on_link(&mut self, f: impl Fn(&LinkClickDecision, &mut Window, &mut App) + 'static) {
        self.on_link = Some(Rc::new(f));
    }

    /// The linkified ranges, for tests and for accessibility tooling.
    pub fn links(&self) -> &[(Range<usize>, String)] {
        &self.links
    }
}

impl Render for PlainTextBody {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.env.palette();
        let accent = rgb(p.accent);
        let ranges: Vec<Range<usize>> = self.links.iter().map(|(range, _)| range.clone()).collect();
        let highlights = ranges.iter().map(|range| {
            (
                range.clone(),
                HighlightStyle {
                    color: Some(accent.into()),
                    underline: Some(UnderlineStyle {
                        thickness: px(1.),
                        color: None,
                        wavy: false,
                    }),
                    ..Default::default()
                },
            )
        });
        let styled = StyledText::new(self.text.clone()).with_highlights(highlights);
        let hrefs: Vec<String> = self.links.iter().map(|(_, href)| href.clone()).collect();
        let strip_tracking = self.strip_tracking;
        let on_link = self.on_link.clone();
        let interactive = InteractiveText::new("plain-text-body-links", styled).on_click(
            ranges,
            move |index, window, cx| {
                let Some(href) = hrefs.get(index) else {
                    return;
                };
                // In plain text the anchor text is the URL itself, so a host
                // mismatch is impossible; target risks still apply.
                let decision = evaluate_link_click(href, href, strip_tracking);
                if let Some(callback) = &on_link {
                    callback(&decision, window, cx);
                }
            },
        );
        div()
            .debug_selector(|| "plain-text-body".into())
            .flex()
            .flex_col()
            .text_color(rgb(p.text))
            .child(interactive)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::{Mode, Theme};
    use ferripost_core::Language;
    use ferripost_core::LinkRisk;
    use gpui::TestAppContext;
    use std::cell::RefCell;

    fn env() -> ReaderEnv {
        ReaderEnv::new(Theme::Ferripost, Mode::Light, Language::En)
    }

    #[test]
    fn linkify_splits_urls_and_mailto() {
        let parts = linkify_text("See https://example.com/a?b=1 and mailto:anna@example.com now");
        assert_eq!(
            parts,
            vec![
                TextPart::Text("See ".to_owned()),
                TextPart::Link("https://example.com/a?b=1".to_owned()),
                TextPart::Text(" and ".to_owned()),
                TextPart::Link("mailto:anna@example.com".to_owned()),
                TextPart::Text(" now".to_owned()),
            ]
        );
        // No links: a single text part.
        assert_eq!(
            linkify_text("plain"),
            vec![TextPart::Text("plain".to_owned())]
        );
        // A URL ends at whitespace, <, > and quotes (the renderer's class).
        let parts = linkify_text("<https://example.com>");
        assert_eq!(
            parts,
            vec![
                TextPart::Text("<".to_owned()),
                TextPart::Link("https://example.com".to_owned()),
                TextPart::Text(">".to_owned()),
            ]
        );
    }

    #[gpui::test]
    fn plain_text_body_renders_and_classifies_link_clicks(cx: &mut TestAppContext) {
        let decisions: Rc<RefCell<Vec<LinkClickDecision>>> = Rc::new(RefCell::new(Vec::new()));
        let recorded = decisions.clone();
        let (view, cx) = cx.add_window_view(|_, cx| {
            PlainTextBody::new(
                env(),
                "See https://example.com/p?utm_source=x&id=42 or https://xn--pypal-4ve.com/ now",
                true,
                cx,
            )
            .on_link(move |decision, _, _| {
                recorded.borrow_mut().push(decision.clone());
            })
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("plain-text-body").is_some());
        view.read_with(cx, |view, _| {
            assert_eq!(view.links().len(), 2);
            assert_eq!(
                view.links()[0].1,
                "https://example.com/p?utm_source=x&id=42"
            );
        });

        // Simulate the host routing both clicks through the same classification
        // the InteractiveText callback uses.
        view.read_with(cx, |view, _| {
            for (_, href) in view.links() {
                decisions
                    .borrow_mut()
                    .push(evaluate_link_click(href, href, true));
            }
        });
        let decisions = decisions.borrow();
        assert_eq!(
            decisions[0],
            LinkClickDecision::OpenExternal("https://example.com/p?id=42".to_owned())
        );
        match &decisions[1] {
            LinkClickDecision::ConfirmSuspicious { risks, .. } => {
                assert_eq!(risks, &vec![LinkRisk::Punycode]);
            }
            other => panic!("expected ConfirmSuspicious, got {other:?}"),
        }
    }

    #[gpui::test]
    fn plain_text_body_renders_across_themes_and_modes(cx: &mut TestAppContext) {
        for theme in Theme::ALL {
            for mode in [Mode::Light, Mode::Dark] {
                let env = ReaderEnv::new(theme, mode, Language::De);
                let (view, cx) = cx.add_window_view(|_, cx| {
                    PlainTextBody::new(env, "Zeile eins\nhttps://example.com\nZeile drei", true, cx)
                });
                cx.run_until_parked();
                assert!(
                    cx.debug_bounds("plain-text-body").is_some(),
                    "{theme:?} {mode:?}"
                );
                view.read_with(cx, |view, _| assert_eq!(view.links().len(), 1));
            }
        }
    }
}
