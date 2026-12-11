//! A compact page title row with an optional concise subtitle and aligned
//! right-side actions.

use gpui_kit::base::StyledExt as _;
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::TestSupportExt as _;
use gpui_kit::{
    div, AnyElement, App, IntoElement, ParentElement, RenderOnce, SharedString, Styled, Window,
};

#[derive(IntoElement)]
pub struct PageHeader {
    id: SharedString,
    title: SharedString,
    description: Option<SharedString>,
    actions: Option<AnyElement>,
}

impl PageHeader {
    pub fn new(id: impl Into<SharedString>, title: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            title: title.into(),
            description: None,
            actions: None,
        }
    }

    pub fn description(mut self, description: impl Into<SharedString>) -> Self {
        self.description = Some(description.into());
        self
    }

    pub fn actions(mut self, actions: impl IntoElement) -> Self {
        self.actions = Some(actions.into_any_element());
        self
    }
}

impl RenderOnce for PageHeader {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let title = self.title.clone();
        h_flex()
            .id(self.id)
            .test_support()
            .aria_label(title.clone())
            .w_full()
            .min_w_0()
            .items_center()
            .justify_between()
            .gap_3()
            .flex_wrap()
            .child(
                v_flex()
                    .min_w_0()
                    .gap(px_gap())
                    .child(
                        div()
                            .text_xl()
                            .font_semibold()
                            .text_color(cx.theme().foreground)
                            .child(title),
                    )
                    .when_some(self.description, |this, description| {
                        this.child(
                            div()
                                .text_xs()
                                .text_color(cx.theme().muted_foreground)
                                .child(description),
                        )
                    }),
            )
            .when_some(self.actions, |this, actions| this.child(actions))
    }
}

fn px_gap() -> gpui_kit::Pixels {
    gpui_kit::px(2.)
}
