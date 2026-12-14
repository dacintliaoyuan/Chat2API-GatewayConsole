//! Temporary visible-text capture for the desktop instance.
//!
//! The active session belongs to both this gateway process and one desktop App
//! instance lease. A new App process presents a new lease and closes the old
//! session even when it reconnects to an already running gateway.

use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

use crate::http::{BodyRead, Request, Response};

pub const DEFAULT_CAPTURE_RETENTION_HOURS: u32 = 24;
pub const MAX_CAPTURE_RETENTION_HOURS: u32 = 720;
pub const DEFAULT_CAPTURE_MINUTES: u64 = 15;
pub const CAPTURE_DURATIONS_MINUTES: [u64; 4] = [5, 15, 30, 60];
pub const MAX_CAPTURE_BODY_BYTES: usize = 1024 * 1024;
pub const CAPTURE_INSTANCE_HEADER: &str = "X-Desktop-Capture-Instance";

const RECORD_VERSION: u32 = 1;
const REDACTED: &str = "[REDACTED]";
const HOUR_MS: i64 = 60 * 60 * 1000;

#[derive(Debug, Clone, PartialEq, Eq)]
struct CaptureSession {
    owner: String,
    minutes: u64,
    started_at_ms: i64,
    expires_at_ms: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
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

impl CaptureStatus {
    pub fn json(&self) -> Value {
        json!({
            "active": self.active,
            "minutes": self.minutes,
            "started_at_ms": self.started_at_ms,
            "expires_at_ms": self.expires_at_ms,
            "remaining_seconds": self.remaining_seconds,
            "retention_hours": self.retention_hours,
            "record_count": self.record_count,
            "total_bytes": self.total_bytes,
            "records": self.records,
            "storage_error": self.storage_error,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CaptureState {
    Complete,
    Interrupted,
    Truncated,
    Error,
}

impl CaptureState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Complete => "complete",
            Self::Interrupted => "interrupted",
            Self::Truncated => "truncated",
            Self::Error => "error",
        }
    }
}

pub struct CaptureStore {
    records_dir: PathBuf,
    retention_hours: Mutex<u32>,
    active: Mutex<Option<CaptureSession>>,
    last_error: Mutex<Option<String>>,
}

impl CaptureStore {
    pub fn new(root: PathBuf, retention_hours: u32) -> Result<Self, String> {
        validate_retention(retention_hours)?;
        let records_dir = root.join("records");
        create_private_dir(&root)?;
        create_private_dir(&records_dir)?;
        Ok(Self {
            records_dir,
            retention_hours: Mutex::new(retention_hours),
            active: Mutex::new(None),
            last_error: Mutex::new(None),
        })
    }

    pub fn records_dir(&self) -> &Path {
        &self.records_dir
    }

    pub fn retention_hours(&self) -> u32 {
        *self
            .retention_hours
            .lock()
            .unwrap_or_else(|error| error.into_inner())
    }

    pub fn start_at(
        &self,
        owner: &str,
        minutes: u64,
        now_ms: i64,
    ) -> Result<CaptureStatus, String> {
        validate_owner(owner)?;
        if !CAPTURE_DURATIONS_MINUTES.contains(&minutes) {
            return Err("采集时长必须是 5、15、30 或 60 分钟".to_string());
        }
        {
            let mut active = self
                .active
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            *active = Some(CaptureSession {
                owner: owner.to_string(),
                minutes,
                started_at_ms: now_ms,
                expires_at_ms: now_ms.saturating_add((minutes as i64) * 60_000),
            });
        }
        self.status_at(owner, now_ms)
    }

    pub fn stop_at(&self, owner: &str, now_ms: i64) -> Result<CaptureStatus, String> {
        validate_owner(owner)?;
        self.ensure_owner(owner, now_ms);
        self.stop_owned(owner);
        self.status_at(owner, now_ms)
    }

    pub fn set_retention_at(
        &self,
        owner: &str,
        hours: u32,
        now_ms: i64,
    ) -> Result<CaptureStatus, String> {
        validate_retention(hours)?;
        validate_owner(owner)?;
        self.ensure_owner(owner, now_ms);
        *self
            .retention_hours
            .lock()
            .unwrap_or_else(|error| error.into_inner()) = hours;
        self.cleanup_expired_at(now_ms, hours)?;
        self.status_at(owner, now_ms)
    }

