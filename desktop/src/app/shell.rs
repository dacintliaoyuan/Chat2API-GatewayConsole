//! Custom title bar, Argus-inspired left-aligned two-group sidebar, and the
//! 28px bottom global status bar.

use std::rc::Rc;

use gpui_kit::base::StyledExt as _;
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::{
    button::{Button, ButtonVariants as _},
    tooltip::Tooltip,
    Icon, IconName, TitleBar,
};
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::TestSupportExt as _;
use gpui_kit::{
    div, px, App, Hsla, IntoElement, ParentElement, Pixels, RenderOnce, Styled, Window,
};

use crate::app::pages::{NavGroup, Page};
use crate::app::theme;
use crate::config::AutoRefresh;
use crate::gateway::GatewayState;
use crate::overview::Tone;

/// A saved rail preference only expands when the window has room.
pub fn effective_collapsed(preference: bool, window_width: Pixels) -> bool {
    preference || window_width < px(crate::app::theme::SIDEBAR_COLLAPSE_WIDTH)
}

pub fn sidebar_width(collapsed: bool) -> Pixels {
    if collapsed {
        px(crate::app::theme::SIDEBAR_ICON_WIDTH)
    } else {
        px(crate::app::theme::SIDEBAR_EXPANDED_WIDTH)
    }
}

/// The custom title bar: app icon, title and rail toggle before the native
/// minimize/maximize/close controls.
pub fn render_title_bar(
    collapsed: bool,
    surface: Hsla,
    on_toggle: impl Fn(&mut Window, &mut App) + 'static,
    cx: &App,
) -> impl IntoElement {
    let label = if collapsed {
        "展开侧栏"
    } else {
        "收起侧栏"
    };
    TitleBar::new().bg(surface).child(
        h_flex()
            .id("title-bar-app")
            .aria_label("AI 网关控制台")
            .items_center()
            .gap_2()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_center()
                    .size(px(20.))
                    .rounded_md()
                    .bg(cx.theme().primary.opacity(0.14))
                    .child(
                        Icon::from(IconName::LayoutDashboard)
                            .size(px(13.))
                            .text_color(cx.theme().primary),
                    ),
            )
            .child(
                div()
                    .text_sm()
                    .font_semibold()
                    .text_color(cx.theme().foreground)
                    .child("AI 网关控制台"),
            )
            .child(
                Button::new("sidebar-toggle")
                    .ghost()
                    .compact()
                    .icon(if collapsed {
                        IconName::PanelLeftOpen
                    } else {
                        IconName::PanelLeftClose
                    })
                    .tooltip(label)
                    .on_click(move |_, window, cx| on_toggle(window, cx)),
            ),
    )
}

#[derive(IntoElement)]
pub struct Sidebar {
    page: Page,
    collapsed: bool,
    surface: Hsla,
    account: Option<gpui_kit::AnyElement>,
    on_select: Option<Rc<dyn Fn(Page, &mut Window, &mut App)>>,
}

impl Sidebar {
    pub fn new(page: Page, collapsed: bool, surface: Hsla) -> Self {
        Self {
            page,
            collapsed,
            surface,
            account: None,
            on_select: None,
        }
    }

    pub fn account(mut self, entry: impl IntoElement) -> Self {
        self.account = Some(entry.into_any_element());
        self
    }

    pub fn on_select(mut self, on_select: impl Fn(Page, &mut Window, &mut App) + 'static) -> Self {
        self.on_select = Some(Rc::new(on_select));
        self
    }
}

fn nav_item(
    page: Page,
    selected: bool,
    collapsed: bool,
    on_select: Option<Rc<dyn Fn(Page, &mut Window, &mut App)>>,
    cx: &App,
) -> impl IntoElement {
    let handler = on_select.clone();
    let label = page.label();
    let selected_bg = theme::nav_selected_surface(cx.theme());
    let indicator = theme::nav_indicator_color(cx.theme());
    let hover_bg = if selected {
        selected_bg
    } else if cx.theme().is_dark() {
        gpui_kit::white().opacity(0.05)
    } else {
        gpui_kit::black().opacity(0.04)
    };
    let icon_color = if selected {
        cx.theme().primary
    } else {
        cx.theme().muted_foreground
    };
    let text_color = if selected {
        cx.theme().foreground
    } else {
        cx.theme().sidebar_foreground
    };

    h_flex()
        .id(format!("nav-{}", page.key()))
        .test_support()
        .aria_label(label)
        .w_full()
        .h(px(34.))
        .px(px(8.))
        .gap(px(10.))
        .items_center()
        .when(collapsed, |this| this.justify_center())
        .when(!collapsed, |this| this.justify_start())
        .rounded_md()
        .border_1()
        .border_color(if selected {
            cx.theme().border
        } else {
            gpui_kit::transparent_black()
        })
        .bg(if selected {
            selected_bg
        } else {
            gpui_kit::transparent_black()
        })
        .cursor_pointer()
        .hover(move |style| style.bg(hover_bg))
        .on_click(move |_, window, cx| {
            if let Some(handler) = handler.as_ref() {
                handler(page, window, cx);
            }
        })
        .when(collapsed, |this| {
            this.tooltip(move |window, cx| Tooltip::new(label).build(window, cx))
        })
        .child(
            div()
                .w(px(3.))
                .h(px(16.))
                .rounded_full()
                .flex_shrink_0()
                .bg(if selected {
                    indicator
                } else {
                    gpui_kit::transparent_black()
                }),
        )
        .child(
            Icon::from(page.icon())
                .size(px(16.))
                .text_color(icon_color)
                .flex_shrink_0(),
        )
        .when(!collapsed, |this| {
            this.child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .text_ellipsis()
                    .whitespace_nowrap()
                    .text_sm()
                    .when(selected, |text| text.font_semibold())
                    .text_color(text_color)
                    .child(label),
            )
        })
}

