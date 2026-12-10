//! A semantic status dot: good, warn, bad or neutral.

use gpui_kit::component::h_flex;
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::prelude::*;
use gpui_kit::TestSupportExt as _;
use gpui_kit::{
    div, px, App, Hsla, IntoElement, ParentElement, RenderOnce, SharedString, Styled, Window,
};

use crate::overview::Tone;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StatusTone {
    Good,
    Warn,
    Bad,
    Neutral,
}

impl From<Tone> for StatusTone {
    fn from(tone: Tone) -> Self {
        match tone {
            Tone::Good => Self::Good,
            Tone::Warn => Self::Warn,
            Tone::Bad => Self::Bad,
            Tone::Neutral => Self::Neutral,
        }
    }
}

impl From<StatusTone> for Tone {
    fn from(tone: StatusTone) -> Self {
        match tone {
            StatusTone::Good => Self::Good,
            StatusTone::Warn => Self::Warn,
            StatusTone::Bad => Self::Bad,
            StatusTone::Neutral => Self::Neutral,
        }
    }
}

#[derive(IntoElement)]
pub struct StatusDot {
    id: SharedString,
    tone: StatusTone,
    label: Option<SharedString>,
}

impl StatusDot {
    pub fn new(id: impl Into<SharedString>, tone: StatusTone) -> Self {
        Self {
            id: id.into(),
            tone,
            label: None,
        }
    }

    pub fn label(mut self, label: impl Into<SharedString>) -> Self {
        self.label = Some(label.into());
        self
    }
}

fn tone_color(tone: StatusTone, cx: &App) -> Hsla {
    crate::app::theme::tone_color(tone.into(), cx.theme())
}

impl RenderOnce for StatusDot {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let color = tone_color(self.tone, cx);
        let label = self.label.clone().unwrap_or_default();
        h_flex()
            .id(self.id)
            .test_support()
            .aria_label(label.clone())
            .items_center()
            .gap_2()
            .child(div().size(px(8.)).flex_shrink_0().rounded_full().bg(color))
            .when(self.label.is_some(), |this| {
                this.child(div().text_sm().child(label))
            })
    }
}
