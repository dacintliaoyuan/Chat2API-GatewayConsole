//! Non-UI client for the gateway's temporary visible-text capture service.

use std::sync::{Mutex, OnceLock};

use serde::{Deserialize, Serialize};

use crate::gateway::ControlToken;

pub const CAPTURE_INSTANCE_HEADER: &str = "X-Desktop-Capture-Instance";
pub const CAPTURE_DURATIONS_MINUTES: [u64; 4] = [5, 15, 30, 60];
pub const DEFAULT_CAPTURE_MINUTES: u64 = 15;

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct CaptureStatus {
    pub active: bool,
    pub minutes: Option<u64>,
    pub started_at_ms: Option<i64>,
    pub expires_at_ms: Option<i64>,
    pub remaining_seconds: Option<i64>,
    pub retention_hours: u32,
    pub record_count: usize,
    #[serde(default)]
    pub total_bytes: u64,
    #[serde(default)]
    pub records: Vec<CaptureSummary>,
    pub storage_error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct CaptureSummary {
    pub id: String,
    pub created_at_ms: i64,
    pub model: String,
    pub protocol: String,
    pub state: String,
    pub response_status: Option<u16>,
    pub bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CaptureRecord {
    pub version: u32,
    pub id: String,
    pub created_at_ms: i64,
    pub finished_at_ms: Option<i64>,
    pub path: String,
    pub protocol: String,
    pub model: String,
    pub request_format: String,
    pub request_body: String,
    pub response_format: String,
    pub response_body: String,
    pub response_status: Option<u16>,
    pub state: String,
    pub request_truncated: bool,
    pub response_truncated: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CaptureStartupState {
    NotRequired,
    Checking,
    Ready(CaptureStatus),
    Unknown { reason: String },
}

pub struct CaptureStartup {
    state: Mutex<CaptureStartupState>,
}

impl CaptureStartup {
    pub fn new() -> Self {
        Self {
            state: Mutex::new(CaptureStartupState::NotRequired),
        }
    }

    pub fn state(&self) -> CaptureStartupState {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .clone()
    }

    fn begin(&self) {
        *self.state.lock().unwrap_or_else(|error| error.into_inner()) =
            CaptureStartupState::Checking;
    }

    fn ready(&self, status: CaptureStatus) {
        *self.state.lock().unwrap_or_else(|error| error.into_inner()) =
            CaptureStartupState::Ready(status);
    }

    pub fn mark_unknown(&self, reason: String) {
        *self.state.lock().unwrap_or_else(|error| error.into_inner()) =
            CaptureStartupState::Unknown { reason };
    }
}

impl Default for CaptureStartup {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Debug, Deserialize)]
struct DeletedRequest {
    deleted: bool,
}

#[derive(Clone)]
pub struct CaptureClient {
    base_url: String,
    token: ControlToken,
    instance_id: String,
    agent: ureq::Agent,
}

impl CaptureClient {
    pub fn new(base_url: impl Into<String>, control_token: ControlToken) -> Self {
        Self {
            base_url: base_url.into().trim_end_matches('/').to_string(),
            token: control_token,
            instance_id: current_instance_id().to_string(),
            agent: crate::local_http::agent(std::time::Duration::from_secs(5)),
        }
    }

    pub fn with_instance_id(
        base_url: impl Into<String>,
        control_token: ControlToken,
        instance_id: impl Into<String>,
    ) -> Result<Self, String> {
        let instance_id = instance_id.into();
        validate_instance_id(&instance_id)?;
        Ok(Self {
            base_url: base_url.into().trim_end_matches('/').to_string(),
            token: control_token,
            instance_id,
            agent: crate::local_http::agent(std::time::Duration::from_secs(5)),
        })
    }

    pub fn instance_id(&self) -> &str {
        &self.instance_id
    }

    pub fn status(&self) -> Result<CaptureStatus, String> {
        self.get("/admin/desktop/capture")
    }

    /// 日常轮询和重连只取运行状态，避免传输历史请求列表。
    pub fn state(&self) -> Result<CaptureStatus, String> {
        self.get("/admin/desktop/capture/state")
    }

    pub fn reconcile_startup(&self, startup: &CaptureStartup) {
        self.reconcile_with_retention(startup, None);
    }

    /// A new app session first ends any outstanding recording. Never perform
    /// retention cleanup using fallback values from an unreadable preference file.
    pub fn reconcile_with_retention(&self, startup: &CaptureStartup, hours: Option<u32>) {
        startup.begin();
        let result = self.state().and_then(|status| {
            let status = if status.active { self.stop()? } else { status };
            match hours {
                Some(hours) if hours != status.retention_hours => self.set_retention(hours),
                _ => Ok(status),
            }
        });
        match result {
            Ok(status) => startup.ready(status),
            Err(reason) => startup.mark_unknown(reason),
        }
    }

    pub fn start(&self, minutes: u64) -> Result<CaptureStatus, String> {
        if !CAPTURE_DURATIONS_MINUTES.contains(&minutes) {
            return Err("采集时长必须是 5、15、30 或 60 分钟".to_string());
        }
        let started: CaptureStatus = self.send_json(
            "POST",
            "/admin/desktop/capture/start",
            serde_json::json!({"minutes": minutes}),
        )?;
        if !started.active {
            return Ok(started);
        }
        match self.state() {
            Ok(status) => Ok(status),
            Err(reason) => {
                let stopped = self.stop();
                match stopped {
                    Ok(_) => Err(format!("采集已开启，但状态同步失败，已停止采集：{reason}")),
                    Err(stop_error) => Err(format!(
                        "采集已开启，但状态同步失败且无法停止：{reason}；{stop_error}"
                    )),
                }
            }
        }
    }

    pub fn stop(&self) -> Result<CaptureStatus, String> {
        self.send_empty("POST", "/admin/desktop/capture/stop")
    }

    pub fn set_retention(&self, hours: u32) -> Result<CaptureStatus, String> {
        if !(1..=720).contains(&hours) {
            return Err("临时正文保留时长必须在 1–720 小时".to_string());
        }
        self.send_json(
            "POST",
            "/admin/desktop/capture/retention",
            serde_json::json!({"hours": hours}),
        )
    }

    pub fn read_request(&self, id: &str) -> Result<CaptureRecord, String> {
        validate_request_id(id)?;
        self.request("GET", &format!("/admin/desktop/capture/requests/{id}"))
            .call()
            .map_err(|err| match err {
                ureq::Error::Status(404, response) => {
                    let (_, code) = crate::local_http::response_failure(404, response);
                    if code != Some("capture_not_found") {
                        return "读取临时正文失败，当前网关不支持这项操作。".to_string();
                    }
                    "本条请求没有可用的临时正文，可能未开启记录或已过期。".to_string()
                }
                ureq::Error::Transport(error)
                    if crate::local_http::transport_error(&error)
                        == crate::local_http::TransportError::UnconfirmedInstance =>
                {
                    crate::local_http::UnconfirmedInstance.to_string()
                }
                other => format!("读取临时正文失败，{}", self.error(other)),
            })
            .and_then(|response| {
                crate::local_http::read_json(response)
                    .map_err(|error| error.message("读取临时正文失败，正文格式无效。"))
            })
    }

    pub fn delete_request(&self, id: &str) -> Result<bool, String> {
        validate_request_id(id)?;
        let response = self
            .request("DELETE", &format!("/admin/desktop/capture/requests/{id}"))
            .call()
            .map_err(|error| self.error(error))?;
        crate::local_http::read_json::<DeletedRequest>(response)
            .map(|deleted| deleted.deleted)
            .map_err(|error| error.message("采集删除响应无效"))
    }

    fn get<T: for<'de> Deserialize<'de>>(&self, path: &str) -> Result<T, String> {
        let response = self
            .request("GET", path)
            .call()
            .map_err(|error| self.error(error))?;
        crate::local_http::read_json::<T>(response).map_err(|error| error.message("采集响应无效"))
    }

    fn send_json<T: for<'de> Deserialize<'de>>(
        &self,
        method: &str,
        path: &str,
        body: serde_json::Value,
    ) -> Result<T, String> {
        let response = self
            .request(method, path)
            .send_json(body)
            .map_err(|error| self.error(error))?;
        crate::local_http::read_json::<T>(response).map_err(|error| error.message("采集响应无效"))
    }

    fn send_empty<T: for<'de> Deserialize<'de>>(
        &self,
        method: &str,
        path: &str,
    ) -> Result<T, String> {
        let response = self
            .request(method, path)
            .call()
            .map_err(|error| self.error(error))?;
        crate::local_http::read_json::<T>(response).map_err(|error| error.message("采集响应无效"))
    }

    fn request(&self, method: &str, path: &str) -> ureq::Request {
        self.agent
            .request(method, &format!("{}{path}", self.base_url))
            .set("X-Admin-Control", self.token.expose())
            .set(CAPTURE_INSTANCE_HEADER, &self.instance_id)
    }

    fn error(&self, error: ureq::Error) -> String {
        match error {
            ureq::Error::Status(status, _) if (300..400).contains(&status) => {
                crate::local_http::redirect_error(status)
            }
            ureq::Error::Status(401 | 403, _) => "本机网关未能验证当前实例。".into(),
            ureq::Error::Status(404, _) => "当前网关不支持临时正文，请重启网关后重试。".into(),
            ureq::Error::Status(status, _) => {
                format!("网关返回 HTTP {status}，请检查本机网关与存储状态。")
            }
            ureq::Error::Transport(error) => {
                let failure = crate::local_http::transport_error(&error);
                if failure == crate::local_http::TransportError::Other {
                    "无法连接本机网关，请检查服务状态。".into()
                } else {
                    failure.message()
                }
            }
        }
    }
}

pub fn current_instance_id() -> &'static str {
    static INSTANCE_ID: OnceLock<String> = OnceLock::new();
    INSTANCE_ID.get_or_init(|| {
        let mut bytes = [0u8; 16];
        if getrandom::getrandom(&mut bytes).is_err() {
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|duration| duration.as_nanos())
                .unwrap_or(0);
            bytes.copy_from_slice(&now.to_le_bytes());
        }
        let mut text = String::with_capacity(32);
        for byte in bytes {
            text.push_str(&format!("{byte:02x}"));
        }
        text
    })
}

