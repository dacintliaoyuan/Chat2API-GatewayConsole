//! Request diagnostics placeholder (#171 owns the table, drawer and CSV export).

use std::sync::Arc;

use gpui_kit::component::v_flex;
use gpui_kit::prelude::*;
use gpui_kit::TestSupportExt as _;
use gpui_kit::{div, Context, IntoElement, ParentElement, Render, Styled, Window};

use crate::app::components::{page_header::PageHeader, section_card::SectionCard};
use crate::app::services::Services;
use crate::app::RequestPreset;

pub struct RequestsPage {
    services: Arc<Services>,
    preset: Option<RequestPreset>,
}

impl RequestsPage {
    pub fn new(_cx: &mut Context<Self>, services: Arc<Services>) -> Self {
        Self {
            services,
            preset: None,
        }
    }

    pub fn apply_preset(&mut self, preset: RequestPreset, cx: &mut Context<Self>) {
        self.preset = Some(preset);
        cx.notify();
    }

    pub fn preset(&self) -> Option<RequestPreset> {
        self.preset
    }

    pub fn start(&mut self, _cx: &mut Context<Self>) {}

    pub fn refresh_now(&mut self, cx: &mut Context<Self>) {
        cx.notify();
    }

    pub fn services(&self) -> Arc<Services> {
        Arc::clone(&self.services)
    }
}

impl Render for RequestsPage {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let preset = self
            .preset
            .map(|preset| {
                format!(
                    "预设筛选：{} · {}。",
                    preset.result.key(),
                    preset.range.key()
                )
            })
            .unwrap_or_default();
        let description =
            "请求诊断将在后续票中接入虚拟滚动请求表、右侧详情抽屉、指标卡与 CSV 导出。";
        v_flex()
            .id("page-requests")
            .test_support()
            .aria_label("请求诊断")
            .size_full()
            .min_w_0()
            .min_h_0()
            .child(div().px_6().pt_6().pb_4().child(
                PageHeader::new("page-requests-header", "请求诊断").description(description),
            ))
            .child(
                div()
                    .id("page-requests-scroll")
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
                        SectionCard::new("page-requests-placeholder", "请求列表")
                            .description(description)
                            .when(!preset.is_empty(), |this| {
                                this.child(div().id("page-requests-preset").text_sm().child(preset))
                            }),
                    ),
            )
    }
}
