//! 数据与隐私。清理范围在用户看到确认提示时固定，和保留期限分开。
use super::*;
use crate::app::pages::ModelsPage;
use crate::retention::{
    CleanupStatus, RetentionCategory as Category, RetentionConfig, RetentionInventory,
    RetentionStore, SystemDirectoryOpener,
};
use Category::*;

const ROWS: [(Category, &str); 6] = [
    (UsageLedger, "usage"),
    (RequestMetadata, "requests"),
    (ModelTestHistory, "models"),
    (RuntimeLogs, "logs"),
    (LoginRounds, "rounds"),
    (ContentCapture, "bodies"),
];

#[derive(Default)]
pub(super) struct Panel {
    models: Option<gpui_kit::WeakEntity<ModelsPage>>,
    inventory: Option<RetentionInventory>,
    loading: bool,
    manual_refresh: bool,
    inventory_error: Option<String>,
    exporting: Option<usage::ExportCancel>,
    working: bool,
    editor: Option<(Category, Entity<InputState>)>,
    pending: Option<(Category, i64)>,
    feedback: Option<(String, Tone)>,
    active_row: Option<Category>,
    generation: u64,
    observed_startup: bool,
    automatic_error: Option<String>,
}

fn bytes(n: u64) -> String {
    if n < 1024 {
        format!("{n} B")
    } else if n < 1024 * 1024 {
        format!("{:.1} KiB", n as f64 / 1024.)
    } else {
        format!("{:.1} MiB", n as f64 / 1048576.)
    }
}

fn duration(cfg: &RetentionConfig, category: Category) -> Option<u32> {
    match category {
        UsageLedger => cfg.usage_ledger_days,
        RequestMetadata => cfg.request_metadata_days,
        ModelTestHistory => cfg.model_test_history_days,
        RuntimeLogs => cfg.runtime_log_days,
        LoginRounds => cfg.login_round_days,
        ContentCapture => Some(cfg.content_capture_hours),
    }
}

impl SettingsPage {
    pub(crate) fn bind_models(&mut self, models: &Entity<ModelsPage>) {
        self.retention.models = Some(models.downgrade());
    }

    fn testing(&self, cx: &App) -> bool {
        self.retention
            .models
            .as_ref()
            .and_then(|m| m.upgrade())
            .is_some_and(|m| m.read(cx).testing())
    }

