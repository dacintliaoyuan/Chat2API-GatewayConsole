//! Temporary visible-text capture for the desktop instance.
//!
//! The active session belongs to both this gateway process and one desktop App
//! instance lease. A new App process presents a new lease and closes the old
//! session even when it reconnects to an already running gateway.

use std::collections::BTreeMap;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

use crate::http::{BodyRead, Request, Response};
use crate::retention_lock::RetentionLock;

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
    generation: u64,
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

    pub fn state_json(&self) -> Value {
        json!({
            "active": self.active,
            "minutes": self.minutes,
            "started_at_ms": self.started_at_ms,
            "expires_at_ms": self.expires_at_ms,
            "remaining_seconds": self.remaining_seconds,
            "retention_hours": self.retention_hours,
            "record_count": self.record_count,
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
    index: Mutex<BTreeMap<String, CaptureSummary>>,
    last_error: Mutex<Option<String>>,
    generation: AtomicU64,
}

impl CaptureStore {
    pub fn new(root: PathBuf, retention_hours: u32) -> Result<Self, String> {
        validate_retention(retention_hours)?;
        let records_dir = root.join("records");
        create_private_dir(&root)?;
        create_private_dir(&records_dir)?;
        let store = Self {
            records_dir,
            retention_hours: Mutex::new(retention_hours),
            active: Mutex::new(None),
            index: Mutex::new(BTreeMap::new()),
            last_error: Mutex::new(None),
            generation: AtomicU64::new(0),
        };
        Ok(store)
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
        let generation = self.generation.fetch_add(1, Ordering::SeqCst) + 1;
        *self
            .active
            .lock()
            .unwrap_or_else(|error| error.into_inner()) = Some(CaptureSession {
            generation,
            owner: owner.to_string(),
            minutes,
            started_at_ms: now_ms,
            expires_at_ms: now_ms.saturating_add((minutes as i64) * 60_000),
        });
        self.state_at(owner, now_ms)
    }

    pub fn stop_at(&self, owner: &str, now_ms: i64) -> Result<CaptureStatus, String> {
        validate_owner(owner)?;
        self.stop_owned(owner);
        self.state_at(owner, now_ms)
    }

    pub fn set_retention_at(
        &self,
        owner: &str,
        hours: u32,
        now_ms: i64,
    ) -> Result<CaptureStatus, String> {
        validate_retention(hours)?;
        validate_owner(owner)?;
        *self
            .retention_hours
            .lock()
            .unwrap_or_else(|error| error.into_inner()) = hours;
        self.cleanup_expired_at(now_ms, hours)?;
        self.state_at(owner, now_ms)
    }

    pub fn status_at(&self, owner: &str, now_ms: i64) -> Result<CaptureStatus, String> {
        let mut status = self.state_at(owner, now_ms)?;
        (status.records, status.total_bytes) = self.summaries();
        status.record_count = status.records.len();
        Ok(status)
    }

    /// The periodic UI heartbeat must not read, sort or copy captured data.
    pub fn state_at(&self, owner: &str, now_ms: i64) -> Result<CaptureStatus, String> {
        validate_owner(owner)?;
        self.ensure_owner(owner, now_ms);
        let retention_hours = self.retention_hours();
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
            record_count: self.index.lock().unwrap_or_else(|e| e.into_inner()).len(),
            total_bytes: 0,
            records: Vec::new(),
            storage_error: self
                .last_error
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .clone(),
        })
    }

    pub fn records_at(&self, owner: &str, now_ms: i64) -> Result<Vec<CaptureSummary>, String> {
        validate_owner(owner)?;
        self.ensure_owner(owner, now_ms);
        Ok(self.summaries().0)
    }

    pub fn begin_request(
        self: &Arc<Self>,
        owner: &str,
        request: &Request,
        now_ms: i64,
    ) -> Option<CaptureDraft> {
        let protocol = capture_protocol(request.path())?;
        validate_owner(owner).ok()?;
        let session = self.current_session(now_ms)?;
        if session.owner != owner {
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
        let session = self.current_session(now_ms)?;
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
            generation: session.generation,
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
            stream_done: AtomicBool::new(false),
            streaming: AtomicBool::new(false),
            response_parse_error: AtomicBool::new(false),
            write_failed: AtomicBool::new(false),
        })
    }

    pub fn read(&self, owner: &str, id: &str, now_ms: i64) -> Result<CaptureRecord, String> {
        validate_owner(owner)?;
        validate_record_id(id)?;
        self.ensure_owner(owner, now_ms);
        let path = self.records_dir.join(format!("{id}.json"));
        let record = read_record_file(&path)?;
        if record.created_at_ms < capture_cutoff(now_ms, self.retention_hours()) {
            return Err("capture_not_found".to_string());
        }
        Ok(record)
    }

    pub fn delete(&self, owner: &str, id: &str, now_ms: i64) -> Result<bool, String> {
        validate_owner(owner)?;
        validate_record_id(id)?;
        self.ensure_owner(owner, now_ms);
        let path = self.records_dir.join(format!("{id}.json"));
        let _guard = RetentionLock::acquire(&self.records_dir)?;
        match read_record_file(&path) {
            Ok(_) => {}
            Err(reason) if reason == "capture_not_found" => return Ok(false),
            Err(reason) => return Err(reason),
        }
        match fs::remove_file(path) {
            Ok(()) => {
                self.index
                    .lock()
                    .unwrap_or_else(|error| error.into_inner())
                    .remove(id);
                Ok(true)
            }
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(false),
            Err(error) => Err(format!("删除采集记录失败：{error}")),
        }
    }

    pub fn delete_all(&self, owner: &str, now_ms: i64) -> Result<usize, String> {
        validate_owner(owner)?;
        self.ensure_owner(owner, now_ms);
        self.delete_before(i64::MAX)
    }

    pub fn cleanup_expired_at(
        &self,
        now_ms: i64,
        content_capture_hours: u32,
    ) -> Result<usize, String> {
        validate_retention(content_capture_hours)?;
        self.delete_before(capture_cutoff(now_ms, content_capture_hours))
    }

    /// 仅显式清理时重新核对目录。桌面端也能删除文件，内存索引不授权删除。
    fn delete_before(&self, cutoff: i64) -> Result<usize, String> {
        let _guard = RetentionLock::acquire(&self.records_dir)?;
        let mut expired = Vec::new();
        for entry in
            fs::read_dir(&self.records_dir).map_err(|error| format!("读取采集目录失败：{error}"))?
        {
            let path = entry
                .map_err(|error| format!("读取采集文件失败：{error}"))?
                .path();
            if !is_record_path(&path) {
                continue;
            }
            let record = match read_record_file(&path) {
                Ok(record) => record,
                Err(error) if error == "capture_not_found" => continue,
                Err(error) => return Err(error),
            };
            if record.finished_at_ms.is_some() && record.created_at_ms < cutoff {
                expired.push((record.id, path));
            }
        }
        let mut deleted = 0;
        for (id, path) in expired {
            match fs::remove_file(&path) {
                Ok(()) => deleted += 1,
                Err(error) if error.kind() == ErrorKind::NotFound => {}
                Err(error) => return Err(format!("删除过期采集记录失败：{error}")),
            }
            self.index
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&id);
        }
        Ok(deleted)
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

    fn current_session(&self, now_ms: i64) -> Option<CaptureSession> {
        let mut active = self
            .active
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if active
            .as_ref()
            .is_some_and(|session| now_ms >= session.expires_at_ms)
        {
            *active = None;
        }
        active.clone()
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

    fn permits(&self, owner: &str, generation: u64, expires_at_ms: i64, now_ms: i64) -> bool {
        self.active
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .as_ref()
            .is_some_and(|session| {
                session.owner == owner
                    && session.generation == generation
                    && session.expires_at_ms == expires_at_ms
                    && now_ms < session.expires_at_ms
            })
    }

    fn summaries(&self) -> (Vec<CaptureSummary>, u64) {
        let index = self.index.lock().unwrap_or_else(|error| error.into_inner());
        let mut records = index.values().cloned().collect::<Vec<_>>();
        let total = records
            .iter()
            .map(|summary| summary.bytes)
            .fold(0u64, u64::saturating_add);
        records.sort_by(|left, right| {
            right
                .created_at_ms
                .cmp(&left.created_at_ms)
                .then_with(|| right.id.cmp(&left.id))
        });
        (records, total)
    }

    pub fn refresh_index(&self) {
        let mut index = self.index.lock().unwrap_or_else(|e| e.into_inner());
        index.clear();
        let mut first_error = None;
        match fs::read_dir(&self.records_dir) {
            Ok(entries) => {
                for entry in entries {
                    let Ok(entry) = entry else {
                        first_error.get_or_insert_with(|| "读取采集文件失败".to_string());
                        continue;
                    };
                    let path = entry.path();
                    if !is_record_path(&path) {
                        continue;
                    }
                    match read_record_file(&path) {
                        Ok(record) => {
                            let bytes = fs::metadata(&path).map(|value| value.len()).unwrap_or(0);
                            index.insert(
                                record.id.clone(),
                                CaptureSummary {
                                    id: record.id,
                                    created_at_ms: record.created_at_ms,
                                    model: record.model,
                                    protocol: record.protocol,
                                    state: record.state,
                                    response_status: record.response_status,
                                    bytes,
                                },
                            );
                        }
                        Err(error) => {
                            first_error.get_or_insert(error);
                        }
                    }
                }
            }
            Err(error) => {
                first_error = Some(format!("读取采集目录失败：{error}"));
            }
        }
        if let Some(reason) = first_error {
            *self.last_error.lock().unwrap_or_else(|e| e.into_inner()) = Some(reason);
        }
    }

    fn write(&self, record: CaptureRecord) -> Result<(), String> {
        let _guard = RetentionLock::acquire(&self.records_dir).map_err(|reason| {
            *self.last_error.lock().unwrap_or_else(|e| e.into_inner()) = Some(reason.clone());
            reason
        })?;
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
        self.index
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .insert(
                record.id.clone(),
                CaptureSummary {
                    id: record.id.clone(),
                    created_at_ms: record.created_at_ms,
                    model: record.model.clone(),
                    protocol: record.protocol.clone(),
                    state: record.state.clone(),
                    response_status: record.response_status,
                    bytes: fs::metadata(&path).map(|value| value.len()).unwrap_or(0),
                },
            );
        Ok(())
    }
}

