//! Tray notifications for the two states that need the operator (#175).
//!
//! The app only notifies while the window is hidden. A routine automatic
//! re-login is progress, not an operator task, so it stays silent. The tracker
//! remembers the last posted state so a low-frequency poll cannot repeat the same
//! notification.

use gpui_kit::SystemNotification;

use crate::account::{self, AuthStatus};
use crate::app::services::GatewayInstanceBinding;

/// One notification the shell posts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notification {
    pub tag: &'static str,
    pub title: String,
    pub body: String,
}

impl Notification {
    pub fn system(&self) -> SystemNotification {
        SystemNotification {
            tag: self.tag.into(),
            title: self.title.clone().into(),
            body: self.body.clone().into(),
            actions: Vec::new(),
        }
    }
}

/// Whether the gateway is waiting for the operator to approve a Duo push.
pub fn duo_waiting(auth: &AuthStatus) -> bool {
    auth.phase.as_deref() == Some("awaiting_duo")
        || auth.manual_reason.as_deref() == Some("duo_prompt_waiting")
}

/// The notification for one auth state, or `None` when no operator action is
/// needed.
///
/// `paused` means the main window is hidden; a visible window already shows the
/// same state in the account card.
pub fn notification_for(auth: &AuthStatus, paused: bool) -> Option<Notification> {
    if !paused {
        return None;
    }
    if auth.manual_reason.as_deref() == Some("duo_prompt_waiting") {
        return Some(Notification {
            tag: "um-desktop-duo-wait",
            title: "UM 登录等待 Duo 确认".to_string(),
            body: "自动登录正在等待本人批准 Duo 推送，请在手机上确认。".to_string(),
        });
    }
    if auth.credentials_rejected() {
        return Some(Notification {
            tag: "um-password",
            title: "UM 账号密码被拒绝".into(),
            body: "请检查并更新本机保存的账号密码。".into(),
        });
    }
    if account::manual_takeover_status(auth) {
        let reason = auth
            .manual_reason
            .as_deref()
            .map(account::manual_reason_label)
            .unwrap_or_else(|| "UM 登录需要人工接管".to_string());
        return Some(Notification {
            tag: "um-desktop-manual-takeover",
            title: "UM 登录需要人工接管".to_string(),
            body: reason,
        });
    }
    None
}

/// Remembers the last notification so the same state is not posted twice.
#[derive(Debug, Default)]
pub struct NotificationTracker {
    last: Option<Notification>,
    last_round: Option<u64>,
    last_instance: Option<GatewayInstanceBinding>,
}

impl NotificationTracker {
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns the notification to post, or `None` when this state was already
    /// posted or needs no operator action.
    pub fn update(&mut self, auth: &AuthStatus, paused: bool) -> Option<Notification> {
        self.update_for_instance(auth, None, paused)
    }

    pub fn update_for_instance(
        &mut self,
        auth: &AuthStatus,
        instance: Option<GatewayInstanceBinding>,
        paused: bool,
    ) -> Option<Notification> {
        let next = notification_for(auth, true);
        if self.last_round != auth.round || self.last_instance != instance {
            self.last = None;
            self.last_round = auth.round;
            self.last_instance = instance;
        }
        if !paused && next.is_some() {
            return None;
        }
        if next == self.last {
            return None;
        }
        self.last = next.clone();
        next
    }

    pub fn last(&self) -> Option<&Notification> {
        self.last.as_ref()
    }
}