    pub fn status_at(&self, owner: &str, now_ms: i64) -> Result<CaptureStatus, String> {
        validate_owner(owner)?;
        self.ensure_owner(owner, now_ms);
        let retention_hours = self.retention_hours();
        self.cleanup_expired_at(now_ms, retention_hours)?;
        let (records, total_bytes) = self.summaries(now_ms)?;
        let active = self
            .active
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .clone()
            .filter(|session| session.owner == owner);
        let (minutes, started_at_ms, expires_at_ms, remaining_seconds) = match active {
            Some(session) => (
                Some(session.minutes),
                Some(session.started_at_ms),
                Some(session.expires_at_ms),
                Some(
                    session
                        .expires_at_ms
                        .saturating_sub(now_ms)
                        .saturating_add(999)
                        .div_euclid(1000),
                ),
            ),
            None => (None, None, None, None),
        };
        Ok(CaptureStatus {
            active: minutes.is_some(),
            minutes,
            started_at_ms,
            expires_at_ms,
            remaining_seconds,
            retention_hours,
            record_count: records.len(),
            total_bytes,
            records,
            storage_error: self
                .last_error
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .clone(),
        })
    }

    pub fn begin_request(
        self: &Arc<Self>,
        owner: &str,
        request: &Request,
        now_ms: i64,
    ) -> Option<CaptureDraft> {
        let protocol = capture_protocol(request.path())?;
        validate_owner(owner).ok()?;
        self.ensure_owner(owner, now_ms);
        let session = self
            .active
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .clone()?;
        if session.owner != owner || now_ms >= session.expires_at_ms {
            return None;
        }
        self.begin_with_session(request, protocol, session, now_ms)
    }

    /// Start one ordinary model request from the gateway's current session.
    ///
    /// Model clients never carry capture ownership or management headers.
    pub fn begin_current_request(
        self: &Arc<Self>,
        request: &Request,
        now_ms: i64,
    ) -> Option<CaptureDraft> {
        let protocol = capture_protocol(request.path())?;
        let session = self
            .active
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .clone()?;
        if now_ms >= session.expires_at_ms {
            self.ensure_owner(&session.owner, now_ms);
            return None;
        }
        self.begin_with_session(request, protocol, session, now_ms)
    }

    fn begin_with_session(
        self: &Arc<Self>,
        request: &Request,
        protocol: &'static str,
        session: CaptureSession,
        now_ms: i64,
    ) -> Option<CaptureDraft> {
        let raw = match &request.body {
            BodyRead::Complete(bytes) => bytes.as_slice(),
            _ => return None,
        };
        let (model, request_body, parse_error, request_truncated) = visible_request(protocol, raw);
        Some(CaptureDraft {
            store: Arc::clone(self),
            owner: session.owner,
            expires_at_ms: session.expires_at_ms,
            record: Mutex::new(CaptureRecord {
                version: RECORD_VERSION,
                id: request.request_id.clone(),
                created_at_ms: now_ms,
                finished_at_ms: None,
                path: request.path().to_string(),
                protocol: protocol.to_string(),
                model,
                request_format: "visible-text".to_string(),
                request_body,
                response_format: "visible-text".to_string(),
                response_body: String::new(),
                response_status: None,
                state: if parse_error { "error" } else { "interrupted" }.to_string(),
                request_truncated,
                response_truncated: false,
            }),
            parse_error,
            stream_done: std::sync::atomic::AtomicBool::new(false),
            streaming: std::sync::atomic::AtomicBool::new(false),
            response_parse_error: std::sync::atomic::AtomicBool::new(false),
        })
    }

    pub fn read(&self, owner: &str, id: &str, now_ms: i64) -> Result<CaptureRecord, String> {
        validate_owner(owner)?;
        validate_record_id(id)?;
        self.ensure_owner(owner, now_ms);
        self.cleanup_expired_at(now_ms, self.retention_hours())?;
        let path = self.records_dir.join(format!("{id}.json"));
        match fs::read_to_string(&path) {
            Ok(text) => serde_json::from_str(&text)
                .map_err(|error| format!("采集记录损坏（{}）：{error}", path.display())),
            Err(error) if error.kind() == ErrorKind::NotFound => {
                Err("capture_not_found".to_string())
            }
            Err(error) => Err(format!("读取采集记录失败（{}）：{error}", path.display())),
        }
    }

