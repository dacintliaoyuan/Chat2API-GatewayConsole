//! The overview usage trend chart: smooth model traces in line mode
//! and crisp gridded bars in bar mode, keeping hover readout, click-to-pin and
//! arrow-key navigation intact.

mod models;
mod pointer;

pub(crate) use models::Projection;
use std::{rc::Rc, sync::Arc};

mod trace;
use gpui_kit::component::{h_flex, v_flex, ActiveTheme as _};
use gpui_kit::prelude::*;
use gpui_kit::TestSupportExt as _;
use gpui_kit::{
    div, px, relative, App, FocusHandle, IntoElement, KeyDownEvent, ParentElement, RenderOnce,
    SharedString, Styled, Window,
};

use crate::usage::{exact_grouped, Bucket};

// Nested GPUI scroll views normally apply the same delta to both offsets.
// Give the model legend or tooltip the entire event, even when one large step reaches
// its edge. The following event then belongs to the overview.
pub(crate) fn nested_wheel(handle: &gpui_kit::ScrollHandle) -> impl IntoElement {
    let handle = handle.clone();
    gpui_kit::canvas(
        |bounds, window, _| window.insert_hitbox(bounds, gpui_kit::HitboxBehavior::Normal),
        move |_, hitbox, window, _| {
            let view = window.current_view();
            window.on_mouse_event(move |event: &gpui_kit::ScrollEvent, phase, window, cx| {
                if !phase.capture() || !hitbox.should_handle_scroll(window) {
                    return;
                }
                let dy = event.delta.pixel_delta(window.line_height()).y;
                let min = -handle.max_offset().y.max(px(0.));
                let offset = handle.offset();
                let y = offset.y.clamp(min, px(0.));
                let next = (y + dy).clamp(min, px(0.));
                if next != y {
                    handle.set_offset(gpui_kit::point(offset.x, next));
                    cx.notify(view);
                    cx.stop_propagation();
                }
            });
        },
    )
    .absolute()
    .inset_0()
    .size_full()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChartMode {
    Bar,
    Line,
}

impl ChartMode {
    pub fn label(self) -> &'static str {
        match self {
            Self::Bar => "柱状",
            Self::Line => "折线",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChartMetric {
    Tokens,
    Requests,
}

impl ChartMetric {
    pub fn label(self) -> &'static str {
        match self {
            Self::Tokens => "Token",
            Self::Requests => "请求",
        }
    }
}

fn line_samples(values: &[Option<i64>]) -> Vec<f64> {
    let Some(last) = values.len().checked_sub(1) else {
        return Vec::new();
    };
    let value = |i: usize| values[i].unwrap_or_default().max(0) as f64;
    let tangent = |i: usize| {
        if i == 0 || i == last {
            return 0.;
        }
        let a = value(i) - value(i - 1);
        let b = value(i + 1) - value(i);
        if a * b <= 0. {
            0.
        } else {
            2. * a * b / (a + b)
        }
    };
    // Keep the number of display samples bounded for long ranges.
    let steps = (360 / values.len()).clamp(1, 12);
    let mut result = Vec::with_capacity(steps * last + 1);
    for i in 0..last {
        let (a, b) = (value(i), value(i + 1));
        let (left, right) = (tangent(i), tangent(i + 1));
        for j in 0..steps {
            let t = j as f64 / steps as f64;
            let u = 1. - t;
            let y = a + (b - a) * t * t * (3. - 2. * t) + t * u * (u * left - t * right);
            result.push(y.clamp(a.min(b), a.max(b)));
        }
    }
    result.push(value(last));
    result
}

fn observed_runs(values: &[Option<i64>]) -> Vec<(usize, usize)> {
    let mut result = Vec::new();
    let mut start = None;
    for (i, sample) in values.iter().enumerate() {
        if sample.is_some() {
            start.get_or_insert(i);
        } else if let Some(first) = start.take() {
            result.push((first, i));
        }
    }
    if let Some(first) = start {
        result.push((first, values.len()));
    }
    result
}

pub fn has_sample(bucket: &Bucket, metric: ChartMetric) -> bool {
    match metric {
        ChartMetric::Tokens => bucket.token_count.is_some(),
        ChartMetric::Requests => bucket.request_count.is_some(),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SampleDirection {
    Previous,
    Next,
}

pub fn adjacent_sample_index(
    buckets: &[Bucket],
    metric: ChartMetric,
    current: Option<usize>,
    direction: SampleDirection,
) -> Option<usize> {
    match direction {
        SampleDirection::Previous => (0..buckets.len()).rev().find(|&index| {
            current.is_none_or(|current| index < current) && has_sample(&buckets[index], metric)
        }),
        SampleDirection::Next => (0..buckets.len()).find(|&index| {
            current.is_none_or(|current| index > current) && has_sample(&buckets[index], metric)
        }),
    }
}

pub fn bucket_label(bucket: &Bucket, metric: ChartMetric, pinned: bool) -> String {
    if has_sample(bucket, metric) {
        readout(bucket, metric, pinned)
    } else {
        format!("{} · 暂无数据", bucket.label)
    }
}

pub fn readout(bucket: &Bucket, metric: ChartMetric, pinned: bool) -> String {
    let (value, count) = match metric {
        ChartMetric::Tokens => (&bucket.tokens, bucket.token_count),
        ChartMetric::Requests => (&bucket.requests, bucket.request_count),
    };
    let detail = count
        .filter(|n| n.unsigned_abs() >= 10_000)
        .map(|n| format!("（{}）", exact_grouped(n)))
        .unwrap_or_default();
    let prefix = if pinned { "已固定 · " } else { "" };
    format!(
        "{prefix}{} · {} {value}{detail}",
        bucket.label,
        metric.label()
    )
}

pub fn placeholder(metric: ChartMetric) -> String {
    format!("指标：{} · 悬停或点击查看时段读数", metric.label())
}

fn format_axis_num(n: i64) -> String {
    if n >= 100_000_000 {
        format!("{:.1}亿", n as f64 / 100_000_000.0)
    } else if n >= 10_000 {
        format!("{:.1}万", n as f64 / 10_000.0)
    } else if n >= 1_000 {
        format!("{:.1}k", n as f64 / 1_000.0)
    } else {
        n.to_string()
    }
}

type HoverHandler = Arc<dyn Fn(&(usize, bool), &mut Window, &mut App) + 'static>;
type SelectHandler = Arc<dyn Fn(&usize, &mut Window, &mut App) + 'static>;
type KeyHandler = Arc<dyn Fn(&KeyDownEvent, &mut Window, &mut App) + 'static>;

#[derive(IntoElement)]
pub struct UsageChart {
    id: SharedString,
    buckets: Vec<Bucket>,
    models: Rc<Projection>,
    metric: ChartMetric,
    mode: ChartMode,
    spotlight: Option<usize>,
    pinned: Option<usize>,
    hovered: Option<usize>,
    focus: FocusHandle,
    on_hover: HoverHandler,
    on_select: SelectHandler,
    on_key: KeyHandler,
}

impl UsageChart {
    pub(crate) fn new(
        id: impl Into<SharedString>,
        buckets: Vec<Bucket>,
        models: Rc<Projection>,
        metric: ChartMetric,
        mode: ChartMode,
        pinned: Option<usize>,
        hovered: Option<usize>,
        focus: FocusHandle,
    ) -> Self {
        Self {
            id: id.into(),
            buckets,
            models,
            metric,
            mode,
            spotlight: None,
            pinned,
            hovered,
            focus,
            on_hover: Arc::new(|_, _, _| {}),
            on_select: Arc::new(|_, _, _| {}),
            on_key: Arc::new(|_, _, _| {}),
        }
    }

    pub(crate) fn spotlight(mut self, focus: Option<usize>) -> Self {
        self.spotlight = focus;
        self
    }

    pub fn on_hover(
        mut self,
        handler: impl Fn(&(usize, bool), &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_hover = Arc::new(handler);
        self
    }

    pub fn on_select(mut self, handler: impl Fn(&usize, &mut Window, &mut App) + 'static) -> Self {
        self.on_select = Arc::new(handler);
        self
    }

    pub fn on_key(
        mut self,
        handler: impl Fn(&KeyDownEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_key = Arc::new(handler);
        self
    }
}

impl RenderOnce for UsageChart {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let id = self.id.clone();
        if self.buckets.is_empty() {
            return div()
                .id(format!("{id}-empty"))
                .test_support()
                .aria_label("暂无用量数据")
                .h(px(176.))
                .w_full()
                .flex()
                .items_center()
                .justify_center()
                .rounded_md()
                .border_1()
                .border_color(cx.theme().border)
                .bg(cx.theme().background.opacity(0.45))
                .text_sm()
                .text_color(cx.theme().muted_foreground)
                .child("暂无用量数据")
                .into_any_element();
        }

        let peak = self.models.peak(self.mode == ChartMode::Bar).max(1);
        let max = if peak > 1 {
            peak.saturating_add(peak % 2)
        } else {
            peak
        };
        let bucket_count = self.buckets.len();
        let grid_color = cx.theme().chart_grid;
        let muted = cx.theme().muted_foreground;
        let mono = cx.theme().mono_font_family.clone();
        let selected = self.pinned;
        let hovered = self.hovered;
        let on_hover = Arc::clone(&self.on_hover);
        let on_select = Arc::clone(&self.on_select);
        let on_key = Arc::clone(&self.on_key);
        let focus = self.focus.clone();
        let focus_click = focus.clone();

        let axis_width = crate::app::theme::metric(cx, 48., 48.);
        let mut ticks = vec![String::from("0")];
        if max > 1 {
            ticks.push(format_axis_num(max / 2));
        }
        ticks.push(format_axis_num(max));
        let y_ticks = v_flex()
            .id(format!("{id}-scale"))
            .test_support()
            .aria_label(format!(
                "{}，刻度 {}",
                self.metric.label(),
                ticks.join("、")
            ))
            .w(axis_width)
            .h(px(152.))
            .flex_shrink_0()
            .justify_between()
            .items_end()
            .pr_2()
            .font_family(mono.clone())
            .text_xs()
            .text_color(muted.opacity(0.8))
            .children(ticks.into_iter().rev());

        // Labels need their own width. Hourly buckets are often narrower than "00:00".
        // Keep the exact date in the readout when only month and day fit on the axis.
        let point = |i: usize| {
            if bucket_count == 1 {
                0.5
            } else {
                i as f32 / (bucket_count - 1) as f32
            }
        };
        let ticks = bucket_count.min(if window.viewport_size().width >= axis_width * 21. {
            7
        } else if window.viewport_size().width >= axis_width * 14. {
            5
        } else {
            3
        });
        let mut labels = div()
            .relative()
            .flex_1()
            .h(crate::app::theme::metric(cx, 20., 20.))
            .font_family(mono.clone())
            .text_xs()
            .text_color(muted);
        for tick in 0..ticks {
            let index = (tick * (bucket_count - 1) + (ticks - 1) / 2) / (ticks - 1).max(1);
            let label = &self.buckets[index].label;
            let short = if label.len() == 10 && label.as_bytes()[4] == b'-' {
                label.get(5..).unwrap_or(label)
            } else {
                label
            };
            labels = labels.child(
                div()
                    .id(format!("{id}-tick-{index}"))
                    .test_support()
                    .aria_label(label.clone())
                    .absolute()
                    .w(axis_width)
                    .whitespace_nowrap()
                    .when(tick == 0 && ticks > 1, |d| d.left_0().text_left())
                    .when(tick + 1 == ticks && ticks > 1, |d| d.right_0().text_right())
                    .when(ticks == 1 || (tick > 0 && tick + 1 < ticks), |d| {
                        let x = match self.mode {
                            ChartMode::Bar => (index as f32 + 0.5) / bucket_count as f32,
                            ChartMode::Line => point(index),
                        };
                        d.left(relative(x)).ml(-axis_width / 2.).text_center()
                    })
                    .child(short.to_string()),
            );
        }
        let x_labels = h_flex().w_full().pl(axis_width).pt_1().child(labels);

        let emphasis = (0..self.models.series.len())
            .map(|key| trace::emphasis(&id, key, self.spotlight, window, cx))
            .collect::<Vec<_>>();
        let mut plot = div()
            .id(id.clone())
            .test_support()
            .aria_label("用量趋势图")
            .track_focus(&focus)
            .tab_stop(true)
            .on_click(move |_, window, cx| window.focus(&focus_click, cx))
            .on_key_down(move |event, window, cx| on_key(event, window, cx))
            .relative()
            .flex_1()
            .min_w_0()
            .h(px(152.))
            .child(
                v_flex()
                    .id(format!("{id}-line-grid"))
                    .test_support()
                    .absolute()
                    .inset_0()
                    .py(px(8.))
                    .justify_between()
                    .children((0..3).map(|_| div().w_full().h(px(1.)).bg(grid_color))),
            );
        if self.mode == ChartMode::Line {
            let mut traces = Vec::new();
            let mut dots = Vec::new();
            for (key, series) in self.models.visible() {
                let strength = emphasis[key];
                let color = series.color(cx).opacity(1. + 0.80 * strength.min(0.));
                // A run is made only of actual adjacent samples. Joining
                // isolated observations would invent a continuous series.
                let samples = (0..bucket_count)
                    .map(|i| series.count(i))
                    .collect::<Vec<_>>();
                for (start, end) in observed_runs(&samples) {
                    if end - start > 1 {
                        traces.push(trace::Trace {
                            start: point(start),
                            end: point(end - 1),
                            samples: line_samples(&samples[start..end]),
                            color,
                            emphasis: strength,
                        });
                    }
                    for index in start..end {
                        let Some(value) = samples[index] else {
                            continue;
                        };
                        let pinned = selected == Some(index);
                        let size = if pinned {
                            8.
                        } else if end - start == 1 {
                            6.
                        } else {
                            4.
                        };
                        dots.push(
                            div()
                                .id(format!("{id}-dot-{index}-{key}"))
                                .test_support()
                                .absolute()
                                .left(relative(point(index)))
                                .ml(px(-size * 0.5))
                                .bottom(px(y_offset(value, max) - size * 0.5))
                                .size(px(size))
                                .rounded_full()
                                .bg(color)
                                .when(pinned, |dot| {
                                    dot.border_1().border_color(cx.theme().background)
                                }),
                        );
                    }
                }
            }
            traces.sort_by(|a, b| b.emphasis.total_cmp(&a.emphasis));
            plot = plot
                .child(trace::layer(traces, max, self.models.visible().count() > 3))
                .children(dots);
        }

        for (index, bucket) in self.buckets.iter().enumerate() {
            let observed = has_sample(bucket, self.metric);
            let label = bucket_label(bucket, self.metric, false);
            let pinned = selected == Some(index) && observed;
            let n = bucket_count as f32;
            let x = point(index);
            let (left, right, center) = match self.mode {
                ChartMode::Bar => (
                    index as f32 / n,
                    (index + 1) as f32 / n,
                    (index as f32 + 0.5) / n,
                ),
                ChartMode::Line => (
                    if index == 0 {
                        0.
                    } else {
                        (point(index - 1) + x) / 2.
                    },
                    if index + 1 == bucket_count {
                        1.
                    } else {
                        (x + point(index + 1)) / 2.
                    },
                    x,
                ),
            };
            let hit_id = match self.mode {
                ChartMode::Line => format!("{id}-interval-{index}"),
                ChartMode::Bar => format!("{id}-bucket-{index}"),
            };
            let on_hover = Arc::clone(&on_hover);
            let on_select = Arc::clone(&on_select);
            let mut hit = div()
                .id(hit_id)
                .test_support()
                .aria_label(label.clone())
                .absolute()
                .top_0()
                .bottom_0()
                .left(relative(left))
                .w(relative(right - left))
                .when(observed, |d| d.cursor_pointer())
                .on_hover(move |inside, window, cx| on_hover(&(index, *inside), window, cx))
                .on_click(move |_, window, cx| {
                    if observed {
                        on_select(&index, window, cx)
                    }
                });
            if self.mode == ChartMode::Bar {
                let active = pinned || hovered == Some(index);
                let mut height = 0i64;
                let mut stack = div()
                    .id(format!("{id}-bar-{index}"))
                    .absolute()
                    .top_0()
                    .bottom_0()
                    .left(relative(0.13))
                    .right(relative(0.13));
                for (key, series) in self.models.visible() {
                    let Some(count) = series.count(index).filter(|n| *n > 0) else {
                        continue;
                    };
                    let y0 = y_offset(height, max);
                    height = height.saturating_add(count);
                    let y1 = y_offset(height, max);
                    let strength = emphasis[key];
                    let color = series.color(cx).opacity(1. + 0.80 * strength.min(0.));
                    stack = stack.child(
                        div()
                            .id(format!("{id}-slice-{index}-{key}"))
                            .test_support()
                            .aria_label(format!("{} {}", series.name, exact_grouped(count)))
                            .absolute()
                            .bottom(px(y0))
                            .w_full()
                            .h(px(y1 - y0))
                            .bg(color.opacity(if active {
                                0.84
                            } else {
                                0.68 + 0.16 * strength.max(0.)
                            })),
                    );
                }
                hit = hit.child(stack);
            } else {
                // Preserve a keyboard/test target even for a bucket with no
                // model events. No synthetic point is painted at zero.
                let y = self
                    .models
                    .visible()
                    .filter_map(|(_, s)| s.count(index))
                    .max()
                    .unwrap_or(0);
                plot = plot.child(
                    div()
                        .id(format!("{id}-line-point-{index}"))
                        .test_support()
                        .aria_label(label)
                        .absolute()
                        .left(relative(x))
                        .ml(px(-3.))
                        .bottom(px(y_offset(y, max) - 3.))
                        .size(px(6.)),
                );
            }
            if pinned {
                plot = plot.child(
                    div()
                        .absolute()
                        .top(px(8.))
                        .bottom(px(8.))
                        .left(relative(center))
                        .ml(px(-0.5))
                        .w(px(1.))
                        .bg(cx.theme().foreground.opacity(0.42)),
                );
            }
            plot = plot.child(hit);
        }
        // The tooltip follows the cursor, so its rows must scroll from
        // the plot itself. Leave the page wheel alone for short lists.
        let cap = pointer::row_capacity(window, cx);
        let overflow = hovered.filter(|&i| self.models.values_at(i).nth(cap).is_some());
        let scroll = overflow.map(|i| {
            window
                .use_keyed_state(format!("{id}-tooltip-scroll-{i}"), cx, |_, _| {
                    gpui_kit::ScrollHandle::new()
                })
                .read(cx)
                .clone()
        });
        let pointer = pointer::Pointer {
            axis_width,
            scroll: scroll.clone(),
            id: format!("{id}-pointer").into(),
            models: self.models,
            buckets: self.buckets,
            metric: self.metric,
            mode: self.mode,
            max,
        };
        plot = plot
            .child(div().absolute().inset_0().child(pointer))
            .when_some(scroll, |plot, handle| plot.child(nested_wheel(&handle)));
        v_flex()
            .w_full()
            .child(h_flex().w_full().items_end().child(y_ticks).child(plot))
            .child(x_labels)
            .into_any_element()
    }
}

fn y_offset(value: i64, max: i64) -> f32 {
    8. + 136. * (value.max(0) as f64 / max.max(1) as f64).clamp(0., 1.) as f32
}

#[cfg(test)]
mod tests {
    use super::{
        adjacent_sample_index, bucket_label, line_samples, observed_runs, ChartMetric,
        SampleDirection,
    };
    use crate::usage::Bucket;

    fn short_sample_pairs(length: usize) -> Vec<Vec<(Option<i64>, Option<i64>)>> {
        const STATES: [(Option<i64>, Option<i64>); 9] = [
            (None, None),
            (None, Some(0)),
            (None, Some(2)),
            (Some(0), None),
            (Some(0), Some(0)),
            (Some(0), Some(2)),
            (Some(2), None),
            (Some(2), Some(0)),
            (Some(2), Some(2)),
        ];
        let count = STATES.len().pow(length as u32);
        (0..count)
            .map(|mut code| {
                (0..length)
                    .map(|_| {
                        let state = STATES[code % STATES.len()];
                        code /= STATES.len();
                        state
                    })
                    .collect()
            })
            .collect()
    }

    #[test]
    fn short_sequences_navigate_only_current_metric_samples() {
        // 长度 0..=3 且每格遍历 3x3 个 Token/请求状态，共 820 个短序列。
        for length in 0..=3 {
            for pairs in short_sample_pairs(length) {
                let buckets = pairs
                    .iter()
                    .enumerate()
                    .map(|(index, &(tokens, requests))| Bucket {
                        token_kind: crate::usage::AmountKind::Reported,
                        request_kind: crate::usage::AmountKind::Reported,
                        label: format!("{index:02}:00"),
                        tokens: tokens.map_or_else(|| "—".into(), |value| value.to_string()),
                        requests: requests.map_or_else(|| "—".into(), |value| value.to_string()),
                        token_count: tokens,
                        request_count: requests,
                    })
                    .collect::<Vec<_>>();
                for metric in [ChartMetric::Tokens, ChartMetric::Requests] {
                    let valid = buckets
                        .iter()
                        .enumerate()
                        .filter_map(|(index, bucket)| {
                            let present = match metric {
                                ChartMetric::Tokens => bucket.token_count.is_some(),
                                ChartMetric::Requests => bucket.request_count.is_some(),
                            };
                            present.then_some(index)
                        })
                        .collect::<Vec<_>>();
                    let currents = std::iter::once(None).chain((0..buckets.len()).map(Some));
                    for current in currents {
                        for direction in [SampleDirection::Previous, SampleDirection::Next] {
                            let expected = match direction {
                                SampleDirection::Previous => {
                                    valid.iter().copied().rev().find(|index| {
                                        current.is_none_or(|current| *index < current)
                                    })
                                }
                                SampleDirection::Next => valid
                                    .iter()
                                    .copied()
                                    .find(|index| current.is_none_or(|current| *index > current)),
                            };
                            assert_eq!(
                                adjacent_sample_index(&buckets, metric, current, direction),
                                expected,
                                "pairs={pairs:?} metric={metric:?} current={current:?} direction={direction:?}"
                            );
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn missing_samples_and_reported_zero_are_distinct() {
        assert_eq!(
            observed_runs(&[None, Some(0), Some(3), None, Some(2)]),
            vec![(1, 3), (4, 5)]
        );
        assert!(observed_runs(&[None, None]).is_empty());
        assert!(observed_runs(&[]).is_empty());
        assert_eq!(observed_runs(&[Some(0)]), vec![(0, 1)]);
    }

    #[test]
    fn bucket_label_distinguishes_missing_from_zero() {
        let missing = Bucket {
            token_kind: crate::usage::AmountKind::Reported,
            request_kind: crate::usage::AmountKind::Reported,
            label: "12:00".into(),
            tokens: "—".into(),
            requests: "—".into(),
            token_count: None,
            request_count: None,
        };
        let zero = Bucket {
            token_kind: crate::usage::AmountKind::Reported,
            request_kind: crate::usage::AmountKind::Reported,
            label: "13:00".into(),
            tokens: "0".into(),
            requests: "0".into(),
            token_count: Some(0),
            request_count: Some(0),
        };
        assert_eq!(
            bucket_label(&missing, ChartMetric::Tokens, false),
            "12:00 · 暂无数据"
        );
        assert_eq!(
            bucket_label(&zero, ChartMetric::Tokens, false),
            "13:00 · Token 0"
        );
    }

    #[test]
    fn smoothing_keeps_peaks_plateaus_and_zero_hours_inside_their_neighbors() {
        assert!(line_samples(&[]).is_empty());
        assert_eq!(line_samples(&[Some(7)]), [7.]);
        for raw in [[0, 0, 98, 0, 0], [8, 1, 2, 12, 12], [5, 8, 3, 2, 0]] {
            let samples = line_samples(&raw.map(Some));
            let stride = (samples.len() - 1) / (raw.len() - 1);
            assert!(stride > 1);
            for (i, values) in raw.windows(2).enumerate() {
                let part = &samples[i * stride..=(i + 1) * stride];
                let a = values[0] as f64;
                let b = values[1] as f64;
                assert_eq!((part[0], part[stride]), (a, b));
                assert!(part.iter().all(|y| (a.min(b)..=a.max(b)).contains(y)));
                assert!(part.windows(2).all(|p| (p[1] - p[0]) * (b - a) >= 0.));
            }
        }
    }
}
