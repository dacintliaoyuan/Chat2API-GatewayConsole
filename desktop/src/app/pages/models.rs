//! Model catalog placeholder (#173 owns the table and context probe panel).

use std::sync::Arc;

use gpui_kit::component::v_flex;
use gpui_kit::prelude::*;
use gpui_kit::TestSupportExt as _;
use gpui_kit::{div, Context, IntoElement, ParentElement, Render, Styled, Window};

use crate::app::components::{page_header::PageHeader, section_card::SectionCard};
use crate::app::services::Services;

pub struct ModelsPage {
    services: Arc<Services>,
}

impl ModelsPage {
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

impl Render for ModelsPage {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let description = "模型目录将在后续票中接入可用模型、上下文能力探测与历史。";
        v_flex()
            .id("page-models")
            .test_support()
            .aria_label("模型目录")
            .size_full()
            .min_w_0()
            .min_h_0()
            .child(
                div().px_6().pt_6().pb_4().child(
                    PageHeader::new("page-models-header", "模型目录").description(description),
                ),
            )
            .child(
                div()
                    .id("page-models-scroll")
                    .test_support()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .overflow_y_scroll()
                    .child(
                        SectionCard::new("page-models-placeholder", "模型表")
                            .description(description),
                    ),
            )
    }
}
