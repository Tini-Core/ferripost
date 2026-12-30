//! The small controls that every view shares: key hints, buttons, popups.

use crate::chrome::{card_radius, control_radius};
use crate::corners::Corners as _;
use crate::icons::{IconKind, icon_with_stroke};
use crate::theme::{Palette, Theme};
use crate::type_scale::{TypeScale as _, kbd_font};
use gpui::{
    AnyElement, App, Bounds, BoxShadow, Div, ElementId, FontWeight, InteractiveElement as _,
    IntoElement, ParentElement as _, Pixels, ScrollHandle, SharedString, Stateful,
    StatefulInteractiveElement as _, Styled as _, Window, canvas, div, hsla, point,
    prelude::FluentBuilder as _, px, rgb,
};
use std::cell::Cell;
use std::rc::Rc;

/// Colors and shapes of the active theme.
#[derive(Clone, Copy)]
pub struct Look {
    pub palette: &'static Palette,
    pub theme: Theme,
}

/// Watches a text field for the moment it loses the keyboard. That belongs to a
/// window, and a view can outlive its window and be shown in the next one.
#[derive(Default)]
pub struct BlurWatch(Option<(gpui::WindowId, gpui::Subscription)>);

impl BlurWatch {
    /// To be called in every `render`. Watches once per window.
    pub fn keep(
        &mut self,
        window: &mut Window,
        watch: impl FnOnce(&mut Window) -> gpui::Subscription,
    ) {
        let id = window.window_handle().window_id();
        if self.0.as_ref().is_none_or(|(watched, _)| *watched != id) {
            self.0 = Some((id, watch(window)));
        }
    }
}

impl Look {
    pub fn new(theme: Theme, palette: &'static Palette) -> Self {
        Self { palette, theme }
    }

    pub fn control(self) -> gpui::Pixels {
        px(control_radius(self.theme))
    }

    pub fn card(self) -> gpui::Pixels {
        px(card_radius(self.theme))
    }

    /// The frame of a card that floats above a dimmed window.
    pub fn overlay(self) -> Div {
        let p = self.palette;
        let dark = p.content & 0xff < 0x80;
        div()
            .corner(8.)
            .border_1()
            .border_color(rgb(p.border))
            .when(!dark, |el| el.shadow(drop_shadow(8., 28., 0.18)))
    }

    /// A 4 px corner for chips and key hints, square in the Paper theme.
    pub fn small(self) -> gpui::Pixels {
        px(if self.theme == Theme::Paper { 0. } else { 4. })
    }

    /// A key hint in its box.
    pub fn kbd(self, label: impl Into<SharedString>) -> Div {
        div()
            .flex_none()
            .px(px(5.))
            .border_1()
            .border_color(rgb(self.palette.border_strong))
            .rounded(self.small())
            .font_family(kbd_font(self.theme))
            .font_weight(FontWeight::MEDIUM)
            .fs_xs()
            .line_height(px(18.))
            .whitespace_nowrap()
            .text_color(rgb(self.palette.text2))
            .child(label.into())
    }

    /// The frame of a menu or suggestion list that floats above the view.
    pub fn popup(self) -> Div {
        div()
            .rounded(self.control())
            .border_1()
            .border_color(rgb(self.palette.border))
            .bg(rgb(self.palette.content))
            .shadow(drop_shadow(2., 8., 0.12))
            .overflow_hidden()
            .occlude()
            .child(crate::native_cover::menu())
    }

    /// A borderless square button with one icon.
    pub fn icon_button(
        self,
        id: impl Into<ElementId>,
        kind: IconKind,
        icon_size: f32,
        size: f32,
        active: bool,
    ) -> Stateful<Div> {
        let p = self.palette;
        div()
            .id(id)
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .size(px(size))
            .rounded(self.control())
            .cursor_pointer()
            .hover(|el| el.bg(rgb(p.hover)))
            .when(active, |el| el.bg(rgb(p.accent_subtle)))
            .child(icon_with_stroke(
                kind,
                icon_size,
                1.75,
                rgb(if active { p.accent } else { p.text2 }),
            ))
    }
}

/// A soft black shadow below something, with the numbers of a CSS
/// `box-shadow`. GPUI takes the standard deviation, which is half of what CSS
/// calls the blur.
pub fn drop_shadow(y: f32, blur: f32, opacity: f32) -> Vec<BoxShadow> {
    vec![BoxShadow {
        color: hsla(0., 0., 0., opacity),
        offset: point(px(0.), px(y)),
        blur_radius: px(blur / 2.),
        spread_radius: px(0.),
        inset: false,
    }]
}

/// The small buttons inside panels. The caller adds the click handler.
impl Look {
    /// The filled button of a panel, 28 px high.
    pub fn small_primary(self, id: &'static str, label: &str, enabled: bool) -> Stateful<Div> {
        let p = self.palette;
        self.small_frame(id, label)
            .px(px(14.))
            .py(px(5.))
            .gap(px(6.))
            .rounded(self.control())
            .fs_sm()
            .when(enabled, |el| {
                el.bg(rgb(p.accent))
                    .border_color(rgb(p.accent))
                    .text_color(rgb(p.on_accent))
                    .hover(|el| el.bg(rgb(p.accent_hover)))
                    .cursor_pointer()
            })
            .when(!enabled, |el| {
                el.border_color(rgb(p.border)).text_color(rgb(p.text3))
            })
    }

