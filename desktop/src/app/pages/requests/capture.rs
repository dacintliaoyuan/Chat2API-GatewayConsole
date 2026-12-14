//! 正文只在本人展开后读取。不把它拼入 RequestRow、日志或诊断报告。
use super::*;
use crate::capture::{CaptureClient, CaptureRecord};

#[derive(Default)]
pub(super) enum Detail {
    #[default]
    Hidden,
    Loading(Arc<()>),
    Deleting(Arc<()>),
    Message(String),
    Visible {
        text: String,
        pages: Vec<usize>,
        index: usize,
        complete: bool,
        confirm: bool,
    },
}

impl Detail {
    fn opened(record: CaptureRecord) -> Self {
        let complete =
            record.state == "complete" && !record.request_truncated && !record.response_truncated;
        let text = format!(
            "请求\n{}\n\n回答\n{}",
            record.request_body, record.response_body
        );
        // 单次只排版当前页，按字符边界切分，后续页仍可逐页读完。
        let mut pages: Vec<_> = text.char_indices().step_by(2048).map(|(i, _)| i).collect();
        pages.push(text.len());
        Self::Visible {
            text,
            pages,
            index: 0,
            complete,
            confirm: false,
        }
    }
}

impl RequestsPage {
    fn load_capture(&mut self, delete: bool, cx: &mut Context<Self>) {
        let Some(detail) = self.detail.as_mut() else {
            return;
        };
        if delete && !matches!(detail.captured, Detail::Visible { confirm: true, .. }) {
            return;
        }
        if matches!(detail.captured, Detail::Loading(_) | Detail::Deleting(_)) {
            return;
        }
        let read = detail.read.clone();
        let Some(id) = read.row.request_id.clone() else {
            return;
        };
        let services = self.services.clone();
        let base = services.base_url();
        let operation = Arc::new(());
        detail.captured = if delete {
            Detail::Deleting(operation.clone())
        } else {
            Detail::Loading(operation.clone())
        };
        cx.notify();
        cx.spawn(async move |this, cx| {
            let url = base.clone();
            let outcome: Result<Detail, String> = cx
                .background_spawn(async move {
                    let client = CaptureClient::new(url, services.control_token()?);
                    if delete {
                        let deleted = client.delete_request(&id)?;
                        Ok(Detail::Message(
                            if deleted {
                                "本条正文已删除"
                            } else {
                                "本条正文已不存在"
                            }
                            .into(),
                        ))
                    } else {
                        let record = client.read_request(&id)?;
                        if record.id != id {
                            return Err("正文与请求不匹配，无法显示".into());
                        }
                        Ok(Detail::opened(record))
                    }
                })
                .await;
            let _ = this.update(cx, |page, cx| {
                if !page.sources.nav.accepts_detail(&read) {
                    return;
                }
                let Some(detail) = page.detail.as_mut() else {
                    return;
                };
                if !Arc::ptr_eq(&read, &detail.read)
                    || !matches!(&detail.captured, Detail::Loading(current) | Detail::Deleting(current) if Arc::ptr_eq(current, &operation))
                {
                    return;
                }
                detail.captured = if page.services.base_url() != base {
                    Detail::Message("本机端口已切换，请重新读取".into())
                } else {
                    outcome.unwrap_or_else(Detail::Message)
                };
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn hide_capture(&mut self, cx: &mut Context<Self>) {
        if let Some(detail) = self.detail.as_mut() {
            if !matches!(detail.captured, Detail::Hidden) {
                detail.captured = Detail::Hidden;
                cx.notify();
            }
        }
        if let Some((_, detail)) = self.leaving.as_mut() {
            detail.captured = Detail::Hidden;
        }
    }

    fn confirm_capture_deletion(&mut self, show: bool, cx: &mut Context<Self>) {
        if let Some(Detail::Visible { confirm, .. }) = self.detail.as_mut().map(|d| &mut d.captured)
        {
            *confirm = show;
            cx.notify();
        }
    }

    fn change_body_page(&mut self, next: bool, cx: &mut Context<Self>) {
        if let Some(Detail::Visible { pages, index, .. }) =
            self.detail.as_mut().map(|d| &mut d.captured)
        {
            *index = if next {
                (*index + 1).min(pages.len() - 2)
            } else {
                index.saturating_sub(1)
            };
            cx.notify();
        }
    }

    pub(super) fn capture_section(
        &self,
        detail: &DetailState,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let id = detail.read.row.request_id.as_deref()?;
        if id.len() != 32 || !id.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        let mut group = v_flex()
            .gap_2()
            .w_full()
            .min_w_0()
            .my_3()
            .py_2()
            .border_t_1()
            .border_color(cx.theme().border);
        match &detail.captured {
            Detail::Hidden | Detail::Message(_) => {
                group = group.child(
                    Button::new("request-show-body")
                        .compact()
                        .label("查看临时记录的正文")
                        .on_click(cx.listener(|p, _, _, cx| p.load_capture(false, cx))),
                );
                if let Detail::Message(text) = &detail.captured {
                    group = group.child(
                        div()
                            .id("request-body-message")
                            .test_support()
                            .aria_label(text.clone())
                            .text_xs()
                            .text_color(cx.theme().muted_foreground)
                            .child(text.clone()),
                    );
                }
            }
            Detail::Loading(_) => group = group.child("正在读取正文…"),
            Detail::Deleting(_) => group = group.child("正在删除正文…"),
            Detail::Visible {
                text,
                pages,
                index,
                complete,
                confirm,
            } => {
                let part = text[pages[*index]..pages[*index + 1]].to_string();
                let status = if *complete {
                    "临时正文"
                } else {
                    "正文不完整 · 已截断或中断"
                };
                group = group.child(
                    h_flex()
                        .flex_wrap()
                        .gap_2()
                        .items_center()
                        .child(
                            div()
                                .id("request-body-state")
                                .test_support()
                                .aria_label(status)
                                .text_sm()
                                .text_color(if *complete {
                                    cx.theme().foreground
                                } else {
                                    cx.theme().warning
                                })
                                .child(status),
                        )
                        .child(
                            crate::app::components::icon_button(
                                "request-hide-body",
                                gpui_kit::component::IconName::ChevronUp,
                                "收起临时正文",
                            )
                            .on_click(cx.listener(|p, _, _, cx| p.hide_capture(cx))),
                        )
                        .when(!*confirm, |row| {
                            row.child(
                                Button::new("request-delete-body")
                                    .compact()
                                    .label("删除正文")
                                    .on_click(cx.listener(|p, _, _, cx| {
                                        p.confirm_capture_deletion(true, cx)
                                    })),
                            )
                        }),
                );
                if *confirm {
                    group = group
                        .child(div().text_sm().child(
                            "仅删除本条请求和回答的正文，保留用量和请求记录。此操作无法撤销。",
                        ))
                        .child(
                            h_flex()
                                .gap_2()
                                .flex_wrap()
                                .child(
                                    Button::new("request-cancel-delete")
                                        .compact()
                                        .label("取消")
                                        .on_click(cx.listener(|p, _, _, cx| {
                                            p.confirm_capture_deletion(false, cx)
                                        })),
                                )
                                .child(
                                    Button::new("request-confirm-delete")
                                        .compact()
                                        .danger()
                                        .label("确认删除")
                                        .on_click(
                                            cx.listener(|p, _, _, cx| p.load_capture(true, cx)),
                                        ),
                                ),
                        );
                }
                if pages.len() > 2 {
                    group = group.child(
                        h_flex()
                            .gap_2()
                            .flex_wrap()
                            .items_center()
                            .child(
                                Button::new("request-body-prev")
                                    .compact()
                                    .label("上一页")
                                    .disabled(*index == 0)
                                    .on_click(
                                        cx.listener(|p, _, _, cx| p.change_body_page(false, cx)),
                                    ),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .font_family(cx.theme().mono_font_family.clone())
                                    .child(format!("{} / {}", index + 1, pages.len() - 1)),
                            )
                            .child(
                                Button::new("request-body-next")
                                    .compact()
                                    .label("下一页")
                                    .disabled(*index + 2 >= pages.len())
                                    .on_click(
                                        cx.listener(|p, _, _, cx| p.change_body_page(true, cx)),
                                    ),
                            ),
                    );
                }
                group = group.child(
                    div()
                        .id("request-body-text")
                        .test_support()
                        .aria_label(part.clone())
                        .w_full()
                        .min_w_0()
                        .bg(cx.theme().secondary)
                        .p_2()
                        .rounded_md()
                        .font_family(cx.theme().mono_font_family.clone())
                        .text_sm()
                        .child(part),
                );
            }
        }
        Some(group.into_any_element())
    }
}