    pub fn delete(&self, owner: &str, id: &str, now_ms: i64) -> Result<bool, String> {
        validate_owner(owner)?;
        validate_record_id(id)?;
        self.ensure_owner(owner, now_ms);
        let path = self.records_dir.join(format!("{id}.json"));
        match fs::remove_file(path) {
            Ok(()) => Ok(true),
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(false),
            Err(error) => Err(format!("删除采集记录失败：{error}")),
        }
    }

    pub fn delete_all(&self, owner: &str, now_ms: i64) -> Result<usize, String> {
        validate_owner(owner)?;
        self.ensure_owner(owner, now_ms);
        let mut deleted = 0;
        for entry in
            fs::read_dir(&self.records_dir).map_err(|error| format!("读取采集目录失败：{error}"))?
        {
            let entry = entry.map_err(|error| format!("读取采集文件失败：{error}"))?;
            let path = entry.path();
            if path.extension().and_then(|value| value.to_str()) != Some("json") {
                continue;
            }
            fs::remove_file(&path)
                .map_err(|error| format!("删除采集记录失败（{}）：{error}", path.display()))?;
            deleted += 1;
        }
        Ok(deleted)
    }

    pub fn cleanup_expired_at(
        &self,
        now_ms: i64,
        content_capture_hours: u32,
    ) -> Result<usize, String> {
        validate_retention(content_capture_hours)?;
        let hours = content_capture_hours;
        let cutoff_ms = now_ms.div_euclid(HOUR_MS) * HOUR_MS - (hours as i64) * HOUR_MS;
        let mut deleted = 0;
        for entry in
            fs::read_dir(&self.records_dir).map_err(|error| format!("读取采集目录失败：{error}"))?
        {
            let entry = entry.map_err(|error| format!("读取采集文件失败：{error}"))?;
            let path = entry.path();
            if path.extension().and_then(|value| value.to_str()) != Some("json") {
                continue;
            }
            let record = read_record_file(&path)?;
            if record.finished_at_ms.is_some() && record.created_at_ms < cutoff_ms {
                fs::remove_file(&path).map_err(|error| {
                    format!("删除过期采集记录失败（{}）：{error}", path.display())
                })?;
                deleted += 1;
            }
        }
        Ok(deleted)
    }

    pub fn usage_at(
        &self,
        now_ms: i64,
        content_capture_hours: u32,
    ) -> Result<(usize, u64), String> {
        self.cleanup_expired_at(now_ms, content_capture_hours)?;
        let records = self.summaries(now_ms)?;
        Ok((records.0.len(), records.1))
    }

    fn ensure_owner(&self, owner: &str, now_ms: i64) {
        let mut active = self
            .active
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if active
            .as_ref()
            .is_some_and(|session| session.owner != owner || now_ms >= session.expires_at_ms)
        {
            *active = None;
        }
    }

    fn stop_owned(&self, owner: &str) {
        let mut active = self
            .active
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if active
            .as_ref()
            .is_some_and(|session| session.owner == owner)
        {
            *active = None;
        }
    }

    fn permits(&self, owner: &str, expires_at_ms: i64, now_ms: i64) -> bool {
        self.ensure_owner(owner, now_ms);
        self.active
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .as_ref()
            .is_some_and(|session| {
                session.owner == owner
                    && session.expires_at_ms == expires_at_ms
                    && now_ms < session.expires_at_ms
            })
    }

    fn summaries(&self, now_ms: i64) -> Result<(Vec<CaptureSummary>, u64), String> {
        let mut records = Vec::new();
        let mut total: u64 = 0;
        for entry in
            fs::read_dir(&self.records_dir).map_err(|error| format!("读取采集目录失败：{error}"))?
        {
            let entry = entry.map_err(|error| format!("读取采集文件失败：{error}"))?;
            let path = entry.path();
            if path.extension().and_then(|value| value.to_str()) != Some("json") {
                continue;
            }
            let record = read_record_file(&path)?;
            let bytes = fs::metadata(&path)
                .map_err(|error| format!("读取采集记录大小失败：{error}"))?
                .len();
            total = total.saturating_add(bytes);
            records.push(CaptureSummary {
                id: record.id,
                created_at_ms: record.created_at_ms,
                model: record.model,
                protocol: record.protocol,
                state: record.state,
                response_status: record.response_status,
                bytes,
            });
        }
        records.sort_by(|left, right| {
            right
                .created_at_ms
                .cmp(&left.created_at_ms)
                .then_with(|| right.id.cmp(&left.id))
        });
        let _ = now_ms;
        Ok((records, total))
    }

