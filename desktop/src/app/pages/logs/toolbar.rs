//! Keep the list, the active filters, and the status line on the same snapshot.
use super::*;
use crate::app::components::{
    copy_button::CopyButton, export_button, filter_button, icon_button, picker::picker,
    refresh_button, search_input,
};
use gpui_kit::component::{IconName, Sizable as _};

impl LogsPage {
    pub(super) fn header_actions(&self, cx: &mut Context<Self>) -> AnyElement {
        let mut bar = h_flex().gap_1().flex_wrap().items_center();
        if self.tab != LogsTab::LoginRounds {
            let live = self.tab == LogsTab::Live;
            let (count, open) = if live {
                (self.live.filter_count(), self.live.filters_open)
            } else {
                (
                    self.history.applied.as_ref().map_or(0, history_count),
                    self.history.filters_open,
                )
            };
            bar = bar.child(
                filter_button("logs-filter", "日志", count, open, cx).on_click(cx.listener(
                    move |page, _, _, cx| {
                        let open = if live {
                            &mut page.live.filters_open
                        } else {
                            &mut page.history.filters_open
                        };
                        *open = !*open;
                        cx.notify();
                    },
                )),
            );
            if if live {
                count > 0
            } else {
                history_count(&self.history.query) > 0
            } {
                bar = bar.child(
                    icon_button("logs-clear-filters", IconName::Undo2, "清除全部筛选").on_click(
                        cx.listener(move |page, _, window, cx| {
                            page.clear_filters(live, window, cx)
                        }),
                    ),
                );
            }
        }
        if self.tab != LogsTab::LoginRounds || self.exporting.is_some() {
            let name = if self.tab == LogsTab::Live {
                "导出实时列表的全部匹配日志为 TXT"
            } else {
                "导出全部匹配历史日志为 TXT"
            };
            bar = bar.child(export_button(
                "logs-export",
                name,
                self.exporting.as_ref(),
                self.can_export(),
                "条",
                cx.listener(|page, _, _, cx| page.export_logs(cx)),
            ));
        }
        match self.tab {
            LogsTab::Live => {}
            LogsTab::History => {
                let reading = self.history.loading && self.history.manual;
                bar = bar.child(
                    refresh_button("logs-history-refresh", "历史日志", reading, cx)
                        .disabled(self.history.loading && !reading)
                        .on_click(cx.listener(|page, _, _, cx| {
                            page.refresh_history(cx);
                            page.history.manual = page.history.loading;
                        })),
                );
            }
            LogsTab::LoginRounds => {
                let reading = self.rounds.loading && self.rounds.manual;
                bar = bar.child(
                    refresh_button("logs-rounds-refresh", "登录轮次", reading, cx)
                        .disabled(self.rounds.loading && !reading)
                        .on_click(cx.listener(|page, _, _, cx| {
                            page.retry_rounds(cx);
                            page.rounds.manual = page.rounds.loading;
                        })),
                );
            }
        }
        bar.into_any_element()
    }

    fn clear_filters(&mut self, live: bool, window: &mut Window, cx: &mut Context<Self>) {
        if live {
            self.live.keyword.clear();
            self.live.level = 0;
            self.live.source = None;
            if let Some(field) = &self.live.input {
                field.update(cx, |field, cx| field.set_value("", window, cx));
            }
            self.filter_changed(cx);
        } else {
            self.history.query.range = HistoryRange::Today;
            self.history.query.levels = LogLevels::default();
            self.history.query.source.clear();
            self.history.query.keyword.clear();
            if let Some(field) = &self.history_keyword_input {
                field.update(cx, |field, cx| field.set_value("", window, cx));
            }
            self.load_history(None, false, cx);
        }
    }

