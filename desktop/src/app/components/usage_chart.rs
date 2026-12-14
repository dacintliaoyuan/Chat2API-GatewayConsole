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

use crate::usage::Bucket;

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

pub fn bar_height(value: Option<i64>, max: i64) -> f32 {
    let value = value.unwrap_or(0).max(0) as f32;
    2. + (value / max as f32) * 124.
}

pub fn readout(bucket: &Bucket, metric: ChartMetric, pinned: bool) -> String {
    let value = match metric {
        ChartMetric::Tokens => &bucket.tokens,
        ChartMetric::Requests => &bucket.requests,
    };
    let prefix = if pinned { "已固定 · " } else { "" };
    format!("{prefix}{} · {} {value}", bucket.label, metric.label())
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

type HoverHandler = Arc<dyn Fn(&Option<usize>, &mut Window, &mut App) + 'static>;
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
        handler: impl Fn(&Option<usize>, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_hover = Arc::new(handler);
        self
    }

    pub fn on_select(
        mut self,
        handler: impl Fn(&usize, &mut Window, &mut App) + 'static,
    ) -> Self {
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
        let max = max_value(&vals);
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
        let y_ticks = v_flex()
            .w(axis_width)
            .h(px(152.))
            .flex_shrink_0()
            .justify_between()
            .items_end()
            .pr_2()
            .font_family(mono.clone())
            .text_xs()
            .text_color(muted.opacity(0.8))
            .child(format_axis_num(max))
            .child(format_axis_num(max / 2))
            .child("0");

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
                    let label = readout(bucket, self.metric, false);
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
                    let on_hover_bar = Arc::clone(&on_hover);
                    let on_select_bar = Arc::clone(&on_select);
                    bars = bars.child(
                        v_flex()
                            .id(format!("{id}-bucket-{index}"))
                            .test_support()
                            .aria_label(label)
                            .relative()
                            .flex_1()
                            .h_full()
                            .justify_end()
                            .cursor_pointer()
                            .when(active, |this| this.bg(series_color.opacity(0.06)))
                            .on_hover(move |hovered, window, cx| {
                                if *hovered {
                                    on_hover(&Some(index), window, cx);
                                } else {
                                    on_hover(&None, window, cx);
                                }
                            })
                            .on_click(move |_, window, cx| on_select(&index, window, cx))
                            .child(
                                div()
                                    .id(format!("{id}-bar-{index}"))
                                    .w_full()
                                    .h(px(height))
                                    .rounded_t(px(4.))
                                    .border_t_1()
                                    .border_color(series_color)
                                    .bg(fill)
                                    .on_hover(move |hovered, window, cx| {
                                        if *hovered {
                                            on_hover_bar(&Some(index), window, cx);
                                        } else {
                                            on_hover_bar(&None, window, cx);
                                        }
                                    })
                                    .on_click(move |_, window, cx| {
                                        on_select_bar(&index, window, cx)
                                    }),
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
                let metric = self.metric;
                let area_data = self.buckets.clone();
                let area = AreaChart::new(area_data)
                    .id(format!("{id}-area"))
                    .x(|bucket: &Bucket| SharedString::from(bucket.label.clone()))
                    .y(move |bucket: &Bucket| match metric {
                        ChartMetric::Tokens => bucket.token_count.unwrap_or(0) as f64,
                        ChartMetric::Requests => bucket.request_count.unwrap_or(0) as f64,
                    })
                    .stroke(series_color)
                    .fill(linear_gradient(
                        0.,
                        linear_color_stop(series_color.opacity(0.32), 0.),
                        linear_color_stop(series_color.opacity(0.02), 1.),
                    ))
                    .y_domain(0., max as f64)
                    .y_padding(8., 8.)
                    .natural()
                    .grid(true)
                    .x_axis(false)
                    .interactive(false)
                    .appear(false);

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
                    .child(div().absolute().inset_0().overflow_hidden().child(area));

                for (index, bucket) in self.buckets.iter().enumerate() {
                    let label = readout(bucket, self.metric, false);
                    let active = selected == Some(index) || hovered == Some(index);
                    let diameter = if active { 9. } else { 6. };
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
                        .when(active, |this| {
                            this.child(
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
                                .aria_label(label)
                                .absolute()
                                .left(relative(x))
                                .ml(px(-diameter / 2.))
                                .bottom(px(height - diameter / 2.))
                                .size(px(diameter))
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
                                .absolute()
                                .top_0()
                                .bottom_0()
                                .left(relative(left))
                                .w(relative(right - left))
                                .cursor_pointer()
                                .on_hover(move |hovered, window, cx| {
                                    if *hovered {
                                        on_hover(&Some(index), window, cx);
                                    } else {
                                        on_hover(&None, window, cx);
                                    }
                                })
                                .on_click(move |_, window, cx| on_select(&index, window, cx)),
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