    fn write(&self, record: CaptureRecord) -> Result<(), String> {
        validate_record_id(&record.id)?;
        let text = serde_json::to_string_pretty(&record)
            .map_err(|error| format!("序列化采集记录失败：{error}"))?;
        let temp = self.records_dir.join(format!(
            ".{}.{}.{}.tmp",
            record.id,
            std::process::id(),
            temp_sequence()
        ));
        if let Err(error) = fs::write(&temp, format!("{text}\n")) {
            let error = format!("写入采集记录失败：{error}");
            *self
                .last_error
                .lock()
                .unwrap_or_else(|error| error.into_inner()) = Some(error.clone());
            return Err(error);
        }
        if let Err(error) = harden_private_file(&temp) {
            let _ = fs::remove_file(&temp);
            *self
                .last_error
                .lock()
                .unwrap_or_else(|error| error.into_inner()) = Some(error.clone());
            return Err(error);
        }
        let path = self.records_dir.join(format!("{}.json", record.id));
        if let Err(error) = fs::rename(&temp, &path) {
            let _ = fs::remove_file(&temp);
            let error = format!("替换采集记录失败（{}）：{error}", path.display());
            *self
                .last_error
                .lock()
                .unwrap_or_else(|error| error.into_inner()) = Some(error.clone());
            return Err(error);
        }
        *self
            .last_error
            .lock()
            .unwrap_or_else(|error| error.into_inner()) = None;
        Ok(())
    }
}

pub struct CaptureDraft {
    store: Arc<CaptureStore>,
    owner: String,
    expires_at_ms: i64,
    record: Mutex<CaptureRecord>,
    parse_error: bool,
    stream_done: std::sync::atomic::AtomicBool,
    streaming: std::sync::atomic::AtomicBool,
    response_parse_error: std::sync::atomic::AtomicBool,
}

impl CaptureDraft {
    pub fn capture_response(&self, response: &Response, now_ms: i64) {
        let (visible, parse_error) = visible_response_json(&response.body);
        self.response_parse_error
            .store(parse_error, Ordering::SeqCst);
        self.apply_response(response.status, "visible-text", visible, now_ms);
    }

    pub fn capture_stream_event(&self, raw: &[u8], now_ms: i64) {
        self.streaming.store(true, Ordering::SeqCst);
        {
            let mut record = self
                .record
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            if record.response_status.is_none() {
                record.response_status = Some(200);
            }
        }
        if !self.store.permits(&self.owner, self.expires_at_ms, now_ms) {
            let mut record = self
                .record
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            record.response_truncated = true;
            record.state = "interrupted".to_string();
            return;
        }
        let text = String::from_utf8_lossy(raw);
        for event in text.split("\n\n") {
            let data = event
                .lines()
                .filter_map(|line| line.strip_prefix("data:"))
                .map(|line| line.strip_prefix(' ').unwrap_or(line))
                .collect::<Vec<_>>()
                .join("\n");
            if data == "[DONE]" {
                self.stream_done.store(true, Ordering::SeqCst);
                continue;
            }
            let Ok(value) = serde_json::from_str::<Value>(&data) else {
                if !data.trim().is_empty() {
                    self.response_parse_error.store(true, Ordering::SeqCst);
                }
                continue;
            };
            let kind = value
                .get("type")
                .and_then(Value::as_str)
                .unwrap_or_default();
            if matches!(
                kind,
                "message_stop" | "response.completed" | "response.incomplete"
            ) {
                self.stream_done.store(true, Ordering::SeqCst);
            }
            if kind == "response.incomplete" {
                let mut record = self
                    .record
                    .lock()
                    .unwrap_or_else(|error| error.into_inner());
                record.response_truncated = true;
            }
            let visible = visible_stream_value(&value);
            if !visible.is_empty() {
                let mut record = self
                    .record
                    .lock()
                    .unwrap_or_else(|error| error.into_inner());
                let mut truncated = record.response_truncated;
                append_bounded(&mut record.response_body, &visible, &mut truncated);
                record.response_truncated = truncated;
            }
        }
    }

