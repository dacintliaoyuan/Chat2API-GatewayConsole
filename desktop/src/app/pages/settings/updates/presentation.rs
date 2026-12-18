use super::*;

fn progress_text(step: &InstallProgress) -> String {
    match step {
        InstallProgress::Verifying => "正在复核更新包…".into(),
        InstallProgress::Draining { in_flight } => format!("正在等待 {in_flight} 个在途请求完成…"),
        InstallProgress::Checkpoint => "正在复核网关和安装文件…".into(),
        InstallProgress::HelperPreparing => "正在准备安装助手…".into(),
        InstallProgress::Stopping => "正在停止本机网关…".into(),
        InstallProgress::HandingOff => "正在交接安装，即将重启…".into(),
    }
}

fn size(bytes: u64) -> String {
    if bytes >= 1024 * 1024 {
        format!("{:.1} MB", bytes as f64 / 1_048_576.)
    } else if bytes >= 1024 {
        format!("{:.1} KB", bytes as f64 / 1024.)
    } else {
        format!("{bytes} B")
    }
}

fn download_progress(got: u64, total: u64) -> (String, f32) {
    let ratio = if total > 0 {
        (got as f64 / total as f64).clamp(0., 1.) as f32
    } else {
        0.
    };
    let text = if total > 0 && got >= total {
        "已下载，正在校验文件…".to_string()
    } else {
        format!(
            "正在下载  {} / {}   {:.0}%",
            size(got),
            size(total),
            ratio * 100.
        )
    };
    (text, ratio)
}

impl Panel {
    fn status(&self) -> (String, Tone) {
        let Some(job) = &self.busy else {
            let (text, tone) = self
                .view
                .status
                .clone()
                .unwrap_or_else(|| (String::new(), Tone::Neutral));
            // 保留操作结果，偏好错误只影响展示，不能把已取消的检查变成失败。
            return match self.view.preference_error {
                Some(error) if !text.is_empty() && text != error => {
                    (format!("{text}。{error}"), Tone::Bad)
                }
                Some(error) => (error.to_owned(), Tone::Bad),
                None => (text, tone),
            };
        };
        let text = if job.stopping.load(Ordering::Acquire) {
            "正在取消，请稍候…".into()
        } else {
            match job.action {
                Action::Check(_) => "正在检查更新…".into(),
                Action::Download => {
                    download_progress(
                        job.cancel.asset_bytes_received(),
                        self.view.offer.as_ref().map_or(0, |v| v.bytes),
                    )
                    .0
                }
                Action::Install => progress_text(&job.progress()),
                Action::Discard => "正在移除下载包…".into(),
                _ => "正在保存偏好…".into(),
            }
        };
        (text, Tone::Neutral)
    }
}

impl SettingsPage {
    fn cancel_update(&mut self, cx: &mut Context<Self>) {
        if let Some(job) = &self.updates.busy {
            if job.can_cancel() {
                job.cancel();
                cx.notify();
            }
        }
    }