use super::{evidence, ConsoleApp, Page, ShellEvent};
use gpui_kit::Context;
pub(super) fn failed_request(line: &str) -> Option<(i64, String)> {
    let row: serde_json::Value = serde_json::from_str(line).ok()?;
    let status = row["status"].as_str()?;
    if matches!(
        status,
        "ok" | "success" | "cancelled" | "client_disconnected" | "unknown"
    ) || status.ends_with("_retried")
    {
        return None;
    }
    let id = row["request_id"].as_str()?;
    if id.len() != 32 || !id.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    Some((
        chrono::DateTime::parse_from_rfc3339(row["time"].as_str()?)
            .ok()?
            .timestamp_millis(),
        id.into(),
    ))
}
impl ConsoleApp {
    pub(super) fn register_notification_actions(&mut self, cx: &mut Context<Self>) {
        let app = cx.entity().downgrade();
        let handle = self.window_handle;
        cx.on_system_notification_response(move |response, cx| {
            let (Some(app), Some(window)) = (app.upgrade(), handle) else {
                return;
            };
            let _ = window.update(cx, |_, w, cx| {
                app.update(cx, |app, cx| {
                    app.handle_shell_event(ShellEvent::TrayShow, w, cx);
                    w.activate_window();
                    match response.tag.as_ref() {
                        "tray-guide" => {}
                        "batch" => {
                            app.set_page_inner(Page::Models, cx);
                            app.models.update(cx, |models, cx| models.show_history(cx));
                        }
                        tag if tag.starts_with("request_failed:") => {
                            let id = &tag["request_failed:".len()..];
                            if id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit()) {
                                app.open_evidence(evidence::Target::Request(id.to_string()), w, cx);
                            }
                        }
                        "um-password" => {
                            if app
                                .auth_status
                                .as_ref()
                                .is_some_and(|auth| auth.credentials_rejected())
                            {
                                app.open_recovery(w, cx);
                            }
                        }
                        tag if tag.starts_with("um-desktop-duo-wait")
                            || tag.starts_with("um-desktop-manual-takeover") =>
                        {
                            if let Some(round) =
                                tag.split_once(':').and_then(|(_, n)| n.parse::<u64>().ok())
                            {
                                app.open_evidence(
                                    evidence::Target::Login { round, key: None },
                                    w,
                                    cx,
                                );
                            } else {
                                app.set_page_inner(Page::Overview, cx);
                            }
                        }
                        _ => app.set_page_inner(Page::Overview, cx),
                    }
                })
            });
        });
    }
    pub(super) fn post_notice(
        &self,
        key: &'static str,
        title: &str,
        body: &str,
        cx: &gpui_kit::App,
    ) {
        if self
            .services
            .config_snapshot()
            .settings
            .notifications
            .allows(key)
        {
            cx.show_system_notification(
                Notification {
                    tag: key,
                    title: title.into(),
                    body: body.into(),
                }
                .system(),
            );
        }
    }
    pub(super) fn observe_service(
        &mut self,
        health: Option<&serde_json::Value>,
        failure: Option<(i64, String)>,
        cx: &mut Context<Self>,
    ) {
        use crate::gateway::GatewayState;
        let status = self
            .services
            .gateway
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .state
            .clone();
        let failed = matches!(
            status,
            GatewayState::StartFailed { .. }
                | GatewayState::HealthTimeout { .. }
                | GatewayState::SetupFailed { .. }
        );
        if failed && !self.gateway_failed {
            self.post_notice("gateway_failed", "网关恢复失败", "打开总览查看原因", cx);
        }
        if health.is_some() && self.gateway_failed && !failed {
            self.post_notice("gateway_restored", "网关已恢复", "本机服务已可访问", cx);
        }
        if failed || health.is_some() || matches!(status, GatewayState::Stopped) {
            self.gateway_failed = failed;
        }
        match health.and_then(|h| h["upstream_reachability"]["state"].as_str()) {
            Some("ok") => self.upstream_failures = 0,
            Some("unknown") | None => (),
            Some(_) => {
                self.upstream_failures = self.upstream_failures.saturating_add(1);
                if self.upstream_failures == 2 {
                    self.post_notice(
                        "upstream",
                        "上游持续不可用",
                        "连续两次检查未恢复，请查看上游状态",
                        cx,
                    );
                }
            }
        }
        if let Some((at, id)) = failure {
            if at >= self.monitoring_since && self.last_failed_request.as_ref() != Some(&id) {
                if self
                    .services
                    .config_snapshot()
                    .settings
                    .notifications
                    .allows("request_failed")
                {
                    let mut notice = Notification {
                        tag: "request_failed",
                        title: "模型请求失败".into(),
                        body: "点击查看请求诊断".into(),
                    }
                    .system();
                    notice.tag = format!("request_failed:{id}").into();
                    cx.show_system_notification(notice);
                }
                self.last_failed_request = Some(id);
            }
        }
    }
}
