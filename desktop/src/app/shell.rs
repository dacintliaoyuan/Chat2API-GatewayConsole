//! Custom title bar and the two-group, six-page sidebar.

use std::rc::Rc;

use gpui_kit::base::StyledExt as _;
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::{
    button::{Button, ButtonVariants as _},
    IconName, Selectable as _, TitleBar,
};
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::TestSupportExt as _;
use gpui_kit::{div, px, App, Hsla, IntoElement, ParentElement, Pixels, RenderOnce, Styled, Window};

use crate::app::pages::{NavGroup, Page};

pub const SIDEBAR_EXPANDED_WIDTH: Pixels = px(196.);
pub const SIDEBAR_ICON_WIDTH: Pixels = px(84.);
pub const SIDEBAR_COLLAPSE_WIDTH: Pixels = px(800.);

/// A saved rail preference only expands when the window has room.
pub fn effective_collapsed(preference: bool, window_width: Pixels) -> bool {
    preference || window_width < SIDEBAR_COLLAPSE_WIDTH
}

pub fn sidebar_width(collapsed: bool) -> Pixels {
    if collapsed {
        SIDEBAR_ICON_WIDTH
    } else {
        SIDEBAR_EXPANDED_WIDTH
    }
}

/// The custom title bar: app name and the rail toggle before the native
/// minimize/maximize/close controls.
pub fn render_title_bar(
    collapsed: bool,
    surface: Hsla,
    on_toggle: impl Fn(&mut Window, &mut App) + 'static,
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
            .child(div().text_sm().font_semibold().child("AI 网关控制台"))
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
    on_select: Option<Rc<dyn Fn(Page, &mut Window, &mut App)>>,
}

impl Sidebar {
    pub fn new(page: Page, collapsed: bool, surface: Hsla) -> Self {
        Self {
            page,
            collapsed,
            surface,
            on_select: None,
        }
    }

    pub fn on_select(mut self, on_select: impl Fn(Page, &mut Window, &mut App) + 'static) -> Self {
        self.on_select = Some(Rc::new(on_select));
        self
    }
}

fn nav_button(
    page: Page,
    selected: bool,
    collapsed: bool,
    on_select: Option<Rc<dyn Fn(Page, &mut Window, &mut App)>>,
) -> impl IntoElement {
    let handler = on_select.clone();
    Button::new(format!("nav-{}", page.key()))
        .ghost()
        .selected(selected)
        .icon(page.icon())
        .when(!collapsed, |button| button.label(page.label()))
        .when(collapsed, |button| button.tooltip(page.label()))
        .justify_start()
        .w_full()
        .on_click(move |_, window, cx| {
            if let Some(handler) = handler.as_ref() {
                handler(page, window, cx);
            }
        })
}

fn nav_group(
    group: NavGroup,
    page: Page,
    collapsed: bool,
    on_select: Option<Rc<dyn Fn(Page, &mut Window, &mut App)>>,
) -> impl IntoElement {
    let mut rows = v_flex().w_full().gap(px(2.));
    for item in Page::ALL.into_iter().filter(|item| item.group() == group) {
        rows = rows.child(nav_button(item, item == page, collapsed, on_select.clone()));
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
            .p(px(8.))
            .bg(self.surface)
            .border_r_1()
            .border_color(cx.theme().sidebar_border)
            .child(nav_group(
                NavGroup::Observe,
                self.page,
                self.collapsed,
                on_select.clone(),
            ))
            // The groups have no title; the gap is the only separator.
            .child(div().h(px(12.)).flex_shrink_0())
            .child(nav_group(
                NavGroup::Configure,
                self.page,
                self.collapsed,
                on_select,
            ))
    }
}