    pub(in crate::app::pages::settings) fn update_rows(
        &self,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let p = &self.updates;
        let busy = p.busy.is_some();
        let ready = p.view.offer.as_ref().is_some_and(|offer| offer.ready);
        let can_cancel = !self.installation_pending()
            && p.busy
                .as_ref()
                .is_some_and(|job| job.can_cancel() && !job.cancel.is_cancelled());
        let status = p.status();
        let prefs = p.view.prefs.as_ref();
        let channel = prefs
            .map(UpdatePreferences::channel)
            .unwrap_or_else(|| UpdateChannel::default_for_version(env!("CARGO_PKG_VERSION")));
        let mut choices = crate::app::components::segmented::Segmented::new("updates-channels");
        for (item, key, label) in [
            (UpdateChannel::Stable, "updates-stable", "稳定版"),
            (UpdateChannel::Preview, "updates-preview", "预览版"),
        ] {
            let button = Button::new(format!("{key}-button"))
                .compact()
                .label(label)
                .disabled(busy || ready || prefs.is_none())
                .on_click(cx.listener(move |this, _, _, cx| {
                    if this
                        .updates
                        .view
                        .prefs
                        .as_ref()
                        .is_some_and(|p| p.channel() != item)
                    {
                        this.run_update(Action::Channel(item), cx);
                    }
                }));
            choices = choices.item(key, label, channel == item, button);
        }
        let mut rows = v_flex()
            .w_full()
            .min_w_0()
            .gap(px(6.))
            .child(setting_group_title("应用更新", cx))
            .child(setting_row_card(
                "updates-release",
                IconName::RefreshCw,
                "更新来源",
                "GitHub Releases",
                h_flex()
                    .gap_2()
                    .flex_wrap()
                    .child(
                        Button::new("updates-check")
                            .label("检查更新")
                            .disabled(busy || ready || !p.view.packaged)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.run_update(Action::Check(CheckTrigger::Manual), cx)
                            })),
                    )
                    .when(can_cancel, |row| {
                        row.child(
                            Button::new("updates-cancel")
                                .label("取消")
                                .on_click(cx.listener(|this, _, _, cx| this.cancel_update(cx))),
                        )
                    }),
                cx,
            ))
            .when(
                !self.installation_pending() && !status.0.is_empty(),
                |rows| {
                    rows.child(
                        div()
                            .id("updates-status")
                            .test_support()
                            .aria_label(status.0.clone())
                            .px_2()
                            .text_sm()
                            .text_color(theme::tone_color(status.1, cx.theme()))
                            .child(status.0),
                    )
                },
            );
        if let Some(offer) = &p.view.offer {
            rows = rows.child(self.offer_card(offer, cx));
        }
        rows.child(setting_row_card(
            "updates-channel",
            IconName::Globe,
            "更新频道",
            "稳定版只接收正式发布。预览版也会收到候选版本。",
            choices,
            cx,
        ))
        .child(setting_row_card(
            "updates-automatic",
            IconName::Bell,
            "自动检查更新",
            "每天最多检查一次。发现新版本时提醒，由你决定何时下载和安装。",
            Switch::new("updates-auto-switch")
                .accessibility_label("自动检查更新")
                .checked(prefs.is_some_and(UpdatePreferences::auto_check_enabled))
                .disabled(busy || prefs.is_none())
                .on_change(cx.listener(|this, enabled, _, cx| {
                    this.run_update(Action::Automatic(*enabled), cx)
                })),
            cx,
        ))
    }

    fn offer_card(&self, offer: &Offer, cx: &mut Context<Self>) -> impl IntoElement {
        let p = &self.updates;
        let busy = p.busy.is_some();
        let format = match offer.kind {
            AttachmentKind::Installer => "安装版",
            AttachmentKind::Portable => "便携版",
        };
        let header = format!(
            "UM2API {}  ·  {}  ·  {}",
            offer.version,
            format,
            size(offer.bytes)
        );
        let mut card = v_flex()
            .id("updates-offer")
            .test_support()
            .aria_label(header.clone())
            .w_full()
            .min_w_0()
            .gap_2()
            .px_4()
            .py_3()
            .rounded_lg()
            .border_1()
            .border_color(cx.theme().border)
            .bg(theme::panel_surface(cx))
            .child(
                h_flex()
                    .flex_wrap()
                    .gap_2()
                    .items_center()
                    .child(div().font_medium().child("UM2API"))
                    .child(
                        div()
                            .font_family(cx.theme().mono_font_family.clone())
                            .child(offer.version.clone()),
                    )
                    .child(
                        div()
                            .text_sm()
                            .text_color(cx.theme().muted_foreground)
                            .child(format),
                    )
                    .child(
                        div()
                            .text_sm()
                            .font_family(cx.theme().mono_font_family.clone())
                            .text_color(cx.theme().muted_foreground)
                            .child(size(offer.bytes)),
                    ),
            )
            .when(!offer.notes.is_empty(), |el| {
                el.child(
                    div()
                        .id("updates-notes")
                        .test_support()
                        .w_full()
                        .min_w_0()
                        .text_sm()
                        .text_color(cx.theme().muted_foreground)
                        .child(offer.notes.clone()),
                )
            });
        if let Some(job) = p.busy.as_ref().filter(|j| j.action == Action::Download) {
            let (_, ratio) = download_progress(job.cancel.asset_bytes_received(), offer.bytes);
            card = card.child(
                div().h(px(5.)).rounded_full().bg(cx.theme().border).child(
                    div()
                        .h_full()
                        .w(relative(ratio))
                        .rounded_full()
                        .bg(cx.theme().primary),
                ),
            );
        }
        if p.confirm {
            return card
                .child(
                    div()
                        .id("updates-confirmation")
                        .test_support()
                        .text_sm()
                        .child("安装时会暂停接收新请求，等待在途请求结束，再退出并重启 UM2API。"),
                )
                .child(
                    h_flex()
                        .gap_2()
                        .flex_wrap()
                        .child(
                            Button::new("updates-confirm")
                                .primary()
                                .label("确认安装并重启")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.run_update(Action::Install, cx)
                                })),
                        )
                        .child(
                            Button::new("updates-back")
                                .label("返回")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.updates.confirm = false;
                                    cx.notify();
                                })),
                        ),
                );
        }
        let mut buttons = h_flex().gap_2().flex_wrap();
        if offer.ready {
            buttons = buttons
                .child(
                    Button::new("updates-install")
                        .primary()
                        .label("安装并重启")
                        .disabled(busy || self.switching_port || p.view.prefs.is_none())
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.updates.confirm = true;
                            cx.notify();
                        })),
                )
                .child(
                    Button::new("updates-discard")
                        .label("移除下载包")
                        .disabled(busy)
                        .on_click(
                            cx.listener(|this, _, _, cx| this.run_update(Action::Discard, cx)),
                        ),
                );
        } else {
            buttons = buttons.child(
                Button::new("updates-download")
                    .primary()
                    .label("下载更新")
                    .disabled(busy || p.view.prefs.is_none())
                    .on_click(cx.listener(|this, _, _, cx| this.run_update(Action::Download, cx))),
            );
        }
        card.child(
            buttons.child(
                Button::new("updates-later")
                    .label(if offer.ready {
                        "移除并稍后提醒"
                    } else {
                        "稍后提醒"
                    })
                    .disabled(busy || p.view.prefs.is_none())
                    .on_click(cx.listener(|this, _, _, cx| this.run_update(Action::Defer, cx))),
            ),
        )
    }
}

