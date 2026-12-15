//! Custom title bar, Argus-inspired left-aligned two-group sidebar, and the
//! 28px bottom global status bar.

use std::rc::Rc;

use gpui_kit::base::StyledExt as _;
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::component::{tooltip::Tooltip, Icon, IconName, TitleBar};
use gpui_kit::prelude::*;
use gpui_kit::TestSupportExt as _;
use gpui_kit::{
    div, px, App, Hsla, IntoElement, ParentElement, Pixels, RenderOnce, Styled, Window,
};

use crate::app::pages::{NavGroup, Page};
use crate::app::theme;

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
    forced: bool,
    surface: Hsla,
    maximized: bool,
    on_toggle: impl Fn(&mut Window, &mut App) + 'static,
    on_close: impl Fn(&mut Window, &mut App) + Clone + 'static,
    cx: &App,
) -> impl IntoElement {
    let label = if collapsed {
        "展开侧栏"
    } else {
        "收起侧栏"
    };
    let title = TitleBar::new()
        .window_controls(!cfg!(windows))
        .bg(surface)
        .child(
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
                .when(!forced, |row| {
                    row.child(
                        div().occlude().child(
                            super::components::icon_button(
                                "sidebar-toggle",
                                if collapsed {
                                    IconName::PanelLeftOpen
                                } else {
                                    IconName::PanelLeftClose
                                },
                                label,
                            )
                            .on_click(move |_, window, cx| on_toggle(window, cx)),
                        ),
                    )
                }),
        );
    // GPUI chooses the first matching window control. TitleBar registers its
    // entire child region as Drag, so the native caption buttons must be
    // siblings. Mask just the toggle's bounds from the drag hit test above.
    h_flex()
        .id("shell-title-bar")
        .test_support()
        .flex_shrink_0()
        .w_full()
        .h(gpui_kit::component::TITLE_BAR_HEIGHT)
        .bg(surface)
        .child(div().flex_1().min_w_0().child(title))
        .when(cfg!(windows), |bar| {
            bar.child(window_buttons(maximized, on_close, cx))
        })
}

// Keep native hit testing (including Windows snap layouts) while giving the
// close affordance the actual action name. TitleBar has no tooltip override.
fn window_buttons(
    maximized: bool,
    on_close: impl Fn(&mut Window, &mut App) + Clone + 'static,
    cx: &App,
) -> impl IntoElement {
    use gpui_kit::WindowControlArea;
    let max = if maximized {
        ("restore", "还原", IconName::WindowRestore)
    } else {
        ("maximize", "最大化", IconName::WindowMaximize)
    };
    let buttons = [
        (
            "minimize",
            "最小化",
            IconName::WindowMinimize,
            WindowControlArea::Min,
        ),
        (max.0, max.1, max.2, WindowControlArea::Max),
        (
            "close",
            "关闭到系统托盘",
            IconName::WindowClose,
            WindowControlArea::Close,
        ),
    ];
    let buttons = buttons.into_iter().map(|(id, label, icon, area)| {
        let close = id == "close";
        let t = cx.theme();
        let bg = if close {
            t.danger_hover
        } else {
            t.secondary_hover
        };
        let fg = if close {
            t.danger_foreground
        } else {
            t.foreground
        };
        h_flex()
            .id(id)
            .test_support()
            .aria_label(label)
            .h_full()
            .w(px(34.))
            .justify_center()
            .flex_shrink_0()
            .window_control_area(area)
            // Windows can deliver a client click before GPUI's caption hit
            // test updates. Own both halves of the close gesture so a caption
            // click cannot also send WM_CLOSE. Leave snap and minimize native.
            .when(close, |button| {
                let on_close = on_close.clone();
                button
                    .on_mouse_down(gpui_kit::MouseButton::Left, |_, _, cx| {
                        cx.stop_propagation();
                    })
                    .on_click(move |_, window, cx| {
                        cx.stop_propagation();
                        on_close(window, cx);
                    })
            })
            .hover(move |s| s.bg(bg).text_color(fg))
            .tooltip(move |w, cx| Tooltip::new(label).build(w, cx))
            .child(Icon::from(icon).size(px(16.)))
    });
    h_flex()
        .id("window-controls")
        .test_support()
        .border_b_1()
        .border_color(cx.theme().title_bar_border)
        .h_full()
        .flex_shrink_0()
        .children(buttons)
}

