use super::*;
use crate::app::shell::indicator::Indicator;
use gpui_kit::component::button::ButtonCustomVariant;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Category {
    General,
    Appearance,
    Gateway,
    Login,
    Notifications,
    Data,
    Advanced,
    About,
}

use gpui_kit::FocusHandle;
use Category::*;

pub(super) struct Navigation {
    scroll: gpui_kit::ScrollHandle,
    categories_scroll: gpui_kit::ScrollHandle,
    pub(super) active: Option<Category>,
    buttons: [FocusHandle; CATEGORIES.len()],
    back: FocusHandle,
}

impl Navigation {
    pub(super) fn reset_content_scroll(&self) {
        self.scroll.set_offset(Default::default());
    }

    pub(super) fn new(cx: &App) -> Self {
        Self {
            active: None,
            scroll: Default::default(),
            categories_scroll: Default::default(),
            buttons: std::array::from_fn(|_| cx.focus_handle()),
            back: cx.focus_handle(),
        }
    }
}

const CATEGORIES: [(Category, &str, &str); 8] = [
    (General, "settings-nav-general", "常规"),
    (Appearance, "settings-nav-appearance", "外观"),
    (Gateway, "settings-nav-gateway", "本机网关"),
    (Login, "settings-nav-login", "登录与恢复"),
    (Notifications, "settings-nav-notifications", "通知"),
    (Data, "settings-nav-data", "数据与隐私"),
    (Advanced, "settings-nav-advanced", "高级"),
    (About, "settings-nav-about", "关于"),
];

