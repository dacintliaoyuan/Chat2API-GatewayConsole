//! Custom title bar, Argus-inspired left-aligned two-group sidebar, and the
//! 28px bottom global status bar.

pub(super) mod indicator;
pub(super) mod resize;

use std::rc::Rc;
use std::time::Instant;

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

/// Duration of one uninterrupted rail transition.
pub(crate) const RAIL_TRANSITION_MS: u64 = 180;

fn expansion_ratio(expanded: bool) -> f32 {
    if expanded {
        1.
    } else {
        0.
    }
}

/// Interpolates the rail expansion ratio (0 = icon rail, 1 = expanded).
pub(crate) fn interpolate_rail(from: f32, to: f32, eased: f32) -> f32 {
    from + (to - from) * eased.clamp(0., 1.)
}

/// Renders the rail between the icon and expanded widths.
pub(crate) fn rail_width_at(icon: Pixels, expanded: Pixels, ratio: f32) -> Pixels {
    icon + (expanded - icon) * ratio.clamp(0., 1.)
}

/// Tracks the expansion ratio across interrupted rail transitions.
#[derive(Debug, Clone, Copy)]
pub(crate) struct RailMotion {
    shown: f32,
    from: f32,
    to: f32,
    started: Option<Instant>,
}

impl RailMotion {
    /// Initial ratio follows the saved preference.
    pub(crate) fn new(expanded: bool) -> Self {
        let ratio = expansion_ratio(expanded);
        Self {
            shown: ratio,
            from: ratio,
            to: ratio,
            started: None,
        }
    }

    pub(crate) fn is_animating(&self) -> bool {
        self.started.is_some()
    }

    pub(crate) fn started(&self) -> Option<Instant> {
        self.started
    }

    /// Starts a transition from the last rendered ratio toward `expanded`.
    pub(crate) fn begin(&mut self, expanded: bool, now: Instant) {
        let target = expansion_ratio(expanded);
        if (self.shown - target).abs() <= f32::EPSILON {
            self.cancel(expanded);
            return;
        }
        self.from = self.shown;
        self.to = target;
        self.started = Some(now);
    }

    /// Cancels any transition and shows the effective state immediately.
    pub(crate) fn cancel(&mut self, expanded: bool) {
        let ratio = expansion_ratio(expanded);
        self.shown = ratio;
        self.from = ratio;
        self.to = ratio;
        self.started = None;
    }

    /// Applies one frame's eased progress from `theme::progress`.
    pub(crate) fn frame(&mut self, expanded: bool, eased: Option<f32>) -> f32 {
        let target = expansion_ratio(expanded);
        let Some(eased) = eased else {
            self.cancel(expanded);
            return self.shown;
        };
        if self.started.is_none() || self.to != target {
            self.cancel(expanded);
            return self.shown;
        }
        if eased >= 1. {
            self.cancel(expanded);
            return self.shown;
        }
        self.shown = interpolate_rail(self.from, self.to, eased);
        self.shown
    }
}

fn title_bar_brand() -> &'static str {
    "UM2API"
}

/// Keep navigation in the sidebar and reserve the caption for dragging.
pub fn render_title_bar(
    surface: Hsla,
    maximized: bool,
    on_close: impl Fn(&mut Window, &mut App) + Clone + 'static,
    cx: &App,
) -> impl IntoElement {
    let title = TitleBar::new()
        .window_controls(!cfg!(windows))
        .bg(surface)
        .child(
            h_flex()
                .id("title-bar-app")
                .aria_label(title_bar_brand())
                .test_support()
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
                        .child(title_bar_brand()),
                ),
        );
    // GPUI chooses the first matching window control. TitleBar registers its
    // entire child region as Drag, so the native caption buttons must be
    // siblings.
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
        let button = h_flex()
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
            .tooltip(move |w, cx| Tooltip::new(label).build(w, cx));
        super::components::inline_action(format!("caption-{id}"), icon, move |glyph| {
            button.child(glyph.size(px(16.)))
        })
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
    expansion: f32,
    expanded: f32,
    account: Option<gpui_kit::AnyElement>,
    toggle: Option<gpui_kit::AnyElement>,
    on_select: Option<Rc<dyn Fn(Page, &mut Window, &mut App)>>,
}

impl Sidebar {
    pub fn new(page: Page, collapsed: bool, surface: Hsla) -> Self {
        Self {
            page,
            collapsed,
            surface,
            account: None,
            toggle: None,
            expansion: if collapsed { 0. } else { 1. },
            expanded: theme::SIDEBAR_EXPANDED_WIDTH,
            on_select: None,
        }
    }

