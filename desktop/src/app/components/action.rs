//! Compact actions keep one name for the pointer, keyboard and screen reader.
use gpui_kit::component::{
    button::{Button, ButtonVariants as _},
    ActiveTheme as _, Icon,
};
use gpui_kit::prelude::*;
use gpui_kit::{
    anchored, deferred, div, point, px, App, ClickEvent, IntoElement, ParentElement, RenderOnce,
    SharedString, Styled, TestSupportExt as _, Window,
};

#[derive(IntoElement)]
pub(crate) struct IconButton {
    id: SharedString,
    name: SharedString,
    button: Button,
}

pub(crate) fn icon_button(
    id: impl Into<SharedString>,
    icon: impl Into<Icon>,
    name: impl Into<SharedString>,
) -> IconButton {
    let id = id.into();
    let name = name.into();
    let button = Button::new(id.clone())
        .compact()
        .ghost()
        .icon(icon.into())
        .accessibility_label(name.clone())
        .tooltip(name.clone());
    IconButton { id, name, button }
}

impl IconButton {
    pub(crate) fn on_click(
        mut self,
        handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.button = self.button.on_click(handler);
        self
    }
}

impl RenderOnce for IconButton {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let focus = window
            .use_keyed_state(self.id.clone(), cx, |_, cx| cx.focus_handle())
            .read(cx)
            .clone();
        let keyboard = focus.is_focused(window) && window.last_input_was_keyboard();
        // GPUI's managed tooltip listens to hover only. Keep the keyboard hint
        // out of layout, including when the trigger lives inside an input.
        div()
            .flex_none()
            .relative()
            .child(
                self.button
                    .track_focus(&focus)
                    .when(keyboard, |b| b.bg(cx.theme().muted)),
            )
            .when(keyboard, |row| {
                let hint = div()
                    .id(format!("{}-hint", self.id))
                    .test_support()
                    .aria_label(self.name.clone())
                    .text_xs()
                    .text_color(cx.theme().popover_foreground)
                    .bg(cx.theme().popover)
                    .border_1()
                    .border_color(cx.theme().border)
                    .px_2()
                    .py_1()
                    .rounded_md()
                    .max_w(px(280.))
                    .child(self.name);
                row.child(
                    deferred(
                        anchored()
                            .snap_to_window_with_margin(px(6.))
                            .offset(point(px(0.), window.rem_size() * 2.25))
                            .child(hint),
                    )
                    .with_priority(3),
                )
            })
    }
}
