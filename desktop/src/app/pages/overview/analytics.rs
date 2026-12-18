use super::*;
use crate::app::components::segmented::Segmented;

impl OverviewPage {
    fn reset_scope_view(&mut self, cx: &mut Context<Self>) {
        self.pinned = None;
        self.hovered = None;
        self.hidden_models.clear();
        self.expand_models = false;
        self.projection = None;
        self.spotlight = None;
        self.legend_scroll.set_offset(Default::default());
        self.refresh_at(self.now, cx);
    }

    pub(super) fn usage_filters(&self, cx: &mut Context<Self>) -> AnyElement {
        let mut ranges = Segmented::new("usage-ranges");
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
            ranges = ranges.item(
                format!("usage-range-cell-{key}"),
                title,
                self.range == Range::from_index(range.index()),
                button,
            );
        }
        let mut sources = Segmented::new("usage-sources");
        for (scope, key, title) in RequestSource::CHOICES {
            let button = Button::new(format!("usage-source-{key}"))
                .compact()
                .label(title)
                .on_click(cx.listener(move |page, _, _, cx| {
                    page.services.set_request_source(scope);
                    page.source = scope;
                    page.reset_scope_view(cx);
                }));
            sources = sources.item(
                format!("usage-source-cell-{key}"),
                title,
                self.source == scope,
                button,
            );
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

    pub(super) fn chart_controls(&self, cx: &mut Context<Self>) -> AnyElement {
        let mut metrics = Segmented::new("overview-chart-metrics");
        for (key, metric) in [
            ("tokens", ChartMetric::Tokens),
            ("requests", ChartMetric::Requests),
        ] {
            let id = format!("overview-chart-metric-{key}");
            let button = Button::new(format!("{id}-button"))
                .compact()
                .label(metric.label())
                .on_click(cx.listener(move |page, _, _, cx| {
                    page.metric = metric;
                    page.spotlight = None;
                    page.legend_scroll.set_offset(Default::default());
                    page.projection = None;
                    if page.pinned.is_some_and(|i| {
                        !page
                            .usage
                            .as_ref()
                            .and_then(|u| u.buckets.get(i))
                            .is_some_and(|b| usage_chart::has_sample(b, metric))
                    }) {
                        page.pinned = None;
                    }
                    cx.notify();
                }));
            metrics = metrics.item(id, metric.label(), self.metric == metric, button);
        }
        let mut modes = Segmented::new("overview-chart-modes");
        for (key, mode) in [("line", ChartMode::Line), ("bar", ChartMode::Bar)] {
            let id = format!("overview-chart-mode-{key}");
            let button = Button::new(format!("{id}-button"))
                .compact()
                .label(mode.label())
                .on_click(cx.listener(move |page, _, _, cx| {
                    page.mode = mode;
                    page.spotlight = None;
                    cx.notify();
                }));
            modes = modes.item(id, mode.label(), self.mode == mode, button);
        }
        h_flex()
            .min_w_0()
            .items_center()
            .flex_wrap()
            .gap_2()
            .child(metrics)
            .child(modes)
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
    pub(super) fn model_legend(
        &self,
        models: &usage_chart::Projection,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if models.series.is_empty() {
            return div().into_any_element();
        }
        let height = crate::app::theme::metric(cx, 44., 39.);
        let (hover, press) = crate::app::theme::nav_interaction_surfaces(cx.theme(), false);
        let mut legend = v_flex()
            .id("usage-models")
            .on_hover(cx.listener(|page, inside: &bool, _, cx| {
                if !*inside && page.spotlight.take().is_some() {
                    cx.notify();
                }
            }))
            .test_support()
            .track_scroll(&self.legend_scroll)
            .overflow_y_scroll()
            .when(models.series.len() > 6, |list| list.pr(px(10.)))
            .max_h(height * 6. + px(16.))
            .w_full()
            .min_w_0()
            .gap_y(px(2.));
        let largest = models
            .series
            .iter()
            .filter_map(|line| line.volume())
            .max()
            .unwrap_or_default()
            .max(1);
        for (i, line) in models.series.iter().enumerate() {
            let members = line.members.clone();
            let show = line.hidden;
            let color = line.color(cx);
            let value = line.total();
            let label = if show {
                format!("显示 {}", line.name)
            } else {
                format!("隐藏 {} · {value}", line.name)
            };
            let ratio =
                (line.volume().unwrap_or_default().max(0) as f64 / largest as f64).min(1.) as f32;
            let content = v_flex()
                .w_full()
                .min_w_0()
                .gap_1()
                .child(
                    h_flex()
                        .min_w_0()
                        .w_full()
                        .gap_2()
                        .child(
                            div()
                                .flex_none()
                                .size(px(9.))
                                .rounded(px(2.))
                                .when(show, |d| d.border_1().border_color(color))
                                .when(!show, |d| d.bg(color)),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_xs()
                                .truncate()
                                .child(line.name.clone()),
                        )
                        .child(
                            div()
                                .flex_none()
                                .text_xs()
                                .font_family(cx.theme().mono_font_family.clone())
                                .child(if show { "已隐藏".into() } else { value }),
                        ),
                )
                .child(
                    div().w_full().pl(px(17.)).child(
                        div()
                            .w_full()
                            .h(px(4.))
                            .rounded_full()
                            .bg(cx.theme().secondary_hover.opacity(0.65))
                            .when(!show && ratio > 0., |rail| {
                                rail.child(
                                    div()
                                        .h_full()
                                        .rounded_full()
                                        .w(gpui_kit::relative(ratio))
                                        .bg(color),
                                )
                            }),
                    ),
                );
            let row = Button::new(format!("usage-share-button-{i}"))
                .custom(
                    gpui_kit::component::button::ButtonCustomVariant::new(cx)
                        .foreground(cx.theme().foreground)
                        .hover_foreground(cx.theme().foreground)
                        .hover(hover)
                        .active(press),
                )
                .compact()
                .w_full()
                .h(height)
                .px_2()
                .border_1()
                .border_color(cx.theme().transparent)
                .accessibility_label(label.clone())
                .child(content)
                .on_hover(cx.listener(move |page, inside: &bool, _, cx| {
                    if show {
                        return;
                    }
                    if *inside || page.spotlight == Some(i) {
                        page.spotlight = inside.then_some(i);
                        cx.notify();
                    }
                }))
                .on_click(cx.listener(move |page, _, _, cx| {
                    for member in &members {
                        if show {
                            page.hidden_models.remove(member);
                        } else {
                            page.hidden_models.insert(member.clone());
                        }
                    }
                    page.spotlight = None;
                    page.projection = None;
                    cx.notify();
                }));
            let tip = label.clone();
            legend = legend.child(
                div()
                    .id(format!("usage-share-{i}"))
                    .test_support()
                    .aria_label(label)
                    .flex_none()
                    .w_full()
                    .min_w_0()
                    .h(height)
                    .when(show, |d| d.opacity(0.62))
                    .when(line.name.chars().count() > 24, |d| {
                        d.tooltip(move |w, cx| {
                            gpui_kit::component::tooltip::Tooltip::new(tip.clone()).build(w, cx)
                        })
                    })
                    .child(row),
            );
        }
        let mut actions = h_flex().w_full().flex_wrap().gap_2();
        if models.remainder > 0 {
            let expand = models.folded;
            if expand && models.series.last().is_some_and(|s| !s.hidden) {
                actions = actions.child(
                    div()
                        .id("usage-models-merged-note")
                        .test_support()
                        .text_xs()
                        .text_color(cx.theme().muted_foreground)
                        .child(format!(
                            "其他含 {} 个模型",
                            models.series.last().map_or(0, |s| s
                                .members
                                .iter()
                                .filter(|n| !self.hidden_models.contains(*n))
                                .count())
                        )),
                );
            }
            actions = actions.child(
                Button::new(if expand {
                    "usage-models-expand"
                } else {
                    "usage-models-collapse"
                })
                .compact()
                .ghost()
                .label(if expand {
                    "展开全部"
                } else {
                    "只显示前五"
                })
                .on_click(cx.listener(move |page, _, _, cx| {
                    page.expand_models = expand;
                    page.projection = None;
                    page.spotlight = None;
                    page.legend_scroll.set_offset(Default::default());
                    cx.notify();
                })),
            );
        }
        if !self.hidden_models.is_empty() {
            let all = models.visible().next().is_none();
            actions = actions
                .child(
                    div()
                        .text_xs()
                        .text_color(cx.theme().muted_foreground)
                        .child(if all {
                            "已隐藏全部模型"
                        } else {
                            "总量包含已隐藏的模型"
                        }),
                )
                .child(
                    Button::new("usage-restore-models")
                        .ghost()
                        .compact()
                        .label("全部显示")
                        .on_click(cx.listener(|page, _, _, cx| {
                            page.hidden_models.clear();
                            page.projection = None;
                            page.spotlight = None;
                            page.legend_scroll.set_offset(Default::default());
                            cx.notify();
                        })),
                );
        }
        v_flex()
            .w_full()
            .min_w_0()
            .gap_1()
            .child(
                div()
                    .relative()
                    .w_full()
                    .when(models.series.len() > 6, |v| {
                        v.child(usage_chart::nested_wheel(&self.legend_scroll))
                    })
                    .child(legend)
                    .child(crate::app::components::scroll_rail(
                        "usage-legend-rail",
                        &self.legend_scroll,
                    )),
            )
            .when(
                models.remainder > 0 || !self.hidden_models.is_empty(),
                |v| v.child(actions),
            )
            .into_any_element()
    }

    pub(super) fn pinned_models(
        &self,
        models: &usage_chart::Projection,
        cx: &App,
    ) -> Option<AnyElement> {
        let index = self.pinned?;
        let mut labels = Vec::new();
        let mut list = h_flex()
            .id("usage-pinned-models")
            .test_support()
            .w_full()
            .min_w_0()
            .flex_wrap()
            .gap_2()
            .text_xs();
        for (line, value) in models.values_at(index) {
            let label = format!("{} {value}", line.name);
            labels.push(label.clone());
            list = list.child(
                h_flex()
                    .id(format!("pinned-series-{}", labels.len()))
                    .max_w_full()
                    .min_w_0()
                    .gap_1p5()
                    .child(
                        div()
                            .flex_none()
                            .size(px(8.))
                            .rounded_full()
                            .bg(line.color(cx)),
                    )
                    .child(div().min_w_0().truncate().child(line.name.clone()))
                    .child(
                        div()
                            .flex_none()
                            .font_family(cx.theme().mono_font_family.clone())
                            .child(value),
                    )
                    .tooltip(move |w, cx| {
                        gpui_kit::component::tooltip::Tooltip::new(label.clone()).build(w, cx)
                    }),
            );
        }
        (!labels.is_empty()).then(|| list.aria_label(labels.join(" · ")).into_any_element())
    }
}