    pub fn finish(&self, state: CaptureState, now_ms: i64) {
        let permitted = self.store.permits(&self.owner, self.expires_at_ms, now_ms);
        let stream_done = self.stream_done.load(Ordering::SeqCst);
        let streaming = self.streaming.load(Ordering::SeqCst);
        let response_parse_error = self.response_parse_error.load(Ordering::SeqCst);
        let mut record = self
            .record
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        record.finished_at_ms = Some(now_ms);
        if !permitted {
            record.response_truncated = true;
            record.state = CaptureState::Interrupted.as_str().to_string();
        } else if self.parse_error || response_parse_error {
            record.state = CaptureState::Error.as_str().to_string();
        } else if record.response_truncated {
            record.state = CaptureState::Truncated.as_str().to_string();
        } else if streaming
            && record.response_status.is_some()
            && !stream_done
            && state == CaptureState::Complete
        {
            record.response_truncated = true;
            record.state = CaptureState::Truncated.as_str().to_string();
        } else {
            record.state = state.as_str().to_string();
        }
        if record.request_truncated && record.state == "complete" {
            record.state = "truncated".to_string();
        }
        record.response_body = redact_text(&record.response_body);
        let _ = self.store.write(record.clone());
    }

    pub fn write_failed(&self) {
        let mut record = self
            .record
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        record.response_truncated = true;
        record.state = CaptureState::Interrupted.as_str().to_string();
    }

    fn apply_response(&self, status: u16, format: &str, visible: String, now_ms: i64) {
        let permitted = self.store.permits(&self.owner, self.expires_at_ms, now_ms);
        let mut record = self
            .record
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        record.response_status = Some(status);
        record.response_format = format.to_string();
        record.response_body.clear();
        let mut truncated = record.response_truncated;
        append_bounded(&mut record.response_body, &visible, &mut truncated);
        record.response_truncated = truncated;
        if !permitted {
            record.response_truncated = true;
            record.state = "interrupted".to_string();
        } else if status >= 400 {
            record.state = "error".to_string();
        }
    }
}

static TEMP_SEQUENCE: AtomicU64 = AtomicU64::new(0);

fn temp_sequence() -> u64 {
    TEMP_SEQUENCE.fetch_add(1, Ordering::SeqCst)
}

pub fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis() as i64)
        .unwrap_or(0)
}

pub fn validate_owner(owner: &str) -> Result<(), String> {
    if owner.len() == 32
        && owner
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
    {
        Ok(())
    } else {
        Err("实例 ID 必须是 32 位小写十六进制".to_string())
    }
}

fn validate_record_id(id: &str) -> Result<(), String> {
    validate_owner(id).map_err(|_| "请求 ID 必须是 32 位小写十六进制".to_string())
}

fn validate_retention(hours: u32) -> Result<(), String> {
    if hours == 0 || hours > MAX_CAPTURE_RETENTION_HOURS {
        Err(format!(
            "正文记录保留必须在 1–{MAX_CAPTURE_RETENTION_HOURS} 小时"
        ))
    } else {
        Ok(())
    }
}

fn capture_protocol(path: &str) -> Option<&'static str> {
    match path {
        "/v1/chat/completions" | "/api/chat/completions" | "/api/v1/chat/completions" => {
            Some("chat")
        }
        "/v1/messages" | "/api/v1/messages" => Some("messages"),
        "/v1/responses" | "/api/v1/responses" => Some("responses"),
        "/v1/embeddings" | "/api/v1/embeddings" => Some("embeddings"),
        _ => None,
    }
}

fn visible_request(protocol: &str, raw: &[u8]) -> (String, String, bool, bool) {
    let truncated = raw.len() > MAX_CAPTURE_BODY_BYTES;
    let raw = &raw[..raw.len().min(MAX_CAPTURE_BODY_BYTES)];
    let Ok(value) = serde_json::from_slice::<Value>(raw) else {
        return (String::new(), String::new(), true, truncated);
    };
    let Some(object) = value.as_object() else {
        return (String::new(), String::new(), true, truncated);
    };
    let model = object
        .get("model")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let text = visible_request_text(protocol, object);
    (model, text, false, truncated)
}

