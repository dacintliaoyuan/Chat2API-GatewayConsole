//! Gateway runtime event log.
//!
//! Python writes a `request summary` line for every logical request, including
//! `tries`/`physical_attempts` on a final failure (`chat2api/chat2api.py`
//! `log_summary`). The Rust candidate keeps the same additive contract but only
//! records final failures: successful requests already have the usage ledger, and a
//! candidate must not invent a production log path. The optional path comes from
//! `CHAT2API_SERVICE_LOG`; without it the event is not written.

use std::collections::HashMap;
use std::fs::OpenOptions;
use std::io::{self, Cursor, Write};
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{Instant, UNIX_EPOCH};

use chrono::{Local, SecondsFormat, Utc};
use serde_json::{json, Number};

use crate::config::{GatewayConfig, Role};
use crate::login::VerifiedLogin;
use crate::upstream::{safe_upstream_request_id, BodyEndEvidence};

/// The retry counters of one logical request.
///
/// `tries` counts logical attempts including the first; `physical_attempts`
/// counts actual upstream requests. They coincide until a future authentication
/// retry separates the two layers, but keeping both fields makes a first failure
/// distinguishable from retry exhaustion without changing the log schema.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct AttemptStats {
    pub tries: u32,
    pub physical_attempts: u32,
}

impl AttemptStats {
    /// Record one attempt that reached the upstream client.
    pub fn record_attempt(&mut self) {
        self.tries += 1;
        self.physical_attempts += 1;
    }
}

/// One final upstream failure ready for the runtime event log.
pub struct FinalFailure<'a> {
    pub request_id: &'a str,
    pub protocol: &'static str,
    pub final_status: String,
    pub stats: AttemptStats,
    pub started_at: Instant,
}

/// Safe diagnostic fields for a local Chat attempt. No response text is logged.
pub(crate) struct ChatAttemptEvidence<'a> {
    pub request_id: &'a str,
    pub attempt: u32,
    pub upstream_status: Option<u16>,
    pub upstream_request_id: Option<&'a str>,
    pub transport_error: Option<&'static str>,
    pub reason: Option<&'static str>,
    pub error_body: Option<&'static str>,
    pub stream_options: &'static str,
    pub retry_without_stream_options: bool,
}

/// Safe, already interpreted evidence from one upstream model stream.
pub(crate) struct ModelStreamEnd {
    pub protocol: ModelStreamProtocol,
    pub outcome: &'static str,
    pub body: BodyEndEvidence,
    pub markers: StreamTerminalMarkers,
    pub output: StreamOutputTiming,
}

pub(crate) enum ModelStreamProtocol {
    Chat,
    Messages,
    Responses,
}

/// The adapters decide whether their own protocol markers were seen.
pub(crate) enum StreamTerminalMarkers {
    Chat { finish_reason: bool, done: bool },
    Messages { message_stop: bool },
}

#[derive(Clone, Copy, Default)]
pub(crate) struct StreamOutputTiming {
    pub first_ms: Option<u64>,
    pub last_ms: Option<u64>,
}

impl StreamOutputTiming {
    pub(crate) fn observe(&mut self, started_at: Instant) {
        let elapsed = started_at.elapsed().as_millis() as u64;
        self.first_ms.get_or_insert(elapsed);
        self.last_ms = Some(elapsed);
    }
}

pub(crate) struct ModelStreamAttempt<'a> {
    log: &'a EventLog,
    request_id: &'a str,
    upstream_request_id: Option<&'a str>,
    attempt: u32,
}

impl ModelStreamAttempt<'_> {
    pub(crate) fn record(self, evidence: ModelStreamEnd) {
        let (protocol, event) = match evidence.protocol {
            ModelStreamProtocol::Chat => ("chat", "upstream_chat_stream_end"),
            ModelStreamProtocol::Messages => ("messages", "upstream_messages_stream_end"),
            ModelStreamProtocol::Responses => ("responses", "upstream_responses_stream_end"),
        };
        let (upstream_protocol, finish_reason, done, message_stop) = match evidence.markers {
            StreamTerminalMarkers::Chat { finish_reason, done } => {
                ("chat", Some(finish_reason), Some(done), None)
            }
            StreamTerminalMarkers::Messages { message_stop } => {
                ("messages", None, None, Some(message_stop))
            }
        };
        self.log.append_event(json!({
            "time": Local::now().to_rfc3339_opts(SecondsFormat::Millis, false),
            "service": "chat2api",
            "event": event,
            "protocol": protocol,
            "upstream_protocol": upstream_protocol,
            "request_id": self.request_id,
            "upstream_request_id": self.upstream_request_id,
            "attempt": self.attempt,
            "outcome": evidence.outcome,
            "http_body": evidence.body.http_body,
            "transport_end": evidence.body.transport_end,
            "finish_reason_seen": finish_reason,
            "done_seen": done,
            "message_stop_seen": message_stop,
            "first_output_ms": evidence.output.first_ms,
            "last_output_ms": evidence.output.last_ms,
        }));
    }
}