    pub(super) fn schedule_retention(&self, cx: &mut Context<Self>) {
        let services = self.services.clone();
        cx.spawn(async move |this, cx| loop {
            // 重新检查到期时间。窗口隐藏时仍需删除过期正文，模型测试运行时保留样本。
            cx.background_executor()
                .timer(Duration::from_secs(15 * 60))
                .await;
            let Ok(testing) = this.update(cx, |page, cx| page.testing(cx)) else {
                break;
            };
            let owned = services.clone();
            let result = cx
                .background_spawn(async move {
                    owned.cleanup_retention_at(
                        chrono::Utc::now().timestamp_millis(),
                        &Category::ALL,
                        testing,
                    )
                })
                .await;
            let _ = this.update(cx, |page, cx| {
                match result {
                    Ok(run) => page.receive_cleanup(run.report, run.generation, cx),
                    Err(error) => {
                        page.retention.automatic_error = Some(format!("到期清理失败：{error}"))
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn observe_cleanup(&mut self, cx: &mut Context<Self>) {
        let generation = self.services.retention_generation();
        if (!self.retention.observed_startup || self.retention.generation != generation)
            && !self.retention.working
        {
            if let Some(report) = self.services.last_retention_report() {
                self.receive_cleanup(report, generation, cx);
                cx.notify();
            }
        }
    }

    fn receive_cleanup(
        &mut self,
        report: crate::retention::CleanupReport,
        generation: u64,
        cx: &mut Context<Self>,
    ) {
        self.retention.observed_startup = true;
        let errors = report
            .items
            .iter()
            .filter(|item| item.status != CleanupStatus::Skipped)
            .filter_map(|i| {
                i.error
                    .as_ref()
                    .map(|reason| format!("{}：{reason}", i.category.label()))
            })
            .collect::<Vec<_>>();
        self.retention.automatic_error = (!errors.is_empty()).then(|| errors.join("。"));
        if generation <= self.retention.generation {
            return;
        }
        self.retention.generation = generation;
        for item in report.items {
            if item.removed_records > 0 || item.removed_bytes > 0 {
                cx.emit(SettingsEvent::RecordsCleared(item.category));
            }
        }
        if self.retention.inventory.is_some() {
            self.refresh_inventory(cx);
        }
    }

    pub(super) fn cancel_purge(&mut self) {
        self.retention.pending = None;
    }

    pub(super) fn refresh_inventory(&mut self, cx: &mut Context<Self>) {
        if self.retention.loading || self.retention.working {
            return;
        }
        self.retention.loading = true;
        let services = self.services.clone();
        let generation = services.retention_generation();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move {
                    services.retention_inventory_at(chrono::Utc::now().timestamp_millis())
                })
                .await;
            let _ = this.update(cx, |page, cx| {
                page.retention.loading = false;
                if page.services.retention_generation() != generation {
                    page.refresh_inventory(cx);
                    return;
                }
                page.retention.manual_refresh = false;
                match result {
                    Ok(summary) => {
                        page.retention.inventory = Some(summary);
                        page.retention.inventory_error = None;
                    }
                    Err(e) => {
                        page.retention.inventory = None;
                        page.retention.inventory_error = Some(format!("无法读取占用：{e}"));
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn edit_duration(&mut self, category: Category, window: &mut Window, cx: &mut Context<Self>) {
        let value = duration(&self.services.config_snapshot().retention, category).unwrap_or(0);
        let field = cx.new(|cx| InputState::new(window, cx).default_value(value.to_string()));
        field.update(cx, |input, cx| input.focus(window, cx));
        self.retention.editor = Some((category, field));
        self.retention.active_row = Some(category);
        self.retention.pending = None;
        self.retention.feedback = None;
        cx.notify();
    }

    fn save_duration(&mut self, cx: &mut Context<Self>) {
        if self.retention.working || self.retention.loading {
            return;
        }
        let Some((category, input)) = &self.retention.editor else {
            return;
        };
        let hours = *category == ContentCapture;
        let value = input.read(cx).value().trim().parse::<u32>();
        let updated = (|| {
            let value = value.map_err(|_| {
                if hours {
                    "请输入 1–720 小时"
                } else {
                    "请输入 0–3650 天，0 表示长期保留"
                }
            })?;
            let mut cfg = self.services.config_snapshot();
            let days = (value > 0).then_some(value);
            match category {
                ContentCapture if !RetentionConfig::is_valid_capture_hours(value) => {
                    return Err("临时正文可保留 1–720 小时".to_owned())
                }
                ContentCapture => cfg.retention.content_capture_hours = value,
                _ if value > 3650 => return Err("请输入 0–3650 天，0 表示长期保留".to_owned()),
                UsageLedger => cfg.retention.usage_ledger_days = days,
                RequestMetadata => cfg.retention.request_metadata_days = days,
                ModelTestHistory => cfg.retention.model_test_history_days = days,
                RuntimeLogs => cfg.retention.runtime_log_days = days,
                LoginRounds => cfg.retention.login_round_days = days,
            }
            cfg.retention.validate()?;
            let path = self
                .services
                .config_path
                .as_deref()
                .ok_or("无法定位设置文件")?;
            config::save_to(path, &cfg)?;
            self.services.store_config(&cfg);
            Ok(())
        })();
        if updated.is_ok() && hours {
            self.retention.editor = None;
            let services = self.services.clone();
            self.run_data_action(cx, move || {
                services
                    .sync_capture_retention()
                    .map(|()| "已保存正文保留期限".to_string())
                    .map_err(|reason| {
                        format!("已保存正文保留期限，但当前网关未同步。请重启网关或重试。{reason}")
                    })
            });
            return;
        }
        self.retention.feedback = Some(match updated {
            Ok(()) => {
                self.retention.editor = None;
                ("已保存保留期限".into(), Tone::Good)
            }
            Err(error) => (error, Tone::Bad),
        });
        cx.notify();
    }

    fn clear_confirmed(&mut self, cx: &mut Context<Self>) {
        let Some((category, cutoff)) = self.retention.pending.take() else {
            return;
        };
        let testing = self.testing(cx);
        let services = self.services.clone();
        self.retention.working = true;
        self.retention.feedback = None;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move {
                    services.clear_retention_at(cutoff, &[category], testing)
                })
                .await;
            let _ = this.update(cx, |page, cx| {
                page.retention.working = false;
                page.retention.observed_startup = true;
                let outcome = result.and_then(|run| {
                    let item = run
                        .report
                        .items
                        .iter()
                        .find(|i| i.category == category)
                        .ok_or("清理结果缺少选中类别")?;
                    if run.generation > page.retention.generation {
                        page.retention.generation = run.generation;
                        if item.removed_records > 0 || item.removed_bytes > 0 {
                            cx.emit(SettingsEvent::RecordsCleared(category));
                        }
                    }
                    if !matches!(item.status, CleanupStatus::Completed) {
                        return Err(item
                            .error
                            .clone()
                            .unwrap_or_else(|| "未能清理该类别，记录已保留".into()));
                    }
                    let summary = format!(
                        "已清理 {} 条，释放 {}。保留 {} 条。",
                        item.removed_records,
                        bytes(item.removed_bytes),
                        item.preserved_records
                    );
                    Ok(match &item.error {
                        Some(warning) => {
                            (format!("{summary}仍有记录未清理：{warning}"), Tone::Warn)
                        }
                        None => (summary, Tone::Good),
                    })
                });
                page.retention.feedback = Some(outcome.unwrap_or_else(|error| (error, Tone::Bad)));
                page.refresh_inventory(cx);
                cx.notify();
            });
        })
        .detach();
    }

    fn run_data_action(
        &mut self,
        cx: &mut Context<Self>,
        operation: impl FnOnce() -> Result<String, String> + Send + 'static,
    ) {
        if self.retention.working || self.retention.loading {
            return;
        }
        self.retention.working = true;
        self.retention.active_row = None;
        self.retention.feedback = None;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = cx.background_spawn(async move { operation() }).await;
            let _ = this.update(cx, |p, cx| {
                p.retention.working = false;
                p.retention.feedback = Some(match result {
                    Ok(text) => (text, Tone::Good),
                    Err(e) => (e, Tone::Bad),
                });
                cx.notify();
            });
        })
        .detach();
    }

    fn can_export_records(&self) -> bool {
        !self.retention.working
            && !self.retention.loading
            && self.retention.inventory.is_some()
            && self.exporting.is_none()
    }

    fn export_records(&mut self, cx: &mut Context<Self>) {
        if let Some(cancel) = &self.retention.exporting {
            cancel.cancel();
            cx.notify();
            return;
        }
        if !self.can_export_records() {
            return;
        }
        let path = config::usage_export_path(
            &self.services.config_snapshot(),
            &self.services.paths.instance_dir,
        )
        .with_file_name("records.json");
        let store = RetentionStore::new(self.services.paths.clone());
        let cancel = export_job(cx);
        self.export_status = None;
        self.retention.exporting = Some(cancel.clone());
        self.retention.working = true;
        self.retention.active_row = None;
        self.retention.feedback = None;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move {
                    store.export_sanitized_with_cancel(
                        chrono::Utc::now().timestamp_millis(),
                        &path,
                        &cancel,
                    )
                })
                .await;
            let _ = this.update(cx, |page, cx| {
                page.retention.exporting = None;
                page.retention.working = false;
                page.retention.feedback = Some(match result {
                    Ok(output) => (
                        format!(
                            "已导出 {} 条脱敏记录至 {}，不含 stderr 原文和临时正文。",
                            output.records,
                            output.path.display()
                        ),
                        Tone::Good,
                    ),
                    Err(error) if error.is_cancelled() => (error.to_string(), Tone::Neutral),
                    Err(error) => (error.to_string(), Tone::Bad),
                });
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn data_export_menu(
        &self,
        range: usage::Range,
        cx: &mut Context<Self>,
    ) -> gpui_kit::AnyElement {
        let usage = format!("导出{}用量为 CSV", range.label());
        let records = "导出本实例全部脱敏记录为 JSON";
        if self.exporting.is_some() {
            return export_button(
                "settings-export-usage",
                usage,
                self.exporting.as_ref(),
                true,
                "个时段",
                cx.listener(|page, _, _, cx| page.export_usage(cx)),
            );
        }
        if self.retention.exporting.is_some() {
            return export_button(
                "inventory-export",
                records,
                self.retention.exporting.as_ref(),
                true,
                "条",
                cx.listener(|page, _, _, cx| page.export_records(cx)),
            );
        }

        let page = cx.entity().downgrade();
        gpui_kit::component::popover::Popover::new("settings-data-choices")
            .p_1()
            .trigger(icon_button(
                "settings-export-menu",
                gpui_kit::assets::IconName::Download,
                "选择要导出的数据",
            ))
            .content(move |_, _, cx| {
                let Some(page) = page.upgrade() else {
                    return v_flex();
                };
                let ready = page.read(cx).can_export_records();
                let csv = page.clone();
                v_flex()
                    .child(
                        Button::new("settings-export-usage")
                            .ghost()
                            .w_full()
                            .label(usage.clone())
                            .on_click(cx.listener(move |popup, _, window, cx| {
                                popup.dismiss(window, cx);
                                csv.update(cx, |page, cx| page.export_usage(cx));
                            })),
                    )
                    .child(
                        Button::new("inventory-export")
                            .ghost()
                            .w_full()
                            .label(records)
                            .disabled(!ready)
                            .on_click(cx.listener(move |popup, _, window, cx| {
                                popup.dismiss(window, cx);
                                page.update(cx, |page, cx| page.export_records(cx));
                            })),
                    )
            })
            .into_any_element()
    }

    pub(super) fn retention_controls(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let cfg = self.services.config_snapshot();
        let state = &self.retention;
        let blocked = state.loading || state.working;
        let title = if state.loading && !state.manual_refresh {
            "正在统计…".to_string()
        } else if state.working && state.exporting.is_none() {
            "正在处理…".to_string()
        } else if let Some(data) = &state.inventory {
            format!("合计 {} · 共享文件只计一次", bytes(data.total_bytes))
        } else {
            "占用未知".into()
        };
        let mut group = v_flex()
            .pt_3()
            .gap(px(6.))
            .w_full()
            .child(setting_group_title("占用与保留期限", cx))
            .child(
                h_flex()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .id("retention-total")
                            .test_support()
                            .aria_label(title.clone())
                            .text_xs()
                            .font_family(cx.theme().mono_font_family.clone())
                            .child(title),
                    )
                    .child(
                        refresh_button("inventory-refresh", "数据占用", state.manual_refresh, cx)
                            .disabled(blocked)
                            .on_click(cx.listener(|p, _, _, cx| {
                                p.retention.manual_refresh = true;
                                p.refresh_inventory(cx)
                            })),
                    )
                    .child(
                        Button::new("inventory-open")
                            .compact()
                            .disabled(blocked)
                            .label("打开目录")
                            .on_click(cx.listener(|page, _, _, cx| {
                                let store = RetentionStore::new(page.services.paths.clone());
                                page.run_data_action(cx, move || {
                                    store
                                        .open_instance_dir(&SystemDirectoryOpener)
                                        .map(|_| "已打开本实例目录".to_owned())
                                });
                            })),
                    ),
            );
        if let Some(error) = state.inventory_error.clone() {
            group = group.child(
                div()
                    .id("inventory-error")
                    .test_support()
                    .aria_label(error.clone())
                    .text_sm()
                    .text_color(cx.theme().danger)
                    .child(error),
            );
        }
        if let Some(error) = state.automatic_error.clone() {
            group = group.child(
                div()
                    .id("retention-auto-warning")
                    .test_support()
                    .aria_label(error.clone())
                    .text_sm()
                    .text_color(theme::tone_color(Tone::Warn, cx.theme()))
                    .child(error),
            );
        }
        let mut feedback = state.feedback.clone().map(|(msg, tone)| {
            div()
                .id("retention-feedback")
                .test_support()
                .aria_label(msg.clone())
                .text_sm()
                .text_color(theme::tone_color(tone, cx.theme()))
                .child(msg)
        });
        if state.active_row.is_none() {
            group = group.children(feedback.take());
        }
        for (category, key) in ROWS {
            let name = category.label();
            let size = state
                .inventory
                .as_ref()
                .and_then(|d| d.categories.iter().find(|c| c.category == category))
                .map(|item| format!("{} 条 · {}", item.records, bytes(item.bytes)))
                .unwrap_or_else(|| "占用未知".into());
            let hours = category == ContentCapture;
            let keep = duration(&cfg.retention, category)
                .map(|v| format!("{v} {}", if hours { "小时" } else { "天" }))
                .unwrap_or_else(|| "长期".into());
            let description = format!("{name} · {size} · 保留{keep}");
            let actions = h_flex()
                .flex_wrap()
                .items_center()
                .gap_2()
                .child(
                    Button::new(format!("edit-keep-{key}"))
                        .compact()
                        .label(keep)
                        .accessibility_label(format!("修改{name}保留期限"))
                        .disabled(blocked)
                        .on_click(cx.listener(move |p, _, w, cx| p.edit_duration(category, w, cx))),
                )
                .child(
                    Button::new(format!("clear-{key}"))
                        .compact()
                        .ghost()
                        .label("清理")
                        .accessibility_label(format!("清理{name}"))
                        .disabled(blocked)
                        .on_click(cx.listener(move |p, _, _, cx| {
                            p.retention.active_row = Some(category);
                            p.retention.pending =
                                Some((category, chrono::Utc::now().timestamp_millis()));
                            p.retention.feedback = None;
                            p.retention.editor = None;
                            cx.notify();
                        })),
                );
            let mut row = v_flex()
                .id(format!("keep-{key}"))
                .test_support()
                .aria_label(description)
                .w_full()
                .min_w_0()
                .gap_2()
                .px_4()
                .py_2()
                .rounded_lg()
                .border_1()
                .border_color(cx.theme().border)
                .bg(cx.theme().secondary)
                .child(
                    h_flex()
                        .gap_3()
                        .items_center()
                        .justify_between()
                        .flex_wrap()
                        .child(
                            h_flex()
                                .gap_3()
                                .items_center()
                                .child(
                                    Icon::from(if hours { IconName::Eye } else { IconName::File })
                                        .size(px(18.))
                                        .text_color(cx.theme().muted_foreground),
                                )
                                .child(
                                    v_flex()
                                        .child(div().text_sm().font_medium().child(name))
                                        .child(
                                            div()
                                                .text_xs()
                                                .font_family(cx.theme().mono_font_family.clone())
                                                .text_color(cx.theme().muted_foreground)
                                                .child(size),
                                        ),
                                ),
                        )
                        .child(actions),
                );
            if let Some((_, input)) = state.editor.as_ref().filter(|(c, _)| *c == category) {
                row = row.child(
                    h_flex()
                        .items_center()
                        .gap_2()
                        .flex_wrap()
                        .child(
                            Input::new(input)
                                .id("keep-duration")
                                .aria_label("保留期限")
                                .small()
                                .w(px(90.)),
                        )
                        .child(div().text_xs().child(if hours {
                            "小时（1–720）"
                        } else {
                            "天（0–3650，0 为长期）"
                        }))
                        .child(
                            Button::new("keep-apply")
                                .disabled(blocked)
                                .primary()
                                .compact()
                                .label("保存")
                                .on_click(cx.listener(|p, _, _, cx| p.save_duration(cx))),
                        )
                        .child(
                            Button::new("keep-cancel")
                                .ghost()
                                .compact()
                                .label("取消")
                                .on_click(cx.listener(|p, _, _, cx| {
                                    p.retention.editor = None;
                                    p.retention.feedback = None;
                                    cx.notify();
                                })),
                        ),
                );
            }
            if state.pending.is_some_and(|(c, _)| c == category) {
                let question =
                    format!("清理本实例已有的{name}？仅处理确认前已完成的记录，删除后无法恢复。");
                row = row
                    .child(
                        div()
                            .id("clear-scope")
                            .test_support()
                            .aria_label(question.clone())
                            .text_sm()
                            .child(question),
                    )
                    .child(
                        h_flex()
                            .gap_2()
                            .flex_wrap()
                            .child(
                                Button::new("clear-cancel")
                                    .compact()
                                    .label("取消")
                                    .on_click(cx.listener(|p, _, _, cx| {
                                        p.cancel_purge();
                                        cx.notify();
                                    })),
                            )
                            .child(
                                Button::new("clear-confirm")
                                    .danger()
                                    .compact()
                                    .disabled(blocked)
                                    .label("确认清理")
                                    .on_click(cx.listener(|p, _, _, cx| p.clear_confirmed(cx))),
                            ),
                    );
            }
            if state.active_row == Some(category) {
                row = row.children(feedback.take());
            }
            group = group.child(row);
        }
        group
    }
}
