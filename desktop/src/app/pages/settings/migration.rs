//! 只预览一次读取并校验过的快照，确认时不会重新打开可能已被替换的文件。
use super::*;
use crate::app::services::GatewayInstanceBinding;
use crate::config::DesktopConfig;
use crate::config_migration::{self as migration, Preview};

#[derive(Default)]
pub(super) struct Panel {
    file: Option<Entity<InputState>>,
    preview: Option<Preview>,
    preview_binding: Option<GatewayInstanceBinding>,
    busy: bool,
    exporting: Option<usage::ExportCancel>,
    status: Option<(String, Tone)>,
}

impl Panel {
    fn finish(&mut self, message: String, tone: Tone) {
        self.busy = false;
        self.status = Some((message, tone));
    }
}

impl SettingsPage {
    pub(super) fn init_migration(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let file =
            cx.new(|cx| InputState::new(window, cx).placeholder("选择文件或粘贴 JSON 文件路径"));
        self.subscriptions.push(cx.subscribe_in(
            &file,
            window,
            |page, _, event: &InputEvent, _, cx| {
                if matches!(event, InputEvent::Change) && !page.migration.busy {
                    page.migration.preview = None;
                    page.migration.preview_binding = None;
                    page.migration.status = None;
                    cx.notify();
                }
            },
        ));
        self.migration.file = Some(file);
    }

