//! A copy button with a short success feedback and a stable accessible label.

use std::time::Duration;

use gpui_kit::component::{
    button::{Button, ButtonVariants as _},
    IconName,
};
use gpui_kit::prelude::*;
use gpui_kit::TestSupportExt as _;
use gpui_kit::{div, Context, IntoElement, ParentElement, Render, SharedString, Task, Window};

use crate::clipboard;

pub struct CopyButton {
    id: SharedString,
    text: SharedString,
    copied: bool,
    reset_task: Option<Task<()>>,
}

impl CopyButton {
    pub fn new(
        id: impl Into<SharedString>,
        text: impl Into<SharedString>,
        _cx: &mut Context<Self>,
    ) -> Self {
        Self {
            id: id.into(),
            text: text.into(),
            copied: false,
            reset_task: None,
        }
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn set_text(&mut self, text: impl Into<SharedString>, cx: &mut Context<Self>) {
        self.text = text.into();
        cx.notify();
    }
}

impl Render for CopyButton {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let copied = self.copied;
        let label = if copied { "已复制" } else { "复制" };
        div()
            .id(self.id.clone())
            .test_support()
            .aria_label(label)
            .child(
                Button::new(format!("{}-button", self.id))
                    .ghost()
                    .compact()
                    .icon(if copied {
                        IconName::Check
                    } else {
                        IconName::Copy
                    })
                    .tooltip(label)
                    .on_click(cx.listener(|this, _, _, cx| {
                        match clipboard::write_in_app(&this.text, cx) {
                            Ok(()) => {
                                this.copied = true;
                                this.reset_task = Some(cx.spawn(async move |this, cx| {
                                    cx.background_executor()
                                        .timer(Duration::from_millis(1500))
                                        .await;
                                    this.update(cx, |this, cx| {
                                        this.copied = false;
                                        cx.notify();
                                    })
                                    .ok();
                                }));
                                cx.notify();
                            }
                            Err(error) => eprintln!("um-desktop: 复制失败：{error}"),
                        }
                    })),
            )
    }
}
