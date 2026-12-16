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

fn reading_parts(value: &str) -> (&str, &str) {
    // A leading estimate or lower-bound marker belongs to the number.
    match value.rsplit_once(' ') {
        Some((number, unit @ ("ms" | "Token/秒" | "万" | "亿"))) => (number, unit),
        _ => (value, ""),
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
        // 保留完整的读数供提示使用，屏幕上按数字和单位分别排版。
        let (number, unit) = reading_parts(&value);
        let (prefix, digits) = match number.split_once(' ') {
            Some((prefix @ ("约" | "≥"), rest)) => (Some(prefix), rest),
            _ => (None, number),
        };
        let value_id = format!("{}-value", self.id);
        let prefix_id = format!("{}-prefix", self.id);
        let digits_id = format!("{}-digits", self.id);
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
            .px_1()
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
                    .flex()
                    .items_end()
                    .flex_wrap()
                    .gap_x(px(3.))
                    .child(
                        div()
                            .id(value_id)
                            .test_support()
                            .flex()
                            .items_center()
                            .flex_none()
                            .gap_x(px(3.))
                            .whitespace_nowrap()
                            .when_some(prefix, |row, prefix| {
                                row.child(
                                    div()
                                        .id(prefix_id)
                                        .test_support()
                                        .font_family(cx.theme().font_family.clone())
                                        .text_sm()
                                        .font_medium()
                                        .child(prefix.to_owned()),
                                )
                            })
                            .child(
                                div()
                                    .id(digits_id)
                                    .test_support()
                                    .whitespace_nowrap()
                                    .child(digits.to_owned()),
                            ),
                    )
                    .when(!unit.is_empty(), |row| {
                        row.child(
                            div()
                                .font_family(cx.theme().font_family.clone())
                                .font_medium()
                                .text_xs()
                                .pb(px(2.))
                                .whitespace_nowrap()
                                .child(unit.to_owned()),
                        )
                    }),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{DesktopConfig, Zoom};
    use gpui_kit::base::Root;
    use gpui_kit::test::TestWindowExt as _;
    use gpui_kit::{size, AppContext, Context, Render, TestAppContext, VisualTestContext};

    #[test]
    fn only_a_trailing_unit_leaves_the_number_and_its_qualifier() {
        for (input, number, unit) in [
            ("约 1,234", "约 1,234", ""),
            ("≥ 1 万", "≥ 1", "万"),
            ("约 2.1 亿", "约 2.1", "亿"),
            ("≥ 36.2 Token/秒", "≥ 36.2", "Token/秒"),
            ("1,234 ms", "1,234", "ms"),
            ("0", "0", ""),
            ("—", "—", ""),
        ] {
            assert_eq!(reading_parts(input), (number, unit));
        }
    }

    struct Metrics;

    impl Render for Metrics {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            v_flex().children(
                [
                    ("short", "82", 124.),
                    ("count", "9876.54 万", 124.),
                    ("latency", "864001 ms", 124.),
                    ("speed", "1234.5 Token/秒", 189.),
                    ("estimate", "约 1,234", 124.),
                    ("partial", "≥ 1 万", 124.),
                    ("missing", "—", 124.),
                    ("long-estimate", "约 9999.99 万", 125.),
                    ("long-lower", "≥ 9999.99 亿", 125.),
                ]
                .map(|(id, value, width)| {
                    div().w(px(width)).child(KpiCard::new(
                        id,
                        MetricCard {
                            label: "请求总数".into(),
                            detail: "精确值 98,765,432".into(),
                            value: value.into(),
                            detail_tone: 0,
                        },
                    ))
                }),
            )
        }
    }

    #[gpui_kit::test]
    fn enlarged_metrics_keep_units_with_values_in_a_narrow_window(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let build = |window: &mut Window, cx: &mut Context<Root>| {
            let mut config = DesktopConfig::default();
            config.settings.zoom = Zoom::new(150).unwrap();
            theme::apply_metrics(&config, window, cx);
            Root::new(cx.new(|_| Metrics), window, cx)
        };
        let window = cx.open_window(size(px(540.), px(740.)), build);
        let mut w = VisualTestContext::from_window(window.into(), cx);
        w.update(|w, cx| {
            w.render_frame(cx);
            for id in ["long-estimate", "long-lower"] {
                let card = w.find(id).bounds();
                let value = w.find(format!("{id}-value")).bounds();
                let prefix = w.find(format!("{id}-prefix")).bounds();
                let digits = w.find(format!("{id}-digits")).bounds();
                assert!(digits.size.height <= w.find("short-value").bounds().size.height);
                assert!(prefix.right() <= digits.left() && prefix.bottom() > digits.top());
                assert!(value.left() >= card.left() && value.right() <= card.right());
                assert!(
                    digits.right() <= card.right(),
                    "{id} {digits:?} in {card:?}"
                );
            }
            let max = w.find("short").bounds().size.height;
            for id in [
                "count", "latency", "speed", "estimate", "partial", "missing",
            ] {
                let cell = w.find(id);
                assert!(
                    cell.bounds().size.height <= max,
                    "{id}: {:?} > {max:?}",
                    cell.bounds()
                );
                assert_eq!(cell.description(), Some("精确值 98,765,432"));
            }
        });
    }
}