/// Append-only runtime event log; a write failure never affects the response.
pub struct EventLog {
    desktop: bool,
    path: Option<PathBuf>,
    lock: Mutex<()>,
}

impl EventLog {
    pub fn new(path: Option<PathBuf>) -> Self {
        Self::for_gateway(path, false)
    }

    pub(crate) fn for_gateway(path: Option<PathBuf>, desktop: bool) -> Self {
        Self {
            desktop,
            path,
            lock: Mutex::new(()),
        }
    }

    pub(crate) fn enabled(&self) -> bool {
        self.path.is_some()
    }

    pub(crate) fn chat_attempt(&self, evidence: ChatAttemptEvidence<'_>) {
        self.append_event(json!({
            "time": Local::now().to_rfc3339_opts(SecondsFormat::Secs, false),
            "service": "chat2api",
            "event": "upstream_chat_attempt",
            "protocol": "chat",
            "request_id": evidence.request_id,
            "attempt": evidence.attempt,
            "upstream_status": evidence.upstream_status,
            "upstream_request_id": evidence.upstream_request_id,
            "transport_error": evidence.transport_error,
            "reason": evidence.reason,
            "error_body": evidence.error_body,
            "stream_options": evidence.stream_options,
            "retry_without_stream_options": evidence.retry_without_stream_options,
        }));
    }

    pub(crate) fn local_model_stream<'a>(
        &'a self,
        config: &GatewayConfig,
        request_id: &'a str,
        attempt: u32,
        upstream_headers: &'a HashMap<String, String>,
    ) -> Option<ModelStreamAttempt<'a>> {
        // Non-desktop local mode corresponds to the 8000 worker in production.
        if config.role != Role::Local || config.desktop_instance || !self.enabled() {
            return None;
        }
        Some(ModelStreamAttempt {
            log: self,
            request_id,
            upstream_request_id: safe_upstream_request_id(upstream_headers),
            attempt,
        })
    }

    pub(crate) fn credential_lifecycle(
        &self,
        login: &VerifiedLogin,
        issued_epoch: Option<&Number>,
        rejection: Option<(f64, u16)>,
    ) {
        let verified_epoch = login
            .verified_at
            .duration_since(UNIX_EPOCH)
            .ok()
            .map(|time| time.as_secs_f64());
        self.append_event(json!({
            "time": Local::now().to_rfc3339_opts(SecondsFormat::Secs, false),
            "service": "chat2api",
            "event": if rejection.is_some() {
                "um_credential_first_rejected"
            } else {
                "um_credential_verified"
            },
            "round": login.round,
            "round_started_epoch": login.round_started_epoch,
            "token_iat": issued_epoch,
            "verified_epoch": verified_epoch,
            "first_rejected_epoch": rejection.map(|(epoch, _)| epoch),
            "upstream_status": rejection.map(|(_, status)| status),
        }));
    }

    pub(crate) fn listener_failure(&self, component: &str, operation: &str, error: &io::Error) {
        // Log just the operation and numeric OS error. Formatting into a fixed
        // buffer keeps the diagnostic small even during allocation pressure.
        let mut buffer = [0; 256];
        let mut line = Cursor::new(buffer.as_mut_slice());
        if writeln!(
            line,
            "{} WARNING listener_failure component={} operation={} kind={:?} os_error={:?}",
            Utc::now().format("%Y-%m-%dT%H:%M:%SZ"),
            component,
            operation,
            error.kind(),
            error.raw_os_error(),
        )
        .is_ok()
        {
            let len = line.position() as usize;
            if self.append(&buffer[..len]).is_err() || self.path.is_none() {
                let _ = io::stderr().lock().write_all(&buffer[..len]);
            }
        }
    }

    /// Record one final failure. This is best-effort by design: the log is
    /// diagnostic, so an unwritable path must not mask the upstream outcome.
    pub fn final_failure(&self, failure: FinalFailure<'_>) {
        if self.path.is_none() {
            return;
        }
        let row = json!({
            "time": Local::now().to_rfc3339_opts(SecondsFormat::Secs, false),
            "service": "chat2api",
            "event": "request_summary",
            "request_id": failure.request_id,
            "protocol": failure.protocol,
            "final": failure.final_status,
            "tries": failure.stats.tries,
            "physical_attempts": failure.stats.physical_attempts,
            "duration_ms": failure.started_at.elapsed().as_millis() as u64,
        });
        self.append_event(row);
    }

    fn append_event(&self, row: serde_json::Value) {
        let mut line = serde_json::to_string(&row).unwrap_or_default();
        line.push('\n');
        if self.append(line.as_bytes()).is_err() {
            eprintln!("[chat2api] service log write failed");
        }
    }

    fn append(&self, line: &[u8]) -> io::Result<()> {
        let Some(path) = &self.path else {
            return Ok(());
        };
        if let Some(parent) = path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
        {
            std::fs::create_dir_all(parent)?;
        }
        let _guard = self.lock.lock().expect("event log lock poisoned");
        let _retention = crate::retention_lock::RetentionLock::for_writer(path, self.desktop)?;
        OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)?
            .write_all(line)
    }
}
