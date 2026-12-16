//! A separate translucent area for each model, with the outlines painted
//! together on top so intersections cannot obscure previously drawn lines.
use gpui_kit::component::plot::{
    shape::{Area, Line},
    Curve, PathCaches,
};
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::prelude::*;
use gpui_kit::{canvas, px, App, Bounds, Hsla, IntoElement, Pixels, Window};

// Cross-fade only the emphasis. All series stay in the scale and readouts.
#[derive(Default)]
struct Emphasis {
    from: f32,
    last: f32,
    goal: f32,
    start: Option<std::time::Instant>,
}

pub(super) fn emphasis(
    id: &str,
    key: usize,
    spotlight: Option<usize>,
    window: &mut Window,
    cx: &mut App,
) -> f32 {
    let goal = match spotlight {
        None => 0.,
        Some(focus) if key == focus => 1.,
        Some(_) => -1.,
    };
    let state = window.use_keyed_state(format!("{id}-emphasis-{key}"), cx, |_, _| {
        Emphasis::default()
    });
    state.update(cx, |state, cx| {
        if state.goal != goal {
            state.from = state.last;
            state.goal = goal;
            state.start = Some(std::time::Instant::now());
        }
        let t = crate::app::theme::progress(state.start, 160, window, cx);
        state.last = if t >= 1. {
            state.start = None;
            goal
        } else {
            state.from + (goal - state.from) * t
        };
        state.last
    })
}

pub(super) struct Trace {
    pub emphasis: f32,
    pub start: f32,
    pub end: f32,
    pub samples: Vec<f64>,
    pub color: Hsla,
}

impl Trace {
    fn points(&self, width: f32, baseline: f32, max: i64) -> Vec<(f32, f32)> {
        let intervals = self.samples.len().saturating_sub(1).max(1) as f32;
        let height = (baseline - 8.).max(0.);
        self.samples
            .iter()
            .enumerate()
            .map(|(i, y)| {
                let x = self.start + (self.end - self.start) * (i as f32 / intervals);
                let ratio = (*y / max.max(1) as f64).clamp(0., 1.) as f32;
                (width * x, baseline - height * ratio)
            })
            .collect()
    }

    fn fill(&self, dark: bool, dense: bool) -> Hsla {
        let opacity = match (dark, dense) {
            (true, true) => 0.135,
            (true, false) => 0.21,
            (false, true) => 0.125,
            (false, false) => 0.165,
        };
        self.color
            .opacity(opacity + (0.22 - opacity) * self.emphasis.max(0.))
    }
}

pub(super) fn layer(traces: Vec<Trace>, max: i64, dense: bool) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |bounds: Bounds<Pixels>, _, window: &mut Window, cx: &mut App| {
            let areas = PathCaches::for_paint("usage-areas", window, cx);
            let lines = PathCaches::for_paint("usage-outlines", window, cx);
            let baseline = f32::from(bounds.size.height) - 8.;
            let width = f32::from(bounds.size.width);
            let dark = cx.theme().is_dark();
            let mut outlines = Vec::with_capacity(traces.len());
            areas.update(cx, |cache, _| {
                for (index, trace) in traces.iter().rev().enumerate() {
                    let points = trace.points(width, baseline, max);
                    let fill = trace.fill(dark, dense);
                    let (shape, edge) = cache.slot_pair(index);
                    Area::new()
                        .data(points.iter().copied())
                        .curve(Curve::Linear)
                        .x(|p| Some(p.0))
                        .y0(baseline)
                        .y1(|p| Some(p.1))
                        .fill(fill)
                        .stroke(fill)
                        .paint_cached(&bounds, shape, edge, window);
                    outlines.push(
                        Line::new()
                            .data(points)
                            .curve(Curve::Linear)
                            .x(|p| Some(p.0))
                            .y(|p| Some(p.1))
                            .stroke_width(px(1.85 + 0.4 * trace.emphasis.max(0.)))
                            .stroke(trace.color),
                    );
                }
            });
            lines.update(cx, |cache, _| {
                for (index, line) in outlines.iter().enumerate() {
                    line.paint_cached(&bounds, cache.slot(index), window);
                }
            });
        },
    )
    .absolute()
    .inset_0()
    .size_full()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[gpui_kit::test]
    fn model_areas_keep_their_line_hue_and_share_the_zero_baseline(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        cx.update(gpui_kit::init);
        cx.update(|cx| {
            for mode in [
                crate::config::ThemeMode::Light,
                crate::config::ThemeMode::Dark,
            ] {
                crate::app::theme::apply_theme_mode(mode, None, cx);
                for slot in [4, 0, 5] {
                    let color = crate::app::theme::model_color(cx.theme(), Some(slot));
                    let trace = Trace {
                        emphasis: 0.,
                        start: 0.25,
                        end: 0.75,
                        samples: vec![0., 10., 5.],
                        color,
                    };
                    for dark in [true, false] {
                        let fill = trace.fill(dark, false);
                        assert_eq!(
                            (fill.h, fill.s, fill.l),
                            (trace.color.h, trace.color.s, trace.color.l)
                        );
                        assert!((0.14..=0.25).contains(&fill.a));
                    }
                    assert_eq!(
                        trace.points(800., 144., 10),
                        [(200., 144.), (400., 8.), (600., 76.)]
                    );
                }
            }
        });
    }
}
