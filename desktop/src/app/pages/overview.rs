//! Overview placeholder (#170 owns the real cards and live pulse strip).
//!
//! #169 keeps the first-open path visible: a legal missing credentials file
//! shows 「尚未登录」 and the 「配置账号」 entry without opening a login.

use std::sync::Arc;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::v_flex;
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::prelude::*;
use gpui_kit::TestSupportExt as _;
use gpui_kit::{div, Context, EventEmitter, IntoElement, ParentElement, Render, Styled, Window};

use crate::account::LoadOutcome;
use crate::app::components::{
    page_header::PageHeader, section_card::SectionCard, status_dot::StatusDot,
};
use crate::app::services::Services;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PageEvent {
    /// The first-open 「配置账号」 entry asks the shell for the settings page.
    ConfigureAccount,
}

impl EventEmitter<PageEvent> for OverviewPage {}

pub struct OverviewPage {
    services: Arc<Services>,
}

impl OverviewPage {
    pub fn new(_cx: &mut Context<Self>, services: Arc<Services>) -> Self {
        Self { services }
    }

    /// Starts any refresh loop. The placeholder has no read source yet, so it
    /// intentionally does not spawn a loop that would keep tests awake.
    pub fn start(&mut self, _cx: &mut Context<Self>) {}

    pub fn refresh_now(&mut self, cx: &mut Context<Self>) {
        cx.notify();
    }

    pub fn services(&self) -> Arc<Services> {
        Arc::clone(&self.services)
    }
}

impl Render for OverviewPage {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let credentials = self
            .services
            .credentials
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone();
        let (tone, label, detail) = match &credentials {
            LoadOutcome::Missing => (
                crate::app::components::status_dot::StatusTone::Warn,
                "尚未登录",
                "首次启动已跳过登录；配置 UM 账号后由本机网关自动登录。".to_string(),
            ),
            LoadOutcome::Loaded(_) => (
                crate::app::components::status_dot::StatusTone::Good,
                "已配置账号",
                "凭据保存在本机，密码不会显示在界面上。".to_string(),
            ),
            LoadOutcome::Unusable(reason) => (
                crate::app::components::status_dot::StatusTone::Bad,
                "已保存的账号信息无法读取",
                reason.clone(),
            ),
        };
        let configured = matches!(credentials, LoadOutcome::Loaded(_));
        let port = self.services.config_snapshot().model_api_port;

        v_flex()
            .id("page-overview")
            .test_support()
            .aria_label("总览")
            .size_full()
            .min_w_0()
            .min_h_0()
            .gap_4()
            .p_6()
            .child(
                PageHeader::new("page-overview-header", "总览")
                    .description("本机网关的当前状态与用量入口。"),
            )
            .child(
                div()
                    .id("page-overview-scroll")
                    .test_support()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .overflow_y_scroll()
                    .p_6()
                    .flex()
                    .flex_col()
                    .gap_4()
                    .child(
                        SectionCard::new("overview-login-card", "登录状态")
                            .child(StatusDot::new("overview-login-dot", tone).label(label))
                            .child(
                                div()
                                    .id("overview-login-detail")
                                    .text_sm()
                                    .text_color(cx.theme().muted_foreground)
                                    .child(detail),
                            )
                            .when(!configured, |this| {
                                this.child(
                                    div()
                                        .id("overview-configure-account")
                                        .test_support()
                                        .aria_label("配置账号")
                                        .child(
                                            Button::new("overview-configure-account-button")
                                                .primary()
                                                .label("配置账号")
                                                .on_click(cx.listener(|_, _, _, cx| {
                                                    cx.emit(PageEvent::ConfigureAccount);
                                                })),
                                        ),
                                )
                            }),
                    )
                    .child(
                        SectionCard::new("overview-gateway-card", "本机网关")
                            .description("本票只验证底座，详细状态与实时脉搏区由 #170 接入。")
                            .child(
                                div()
                                    .id("overview-address")
                                    .font_family(cx.theme().mono_font_family.clone())
                                    .text_sm()
                                    .child(format!("http://127.0.0.1:{port}")),
                            )
                            .child(
                                div()
                                    .id("overview-gateway-placeholder")
                                    .text_sm()
                                    .child("网关监督状态、实时脉搏区与用量趋势将在后续票中显示。"),
                            ),
                    ),
            )
    }
}
