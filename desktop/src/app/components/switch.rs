//! Keep GPUI's switch role, keyboard activation and focus model. Only the
//! track and thumb are specific to the desktop console.
use std::rc::Rc;
use std::time::Instant;

use gpui_kit::base::Switch as BaseSwitch;
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::prelude::*;
use gpui_kit::{
    div, px, App, IntoElement, MouseButton, RenderOnce, SharedString, TestSupportExt as _, Window,
};

use crate::app::theme;

#[derive(Clone, Copy)]
struct Slide {
    from: f32,
    to: f32,
    started: Option<Instant>,
}

impl Slide {
    fn at(to: f32) -> Self {
        Self {
            from: to,
            to,
            started: None,
        }
    }

    fn value(&mut self, to: f32, window: &mut Window, cx: &App) -> f32 {
        let progress = theme::progress(self.started, 167, window, cx);
        let current = self.from + (self.to - self.from) * progress;
        if !theme::motion_enabled(cx) {
            *self = Self::at(to);
            return to;
        }
        if to != self.to {
            *self = Self {
                from: current,
                to,
                started: Some(Instant::now()),
            };
            window.request_animation_frame();
        } else if progress == 1. {
            self.started = None;
        }
        current
    }
}

struct State {
    position: Slide,
    hover: Slide,
    press: Slide,
    over: bool,
    held: bool,
}

impl State {
    fn new(checked: bool) -> Self {
        Self {
            position: Slide::at(checked as u8 as f32),
            hover: Slide::at(0.),
            press: Slide::at(0.),
            over: false,
            held: false,
        }
    }
}

#[derive(IntoElement)]
pub(crate) struct Switch {
    id: SharedString,
    name: SharedString,
    checked: bool,
    disabled: bool,
    changed: Option<Rc<dyn Fn(&bool, &mut Window, &mut App)>>,
}

impl Switch {
    pub(crate) fn new(id: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            name: SharedString::default(),
            checked: false,
            disabled: false,
            changed: None,
        }
    }
    pub(crate) fn checked(mut self, value: bool) -> Self {
        self.checked = value;
        self
    }
    pub(crate) fn disabled(mut self, value: bool) -> Self {
        self.disabled = value;
        self
    }
    pub(crate) fn accessibility_label(mut self, label: impl Into<SharedString>) -> Self {
        self.name = label.into();
        self
    }
    pub(crate) fn on_change(
        mut self,
        handler: impl Fn(&bool, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.changed = Some(Rc::new(handler));
        self
    }
}

impl RenderOnce for Switch {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let id = self.id;
        let focus = window
            .use_keyed_state(format!("{id}-focus"), cx, |_, cx| cx.focus_handle())
            .read(cx)
            .clone();
        let keyboard = focus.is_focused(window) && window.last_input_was_keyboard();
        let state =
            window.use_keyed_state(format!("{id}-motion"), cx, |_, _| State::new(self.checked));
        let (position, hover, press) = state.update(cx, |state, cx| {
            if self.disabled {
                *state = State::new(self.checked);
            }
            (
                state.position.value(self.checked as u8 as f32, window, cx),
                state
                    .hover
                    .value((state.over || state.held) as u8 as f32, window, cx),
                state.press.value(state.held as u8 as f32, window, cx),
            )
        });
        let h = 12. + 2. * hover;
        let w = h + 3. * press;
        // Leave the same clearance at either stop as the thumb stretches.
        let x = (20. - h) / 2. + position * (20. - (w - h));
        let tokens = cx.theme();
        let knob = if self.checked {
            tokens.primary_foreground
        } else {
            tokens.muted_foreground
        };
        let track = div()
            .id(format!("{id}-track"))
            .test_support()
            .relative()
            .w(px(40.))
            .h(px(20.))
            .rounded_full()
            .when(self.checked, |d| d.bg(tokens.primary))
            .when(!self.checked, |d| {
                d.child(
                    div()
                        .absolute()
                        .inset_0()
                        .rounded_full()
                        .border_1()
                        .border_color(tokens.muted_foreground.opacity(0.82))
                        .bg(tokens.foreground.opacity(0.04 + 0.04 * hover)),
                )
            })
            .child(
                div()
                    .id(format!("{id}-thumb"))
                    .test_support()
                    .absolute()
                    .rounded_full()
                    .left(px(x))
                    .top(px((20. - h) / 2.))
                    .w(px(w))
                    .h(px(h))
                    .bg(knob),
            );
        let down = state.clone();
        let up = state.clone();
        let outside = state.clone();
        BaseSwitch::new(id)
            .accessibility_label(self.name)
            .checked(self.checked)
            .disabled(self.disabled)
            .track_focus(&focus)
            .flex()
            .flex_none()
            .justify_center()
            .items_center()
            .w(px(48.))
            .h(px(32.))
            .rounded_md()
            .when(keyboard, |s| s.bg(tokens.foreground.opacity(0.12)))
            .when(self.disabled, |s| s.opacity(0.44))
            .when(!self.disabled, |s| {
                s.cursor_pointer()
                    .on_hover(move |over, _, cx| {
                        state.update(cx, |s, cx| {
                            s.over = *over;
                            if !*over {
                                s.held = false;
                            }
                            cx.notify();
                        })
                    })
                    .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                        down.update(cx, |s, cx| {
                            s.held = true;
                            cx.notify();
                        })
                    })
                    .on_mouse_up(MouseButton::Left, move |_, _, cx| {
                        up.update(cx, |s, cx| {
                            s.held = false;
                            cx.notify();
                        })
                    })
                    .on_mouse_up_out(MouseButton::Left, move |_, _, cx| {
                        if outside.read(cx).held {
                            outside.update(cx, |s, cx| {
                                s.held = false;
                                cx.notify();
                            })
                        }
                    })
            })
            .when_some(self.changed, |s, change| {
                s.on_change(move |next, _, w, cx| change(&next, w, cx))
            })
            .child(track)
    }
}