    fn choose_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let dialog = cx.prompt_for_paths(gpui_kit::PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("选择桌面设置文件".into()),
        });
        let handle = window.window_handle();
        self.migration.busy = true;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = dialog.await;
            let _ = handle.update(cx, |_, window, cx| {
                let _ = this.update(cx, |page, cx| {
                    let panel = &mut page.migration;
                    panel.busy = false;
                    match result {
                        Ok(Ok(Some(paths))) if paths.len() == 1 => {
                            panel.preview = None;
                            panel.preview_binding = None;
                            panel.status = None;
                            if let Some(input) = &panel.file {
                                input.update(cx, |input, cx| {
                                    input.set_value(paths[0].display().to_string(), window, cx)
                                });
                            }
                        }
                        Ok(Ok(None)) => panel.finish("已取消选择文件".into(), Tone::Neutral),
                        _ => panel.finish("无法选择文件，请直接输入路径".into(), Tone::Bad),
                    }
                    cx.notify();
                });
            });
        })
        .detach();
    }

    fn export_settings(&mut self, cx: &mut Context<Self>) {
        if let Some(cancel) = &self.migration.exporting {
            cancel.cancel();
            cx.notify();
            return;
        }
        if self.migration.busy || self.switching_port {
            return;
        }
        let cancel = export_job(cx);
        self.migration.exporting = Some(cancel.clone());
        let config = self.services.config_snapshot();
        let path = config::usage_export_path(&config, &self.services.paths.instance_dir)
            .with_file_name("desktop-settings.json");
        self.migration.busy = true;
        self.migration.status = None;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move {
                    migration::export_to_with_cancel(&path, &config, &cancel)
                })
                .await;
            let _ = this.update(cx, |page, cx| {
                page.migration.exporting = None;
                match result {
                    Ok(actual) => page.migration.finish(
                        format!("已导出 1 份普通设置至 {}", actual.display()),
                        Tone::Good,
                    ),
                    Err(reason) if reason.is_cancelled() => {
                        page.migration.finish(reason.to_string(), Tone::Neutral)
                    }
                    Err(reason) => page
                        .migration
                        .finish(format!("导出失败：{reason}"), Tone::Bad),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn preview_settings(&mut self, cx: &mut Context<Self>) {
        let Some(input) = self.migration.file.as_ref() else {
            return;
        };
        let path = PathBuf::from(input.read(cx).value().trim().trim_matches('"'));
        self.migration.preview = None;
        self.migration.preview_binding = None;
        if path.as_os_str().is_empty() {
            self.migration.finish("请先选择设置文件".into(), Tone::Warn);
            cx.notify();
            return;
        }
        let config = self.services.config_snapshot();
        let source = self.services.gateway_instance_binding();
        self.migration.busy = true;
        self.migration.status = Some(("正在读取设置…".into(), Tone::Neutral));
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move { migration::preview_file(&path, &config) })
                .await;
            let _ = this.update(cx, |page, cx| {
                let panel = &mut page.migration;
                match result {
                    Ok(preview) if preview.changes.is_empty() => {
                        panel.finish("与当前设置一致，无需导入".into(), Tone::Neutral)
                    }
                    Ok(preview) => {
                        panel.finish(
                            format!("将更改 {} 项，请核对后应用", preview.changes.len()),
                            Tone::Neutral,
                        );
                        panel.preview = Some(preview);
                        panel.preview_binding = Some(source);
                    }
                    Err(reason) => panel.finish(format!("预览失败：{reason}"), Tone::Bad),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn apply_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.migration.busy || self.switching_port {
            return;
        }
        let Some(preview) = self.migration.preview.take() else {
            return;
        };
        let source = self.migration.preview_binding.take();
        let switching = preview.base.model_api_port != preview.candidate.model_api_port;
        let from = &preview.base.settings;
        let to = &preview.candidate.settings;
        let limits_changed = from.gateway_limits != to.gateway_limits;
        let imported = SettingsEvent::Imported {
            requests: from.request_range != to.request_range
                || from.request_result != to.request_result,
            history: from.log_range != to.log_range || from.log_level != to.log_level,
        };
        self.switching_port = switching;
        self.migration.busy = true;
        self.migration.status = Some(("正在应用设置…".into(), Tone::Neutral));
        let progress = self.port_progress.clone();
        if switching {
            *progress.lock().unwrap_or_else(|e| e.into_inner()) = None;
            self.port_progress_text = Some("正在检查新端口…".into());
            self.watch_port_switch(cx);
        }
        let handle = window.window_handle();
        let backend = self.sources.port_switch.clone();
        let services = self.services.clone();
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move {
                    import(
                        &services,
                        backend.as_ref(),
                        source,
                        &preview,
                        &mut |step| {
                            *progress.lock().unwrap_or_else(|e| e.into_inner()) = Some(step);
                        },
                    )
                })
                .await;
            let _ = handle.update(cx, |_, window, cx| {
                let _ = this.update(cx, |page, cx| {
                    page.switching_port = false;
                    page.port_progress_text = None;
                    *page
                        .port_progress
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner()) = None;
                    match result {
                        Ok((config, sync_error, publication)) => {
                            let replaced = switching
                                && publication.is_some_and(|publication| {
                                    let current = page.services.gateway_instance_binding();
                                    current.generation != publication.generation
                                        || current.port != publication.port
                                });
                            page.cancel_purge();
                            page.limits = Default::default();
                            if !switching {
                                page.reflect_port(config.model_api_port, window, cx);
                            }
                            theme::apply_appearance(&config, window, cx);
                            page.sync_look(&config,window,cx);
                            page.services.bump_refresh();
                            cx.emit(SettingsEvent::SidebarMode(config.settings.sidebar));
                            cx.emit(imported);
                            if replaced {
                                page.migration.finish(
                                    "网关端口已变化，请重新预览".into(),
                                    Tone::Warn,
                                );
                            } else if let Some(reason) = sync_error {
                                page.migration.finish(
                                    format!("设置已保存，当前网关未确认正文保留期限。请重启网关。{reason}"),
                                    Tone::Warn,
                                );
                            } else {
                                let message = if limits_changed {
                                    "设置已导入，网关限制在下次启动时生效"
                                } else {
                                    "设置已导入"
                                };
                                page.migration.finish(message.into(), Tone::Good);
                            }
                        }
                        Err(error) => page
                            .migration
                            .finish(format!("导入失败：{error}"), Tone::Bad),
                    }
                    if switching {
                        let (status, identity, generation) =
                            page.services.gateway_instance_state();
                        let snapshot = GatewaySnapshotKey {
                            identity,
                            generation,
                        };
                        page.reflect_port(status.port, window, cx);
                        page.refresh_port_reads_if_needed(&snapshot, cx);
                        page.sync_address_copy(cx);
                    }
                    cx.notify();
                });
            });
        })
        .detach();
    }

    pub(super) fn migration_card(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let panel = &self.migration;
        let busy = panel.busy || self.switching_port;
        let muted = cx.theme().muted_foreground;
        let mono = cx.theme().mono_font_family.clone();
        let mut card = v_flex()
            .id("migration-card")
            .test_support()
            .gap_2()
            .p_3()
            .rounded_lg()
            .border_1()
            .border_color(cx.theme().border)
            .bg(theme::panel_surface(cx))
            .child(
                h_flex()
                    .min_w_0()
                    .w_full()
                    .gap_3()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .child(setting_label(
                        IconName::File,
                        "迁移桌面设置",
                        "仅迁移普通偏好，不含账号、登录状态、密钥和对话正文。",
                        cx,
                    ))
                    .child(export_button(
                        "migration-export",
                        "导出全部普通设置为 JSON",
                        panel.exporting.as_ref(),
                        !busy,
                        "份设置",
                        cx.listener(|page, _, _, cx| page.export_settings(cx)),
                    )),
            )
            .when_some(panel.file.as_ref(), |card, input| {
                card.child(
                    h_flex()
                        .items_center()
                        .flex_wrap()
                        .gap_2()
                        .child(
                            div().flex_1().min_w(px(160.)).max_w_full().child(
                                Input::new(input)
                                    .id("migration-file")
                                    .aria_label("设置文件路径")
                                    .disabled(busy),
                            ),
                        )
                        .child(
                            Button::new("migration-choose")
                                .compact()
                                .label("选择文件")
                                .disabled(busy)
                                .on_click(cx.listener(|page, _, w, cx| page.choose_file(w, cx))),
                        )
                        .child(
                            Button::new("migration-preview")
                                .compact()
                                .label("预览差异")
                                .disabled(busy)
                                .on_click(cx.listener(|page, _, _, cx| page.preview_settings(cx))),
                        ),
                )
            });
        if let Some((message, tone)) = &panel.status {
            let text = if panel.busy && self.switching_port {
                self.port_progress_text.as_ref().unwrap_or(message).clone()
            } else {
                message.clone()
            };
            let status = if *tone == Tone::Good {
                SelectableNotice::new(
                    "migration-status",
                    text,
                    theme::tone_color(*tone, cx.theme()),
                )
                .into_any_element()
            } else {
                div()
                    .id("migration-status")
                    .test_support()
                    .aria_label(text.clone())
                    .text_xs()
                    .text_color(theme::tone_color(*tone, cx.theme()))
                    .child(text)
                    .into_any_element()
            };
            card = card.child(status);
        }
        if let Some(preview) = &panel.preview {
            for (index, change) in preview.changes.iter().enumerate() {
                let values = format!("{} 改为 {}", change.current, change.imported);
                card = card.child(
                    h_flex()
                        .id(format!("migration-change-{index}"))
                        .test_support()
                        .aria_label(format!("{}，{values}", change.field))
                        .flex_wrap()
                        .justify_between()
                        .items_center()
                        .gap_2()
                        .border_t_1()
                        .border_color(cx.theme().border)
                        .pt_2()
                        .child(div().text_sm().child(change.field.clone()))
                        .child(div().text_sm().font_family(mono.clone()).child(values)),
                );
            }
            if preview.base.retention != preview.candidate.retention {
                card = card.child(
                    div()
                        .text_xs()
                        .text_color(muted)
                        .child("应用后按新期限自动清理到期记录。导入不会开启正文记录。"),
                );
            }
            if preview.base.model_api_port != preview.candidate.model_api_port {
                card = card.child(
                    div()
                        .text_xs()
                        .text_color(muted)
                        .child("切换端口前会等待已接收的请求完成。端口被占用时会保留原设置。"),
                );
            }
            card = card.child(
                h_flex()
                    .gap_2()
                    .justify_end()
                    .child(
                        Button::new("migration-cancel")
                            .ghost()
                            .compact()
                            .label("取消")
                            .disabled(busy)
                            .on_click(cx.listener(|page, _, _, cx| {
                                page.migration.preview = None;
                                page.migration.preview_binding = None;
                                page.migration
                                    .finish("已取消，未更改设置".into(), Tone::Neutral);
                                cx.notify();
                            })),
                    )
                    .child(
                        Button::new("migration-apply")
                            .compact()
                            .primary()
                            .label("应用更改")
                            .disabled(busy)
                            .on_click(cx.listener(|page, _, w, cx| page.apply_settings(w, cx))),
                    ),
            );
        }
        card
    }
}

