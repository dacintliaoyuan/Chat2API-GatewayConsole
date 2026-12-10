//! One overview status card: a title, a semantic value and its own detail line.
//!
//! A failed read keeps its reason on the card; a first read shows a skeleton
//! instead of a full-page spinner.

use gpui_kit::base::StyledExt as _;
use gpui_kit::component::h_flex;
use gpui_kit::component::v_flex;
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::prelude::*;
use gpui_kit::TestSupportExt as _;
use gpui_kit::{
    div, px, AnyElement, App, IntoElement, ParentElement, RenderOnce, SharedString, Styled, Window,
};

use super::status_dot::{StatusDot, StatusTone};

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

fn tone_color(tone: StatusTone, cx: &App) -> gpui_kit::Hsla {
    match tone {
        StatusTone::Good => cx.theme().success,
        StatusTone::Warn => cx.theme().warning,
        StatusTone::Bad => cx.theme().danger,
        StatusTone::Neutral => cx.theme().muted_foreground,
    }
}

impl RenderOnce for StatusCard {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let id = self.id.clone();
        let dot_id = self
            .dot_id
            .clone()
            .unwrap_or_else(|| SharedString::from(format!("{id}-dot")));
        let color = tone_color(self.tone, cx);
        let value = self.value.clone();
        let detail = self.detail.clone();
        let mono = cx.theme().mono_font_family.clone();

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
            .p_4()
            .child(
                h_flex()
                    .items_center()
                    .gap_2()
                    .child(StatusDot::new(dot_id, self.tone).label(value.clone()))
                    .child(div().font_semibold().child(self.title)),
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
                                .h(px(10.))
                                .w(px(112.))
                                .rounded_sm()
                                .bg(cx.theme().muted),
                        )
                        .child(
                            div()
                                .text_sm()
                                .text_color(cx.theme().muted_foreground)
                                .child("正在读取…"),
                        ),
                )
            })
            .when(!self.loading, |this| {
                this.child(
                    div()
                        .id(format!("{id}-value"))
                        .test_support()
                        .aria_label(value.clone())
                        .font_family(mono.clone())
                        .text_xl()
                        .font_semibold()
                        .text_color(color)
                        .child(value),
                )
                .child(
                    div()
                        .id(format!("{id}-detail"))
                        .test_support()
                        .aria_label(detail.clone())
                        .min_w_0()
                        .text_sm()
                        .text_color(cx.theme().muted_foreground)
                        .child(detail),
                )
            })
            .when_some(self.actions, |this, actions| this.child(actions))
    }
}
