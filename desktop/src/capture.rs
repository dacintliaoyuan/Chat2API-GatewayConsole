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
    pub total_bytes: u64,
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

#[derive(Debug, Deserialize)]
struct DeletedAll {
    deleted: usize,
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
            agent: ureq::AgentBuilder::new()
                .timeout(std::time::Duration::from_secs(5))
                .build(),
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
            agent: ureq::AgentBuilder::new()
                .timeout(std::time::Duration::from_secs(5))
                .build(),
        })
    }

    pub fn instance_id(&self) -> &str {
        &self.instance_id
    }

    pub fn status(&self) -> Result<CaptureStatus, String> {
        self.get("/admin/desktop/capture")
    }

    pub fn reconcile_startup(&self, startup: &CaptureStartup) {
        startup.begin();
        match self.status() {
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
        match self.status() {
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
        self.get(&format!("/admin/desktop/capture/requests/{id}"))
    }

    pub fn delete_request(&self, id: &str) -> Result<bool, String> {
        validate_request_id(id)?;
        let response = self
            .request("DELETE", &format!("/admin/desktop/capture/requests/{id}"))
            .call()
            .map_err(|error| self.error(error))?;
        response
            .into_json::<DeletedRequest>()
            .map(|deleted| deleted.deleted)
            .map_err(|error| format!("采集删除响应无效：{error}"))
    }

    pub fn delete_all(&self) -> Result<usize, String> {
        let response = self
            .request("POST", "/admin/desktop/capture/delete-all")
            .call()
            .map_err(|error| self.error(error))?;
        response
            .into_json::<DeletedAll>()
            .map(|deleted| deleted.deleted)
            .map_err(|error| format!("采集清理响应无效：{error}"))
    }

    fn get<T: for<'de> Deserialize<'de>>(&self, path: &str) -> Result<T, String> {
        self.request("GET", path)
            .call()
            .map_err(|error| self.error(error))?
            .into_json::<T>()
            .map_err(|error| format!("采集响应无效：{error}"))
    }

    fn send_json<T: for<'de> Deserialize<'de>>(
        &self,
        method: &str,
        path: &str,
        body: serde_json::Value,
    ) -> Result<T, String> {
        self.request(method, path)
            .send_json(body)
            .map_err(|error| self.error(error))?
            .into_json::<T>()
            .map_err(|error| format!("采集响应无效：{error}"))
    }

    fn send_empty<T: for<'de> Deserialize<'de>>(
        &self,
        method: &str,
        path: &str,
    ) -> Result<T, String> {
        self.request(method, path)
            .call()
            .map_err(|error| self.error(error))?
            .into_json::<T>()
            .map_err(|error| format!("采集响应无效：{error}"))
    }

    fn request(&self, method: &str, path: &str) -> ureq::Request {
        self.agent
            .request(method, &format!("{}{path}", self.base_url))
            .set("X-Admin-Control", self.token.expose())
            .set(CAPTURE_INSTANCE_HEADER, &self.instance_id)
    }

    fn error(&self, error: ureq::Error) -> String {
        match error {
            ureq::Error::Status(status, response) => {
                let message = response
                    .into_json::<serde_json::Value>()
                    .ok()
                    .and_then(|value| {
                        value
                            .get("error")
                            .and_then(|error| error.get("message"))
                            .or_else(|| value.get("message"))
                            .and_then(serde_json::Value::as_str)
                            .map(str::to_string)
                    })
                    .unwrap_or_else(|| "请求失败".to_string());
                format!("采集服务返回 HTTP {status}：{message}")
            }
            ureq::Error::Transport(error) => format!("无法连接采集服务：{error}"),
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
