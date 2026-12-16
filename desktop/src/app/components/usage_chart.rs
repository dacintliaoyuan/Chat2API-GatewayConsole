//! The overview usage trend chart: Argus-inspired smooth AreaChart in line mode
//! and crisp gridded bars in bar mode, keeping hover readout, click-to-pin and
//! arrow-key navigation intact.

use std::sync::Arc;

use gpui_kit::component::chart::AreaChart;
use gpui_kit::component::{h_flex, v_flex, ActiveTheme as _};
use gpui_kit::prelude::*;
use gpui_kit::TestSupportExt as _;
use gpui_kit::{
    div, linear_color_stop, linear_gradient, px, relative, App, FocusHandle, Hsla, IntoElement,
    KeyDownEvent, ParentElement, RenderOnce, SharedString, Styled, Window,
};

use crate::usage::{exact_grouped, Bucket};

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

    pub fn series_color(self, cx: &App) -> Hsla {
        match self {
            Self::Tokens => cx.theme().chart_1,
            Self::Requests => cx.theme().chart_2,
        }
    }
}

pub fn values(buckets: &[Bucket], metric: ChartMetric) -> Vec<Option<i64>> {
    buckets
        .iter()
        .map(|bucket| match metric {
            ChartMetric::Tokens => bucket.token_count,
            ChartMetric::Requests => bucket.request_count,
        })
        .collect()
}

pub fn max_value(values: &[Option<i64>]) -> i64 {
    values.iter().flatten().copied().max().unwrap_or(0).max(1)
}

// Render a monotone cubic Hermite curve as short linear segments. The kit's
// natural spline can dip below zero on both sides of a single nonzero hour.
// Only the area uses these points. Hit testing and labels use real buckets.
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

pub fn bar_height(value: Option<i64>, max: i64) -> f32 {
    let value = value.unwrap_or(0).max(0) as f32;
    2. + (value / max as f32) * 124.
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
    metric: ChartMetric,
    mode: ChartMode,
    pinned: Option<usize>,
    hovered: Option<usize>,
    focus: FocusHandle,
    on_hover: HoverHandler,
    on_select: SelectHandler,
    on_key: KeyHandler,
}

