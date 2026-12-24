//! A box that opens a list of choices, like the native select of a form.

use std::rc::Rc;

use gpui::prelude::*;
use gpui::{AnyElement, App, FontWeight, SharedString, Window, anchored, deferred, div, px, rgb};

use crate::icons::{IconKind, icon};
use crate::one_line::one_line;
use crate::type_scale::TypeScale as _;
use crate::ui_kit::Look;

type Pick = Rc<dyn Fn(usize, &mut Window, &mut App)>;
type Toggle = Rc<dyn Fn(bool, &mut Window, &mut App)>;

/// The view around it keeps whether the list is open.
pub struct Select {
    id: SharedString,
    look: Look,
    options: Vec<SharedString>,
    chosen: Option<usize>,
    open: bool,
    enabled: bool,
    plain: bool,
    square: bool,
    outlined: bool,
    small: bool,
    on_toggle: Option<Toggle>,
    on_pick: Option<Pick>,
}

impl Select {
    pub fn new(id: impl Into<SharedString>, look: Look, options: Vec<SharedString>) -> Self {
        Self {
            id: id.into(),
            look,
            options,
            chosen: None,
            open: false,
            enabled: true,
            plain: false,
            square: false,
            outlined: false,
            small: false,
            on_toggle: None,
            on_pick: None,
        }
    }

    pub fn chosen(mut self, chosen: Option<usize>) -> Self {
        self.chosen = chosen;
        self
    }

    pub fn open(mut self, open: bool) -> Self {
        self.open = open;
        self
    }

    pub fn enabled(mut self, enabled: bool) -> Self {
        self.enabled = enabled;
        self
    }

    /// Only the text and the arrow, for the right side of a settings row.
    pub fn plain(mut self) -> Self {
        self.plain = true;
        self
    }

    /// Sharp corners, as in the onboarding.
    pub fn square(mut self) -> Self {
        self.square = true;
        self
    }

    /// A stronger line and larger text, as in dialogs.
    pub fn outlined(mut self) -> Self {
        self.outlined = true;
        self
    }

    /// As wide as its text, inside a line of text.
    pub fn small(mut self) -> Self {
        self.small = true;
        self
    }

    /// Called with whether the list should be open from now on.
    pub fn on_toggle(mut self, f: impl Fn(bool, &mut Window, &mut App) + 'static) -> Self {
        self.on_toggle = Some(Rc::new(f));
        self
    }

    /// Called with the position of the choice. The view closes the list.
    pub fn on_pick(mut self, f: impl Fn(usize, &mut Window, &mut App) + 'static) -> Self {
        self.on_pick = Some(Rc::new(f));
        self
    }

    fn menu(&self) -> AnyElement {
        let p = self.look.palette;
        let id = self.id.clone();
        let rows = self.options.iter().enumerate().map(|(i, label)| {
            let on_pick = self.on_pick.clone();
            div()
                .id((id.clone(), i))
                .debug_selector({
                    let id = id.clone();
                    move || format!("{id}-{i}")
                })
                .flex_none()
                .px(px(10.))
                .py(px(5.))
                .fs_xs()
                .text_color(rgb(p.text))
                .when(self.chosen == Some(i), |el| el.bg(rgb(p.selected)))
                .hover(|el| el.bg(rgb(p.selected)))
                .cursor_pointer()
                .on_click(move |_, window, cx| {
                    if let Some(pick) = &on_pick {
                        pick(i, window, cx);
                    }
                })
                .child(label.clone())
        });
        let on_toggle = self.on_toggle.clone();
        let list = self
            .look
            .popup()
            .min_w(px(160.))
            .on_mouse_down_out(move |_, window, cx| {
                if let Some(toggle) = &on_toggle {
                    toggle(false, window, cx);
                }
            })
            .child(
                div()
                    .id((self.id.clone(), usize::MAX))
                    .flex()
                    .flex_col()
                    .max_h(px(260.))
                    .overflow_y_scroll()
                    .py(px(4.))
                    .children(rows),
            );
        div()
            .absolute()
            .top_full()
            .left_0()
            .mt(px(3.))
            .child(
                deferred(anchored().snap_to_window_with_margin(px(8.)).child(list))
                    .with_priority(2),
            )
            .into_any_element()
    }
}

