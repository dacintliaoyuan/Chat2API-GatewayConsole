//! A right-side detail drawer: a dimming overlay plus a scrollable panel.
//!
//! The page renders it as the last child of its relative root, so it covers the
//! page content without remounting the request table underneath.

use std::rc::Rc;

use gpui_kit::base::StyledExt as _;
use gpui_kit::component::h_flex;
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::v_flex;
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::IconName;
use gpui_kit::prelude::*;
use gpui_kit::TestSupportExt as _;
use gpui_kit::{
    div, px, relative, AnyElement, App, ClickEvent, IntoElement, ParentElement, RenderOnce,
    ScrollHandle, SharedString, Styled, Window,
};

#[derive(IntoElement)]
pub struct Drawer {
    scroll: ScrollHandle,
    opened: Option<std::time::Instant>,
    exit: Option<std::time::Instant>,
    id: SharedString,
    title: SharedString,
    on_close: Rc<dyn Fn(&ClickEvent, &mut Window, &mut App)>,
    children: Vec<AnyElement>,
}

impl Drawer {
    pub(crate) const EXIT_MS: u64 = 200;

    // The exit timer, rendering and hit testing must share the executor clock.
    pub(crate) fn exit_progress(start: std::time::Instant, window: &mut Window, cx: &App) -> f32 {
        let elapsed = cx
            .background_executor()
            .now()
            .saturating_duration_since(start);
        crate::app::theme::elapsed_progress(elapsed, Self::EXIT_MS, window, cx)
    }

    pub fn opened(mut self, at: std::time::Instant, exit: Option<std::time::Instant>) -> Self {
        self.opened = Some(at);
        self.exit = exit;
        self
    }
    pub fn new(
        id: impl Into<SharedString>,
        title: impl Into<SharedString>,
        scroll: &ScrollHandle,
    ) -> Self {
        Self {
            scroll: scroll.clone(),
            opened: None,
            exit: None,
            id: id.into(),
            title: title.into(),
            on_close: Rc::new(|_, _, _| {}),
            children: Vec::new(),
        }
    }

    pub fn on_close(
        mut self,
        on_close: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_close = Rc::new(on_close);
        self
    }
}

impl ParentElement for Drawer {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.children.extend(elements);
    }
}

impl RenderOnce for Drawer {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let t = if let Some(start) = self.exit {
            1. - Self::exit_progress(start, _window, cx)
        } else {
            crate::app::theme::progress(self.opened, 200, _window, cx)
        };
        let on_overlay_close = self.on_close.clone();
        let on_button_close = self.on_close.clone();
        let close_id = format!("{}-close", self.id);
        div()
            .id(self.id.clone())
            .test_support()
            .absolute()
            .inset_0()
            .flex()
            .justify_end()
            .child(
                div()
                    .id(format!("{}-overlay", self.id))
                    .test_support()
                    .absolute()
                    .inset_0()
                    .bg(gpui_kit::black().opacity(0.28 * t))
                    .when(self.exit.is_none(), |s| {
                        // Block hit testing before the underlying table can select a row.
                        // Once dismissed, the next click belongs to the page.
                        s.occlude().on_click(move |event, window, cx| {
                            cx.stop_propagation();
                            on_overlay_close(event, window, cx);
                        })
                    }),
            )
            .child(
                v_flex()
                    .relative()
                    .opacity(t)
                    .when(self.exit.is_none(), |s| s.occlude())
                    .h_full()
                    // Keep the close button anchored at the right edge while
                    // the leading edge of the drawer slides into view.
                    .w(px(382. + 48. * t))
                    .max_w(relative(0.92))
                    .bg(cx.theme().tokens.background)
                    .border_l_1()
                    .border_color(cx.theme().border)
                    .shadow_xl()
                    .child(
                        h_flex()
                            .justify_between()
                            .items_center()
                            .px_4()
                            .py_3()
                            .border_b_1()
                            .border_color(cx.theme().border)
                            .child(div().font_semibold().child(self.title))
                            .child(
                                super::icon_button(close_id, IconName::Close, "关闭详情").on_click(
                                    move |event, window, cx| on_button_close(event, window, cx),
                                ),
                            ),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_h_0()
                            .w_full()
                            .relative()
                            .child(
                                div()
                                    .id(format!("{}-scroll", self.id))
                                    .size_full()
                                    .overflow_y_scroll()
                                    .track_scroll(&self.scroll)
                                    .child(div().p_4().children(self.children)),
                            )
                            .vertical_scrollbar(&self.scroll),
                    ),
            )
    }
}
