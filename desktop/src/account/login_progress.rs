//! 前台只翻译已知登录阶段。页面内容、账号和网关原始错误均不进入进度提示。
use super::{AuthState, AuthStatus};
use chrono::{DateTime, Local};
use serde_json::Value;

pub(super) const NOTICE_TITLE: &str = "UMPASS 页面有提示";
pub(super) const NOTICE_ACTION: &str = "请使用浏览器登录查看并处理";
const ATTEMPT_LIMIT: &str = "reauth_refused:global_attempt_cap";

/// 向上取整，避免在服务器仍限制的最后一秒引导用户再次提交。
pub(super) fn retry_at(body: &Value) -> Option<DateTime<Local>> {
    if body["state"] != "needs_login" || body["error"] != ATTEMPT_LIMIT {
        return None;
    }
    let at = body["recovery"]["next_attempt_epoch"].as_f64()?;
    if !at.is_finite() || at <= 0.0 {
        return None;
    }
    DateTime::from_timestamp(at.ceil() as i64, 0).map(|time| time.with_timezone(&Local))
}

impl AuthStatus {
    pub(crate) fn limit_message(&self) -> Option<String> {
        if self.state != AuthState::NeedsLogin || self.error.as_deref() != Some(ATTEMPT_LIMIT) {
            return None;
        }
        let now = Local::now();
        let when = match self.retry_at {
            Some(at) if at <= now => return None,
            Some(at) if at.date_naive() == now.date_naive() => {
                at.format("在 %H:%M:%S 后").to_string()
            }
            Some(at) => at.format("在 %m 月 %d 日 %H:%M:%S 后").to_string(),
            None => "稍后".to_string(),
        };
        Some(format!(
            "登录次数已达上限。账号和浏览器登录共用次数，请{when}再试。"
        ))
    }

