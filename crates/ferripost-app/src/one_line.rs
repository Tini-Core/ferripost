//! Text on one line that ends in "…" when there is no room for it.
//!
//! GPUI's own `truncate` measures such text once, often before the width is
//! known, and then cuts it off without the dots. This element asks for the
//! full width, gives way when there is less, and shortens what it draws.

use gpui::{
    App, AvailableSpace, Bounds, Element, ElementId, GlobalElementId, InspectorElementId, LayoutId,
    Pixels, ShapedLine, SharedString, Style, TextAlign, TextStyle, TruncateFrom, Window, px,
    relative, size,
};

/// Text that never wraps.
pub fn one_line(text: impl Into<SharedString>) -> OneLine {
    // A line break would start a second line.
    let text: SharedString = text.into();
    OneLine(if text.contains(['\n', '\r']) {
        text.replace(['\n', '\r'], " ").into()
    } else {
        text
    })
}

pub struct OneLine(SharedString);

fn shape(text: SharedString, style: &TextStyle, window: &Window) -> ShapedLine {
    let size = style.font_size.to_pixels(window.rem_size());
    let runs = [style.to_run(text.len())];
    window.text_system().shape_line(text, size, &runs, None)
}

impl Element for OneLine {
    type RequestLayoutState = ShapedLine;
    type PrepaintState = Option<ShapedLine>;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        _: &mut App,
    ) -> (LayoutId, ShapedLine) {
        let style = window.text_style();
        let line = shape(self.0.clone(), &style, window);
        let height = style.line_height_in_pixels(window.rem_size());
        // Rounded up, so that a line never misses the last fraction of a pixel.
        let full = line.width.ceil();
        let mut layout = Style {
            flex_shrink: 1.,
            max_size: size(relative(1.).into(), gpui::Length::Auto),
            ..Style::default()
        };
        layout.min_size.width = px(0.).into();
        let id = window.request_measured_layout(layout, move |known, available, _, _| {
            let width = known.width.unwrap_or(match available.width {
                AvailableSpace::Definite(room) => full.min(room),
                AvailableSpace::MinContent | AvailableSpace::MaxContent => full,
            });
            size(width, height)
        });
        (id, line)
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        line: &mut ShapedLine,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<ShapedLine> {
        let room = bounds.size.width;
        if line.width <= room + px(0.5) {
            return None;
        }
        let style = window.text_style();
        let font_size = style.font_size.to_pixels(window.rem_size());
        let mut wrapper = cx.text_system().line_wrapper(style.font(), font_size);
        let runs = [style.to_run(self.0.len())];
        let (short, _) = wrapper.truncate_line(self.0.clone(), room, "…", &runs, TruncateFrom::End);
        Some(shape(short, &style, window))
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        line: &mut ShapedLine,
        short: &mut Option<ShapedLine>,
        window: &mut Window,
        cx: &mut App,
    ) {
        let line = short.as_ref().unwrap_or(line);
        // The only failure is a missing glyph in the atlas; the rest is drawn.
        let _ = line.paint(
            bounds.origin,
            bounds.size.height,
            TextAlign::Left,
            None,
            window,
            cx,
        );
    }
}
