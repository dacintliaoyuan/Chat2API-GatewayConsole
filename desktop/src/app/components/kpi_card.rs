//! One request-page KPI card with subtle Argus-style semantic tinting on
//! failure counts and crisp tabular numeric alignment.

use gpui_kit::base::StyledExt as _;
use gpui_kit::component::{tooltip::Tooltip, v_flex, ActiveTheme as _};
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
        let mono = cx.theme().mono_font_family.clone();
        let detail = self.card.detail;
        let value = self.card.value;
        let hint = format!("{} · {}\n{}", self.card.label, value, detail);
        v_flex()
            .id(self.id)
            .test_support()
            .aria_label(self.card.label.clone())
            .aria_description(detail)
            .tooltip(move |w, cx| Tooltip::new(hint.clone()).build(w, cx))
            .min_w_0()
            .w_full()
            .rounded_md()
            .gap(px(2.))
            .when(changed && !danger, |card| card.bg(cx.theme().accent))
            .when(danger, |card| {
                card.bg(theme::heat_tint(Tone::Bad, cx.theme()))
            })
            .px_2()
            .py_1()
            .when(!changed && !danger, |card| {
                card.bg(cx.theme().background.opacity(0.45))
            })
            .child(
                div()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child(self.card.label),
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
                    .text_size(if value.chars().count() > 7 {
                        theme::metric(cx, 15., 14.)
                    } else {
                        theme::metric(cx, 18., 16.)
                    })
                    .child(value),
            )
    }
}