    pub(super) fn live_controls(&self, count: usize, cx: &mut Context<Self>) -> impl IntoElement {
        let mut controls = v_flex().gap_1().w_full().min_w_0().flex_shrink_0();
        if let Some(input) = &self.live.input {
            controls = controls.child(search_input("logs-live-keyword", "筛选实时日志", input, cx));
        }
        if self.live.filters_open {
            let mut sources: std::collections::BTreeSet<_> = self
                .live
                .rows
                .iter()
                .map(|line| line.source_key().clone())
                .collect();
            sources.extend(self.live.source.clone());
            let choices = std::iter::once((None, "全部来源".into(), "all".into())).chain(
                sources.into_iter().enumerate().map(|(i, value)| {
                    let label = value.label();
                    (Some(value), label, i.to_string())
                }),
            );
            controls = controls.child(
                h_flex()
                    .gap_1()
                    .flex_wrap()
                    .child(picker(
                        "logs-live-level",
                        "级别",
                        self.live.level,
                        LEVELS.iter().enumerate().map(|(i, (key, title))| {
                            (
                                i,
                                title.to_string(),
                                if i == 0 { "all" } else { key }.to_string(),
                            )
                        }),
                        cx.listener(|page, level, _, cx| {
                            page.live.level = *level;
                            page.filter_changed(cx);
                        }),
                    ))
                    .child(picker(
                        "logs-live-source",
                        "来源",
                        self.live.source.clone(),
                        choices,
                        cx.listener(|page, value: &Option<LogSourceKey>, _, cx| {
                            page.live.source = value.clone();
                            page.filter_changed(cx);
                        }),
                    )),
            );
        } else if self.live.level != 0 || self.live.source.is_some() {
            controls = controls.child(
                h_flex()
                    .flex_wrap()
                    .gap_1()
                    .when(self.live.level != 0, |bar| {
                        bar.child(filter_chip(
                            "logs-live-remove-level",
                            LEVELS[self.live.level].1.to_string(),
                            cx.listener(|page, _, _, cx| {
                                page.live.level = 0;
                                page.filter_changed(cx);
                            }),
                            cx,
                        ))
                    })
                    .when_some(self.live.source.clone(), |bar, value| {
                        bar.child(filter_chip(
                            "logs-live-remove-source",
                            value.label(),
                            cx.listener(|page, _, _, cx| {
                                page.live.source = None;
                                page.filter_changed(cx);
                            }),
                            cx,
                        ))
                    }),
            );
        }
        let follow = self.live.follow;
        let (icon, name) = if follow {
            (IconName::Pause, "暂停跟随")
        } else {
            (IconName::Play, "恢复跟随")
        };
        let status = self.live_status_text(count);
        let mut buttons = h_flex().gap_1().items_center().flex_wrap().child(
            icon_button("logs-pause", icon, name).on_click(cx.listener(|page, _, _, cx| {
                if page.live.follow {
                    page.pause_follow(cx);
                } else {
                    page.follow_latest(cx);
                }
            })),
        );
        if let Some(copy) = &self.live.copy {
            buttons = buttons.child(copy.clone());
        }
        buttons = buttons.child(
            Button::new("logs-clear")
                .small()
                .compact()
                .label("清空显示")
                .on_click(cx.listener(|page, _, _, cx| {
                    page.live
                        .hidden
                        .extend(page.live.rows.drain(..).map(|r| r.id));
                    page.live.selected.clear();
                    page.live.copy = None;
                    page.live.expanded = None;
                    page.live.new_count = 0;
                    cx.notify();
                })),
        );
        let tone = if self.live.failure.is_some() {
            Tone::Bad
        } else if !follow || self.live.rows.is_empty() {
            Tone::Neutral
        } else {
            Tone::Good
        };
        controls.child(
            h_flex()
                .id("logs-live-status")
                .test_support()
                .aria_label(status.clone())
                .w_full()
                .items_center()
                .justify_between()
                .gap_1()
                .flex_wrap()
                .child(
                    div()
                        .text_xs()
                        .text_color(crate::app::theme::tone_color(tone, cx.theme()))
                        .child(status),
                )
                .when(self.live.failure.is_some(), |row| {
                    row.child(
                        Button::new("logs-live-retry")
                            .compact()
                            .label("重试")
                            .accessibility_label("重试读取本机日志")
                            .on_click(cx.listener(|page, _, _, cx| {
                                page.refresh_now(cx);
                            })),
                    )
                })
                .child(buttons),
        )
    }

    pub(super) fn update_copy(&mut self, cx: &mut Context<Self>) {
        if self.live.selected.is_empty() {
            self.live.copy = None;
            return;
        }
        let lines: Vec<_> = self
            .live
            .rows
            .iter()
            .filter(|r| self.live.selected.contains(&r.id) && self.live.matches(r))
            .map(|r| crate::logs::diagnostic_text(&r.detail))
            .collect();
        self.live.copy = (!lines.is_empty()).then(|| {
            cx.new(|cx| {
                CopyButton::new("logs-live-copy", lines.join("\n"), cx)
                    .named(format!("复制所选 ({})", lines.len()))
            })
        });
    }