fn nav_group(
    group: NavGroup,
    page: Page,
    collapsed: bool,
    on_select: Option<Rc<dyn Fn(Page, &mut Window, &mut App)>>,
    cx: &App,
) -> impl IntoElement {
    let mut rows = v_flex().w_full().gap(px(3.));
    for item in Page::ALL.into_iter().filter(|item| item.group() == group) {
        rows = rows.child(nav_item(
            item,
            item == page,
            collapsed,
            on_select.clone(),
            cx,
        ));
    }
    rows
}

impl RenderOnce for Sidebar {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let width = sidebar_width(self.collapsed);
        let on_select = self.on_select.clone();
        v_flex()
            .id("console-sidebar")
            .test_support()
            .aria_label("侧栏导航")
            .w(width)
            .flex_shrink_0()
            .h_full()
            .gap_1()
            .px(px(10.))
            .py(px(10.))
            .bg(self.surface)
            .border_r_1()
            .border_color(cx.theme().sidebar_border)
            .child(nav_group(
                NavGroup::Observe,
                self.page,
                self.collapsed,
                on_select.clone(),
                cx,
            ))
            // Anchor settings & help at the bottom like Argus, keeping at least
            // a 12px gap on short windows and no group headings.
            .child(div().flex_1().min_h(px(12.)))
            .child(nav_group(
                NavGroup::Configure,
                self.page,
                self.collapsed,
                on_select,
                cx,
            ))
            .children(self.account)
    }
}

/// Argus-inspired 28px bottom global status bar: version, gateway state, active
/// loopback address, and a one-click auto-refresh interval switcher.
pub fn render_status_bar(
    gateway_state: GatewayState,
    port: u16,
    auto_refresh: AutoRefresh,
    page: Page,
    on_cycle_refresh: impl Fn(&mut Window, &mut App) + 'static,
    cx: &App,
) -> impl IntoElement {
    let (state_text, state_tone) = match gateway_state {
        GatewayState::Running { .. } => ("网关运行中", Tone::Good),
        GatewayState::Starting => ("网关启动中", Tone::Warn),
        GatewayState::Stopped => ("网关已停止", Tone::Neutral),
        _ => ("网关异常", Tone::Bad),
    };
    let refresh_text = match auto_refresh {
        AutoRefresh::Off => "自动刷新已关闭".to_string(),
        other => format!("每 {} 秒刷新", other.seconds()),
    };
    let refresh_dot_color = if auto_refresh == AutoRefresh::Off {
        cx.theme().muted_foreground.opacity(0.5)
    } else {
        cx.theme().primary
    };
    let muted = cx.theme().muted_foreground;
    let mono = cx.theme().mono_font_family.clone();

    h_flex()
        .id("console-status-bar")
        .test_support()
        .aria_label("底部状态栏")
        .h(px(28.))
        .w_full()
        .flex_shrink_0()
        .px_3()
        .items_center()
        .justify_between()
        .gap_3()
        .bg(cx.theme().status_bar)
        .border_t_1()
        .border_color(cx.theme().status_bar_border)
        .text_xs()
        .text_color(muted)
        .child(
            h_flex()
                .items_center()
                .gap_3()
                .min_w_0()
                .overflow_hidden()
                .child(
                    div()
                        .font_family(mono.clone())
                        .px(px(6.))
                        .py(px(1.))
                        .rounded_sm()
                        .bg(cx.theme().muted.opacity(0.6))
                        .child(format!("v{}", env!("CARGO_PKG_VERSION"))),
                )
                .child(
                    h_flex()
                        .items_center()
                        .gap(px(6.))
                        .child(
                            div()
                                .size(px(7.))
                                .rounded_full()
                                .bg(theme::tone_color(state_tone, cx.theme())),
                        )
                        .child(div().text_color(cx.theme().foreground).child(state_text)),
                )
                .child(div().font_family(mono).child(format!("127.0.0.1:{port}")))
                .child(div().opacity(0.5).child("·"))
                .child(div().child(page.label())),
        )
        .child(
            h_flex()
                .id("status-bar-refresh-toggle")
                .test_support()
                .aria_label(refresh_text.clone())
                .items_center()
                .gap(px(6.))
                .px_2()
                .py(px(2.))
                .rounded_sm()
                .cursor_pointer()
                .hover(|style| style.bg(cx.theme().secondary_hover))
                .on_click(move |_, window, cx| on_cycle_refresh(window, cx))
                .child(div().size(px(6.)).rounded_full().bg(refresh_dot_color))
                .child(div().text_color(cx.theme().foreground).child(refresh_text)),
        )
}
