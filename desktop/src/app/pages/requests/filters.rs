//! Render the applied request criteria without a permanent wall of options.
use super::*;
use crate::app::components::{filter_button, icon_button, picker::picker};
use crate::usage::RequestSource;
use gpui_kit::component::IconName;

fn count(filters: &RequestFilters) -> usize {
    [
        filters.source != RequestSource::All,
        filters.range != Range::Today,
        filters.result != RequestResult::All.index(),
        !filters.model.is_empty(),
        !filters.keyword.trim().is_empty(),
    ]
    .into_iter()
    .filter(|v| *v)
    .count()
}

impl RequestsPage {
    pub(super) fn filter_actions(&self, cx: &mut Context<Self>) -> AnyElement {
        let applied = self.sources.nav.applied_filters().map_or(0, count);
        h_flex()
            .child(
                icon_button(
                    "requests-search",
                    IconName::Search,
                    if self.search_open {
                        "收起搜索"
                    } else {
                        "搜索请求"
                    },
                )
                .on_click(cx.listener(|page, _, window, cx| {
                    page.search_open = !page.search_open;
                    if page.search_open {
                        page.ensure_keyword_input(window, cx);
                        if let Some(input) = &page.keyword_input {
                            input.update(cx, |field, cx| field.focus(window, cx));
                        }
                    }
                    cx.notify();
                })),
            )
            .child(
                filter_button("requests-filter", "请求", applied, self.filters_open, cx).on_click(
                    cx.listener(|page, _, _, cx| {
                        page.filters_open = !page.filters_open;
                        cx.notify();
                    }),
                ),
            )
            .into_any_element()
    }

    fn clear_keyword(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(input) = &self.keyword_input {
            input.update(cx, |field, cx| field.set_value("", window, cx));
        }
        self.set_keyword_filter("", cx);
    }

    fn clear_filters(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.preset = None;
        self.locate = None;
        self.filters = RequestFilters {
            source: RequestSource::All,
            range: Range::Today,
            result: RequestResult::All.index(),
            keyword: String::new(),
            model: String::new(),
        };
        self.services.set_request_source(self.filters.source);
        self.clear_keyword(window, cx);
        self.query_now(self.now, cx);
    }

    pub(super) fn filters_card(&self, cx: &mut Context<Self>) -> AnyElement {
        let filters = &self.filters;
        let mut row = h_flex()
            .gap_1()
            .items_center()
            .flex_wrap()
            .min_w_0()
            .child(picker(
                "requests-source",
                "来源",
                filters.source,
                RequestSource::CHOICES
                    .map(|(value, key, title)| (value, title.to_owned(), key.to_owned())),
                cx.listener(|page, scope, _, cx| {
                    page.services.set_request_source(*scope);
                    page.filters.source = *scope;
                    page.query_now(page.now, cx);
                }),
            ))
            .child(picker(
                "requests-range",
                "时间",
                filters.range,
                RANGES.map(|(range, label, key)| (range, label.to_owned(), key.to_owned())),
                cx.listener(|page, range, _, cx| page.set_range(*range, cx)),
            ))
            .child(picker(
                "requests-result",
                "结果",
                RequestResult::from_index(filters.result),
                RESULTS.map(|(result, label, key)| (result, label.to_owned(), key.to_owned())),
                cx.listener(|page, result, _, cx| page.set_result(*result, cx)),
            ));
        if self.filters_open {
            let mut models = vec![(String::new(), "全部模型".into(), "all".into())];
            models.extend(
                self.view
                    .models
                    .iter()
                    .enumerate()
                    .map(|(i, m)| (m.clone(), m.clone(), i.to_string())),
            );
            if !filters.model.is_empty() && !self.view.models.contains(&filters.model) {
                models.push((
                    filters.model.clone(),
                    filters.model.clone(),
                    "selected".into(),
                ));
            }
            row = row.child(picker(
                "requests-model",
                "模型",
                filters.model.clone(),
                models,
                cx.listener(|page, model: &String, _, cx| page.set_model_filter(Some(model), cx)),
            ));
        }
        if count(filters) > 0 {
            row = row.child(
                icon_button("requests-clear-filters", IconName::Undo2, "清除全部筛选")
                    .on_click(cx.listener(|page, _, window, cx| page.clear_filters(window, cx))),
            );
        }
        let mut body = v_flex()
            .id("requests-filters")
            .test_support()
            .aria_label("筛选请求")
            .w_full()
            .min_w_0()
            .gap_1()
            .child(row);
        if self.search_open {
            if let Some(input) = &self.keyword_input {
                body = body.child(
                    Input::new(input)
                        .id("requests-keyword")
                        .small()
                        .aria_label("关键词")
                        .when(!filters.keyword.is_empty(), |field| {
                            field.suffix(
                                icon_button("requests-search-clear", IconName::Close, "清空搜索")
                                    .on_click(cx.listener(|page, _, window, cx| {
                                        page.clear_keyword(window, cx)
                                    })),
                            )
                        }),
                );
            }
        }
        let model = !self.filters_open && !filters.model.is_empty();
        let keyword = !self.search_open && !filters.keyword.trim().is_empty();
        if model || keyword {
            let chip = |label: String| {
                h_flex()
                    .min_w_0()
                    .max_w_full()
                    .pl_2()
                    .bg(cx.theme().accent)
                    .rounded_md()
                    .child(
                        div()
                            .min_w_0()
                            .text_xs()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .overflow_hidden()
                            .child(label),
                    )
            };
            let mut chips = h_flex().gap_1().min_w_0().flex_wrap();
            if model {
                chips = chips.child(
                    chip(format!("模型 · {}", filters.model)).child(
                        icon_button(
                            "requests-remove-model",
                            IconName::Close,
                            format!("移除模型筛选 {}", filters.model),
                        )
                        .on_click(cx.listener(|page, _, _, cx| page.set_model_filter(None, cx))),
                    ),
                );
            }
            if keyword {
                chips = chips.child(
                    chip(format!("搜索 · {}", filters.keyword)).child(
                        icon_button(
                            "requests-remove-keyword",
                            IconName::Close,
                            format!("移除搜索条件 {}", filters.keyword),
                        )
                        .on_click(
                            cx.listener(|page, _, window, cx| page.clear_keyword(window, cx)),
                        ),
                    ),
                );
            }
            body = body.child(chips);
        }
        body.into_any_element()
    }
}