    pub fn expanded_width(mut self, width: f32) -> Self {
        self.expanded = width;
        self
    }

    pub fn expansion(mut self, ratio: f32) -> Self {
        self.expansion = ratio;
        self
    }
    pub fn account(mut self, entry: impl IntoElement) -> Self {
        self.account = Some(entry.into_any_element());
        self
    }

    pub fn on_toggle(mut self, on_toggle: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        let label = if self.collapsed {
            "展开侧栏"
        } else {
            "收起侧栏"
        };
        self.toggle = Some(
            h_flex()
                .w_full()
                .min_h(px(36.))
                .flex_shrink_0()
                .when(self.collapsed, |row| row.justify_center())
                // Align the button with the nav icon after the marker and gap.
                .when(!self.collapsed, |row| row.pl(px(10.5)))
                .child(
                    h_flex().w(px(36.)).flex_shrink_0().justify_center().child(
                        super::components::icon_button(
                            "sidebar-toggle",
                            gpui_kit::assets::IconName::Menu,
                            label,
                        )
                        .on_click(move |_, window, cx| on_toggle(window, cx)),
                    ),
                )
                .into_any_element(),
        );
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
    marker: &indicator::Indicator,
    row_height: Pixels,
    collapsed: bool,
    reveal: f32,
    on_select: Option<Rc<dyn Fn(Page, &mut Window, &mut App)>>,
    cx: &App,
) -> impl IntoElement {
    let handler = on_select.clone();
    let label = page.label();
    let selected_bg = theme::nav_selected_surface(cx.theme());
    let (hover_bg, pressed) = theme::nav_interaction_surfaces(cx.theme(), selected);
    let indicator = theme::nav_indicator_color(cx.theme());
    let text_color = if selected {
        cx.theme().foreground
    } else {
        cx.theme().muted_foreground
    };
    let ink = cx.theme().foreground;

    let row = h_flex()
        .id(format!("nav-{}", page.key()))
        .test_support()
        .aria_label(label)
        .w_full()
        .h(row_height)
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
                .h(px(16.))
                .flex_shrink_0()
                .when(selected, |slot| slot.child(marker.slot(indicator))),
        );
    super::components::inline_action(format!("nav-{}", page.key()), page.icon(), move |icon| {
        row.child(icon.size(px(17.)).flex_shrink_0())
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
    })
}

fn nav_group(
    group: NavGroup,
    marker: &indicator::Indicator,
    row_height: Pixels,
    page: Page,
    collapsed: bool,
    reveal: f32,
    on_select: Option<Rc<dyn Fn(Page, &mut Window, &mut App)>>,
    cx: &App,
) -> impl IntoElement {
    let mut rows = v_flex().w_full().flex_shrink_0().gap(px(2.));
    for item in Page::ALL.into_iter().filter(|item| item.group() == group) {
        rows = rows.child(nav_item(
            item,
            item == page,
            marker,
            row_height,
            collapsed,
            reveal,
            on_select.clone(),
            cx,
        ));
    }
    rows
}

impl RenderOnce for Sidebar {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let marker = indicator::Indicator::default();
        let short = window.viewport_size().height < px(500.);
        let row_height = px(if short { 34. } else { 36. });
        let expansion = self.expansion.clamp(0., 1.);
        let width = rail_width_at(sidebar_width(true), px(self.expanded), expansion);
        let on_select = self.on_select.clone();
        // Delay labels until the expanding rail can fit them.
        let reveal = ((expansion - 0.35) / 0.65).clamp(0., 1.);
        v_flex()
            .id("console-sidebar")
            .relative()
            .test_support()
            .aria_label("侧栏导航")
            .w(width)
            .overflow_x_hidden()
            // A login or recovery banner can further reduce the available
            // height. Allow scrolling without shrinking the navigation targets.
            .overflow_y_scroll()
            .flex_shrink_0()
            .h_full()
            .when(short, |rail| rail.gap(px(2.)))
            .when(!short, |rail| rail.gap_1())
            .px(px(if self.collapsed { 6. } else { 10. }))
            .py(px(if short { 4. } else { 10. }))
            .bg(self.surface)
            .border_r_1()
            .border_color(cx.theme().sidebar_border)
            .children(self.toggle)
            .child(nav_group(
                NavGroup::Observe,
                &marker,
                row_height,
                self.page,
                self.collapsed,
                reveal,
                on_select.clone(),
                cx,
            ))
            // Use empty space before shrinking the account and status area.
            .child(div().flex_1().min_h(px(if short { 4. } else { 12. })))
            .child(nav_group(
                NavGroup::Configure,
                &marker,
                row_height,
                self.page,
                self.collapsed,
                reveal,
                on_select,
                cx,
            ))
            .child(
                div()
                    .mx_2()
                    .when(short, |line| line.my(px(2.)))
                    .when(!short, |line| line.my_1())
                    .h(px(1.))
                    .flex_shrink_0()
                    .bg(cx.theme().sidebar_border),
            )
            .children(self.account)
            .child(marker.overlay("sidebar-marker", self.page, window, cx))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    fn close(actual: f32, expected: f32) {
        assert!(
            (actual - expected).abs() < 1e-5,
            "expected {expected}, got {actual}"
        );
    }

