//! A copy button with a short success feedback and a stable accessible label.

use std::time::Duration;

use gpui_kit::component::{ActiveTheme as _, IconName};
use gpui_kit::prelude::*;
use gpui_kit::TestSupportExt as _;
use gpui_kit::{div, Context, IntoElement, ParentElement, Render, SharedString, Task, Window};

use crate::clipboard;

pub struct CopyButton {
    id: SharedString,
    text: SharedString,
    name: SharedString,
    icon: gpui_kit::assets::IconName,
    error: Option<String>,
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
            name: "复制".into(),
            icon: IconName::Copy.into(),
            error: None,
            copied: false,
            reset_task: None,
        }
    }

    pub fn named(mut self, name: impl Into<SharedString>) -> Self {
        self.name = name.into();
        self
    }

    pub(crate) fn diagnostic(mut self, name: &'static str) -> Self {
        self.icon = gpui_kit::assets::IconName::ClipboardCopy;
        self.named(name)
    }

    fn complete(&mut self, result: Result<(), String>, cx: &mut Context<Self>) {
        match result {
            Ok(()) => {
                self.error = None;
                self.copied = true;
                self.reset_task = Some(cx.spawn(async move |button, cx| {
                    cx.background_executor()
                        .timer(Duration::from_millis(1500))
                        .await;
                    button
                        .update(cx, |button, cx| {
                            button.copied = false;
                            cx.notify();
                        })
                        .ok();
                }));
                cx.notify();
            }
            Err(error) => {
                self.copied = false;
                self.reset_task = None;
                self.error = Some(format!("复制失败：{error}"));
                cx.notify();
            }
        }
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn set_text(&mut self, text: impl Into<SharedString>, cx: &mut Context<Self>) {
        let text = text.into();
        if self.text == text {
            return;
        }
        self.text = text;
        self.reset_task = None;
        self.copied = false;
        self.error = None;
        cx.notify();
    }
}

impl Render for CopyButton {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let copied = self.copied;
        let label = if copied {
            SharedString::from("已复制")
        } else {
            self.name.clone()
        };
        div()
            .id(self.id.clone())
            .test_support()
            .aria_label(label.clone())
            .child(
                super::icon_button(
                    format!("{}-button", self.id),
                    if copied {
                        IconName::Check.into()
                    } else {
                        self.icon
                    },
                    label,
                )
                .disabled(self.text.is_empty())
                .on_click(cx.listener(|this, _, _, cx| {
                    this.complete(clipboard::write_in_app(&this.text, cx), cx);
                })),
            )
            .when_some(self.error.clone(), |row, reason| {
                row.child(
                    div()
                        .id(format!("{}-error", self.id))
                        .test_support()
                        .aria_label(reason.clone())
                        .text_xs()
                        .text_color(cx.theme().danger)
                        .child(reason),
                )
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::TestAppContext;

    #[gpui_kit::test]
    fn failure_replaces_the_check_and_changed_content_starts_clean(cx: &mut TestAppContext) {
        let copy = cx.new(|cx| CopyButton::new("sample", "old", cx));
        copy.update(cx, |copy, cx| {
            copy.complete(Ok(()), cx);
            assert!(copy.copied);
            copy.complete(Err("剪贴板被占用".into()), cx);
            assert!(!copy.copied);
            assert_eq!(copy.error.as_deref(), Some("复制失败：剪贴板被占用"));
            copy.set_text("new", cx);
            assert!(copy.error.is_none());
        });
    }
}
