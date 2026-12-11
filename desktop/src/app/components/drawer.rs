//! A right-side detail drawer: a dimming overlay plus a scrollable panel.
//!
//! The page renders it as the last child of its relative root, so it covers the
//! page content without remounting the request table underneath.

use std::rc::Rc;

use gpui_kit::base::StyledExt as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::h_flex;
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::v_flex;
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::IconName;
use gpui_kit::component::Sizable as _;
use gpui_kit::prelude::*;
use gpui_kit::TestSupportExt as _;
use gpui_kit::{
    div, px, relative, AnyElement, App, ClickEvent, IntoElement, ParentElement, RenderOnce,
    SharedString, Styled, Window,
};

#[derive(IntoElement)]
pub struct Drawer {
    id: SharedString,
    title: SharedString,
    on_close: Rc<dyn Fn(&ClickEvent, &mut Window, &mut App)>,
    children: Vec<AnyElement>,
}

impl Drawer {
    pub fn new(id: impl Into<SharedString>, title: impl Into<SharedString>) -> Self {
        Self {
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
                    .bg(gpui_kit::black().opacity(0.28))
                    .on_click(move |event, window, cx| on_overlay_close(event, window, cx)),
            )
            .child(
                v_flex()
                    .relative()
                    .occlude()
                    .h_full()
                    .w(px(430.))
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
                                Button::new(close_id)
                                    .ghost()
                                    .small()
                                    .icon(IconName::Close)
                                    .accessibility_label("关闭详情")
                                    .on_click(move |event, window, cx| {
                                        on_button_close(event, window, cx)
                                    }),
                            ),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_h_0()
                            .w_full()
                            .overflow_y_scrollbar()
                            .p_4()
                            .children(self.children),
                    ),
            )
    }
}