impl RenderOnce for Select {
    fn render(self, _: &mut Window, _: &mut App) -> impl IntoElement {
        let p = self.look.palette;
        let id = self.id.clone();
        let on_toggle = self.on_toggle.clone();
        let label = self
            .chosen
            .and_then(|i| self.options.get(i).cloned())
            .unwrap_or_default();
        div()
            .id(id.clone())
            .debug_selector(move || id.to_string())
            .relative()
            .flex()
            .items_center()
            .gap(px(6.))
            .when(!self.square, |el| el.rounded(self.look.control()))
            .line_tight()
            .map(|el| {
                if self.plain {
                    return el
                        .max_w(px(340.))
                        .px(px(8.))
                        .py(px(5.))
                        .fs_md()
                        .font_weight(FontWeight::MEDIUM)
                        .when(self.enabled, |el| el.hover(|el| el.bg(rgb(p.hover))))
                        .when(self.open, |el| el.bg(rgb(p.hover)));
                }
                el.w_full()
                    .min_w_0()
                    .px(px(10.))
                    .py(px(7.))
                    .when(self.square, |el| el.px(px(13.)).py(px(8.)))
                    .border_1()
                    .border_color(rgb(if self.open { p.border_strong } else { p.border }))
                    .bg(rgb(if self.enabled { p.content } else { p.pane }))
                    .fs_xs()
                    .when(self.small, |el| {
                        el.w_auto()
                            .px(px(4.))
                            .py(px(2.))
                            .gap(px(2.))
                            .font_weight(FontWeight::MEDIUM)
                    })
                    .when(self.outlined, |el| {
                        el.fs_sm().border_color(rgb(p.border_strong))
                    })
            })
            .text_color(rgb(if self.enabled { p.text } else { p.text2 }))
            // While it is open, the press beside the list closes it already.
            .when(self.enabled && !self.open, |el| {
                el.cursor_pointer().on_click(move |_, window, cx| {
                    if let Some(toggle) = &on_toggle {
                        toggle(true, window, cx);
                    }
                })
            })
            // As a block it would sometimes keep its smallest width.
            .child(
                div()
                    .flex()
                    .when(!self.plain, |el| el.flex_1())
                    .min_w_0()
                    .child(one_line(label)),
            )
            .child(icon(IconKind::Down, 14., rgb(p.text2)))
            .when(self.open, |el| el.child(self.menu()))
    }
}

impl IntoElement for Select {
    type Element = gpui::Component<Self>;

    fn into_element(self) -> Self::Element {
        gpui::Component::new(self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::reader::ReaderEnv;
    use crate::theme::{Mode, Theme};
    use gpui::{Context, TestAppContext};

    struct Form {
        open: bool,
        chosen: usize,
    }

    impl Render for Form {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let env = ReaderEnv::new(Theme::Ferripost, Mode::Light, ferripost_core::Language::En);
            let look = Look::new(env.theme, env.palette());
            let (toggle, pick) = (cx.weak_entity(), cx.weak_entity());
            div().p_4().w(px(200.)).child(
                Select::new("choice", look, vec!["One".into(), "Two".into()])
                    .chosen(Some(self.chosen))
                    .open(self.open)
                    .on_toggle(move |open, _, cx| {
                        let _ = toggle.update(cx, |form, cx| {
                            form.open = open;
                            cx.notify();
                        });
                    })
                    .on_pick(move |i, _, cx| {
                        let _ = pick.update(cx, |form, cx| {
                            form.chosen = i;
                            form.open = false;
                            cx.notify();
                        });
                    }),
            )
        }
    }

    #[gpui::test]
    fn opens_picks_and_closes(cx: &mut TestAppContext) {
        let (form, cx) = cx.add_window_view(|_, _| Form {
            open: false,
            chosen: 0,
        });
        let click = |cx: &mut gpui::VisualTestContext, id: &'static str| {
            cx.run_until_parked();
            let at = cx.debug_bounds(id).expect("drawn").center();
            cx.simulate_click(at, gpui::Modifiers::default());
            cx.run_until_parked();
        };
        click(cx, "choice");
        form.read_with(cx, |form, _| assert!(form.open));
        click(cx, "choice-1");
        form.read_with(cx, |form, _| {
            assert_eq!((form.open, form.chosen), (false, 1))
        });
        click(cx, "choice");
        form.read_with(cx, |form, _| assert!(form.open));
        // A second click on the box closes the list and does not reopen it.
        click(cx, "choice");
        form.read_with(cx, |form, _| assert!(!form.open));
    }
}
