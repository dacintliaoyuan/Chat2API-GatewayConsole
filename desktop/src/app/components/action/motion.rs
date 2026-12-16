//! One clock per rendered action. Repainting the view never restarts it.
use std::f32::consts::{PI, TAU};
use std::time::{Duration, Instant};

use gpui_kit::assets::IconName;
use gpui_kit::component::Icon;
use gpui_kit::prelude::*;
use gpui_kit::{point, px, radians, size, App, Entity, MouseButton, Transformation, Window};

// One readable turn for tool feedback, independent of the data request.
const TURN: Duration = Duration::from_millis(620);
const NUDGE: Duration = Duration::from_millis(220);

#[derive(Default)]
pub(super) struct Feedback {
    entered: bool,
    held: bool,
    started: Option<Instant>,
}

impl Feedback {
    fn hover(&mut self, over: bool, now: Instant) {
        if over && !self.entered && self.started.is_none() {
            self.started = Some(now);
        }
        self.entered = over;
        if !over {
            self.held = false;
        }
    }

    pub(super) fn activate(&mut self, now: Instant) {
        self.started.get_or_insert(now);
        self.held = false;
    }

    fn sample(&mut self, icon: IconName, now: Instant, busy: bool, enabled: bool) -> Option<f32> {
        if !enabled {
            self.started = None;
            self.entered = false;
            self.held = false;
            return None;
        }
        if busy {
            self.activate(now);
        }
        let start = self.started?;
        let duration = if icon == IconName::RefreshCw {
            TURN
        } else {
            NUDGE
        };
        let elapsed = now.saturating_duration_since(start);
        if elapsed >= duration && !busy {
            self.started = None;
            return None;
        }
        // A busy read can span arbitrarily many frames. Keep only the
        // current turn so completion settles at the next upright position.
        let within = Duration::from_nanos((elapsed.as_nanos() % duration.as_nanos()) as u64);
        if elapsed >= duration {
            self.started = Some(now - within);
        }
        Some(within.as_secs_f32() / duration.as_secs_f32())
    }

    pub(super) fn icon(
        &mut self,
        icon: IconName,
        busy: bool,
        enabled: bool,
        window: &mut Window,
    ) -> Icon {
        let phase = self.sample(icon, Instant::now(), busy, enabled);
        if phase.is_some() {
            window.request_animation_frame();
        }
        let glyph = Icon::from(icon);
        if phase.is_none() && !self.held {
            return glyph;
        }
        glyph.transform(transform(icon, phase.unwrap_or_default(), self.held))
    }
}

fn transform(icon: IconName, phase: f32, held: bool) -> Transformation {
    use IconName::*;
    let pulse = (PI * (1. - (1. - phase).powi(2))).sin();
    let mut scale = if held { 0.91 } else { 1. };
    let mut rotation = 0.;
    let (mut x, mut y) = (0., 0.);
    match icon {
        RefreshCw => rotation = TAU * phase,
        Settings => rotation = (PI / 3.) * pulse,
        Undo2 => rotation = -0.32 * pulse,
        ArrowRight | ChevronRight | PanelLeftOpen => x = 2. * pulse,
        ArrowLeft | ChevronLeft | PanelLeftClose => x = -2. * pulse,
        ArrowDown | ChevronDown | Download | WindowMinimize => y = 2. * pulse,
        ArrowUp | ChevronUp => y = -2. * pulse,
        X | Close | WindowClose => rotation = 0.18 * pulse,
        ChartPie => rotation = -0.24 * pulse,
        _ => scale *= 1. + 0.09 * pulse,
    }
    Transformation::scale(size(scale, scale))
        .with_rotation(radians(rotation))
        .with_translation(point(px(x), px(y)))
}