pub fn validate_instance_id(instance_id: &str) -> Result<(), String> {
    if instance_id.len() == 32
        && instance_id
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
    {
        Ok(())
    } else {
        Err("桌面实例 ID 必须是 32 位小写十六进制".to_string())
    }
}

fn validate_request_id(id: &str) -> Result<(), String> {
    validate_instance_id(id).map_err(|_| "请求 ID 必须是 32 位小写十六进制".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn client_with_transport(
        error: impl Fn() -> ureq::Error + Send + Sync + 'static,
    ) -> CaptureClient {
        let agent = ureq::AgentBuilder::new()
            .middleware(move |_: ureq::Request, _: ureq::MiddlewareNext<'_>| Err(error()))
            .build();
        CaptureClient {
            base_url: "http://127.0.0.1:0".to_string(),
            token: ControlToken::parse(&"ab".repeat(32)).unwrap(),
            instance_id: "0123456789abcdef0123456789abcdef".to_string(),
            agent,
        }
    }

    #[test]
    fn unconfirmed_instance_marker_is_not_reported_as_connection_failure() {
        let client = client_with_transport(|| {
            std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                crate::local_http::UnconfirmedInstance,
            )
            .into()
        });
        let marker = crate::local_http::UnconfirmedInstance.to_string();
        let status_error = client.status().expect_err("unconfirmed status must fail");
        assert_eq!(status_error, marker);
        let read_error = client
            .read_request("0123456789abcdef0123456789abcdef")
            .expect_err("unconfirmed read must fail");
        assert_eq!(read_error, marker);
        for leaked in [
            "127.0.0.1",
            "/admin/desktop/capture",
            "0123456789abcdef0123456789abcdef",
            "X-Admin-Control",
            "无法连接",
            "超时",
            "PermissionDenied",
            "Network Error",
        ] {
            assert!(
                !status_error.contains(leaked),
                "{leaked} leaked in {status_error}"
            );
            assert!(
                !read_error.contains(leaked),
                "{leaked} leaked in {read_error}"
            );
        }
    }

    #[test]
    fn transport_errors_keep_timeout_refusal_interruption_and_ordinary_semantics() {
        for (kind, expected) in [
            (std::io::ErrorKind::TimedOut, "连接本机网关超时"),
            (std::io::ErrorKind::WouldBlock, "连接本机网关超时"),
            (
                std::io::ErrorKind::ConnectionRefused,
                "无法连接本机网关（连接被拒绝）",
            ),
            (std::io::ErrorKind::ConnectionReset, "本机网关连接中断"),
            (std::io::ErrorKind::ConnectionAborted, "本机网关连接中断"),
            (std::io::ErrorKind::UnexpectedEof, "本机网关连接中断"),
            (
                std::io::ErrorKind::PermissionDenied,
                "无法连接本机网关，请检查服务状态。",
            ),
        ] {
            let client = client_with_transport(move || {
                std::io::Error::new(kind, "fixture-raw-transport-secret").into()
            });
            let error = client.status().expect_err("transport failure");
            assert_eq!(error, expected, "{kind:?}");
            assert!(!error.contains("未能确认本机网关归属"), "{error}");
            assert!(!error.contains("fixture-raw-transport-secret"), "{error}");
        }

        let client = client_with_transport(|| {
            std::io::Error::new(std::io::ErrorKind::TimedOut, "fixture-timeout-secret").into()
        });
        let error = client
            .read_request("0123456789abcdef0123456789abcdef")
            .expect_err("timeout read must fail");
        assert_eq!(error, "读取临时正文失败，连接本机网关超时");
        assert!(!error.contains("fixture-timeout-secret"), "{error}");
    }

    #[test]
    fn http_errors_keep_their_semantics() {
        let client = client_with_transport(|| {
            std::io::Error::new(std::io::ErrorKind::PermissionDenied, "fixture").into()
        });
        let response = ureq::Response::new(302, "Found", "").unwrap();
        assert_eq!(
            client.error(ureq::Error::Status(302, response)),
            "已拒绝重定向（HTTP 302）"
        );
        let response = ureq::Response::new(401, "Unauthorized", "").unwrap();
        assert_eq!(
            client.error(ureq::Error::Status(401, response)),
            "本机网关未能验证当前实例。"
        );
        let response = ureq::Response::new(404, "Not Found", "").unwrap();
        assert_eq!(
            client.error(ureq::Error::Status(404, response)),
            "当前网关不支持临时正文，请重启网关后重试。"
        );
        let response = ureq::Response::new(503, "Service Unavailable", "").unwrap();
        assert_eq!(
            client.error(ureq::Error::Status(503, response)),
            "网关返回 HTTP 503，请检查本机网关与存储状态。"
        );
    }
}