    pub(super) fn render_history_filters(&self, cx: &mut Context<Self>) -> AnyElement {
        let query = &self.history.query;
        let mut group = v_flex()
            .id("logs-history-filters")
            .test_support()
            .aria_label("历史检索筛选")
            .w_full()
            .min_w_0()
            .gap_1()
            .flex_shrink_0();
        let mut search = h_flex()
            .gap_1()
            .flex_wrap()
            .w_full()
            .items_center()
            .child(picker(
                "logs-history-range",
                "时间",
                query.range,
                HISTORY_RANGES.map(|range| (range, range.label().into(), range.key().into())),
                cx.listener(|page, range, _, cx| page.set_history_range(*range, cx)),
            ));
        if let Some(input) = &self.history_keyword_input {
            search = search.child(div().min_w(px(160.)).flex_1().child(search_input(
                "logs-history-keyword",
                "搜索历史日志",
                input,
                cx,
            )));
        }
        group = group.child(search);
        let levels = query.levels;
        let source = &query.source;
        if self.history.filters_open {
            let mut options: std::collections::BTreeSet<_> = self
                .history
                .view
                .as_ref()
                .into_iter()
                .flat_map(|view| view.sources.iter().cloned())
                .collect();
            if !source.is_empty() {
                options.insert(source.clone());
            }
            options.remove("");
            let choices =
                std::iter::once((String::new(), "全部来源".to_string(), "all".to_string())).chain(
                    options.into_iter().enumerate().map(|(i, value)| {
                        let label = crate::logs::sanitize_text(&value);
                        (value, label, i.to_string())
                    }),
                );
            group =
                group.child(
                    h_flex()
                        .gap_2()
                        .flex_wrap()
                        .items_center()
                        .child(picker(
                            "logs-history-source",
                            "来源",
                            source.clone(),
                            choices,
                            cx.listener(|page, value: &String, _, cx| {
                                page.set_history_source(value.clone(), cx)
                            }),
                        ))
                        .children(HISTORY_LEVELS.map(|(key, label)| {
                            Checkbox::new(format!("logs-history-level-{key}"))
                                .label(label)
                                .checked(levels.keys().contains(&key))
                                .accessibility_label(format!("{label}级别"))
                                .on_click(cx.listener(move |page, _, _, cx| {
                                    page.toggle_history_level(key, cx)
                                }))
                        })),
                );
        } else if !source.is_empty() || levels.mask() != 0 {
            let mut active = h_flex().flex_wrap().gap_1();
            if !source.is_empty() {
                active = active.child(filter_chip(
                    "logs-history-remove-source",
                    crate::logs::sanitize_text(source),
                    cx.listener(|page, _, _, cx| page.set_history_source(String::new(), cx)),
                    cx,
                ));
            }
            for (key, label) in HISTORY_LEVELS {
                if levels.keys().contains(&key) {
                    active = active.child(filter_chip(
                        format!("logs-history-remove-{key}"),
                        label.to_string(),
                        cx.listener(move |page, _, _, cx| page.toggle_history_level(key, cx)),
                        cx,
                    ));
                }
            }
            group = group.child(active);
        }
        group.into_any_element()
    }
}

impl LiveState {
    pub(super) fn filter_count(&self) -> usize {
        usize::from(!self.keyword.is_empty())
            + usize::from(self.level != 0)
            + usize::from(self.source.is_some())
    }
}

fn history_count(query: &HistoryQuery) -> usize {
    usize::from(query.range != HistoryRange::Today)
        + usize::from(!query.source.is_empty())
        + usize::from(!query.keyword.trim().is_empty())
        + query.levels.keys().len()
}

fn filter_chip(
    id: impl Into<gpui_kit::SharedString>,
    text: String,
    remove: impl Fn(&ClickEvent, &mut Window, &mut gpui_kit::App) + 'static,
    cx: &gpui_kit::App,
) -> impl IntoElement {
    h_flex()
        .rounded_md()
        .bg(cx.theme().accent)
        .pl_2()
        .min_w_0()
        .max_w_full()
        .child(
            div()
                .text_xs()
                .min_w_0()
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .child(text.clone()),
        )
        .child(icon_button(id, IconName::Close, format!("移除筛选 {text}")).on_click(remove))
}