fn visible_request_text(protocol: &str, object: &Map<String, Value>) -> String {
    let mut rows = Vec::new();
    match protocol {
        "chat" => {
            for message in object
                .get("messages")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                let Some(message) = message.as_object() else {
                    continue;
                };
                let Some(role) = message.get("role").and_then(Value::as_str) else {
                    continue;
                };
                if !matches!(role, "system" | "developer" | "user" | "assistant") {
                    continue;
                }
                if let Some(text) = visible_content_text(message.get("content")) {
                    if !text.is_empty() {
                        rows.push(format!("{role}\n{text}"));
                    }
                }
            }
        }
        "messages" => {
            if let Some(text) = object.get("system").and_then(Value::as_str) {
                let text = redact_text(text);
                if !text.is_empty() {
                    rows.push(format!("system\n{text}"));
                }
            }
            for message in object
                .get("messages")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                let Some(message) = message.as_object() else {
                    continue;
                };
                let Some(role) = message.get("role").and_then(Value::as_str) else {
                    continue;
                };
                if !matches!(role, "user" | "assistant") {
                    continue;
                }
                if let Some(text) = visible_content_text(message.get("content")) {
                    if !text.is_empty() {
                        rows.push(format!("{role}\n{text}"));
                    }
                }
            }
        }
        "responses" => {
            if let Some(text) = object.get("instructions").and_then(Value::as_str) {
                let text = redact_text(text);
                if !text.is_empty() {
                    rows.push(format!("system\n{text}"));
                }
            }
            if let Some(text) = visible_responses_input(object.get("input")) {
                if !text.is_empty() {
                    rows.push(format!("user\n{text}"));
                }
            }
        }
        "embeddings" => {
            if let Some(text) = visible_content_text(object.get("input")) {
                if !text.is_empty() {
                    rows.push(format!("input\n{text}"));
                }
            }
        }
        _ => {}
    }
    rows.join("\n\n")
}

fn visible_content_text(value: Option<&Value>) -> Option<String> {
    match value {
        Some(Value::String(text)) => Some(redact_text(text)),
        Some(Value::Array(parts)) => {
            let texts = parts
                .iter()
                .filter_map(|part| match part {
                    Value::String(text) => Some(redact_text(text)),
                    Value::Object(part)
                        if matches!(
                            part.get("type").and_then(Value::as_str),
                            Some("text" | "input_text" | "output_text")
                        ) =>
                    {
                        part.get("text").and_then(Value::as_str).map(redact_text)
                    }
                    _ => None,
                })
                .filter(|text| !text.is_empty())
                .collect::<Vec<_>>();
            (!texts.is_empty()).then(|| texts.join("\n"))
        }
        _ => None,
    }
}

fn visible_responses_input(value: Option<&Value>) -> Option<String> {
    match value {
        Some(Value::String(text)) => Some(redact_text(text)),
        Some(Value::Array(items)) => {
            let texts = items
                .iter()
                .filter_map(|item| match item {
                    Value::String(text) => Some(redact_text(text)),
                    Value::Object(item)
                        if item.get("type").and_then(Value::as_str) == Some("message")
                            || item.contains_key("role") =>
                    {
                        visible_content_text(item.get("content"))
                    }
                    _ => None,
                })
                .filter(|text| !text.is_empty())
                .collect::<Vec<_>>();
            (!texts.is_empty()).then(|| texts.join("\n"))
        }
        _ => None,
    }
}

fn visible_response_json(raw: &[u8]) -> (String, bool) {
    let Ok(value) = serde_json::from_slice::<Value>(raw) else {
        return (String::new(), true);
    };
    (visible_response_value(&value), false)
}

