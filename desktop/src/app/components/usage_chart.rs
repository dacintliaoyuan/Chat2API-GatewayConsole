//! The overview usage trend chart.
//!
//! Buckets come from `usage::read_usage`. The chart switches between bars and a
//! step line, between Token and request metrics, shows a hover readout and pins a
//! bucket on click. The left/right arrow keys move the pinned bucket; the readout
//! never invents a value for a bucket the ledger did not record.

use std::sync::Arc;

use gpui_kit::component::h_flex;
use gpui_kit::component::v_flex;
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::prelude::*;
use gpui_kit::TestSupportExt as _;
use gpui_kit::{
    div, px, relative, App, FocusHandle, IntoElement, KeyDownEvent, ParentElement, RenderOnce,
    SharedString, Styled, Window,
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
    2. + (value / max as f32) * 108.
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
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let id = self.id.clone();
        if self.buckets.is_empty() {
            return div()
                .id(format!("{id}-empty"))
                .test_support()
                .aria_label("暂无用量数据")
                .h(px(150.))
                .w_full()
                .flex()
                .items_center()
                .justify_center()
                .rounded_md()
                .border_1()
                .border_color(cx.theme().border)
                .text_sm()
                .text_color(cx.theme().muted_foreground)
                .child("暂无用量数据")
                .into_any_element();
        }

        let values = values(&self.buckets, self.metric);
        let max = max_value(&values);
        let bucket_count = self.buckets.len();
        let bar = cx.theme().primary;
        let muted = cx.theme().muted_foreground;
        let selected = self.pinned;
        let hovered = self.hovered;
        let on_hover = Arc::clone(&self.on_hover);
        let on_select = Arc::clone(&self.on_select);
        let on_key = Arc::clone(&self.on_key);
        let focus = self.focus.clone();
        let focus_click = focus.clone();

        match self.mode {
            ChartMode::Bar => {
                let mut chart = h_flex()
                    .id(id.clone())
                    .test_support()
                    .aria_label("用量趋势图")
                    .track_focus(&focus)
                    .tab_stop(true)
                    .on_click(move |_, window, cx| {
                        window.focus(&focus_click, cx);
                    })
                    .on_key_down(move |event, window, cx| on_key(event, window, cx))
                    .h(px(150.))
                    .w_full()
                    .items_end()
                    .gap_1();
                for (index, bucket) in self.buckets.iter().enumerate() {
                    let label = readout(bucket, self.metric, false);
                    let height = bar_height(values[index], max);
                    let active = selected == Some(index) || hovered == Some(index);
                    let color = if active { bar } else { bar.opacity(0.65) };
                    let on_hover = Arc::clone(&on_hover);
                    let on_select = Arc::clone(&on_select);
                    let on_hover_bar = Arc::clone(&on_hover);
                    let on_select_bar = Arc::clone(&on_select);
                    chart = chart.child(
                        v_flex()
                            .id(format!("{id}-bucket-{index}"))
                            .test_support()
                            .aria_label(label)
                            .flex_1()
                            .h_full()
                            .justify_end()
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
                                    .rounded_t_sm()
                                    .bg(color)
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
                chart.into_any_element()
            }
            ChartMode::Line => {
                let mut chart = div()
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
                    .h(px(150.))
                    .w_full();
                for (index, bucket) in self.buckets.iter().enumerate() {
                    let label = readout(bucket, self.metric, false);
                    let height = bar_height(values[index], max);
                    let left = index as f32 / bucket_count as f32;
                    let width = 1.0 / bucket_count as f32;
                    let active = selected == Some(index) || hovered == Some(index);
                    let color = if active { bar } else { bar.opacity(0.65) };
                    let on_hover = Arc::clone(&on_hover);
                    let on_select = Arc::clone(&on_select);
                    chart = chart
                        .child(
                            div()
                                .absolute()
                                .left(relative(left))
                                .bottom(px(height))
                                .w(relative(width))
                                .h(px(2.))
                                .bg(color),
                        )
                        .child(
                            div()
                                .id(format!("{id}-line-point-{index}"))
                                .test_support()
                                .aria_label(label)
                                .absolute()
                                .left(relative(left + width / 2. - 0.005))
                                .bottom(px(height - 3.))
                                .size(px(6.))
                                .rounded_full()
                                .bg(if active { bar } else { muted })
                                .on_hover(move |hovered, window, cx| {
                                    if *hovered {
                                        on_hover(&Some(index), window, cx);
                                    } else {
                                        on_hover(&None, window, cx);
                                    }
                                })
                                .on_click(move |_, window, cx| on_select(&index, window, cx)),
                        );
                    if index + 1 < bucket_count {
                        let next = bar_height(values[index + 1], max);
                        let top = height.min(next);
                        let span = (height - next).abs();
                        chart = chart.child(
                            div()
                                .absolute()
                                .left(relative(left + width))
                                .bottom(px(top))
                                .w(px(2.))
                                .h(px(span.max(2.)))
                                .bg(bar.opacity(0.5)),
                        );
                    }
                }
                chart.into_any_element()
            }
        }
    }
}
