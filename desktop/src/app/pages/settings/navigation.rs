use super::*;
use gpui_kit::component::Selectable as _;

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

use Category::*;
use gpui_kit::FocusHandle;

pub(super) struct Navigation {
    pub(super) active: Option<Category>,
    buttons: [FocusHandle; CATEGORIES.len()],
    back: FocusHandle,
}

impl Navigation {
    pub(super) fn new(cx: &App) -> Self {
        Self {
            active: None,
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
    fn categories(&self, narrow: bool, cx: &mut Context<Self>) -> impl IntoElement {
        let mut list = v_flex()
            .id("settings-categories")
            .test_support()
            .when(narrow, |list| list.w_full())
            .when(!narrow, |list| list.w(px(148.)))
            .flex_shrink_0()
            .min_h_0()
            .overflow_y_scroll()
            .gap_1();
        for (category, id, title) in CATEGORIES {
            list = list.child(
                Button::new(id)
                    .ghost()
                    .compact()
                    .track_focus(&self.navigation.buttons[category as usize])
                    .selected(!narrow && self.navigation.active.unwrap_or(General) == category)
                    .w_full()
                    .justify_start()
                    .label(title)
                    .accessibility_label(title)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.navigation.active = Some(category);
                        if narrow {
                            this.navigation.back.focus(window, cx);
                        }
                        this.focus = SettingsFocus::None;
                        cx.notify();
                    })),
            );
        }
        list
    }

    fn category_rows(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let content = match self.navigation.active.unwrap_or(General) {
            General => self.general_card(cx).into_any_element(),
            Appearance => self.appearance_card(cx).into_any_element(),
            Gateway => self.gateway_card(cx).into_any_element(),
            Login => self.account_card(cx).into_any_element(),
            Notifications => setting_row_card(
                "settings-notification-policy",
                IconName::Info,
                "登录提醒",
                "窗口收起到托盘时，需要确认 Duo 或人工接管登录才会发送系统通知。",
                div().text_sm().child("自动重登保持静默"),
                cx,
            ).into_any_element(),
            Data => self.data_card(cx).into_any_element(),
            Advanced => self.paths_card(cx).into_any_element(),
            About => setting_row_card(
                "settings-about-row",
                IconName::Info,
                "AI 网关控制台",
                "桌面版版本",
                div()
                    .id("settings-version")
                    .test_support()
                    .aria_label(env!("CARGO_PKG_VERSION"))
                    .font_family(cx.theme().mono_font_family.clone())
                    .child(env!("CARGO_PKG_VERSION")),
                cx,
            ).into_any_element(),
        };
        div()
            .id("page-settings-scroll")
            .test_support()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .overflow_y_scroll()
            .child(content)
    }

    fn back_to_categories(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(category) = self.navigation.active.take() {
            self.focus = SettingsFocus::None;
            self.navigation.buttons[category as usize].focus(window, cx);
            cx.notify();
        }
    }

    pub(super) fn settings_body(&mut self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let narrow = window.viewport_size().width < px(theme::SIDEBAR_COLLAPSE_WIDTH);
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
            return body.child(self.categories(false, cx)).child(self.category_rows(cx));
        }
        let Some(active) = self.navigation.active else {
            return body.child(self.categories(true, cx));
        };
        body = body.flex_col().gap_2()
            .on_key_down(cx.listener(|this, event: &gpui_kit::KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" && !this.port_audit_open && !this.access_modal_open {
                    this.back_to_categories(window, cx);
                    cx.stop_propagation();
                }
            }));
        body.child(
            h_flex().items_center().gap_2().child(
                Button::new("settings-back")
                    .ghost()
                    .compact()
                    .label("返回分类")
                    .track_focus(&self.navigation.back)
                    .on_click(cx.listener(|this, _, window, cx| this.back_to_categories(window, cx))),
            ).child(div().font_semibold().child(CATEGORIES[active as usize].2)),
        ).child(self.category_rows(cx))
    }
}
