//! One request-page KPI card with subtle Argus-style semantic tinting on
//! failure counts and crisp tabular numeric alignment.

use gpui_kit::base::StyledExt as _;
use gpui_kit::component::{h_flex, v_flex, ActiveTheme as _};
use gpui_kit::prelude::*;
use gpui_kit::TestSupportExt as _;
use gpui_kit::{
    div, px, App, IntoElement, ParentElement, RenderOnce, SharedString, Styled, Window,
};

use crate::app::theme;
use crate::overview::Tone;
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
        let changed = theme::highlight(self.id.clone(), &self.card.value, _window, cx);
        let danger = tone(&self.card) == KpiTone::Danger;
        let detail_color = if danger {
            cx.theme().danger
        } else {
            cx.theme().muted_foreground
        };
        let card_bg = if danger {
            theme::heat_tint(Tone::Bad, cx.theme())
        } else {
            cx.theme().secondary
        };
        let border_color = if changed && !danger {
            cx.theme().primary
        } else if danger {
            cx.theme().danger.opacity(0.32)
        } else {
            cx.theme().border
        };
        let mono = cx.theme().mono_font_family.clone();
        let long_value = self.card.value.chars().count() > 6;

        v_flex()
            .id(self.id)
            .test_support()
            .aria_label(self.card.label.clone())
            .aria_description(self.card.detail.clone())
            .flex_1()
            .min_w(px(110.))
            .gap(px(4.))
            .rounded_lg()
            .border_1()
            .border_color(border_color)
            .bg(card_bg)
            .px(crate::app::theme::metric(cx, 14., 10.))
            .py(crate::app::theme::metric(cx, 14., 10.))
            .child(
                h_flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_xs()
                            .text_color(cx.theme().muted_foreground)
                            .child(self.card.label.clone()),
                    )
                    .when(danger, |this| {
                        this.child(div().size(px(6.)).rounded_full().bg(cx.theme().danger))
                    }),
            )
            .child(
                div()
                    .font_family(mono)
                    .font_semibold()
                    .text_color(if danger {
                        cx.theme().danger
                    } else {
                        cx.theme().foreground
                    })
                    .when(long_value, |this| this.text_lg())
                    .when(!long_value, |this| {
                        this.text_size(crate::app::theme::metric(cx, 24., 21.))
                    })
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
