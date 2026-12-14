//! The context-probe action bar and collapsible history (#173).
//!
//! The page owns the run state; this component renders the explicit start/stop
//! actions, the live progress and the history. The history starts collapsed and
//! opens to either the recorded rows or the legal empty state.

use std::rc::Rc;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{h_flex, v_flex, ActiveTheme as _, Disableable as _, IconName};
use gpui_kit::prelude::*;
use gpui_kit::TestSupportExt as _;
use gpui_kit::{
    div, px, App, IntoElement, ParentElement, RenderOnce, SharedString, Styled, Window,
};

use crate::app::components::status_dot::StatusDot;
use crate::models::ProbeHistoryRow;
use crate::overview::Tone;

type Callback = Rc<dyn Fn(&mut Window, &mut App)>;

/// The probe action bar and history card.
#[derive(IntoElement)]
pub struct ProbePanel {
    status: SharedString,
    tone: Tone,
    progress: SharedString,
    budget: SharedString,
    running: bool,
    stop_requested: bool,
    selection_count: usize,
    history: Vec<ProbeHistoryRow>,
    history_expanded: bool,
    on_speed: Option<Callback>,
    on_start: Option<Callback>,
    on_stop: Option<Callback>,
    on_select_all: Option<Callback>,
    on_clear_selection: Option<Callback>,
    on_toggle_history: Option<Callback>,
    on_retry: Option<Callback>,
}

impl ProbePanel {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        status: impl Into<SharedString>,
        tone: Tone,
        progress: impl Into<SharedString>,
        budget: impl Into<SharedString>,
        running: bool,
        stop_requested: bool,
        selection_count: usize,
        history: Vec<ProbeHistoryRow>,
        history_expanded: bool,
    ) -> Self {
        Self {
            status: status.into(),
            tone,
            progress: progress.into(),
            budget: budget.into(),
            running,
            stop_requested,
            selection_count,
            history,
            history_expanded,
            on_speed: None,
            on_start: None,
            on_stop: None,
            on_select_all: None,
            on_clear_selection: None,
            on_toggle_history: None,
            on_retry: None,
        }
    }

    pub fn on_speed(mut self, callback: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        self.on_speed = Some(Rc::new(callback));
        self
    }

    pub fn on_start(mut self, callback: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        self.on_start = Some(Rc::new(callback));
        self
    }

    pub fn on_stop(mut self, callback: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        self.on_stop = Some(Rc::new(callback));
        self
    }

    pub fn on_select_all(mut self, callback: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        self.on_select_all = Some(Rc::new(callback));
        self
    }

    pub fn on_clear_selection(
        mut self,
        callback: impl Fn(&mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_clear_selection = Some(Rc::new(callback));
        self
    }

    pub fn on_toggle_history(mut self, callback: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        self.on_toggle_history = Some(Rc::new(callback));
        self
    }

    pub fn on_retry(mut self, callback: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        self.on_retry = Some(Rc::new(callback));
        self
    }
}

impl RenderOnce for ProbePanel {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let mono = cx.theme().mono_font_family.clone();
        let muted = cx.theme().muted_foreground;
        let failure = self.tone == Tone::Bad;
        let running = self.running;
        let stop_requested = self.stop_requested;
        let selection_count = self.selection_count;
        let history_expanded = self.history_expanded;

        let speed = self.on_speed;
        let start = self.on_start.clone();
        let stop = self.on_stop.clone();
        let select_all = self.on_select_all.clone();
        let clear_selection = self.on_clear_selection.clone();
        let toggle_history = self.on_toggle_history.clone();
        let retry = self.on_retry.clone();

