//! Help placeholder (#175 owns the searchable read-only guidance).

use std::sync::Arc;

use gpui_kit::component::v_flex;
use gpui_kit::prelude::*;
use gpui_kit::TestSupportExt as _;
use gpui_kit::{div, Context, IntoElement, ParentElement, Render, Styled, Window};

use crate::app::components::{page_header::PageHeader, section_card::SectionCard};
use crate::app::services::Services;

pub struct HelpPage {
    services: Arc<Services>,
}

impl HelpPage {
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

impl Render for HelpPage {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let description = "帮助将在后续票中提供可搜索的只读指引与快捷键说明。";
        v_flex()
            .id("page-help")
            .test_support()
            .aria_label("帮助")
            .size_full()
            .min_w_0()
            .min_h_0()
            .child(
                div()
                    .px_6()
                    .pt_6()
                    .pb_4()
                    .child(PageHeader::new("page-help-header", "帮助").description(description)),
            )
            .child(
                div()
                    .id("page-help-scroll")
                    .test_support()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .overflow_y_scroll()
                    .child(
                        SectionCard::new("page-help-placeholder", "使用指引")
                            .description(description),
                    ),
            )
    }
}