    #[test]
    fn rail_motion_starts_from_the_saved_preference() {
        let expanded = RailMotion::new(true);
        close(expanded.shown, 1.);
        assert!(!expanded.is_animating());

        let collapsed = RailMotion::new(false);
        close(collapsed.shown, 0.);
        assert!(!collapsed.is_animating());
    }

    #[test]
    fn rail_motion_reverses_from_the_last_rendered_ratio() {
        let now = Instant::now();
        let mut motion = RailMotion::new(true);
        motion.begin(false, now);
        assert!(motion.is_animating());
        close(motion.frame(false, Some(0.5)), 0.5);

        motion.begin(true, now + Duration::from_millis(90));
        assert!(motion.is_animating());
        close(motion.frame(true, Some(0.)), 0.5);
        close(motion.frame(true, Some(0.5)), 0.75);
        close(motion.frame(true, Some(1.)), 1.);
        assert!(!motion.is_animating(), "完成后应清除过渡");
    }

    #[test]
    fn rail_motion_rapid_double_click_cancels_without_replaying() {
        let now = Instant::now();
        let mut motion = RailMotion::new(true);
        motion.begin(false, now);
        motion.begin(true, now + Duration::from_millis(1));
        assert!(!motion.is_animating());
        close(motion.frame(true, Some(0.)), 1.);
    }

    #[test]
    fn rail_motion_cancel_snaps_and_never_resumes() {
        let now = Instant::now();
        let mut motion = RailMotion::new(true);
        motion.begin(false, now);
        close(motion.frame(false, Some(0.25)), 0.75);

        motion.cancel(true);
        assert!(!motion.is_animating());
        close(motion.shown, 1.);
        close(motion.frame(true, Some(0.)), 1.);
        assert!(!motion.is_animating(), "取消后的下一帧不能续播旧动画");
    }

    #[test]
    fn rail_motion_completion_clears_the_transition() {
        let now = Instant::now();
        let mut motion = RailMotion::new(true);
        motion.begin(false, now);
        assert!(motion.is_animating());
        close(motion.frame(false, Some(1.)), 0.);
        assert!(!motion.is_animating());
        close(motion.shown, 0.);
    }

    #[test]
    fn rail_width_interpolates_between_the_two_endpoints() {
        assert_eq!(rail_width_at(px(56.), px(180.), 0.), px(56.));
        assert_eq!(rail_width_at(px(56.), px(180.), 1.), px(180.));
        assert_eq!(rail_width_at(px(56.), px(180.), 0.5), px(118.));
        assert_eq!(rail_width_at(px(56.), px(240.), 0.5), px(148.));
    }

    struct TitleBarFixture;

    impl Render for TitleBarFixture {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            render_title_bar(gpui_kit::transparent_black(), false, |_, _| {}, cx)
        }
    }

    #[gpui_kit::test]
    fn title_bar_uses_um2api_brand_for_visible_text_and_accessibility(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        use gpui_kit::base::Root;
        use gpui_kit::test::TestWindowExt as _;
        use gpui_kit::{size, AppContext, VisualTestContext};

        assert_eq!(title_bar_brand(), "UM2API");
        cx.update(gpui_kit::init);
        let handle = cx.open_window(size(px(640.), px(120.)), |window, cx| {
            Root::new(cx.new(|_| TitleBarFixture), window, cx)
        });
        let mut window = VisualTestContext::from_window(handle.into(), cx);
        window.update(|window, cx| {
            window.render_frame(cx);
            assert_eq!(window.find("title-bar-app").label(), Some("UM2API"));
        });
    }
}