pub struct CaptureDraft {
    store: Arc<CaptureStore>,
    owner: String,
    generation: u64,
    expires_at_ms: i64,
    record: Mutex<CaptureRecord>,
    parse_error: bool,
    stream_done: AtomicBool,
    streaming: AtomicBool,
    response_parse_error: AtomicBool,
    write_failed: AtomicBool,
}

impl CaptureDraft {
    pub fn capture_response(&self, response: &Response, now_ms: i64) {
        let (visible, parse_error, incomplete) = visible_response_json(&response.body);
        if incomplete {
            self.record
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .response_truncated = true;
        }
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
        if !self
            .store
            .permits(&self.owner, self.generation, self.expires_at_ms, now_ms)
        {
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
            if matches!(kind, "error" | "response.failed") || !value["error"].is_null() {
                self.response_parse_error.store(true, Ordering::SeqCst);
            }
            if is_incomplete(&value) {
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
        let permitted =
            self.store
                .permits(&self.owner, self.generation, self.expires_at_ms, now_ms);
        let stream_done = self.stream_done.load(Ordering::SeqCst);
        let streaming = self.streaming.load(Ordering::SeqCst);
        let response_parse_error = self.response_parse_error.load(Ordering::SeqCst);
        let write_failed = self.write_failed.load(Ordering::SeqCst);
        let mut record = self
            .record
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        record.finished_at_ms = Some(now_ms);
        if write_failed || !permitted || state == CaptureState::Interrupted {
            record.response_truncated = true;
            record.state = CaptureState::Interrupted.as_str().to_string();
        } else if self.parse_error
            || response_parse_error
            || record.response_status.is_some_and(|s| s >= 400)
        {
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
        self.write_failed.store(true, Ordering::SeqCst);
    }

    fn apply_response(&self, status: u16, format: &str, visible: String, now_ms: i64) {
        let permitted =
            self.store
                .permits(&self.owner, self.generation, self.expires_at_ms, now_ms);
        let mut record = self
            .record
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        record.response_status = Some(status);
        record.response_format = format.to_string();
        record.response_body.clear();
        if !permitted || status >= 400 {
            record.response_truncated |= !permitted;
            return;
        }
        let mut truncated = record.response_truncated;
        append_bounded(&mut record.response_body, &visible, &mut truncated);
        record.response_truncated = truncated;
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
    (redact_text(&model), redact_text(&text), false, truncated)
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
                        part.get("text").and_then(Value::as_str).map(str::to_owned)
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
                        if matches!(
                            item.get("type").and_then(Value::as_str),
                            None | Some("message")
                        ) && matches!(
                            item.get("role").and_then(Value::as_str),
                            Some("user" | "assistant" | "system" | "developer")
                        ) =>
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

fn is_incomplete(value: &Value) -> bool {
    value["type"] == "response.incomplete"
        || value["status"] == "incomplete"
        || value["stop_reason"] == "max_tokens"
        || value["delta"]["stop_reason"] == "max_tokens"
        || value["choices"].as_array().is_some_and(|choices| {
            choices.iter().any(|c| {
                matches!(
                    c["finish_reason"].as_str(),
                    Some("length" | "content_filter")
                )
            })
        })
}

fn visible_response_json(raw: &[u8]) -> (String, bool, bool) {
    let Ok(value) = serde_json::from_slice::<Value>(raw) else {
        return (String::new(), true, false);
    };
    let failed = !value["error"].is_null() || value["status"] == "failed";
    (
        visible_response_value(&value),
        failed,
        is_incomplete(&value),
    )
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
                    .then(|| block.get("text").and_then(Value::as_str).map(str::to_owned))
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
    String::new()
}

fn visible_stream_value(value: &Value) -> String {
    let Some(object) = value.as_object() else {
        return String::new();
    };
    if object.get("type").and_then(Value::as_str) == Some("response.output_text.delta") {
        if let Some(text) = object.get("delta").and_then(Value::as_str) {
            return text.to_string();
        }
    }
    if object.get("type").and_then(Value::as_str) == Some("content_block_delta")
        && value["delta"]["type"] == "text_delta"
    {
        return value["delta"]["text"]
            .as_str()
            .unwrap_or_default()
            .to_owned();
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
    // 仅保存明确支持的可见文本。包含凭据标记的整行不落盘，避免截断的值残留。
    // 流式片段合并后再执行一次，覆盖跨片段的标记。
    text.split('\n')
        .map(|line| {
            let lower = line.to_ascii_lowercase();
            let compact: String = lower
                .chars()
                .filter(|ch| !ch.is_whitespace() && !matches!(ch, '"' | '\''))
                .collect();
            if lower.contains("bearer ")
                || lower.contains("bearer\t")
                || [
                    "authorization",
                    "cookie",
                    "set-cookie",
                    "password",
                    "passwd",
                    "api_key",
                    "api-key",
                    "apikey",
                    "token",
                    "access_token",
                    "refresh_token",
                    "secret",
                    "x-admin-control",
                    "密码",
                    "密钥",
                    "令牌",
                ]
                .iter()
                .any(|key| {
                    compact
                        .match_indices(*key)
                        .any(|(i, _)| compact[i + key.len()..].starts_with([':', '=', '：']))
                })
                || compact.contains("://") && compact.contains('@')
                || lower
                    .split_whitespace()
                    .any(|word| word.starts_with("sk-") && word.len() >= 16)
            {
                REDACTED
            } else {
                line
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn capture_cutoff(now_ms: i64, hours: u32) -> i64 {
    now_ms
        .div_euclid(HOUR_MS)
        .saturating_sub(i64::from(hours))
        .saturating_mul(HOUR_MS)
}

fn is_record_path(path: &Path) -> bool {
    path.extension().and_then(|x| x.to_str()) == Some("json")
        && path
            .file_stem()
            .and_then(|x| x.to_str())
            .is_some_and(|id| validate_record_id(id).is_ok())
}

fn read_record_file(path: &Path) -> Result<CaptureRecord, String> {
    let io_error = |error: std::io::Error| {
        if error.kind() == ErrorKind::NotFound {
            "capture_not_found".to_string()
        } else {
            format!("读取采集记录失败：{error}")
        }
    };
    let metadata = fs::symlink_metadata(path).map_err(io_error)?;
    // JSON 转义会把控制字符扩成六个字节。忽略非普通文件，坏记录留在原地。
    if !metadata.file_type().is_file() || metadata.len() > 16 * MAX_CAPTURE_BODY_BYTES as u64 {
        return Err("采集记录损坏，文件类型或大小不符合预期".into());
    }
    let text = fs::read(path).map_err(io_error)?;
    let record: CaptureRecord =
        serde_json::from_slice(&text).map_err(|_| "采集记录损坏，无法读取".to_string())?;
    if record.version != RECORD_VERSION
        || path.file_stem().and_then(|v| v.to_str()) != Some(record.id.as_str())
        || validate_record_id(&record.id).is_err()
    {
        return Err("采集记录损坏，版本或请求编号不匹配".into());
    }
    Ok(record)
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
