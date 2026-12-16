//! Use the same plot overlay as the request chart. Its hit testing, spring,
//! floating box and crosshair are sampled together from the live cursor.
use super::{y_offset, Bucket, ChartMetric, ChartMode, Projection};
use crate::usage::exact_grouped;
use gpui_kit::component::plot::{
    tooltip::{CrossLine, Dot, Tooltip},
    Plot, PlotElement, TooltipState,
};
use gpui_kit::component::{h_flex, v_flex, ActiveTheme as _, ThemeStyled as _};
use gpui_kit::prelude::*;
use gpui_kit::{anchored, div, Anchor, Edges, Hsla, TestSupportExt as _};
use gpui_kit::{
    point, px, AnyElement, App, Bounds, ElementId, IntoElement, Pixels, Point, SharedString, Window,
};
use std::rc::Rc;

pub(super) struct Pointer {
    pub id: SharedString,
    pub models: Rc<Projection>,
    pub buckets: Vec<Bucket>,
    pub metric: ChartMetric,
    pub mode: ChartMode,
    pub max: i64,
}

impl IntoElement for Pointer {
    type Element = PlotElement<Self>;
    fn into_element(self) -> Self::Element {
        PlotElement::new(self)
    }
}

fn nearest(x: f32, n: usize, mode: ChartMode) -> (usize, f32) {
    let x = x.clamp(0., 1.);
    if n < 2 {
        return (0, 0.5);
    }
    match mode {
        ChartMode::Line => {
            let index = (x * (n - 1) as f32).round() as usize;
            (index, index as f32 / (n - 1) as f32)
        }
        ChartMode::Bar => {
            let index = ((x * n as f32) as usize).min(n - 1);
            (index, (index as f32 + 0.5) / n as f32)
        }
    }
}

impl Plot for Pointer {
    fn id(&self) -> Option<ElementId> {
        Some(self.id.clone().into())
    }

    fn paint(&mut self, _: Bounds<Pixels>, _: &mut Window, _: &mut App) {}

    fn tooltip_state(
        &self,
        position: Point<Pixels>,
        bounds: Bounds<Pixels>,
        _: &App,
    ) -> Option<TooltipState> {
        let n = self.buckets.len();
        if n == 0 || bounds.size.width <= px(0.) {
            return None;
        }
        let (index, ratio) = nearest(
            f32::from(position.x) / f32::from(bounds.size.width),
            n,
            self.mode,
        );
        let x = bounds.size.width * ratio;
        let dots = if self.mode == ChartMode::Line {
            self.models
                .visible()
                .filter_map(|(_, series)| {
                    let y = y_offset(series.count(index)?, self.max);
                    Some(point(x, bounds.size.height - px(y)))
                })
                .collect()
        } else {
            vec![]
        };
        Some(TooltipState::new(index, point(x, position.y), dots))
    }

    fn tooltip(
        &self,
        state: &TooltipState,
        cursor: Point<Pixels>,
        bounds: Bounds<Pixels>,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<AnyElement> {
        let bucket = self.buckets.get(state.index)?;
        let (total, kind) = match self.metric {
            ChartMetric::Tokens => (bucket.token_count, bucket.token_kind),
            ChartMetric::Requests => (bucket.request_count, bucket.request_kind),
        };
        let label = if self.models.filtered {
            "全部模型"
        } else {
            "总量"
        };
        let count = total
            .map(|n| format!("{}{}", kind.prefix(), exact_grouped(n)))
            .unwrap_or_else(|| "暂无数据".into());
        let colors = self
            .models
            .visible()
            .filter(|(_, s)| s.count(state.index).is_some())
            .map(|(_, s)| s.color(cx));
        // The plain plot tooltip flips at the plot's midpoint. In a
        // scrolled pane that can still put a multi-row box under the status
        // bar. Let GPUI fit the measured box to the actual window instead.
        let view = window.viewport_size();
        let pos = bounds.origin + cursor;
        let right = pos.x < view.width * 0.5;
        let below = pos.y < view.height * 0.5;
        let corner = match (right, below) {
            (true, true) => Anchor::TopLeft,
            (true, false) => Anchor::BottomLeft,
            (false, true) => Anchor::TopRight,
            (false, false) => Anchor::BottomRight,
        };
        let offset = point(
            px(if right { 10. } else { -10. }),
            px(if below { 8. } else { -8. }),
        );
        let row_height = crate::app::theme::metric(cx, 22., 21.);
        let rows = ((f32::from(view.height) - 110.) / f32::from(row_height))
            .floor()
            .clamp(3., 10.) as usize;
        let display_row = |dot: Option<Hsla>, name: String, value: String| {
            h_flex()
                .w_full()
                .min_w_0()
                .gap_2()
                .h(row_height)
                .when_some(dot, |d, col| {
                    d.child(div().flex_none().size(px(8.)).rounded_full().bg(col))
                })
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_color(cx.theme().muted_foreground)
                        .child(name),
                )
                .child(
                    div()
                        .flex_none()
                        .font_family(cx.theme().mono_font_family.clone())
                        .child(value),
                )
        };
        let mut panel = v_flex()
            .id("usage-tooltip")
            .test_support()
            .w(crate::app::theme::metric(cx, 284., 272.).min((view.width - px(24.)).max(px(0.))))
            .popover_style(cx)
            .p_2()
            .text_xs()
            .child(div().h(row_height).truncate().child(format!(
                "{} · {}",
                bucket.label,
                self.metric.label()
            )))
            .child(display_row(None, label.into(), count));
        let items = self.models.values_at(state.index).collect::<Vec<_>>();
        let limit = if items.len() <= rows - 2 {
            rows - 2
        } else {
            rows - 3
        };
        for (line, value) in items.iter().take(limit) {
            panel = panel.child(display_row(
                Some(line.color(cx)),
                line.name.clone(),
                value.clone(),
            ));
        }
        if items.len() > limit {
            panel = panel.child(
                div()
                    .h(row_height)
                    .truncate()
                    .text_color(cx.theme().muted_foreground)
                    .child(format!("另 {} 个模型 · 点击固定查看", items.len() - limit)),
            );
        }
        let tip = Tooltip::new(cursor, bounds.size)
            .appearance(false)
            .glide(crate::app::theme::motion_enabled(cx))
            .cross_line(CrossLine::new(state.cross_line).height(f32::from(bounds.size.height)))
            .dots(state.dots.iter().zip(colors).map(|(&p, color)| {
                Dot::new(p)
                    .size(px(8.))
                    .halo(px(20.))
                    .stroke(cx.theme().background)
                    .fill(color)
            }))
            .child(
                anchored()
                    .anchor(corner)
                    .position(pos + offset)
                    .snap_to_window_with_margin(Edges {
                        top: px(38.),
                        bottom: px(34.),
                        left: px(8.),
                        right: px(8.),
                    })
                    .child(panel),
            );
        Some(tip.into_any_element())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn line_and_bar_hits_include_the_right_edge_and_single_observation() {
        for mode in [ChartMode::Bar, ChartMode::Line] {
            assert_eq!(nearest(1., 1, mode), (0, 0.5));
            assert_eq!(nearest(1., 24, mode).0, 23);
            assert_eq!(nearest(0., 24, mode).0, 0);
        }
        assert_eq!(nearest(0.3, 3, ChartMode::Bar).0, 0);
        assert_eq!(nearest(0.3, 3, ChartMode::Line).0, 1);
    }
}
