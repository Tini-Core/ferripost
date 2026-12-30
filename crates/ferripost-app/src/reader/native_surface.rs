//! The web view of one mail on a Mac: as high as its content, cut to what is
//! on the screen, and out of the way of menus and dialogs.

use std::sync::Arc;
use std::time::Duration;

use ferripost_macos::webview::{Placement, ViewRect};
use gpui::{Bounds, Context, Corners, Image, ImageFormat, Pixels, RenderImage, Task, Window, px};

use crate::native_cover::NativeCover;
use crate::reader::webview_bridge::{
    HtmlMailHost as _, MailLinkClicked, NativeMailHost, PreparedMailFrame,
};

/// The height until the mail tells its own.
const FIRST_HEIGHT: Pixels = px(120.);

pub(super) struct NativeSurface {
    /// `None` until the rules that block remote content are ready.
    host: Option<NativeMailHost>,
    frame: PreparedMailFrame,
    failed: bool,
    height: Pixels,
    width: Pixels,
    measuring: Task<()>,
    still: Still,
}

/// A picture that stands in for the web view while a dialog is open.
enum Still {
    None,
    Asked,
    /// The place in the mail and its picture. `None` if there is none.
    Taken(Option<(Bounds<Pixels>, Arc<RenderImage>)>),
}

impl NativeSurface {
    pub(super) fn start(
        frame: PreparedMailFrame,
        strip_tracking: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut host = NativeMailHost::new(frame.remote_allowed, strip_tracking);
        let mut clicks = host.link_clicks(frame.srcdoc.clone());
        cx.spawn_in(window, async move |_, cx| {
            while let Some(decision) = clicks.recv().await {
                let clicked = Box::new(MailLinkClicked(decision));
                if cx
                    .update(|window, cx| window.dispatch_action(clicked, cx))
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
        cx.spawn(async move |surface, cx| {
            let ready = host.prepare_native().await.is_ok();
            let _ = surface.update(cx, |surface, cx| {
                surface.host = ready.then_some(host);
                surface.failed = !ready;
                cx.notify();
            });
        })
        .detach();
        Self {
            host: None,
            frame,
            failed: false,
            height: FIRST_HEIGHT,
            width: px(0.),
            measuring: Task::ready(()),
            still: Still::None,
        }
    }

    pub(super) fn failed(&self) -> bool {
        self.failed
    }

    pub(super) fn height(&self) -> Pixels {
        self.height
    }

    /// Shows the mail at `bounds`, as far as it is inside of `visible`.
    pub(super) fn paint(
        &mut self,
        bounds: Bounds<Pixels>,
        visible: Bounds<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let cover = cx.try_global::<NativeCover>().cloned().unwrap_or_default();
        let Some(host) = &mut self.host else {
            return;
        };
        if visible.is_empty() {
            host.set_overlay_active(true);
            return;
        }
        if !cover.dialog {
            if let Still::Taken(Some((_, picture))) =
                std::mem::replace(&mut self.still, Still::None)
            {
                cx.drop_image(picture, Some(window));
            }
        } else if let Still::Taken(picture) = &self.still {
            host.set_overlay_active(true);
            if let Some((area, picture)) = picture {
                let place = Bounds::new(bounds.origin + area.origin, area.size);
                let corners = Corners::default();
                let _ = window.paint_image(place, place, corners, picture.clone(), 0, false);
            }
            return;
        }
        let fresh = !host.bridge.is_mounted();
        let mounted = if fresh {
            host.bridge
                .mount_in_window(window)
                .and_then(|()| host.load_frame(&self.frame))
        } else {
            Ok(())
        };
        let placed = mounted.and_then(|()| {
            host.bridge.place(&Placement {
                content: view_rect(bounds),
                visible: view_rect(visible),
                covers: cover.areas.into_iter().map(view_rect).collect(),
                clicks_blocked: cover.menu || cover.dialog,
            })
        });
        if placed.is_err() {
            self.host = None;
            self.failed = true;
            cx.notify();
            return;
        }
        host.set_overlay_active(false);
        if fresh || self.width != bounds.size.width {
            self.width = bounds.size.width;
            self.follow_height(cx);
        }
        if cover.dialog && matches!(self.still, Still::None) {
            let area = Bounds::new(visible.origin - bounds.origin, visible.size);
            self.take_still(area, cx);
        }
    }

    /// Measures the mail until it has loaded. Its images arrive one by one.
    fn follow_height(&mut self, cx: &mut Context<Self>) {
        self.measuring = cx.spawn(async move |surface, cx| {
            let mut pause = Duration::from_millis(20);
            loop {
                cx.background_executor().timer(pause).await;
                let asked = surface.read_with(cx, |surface, _| {
                    let bridge = &surface.host.as_ref()?.bridge;
                    Some((bridge.is_loading(), bridge.content_height()))
                });
                let Ok(Some((loading, height))) = asked else {
                    return;
                };
                if let Some(height) = height.await {
                    let _ = surface.update(cx, |surface, cx| {
                        let height = px(height as f32).max(px(1.));
                        if surface.height != height {
                            surface.height = height;
                            cx.notify();
                        }
                    });
                }
                if !loading {
                    return;
                }
                pause = (pause * 2).min(Duration::from_millis(500));
            }
        });
    }

    fn take_still(&mut self, area: Bounds<Pixels>, cx: &mut Context<Self>) {
        let Some(host) = &self.host else {
            return;
        };
        self.still = Still::Asked;
        let picture = host.bridge.snapshot(view_rect(area));
        let renderer = cx.svg_renderer();
        cx.spawn(async move |surface, cx| {
            let picture = match picture.await {
                Some(bytes) => {
                    cx.background_executor()
                        .spawn(async move {
                            Image::from_bytes(ImageFormat::Tiff, bytes)
                                .to_image_data(renderer)
                                .ok()
                        })
                        .await
                }
                None => None,
            };
            let _ = surface.update(cx, |surface, cx| {
                // The dialog may be gone already.
                if matches!(surface.still, Still::Asked) {
                    surface.still = Still::Taken(picture.map(|picture| (area, picture)));
                    cx.notify();
                }
            });
        })
        .detach();
    }
}

fn view_rect(bounds: Bounds<Pixels>) -> ViewRect {
    let points = |value: Pixels| f64::from(f32::from(value));
    ViewRect {
        x: points(bounds.origin.x),
        y: points(bounds.origin.y),
        width: points(bounds.size.width),
        height: points(bounds.size.height),
    }
}