    /// The box of a checkbox. The row around it takes the click.
    pub fn check_box(self, on: bool) -> Div {
        let p = self.palette;
        div()
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .size(px(13.))
            .corner(2.)
            .border_1()
            .border_color(rgb(if on { p.accent } else { p.text3 }))
            .when(on, |el| {
                let tick = icon_with_stroke(IconKind::Check, 10., 2.5, rgb(p.on_accent));
                el.bg(rgb(p.accent)).child(tick)
            })
    }

    /// A plain framed button for the text beside it.
    pub fn small_outline(self, id: &'static str, label: &str) -> Stateful<Div> {
        let p = self.palette;
        self.small_frame(id, label)
            .px(px(8.))
            .py(px(2.))
            .fs_xs()
            .border_color(rgb(p.border))
            .text_color(rgb(p.text2))
            .hover(|el| el.bg(rgb(p.hover)))
            .cursor_pointer()
    }

    /// A button that looks like the text around it.
    pub fn text_button(self, id: &'static str, label: &str) -> Stateful<Div> {
        let p = self.palette;
        div()
            .id(id)
            .debug_selector(move || id.into())
            .flex_none()
            .py(px(3.))
            .fs_xs()
            .line_tight()
            .text_color(rgb(p.text2))
            .hover(|el| el.text_color(rgb(p.text)))
            .cursor_pointer()
            .child(SharedString::from(label.to_owned()))
    }

    fn small_frame(self, id: &'static str, label: &str) -> Stateful<Div> {
        div()
            .id(id)
            .debug_selector(move || id.into())
            .flex_none()
            .flex()
            .items_center()
            .border_1()
            .line_tight()
            .font_weight(FontWeight::MEDIUM)
            .whitespace_nowrap()
            .child(SharedString::from(label.to_owned()))
    }
}

/// How prominent a labelled button is.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ButtonKind {
    /// The one main action of a view.
    Primary,
    /// Other actions with a border.
    Outline,
    /// Side actions without a frame.
    Quiet,
}

/// A labelled button, 34 px high, with an optional icon and key hint.
pub struct Button {
    look: Look,
    id: SharedString,
    kind: ButtonKind,
    label: SharedString,
    icon: Option<IconKind>,
    accent_icon: bool,
    kbd: Option<SharedString>,
    enabled: bool,
    dialog: bool,
}

type ClickHandler = Rc<dyn Fn(&mut Window, &mut App)>;

impl Button {
    pub fn new(
        look: Look,
        kind: ButtonKind,
        id: impl Into<SharedString>,
        label: impl Into<SharedString>,
    ) -> Self {
        Self {
            look,
            id: id.into(),
            kind,
            label: label.into(),
            icon: None,
            accent_icon: false,
            kbd: None,
            enabled: true,
            dialog: false,
        }
    }

    pub fn icon(mut self, icon: IconKind) -> Self {
        self.icon = Some(icon);
        self
    }

    /// Draws the icon in the accent color.
    pub fn accent_icon(mut self) -> Self {
        self.accent_icon = true;
        self
    }

    pub fn kbd(mut self, kbd: impl Into<SharedString>) -> Self {
        self.kbd = Some(kbd.into());
        self
    }

    pub fn enabled(mut self, enabled: bool) -> Self {
        self.enabled = enabled;
        self
    }

    /// The slightly smaller size of the buttons in dialogs.
    pub fn dialog(mut self) -> Self {
        self.dialog = true;
        self
    }

