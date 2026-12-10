//! An address chip: a monospaced address plus the shared copy button.
//!
//! The overview header owns the two chips; the address text follows the current
//! gateway port, and the copy button reports its short success feedback.

use gpui_kit::component::h_flex;
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::prelude::*;
use gpui_kit::TestSupportExt as _;
use gpui_kit::{
    div, App, Entity, IntoElement, ParentElement, RenderOnce, SharedString, Styled, Window,
};

use super::copy_button::CopyButton;

#[derive(IntoElement)]
pub struct AddressChip {
    id: SharedString,
    address: SharedString,
    copy: Entity<CopyButton>,
}

impl AddressChip {
    pub fn new(
        id: impl Into<SharedString>,
        address: impl Into<SharedString>,
        copy: Entity<CopyButton>,
    ) -> Self {
        Self {
            id: id.into(),
            address: address.into(),
            copy,
        }
    }
}

impl RenderOnce for AddressChip {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        h_flex()
            .id(self.id)
            .test_support()
            .aria_label(self.address.clone())
            .items_center()
            .gap_1()
            .min_w_0()
            .flex_shrink_1()
            .rounded_full()
            .border_1()
            .border_color(cx.theme().border)
            .bg(cx.theme().secondary)
            .pl_3()
            .pr_1()
            .py_1()
            .child(
                div()
                    .min_w_0()
                    .overflow_hidden()
                    .text_ellipsis()
                    .font_family(cx.theme().mono_font_family.clone())
                    .text_sm()
                    .child(self.address),
            )
            .child(self.copy)
    }
}
