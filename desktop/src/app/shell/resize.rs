//! The splitter is an overlay, so its hit area does not consume page width.
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::prelude::*;
use gpui_kit::{
    canvas, div, px, Context, CursorStyle, IntoElement, MouseButton, MouseMoveEvent, Pixels,
    TestSupportExt as _,
};

use crate::app::{theme, ConsoleApp};

pub(crate) fn grip(
    edge: Pixels,
    min: f32,
    max: f32,
    dragging: bool,
    cx: &mut Context<ConsoleApp>,
) -> impl IntoElement {
    let app = cx.weak_entity();
    let ink = cx.theme().muted_foreground;
    let active = cx.theme().primary;
    div()
        .id("sidebar-resize")
        .test_support()
        .aria_label("拖动调整侧栏宽度，双击恢复默认")
        .group("sidebar-grip")
        .absolute()
        .top_0()
        .bottom_0()
        .left(edge - px(4.))
        .w(px(8.))
        .flex()
        .items_center()
        .justify_center()
        .occlude()
        .cursor(CursorStyle::ResizeLeftRight)
        .child(
            div()
                .w(px(2.))
                .h(px(32.))
                .rounded_full()
                .when(dragging, |bar| bar.bg(active))
                .when(!dragging, |bar| {
                    bar.group_hover("sidebar-grip", |h| h.bg(ink))
                }),
        )
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |app, event: &gpui_kit::MouseDownEvent, _, cx| {
                app.rail.cancel(true);
                if event.click_count == 2 {
                    app.rail_grab = None;
                    app.rail_width = theme::SIDEBAR_EXPANDED_WIDTH;
                } else {
                    app.rail_grab = Some(f32::from(event.position.x - edge));
                }
                cx.notify();
                cx.stop_propagation();
            }),
        )
        .child(
            canvas(
                |_, _, _| (),
                move |_, _, window, _| {
                    // Capture moves and release even over an occluding chart, table
                    // or modal. Do not steal input before a real drag has started.
                    let moving = app.clone();
                    window.on_mouse_event(move |e: &MouseMoveEvent, phase, _, cx| {
                        if !phase.capture() {
                            return;
                        }
                        let Some(owner) = moving.upgrade() else {
                            return;
                        };
                        let Some(offset) = owner.read(cx).rail_grab else {
                            return;
                        };
                        owner.update(cx, |app, cx| {
                            if e.pressed_button != Some(MouseButton::Left) {
                                app.rail_grab = None;
                                cx.notify();
                                return;
                            }
                            let width = (f32::from(e.position.x) - offset).clamp(min, max);
                            if app.rail_width != width {
                                app.rail_width = width;
                                cx.notify();
                            }
                            cx.stop_propagation();
                        });
                    });
                    window.on_mouse_event(move |e: &gpui_kit::MouseUpEvent, phase, _, cx| {
                        if !phase.capture() || e.button != MouseButton::Left {
                            return;
                        }
                        let Some(owner) = app.upgrade() else { return };
                        if owner.read(cx).rail_grab.is_some() {
                            owner.update(cx, |app, cx| {
                                app.rail_grab = None;
                                cx.notify();
                            });
                        }
                    });
                },
            )
            .absolute()
            .size_full(),
        )
}