    pub fn on_click(self, handler: impl Fn(&mut Window, &mut App) + 'static) -> Stateful<Div> {
        let handler: ClickHandler = Rc::new(handler);
        let (p, look) = (self.look.palette, self.look);
        let text = match self.kind {
            ButtonKind::Primary => p.on_accent,
            ButtonKind::Outline => p.text,
            ButtonKind::Quiet => p.text2,
        };
        let icon_color = if self.accent_icon { p.accent } else { text };
        let quiet = self.kind == ButtonKind::Quiet;
        let selector = self.id.clone();
        div()
            .id(self.id)
            .debug_selector(move || selector.to_string())
            .flex_none()
            .flex()
            .items_center()
            .gap(px(7.))
            .h(px(match (self.dialog, quiet) {
                (true, _) => 32.,
                (_, true) => 30.,
                _ => 34.,
            }))
            .px(px(match self.kind {
                ButtonKind::Primary if !self.dialog => 14.,
                ButtonKind::Primary => 12.,
                ButtonKind::Outline => 12.,
                ButtonKind::Quiet => 7.,
            }))
            .rounded(look.control())
            .fs_sm()
            .font_weight(match self.kind {
                ButtonKind::Primary => FontWeight::SEMIBOLD,
                _ => FontWeight::MEDIUM,
            })
            .whitespace_nowrap()
            .text_color(rgb(text))
            .map(|el| match self.kind {
                ButtonKind::Primary => el.bg(rgb(p.accent)),
                ButtonKind::Outline => el
                    .border_1()
                    .border_color(rgb(p.border_strong))
                    .bg(rgb(p.content)),
                ButtonKind::Quiet => el,
            })
            .when(!self.enabled, |el| el.opacity(0.42))
            .when(self.enabled, |el| {
                el.cursor_pointer()
                    .hover(|el| match self.kind {
                        ButtonKind::Primary => el.bg(rgb(p.accent_hover)),
                        _ => el.bg(rgb(p.hover)).text_color(rgb(p.text)),
                    })
                    .on_click(move |_, window, cx| handler(window, cx))
            })
            .when_some(self.icon, |el, kind| {
                el.child(icon_with_stroke(kind, 16., 1.9, rgb(icon_color)))
            })
            .child(self.label)
            .when_some(self.kbd, |el, kbd| {
                el.child(
                    div()
                        .fs_xs()
                        .font_weight(FontWeight::MEDIUM)
                        .font_family(kbd_font(look.theme))
                        .opacity(0.8)
                        .child(kbd),
                )
            })
    }
}

/// Tells `report` how wide the parent is, for controls that drop their labels
/// in narrow frames. `report` runs after layout, so it must only store the
/// width when it matters.
pub fn measure_width(report: impl FnOnce(f32, &mut App) + 'static) -> AnyElement {
    canvas(
        move |bounds, _, cx| {
            let width = f32::from(bounds.size.width);
            cx.defer(move |cx| report(width, cx));
        },
        |_, _, _, _| {},
    )
    .absolute()
    .inset_0()
    .into_any_element()
}

/// Tells the view where its parent element is in the window. `store` returns
/// whether the view has to be drawn again because of it.
pub fn measure<V: 'static>(
    cx: &gpui::Context<V>,
    store: impl FnOnce(&mut V, Bounds<Pixels>) -> bool + 'static,
) -> AnyElement {
    let view = cx.weak_entity();
    canvas(
        move |bounds, _, cx| {
            cx.defer(move |cx| {
                let _ = view.update(cx, |view, cx| {
                    if store(view, bounds) {
                        cx.notify();
                    }
                });
            });
        },
        |_, _, _, _| {},
    )
    .absolute()
    .inset_0()
    .into_any_element()
}

/// Asks the page around an element to scroll to it, once per `wanted`. The
/// element must be `relative`, and the page needs [`follow_requests`].
pub fn show_once(wanted: &Rc<Cell<bool>>) -> impl IntoElement + use<> {
    let wanted = Rc::clone(wanted);
    canvas(
        move |bounds, window, _| {
            if wanted.take() {
                window.request_autoscroll(bounds);
            }
        },
        |_, (), _, _| {},
    )
    .absolute()
    .size_full()
}

/// The last child of a page that scrolls: brings what asked for it into view,
/// if it isn't already.
pub fn follow_requests(scroll: &ScrollHandle) -> impl IntoElement + use<> {
    let scroll = scroll.clone();
    canvas(
        move |_, window, cx| {
            let Some(target) = window.take_autoscroll() else {
                return;
            };
            let (page, margin) = (scroll.bounds(), px(16.));
            let below = (target.bottom() + margin - page.bottom()).max(px(0.));
            let above = (page.top() + margin - target.top()).max(px(0.));
            if below == above {
                return;
            }
            let offset = (scroll.offset().y - below + above).clamp(-scroll.max_offset().y, px(0.));
            window.defer(cx, move |window, _| {
                scroll.set_offset(gpui::point(px(0.), offset));
                window.refresh();
            });
        },
        |_, (), _, _| {},
    )
}

/// Turns a view method into a click handler that also redraws the view.
pub trait ListenerAction<V> {
    fn listener_action(
        &self,
        act: impl Fn(&mut V, &mut gpui::Context<V>) + 'static,
    ) -> impl Fn(&mut Window, &mut App) + 'static;
}

impl<V: 'static> ListenerAction<V> for gpui::Context<'_, V> {
    fn listener_action(
        &self,
        act: impl Fn(&mut V, &mut gpui::Context<V>) + 'static,
    ) -> impl Fn(&mut Window, &mut App) + 'static {
        let view = self.weak_entity();
        move |_, cx| {
            // The view may be gone when its last click arrives.
            let _ = view.update(cx, |view, cx| {
                act(view, cx);
                cx.notify();
            });
        }
    }
}

/// A view inside a window, where it takes its own height. GPUI stretches the
/// view that a test opens as the window itself.
#[cfg(test)]
pub struct Hosted<V>(pub gpui::Entity<V>);

#[cfg(test)]
impl<V: gpui::Render> gpui::Render for Hosted<V> {
    fn render(&mut self, _: &mut Window, _: &mut gpui::Context<Self>) -> impl gpui::IntoElement {
        div().child(self.0.clone())
    }
}