pub(super) fn track<T: StatefulInteractiveElement>(element: T, state: Entity<Feedback>) -> T {
    let down = state.clone();
    let up = state.clone();
    let outside = state.clone();
    let set_held = |state: &Entity<Feedback>, value, cx: &mut App| {
        state.update(cx, |data, cx| {
            if data.held != value {
                data.held = value;
                cx.notify();
            }
        });
    };
    element
        .on_hover(move |over, _, cx| {
            state.update(cx, |data, cx| {
                data.hover(*over, Instant::now());
                cx.notify();
            });
        })
        .on_mouse_down(MouseButton::Left, move |_, _, cx| set_held(&down, true, cx))
        // Window controls can hide the view and stop the click during
        // bubbling. Release the glyph before the click can consume mouse-up.
        .capture_any_mouse_up(move |event, _, cx| {
            if event.button == MouseButton::Left {
                set_held(&up, false, cx);
            }
        })
        .on_mouse_up_out(MouseButton::Left, move |_, _, cx| {
            if outside.read(cx).held {
                set_held(&outside, false, cx);
            }
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[gpui_kit::test]
    fn releasing_a_button_that_stops_clicks_clears_its_pressed_feedback(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        use gpui_kit::base::Root;
        use gpui_kit::test::TestWindowExt as _;
        use gpui_kit::{div, AppContext, Context, Render, VisualTestContext};
        use std::{cell::Cell, rc::Rc};

        struct Close(Entity<Feedback>, Rc<Cell<bool>>);
        impl Render for Close {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                let clicked = self.1.clone();
                let button = div().id("close").size(px(44.)).on_click(move |_, _, cx| {
                    clicked.set(true);
                    cx.stop_propagation();
                });
                track(button, self.0.clone())
            }
        }
        cx.update(gpui_kit::init);
        let clicked = Rc::new(Cell::new(false));
        let state = cx.new(|_| Feedback::default());
        let build = |window: &mut Window, cx: &mut Context<Root>| {
            Root::new(
                cx.new(|_| Close(state.clone(), clicked.clone())),
                window,
                cx,
            )
        };
        let handle = cx.open_window(size(px(160.), px(160.)), build);
        let mut window = VisualTestContext::from_window(handle.into(), cx);
        window.update(|w, cx| w.render_frame(cx));
        let at = point(px(16.), px(16.));
        window.simulate_mouse_move(at, None, Default::default());
        window.simulate_mouse_down(at, MouseButton::Left, Default::default());
        assert!(window.update(|_, cx| state.read(cx).held));
        window.simulate_mouse_up(at, MouseButton::Left, Default::default());
        assert!(clicked.get());
        assert!(!window.update(|_, cx| state.read(cx).held));
    }

    #[test]
    fn each_action_moves_in_its_direction_and_press_does_not_change_its_layout() {
        let left = transform(IconName::ChevronLeft, 0.5, false);
        let right = transform(IconName::ArrowRight, 0.5, false);
        let press = transform(IconName::Copy, 0., true);
        let turn = transform(IconName::RefreshCw, 0.5, false);
        assert_ne!(left, right);
        assert_eq!(turn, Transformation::rotate(radians(PI)));
        assert_eq!(press, Transformation::scale(size(0.91, 0.91)));
        assert_eq!(
            transform(IconName::Copy, 0., false),
            Transformation::default()
        );
        assert_ne!(transform(IconName::Settings, 0.5, false), turn);
        assert_eq!(
            transform(IconName::Download, 0.5, false),
            transform(IconName::ArrowDown, 0.5, false)
        );
    }

    #[test]
    fn inline_glyphs_give_directional_feedback_and_settle_at_rest() {
        let middle = |icon| transform(icon, 0.5, false);
        assert_eq!(middle(IconName::WindowClose), middle(IconName::X));
        assert_eq!(
            middle(IconName::WindowMinimize),
            middle(IconName::ArrowDown)
        );
        assert_ne!(middle(IconName::ChartPie), middle(IconName::Copy));
        for icon in [
            IconName::WindowClose,
            IconName::WindowMinimize,
            IconName::ChartPie,
        ] {
            assert_eq!(transform(icon, 0., false), Transformation::default());
        }
    }

    #[test]
    fn entering_once_does_not_replay_on_render_or_stationary_hover() {
        let now = Instant::now();
        let mut feedback = Feedback::default();
        let mut at = |ms, hover| {
            let time = now + Duration::from_millis(ms);
            feedback.hover(hover, time);
            feedback.sample(IconName::Copy, time, false, true)
        };
        assert_eq!(at(0, false), None);
        assert_eq!(at(1, true), Some(0.));
        assert!(at(101, true).is_some_and(|p| p > 0. && p < 1.));
        assert_eq!(at(300, true), None);
        assert_eq!(at(600, true), None);
        assert_eq!(at(650, false), None);
        assert_eq!(at(700, true), Some(0.));
    }

    #[test]
    fn fast_refresh_finishes_a_turn_even_without_an_intermediate_busy_frame() {
        let now = Instant::now();
        let mut feedback = Feedback::default();
        feedback.activate(now);
        let mut at = |time| feedback.sample(IconName::RefreshCw, time, false, true);
        assert_eq!(at(now), Some(0.));
        assert_eq!(at(now + TURN / 2), Some(0.5));
        assert_eq!(at(now + TURN), None);
    }

    #[test]
    fn refresh_stays_continuous_through_hover_slow_io_and_completion() {
        let now = Instant::now();
        let mut feedback = Feedback::default();
        feedback.hover(true, now);
        assert_eq!(
            feedback.sample(IconName::RefreshCw, now + TURN / 4, false, true),
            Some(0.25)
        );
        feedback.activate(now + TURN / 4);
        let mut at = |time, busy| feedback.sample(IconName::RefreshCw, time, busy, true);
        assert_eq!(at(now + TURN / 4, true), Some(0.25));
        assert_eq!(at(now + TURN * 3 + TURN / 2, true), Some(0.5));
        assert_eq!(at(now + TURN * 3 + TURN / 2, false), Some(0.5));
        assert_eq!(at(now + TURN * 4, false), None);
    }

    #[test]
    fn reduced_motion_drops_progress_and_never_replays_old_actions() {
        let now = Instant::now();
        let mut feedback = Feedback::default();
        feedback.activate(now);
        assert_eq!(feedback.sample(IconName::RefreshCw, now, true, false), None);
        assert_eq!(
            feedback.sample(IconName::RefreshCw, now + TURN / 2, false, true),
            None
        );
    }
}
