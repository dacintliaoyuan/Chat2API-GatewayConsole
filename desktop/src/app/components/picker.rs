//! A compact single-choice popover. Use the whole control as its trigger.
use gpui_kit::base::Selectable as _;
use gpui_kit::component::{
    button::{Button, ButtonVariants as _},
    popover::Popover,
    v_flex, Sizable as _,
};
use gpui_kit::prelude::*;
use gpui_kit::{px, App, IntoElement, ParentElement, Styled, Window};
use std::rc::Rc;

pub(crate) fn picker<T: Clone + PartialEq + 'static>(
    id: &'static str,
    title: &'static str,
    value: T,
    choices: impl IntoIterator<Item = (T, String, String)>,
    change: impl Fn(&T, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let choices: Vec<_> = choices.into_iter().collect();
    let selected = choices
        .iter()
        .find(|(key, _, _)| *key == value)
        .map(|(_, text, _)| text.as_str())
        .unwrap_or(title);
    let change = Rc::new(change);
    Popover::new(format!("{id}-popover"))
        .p_1()
        .trigger(
            Button::new(format!("{id}-menu"))
                .small()
                .compact()
                .max_w(px(230.))
                .label(selected.to_owned())
                .dropdown_caret(true)
                .accessibility_label(format!("{title}，{selected}")),
        )
        .content(move |_, window, cx| {
            let mut body = v_flex()
                .id(format!("{id}-options"))
                .overflow_y_scroll()
                .min_w(px(120.))
                .max_w(px(300.))
                .max_h(window.viewport_size().height * 0.66);
            for (key, text, suffix) in &choices {
                let active = *key == value;
                let chosen = key.clone();
                let change = change.clone();
                body = body.child(
                    Button::new(format!("{id}-{suffix}"))
                        .ghost()
                        .small()
                        .w_full()
                        .label(text.clone())
                        .tooltip(text.clone())
                        .selected(active)
                        .on_click(cx.listener(move |popup, _, window, cx| {
                            popup.dismiss(window, cx);
                            if !active {
                                change(&chosen, window, cx);
                            }
                        })),
                );
            }
            body
        })
}
