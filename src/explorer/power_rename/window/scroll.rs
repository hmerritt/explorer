use super::*;
use crate::explorer::{constants::*, scrollbar::ScrollbarMetrics};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(in crate::explorer::power_rename) enum Pane {
    Rules,
    Preview,
}

fn metrics(handle: &ScrollHandle) -> Option<ScrollbarMetrics> {
    let size = handle.bounds().size;
    ScrollbarMetrics::new(
        size.width.into(),
        size.height.into(),
        (size.height + handle.max_offset().height).into(),
        (-handle.offset().y).into(),
    )
}

fn set_top(handle: &ScrollHandle, top: f32) {
    handle.set_offset(gpui::point(px(0.), px(-top)));
}

impl PowerRename {
    fn handle(&self, pane: Pane) -> ScrollHandle {
        match pane {
            Pane::Rules => self.body.clone(),
            Pane::Preview => self.table.scroll.0.borrow().base_handle.clone(),
        }
    }

    pub(super) fn scroll_drag(&mut self, e: &MouseMoveEvent, cx: &mut Context<Self>) {
        let Some((pane, grab)) = self.scroll_drag else {
            return;
        };
        if e.pressed_button != Some(MouseButton::Left) {
            self.scroll_drag = None;
            return;
        }
        let handle = self.handle(pane);
        if let Some(m) = metrics(&handle) {
            let y = f32::from(e.position.y - handle.bounds().top());
            set_top(&handle, m.scroll_top_for_thumb_top(y - grab));
            cx.notify();
        }
    }

    // Use the same metrics and colours as the main Explorer view. The scroll
    // handles remain the source of truth for wheel, keyboard and thumb motion.
    pub(super) fn scroll_pane(
        &self,
        pane: Pane,
        content: impl IntoElement,
        cx: &Context<Self>,
    ) -> Div {
        let handle = self.handle(pane);
        let previous = metrics(&handle);
        let mut container = column()
            .relative()
            .flex_1()
            .min_h(px(0.))
            .overflow_hidden()
            .child(content)
            .on_children_prepainted(move |_, w, _| {
                if metrics(&handle) != previous {
                    w.request_animation_frame();
                }
            });
        let Some(m) = previous else { return container };
        let id = match pane {
            Pane::Rules => "rules-scrollbar",
            Pane::Preview => "preview-scrollbar",
        };
        let held = self.scroll_drag.is_some_and(|(p, _)| p == pane);
        let arrow = |label| {
            glyph(label)
                .text_size(px(8.))
                .text_color(rgb(if colors().contrast {
                    colors().text
                } else {
                    SCROLLBAR_ARROW_COLOR
                }))
                .h(px(SCROLLBAR_ARROW_HEIGHT))
                .flex()
                .items_center()
                .justify_center()
        };
        let bar = column()
            .id(id)
            .debug_selector(move || id.to_owned())
            .absolute()
            .right_0()
            .top_0()
            .h_full()
            .w(px(12.))
            .items_center()
            .justify_between()
            .hover(|s| {
                s.bg(rgb(if colors().contrast {
                    colors().surface
                } else {
                    SCROLLBAR_TRACK_BG
                }))
            })
            .child(arrow("\u{E70E}"))
            .child(
                div()
                    .id(match pane {
                        Pane::Rules => "rules-thumb",
                        Pane::Preview => "preview-thumb",
                    })
                    .absolute()
                    .top(px(m.thumb_top))
                    .h(px(m.thumb_height))
                    .w(px(if held {
                        SCROLLBAR_THUMB_HOVER_WIDTH
                    } else {
                        SCROLLBAR_THUMB_WIDTH
                    }))
                    .rounded_full()
                    .bg(rgb(if colors().contrast {
                        colors().text
                    } else if held {
                        SCROLLBAR_THUMB_ACTIVE_BG
                    } else {
                        SCROLLBAR_THUMB_BG
                    }))
                    .hover(|s| {
                        s.bg(rgb(if colors().contrast {
                            colors().text
                        } else {
                            SCROLLBAR_THUMB_HOVER_BG
                        }))
                        .w(px(SCROLLBAR_THUMB_HOVER_WIDTH))
                    }),
            )
            .child(arrow("\u{E70D}"))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, e: &MouseDownEvent, _, cx| {
                    let handle = this.handle(pane);
                    let y = f32::from(e.position.y - handle.bounds().top());
                    if (m.thumb_top..=m.thumb_bottom()).contains(&y) {
                        this.scroll_drag = Some((pane, y - m.thumb_top));
                    } else {
                        let step = if y < m.track_top || y >= m.track_top + m.track_height {
                            36.
                        } else {
                            m.viewport_height * 0.9
                        };
                        set_top(
                            &handle,
                            m.scroll_by(if y < m.thumb_top { -step } else { step }),
                        );
                    }
                    cx.stop_propagation();
                    cx.notify();
                }),
            )
            .on_scroll_wheel(cx.listener(move |this, e: &gpui::ScrollWheelEvent, _, cx| {
                let delta = e.delta.pixel_delta(px(36.));
                set_top(&this.handle(pane), m.scroll_by(-f32::from(delta.y)));
                cx.stop_propagation();
                cx.notify();
            }));
        container = container.child(bar);
        container
    }
}