fn visible_response_value(value: &Value) -> String {
    let Some(object) = value.as_object() else {
        return String::new();
    };
    if let Some(choices) = object.get("choices").and_then(Value::as_array) {
        let texts = choices
            .iter()
            .filter_map(|choice| {
                let choice = choice.as_object()?;
                visible_content_text(
                    choice
                        .get("message")
                        .and_then(Value::as_object)
                        .and_then(|message| message.get("content"))
                        .or_else(|| {
                            choice
                                .get("delta")
                                .and_then(Value::as_object)
                                .and_then(|delta| delta.get("content"))
                        }),
                )
            })
            .filter(|text| !text.is_empty())
            .collect::<Vec<_>>();
        if !texts.is_empty() {
            return texts.join("\n");
        }
    }
    if let Some(content) = object.get("content").and_then(Value::as_array) {
        let texts = content
            .iter()
            .filter_map(|block| {
                let block = block.as_object()?;
                (block.get("type").and_then(Value::as_str) == Some("text"))
                    .then(|| block.get("text").and_then(Value::as_str).map(redact_text))
                    .flatten()
            })
            .filter(|text| !text.is_empty())
            .collect::<Vec<_>>();
        if !texts.is_empty() {
            return texts.join("\n");
        }
    }
    if let Some(output) = object.get("output").and_then(Value::as_array) {
        let texts = output
            .iter()
            .filter_map(|item| {
                let item = item.as_object()?;
                if item.get("type").and_then(Value::as_str) != Some("message") {
                    return None;
                }
                visible_content_text(item.get("content"))
            })
            .filter(|text| !text.is_empty())
            .collect::<Vec<_>>();
        if !texts.is_empty() {
            return texts.join("\n");
        }
    }
    object
        .get("error")
        .and_then(Value::as_object)
        .and_then(|error| error.get("message"))
        .and_then(Value::as_str)
        .map(redact_text)
        .unwrap_or_default()
}

fn visible_stream_value(value: &Value) -> String {
    let Some(object) = value.as_object() else {
        return String::new();
    };
    if object.get("type").and_then(Value::as_str) == Some("response.output_text.delta") {
        if let Some(text) = object.get("delta").and_then(Value::as_str) {
            return redact_text(text);
        }
    }
    if let Some(text) = object
        .get("delta")
        .and_then(Value::as_object)
        .and_then(|delta| delta.get("text"))
        .and_then(Value::as_str)
    {
        return redact_text(text);
    }
    if object.get("type").and_then(Value::as_str) == Some("content_block_delta") {
        if let Some(text) = object
            .get("delta")
            .and_then(Value::as_object)
            .and_then(|delta| delta.get("text"))
            .and_then(Value::as_str)
        {
            return redact_text(text);
        }
    }
    visible_response_value(value)
}

fn append_bounded(target: &mut String, addition: &str, truncated: &mut bool) {
    if addition.is_empty() || *truncated {
        return;
    }
    let remaining = MAX_CAPTURE_BODY_BYTES.saturating_sub(target.len());
    if addition.len() > remaining {
        let end = floor_char_boundary(addition, remaining);
        target.push_str(&addition[..end]);
        *truncated = true;
    } else {
        target.push_str(addition);
    }
}

fn floor_char_boundary(text: &str, mut index: usize) -> usize {
    while index > 0 && !text.is_char_boundary(index) {
        index -= 1;
    }
    index
}

fn redact_text(text: &str) -> String {
    let mut redacted = text.to_string();
    for marker in ["Bearer ", "bearer "] {
        let mut offset = 0;
        while let Some(found) = redacted[offset..].find(marker) {
            let start = offset + found;
            let value_start = start + marker.len();
            let value_end = redacted[value_start..]
                .find(|character: char| {
                    character.is_whitespace() || matches!(character, '"' | '\'' | ',' | '}')
                })
                .map(|index| value_start + index)
                .unwrap_or(redacted.len());
            redacted.replace_range(value_start..value_end, REDACTED);
            offset = value_start + REDACTED.len();
        }
    }
    redacted
}

fn read_record_file(path: &Path) -> Result<CaptureRecord, String> {
    let text = fs::read_to_string(path)
        .map_err(|error| format!("读取采集记录失败（{}）：{error}", path.display()))?;
    serde_json::from_str(&text)
        .map_err(|error| format!("采集记录损坏（{}）：{error}", path.display()))
}

fn create_private_dir(path: &Path) -> Result<(), String> {
    fs::create_dir_all(path)
        .map_err(|error| format!("创建采集目录失败（{}）：{error}", path.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o700))
            .map_err(|error| format!("设置采集目录权限失败（{}）：{error}", path.display()))?;
    }
    #[cfg(windows)]
    harden_private_file(path)?;
    Ok(())
}

