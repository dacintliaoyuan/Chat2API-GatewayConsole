use super::*;
use um_gateway::config::DesktopLimits;

#[derive(Default)]
pub(super) struct Editor {
    inputs: Vec<Entity<InputState>>,
    feedback: Option<(String, Tone)>,
}

const FIELDS: [(&str, &str, &str); 5] = [
    ("concurrency", "最大并发", "0–128，0 不额外限制"),
    ("queue", "排队上限", "0–1024 条，0 不排队"),
    ("first", "首字超时", "1–3600 秒"),
    ("silence", "流式空闲超时", "1–3600 秒"),
    ("total", "请求总超时", "10–3600 秒，包含排队时间"),
];

fn values(limits: DesktopLimits) -> [u64; 5] {
    [
        limits.concurrency as u64,
        limits.queue as u64,
        limits.first,
        limits.silence,
        limits.total,
    ]
}

impl SettingsPage {
    fn edit_limits(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.limits.feedback = None;
        if self.limits.inputs.is_empty() {
            let limits = self.services.config_snapshot().settings.gateway_limits;
            self.limits.inputs = values(limits)
                .iter()
                .map(|v| cx.new(|cx| InputState::new(window, cx).default_value(v.to_string())))
                .collect();
        } else {
            self.limits.inputs.clear();
        }
        cx.notify();
    }
    fn save_limits(&mut self, cx: &mut Context<Self>) -> Result<(), String> {
        let mut data = [0u64; 5];
        for (i, input) in self.limits.inputs.iter().enumerate() {
            data[i] = input
                .read(cx)
                .value()
                .trim()
                .parse()
                .map_err(|_| format!("{}需要非负整数", FIELDS[i].1))?;
        }
        let mut config = self.services.config_snapshot();
        let limits = DesktopLimits {
            concurrency: usize::try_from(data[0]).map_err(|_| "并发超出范围")?,
            queue: usize::try_from(data[1]).map_err(|_| "队列超出范围")?,
            first: data[2],
            silence: data[3],
            total: data[4],
        };
        limits.validate()?;
        config.settings.gateway_limits = limits;
        let mut supervisor = self
            .services
            .supervisor
            .try_lock()
            .map_err(|_| "网关正在维护，请在完成后保存")?;
        config::save_to(
            self.services
                .config_path
                .as_deref()
                .ok_or("无法定位配置文件")?,
            &config,
        )?;
        if let Some(sup) = supervisor.as_mut() {
            sup.set_limits(limits);
        }
        self.services.store_config(&config);
        Ok(())
    }
    pub(super) fn limits_controls(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let settings = self.services.config_snapshot().settings;
        let expanded = !self.limits.inputs.is_empty();
        let saved = values(settings.gateway_limits);
        let defaults = values(DesktopLimits::default());
        let mut group = v_flex()
            .gap_2()
            .w_full()
            .child(setting_row_card(
                "gateway-auto-recovery",
                IconName::RefreshCw,
                "异常退出后恢复",
                "本实例子进程意外退出时尝试恢复。主动停止后保持停止。",
                Switch::new("limits-recover")
                    .accessibility_label("异常退出后恢复")
                    .checked(!settings.disable_recovery)
                    .on_change(cx.listener(|page, v: &bool, _, cx| {
                        let mut config = page.services.config_snapshot();
                        config.settings.disable_recovery = !*v;
                        let result = page
                            .services
                            .config_path
                            .as_deref()
                            .ok_or_else(|| "无法定位配置文件".to_string())
                            .and_then(|path| config::save_to(path, &config));
                        if result.is_ok() {
                            page.services.store_config(&config);
                        }
                        page.limits.feedback = Some(match result {
                            Ok(()) => ("异常恢复设置已生效".into(), Tone::Good),
                            Err(e) => (e, Tone::Bad),
                        });
                        cx.notify();
                    })),
                cx,
            ))
            .child(
                h_flex()
                    .items_center()
                    .gap_1()
                    .child(div().font_semibold().text_sm().child("高级运行参数"))
                    .child(
                        icon_button(
                            "limits-toggle",
                            if expanded {
                                IconName::ChevronDown
                            } else {
                                IconName::ChevronRight
                            },
                            if expanded {
                                "收起高级运行参数"
                            } else {
                                "展开高级运行参数"
                            },
                        )
                        .on_click(cx.listener(|page, _, window, cx| page.edit_limits(window, cx))),
                    ),
            );
        if expanded {
            group=group.child(div().text_xs().child("保存后下次启动网关生效。总超时优先。并发上限启用时，排队还受 64 MiB 请求体总量限制。"));
            for (i, input) in self.limits.inputs.iter().enumerate() {
                let (key, title, unit) = FIELDS[i];
                group = group.child(
                    h_flex()
                        .gap_3()
                        .flex_wrap()
                        .items_center()
                        .justify_between()
                        .child(
                            v_flex().child(title).child(
                                div()
                                    .text_xs()
                                    .text_color(cx.theme().muted_foreground)
                                    .child(format!(
                                        "{unit} · 已保存 {} · 默认 {}",
                                        saved[i], defaults[i]
                                    )),
                            ),
                        )
                        .child(
                            Input::new(input)
                                .id(format!("limits-{key}"))
                                .aria_label(title)
                                .w(px(96.)),
                        ),
                );
            }
            group = group.child(
                h_flex()
                    .flex_wrap()
                    .gap_2()
                    .child(
                        Button::new("limits-save")
                            .primary()
                            .label("保存参数")
                            .on_click(cx.listener(|page, _, _, cx| {
                                page.limits.feedback = Some(match page.save_limits(cx) {
                                    Ok(()) => {
                                        ("运行参数已保存，下次启动网关生效".into(), Tone::Good)
                                    }
                                    Err(e) => (e, Tone::Bad),
                                });
                                cx.notify();
                            })),
                    )
                    .child(Button::new("limits-default").label("恢复默认值").on_click(
                        cx.listener(move |page, _, window, cx| {
                            for (input, default) in page.limits.inputs.iter().zip(defaults) {
                                input.update(cx, |i, cx| {
                                    i.set_value(default.to_string(), window, cx)
                                });
                            }
                            page.limits.feedback =
                                Some(("已填入默认值，保存后应用".into(), Tone::Neutral));
                            cx.notify();
                        }),
                    )),
            );
        }
        group.when_some(self.limits.feedback.clone(), |group, (text, tone)| {
            group.child(
                div()
                    .id("limits-feedback")
                    .test_support()
                    .aria_label(text.clone())
                    .text_sm()
                    .text_color(theme::tone_color(tone, cx.theme()))
                    .child(text),
            )
        })
    }
}
