//! A card container with a title, an optional description and content.

use gpui_kit::base::StyledExt as _;
use gpui_kit::component::v_flex;
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::prelude::*;
use gpui_kit::TestSupportExt as _;
use gpui_kit::{div, App, IntoElement, ParentElement, RenderOnce, SharedString, Styled, Window};

#[derive(IntoElement)]
pub struct SectionCard {
    id: SharedString,
    title: SharedString,
    description: Option<SharedString>,
    children: Vec<gpui_kit::AnyElement>,
}

impl SectionCard {
    pub fn new(id: impl Into<SharedString>, title: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            title: title.into(),
            description: None,
            children: Vec::new(),
        }
    }

    pub fn description(mut self, description: impl Into<SharedString>) -> Self {
        self.description = Some(description.into());
        self
    }
}

impl ParentElement for SectionCard {
    fn extend(&mut self, elements: impl IntoIterator<Item = gpui_kit::AnyElement>) {
        self.children.extend(elements);
    }
}

impl RenderOnce for SectionCard {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let title = self.title.clone();
        v_flex()
            .id(self.id)
            .test_support()
            .aria_label(title.clone())
            .w_full()
            .min_w_0()
            .gap_3()
            .rounded_lg()
            .border_1()
            .border_color(cx.theme().border)
            .bg(cx.theme().secondary)
            .p_4()
            .child(div().font_semibold().child(title))
            .when_some(self.description, |this, description| {
                this.child(
                    div()
                        .text_sm()
                        .text_color(cx.theme().muted_foreground)
                        .child(description),
                )
            })
            .children(self.children)
    }
}