impl SettingsPage {
    pub(crate) fn update_banner(
        entity: &Entity<Self>,
        on_settings: bool,
        cx: &App,
    ) -> Option<gpui_kit::AnyElement> {
        let p = &entity.read(cx).updates;
        let offer = p.view.offer.as_ref()?;
        let about = entity.read(cx).navigation.active == Some(navigation::Category::About);
        if !p.show_banner(on_settings, about) {
            return None;
        }
        let weak = entity.downgrade();
        let later = weak.clone();
        let label = format!("UM2API {} 可用", offer.version);
        let mut bar = h_flex()
            .id("updates-banner")
            .test_support()
            .aria_label(label.clone())
            .w_full()
            .flex_shrink_0()
            .flex_wrap()
            .items_center()
            .gap_2()
            .px_4()
            .py_1()
            .bg(theme::panel_surface(cx))
            .border_b_1()
            .border_color(cx.theme().border)
            .child(
                Icon::from(IconName::Info)
                    .size(px(16.))
                    .text_color(cx.theme().muted_foreground),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_sm()
                    .font_medium()
                    .child(label),
            );
        bar = bar
            .child(
                Button::new("updates-view")
                    .compact()
                    .label("查看更新")
                    .on_click(move |_, _, cx| {
                        if let Some(page) = weak.upgrade() {
                            page.update(cx, |p, cx| {
                                p.show_updates(cx);
                                cx.emit(SettingsEvent::ViewUpdate);
                            });
                        }
                    }),
            )
            .child(
                Button::new("updates-remind")
                    .compact()
                    .label("稍后提醒")
                    .on_click(move |_, _, cx| {
                        if let Some(page) = later.upgrade() {
                            page.update(cx, |p, cx| p.run_update(Action::Defer, cx));
                        }
                    }),
            );
        Some(bar.into_any_element())
    }
    pub(crate) fn installation_overlay(
        entity: &Entity<Self>,
        cx: &App,
    ) -> Option<gpui_kit::AnyElement> {
        let page = entity.read(cx);
        let panel = &page.updates;
        let running = panel
            .busy
            .as_ref()
            .filter(|v| v.action == Action::Install)?;
        let label = panel.status().0;
        let weak = entity.downgrade();
        let mut dialog = v_flex()
            .w_full()
            .max_w(px(390.))
            .min_w_0()
            .p_4()
            .gap_3()
            .rounded_lg()
            .border_1()
            .border_color(cx.theme().border)
            .bg(theme::panel_surface(cx))
            .child(div().font_semibold().child("正在准备更新"))
            .child(
                div()
                    .text_sm()
                    .text_color(cx.theme().muted_foreground)
                    .child(label.clone()),
            );
        if running.can_cancel() && !running.cancel.is_cancelled() {
            dialog = dialog.child(
                h_flex().justify_end().child(
                    Button::new("updates-global-cancel")
                        .label("取消安装")
                        .on_click(move |_, _, cx| {
                            if let Some(page) = weak.upgrade() {
                                page.update(cx, |p, cx| p.cancel_update(cx));
                            }
                        }),
                ),
            );
        }
        Some(
            div()
                .id("updates-busy")
                .test_support()
                .aria_label(label)
                .absolute()
                .inset_0()
                .occlude()
                .bg(gpui_kit::black().opacity(0.24))
                .flex()
                .items_center()
                .justify_center()
                .p_3()
                .child(dialog)
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn manual_result_survives_a_preferences_error() {
        let mut panel = Panel::default();
        panel.view.preference_error = Some("无法读取更新偏好");
        for message in [
            "当前频道没有更新版本",
            "发现新版本",
            "已取消检查",
            "网络连接失败",
        ] {
            panel.view.status = Some((message.to_owned(), Tone::Neutral));
            let (text, tone) = panel.status();
            assert!(text.contains(message) && text.contains("无法读取更新偏好"));
            assert!(matches!(tone, Tone::Bad));
            assert!(matches!(panel.view.status, Some((_, Tone::Neutral))));
        }
        panel.view.status = Some(("无法读取更新偏好".to_owned(), Tone::Bad));
        assert_eq!(panel.status().0, "无法读取更新偏好");
        panel.view.status = None;
        assert_eq!(panel.status().0, "无法读取更新偏好");
        panel.view.preference_error = None;
        assert!(panel.status().0.is_empty());
    }

    #[test]
    fn download_bytes_alone_never_mean_verified() {
        let (label, ratio) = download_progress(100, 100);
        assert_eq!(ratio, 1.);
        assert!(label.contains("正在校验"));
        let (_, ratio) = download_progress(100, 0);
        assert_eq!(ratio, 0.);
        assert_eq!(download_progress(7, 10).1, 0.7);
    }
    #[test]
    fn only_uncommitted_steps_allow_cancellation() {
        let job = Running::new(Action::Install);
        for phase in [
            InstallProgress::Verifying,
            InstallProgress::Draining { in_flight: 2 },
            InstallProgress::Stopping,
        ] {
            *job.phase.lock().unwrap() = phase;
            assert!(job.can_cancel());
        }
        *job.phase.lock().unwrap() = InstallProgress::HandingOff;
        assert!(!job.can_cancel());
    }

    #[test]
    fn stale_about_category_does_not_swallow_a_new_offer_on_other_pages() {
        let mut panel = Panel::default();
        panel.banner = true;
        assert!(!panel.show_banner(true, true));
        assert!(panel.show_banner(true, false));
        assert!(panel.show_banner(false, true));
        panel.dismiss_banner();
        assert!(!panel.show_banner(false, true));
    }

    #[test]
    fn cancelled_or_interrupted_automatic_check_never_spins() {
        let period = AUTO_CHECK_INTERVAL_SECONDS;
        assert_eq!(automatic_delay(None, 1_000, false), 0);
        assert_eq!(automatic_delay(None, 1_000, true), period);
        assert_eq!(automatic_delay(Some(100), 105, false), period - 5);
        assert_eq!(automatic_delay(Some(100), 90, false), period);
        assert_eq!(automatic_delay(Some(0), period + 5, true), period);
    }
}
