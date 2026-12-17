//! A read-only notice whose text participates in GPUI text selection.

use gpui_kit::base::SelectableText;
use gpui_kit::prelude::*;
use gpui_kit::TestSupportExt as _;
use gpui_kit::{
    div, App, ElementId, Hsla, IntoElement, ParentElement, RenderOnce, SharedString, Styled, Window,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum NoticeSize {
    XSmall,
    Small,
}

#[derive(IntoElement)]
pub struct SelectableNotice {
    id: &'static str,
    message: SharedString,
    color: Hsla,
    size: NoticeSize,
}

impl SelectableNotice {
    pub fn new(id: &'static str, message: impl Into<SharedString>, color: Hsla) -> Self {
        Self {
            id,
            message: message.into(),
            color,
            size: NoticeSize::XSmall,
        }
    }

    pub fn small(mut self) -> Self {
        self.size = NoticeSize::Small;
        self
    }
}

impl RenderOnce for SelectableNotice {
    fn render(self, _: &mut Window, _: &mut App) -> impl IntoElement {
        let selection_id = ElementId::from((ElementId::from(self.id), self.message.clone()));
        let container = div()
            .id(self.id)
            .test_support()
            .focusable()
            .aria_label(self.message.clone())
            .text_color(self.color);
        let container = match self.size {
            NoticeSize::XSmall => container.text_xs(),
            NoticeSize::Small => container.text_sm(),
        };
        container.child(SelectableText::new(selection_id, self.message))
    }
}