impl SettingsPage {
    fn categories(
        &self,
        narrow: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let marker = Indicator::default();
        let active = self.navigation.active.unwrap_or(General);
        let mut list = v_flex()
            .id("settings-categories")
            .test_support()
            .size_full()
            .min_h_0()
            .pr_3()
            .overflow_y_scroll()
            .track_scroll(&self.navigation.categories_scroll)
            .gap_1();
        for (category, id, title) in CATEGORIES {
            let icon = match category {
                General => IconName::Settings,
                Appearance => IconName::Palette,
                Gateway => IconName::Globe,
                Login => IconName::User,
                Notifications => IconName::Bell,
                Data => IconName::Folder,
                Advanced => IconName::File,
                About => IconName::Info,
            };
            let muted = cx.theme().muted_foreground;
            let selected = !narrow && active == category;
            let (hover, pressed) = theme::nav_interaction_surfaces(cx.theme(), selected);
            let foreground = cx.theme().foreground;
            let variant = ButtonCustomVariant::new(cx)
                .foreground(if selected { foreground } else { muted })
                .hover_foreground(foreground)
                .hover(hover)
                .active(pressed);
            let content =
                crate::app::components::inline_action(format!("{id}-glyph"), icon, move |glyph| {
                    h_flex()
                        .id(format!("{id}-content"))
                        .test_support()
                        .w_full()
                        .min_w_0()
                        .items_center()
                        .gap_2()
                        .child(glyph.size(px(16.)).flex_shrink_0())
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .when(selected, |label| label.font_semibold())
                                .child(title),
                        )
                        .when(narrow, |row| {
                            row.child(
                                Icon::from(IconName::ChevronRight)
                                    .size(px(16.))
                                    .text_color(muted),
                            )
                        })
                });
            let row = Button::new(id)
                .compact()
                .track_focus(&self.navigation.buttons[category as usize])
                .w_full()
                .when(!narrow, |btn| {
                    btn.custom(variant)
                        .toggled(selected)
                        .rounded(px(4.))
                        .px(px(8.))
                        .h(theme::metric(cx, 34., 30.))
                })
                .child(
                    h_flex()
                        .w_full()
                        .min_w_0()
                        .gap(px(9.))
                        .items_center()
                        .when(!narrow, |line| {
                            line.child(div().w(px(3.)).h(px(16.)).flex_shrink_0().when(
                                selected,
                                |slot| {
                                    slot.child(
                                        div()
                                            .id("settings-nav-indicator")
                                            .test_support()
                                            .size_full()
                                            .child(
                                                marker.slot(theme::nav_indicator_color(cx.theme())),
                                            ),
                                    )
                                },
                            ))
                        })
                        .child(content),
                )
                .accessibility_label(title)
                .on_click(cx.listener(move |this, _, window, cx| {
                    if this.navigation.active.unwrap_or(General) != category {
                        this.navigation.scroll.set_offset(Default::default());
                    }
                    this.navigation.active = Some(category);
                    if category == About {
                        this.updates.dismiss_banner();
                    }
                    if category == Data {
                        this.refresh_inventory(cx);
                    } else {
                        this.cancel_purge();
                    }
                    if narrow {
                        this.navigation.back.focus(window, cx);
                    }
                    cx.notify();
                }));
            list = list.child(
                div()
                    .w_full()
                    .flex_shrink_0()
                    .rounded(px(4.))
                    .when(selected, |row| {
                        row.bg(theme::nav_selected_surface(cx.theme()))
                    })
                    .child(row),
            );
        }
        v_flex()
            .relative()
            .overflow_hidden()
            .when(narrow, |rail| rail.flex_1().w_full())
            .when(!narrow, |rail| {
                rail.w(theme::metric(cx, 158., 158.)).flex_shrink_0()
            })
            .min_h_0()
            .child(list)
            .when(!narrow, |rail| {
                rail.child(marker.overlay("settings-category-marker", active, window, cx))
            })
            .child(crate::app::components::scroll_rail(
                "settings-categories-rail",
                &self.navigation.categories_scroll,
            ))
    }

    fn category_rows(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let content = match self.navigation.active.unwrap_or(General) {
            General => self.general_card(cx).into_any_element(),
            Appearance => self.appearance_card(cx).into_any_element(),
            Gateway => self.gateway_card(cx).into_any_element(),
            Login => self.account_card(cx).into_any_element(),
            Notifications => {
                let settings = self.services.config_snapshot().settings.notifications;
                let mut items = v_flex()
                    .id("settings-notification-policy")
                    .test_support()
                    .w_full()
                    .gap_2();
                for (index, (key, title, _)) in config::NOTICES.iter().enumerate() {
                    let (icon, hint) = match *key {
                        "enabled" => (IconName::Bell, "关闭后保留各项通知的选择。"),
                        "duo" | "manual" | "password" | "auth_restored" => (IconName::User, ""),
                        "batch" => (IconName::Bot, ""),
                        "request_failed" => (IconName::ChartPie, ""),
                        _ => (IconName::Globe, ""),
                    };
                    items = items.child(setting_row_card(
                        format!("notify-row-{key}"),
                        icon,
                        title,
                        hint,
                        Switch::new(format!("notify-{key}"))
                            .accessibility_label(*title)
                            .checked(settings.0[index])
                            .disabled(index != 0 && !settings.0[0])
                            .on_change(cx.listener(move |page, value, _, cx| {
                                let mut cfg = page.services.config_snapshot();
                                cfg.settings.notifications.0[index] = *value;
                                page.preference_status = Some(save_message(
                                    "通知偏好已更新",
                                    page.services.save_config(&cfg),
                                ));
                                cx.notify();
                            })),
                        cx,
                    ));
                }
                items.into_any_element()
            }
            Data => self.data_card(cx).into_any_element(),
            Advanced => self.paths_card(cx).into_any_element(),
            About => v_flex()
                .gap(px(6.))
                .id("settings-about-brand")
                .test_support()
                .aria_label("UM2API")
                .w_full()
                .child(setting_row_card(
                    "settings-about-row",
                    IconName::Info,
                    "UM2API",
                    "当前版本",
                    div()
                        .id("settings-version")
                        .test_support()
                        .aria_label(env!("CARGO_PKG_VERSION"))
                        .font_family(cx.theme().mono_font_family.clone())
                        .child(env!("CARGO_PKG_VERSION")),
                    cx,
                ))
                .child(self.update_rows(cx))
                .into_any_element(),
        };
        v_flex()
            .relative()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .child(
                div()
                    .id("page-settings-scroll")
                    .test_support()
                    .size_full()
                    .pr_3()
                    .overflow_y_scroll()
                    .track_scroll(&self.navigation.scroll)
                    .child(content),
            )
            .child(crate::app::components::scroll_rail(
                "settings-rail",
                &self.navigation.scroll,
            ))
    }

    fn back_to_categories(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.cancel_purge();
        self.navigation.scroll.set_offset(Default::default());
        if let Some(category) = self.navigation.active.take() {
            self.navigation.buttons[category as usize].focus(window, cx);
            cx.notify();
        }
    }

    pub(super) fn settings_body(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let narrow = window.viewport_size().width
            < theme::metric(
                cx,
                theme::SIDEBAR_COLLAPSE_WIDTH,
                theme::SIDEBAR_COLLAPSE_WIDTH,
            );
        let mut body = h_flex()
            .id("settings-body")
            .flex_1()
            .min_h_0()
            .w_full()
            .items_stretch()
            .gap_4()
            .px_5()
            .pb_5()
            .pt_2();
        if !narrow {
            return body
                .child(self.categories(false, window, cx))
                .child(self.category_rows(cx));
        }
        let Some(active) = self.navigation.active else {
            return body.child(self.categories(true, window, cx));
        };
        body = body.flex_col().gap_2().on_key_down(cx.listener(
            |this, event: &gpui_kit::KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape"
                    && !this.port_audit_open
                    && !this.access_modal_open
                {
                    this.back_to_categories(window, cx);
                    cx.stop_propagation();
                }
            },
        ));
        body.child(
            h_flex()
                .items_center()
                .gap_2()
                .child(crate::app::components::text_icon_button(
                    "settings-back",
                    IconName::ChevronLeft,
                    Button::new("settings-back")
                        .ghost()
                        .compact()
                        .label("返回分类")
                        .track_focus(&self.navigation.back)
                        .on_click(
                            cx.listener(|this, _, window, cx| this.back_to_categories(window, cx)),
                        ),
                ))
                .child(div().font_semibold().child(CATEGORIES[active as usize].2)),
        )
        .child(self.category_rows(cx))
    }
}
