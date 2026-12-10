//! Settings placeholder (#175 owns UM account, local gateway and appearance).

use std::sync::Arc;

use gpui_kit::component::v_flex;
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::prelude::*;
use gpui_kit::TestSupportExt as _;
use gpui_kit::{div, Context, IntoElement, ParentElement, Render, Styled, Window};

use crate::app::components::{page_header::PageHeader, section_card::SectionCard};
use crate::app::services::Services;
use crate::app::SettingsFocus;

pub struct SettingsPage {
    services: Arc<Services>,
    focus: SettingsFocus,
}

impl SettingsPage {
    pub fn new(_cx: &mut Context<Self>, services: Arc<Services>) -> Self {
        Self {
            services,
            focus: SettingsFocus::None,
        }
    }

    pub fn focus_account(&mut self, cx: &mut Context<Self>) {
        self.focus = SettingsFocus::Account;
        cx.notify();
    }

    pub fn focus(&self) -> SettingsFocus {
        self.focus
    }

    pub fn start(&mut self, _cx: &mut Context<Self>) {}

    pub fn refresh_now(&mut self, cx: &mut Context<Self>) {
        cx.notify();
    }

    pub fn services(&self) -> Arc<Services> {
        Arc::clone(&self.services)
    }
}

impl Render for SettingsPage {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let config = self.services.config_snapshot();
        let appearance = crate::app::theme::AppearanceSettings::from_config(&config);
        let account_focused = self.focus == SettingsFocus::Account;
        let description = "设置将在后续票中接入 UM 账号、本机网关与外观选项。";
        v_flex()
            .id("page-settings")
            .test_support()
            .aria_label("设置")
            .size_full()
            .min_w_0()
            .min_h_0()
            .child(
                div().px_6().pt_6().pb_4().child(
                    PageHeader::new("page-settings-header", "设置").description(description),
                ),
            )
            .child(
                div()
                    .id("page-settings-scroll")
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
                        SectionCard::new("settings-account-card", "UM 账号")
                            .description(if account_focused {
                                "已从首次启动入口定位到账号设置。"
                            } else {
                                "UM 账号与人工接管将在后续票中接入。"
                            })
                            .child(
                                div()
                                    .id("settings-account-placeholder")
                                    .text_sm()
                                    .child("账号、密码与人工接管入口暂未启用。"),
                            ),
                    )
                    .child(
                        SectionCard::new("settings-gateway-card", "本机网关")
                            .description("本机模型 API 的监听地址。")
                            .child(
                                div()
                                    .id("settings-gateway-address")
                                    .font_family(cx.theme().mono_font_family.clone())
                                    .text_sm()
                                    .child(format!("http://127.0.0.1:{}", config.model_api_port)),
                            )
                            .child(
                                div()
                                    .id("settings-gateway-placeholder")
                                    .text_sm()
                                    .child("端口切换与按需端口审计将在后续票中接入。"),
                            ),
                    )
                    .child(
                        SectionCard::new("settings-appearance-card", "外观")
                            .description(format!(
                                "主题 {} · 侧栏 {} · 自动刷新 {} 秒 · 降低透明度 {}",
                                appearance.theme.key(),
                                appearance.sidebar.key(),
                                appearance.auto_refresh.seconds(),
                                if appearance.reduce_transparency {
                                    "开启"
                                } else {
                                    "关闭"
                                }
                            ))
                            .child(
                                div()
                                    .id("settings-appearance-placeholder")
                                    .text_sm()
                                    .text_color(cx.theme().muted_foreground)
                                    .child("主题、侧栏与透明度控件将在后续票中接入。"),
                            ),
                    ),
            )
    }
}
