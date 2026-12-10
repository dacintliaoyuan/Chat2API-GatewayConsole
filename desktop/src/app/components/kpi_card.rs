//! One request-page KPI card. The failure detail is the only value that uses the
//! fixed error tone; every other detail stays muted.

use gpui_kit::base::StyledExt as _;
use gpui_kit::component::v_flex;
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::prelude::*;
use gpui_kit::TestSupportExt as _;
use gpui_kit::{
    div, px, App, IntoElement, ParentElement, RenderOnce, SharedString, Styled, Window,
};

use crate::usage::MetricCard;

/// The two ink levels a KPI detail can use. `Danger` is reserved for a real
/// failure count, matching `MetricCard::detail_tone == 2`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KpiTone {
    Muted,
    Danger,
}

pub fn tone(card: &MetricCard) -> KpiTone {
    if card.detail_tone == 2 {
        KpiTone::Danger
    } else {
        KpiTone::Muted
    }
}

#[derive(IntoElement)]
pub struct KpiCard {
    id: SharedString,
    card: MetricCard,
}

impl KpiCard {
    pub fn new(id: impl Into<SharedString>, card: MetricCard) -> Self {
        Self {
            id: id.into(),
            card,
        }
    }
}

impl RenderOnce for KpiCard {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let danger = tone(&self.card) == KpiTone::Danger;
        let detail_color = if danger {
            cx.theme().danger
        } else {
            cx.theme().muted_foreground
        };
        let long_value = self.card.value.chars().count() > 6;
        v_flex()
            .id(self.id)
            .test_support()
            .aria_label(self.card.label.clone())
            .aria_description(self.card.detail.clone())
            .flex_1()
            .min_w(px(120.))
            .gap_1()
            .rounded_lg()
            .border_1()
            .border_color(cx.theme().border)
            .bg(cx.theme().secondary)
            .p_3()
            .child(
                div()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child(self.card.label.clone()),
            )
            .child(
                div()
                    .whitespace_nowrap()
                    .font_semibold()
                    .when(long_value, |this| this.text_xl())
                    .when(!long_value, |this| this.text_2xl())
                    .child(self.card.value.clone()),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(detail_color)
                    .child(self.card.detail.clone()),
            )
    }
}