#[derive(IntoElement)]
pub struct Sidebar {
    page: Page,
    collapsed: bool,
    surface: Hsla,
    transition: f32,
    expanded: f32,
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
            transition: 1.,
            expanded: theme::SIDEBAR_EXPANDED_WIDTH,
            on_select: None,
        }
    }

    pub fn expanded_width(mut self, width: f32) -> Self {
        self.expanded = width;
        self
    }

    pub fn transition(mut self, t: f32) -> Self {
        self.transition = t;
        self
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
    reveal: f32,
    on_select: Option<Rc<dyn Fn(Page, &mut Window, &mut App)>>,
    cx: &App,
) -> impl IntoElement {
    let handler = on_select.clone();
    let label = page.label();
    let selected_bg = theme::nav_selected_surface(cx.theme());
    let pressed = cx
        .theme()
        .primary
        .opacity(if selected { 0.18 } else { 0.10 });
    let indicator = theme::nav_indicator_color(cx.theme());
    let hover_bg = if selected {
        cx.theme().primary.opacity(0.14)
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
        cx.theme().muted_foreground
    };
    let ink = cx.theme().foreground;

    h_flex()
        .id(format!("nav-{}", page.key()))
        .test_support()
        .aria_label(label)
        .w_full()
        .h(px(36.))
        .text_color(text_color)
        .px(px(if collapsed { 2. } else { 8. }))
        .gap(px(if collapsed { 3. } else { 9. }))
        .items_center()
        .when(collapsed, |this| this.justify_center())
        .when(!collapsed, |this| this.justify_start())
        .rounded(px(4.))
        .bg(if selected {
            selected_bg
        } else {
            gpui_kit::transparent_black()
        })
        .cursor_pointer()
        .hover(move |style| style.bg(hover_bg).text_color(ink))
        .active(move |style| style.bg(pressed))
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
                .h(px(18.))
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
                .size(px(17.))
                .text_color(icon_color)
                .flex_shrink_0(),
        )
        // Equal space on either side of the icon in rail mode.
        .when(collapsed, |row| row.child(div().w(px(3.)).flex_shrink_0()))
        .when(!collapsed, |this| {
            this.child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .text_ellipsis()
                    .whitespace_nowrap()
                    .opacity(reveal)
                    .text_sm()
                    .when(selected, |text| text.font_semibold())
                    .child(label),
            )
        })
}

fn nav_group(
    group: NavGroup,
    page: Page,
    collapsed: bool,
    reveal: f32,
    on_select: Option<Rc<dyn Fn(Page, &mut Window, &mut App)>>,
    cx: &App,
) -> impl IntoElement {
    let mut rows = v_flex().w_full().gap(px(2.));
    for item in Page::ALL.into_iter().filter(|item| item.group() == group) {
        rows = rows.child(nav_item(
            item,
            item == page,
            collapsed,
            reveal,
            on_select.clone(),
            cx,
        ));
    }
    rows
}

impl RenderOnce for Sidebar {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let progress = if self.collapsed {
            1. - self.transition
        } else {
            self.transition
        };
        let width = sidebar_width(true) * (1. - progress) + px(self.expanded) * progress;
        let on_select = self.on_select.clone();
        // Delay labels until the expanding rail can fit them.
        let reveal = ((self.transition - 0.35) / 0.65).clamp(0., 1.);
        v_flex()
            .id("console-sidebar")
            .test_support()
            .aria_label("侧栏导航")
            .w(width)
            .overflow_hidden()
            .flex_shrink_0()
            .h_full()
            .gap_1()
            .px(px(if self.collapsed { 6. } else { 10. }))
            .py(px(10.))
            .bg(self.surface)
            .border_r_1()
            .border_color(cx.theme().sidebar_border)
            .child(nav_group(
                NavGroup::Observe,
                self.page,
                self.collapsed,
                reveal,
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
                reveal,
                on_select,
                cx,
            ))
            .child(
                div()
                    .mx_2()
                    .my_1()
                    .h(px(1.))
                    .flex_shrink_0()
                    .bg(cx.theme().sidebar_border),
            )
            .children(self.account)
    }
}