    /// 标题和下一步分开，让短暂跳转与真正等待本人操作有不同提示。
    pub(crate) fn login_step(&self, browser: bool) -> (&'static str, &'static str) {
        let phase = self.phase.as_deref();
        let reason = self.manual_reason.as_deref();
        match (phase, reason) {
            (_, Some("duo_prompt_waiting")) => (
                "等待你确认 Duo",
                "请在手机上确认本次登录，完成后会自动继续。",
            ),
            (Some("awaiting_duo"), _) => (
                "正在检查 Duo 验证状态",
                "有些设备会自动通过。需要你确认时，这里会提示。",
            ),
            (Some("receiving_session"), _) => (
                "正在接收 UM 登录结果",
                "已返回 UM，页面加载完成后会自动继续。",
            ),
            (Some("verifying_login"), _) => (
                "正在核验登录结果",
                "已收到登录信息，正在确认能否访问 UM 服务。",
            ),
            (_, Some("umpass_mfa_required")) => ("需要额外验证", "请按 UM 页面上的提示完成验证。"),
            (Some("umpass_form_notice"), _) | (_, Some("umpass_form_notice")) => {
                (NOTICE_TITLE, NOTICE_ACTION)
            }
            (Some("browser_input"), _) => (
                "请在浏览器中登录",
                "在打开的 Edge 窗口中填写并提交，完成后会自动返回。",
            ),
            (Some("browser_correction"), _) => (
                "请查看浏览器中的登录提示",
                "请在同一个 Edge 窗口中检查并更正，随后继续登录。",
            ),
            (Some("umpass_submitted"), _) => {
                ("正在等待 UMPASS 返回结果", "登录表单已提交，请勿重复提交。")
            }
            (Some("umpass_form"), _) if !browser => {
                ("正在填写 UMPASS 登录表单", "正在核对登录页面和账号。")
            }
            (Some("openwebui_clicked"), _) => (
                "正在转到 UMPASS",
                "已进入 UM 登录流程，正在等待账号登录页。",
            ),
            (Some("opening_login_page"), _) => {
                ("正在打开 UM 登录页", "正在连接 UM 服务并查找登录入口。")
            }
            (Some("opening_browser"), _) if browser => {
                ("正在打开 Edge", "浏览器窗口打开后，请在窗口中完成登录。")
            }
            (Some("opening_browser"), _) => {
                ("正在启动登录浏览器", "本次登录将在后台检查 UM 会话。")
            }
            (Some("manual_takeover"), _) if browser => {
                ("请在浏览器中继续", "查看 Edge 窗口中的提示并完成操作。")
            }
            (_, _) if browser => ("正在等待浏览器登录", "如果 Edge 已打开，请在该窗口中继续。"),
            _ => ("正在准备 UM 登录", "正在等待本机网关报告登录进度。"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn steps_follow_observed_evidence_and_never_echo_the_page() {
        for (phase, reason, expected, action) in [
            ("opening_browser", None, "启动登录浏览器", "后台"),
            ("opening_login_page", None, "打开 UM 登录页", "登录入口"),
            ("openwebui_clicked", None, "转到 UMPASS", "账号登录页"),
            ("umpass_form", None, "填写 UMPASS", "核对"),
            ("umpass_submitted", None, "等待 UMPASS", "已提交"),
            ("umpass_form_notice", None, "UMPASS", "浏览器"),
            (
                "umpass_submitted",
                Some("umpass_form_notice"),
                "UMPASS",
                "浏览器",
            ),
            ("awaiting_duo", None, "检查 Duo", "自动通过"),
            (
                "awaiting_duo",
                Some("duo_prompt_waiting"),
                "等待你确认 Duo",
                "手机",
            ),
            ("receiving_session", None, "接收 UM 登录结果", "自动"),
            ("verifying_login", None, "核验登录结果", "访问"),
            ("browser_input", None, "浏览器中登录", "Edge"),
            (
                "browser_input",
                Some("umpass_mfa_required"),
                "额外验证",
                "验证",
            ),
            ("browser_correction", None, "浏览器中的登录提示", "更正"),
            ("untrusted_field", None, "准备 UM 登录", "本机网关"),
        ] {
            let status = AuthStatus::parse(&json!({
                "state":"logging_in", "label":"TEST-SECRET",
                "login":{"phase": phase, "manual_reason":reason, "detail":"TEST-SECRET"}
            }))
            .unwrap();
            let (title, hint) = status.login_step(phase.starts_with("browser_"));
            assert!(
                title.contains(expected) && hint.contains(action),
                "{phase}: {title} / {hint}"
            );
            assert!(!title.contains("TEST-") && !hint.contains("TEST-"));
            assert_eq!(hint.contains("手机"), reason == Some("duo_prompt_waiting"));
            if phase != "awaiting_duo" {
                assert!(!title.contains("Duo") && !hint.contains("Duo"));
            }
        }
    }

    #[test]
    fn umpass_form_notice_has_one_safe_explanation_for_each_wire_format() {
        for body in [
            json!({"state":"failed","error":"umpass_form_notice"}),
            json!({"state":"failed","error":"manual_takeover_required:umpass_form_notice"}),
            json!({"state":"failed","login":{"manual_reason":"umpass_form_notice"}}),
        ] {
            let status = AuthStatus::parse(&body).unwrap();
            let text = status.manual_reason_label().expect("应提示用浏览器处理");
            assert!(text.contains("浏览器") && !text.contains("密码"));
            assert!(!status.credentials_rejected());
        }
        let other = AuthStatus::parse(&json!({"state":"failed","error":"TEST-PRIVATE"})).unwrap();
        assert!(other.manual_reason_label().is_none());
    }

    #[test]
    fn limit_requires_a_real_refusal_and_expires_without_a_login_request() {
        let future = Local::now().timestamp() + 180;
        let mut body = json!({"state": "needs_login", "label":"需要登录",
            "recovery":{"state":"waiting","next_attempt_epoch":future as f64 + 0.25}});
        assert!(AuthStatus::parse(&body).unwrap().limit_message().is_none());
        body["error"] = json!(ATTEMPT_LIMIT);
        let status = AuthStatus::parse(&body).unwrap();
        let at = status.retry_at.unwrap();
        assert_eq!(at.timestamp(), future + 1);
        let text = status.limit_message().unwrap();
        assert!(text.contains(&at.format("%H:%M:%S").to_string()));
        assert!(!text.contains("Duo") && !text.contains("自动重登"));
        body["recovery"]["next_attempt_epoch"] = json!(future - 300);
        let older = AuthStatus::parse(&body).unwrap();
        assert!(older.limit_message().is_none());
        body["recovery"]["next_attempt_epoch"] = Value::Null;
        assert!(AuthStatus::parse(&body)
            .unwrap()
            .limit_message()
            .unwrap()
            .contains("稍后"));
        body["state"] = json!("valid");
        assert!(AuthStatus::parse(&body).unwrap().limit_message().is_none());
    }
}
