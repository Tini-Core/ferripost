//! A box that opens a list of choices, like the native select of a form.

use std::rc::Rc;

use gpui::prelude::*;
use gpui::{AnyElement, App, SharedString, Window, anchored, deferred, div, px, rgb};

use crate::icons::{IconKind, icon};
use crate::one_line::one_line;
use crate::type_scale::TypeScale as _;
use crate::ui_kit::Look;

type Pick = Rc<dyn Fn(usize, &mut Window, &mut App)>;
type Toggle = Rc<dyn Fn(bool, &mut Window, &mut App)>;

/// The view around it keeps whether the list is open.
pub struct Select {
    id: &'static str,
    look: Look,
    options: Vec<SharedString>,
    chosen: Option<usize>,
    open: bool,
    enabled: bool,
    on_toggle: Option<Toggle>,
    on_pick: Option<Pick>,
}

impl Select {
    pub fn new(id: &'static str, look: Look, options: Vec<SharedString>) -> Self {
        Self {
            id,
            look,
            options,
            chosen: None,
            open: false,
            enabled: true,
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
        let id = self.id;
        let rows = self.options.iter().enumerate().map(|(i, label)| {
            let on_pick = self.on_pick.clone();
            div()
                .id((id, i))
                .debug_selector(move || format!("{id}-{i}"))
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
                    .id((id, usize::MAX))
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
        let id = self.id;
        let on_toggle = self.on_toggle.clone();
        let label = self
            .chosen
            .and_then(|i| self.options.get(i).cloned())
            .unwrap_or_default();
        div()
            .id(id)
            .debug_selector(move || id.into())
            .relative()
            .flex()
            .items_center()
            .gap(px(6.))
            .w_full()
            .min_w_0()
            .px(px(10.))
            .py(px(7.))
            .rounded(self.look.control())
            .border_1()
            .border_color(rgb(if self.open { p.border_strong } else { p.border }))
            .bg(rgb(if self.enabled { p.content } else { p.pane }))
            .fs_xs()
            .line_tight()
            .text_color(rgb(if self.enabled { p.text } else { p.text2 }))
            // While it is open, the press beside the list closes it already.
            .when(self.enabled && !self.open, |el| {
                el.cursor_pointer().on_click(move |_, window, cx| {
                    if let Some(toggle) = &on_toggle {
                        toggle(true, window, cx);
                    }
                })
            })
            .child(div().flex_1().min_w_0().child(one_line(label)))
            .child(icon(IconKind::Down, 11., rgb(p.text2)))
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
