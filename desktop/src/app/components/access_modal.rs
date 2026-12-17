//! The client access modal (#174): four copyable setup snippets and one
//! controlled loopback connectivity probe.
//!
//! The snippets are generated from the current gateway port every time the modal
//! opens, so a port switch is reflected on the next open. The probe only calls
//! `GET <base>/v1/models`; this module never reads or writes any external
//! client's configuration file.

use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui_kit::base::StyledExt as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{h_flex, v_flex, ActiveTheme as _, Disableable as _, WindowExt as _};
use gpui_kit::prelude::*;
use gpui_kit::TestSupportExt as _;
use gpui_kit::{
    div, px, Context, Entity, Hsla, IntoElement, ParentElement, Render, Styled, Window,
};
use serde_json::Value;

use crate::access_info::{AccessInfoReader as _, HttpAccessInfoReader};
use crate::app::components::copy_button::CopyButton;
use crate::app::services::Services;

/// One client setup snippet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Snippet {
    pub title: &'static str,
    pub language: &'static str,
    pub body: String,
}

/// One local connectivity probe result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProbeReport {
    pub ok: bool,
    pub status: Option<u16>,
    pub elapsed_ms: u128,
    pub detail: String,
}

/// The loopback probe seam; the window tests inject a fake.
pub trait ConnectivityProbe: Send + Sync {
    fn check(&self, base_url: &str) -> Result<ProbeReport, String>;
}

/// The production probe: one short `GET <base>/v1/models`.
pub struct HttpConnectivityProbe {
    agent: ureq::Agent,
    timeout: Duration,
}

impl HttpConnectivityProbe {
    pub fn new() -> Self {
        Self::with_timeout(Duration::from_secs(3))
    }

    pub fn with_timeout(timeout: Duration) -> Self {
        Self {
            agent: crate::local_http::agent(timeout),
            timeout,
        }
    }

    pub fn timeout(&self) -> Duration {
        self.timeout
    }
}

impl Default for HttpConnectivityProbe {
    fn default() -> Self {
        Self::new()
    }
}

impl ConnectivityProbe for HttpConnectivityProbe {
    fn check(&self, base_url: &str) -> Result<ProbeReport, String> {
        let url = format!("{}/v1/models", base_url.trim_end_matches('/'));
        let started = Instant::now();
        match self.agent.get(&url).call() {
            Ok(response) => Ok(report_for_status(
                response.status(),
                started.elapsed().as_millis(),
            )),
            Err(ureq::Error::Status(status, _)) => {
                Ok(report_for_status(status, started.elapsed().as_millis()))
            }
            Err(ureq::Error::Transport(error)) => Err(transport_failure(&error)),
        }
    }
}

/// Maps one HTTP status to the visible probe result.
pub fn report_for_status(status: u16, elapsed_ms: u128) -> ProbeReport {
    if (200..300).contains(&status) {
        ProbeReport {
            ok: true,
            status: Some(status),
            elapsed_ms,
            detail: format!("连接成功（HTTP {status}）"),
        }
    } else if (300..400).contains(&status) {
        ProbeReport {
            ok: false,
            status: Some(status),
            elapsed_ms,
            detail: crate::local_http::redirect_error(status),
        }
    } else if status == 401 || status == 403 {
        ProbeReport {
            ok: false,
            status: Some(status),
            elapsed_ms,
            detail: "认证未就绪（网关要求调用密钥）".to_string(),
        }
    } else {
        ProbeReport {
            ok: false,
            status: Some(status),
            elapsed_ms,
            detail: format!("网关返回 HTTP {status}"),
        }
    }
}

fn transport_failure(error: &ureq::Transport) -> String {
    match error.kind() {
        ureq::ErrorKind::ConnectionFailed => "本机网关未运行（连接被拒绝）".to_string(),
        ureq::ErrorKind::Io => "连接本机网关超时或中断".to_string(),
        _ => format!("无法连接本机网关：{error}"),
    }
}