impl UsageChart {
    pub fn new(
        id: impl Into<SharedString>,
        buckets: Vec<Bucket>,
        metric: ChartMetric,
        mode: ChartMode,
        pinned: Option<usize>,
        hovered: Option<usize>,
        focus: FocusHandle,
    ) -> Self {
        Self {
            id: id.into(),
            buckets,
            metric,
            mode,
            pinned,
            hovered,
            focus,
            on_hover: Arc::new(|_, _, _| {}),
            on_select: Arc::new(|_, _, _| {}),
            on_key: Arc::new(|_, _, _| {}),
        }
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

        let vals = values(&self.buckets, self.metric);
        let peak = max_value(&vals);
        let max = if peak > 1 {
            peak.saturating_add(peak % 2)
        } else {
            peak
        };
        let bucket_count = self.buckets.len();
        let series_color = self.metric.series_color(cx);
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

        match self.mode {
            ChartMode::Bar => {
                let mut bars = h_flex()
                    .id(id.clone())
                    .test_support()
                    .aria_label("用量趋势图")
                    .track_focus(&focus)
                    .tab_stop(true)
                    .on_click(move |_, window, cx| {
                        window.focus(&focus_click, cx);
                    })
                    .on_key_down(move |event, window, cx| on_key(event, window, cx))
                    .relative()
                    .flex_1()
                    .h(px(152.))
                    .items_end()
                    .gap(px(3.))
                    .pt_2()
                    .child(
                        div()
                            .absolute()
                            .inset_0()
                            .flex()
                            .flex_col()
                            .justify_between()
                            .child(div().w_full().h(px(1.)).bg(grid_color))
                            .child(div().w_full().h(px(1.)).bg(grid_color))
                            .child(div().w_full().h(px(1.)).bg(grid_color))
                            .child(div().w_full().h(px(1.)).bg(grid_color)),
                    );

                for (index, bucket) in self.buckets.iter().enumerate() {
                    let observed = vals[index].is_some();
                    let label = bucket_label(bucket, self.metric, false);
                    let height = bar_height(vals[index], max);
                    let active = selected == Some(index) || hovered == Some(index);
                    let fill = linear_gradient(
                        0.,
                        linear_color_stop(
                            if active {
                                series_color
                            } else {
                                series_color.opacity(0.78)
                            },
                            0.,
                        ),
                        linear_color_stop(
                            if active {
                                series_color.opacity(0.45)
                            } else {
                                series_color.opacity(0.24)
                            },
                            1.,
                        ),
                    );
                    let on_hover = Arc::clone(&on_hover);
                    let on_select = Arc::clone(&on_select);
                    bars = bars.child(
                        v_flex()
                            .id(format!("{id}-bucket-{index}"))
                            .test_support()
                            .aria_label(label.clone())
                            .tooltip(move |w, cx| {
                                gpui_kit::component::tooltip::Tooltip::new(label.clone())
                                    .build(w, cx)
                            })
                            .relative()
                            .flex_1()
                            .h_full()
                            .justify_end()
                            .when(observed, |this| this.cursor_pointer())
                            .when(active && observed, |this| {
                                this.bg(series_color.opacity(0.06))
                            })
                            .on_hover(move |hovered, window, cx| {
                                on_hover(&(index, *hovered), window, cx);
                            })
                            .on_click(move |_, window, cx| {
                                if observed {
                                    on_select(&index, window, cx);
                                }
                            })
                            .child(
                                div()
                                    .id(format!("{id}-bar-{index}"))
                                    .w_full()
                                    .h(px(height))
                                    .rounded_t(px(4.))
                                    .border_t_1()
                                    .border_color(series_color)
                                    .bg(fill)
                                    .when(!observed, |bar| bar.opacity(0.)),
                            ),
                    );
                }

                v_flex()
                    .w_full()
                    .child(h_flex().w_full().items_end().child(y_ticks).child(bars))
                    .child(x_labels)
                    .into_any_element()
            }
            ChartMode::Line => {
                let mut overlay = div()
                    .id(id.clone())
                    .test_support()
                    .aria_label("用量趋势图")
                    .track_focus(&focus)
                    .tab_stop(true)
                    .on_click(move |_, window, cx| {
                        window.focus(&focus_click, cx);
                    })
                    .on_key_down(move |event, window, cx| on_key(event, window, cx))
                    .relative()
                    .flex_1()
                    .h(px(152.))
                    .child(
                        div()
                            .id(format!("{id}-line-grid"))
                            .test_support()
                            .absolute()
                            .inset_0()
                            .py(px(8.))
                            .flex()
                            .flex_col()
                            .justify_between()
                            .child(div().w_full().h(px(1.)).bg(grid_color))
                            .child(div().w_full().h(px(1.)).bg(grid_color))
                            .child(div().w_full().h(px(1.)).bg(grid_color))
                            .child(div().w_full().h(px(1.)).bg(grid_color)),
                    );
                // Render contiguous runs independently. Unknown samples never pull
                // the curve down to zero or connect two unrelated observations.
                for (start, end) in observed_runs(&vals) {
                    if end - start < 2 {
                        continue;
                    }
                    let area_data = line_samples(&vals[start..end])
                        .into_iter()
                        .enumerate()
                        .map(|(i, y)| (SharedString::from(i.to_string()), y))
                        .collect::<Vec<_>>();
                    let area = AreaChart::new(area_data)
                        .id(format!("{id}-area-{start}"))
                        .x(|p: &(SharedString, f64)| p.0.clone())
                        .y(|p: &(SharedString, f64)| p.1)
                        .stroke(series_color)
                        .fill(linear_gradient(
                            0.,
                            linear_color_stop(series_color.opacity(0.32), 0.),
                            linear_color_stop(series_color.opacity(0.02), 1.),
                        ))
                        .y_domain(0., max as f64)
                        .y_padding(8., 8.)
                        .linear()
                        .grid(false)
                        .x_axis(false)
                        .interactive(false)
                        .appear(false);

                    overlay = overlay.child(
                        div()
                            .absolute()
                            .top_0()
                            .bottom_0()
                            .left(relative(point(start)))
                            .w(relative(point(end - 1) - point(start)))
                            .overflow_hidden()
                            .child(area),
                    );
                }

                for (index, bucket) in self.buckets.iter().enumerate() {
                    let observed = vals[index].is_some();
                    let label = bucket_label(bucket, self.metric, false);
                    let active = selected == Some(index) || hovered == Some(index);
                    let diameter = if !observed {
                        0.
                    } else if active {
                        9.
                    } else {
                        6.
                    };
                    let height = 8. + 136. * vals[index].unwrap_or(0).max(0) as f32 / max as f32;
                    let x = point(index);
                    let left = if index == 0 {
                        0.
                    } else {
                        (point(index - 1) + x) / 2.
                    };
                    let right = if index + 1 == bucket_count {
                        1.
                    } else {
                        (x + point(index + 1)) / 2.
                    };
                    let on_hover = Arc::clone(&on_hover);
                    let on_select = Arc::clone(&on_select);
                    overlay = overlay
                        .when(active && observed, |layer| {
                            layer
                                .child(
                                    div()
                                        .absolute()
                                        .left_0()
                                        .right_0()
                                        .bottom(px(height))
                                        .h(px(1.))
                                        .bg(series_color.opacity(0.30)),
                                )
                                .child(
                                    div()
                                        .absolute()
                                        .left(relative(x))
                                        .ml(px(-0.75))
                                        .top_0()
                                        .bottom_0()
                                        .w(px(1.5))
                                        .bg(series_color.opacity(0.85)),
                                )
                        })
                        .child(
                            div()
                                .id(format!("{id}-line-point-{index}"))
                                .test_support()
                                .aria_label(label.clone())
                                .absolute()
                                .left(relative(x))
                                .ml(px(-diameter / 2.))
                                .bottom(px(height - diameter / 2.))
                                .size(px(diameter))
                                .when(!observed, |dot| dot.opacity(0.))
                                .rounded_full()
                                .border_1()
                                .border_color(cx.theme().secondary)
                                .bg(if active {
                                    series_color
                                } else {
                                    series_color.opacity(0.55)
                                }),
                        )
                        .child(
                            div()
                                .id(format!("{id}-interval-{index}"))
                                .test_support()
                                .absolute()
                                .top_0()
                                .bottom_0()
                                .left(relative(left))
                                .w(relative(right - left))
                                .tooltip(move |w, cx| {
                                    gpui_kit::component::tooltip::Tooltip::new(label.clone())
                                        .build(w, cx)
                                })
                                .when(observed, |this| this.cursor_pointer())
                                .on_hover(move |hovered, window, cx| {
                                    on_hover(&(index, *hovered), window, cx);
                                })
                                .on_click(move |_, window, cx| {
                                    if observed {
                                        on_select(&index, window, cx);
                                    }
                                }),
                        );
                }

                v_flex()
                    .w_full()
                    .child(h_flex().w_full().items_end().child(y_ticks).child(overlay))
                    .child(x_labels)
                    .into_any_element()
            }
        }
    }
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
            label: "12:00".into(),
            tokens: "—".into(),
            requests: "—".into(),
            token_count: None,
            request_count: None,
        };
        let zero = Bucket {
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