// 导入和手工切换共用网关的端口占用检查、在途等待和旧端口恢复。
// 等待期间用户可能去别处改偏好，落盘时必须再次比对，避免覆盖后改的设置。
fn import(
    services: &Services,
    backend: &dyn PortSwitchBackend,
    source: Option<GatewayInstanceBinding>,
    preview: &Preview,
    progress: &mut dyn FnMut(PortSwitchProgress),
) -> Result<(DesktopConfig, Option<String>, Option<GatewayPublication>), String> {
    if source.is_some_and(|source| services.gateway_instance_binding() != source) {
        return Err("网关端口已变化，请重新预览".into());
    }
    let current = services.config_snapshot();
    let path = services.config_path.as_deref().ok_or("无法定位配置文件")?;
    let mut publication = None;
    let mut expected_source = source;
    let result = migration::apply(
        preview,
        &current,
        |next| {
            let mut guard = services.config.lock().unwrap_or_else(|e| e.into_inner());
            if *guard == *next {
                return Ok(());
            }
            let forward = next != &current;
            let mut expected = current.clone();
            if forward {
                expected.model_api_port = guard.model_api_port;
            }
            if *guard != expected {
                return Err("预览后本机偏好已更改，已保留最新偏好，请重新预览".into());
            }
            config::save_to(path, next)?;
            *guard = next.clone();
            Ok(())
        },
        |from, to| {
            if services.port.load(Ordering::SeqCst) != from {
                return Err("网关端口已变化，请重新预览".into());
            }
            gateway::port_available(to)?;
            let completion = backend.switch_port_observed(expected_source, to, progress);
            match &completion.outcome {
                PortSwitch::Switched { to: actual, .. }
                | PortSwitch::Unchanged { port: actual }
                    if *actual == to =>
                {
                    if let Some(published) = completion.publication {
                        let current = services.gateway_instance_binding();
                        if current.generation != published.generation
                            || current.port != published.port
                        {
                            return Err("网关端口已变化，请重新预览".into());
                        }
                        publication = Some(published);
                        expected_source = Some(GatewayInstanceBinding {
                            generation: published.generation,
                            port: published.port,
                        });
                    }
                    services.set_port(to);
                    Ok(())
                }
                _ => Err(switch_message(&completion.outcome).0),
            }
        },
    );
    match result {
        Ok(applied) => {
            if let Some(sup) = services
                .supervisor
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .as_mut()
            {
                sup.set_limits(applied.current.settings.gateway_limits);
            }
            let changed = applied.previous.retention.content_capture_hours
                != applied.current.retention.content_capture_hours;
            let sync_error = if changed {
                services.sync_capture_retention().err()
            } else {
                None
            };
            Ok((applied.current, sync_error, publication))
        }
        Err(mut error) => {
            if !error.rollback_errors.is_empty() {
                error.message.push_str("。");
                error.message.push_str(&error.rollback_errors.join("。"));
            }
            Err(error.message)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gateway::{GatewayStatus, InstancePaths, Ownership};

    fn free_port() -> u16 {
        std::net::TcpListener::bind("127.0.0.1:0")
            .expect("bind fixture port")
            .local_addr()
            .expect("fixture address")
            .port()
    }

    struct DoubleFailureBackend {
        services: Arc<Services>,
        path: PathBuf,
        backup: PathBuf,
        old_port: u16,
        new_port: u16,
        calls: Mutex<Vec<u16>>,
    }

    impl PortSwitchBackend for DoubleFailureBackend {
        fn switch_port(
            &self,
            port: u16,
            progress: &mut dyn FnMut(PortSwitchProgress),
        ) -> PortSwitch {
            self.switch_port_observed(None, port, progress).outcome
        }

        fn switch_port_observed(
            &self,
            _source: Option<GatewayInstanceBinding>,
            port: u16,
            _progress: &mut dyn FnMut(PortSwitchProgress),
        ) -> PortSwitchCompletion {
            let first = {
                let mut calls = self.calls.lock().unwrap();
                calls.push(port);
                calls.len() == 1
            };
            if first {
                let mut next = self.services.config_snapshot();
                next.model_api_port = port;
                config::save_to(&self.path, &next).unwrap();
                self.services.store_config(&next);
                std::fs::rename(&self.path, &self.backup).unwrap();
                std::fs::create_dir(&self.path).unwrap();
                PortSwitchCompletion {
                    outcome: PortSwitch::Switched {
                        from: self.old_port,
                        to: port,
                    },
                    publication: None,
                }
            } else {
                std::fs::remove_dir(&self.path).unwrap();
                std::fs::rename(&self.backup, &self.path).unwrap();
                PortSwitchCompletion {
                    outcome: PortSwitch::Rejected {
                        from: self.new_port,
                        to: port,
                        reason: "synthetic rollback failure".into(),
                    },
                    publication: None,
                }
            }
        }
    }

    #[test]
    fn double_failure_keeps_the_running_port_in_config() {
        let dir = tempfile::tempdir().unwrap();
        let old_port = free_port();
        let new_port = loop {
            let port = free_port();
            if port != old_port {
                break port;
            }
        };
        let paths = InstancePaths::under(dir.path());
        let path = dir.path().join("desktop.json");
        let current = DesktopConfig {
            model_api_port: old_port,
            ..DesktopConfig::default()
        };
        config::save_to(&path, &current).unwrap();
        let status = GatewayStatus {
            state: GatewayState::Running {
                ownership: Ownership::Managed,
            },
            port: old_port,
            base_url: paths.base_url(old_port),
            supervision_log: paths.supervision_log.clone(),
        };
        let services = Arc::new(Services::new(
            paths,
            Some(path.clone()),
            current.clone(),
            LoadOutcome::Missing,
            Arc::new(Mutex::new(status)),
            Arc::new(Mutex::new(None)),
        ));
        let candidate = DesktopConfig {
            model_api_port: new_port,
            theme: ThemeMode::Dark,
            ..current.clone()
        };
        let preview =
            migration::preview_text(&migration::export_json(&candidate).unwrap(), &current)
                .unwrap();
        let backend = DoubleFailureBackend {
            services: Arc::clone(&services),
            path: path.clone(),
            backup: dir.path().join("desktop.json.switch"),
            old_port,
            new_port,
            calls: Mutex::new(Vec::new()),
        };

        let error = import(&services, &backend, None, &preview, &mut |_| {})
            .expect_err("candidate save and port rollback both failed");

        assert!(error.contains("恢复原端口失败"), "{error}");
        assert!(error.contains("synthetic rollback failure"), "{error}");
        assert_eq!(*backend.calls.lock().unwrap(), vec![new_port, old_port]);
        assert_eq!(services.port.load(Ordering::SeqCst), new_port);
        let expected = DesktopConfig {
            model_api_port: new_port,
            ..current
        };
        assert_eq!(services.config_snapshot(), expected);
        match config::load_from(&path) {
            config::LoadOutcome::Loaded(loaded) => assert_eq!(loaded, expected),
            other => panic!("unexpected config load outcome: {other:?}"),
        }
    }
}