        v_flex()
            .id("models-probe-panel")
            .test_support()
            .aria_label("模型测试")
            .flex_shrink_0()
            .w_full()
            .min_w_0()
            .gap_3()
            .rounded_lg()
            .border_1()
            .border_color(cx.theme().border)
            .bg(cx.theme().secondary)
            .p_4()
            .child(
                h_flex()
                    .w_full()
                    .min_w_0()
                    .flex_col()
                    .items_start()
                    .justify_between()
                    .gap_3()
                    .child(
                        h_flex()
                            .w_full()
                            .min_w_0()
                            .items_center()
                            .gap_2()
                            .child(StatusDot::new("models-probe-dot", self.tone.into()))
                            .child(
                                div()
                                    .id("models-probe-status")
                                    .test_support()
                                    .flex_1()
                                    .min_w_0()
                                    .whitespace_normal()
                                    .aria_label(self.status.clone())
                                    .text_sm()
                                    .child(self.status.clone()),
                            ),
                    )
                    .child(
                        h_flex()
                            .w_full()
                            .flex_wrap()
                            .gap_2()
                            .child(
                                Button::new("models-select-all")
                                    .ghost()
                                    .compact()
                                    .label("全选")
                                    .disabled(running)
                                    .on_click(move |_, window, cx| {
                                        if let Some(select_all) = select_all.as_ref() {
                                            select_all(window, cx);
                                        }
                                    }),
                            )
                            .child(
                                Button::new("models-clear-selection")
                                    .ghost()
                                    .compact()
                                    .label("清空")
                                    .disabled(running || selection_count == 0)
                                    .on_click(move |_, window, cx| {
                                        if let Some(clear_selection) = clear_selection.as_ref() {
                                            clear_selection(window, cx);
                                        }
                                    }),
                            )
                            .child(
                                Button::new("models-start-speed")
                                    .primary()
                                    .compact()
                                    .label("测速")
                                    .disabled(running || selection_count == 0)
                                    .on_click(move |_, window, cx| {
                                        if let Some(action) = &speed {
                                            action(window, cx)
                                        }
                                    }),
                            )
                            .child(
                                Button::new("models-start-probe")
                                    .primary()
                                    .compact()
                                    .label("上下文探测")
                                    .disabled(running || selection_count == 0)
                                    .on_click(move |_, window, cx| {
                                        if let Some(start) = start.as_ref() {
                                            start(window, cx);
                                        }
                                    }),
                            )
                            .when(running, |this| {
                                this.child(
                                    Button::new("models-stop-probe")
                                        .ghost()
                                        .compact()
                                        .label("停止")
                                        .disabled(stop_requested)
                                        .on_click(move |_, window, cx| {
                                            if let Some(stop) = stop.as_ref() {
                                                stop(window, cx);
                                            }
                                        }),
                                )
                            }),
                    ),
            )
            .child(
                h_flex()
                    .w_full()
                    .min_w_0()
                    .items_center()
                    .flex_wrap()
                    .gap_3()
                    .child(
                        div()
                            .id("models-selection-count")
                            .test_support()
                            .aria_label(format!("已选 {selection_count} 个模型"))
                            .text_xs()
                            .text_color(muted)
                            .child(format!("已选 {selection_count} 个模型")),
                    )
                    .when(!self.progress.is_empty(), |this| {
                        this.child(
                            div()
                                .id("models-progress")
                                .test_support()
                                .aria_label(self.progress.clone())
                                .font_family(mono.clone())
                                .text_xs()
                                .child(self.progress.clone()),
                        )
                    })
                    .when(!self.budget.is_empty(), |this| {
                        this.child(
                            div()
                                .id("models-budget")
                                .test_support()
                                .aria_label(self.budget.clone())
                                .text_xs()
                                .text_color(muted)
                                .child(self.budget.clone()),
                        )
                    }),
            )
            .when(failure, |this| {
                this.child(
                    h_flex().child(
                        Button::new("models-probe-retry")
                            .compact()
                            .label("重试")
                            .on_click(move |_, window, cx| {
                                if let Some(retry) = retry.as_ref() {
                                    retry(window, cx);
                                }
                            }),
                    ),
                )
            })
            .child(
                Button::new("models-history-toggle")
                    .ghost()
                    .compact()
                    .icon(if history_expanded {
                        IconName::ChevronDown
                    } else {
                        IconName::ChevronRight
                    })
                    .label("测试历史")
                    .on_click(move |_, window, cx| {
                        if let Some(toggle_history) = toggle_history.as_ref() {
                            toggle_history(window, cx);
                        }
                    }),
            )
            .when(history_expanded, |this| {
                this.child(
                    v_flex()
                        .id("models-history-body")
                        .test_support()
                        .aria_label("测试历史")
                        .w_full()
                        .min_w_0()
                        .gap_2()
                        .when(self.history.is_empty(), |this| {
                            this.child(
                                div()
                                    .id("models-history-empty")
                                    .test_support()
                                    .aria_label("尚未执行上下文探测")
                                    .text_sm()
                                    .text_color(muted)
                                    .child("尚未执行上下文探测"),
                            )
                        })
                        .children(self.history.iter().enumerate().map(|(index, row)| {
                            h_flex()
                                .id(format!("models-history-row-{index}"))
                                .test_support()
                                .aria_label(format!(
                                    "{} {} {} {}",
                                    row.time, row.model, row.result, row.summary
                                ))
                                .w_full()
                                .min_w_0()
                                .items_center()
                                .gap_2()
                                .child(
                                    div()
                                        .w(px(110.))
                                        .flex_shrink_0()
                                        .font_family(mono.clone())
                                        .text_xs()
                                        .child(row.time.clone()),
                                )
                                .child(
                                    div()
                                        .w(px(120.))
                                        .flex_shrink_0()
                                        .text_xs()
                                        .truncate()
                                        .child(row.model.clone()),
                                )
                                .child(
                                    StatusDot::new(
                                        format!("models-history-tone-{index}"),
                                        row.tone.into(),
                                    )
                                    .label(row.result.clone()),
                                )
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .text_xs()
                                        .text_color(muted)
                                        .font_family(mono.clone())
                                        .child(row.summary.clone()),
                                )
                        })),
                )
            })
    }
}
