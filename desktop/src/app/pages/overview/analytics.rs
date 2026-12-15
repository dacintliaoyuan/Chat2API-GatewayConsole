use super::*;
use gpui_kit::component::chart::PieChart;

impl OverviewPage {
    fn reset_scope_view(&mut self, cx: &mut Context<Self>) {
        self.pinned = None;
        self.hovered = None;
        self.hidden_models.clear();
        self.legend_scroll.set_offset(Default::default());
        self.refresh_at(self.now, cx);
    }

    pub(super) fn usage_filters(&self, cx: &mut Context<Self>) -> AnyElement {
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
                    page.reset_scope_view(cx);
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
                    page.reset_scope_view(cx);
                }));
            sources = sources.child(if self.source == scope {
                btn.primary()
            } else {
                btn.ghost()
            });
        }
        h_flex()
            .w_full()
            .flex_wrap()
            .gap_2()
            .justify_between()
            .child(sources)
            .child(ranges)
            .into_any_element()
    }

    pub(super) fn scope_panel(&self, narrow: bool, cx: &mut Context<Self>) -> AnyElement {
        let summary = &self.scope;
        let mut row = div()
            .grid()
            .grid_cols(if narrow { 1 } else { 3 })
            .gap(px(if narrow { 5. } else { 12. }))
            .w_full();
        for (id, label, value) in [
            ("usage-requests", "请求总数", &summary.request_total),
            ("usage-input", "输入 Token", &summary.token_input),
            ("usage-output", "输出 Token", &summary.token_output),
        ] {
            let empty = matches!(value.as_str(), "暂无" | "—" | "-");
            row = row.child(
                v_flex()
                    .when(narrow, |metric| {
                        metric.flex_row().items_center().justify_between()
                    })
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
                            .text_size(if empty {
                                crate::app::theme::metric(cx, 15., 14.)
                            } else {
                                crate::app::theme::metric(cx, if narrow { 16. } else { 20. }, 16.)
                            })
                            .text_color(if empty {
                                cx.theme().muted_foreground
                            } else {
                                cx.theme().foreground
                            })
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
        let colors = crate::app::theme::chart_palette(cx.theme());
        let row_height = crate::app::theme::metric(cx, 24., 22.);
        let mut legend = v_flex()
            .id("usage-models")
            .test_support()
            .max_h(row_height * 5.)
            .pr_3()
            .overflow_y_scroll()
            .track_scroll(&self.legend_scroll);
        let mut points = Vec::new();
        let mut other = 0u64;
        let total = self.scope.shares.iter().map(|(_, n)| *n).sum::<u64>();
        for (i, (model, n)) in self.scope.shares.iter().enumerate() {
            let visible = !self.hidden_models.contains(model);
            let grouped = i >= colors.len();
            let color = if grouped {
                cx.theme().muted_foreground
            } else {
                colors[i]
            };
            if visible {
                if grouped {
                    other = other.saturating_add(*n);
                } else {
                    points.push((model.clone(), *n as f32, color));
                }
            }
            let label = format!(
                "{model} · {n} 次 · {:.1}%",
                *n as f64 * 100. / total.max(1) as f64
            );
            let name = model.clone();
            let caption = label.clone();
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
                    .tooltip(move |w, cx| {
                        gpui_kit::component::tooltip::Tooltip::new(label.clone()).build(w, cx)
                    })
                    .child(div().text_xs().min_w_0().truncate().child(caption))
                    .on_click(cx.listener(move |page, _, _, cx| {
                        if !page.hidden_models.remove(&name) {
                            page.hidden_models.insert(name.clone());
                        }
                        cx.notify();
                    })),
            );
        }
        if other > 0 {
            points.push((
                "其他模型".to_string(),
                other as f32,
                cx.theme().muted_foreground,
            ));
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
            .child(v_flex().relative().min_w_0().child(legend).child(
                crate::app::components::scroll_rail("usage-legend-rail", &self.legend_scroll),
            ))
            .when(other > 0, |v| {
                v.child(
                    div()
                        .id("usage-models-merged-note")
                        .test_support()
                        .text_xs()
                        .text_color(cx.theme().muted_foreground)
                        .child("灰色扇区合并其余模型，百分比按全部请求计算"),
                )
            })
            .when(!self.hidden_models.is_empty(), |v| {
                v.child(
                    Button::new("usage-restore-models")
                        .label("显示全部模型")
                        .compact()
                        .ghost()
                        .on_click(cx.listener(|page, _, _, cx| {
                            page.hidden_models.clear();
                            page.legend_scroll.set_offset(Default::default());
                            cx.notify();
                        })),
                )
            })
            .into_any_element()
    }
}