/// The four setup snippets for the current gateway port.
///
/// A loopback instance without a local API key gets a comment instead of a key
/// line; no snippet ever contains a real key.
pub fn snippets(port: u16, key_required: bool) -> Vec<Snippet> {
    let base = format!("http://127.0.0.1:{port}");
    let v1 = format!("{base}/v1");
    let key_line = if key_required {
        "<你的调用密钥>".to_string()
    } else {
        "# 本机回环当前不要求调用密钥".to_string()
    };
    let claude_key = if key_required {
        format!("ANTHROPIC_API_KEY={key_line}")
    } else {
        key_line.clone()
    };
    let openai_key = if key_required {
        format!("OPENAI_API_KEY={key_line}")
    } else {
        key_line.clone()
    };
    let sdk_key = if key_required {
        "    api_key=\"<你的调用密钥>\",".to_string()
    } else {
        "    # 本机回环当前不要求调用密钥".to_string()
    };
    let curl_command = if key_required {
        format!("curl -s {v1}/models \\\n  -H \"Authorization: Bearer <你的调用密钥>\"")
    } else {
        format!("curl -s {v1}/models\n# 本机回环当前不要求调用密钥")
    };

    vec![
        Snippet {
            title: "通用 OpenAI 兼容",
            language: "env",
            body: format!(
                "OPENAI_BASE_URL={v1}\n{openai_key}\n# 在支持 OpenAI 兼容接口的客户端里，把 Base URL 填成上面的地址；模型 ID 用模型目录里的 ID。"
            ),
        },
        Snippet {
            title: "Claude Code",
            language: "env",
            body: format!(
                "ANTHROPIC_BASE_URL={base}\n{claude_key}\n# Claude Code 会把 /v1/messages 请求发到这个地址。"
            ),
        },
        Snippet {
            title: "Codex / OpenAI SDK",
            language: "python",
            body: format!(
                "OPENAI_BASE_URL={v1}\n{openai_key}\nfrom openai import OpenAI\n\nclient = OpenAI(\n    base_url=\"{v1}\",\n{sdk_key}\n)"
            ),
        },
        Snippet {
            title: "curl 自测",
            language: "bash",
            body: curl_command,
        },
    ]
}

/// Reads the gateway's `key_state` from one `/admin/connection` payload.
///
/// A missing or unknown value returns `None` so the caller keeps the
/// conservative "key required" default instead of claiming no key is needed.
pub fn key_required_from_connection(payload: &Value) -> Option<bool> {
    match payload.get("key_state").and_then(Value::as_str) {
        Some("not_required") => Some(false),
        Some("required") => Some(true),
        _ => None,
    }
}

enum ProbeState {
    Idle,
    Running,
    Done(ProbeReport),
    Failed(String),
}

pub struct AccessModal {
    services: Arc<Services>,
    inline: bool,
    probe: Arc<dyn ConnectivityProbe>,
    key_required: bool,
    snippets: Vec<Snippet>,
    copy_buttons: Vec<Entity<CopyButton>>,
    base_url: String,
    probe_state: ProbeState,
}

impl AccessModal {
    pub fn new(
        cx: &mut Context<Self>,
        services: Arc<Services>,
        probe: Arc<dyn ConnectivityProbe>,
    ) -> Self {
        let port = services.port.load(Ordering::SeqCst);
        let snippets = snippets(port, true);
        let copy_buttons = snippets
            .iter()
            .enumerate()
            .map(|(index, snippet)| {
                cx.new(|cx| {
                    CopyButton::new(
                        format!("access-modal-copy-{index}"),
                        snippet.body.clone(),
                        cx,
                    )
                    .named(format!("复制 {} 配置", snippet.title))
                })
            })
            .collect();
        Self {
            base_url: services.base_url(),
            inline: false,
            services,
            probe,
            key_required: true,
            snippets,
            copy_buttons,
            probe_state: ProbeState::Idle,
        }
    }

    /// Uses the confirmed key state; the settings page passes
    /// `key_state == "not_required"` here before opening.
    pub fn with_key_required(mut self, key_required: bool) -> Self {
        self.key_required = key_required;
        self
    }

