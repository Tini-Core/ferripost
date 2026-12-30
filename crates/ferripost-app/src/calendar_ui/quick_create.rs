//! The small form beside a marked slot of the grid. "More …" opens the full
//! editor with the same draft.

use std::rc::Rc;

use ferripost_core::i18n::StringKey;
use gpui::prelude::*;
use gpui::{
    App, Bounds, Context, FocusHandle, FontWeight, Pixels, Point, Size, Window, anchored, deferred,
    div, point, px, rgb,
};

use super::time_fields::{FormFields, FormView, calendar_select, time_fields};
use super::types::{CalendarSummary, EventForm};
use crate::reader::ReaderEnv;
use crate::text_edit::TextField;
use crate::type_scale::TypeScale as _;
use crate::ui_kit::Look;

const WIDTH: f32 = 320.;
/// Enough for the form without an error line.
const HEIGHT: f32 = 308.;
const EDGE: f32 = 8.;

/// A quick-create callback passing the form.
pub type QuickFormHandler = Rc<dyn Fn(&EventForm, &mut Window, &mut App)>;
/// A quick-create callback.
pub type QuickHandler = Rc<dyn Fn(&mut Window, &mut App)>;

pub struct QuickCreate {
    env: ReaderEnv,
    form: EventForm,
    fields: FormFields,
    calendars: Vec<CalendarSummary>,
    /// The marked slot in the window.
    beside: Bounds<Pixels>,
    title_focus: FocusHandle,
    focused: bool,
    on_save: Option<QuickFormHandler>,
    on_more: Option<QuickFormHandler>,
    on_cancel: Option<QuickHandler>,
}

impl QuickCreate {
    pub fn new(
        env: ReaderEnv,
        form: EventForm,
        calendars: Vec<CalendarSummary>,
        beside: Bounds<Pixels>,
        cx: &mut Context<Self>,
    ) -> Self {
        Self {
            env,
            form,
            fields: FormFields::new(cx),
            calendars,
            beside,
            title_focus: cx.focus_handle(),
            focused: false,
            on_save: None,
            on_more: None,
            on_cancel: None,
        }
    }

    pub fn on_save(mut self, f: impl Fn(&EventForm, &mut Window, &mut App) + 'static) -> Self {
        self.on_save = Some(Rc::new(f));
        self
    }

    pub fn on_more(mut self, f: impl Fn(&EventForm, &mut Window, &mut App) + 'static) -> Self {
        self.on_more = Some(Rc::new(f));
        self
    }

    pub fn on_cancel(mut self, f: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        self.on_cancel = Some(Rc::new(f));
        self
    }

    /// The current draft (for tests / the composition root).
    pub fn form(&self) -> &EventForm {
        &self.form
    }

    fn can_save(&self) -> bool {
        self.form.calendar_id.is_some() && super::validate_form(&self.form).is_none()
    }

    fn save(&self, window: &mut Window, cx: &mut App) {
        if self.can_save()
            && let Some(save) = &self.on_save
        {
            save(&self.form, window, cx);
        }
    }
}

impl FormView for QuickCreate {
    fn parts(&mut self) -> (&mut EventForm, &mut FormFields) {
        (&mut self.form, &mut self.fields)
    }
}

/// Beside the slot, so that it stays visible, or else below it.
fn place(slot: Bounds<Pixels>, window: Size<Pixels>) -> Point<Pixels> {
    let (width, height, edge) = (px(WIDTH), px(HEIGHT), px(EDGE));
    let top = slot.top().min(window.height - height - edge).max(edge);
    if slot.right() + edge + width <= window.width - edge {
        point(slot.right() + edge, top)
    } else if slot.left() - width - edge >= edge {
        point(slot.left() - width - edge, top)
    } else {
        let left = slot.left().min(window.width - width - edge).max(edge);
        let below = slot.bottom() + px(6.);
        point(left, below.min(window.height - height - edge).max(edge))
    }
}

impl gpui::Render for QuickCreate {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if !self.focused {
            self.focused = true;
            window.focus(&self.title_focus, cx);
        }
        self.fields.drop_left_drafts(window);
        let env = self.env.clone();
        let look = Look::new(env.theme, env.palette());
        let p = look.palette;
        let error = super::validate_form(&self.form);
        let can_save = self.can_save();
        let title = TextField::bound(
            &self.title_focus,
            &self.form.summary,
            p,
            cx,
            |quick, text, _| quick.form.summary = text.to_owned(),
        );

        let card = crate::overlays::card::card("quick-create", WIDTH, look)
            .occlude()
            .pt(px(14.))
            .px(px(16.))
            .pb(px(12.))
            .text_color(rgb(p.text))
            .on_key_down(
                cx.listener(|quick, event: &gpui::KeyDownEvent, window, cx| {
                    if event.keystroke.key == "enter" {
                        cx.stop_propagation();
                        quick.save(window, cx);
                    }
                }),
            )
            .child(
                div()
                    .mb(px(8.))
                    .fs_sm()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(p.accent))
                    .child(env.t(StringKey::CvQuickTitle)),
            )
            .child(
                div()
                    .debug_selector(|| "quick-title".into())
                    .font_weight(FontWeight::MEDIUM)
                    .child(title.placeholder(env.t(StringKey::CvTitlePh)).boxed()),
            )
            .child(
                div()
                    .mt(px(10.))
                    .child(time_fields(&env, &self.form, &self.fields, true, cx)),
            )
            .child(div().mt(px(10.)).child(calendar_select(
                &self.calendars,
                false,
                &self.form,
                &self.fields,
                look,
                cx,
            )))
            .children(error.map(|error| {
                div()
                    .mt(px(8.))
                    .fs_xs()
                    .text_color(rgb(p.accent))
                    .child(env.t(error))
            }))
            .child(
                div()
                    .mt(px(12.))
                    .flex()
                    .items_center()
                    .gap(px(12.))
                    .child(
                        look.small_primary("quick-save", env.t(StringKey::CvSave), can_save)
                            .on_click(cx.listener(|quick, _, window, cx| quick.save(window, cx))),
                    )
                    .child(
                        look.text_button("quick-more", env.t(StringKey::CvMoreOptions))
                            .on_click(cx.listener(|quick, _, window, cx| {
                                if let Some(more) = &quick.on_more {
                                    more(&quick.form, window, cx);
                                }
                            })),
                    )
                    .child(div().flex_1())
                    .child(
                        look.text_button("quick-cancel", env.t(StringKey::Cancel))
                            .on_click(cx.listener(|quick, _, window, cx| {
                                if let Some(cancel) = &quick.on_cancel {
                                    cancel(window, cx);
                                }
                            })),
                    ),
            );
        deferred(
            anchored()
                .position(place(self.beside, window.viewport_size()))
                .snap_to_window_with_margin(px(EDGE))
                .child(card),
        )
        .with_priority(1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::size;

    #[test]
    fn stands_beside_the_slot_and_inside_the_window() {
        let window = size(px(1000.), px(700.));
        let slot = |x: f32, y: f32, w: f32| Bounds::new(point(px(x), px(y)), size(px(w), px(40.)));
        assert_eq!(
            place(slot(100., 200., 80.), window),
            point(px(188.), px(200.))
        );
        assert_eq!(
            place(slot(800., 200., 80.), window),
            point(px(472.), px(200.))
        );
        // Near the bottom it moves up.
        assert_eq!(place(slot(100., 600., 80.), window).y, px(384.));
        // A slot over the whole width leaves only the room below.
        assert_eq!(
            place(slot(10., 100., 980.), window),
            point(px(10.), px(146.))
        );
    }
}
