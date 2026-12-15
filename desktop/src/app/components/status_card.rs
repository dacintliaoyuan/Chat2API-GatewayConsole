//! One overview status card: crisp elevated surface, subtle semantic pill,
//! restrained status value and compact detail line.

use gpui_kit::base::StyledExt as _;
use gpui_kit::component::{h_flex, tooltip::Tooltip, v_flex, ActiveTheme as _};
use gpui_kit::prelude::*;
use gpui_kit::TestSupportExt as _;
use gpui_kit::{
    div, px, AnyElement, App, IntoElement, ParentElement, RenderOnce, SharedString, Styled, Window,
};

use super::status_dot::{StatusDot, StatusTone};
use crate::app::theme;

#[derive(IntoElement)]
pub struct StatusCard {
    id: SharedString,
    title: SharedString,
    dot_id: Option<SharedString>,
    tone: StatusTone,
    value: SharedString,
    detail: SharedString,
    loading: bool,
    actions: Option<AnyElement>,
}

impl StatusCard {
    pub fn new(
        id: impl Into<SharedString>,
        title: impl Into<SharedString>,
        tone: StatusTone,
    ) -> Self {
        Self {
            id: id.into(),
            title: title.into(),
            dot_id: None,
            tone,
            value: SharedString::default(),
            detail: SharedString::default(),
            loading: false,
            actions: None,
        }
    }

    /// The stable dot id; the login card keeps the legacy `overview-login-dot`.
    pub fn dot_id(mut self, dot_id: impl Into<SharedString>) -> Self {
        self.dot_id = Some(dot_id.into());
        self
    }

    pub fn value(mut self, value: impl Into<SharedString>) -> Self {
        self.value = value.into();
        self
    }

    pub fn detail(mut self, detail: impl Into<SharedString>) -> Self {
        self.detail = detail.into();
        self
    }

    pub fn loading(mut self, loading: bool) -> Self {
        self.loading = loading;
        self
    }

    pub fn actions(mut self, actions: impl IntoElement) -> Self {
        self.actions = Some(actions.into_any_element());
        self
    }
}

impl RenderOnce for StatusCard {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let id = self.id.clone();
        let dot_id = self
            .dot_id
            .clone()
            .unwrap_or_else(|| SharedString::from(format!("{id}-dot")));
        let tone: crate::overview::Tone = self.tone.into();
        let color = theme::tone_color(tone, cx.theme());
        let badge_bg = theme::heat_tint(tone, cx.theme());
        let value = self.value.clone();
        let detail = self.detail.clone();
        let summary = status_summary(&detail);

        v_flex()
            .id(id.clone())
            .test_support()
            .aria_label(self.title.clone())
            .flex_1()
            .min_w_0()
            .gap_2()
            .rounded_lg()
            .border_1()
            .border_color(cx.theme().border)
            .bg(cx.theme().secondary)
            .p(crate::app::theme::metric(cx, 12., 8.))
            .child(
                h_flex()
                    .w_full()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        div()
                            .text_xs()
                            .font_medium()
                            .text_color(cx.theme().muted_foreground)
                            .child(self.title),
                    )
                    .child(
                        h_flex()
                            .items_center()
                            .gap(px(5.))
                            .px(px(8.))
                            .py(px(2.))
                            .rounded_full()
                            .bg(badge_bg)
                            .id(format!("{id}-value"))
                            .test_support()
                            .aria_label(value.clone())
                            .text_color(color)
                            .child(StatusDot::new(dot_id, self.tone).label(value.clone())),
                    ),
            )
            .when(self.loading, |this| {
                this.child(
                    div()
                        .id(format!("{id}-skeleton"))
                        .test_support()
                        .aria_label("正在读取…")
                        .flex()
                        .flex_col()
                        .gap_2()
                        .child(
                            div()
                                .h(px(12.))
                                .w(px(112.))
                                .rounded_sm()
                                .bg(cx.theme().muted),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(cx.theme().muted_foreground)
                                .child("正在读取…"),
                        ),
                )
            })
            .when(!self.loading && self.tone != StatusTone::Good, |this| {
                this.child(
                    div()
                        .id(format!("{id}-detail"))
                        .test_support()
                        .aria_label(detail.clone())
                        .min_w_0()
                        .text_xs()
                        .text_color(cx.theme().muted_foreground)
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .tooltip(move |w, cx| Tooltip::new(detail.clone()).build(w, cx))
                        .child(summary),
                )
            })
            .when_some(self.actions, |this, actions| this.child(actions))
    }
}

fn status_summary(detail: &str) -> String {
    if detail.contains("未找到网关二进制") {
        "未找到网关程序，请检查安装目录".into()
    } else if detail.contains("10061") || detail.contains("连接被拒绝") {
        "网关连接被拒绝，请检查服务状态".into()
    } else {
        detail.lines().next().unwrap_or_default().to_owned()
    }
}

#[cfg(test)]
mod summary_tests {
    use super::status_summary;

    #[test]
    fn installation_error_takes_priority() {
        assert_eq!(status_summary("10061 · 未找到网关二进制"), "未找到网关程序，请检查安装目录");
        assert_eq!(status_summary("连接被拒绝"), "网关连接被拒绝，请检查服务状态");
        assert_eq!(status_summary("等待登录\n诊断信息"), "等待登录");
        assert_eq!(status_summary(""), "");
    }
}
