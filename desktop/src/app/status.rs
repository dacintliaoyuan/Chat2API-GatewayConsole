//! Shell controls share the same config and completed read as the pages.
use super::{theme, ConsoleApp};
use crate::config::AutoRefresh;
use gpui_kit::component::{
    button::{Button, ButtonVariants as _},
    h_flex, v_flex, ActiveTheme as _,
};
use gpui_kit::prelude::*;
use gpui_kit::{div, px, AnyElement, Context, TestSupportExt as _, Window};

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Popup {
    Details,
    Interval,
}

impl ConsoleApp {
    pub(super) fn status_bar(
        &self,
        interval: AutoRefresh,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let gw = self
            .services
            .gateway
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let state = format!("网关{}", gw.state.value());
        let time = self
            ._overview
            .read(cx)
            .last_refresh()
            .and_then(chrono::DateTime::from_timestamp_millis)
            .map(|at| {
                (at + chrono::Duration::hours(8))
                    .format("%H:%M:%S")
                    .to_string()
            });
        let stamp = time
            .map(|time| format!("最近刷新 {time}"))
            .unwrap_or_else(|| "尚未刷新".into());
        let label = if interval == AutoRefresh::Off {
            "自动刷新已关闭".to_owned()
        } else {
            format!("每 {} 秒刷新", interval.seconds())
        };
        let short = window.viewport_size().width < window.rem_size() * 36.;
        // An unqualified “已关闭” next to the port reads as a stopped gateway.
        let caption = if short && interval != AutoRefresh::Off {
            format!("{} 秒", interval.seconds())
        } else {
            label.clone()
        };
        let mono = cx.theme().mono_font_family.clone();
        h_flex()
            .id("console-status-bar")
            .test_support()
            .aria_label("底部状态栏")
            .h(px(28.))
            .w_full()
            .flex_shrink_0()
            .px_2()
            .items_center()
            .justify_between()
            .gap_1()
            .bg(cx.theme().status_bar)
            .border_t_1()
            .border_color(cx.theme().status_bar_border)
            .text_xs()
            .text_color(cx.theme().muted_foreground)
            .child(
                h_flex()
                    .items_center()
                    .gap_2()
                    .child(
                        h_flex()
                            .id("status-gateway")
                            .test_support()
                            .aria_label(format!("{state}，查看详情"))
                            .cursor_pointer()
                            .gap_1()
                            .items_center()
                            .rounded_sm()
                            .hover(|s| s.bg(cx.theme().secondary_hover))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.popup = Some(Popup::Details);
                                cx.notify()
                            }))
                            .child(
                                div()
                                    .size(px(7.))
                                    .rounded_full()
                                    .bg(theme::tone_color(gw.state.tone(), cx.theme())),
                            )
                            .child(div().text_color(cx.theme().foreground).child(state)),
                    )
                    .child(
                        div()
                            .id("status-port")
                            .test_support()
                            .aria_label(gw.port.to_string())
                            .font_family(mono.clone())
                            .child(gw.port.to_string()),
                    ),
            )
            .child(
                h_flex()
                    .gap_2()
                    .items_center()
                    .child(
                        div()
                            .id("status-last-refresh")
                            .test_support()
                            .aria_label(stamp.clone())
                            .font_family(mono.clone())
                            .child(if short {
                                stamp.trim_start_matches("最近刷新 ").to_owned()
                            } else {
                                stamp
                            }),
                    )
                    .child({
                        let item = h_flex()
                            .id("status-bar-refresh-toggle")
                            .test_support()
                            .aria_label(label.clone())
                            .cursor_pointer()
                            .rounded_sm()
                            .px_1()
                            .hover(|s| s.bg(cx.theme().secondary_hover))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.popup = Some(Popup::Interval);
                                cx.notify()
                            }))
                            .font_family(mono)
                            .child(
                                div()
                                    .id("status-refresh-caption")
                                    .test_support()
                                    .aria_label(caption.clone())
                                    .child(caption),
                            );
                        super::components::inline_action(
                            "status-bar-refresh-toggle",
                            gpui_kit::component::IconName::ChevronUp,
                            move |icon| item.child(icon.size(px(14.))),
                        )
                    }),
            )
    }

    pub(super) fn status_popup(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if let Some(reason) = &self.save_error {
            return Some(
                h_flex()
                    .absolute()
                    .bottom_10()
                    .right_2()
                    .max_w_full()
                    .rounded_md()
                    .bg(cx.theme().popover)
                    .p_2()
                    .gap_2()
                    .child(
                        div()
                            .text_sm()
                            .text_color(cx.theme().danger)
                            .child(format!("本次已生效，偏好未保存：{reason}")),
                    )
                    .child(
                        Button::new("dismiss-save-error")
                            .compact()
                            .label("关闭")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.save_error = None;
                                cx.notify()
                            })),
                    )
                    .into_any_element(),
            );
        }
        let popup = self.popup?;
        let panel = v_flex()
            .absolute()
            .bottom_8()
            .occlude()
            .rounded_lg()
            .gap_1()
            .p_2()
            .bg(cx.theme().popover)
            .border_1()
            .border_color(cx.theme().border)
            .text_sm();
        let panel = match popup {
            Popup::Details => {
                let status = self
                    .services
                    .gateway
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                panel
                    .id("gateway-details")
                    .test_support()
                    .left_2()
                    .max_w_full()
                    .aria_label("本机网关详情")
                    .child(format!("本机网关 · {}", status.state.value()))
                    .child(
                        div()
                            .font_family(cx.theme().mono_font_family.clone())
                            .child(status.base_url.clone()),
                    )
                    .child(status.card().detail)
                    .child(
                        Button::new("gateway-details-close")
                            .compact()
                            .label("关闭")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.popup = None;
                                cx.notify()
                            })),
                    )
            }
            Popup::Interval => {
                let mut choices = panel.id("refresh-intervals").test_support().right_2();
                let active = self.services.config_snapshot().settings.auto_refresh;
                for mode in [
                    AutoRefresh::Five,
                    AutoRefresh::Fifteen,
                    AutoRefresh::Thirty,
                    AutoRefresh::Sixty,
                    AutoRefresh::Off,
                ] {
                    let seconds = mode.seconds();
                    choices = choices.child(
                        Button::new(format!("status-refresh-{seconds}"))
                            .compact()
                            .when(mode == active, |b| b.primary())
                            .label(if seconds == 0 {
                                "关闭自动刷新".to_string()
                            } else {
                                format!("每 {seconds} 秒刷新")
                            })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                let mut config = this.services.config_snapshot();
                                config.settings.auto_refresh = mode;
                                this.popup = None;
                                this.persist_preferences(config, cx);
                                this.services.bump_refresh();
                            })),
                    );
                }
                choices
            }
        };
        Some(
            div()
                .absolute()
                .inset_0()
                .child(
                    div()
                        .id("status-dismiss")
                        .absolute()
                        .inset_0()
                        .occlude()
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.popup = None;
                            cx.notify()
                        })),
                )
                .child(panel)
                .into_any_element(),
        )
    }
}