    /// Renders inside the settings page's own overlay instead of a dialog.
    pub fn with_inline(mut self, inline: bool) -> Self {
        self.inline = inline;
        self
    }

    pub fn set_key_required(&mut self, key_required: bool, cx: &mut Context<Self>) {
        if self.key_required == key_required {
            return;
        }
        self.key_required = key_required;
        self.refresh_snippets(cx);
    }

    /// Regenerates the snippets from the current port and resets the probe.
    ///
    /// The settings page's inline overlay calls this on every open, so a port
    /// switch is reflected the next time the modal is shown.
    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        self.refresh_snippets(cx);
        self.probe_state = ProbeState::Idle;
        self.refresh_key_state(cx);
        cx.notify();
    }

    /// Opens the dialog. Every open regenerates the snippets from the current
    /// port and resets the probe result.
    pub fn open(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.refresh(cx);
        let modal = cx.entity();
        window.open_dialog(cx, move |dialog, _, _| {
            dialog
                .title(
                    h_flex()
                        .w_full()
                        .justify_between()
                        .child("客户端接入配置")
                        .child(
                            div()
                                .id("access-modal-close")
                                .test_support()
                                .aria_label("关闭")
                                .child(
                                    super::icon_button(
                                        "access-modal-close-button",
                                        gpui_kit::component::IconName::Close,
                                        "关闭接入配置",
                                    )
                                    .on_click(|_, window, cx| window.close_dialog(cx)),
                                ),
                        ),
                )
                .width(px(680.))
                .close_button(false)
                .child(modal.clone())
        });
        cx.notify();
    }

    fn refresh_snippets(&mut self, cx: &mut Context<Self>) {
        let port = self.services.port.load(Ordering::SeqCst);
        self.base_url = self.services.base_url();
        self.snippets = snippets(port, self.key_required);
        for (button, snippet) in self.copy_buttons.iter().zip(&self.snippets) {
            button.update(cx, |button, cx| {
                button.set_text(snippet.body.clone(), cx);
            });
        }
    }

    fn refresh_key_state(&mut self, cx: &mut Context<Self>) {
        if !self.services.gateway_running() {
            return;
        }
        let token = match self.services.control_token() {
            Ok(token) => token,
            Err(_) => return,
        };
        let base = self.services.base_url();
        let reader = HttpAccessInfoReader::new();
        cx.spawn(async move |this, cx| {
            let key_required = cx
                .background_spawn(async move {
                    reader
                        .read_connection(&base, &token)
                        .ok()
                        .and_then(|payload| key_required_from_connection(&payload))
                })
                .await;
            if let Some(key_required) = key_required {
                this.update(cx, |modal, cx| {
                    modal.set_key_required(key_required, cx);
                })
                .ok();
            }
        })
        .detach();
    }

    fn run_probe(&mut self, cx: &mut Context<Self>) {
        if matches!(self.probe_state, ProbeState::Running) {
            return;
        }
        self.probe_state = ProbeState::Running;
        let probe = Arc::clone(&self.probe);
        let base = self.services.base_url();
        cx.spawn(async move |this, cx| {
            let result = cx.background_spawn(async move { probe.check(&base) }).await;
            this.update(cx, |modal, cx| {
                modal.probe_state = match result {
                    Ok(report) => ProbeState::Done(report),
                    Err(reason) => ProbeState::Failed(reason),
                };
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn probe_text(&self) -> String {
        match &self.probe_state {
            ProbeState::Idle => "尚未测试".to_string(),
            ProbeState::Running => "正在测试…".to_string(),
            ProbeState::Done(report) if report.ok => {
                let status = report
                    .status
                    .map(|status| format!("HTTP {status}"))
                    .unwrap_or_else(|| "无状态码".to_string());
                format!("连接成功 · {status} · {} ms", report.elapsed_ms)
            }
            ProbeState::Done(report) => {
                let status = report
                    .status
                    .map(|status| format!("HTTP {status}"))
                    .unwrap_or_else(|| "无状态码".to_string());
                if report.detail.is_empty() {
                    format!("连接失败 · {status} · {} ms", report.elapsed_ms)
                } else {
                    format!(
                        "连接失败 · {} · {status} · {} ms",
                        report.detail, report.elapsed_ms
                    )
                }
            }
            ProbeState::Failed(reason) => format!("连接失败：{reason}"),
        }
    }

    fn probe_tone(&self, cx: &mut Context<Self>) -> Hsla {
        match &self.probe_state {
            ProbeState::Done(report) if report.ok => cx.theme().success,
            ProbeState::Done(_) | ProbeState::Failed(_) => cx.theme().danger,
            ProbeState::Idle | ProbeState::Running => cx.theme().muted_foreground,
        }
    }
}

impl Render for AccessModal {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mono = cx.theme().mono_font_family.clone();
        let muted = cx.theme().muted_foreground;
        let probe_text = self.probe_text();
        let probe_tone = self.probe_tone(cx);
        let running = matches!(self.probe_state, ProbeState::Running);
        let base = self.base_url.clone();
        let mut snippet_rows = Vec::with_capacity(self.snippets.len());
        for (index, snippet) in self.snippets.iter().enumerate() {
            let copy = self.copy_buttons.get(index).cloned();
            snippet_rows.push(
                v_flex()
                    .id(format!("access-modal-snippet-{index}"))
                    .test_support()
                    .aria_label(snippet.title)
                    .gap_2()
                    .p_3()
                    .rounded_lg()
                    .bg(cx.theme().secondary)
                    .child(
                        h_flex()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .child(div().text_sm().font_semibold().child(snippet.title))
                            .child(
                                h_flex()
                                    .gap_1()
                                    .child(
                                        div().text_xs().text_color(muted).child(snippet.language),
                                    )
                                    .children(copy),
                            ),
                    )
                    .child(
                        div()
                            .id(format!("access-modal-body-{index}"))
                            .test_support()
                            .aria_label(snippet.body.clone())
                            .font_family(mono.clone())
                            .text_xs()
                            .child(snippet.body.clone()),
                    ),
            );
        }

        v_flex()
            .id("access-modal")
            .test_support()
            .aria_label("客户端接入配置")
            .w_full()
            .min_w_0()
            .gap_2()
            .child(
                h_flex()
                    .gap_1()
                    .flex_wrap()
                    .child(
                        div()
                            .id("access-modal-address")
                            .test_support()
                            .aria_label(base.clone())
                            .font_family(mono.clone())
                            .text_sm()
                            .child(base),
                    )
                    .child(super::info_button(
                        "access-address-info",
                        "接入配置说明",
                        "片段按当前网关地址生成。复制不会读取或修改其他客户端的配置文件。",
                    )),
            )
            .child(
                h_flex()
                    .items_center()
                    .gap_3()
                    .flex_wrap()
                    .child(
                        div()
                            .id("access-modal-probe")
                            .test_support()
                            .aria_label("一键本地连通自测")
                            .child(
                                Button::new("access-modal-probe-button")
                                    .primary()
                                    .label("一键本地连通自测")
                                    .disabled(running)
                                    .on_click(cx.listener(|this, _, _, cx| this.run_probe(cx))),
                            ),
                    )
                    .when(!matches!(self.probe_state, ProbeState::Idle), |row| {
                        row.child(
                            div()
                                .id("access-modal-probe-status")
                                .test_support()
                                .aria_label(probe_text.clone())
                                .text_sm()
                                .text_color(probe_tone)
                                .child(probe_text),
                        )
                    }),
            )
            .child(
                div()
                    .id("access-modal-snippets-scroll")
                    .when(self.inline, |snippets| {
                        snippets.max_h(px(380.)).overflow_y_scroll()
                    })
                    .child(
                        v_flex()
                            .id("access-modal-snippets")
                            .test_support()
                            .aria_label("配置片段")
                            .gap_3()
                            .children(snippet_rows),
                    ),
            )
    }
}
