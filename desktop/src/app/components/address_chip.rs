//! An address chip: a compact monospaced loopback address plus the shared copy
//! button, styled to sit cleanly in the Argus-style overview toolbar.

use gpui_kit::component::h_flex;
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::prelude::*;
use gpui_kit::TestSupportExt as _;
use gpui_kit::{
    div, px, App, Entity, IntoElement, ParentElement, RenderOnce, SharedString, Styled, Window,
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
            .aria_label(self.copy.read(cx).text().to_owned())
            .min_h(px(28.))
            .items_center()
            .gap_1()
            .min_w_0()
            .flex_shrink_1()
            .rounded_md()
            .border_1()
            .border_color(cx.theme().border)
            .bg(cx.theme().button)
            .pl(px(10.))
            .pr(px(3.))
            .child(
                div()
                    .min_w_0()
                    .overflow_hidden()
                    .text_ellipsis()
                    .whitespace_nowrap()
                    .font_family(cx.theme().mono_font_family.clone())
                    .text_xs()
                    .text_color(cx.theme().foreground)
                    .child(self.address),
            )
            .child(self.copy)
    }
}
