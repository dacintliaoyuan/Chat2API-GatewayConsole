//! The two address shortcuts and read-only actions always remain in the header.
use super::{Overview, OverviewPage};
use crate::app::components::{address_chip::AddressChip, icon_button, refresh_button};
use crate::app::{shell, theme};
use gpui_kit::component::{
    button::{Button, ButtonVariants as _},
    h_flex,
    popover::Popover,
    v_flex, IconName,
};
use gpui_kit::prelude::*;
use gpui_kit::{div, px, Context, IntoElement, ParentElement, Styled, TestSupportExt as _, Window};

pub(super) fn diagnostic(v: &Overview) -> String {
    format!(
        "桌面版 {}\n服务状态 {}\nUM 登录 {}\n上游状态 {}",
        env!("CARGO_PKG_VERSION"),
        crate::logs::diagnostic_text(&v.gateway.value),
        crate::logs::diagnostic_text(&v.auth.value),
        crate::logs::diagnostic_text(&v.upstream.value)
    )
}

impl OverviewPage {
    fn open_access(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.access_modal
            .update(cx, |modal, cx| modal.open(window, cx));
    }

    fn more_actions(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let page = cx.entity().downgrade();
        Popover::new("overview-more-popover")
            .p_1()
            .trigger(icon_button("overview-more", IconName::Ellipsis, "更多操作"))
            .content(move |_, _, cx| {
                let access = page.clone();
                let maintenance = page.clone();
                v_flex()
                    .min_w(px(130.))
                    .child(
                        Button::new("overview-access-config-button")
                            .ghost()
                            .w_full()
                            .label("接入配置")
                            .on_click(cx.listener(move |popup, _, window, cx| {
                                popup.dismiss(window, cx);
                                access
                                    .update(cx, |page, cx| page.open_access(window, cx))
                                    .ok();
                            })),
                    )
                    .child(
                        Button::new("overview-maintenance-toggle-button")
                            .ghost()
                            .w_full()
                            .label("维护")
                            .on_click(cx.listener(move |popup, _, window, cx| {
                                popup.dismiss(window, cx);
                                maintenance
                                    .update(cx, |page, cx| page.toggle_maintenance(window, cx))
                                    .ok();
                            })),
                    )
            })
    }

    pub(super) fn toolbar(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let width = window.viewport_size().width;
        let icons = self.services.config_snapshot().settings.sidebar
            == crate::config::SidebarMode::IconsOnly;
        let rail = shell::sidebar_width(shell::effective_collapsed(icons, width));
        // Includes the page title and horizontal padding at the current zoom.
        let compact = width - rail < theme::metric(cx, 672., 640.);
        let mut actions = h_flex()
            .min_w_0()
            .items_center()
            .gap(px(6.))
            .flex_wrap()
            .child(AddressChip::new(
                "overview-address-base",
                self.copy_base.read(cx).text().to_owned(),
                self.copy_base.clone(),
            ))
            .child(AddressChip::new(
                "overview-address-v1",
                "/v1",
                self.copy_v1.clone(),
            ));
        if !compact {
            actions = actions
                .child(
                    div()
                        .id("overview-access-config")
                        .test_support()
                        .aria_label("接入配置")
                        .child(
                            Button::new("overview-access-config-button")
                                .compact()
                                .label("接入配置")
                                .on_click(
                                    cx.listener(|page, _, window, cx| page.open_access(window, cx)),
                                ),
                        ),
                )
                .child(
                    div()
                        .id("overview-maintenance")
                        .test_support()
                        .aria_label("维护")
                        .child(
                            Button::new("overview-maintenance-toggle-button")
                                .compact()
                                .label("维护")
                                .on_click(cx.listener(|page, _, window, cx| {
                                    page.toggle_maintenance(window, cx)
                                })),
                        ),
                );
        }
        actions.child(
            h_flex()
                .gap_1()
                .min_w_0()
                .flex_wrap()
                .child(self.copy_diagnostic.clone())
                .child(
                    div()
                        .id("overview-refresh")
                        .test_support()
                        .aria_label("刷新总览")
                        .child(
                            refresh_button(
                                "overview-refresh-button",
                                "总览",
                                self.manual_refresh,
                                cx,
                            )
                            .on_click(cx.listener(|page, _, _, cx| {
                                page.manual_refresh = true;
                                page.refresh_now(cx);
                                cx.notify();
                            })),
                        ),
                )
                .when(compact, |row| row.child(self.more_actions(cx))),
        )
    }
}