#[cfg(unix)]
fn harden_private_file(path: &Path) -> Result<(), String> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(0o600))
        .map_err(|error| format!("设置采集文件权限失败（{}）：{error}", path.display()))
}

#[cfg(windows)]
fn harden_private_file(path: &Path) -> Result<(), String> {
    windows_acl::harden_to_current_user(path)
}

#[cfg(windows)]
mod windows_acl {
    use std::ffi::c_void;
    use std::os::windows::ffi::OsStrExt;
    use std::ptr::null_mut;

    type Handle = *mut c_void;

    const ERROR_SUCCESS: i32 = 0;
    const SE_FILE_OBJECT: i32 = 1;
    const TOKEN_QUERY: u32 = 0x0008;
    const TOKEN_USER: i32 = 1;
    const ACL_REVISION: u32 = 2;
    const FILE_ALL_ACCESS: u32 = 0x001f_01ff;
    const DACL_SECURITY_INFORMATION: u32 = 0x0000_0004;
    const PROTECTED_DACL_SECURITY_INFORMATION: u32 = 0x8000_0000;

    #[repr(C)]
    struct SidAndAttributes {
        sid: *mut c_void,
        attributes: u32,
    }

    #[repr(C)]
    struct TokenUser {
        user: SidAndAttributes,
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn GetCurrentProcess() -> Handle;
        fn CloseHandle(handle: Handle) -> i32;
    }

    #[link(name = "advapi32")]
    extern "system" {
        fn OpenProcessToken(process: Handle, desired_access: u32, token: *mut Handle) -> i32;
        fn GetTokenInformation(
            token: Handle,
            information_class: i32,
            information: *mut c_void,
            information_length: u32,
            return_length: *mut u32,
        ) -> i32;
        fn InitializeAcl(acl: *mut c_void, acl_length: u32, revision: u32) -> i32;
        fn AddAccessAllowedAce(
            acl: *mut c_void,
            revision: u32,
            access_mask: u32,
            sid: *mut c_void,
        ) -> i32;
        fn SetNamedSecurityInfoW(
            object_name: *mut u16,
            object_type: i32,
            security_information: u32,
            owner: *mut c_void,
            group: *mut c_void,
            dacl: *mut c_void,
            sacl: *mut c_void,
        ) -> i32;
    }

    pub fn harden_to_current_user(path: &std::path::Path) -> Result<(), String> {
        let wide: Vec<u16> = path
            .as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        unsafe {
            let mut token = null_mut();
            if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
                return Err("读取当前用户令牌失败".to_string());
            }

            let mut size = 0u32;
            let _ = GetTokenInformation(token, TOKEN_USER, null_mut(), 0, &mut size);
            if size == 0 {
                let _ = CloseHandle(token);
                return Err("当前用户令牌大小不可用".to_string());
            }
            let mut token_buffer = vec![0u8; size as usize];
            let token_info = GetTokenInformation(
                token,
                TOKEN_USER,
                token_buffer.as_mut_ptr().cast(),
                size,
                &mut size,
            );
            let _ = CloseHandle(token);
            if token_info == 0 {
                return Err("读取当前用户 SID 失败".to_string());
            }
            let sid = (*token_buffer.as_ptr().cast::<TokenUser>()).user.sid;

            let mut acl_buffer = vec![0u8; 1024];
            let acl = acl_buffer.as_mut_ptr().cast::<c_void>();
            if InitializeAcl(acl, acl_buffer.len() as u32, ACL_REVISION) == 0 {
                return Err("初始化采集 ACL 失败".to_string());
            }
            if AddAccessAllowedAce(acl, ACL_REVISION, FILE_ALL_ACCESS, sid) == 0 {
                return Err("添加采集 ACE 失败".to_string());
            }

            let result = SetNamedSecurityInfoW(
                wide.as_ptr() as *mut u16,
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
                null_mut(),
                null_mut(),
                acl,
                null_mut(),
            );
            if result != ERROR_SUCCESS {
                return Err(format!("设置采集文件 ACL 失败：{result}"));
            }
        }
        Ok(())
    }
}
