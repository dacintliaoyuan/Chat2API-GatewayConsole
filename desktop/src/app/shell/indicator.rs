//! One marker for both navigation groups. Measure the selected slot during
//! layout and paint over the rows, so their changing backgrounds can't hide it.
use std::{cell::Cell, rc::Rc, time::Instant};

use gpui_kit::prelude::*;
use gpui_kit::{canvas, fill, px, App, Bounds, Hsla, IntoElement, Pixels, Window};

use crate::app::theme;

#[derive(Clone, Default)]
pub(in crate::app) struct Indicator(Rc<Cell<Option<(Bounds<Pixels>, Hsla)>>>);

impl Indicator {
    pub(in crate::app) fn slot(&self, color: Hsla) -> impl IntoElement {
        let measured = self.0.clone();
        canvas(
            move |bounds, _, _| measured.set(Some((bounds, color))),
            |_, _, _, _| (),
        )
        .size_full()
    }

    pub(in crate::app) fn overlay<T: Copy + Eq + 'static>(
        self,
        key: &'static str,
        page: T,
        window: &mut Window,
        cx: &mut App,
    ) -> impl IntoElement {
        let glide = window.use_keyed_state(key, cx, |_, _| None::<Glide<T>>);
        canvas(
            |_, _, _| (),
            move |sidebar, _, window, cx| {
                let Some((mut slot, color)) = self.0.get() else {
                    return;
                };
                let target = slot.origin.y - sidebar.origin.y;
                let now = Instant::now();
                let motion = theme::motion_enabled(cx);
                let (y, moving) = glide.update(cx, |glide, _| {
                    let g = glide.get_or_insert_with(|| Glide::rest(page, target));
                    let y = g.frame(page, target, motion, now);
                    (y, g.started.is_some())
                });
                if moving {
                    window.request_animation_frame();
                }
                slot.origin.y = sidebar.origin.y + y;
                window.paint_quad(fill(slot, color).corner_radii(px(2.)));
            },
        )
        .absolute()
        .inset_0()
        .size_full()
    }
}

struct Glide<T> {
    page: T,
    from: Pixels,
    shown: Pixels,
    target: Pixels,
    started: Option<Instant>,
}

impl<T: Copy + Eq> Glide<T> {
    fn rest(page: T, y: Pixels) -> Self {
        Self {
            page,
            from: y,
            shown: y,
            target: y,
            started: None,
        }
    }

    fn frame(&mut self, page: T, y: Pixels, motion: bool, now: Instant) -> Pixels {
        // A resize, banner or density change repositions the row immediately.
        if !motion || (page == self.page && self.target != y) {
            *self = Self::rest(page, y);
        } else if page != self.page {
            self.page = page;
            self.from = self.shown;
            self.target = y;
            self.started = Some(now);
        }
        if let Some(start) = self.started {
            let t = now.saturating_duration_since(start).as_secs_f32() / 0.250;
            if t >= 1. {
                *self = Self::rest(page, y);
            } else {
                self.shown = self.from + (self.target - self.from) * ease(t);
            }
        }
        self.shown
    }
}

// Invert the time coordinate of cubic-bezier(.33, 0, .1, 1).
fn ease(t: f32) -> f32 {
    if t <= 0. || t >= 1. {
        return t.clamp(0., 1.);
    }
    let (mut lo, mut hi) = (0., 1.);
    for _ in 0..14 {
        let k = (lo + hi) * 0.5;
        let x = k * (0.99 * (1. - k) * (1. - k) + 0.3 * (1. - k) * k + k * k);
        if x < t {
            lo = k;
        } else {
            hi = k;
        }
    }
    let k = (lo + hi) * 0.5;
    k * k * (3. - 2. * k)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::pages::Page;
    use std::time::Duration;

    #[test]
    fn fast_page_changes_continue_from_the_displayed_marker() {
        let start = Instant::now();
        let [a, b, c, ..] = Page::ALL;
        let mut g = Glide::rest(a, px(20.));
        assert_eq!(g.frame(b, px(58.), true, start), px(20.));
        let mid = g.frame(b, px(58.), true, start + Duration::from_millis(75));
        assert!(mid > px(20.) && mid < px(58.));
        let redirect = start + Duration::from_millis(95);
        assert_eq!(g.frame(c, px(96.), true, redirect), mid);
        assert_eq!(
            g.frame(c, px(96.), true, redirect + Duration::from_millis(250)),
            px(96.)
        );
        assert!(g.started.is_none());
        assert_eq!(
            g.frame(c, px(100.), true, redirect + Duration::from_millis(260)),
            px(100.)
        );
        assert_eq!(
            g.frame(a, px(20.), false, redirect + Duration::from_millis(270)),
            px(20.)
        );
        assert!(g.started.is_none());
    }
}
