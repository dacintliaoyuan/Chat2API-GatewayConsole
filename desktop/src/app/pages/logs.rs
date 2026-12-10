//! Run logs placeholder (#172 owns live stream, history and UM login rounds).

use std::sync::Arc;

use gpui_kit::component::v_flex;
use gpui_kit::prelude::*;
use gpui_kit::TestSupportExt as _;
use gpui_kit::{div, Context, IntoElement, ParentElement, Render, Styled, Window};

use crate::app::components::{page_header::PageHeader, section_card::SectionCard};
use crate::app::services::Services;

pub struct LogsPage {
    services: Arc<Services>,
}

impl LogsPage {
    pub fn new(_cx: &mut Context<Self>, services: Arc<Services>) -> Self {
        Self { services }
    }

    pub fn start(&mut self, _cx: &mut Context<Self>) {}

    pub fn refresh_now(&mut self, cx: &mut Context<Self>) {
        cx.notify();
    }

    pub fn services(&self) -> Arc<Services> {
        Arc::clone(&self.services)
    }
}

impl Render for LogsPage {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let description = "运行日志将在后续票中接入实时流、历史检索与 UM 登录轮次。";
        v_flex()
            .id("page-logs")
            .test_support()
            .aria_label("运行日志")
            .size_full()
            .min_w_0()
            .min_h_0()
            .child(
                div().px_6().pt_6().pb_4().child(
                    PageHeader::new("page-logs-header", "运行日志").description(description),
                ),
            )
            .child(
                div()
                    .id("page-logs-scroll")
                    .test_support()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .overflow_y_scroll()
                    .child(
                        SectionCard::new("page-logs-placeholder", "日志流")
                            .description(description),
                    ),
            )
    }
}
