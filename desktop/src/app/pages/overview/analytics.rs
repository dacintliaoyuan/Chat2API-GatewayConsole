use super::*;
use gpui_kit::component::chart::PieChart;

impl OverviewPage {
    pub(super) fn scope_panel(&self, narrow: bool, cx: &mut Context<Self>) -> AnyElement {
        let mut ranges = h_flex().gap_1().flex_wrap();
        for (key, title, range) in [
            ("today", "今天", TimeRange::Today),
            ("yesterday", "昨天", TimeRange::Yesterday),
            ("week", "近 7 天", TimeRange::Week),
            ("month", "近 30 天", TimeRange::Month),
            ("all", "全部", TimeRange::All),
        ] {
            let button = Button::new(format!("usage-range-{key}"))
                .compact()
                .label(title)
                .on_click(cx.listener(move |page, _, _, cx| {
                    let mut config = page.services.config_snapshot();
                    config.settings.usage_range = range;
                    page.scope_error = page.services.save_config(&config).err();
                    page.pinned = None;
                    page.hovered = None;
                    page.hidden_models.clear();
                    page.refresh_at(page.now, cx);
                }));
            ranges = ranges.child(if self.range == Range::from_index(range.index()) {
                button.primary()
            } else {
                button.ghost()
            });
        }
        let mut sources = h_flex().gap_1().flex_wrap();
        for (scope, key, title) in RequestSource::CHOICES {
            let btn = Button::new(format!("usage-source-{key}"))
                .compact()
                .label(title)
                .on_click(cx.listener(move |page, _, _, cx| {
                    page.services.set_request_source(scope);
                    page.source = scope;
                    page.pinned = None;
                    page.hovered = None;
                    page.hidden_models.clear();
                    page.refresh_at(page.now, cx);
                }));
            sources = sources.child(if self.source == scope {
                btn.primary()
            } else {
                btn.ghost()
            });
        }
        let summary = &self.scope;
        let mut row = div()
            .grid()
            .grid_cols(if narrow { 2 } else { 4 })
            .gap_3()
            .w_full();
        for (id, label, value) in [
            ("usage-requests", "请求总数", &summary.request_total),
            ("usage-success", "成功率", &summary.success_rate),
            ("usage-input", "输入 Token", &summary.token_input),
            ("usage-output", "输出 Token", &summary.token_output),
        ] {
            row = row.child(
                v_flex()
                    .min_w_0()
                    .gap_1()
                    .child(
                        div()
                            .text_xs()
                            .text_color(cx.theme().muted_foreground)
                            .child(label),
                    )
                    .child(
                        div()
                            .id(id)
                            .test_support()
                            .aria_label(value.clone())
                            .font_family(cx.theme().mono_font_family.clone())
                            .text_size(crate::app::theme::metric(cx, 24., 21.))
                            .child(value.clone()),
                    ),
            );
        }
        let unknown = if summary.unknown_count == 0 {
            String::new()
        } else {
            format!("结果未知 {} 条 · ", summary.unknown_count)
        };
        let performance = format!(
            "{unknown}平均首字 {} · 整次平均 {} Token/s · 缓存读取 {} · 命中率 {}",
            summary.first_token, summary.speed, summary.cached, summary.cache_hit_rate
        );
        SectionCard::new("usage-panel", "用量分析")
            .header_right(ranges)
            .child(sources)
            .child(row)
            .child(
                div()
                    .id("usage-performance")
                    .test_support()
                    .aria_label(performance.clone())
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child(performance),
            )
            .when_some(self.scope_error.clone(), |card, e| {
                card.child(format!("范围偏好未保存：{e}"))
            })
            .into_any_element()
    }
    pub(super) fn model_share(&self, narrow: bool, cx: &mut Context<Self>) -> AnyElement {
        let colors = [
            cx.theme().chart_1,
            cx.theme().chart_2,
            cx.theme().chart_3,
            cx.theme().chart_4,
            cx.theme().chart_5,
        ];
        let row_height = crate::app::theme::metric(cx, 24., 22.);
        let mut legend = v_flex()
            .id("usage-models")
            .test_support()
            .max_h(row_height * 5.)
            .overflow_y_scroll();
        let mut points = Vec::new();
        let total = self.scope.shares.iter().map(|(_, n)| *n).sum::<u64>();
        for (i, (model, n)) in self.scope.shares.iter().enumerate() {
            let visible = !self.hidden_models.contains(model);
            let color = colors[i % colors.len()];
            if visible {
                points.push((model.clone(), *n as f32, color));
            }
            let label = format!(
                "{model} · {n} 次 · {:.1}%",
                *n as f64 * 100. / total.max(1) as f64
            );
            let name = model.clone();
            legend = legend.child(
                h_flex()
                    .id(format!("usage-share-{i}"))
                    .test_support()
                    .flex_none()
                    .h(row_height)
                    .aria_label(label.clone())
                    .cursor_pointer()
                    .gap_1()
                    .child(div().size(px(8.)).rounded_full().bg(if visible {
                        color
                    } else {
                        cx.theme().border
                    }))
                    .child(div().text_xs().min_w_0().truncate().child(label))
                    .on_click(cx.listener(move |page, _, _, cx| {
                        if !page.hidden_models.remove(&name) {
                            page.hidden_models.insert(name.clone());
                        }
                        cx.notify();
                    })),
            );
        }
        v_flex()
            .gap_2()
            .min_w_0()
            .w(gpui_kit::relative(if narrow { 1. } else { 0.30 }))
            .child(div().text_sm().font_semibold().child("模型占比 · 按请求数"))
            .when(points.is_empty(), |v| {
                v.child(if total == 0 {
                    "暂无请求"
                } else {
                    "已隐藏全部模型"
                })
            })
            .when(!points.is_empty(), |v| {
                v.child(
                    div().h(px(136.)).w_full().child(
                        PieChart::new(points)
                            .value(|v| v.1)
                            .color(|v| v.2)
                            .tooltip_name(|v| v.0.clone().into())
                            .inner_radius_ratio(0.68)
                            .appear(false),
                    ),
                )
            })
            .child(legend)
            .into_any_element()
    }
}
