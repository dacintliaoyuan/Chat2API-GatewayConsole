//! Anthropic Messages forwarding (`POST /v1/messages`).
//!
//! Ports `chat2api.Handler._compat_proxy` for
//! `upstream_path == "/api/v1/messages"`: the accepted body is forwarded
//! unchanged to `POST /api/v1/messages` with the stored upstream bearer and the
//! client's `Anthropic-Version`/`Anthropic-Beta` headers, and the response is
//! relayed byte for byte. The local `/api/v1/messages` alias is added by S2a AC6.

use std::collections::HashMap;
use std::net::TcpStream;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};

use crate::body::{read_json_body, BodyPolicy};
use crate::chat::{line_text, ChatResult, PRELUDE_MAX_BYTES, SSE_CONTENT_TYPE};
use crate::error::{ErrorProtocol, GatewayError};
use crate::event_log::{
    AttemptStats, FinalFailure, ModelStreamEnd, ModelStreamProtocol, StreamOutputTiming,
    StreamTerminalMarkers,
};
use crate::gate::Admission;
use crate::http::{
    peer_disconnected_nonblocking_preserving_timeout, write_chunk, write_response_head, Request,
    Response,
};
use crate::ledger::{
    anthropic_message_usage, anthropic_output_estimate, anthropic_usage_fields, merge_usage_max,
    message_tokens, usage_fields_to_json, NormalizedUsage, UsageRecord,
};
use crate::reauth::{self, AuthWaitBudget, StatusAction};
use crate::retry::{self, LastAttempt, RetryLimits, RetryOutcome, RetryState};
use crate::server::AppState;
use crate::upstream::{
    post_compat, BodyEndEvidence, NextItem, PostError, StreamReader, UpstreamBody, UpstreamResponse,
};

/// The frozen Anthropic Messages field whitelist.
///
/// `max_tokens` is required and must be a positive integer; `stream` is optional
/// but must be a bool when present. Unknown fields are refused, never ignored.
pub const MESSAGES_FIELDS: [&str; 13] = [
    "max_tokens",
    "messages",
    "metadata",
    "model",
    "stop_sequences",
    "stream",
    "system",
    "temperature",
    "thinking",
    "tool_choice",
    "tools",
    "top_k",
    "top_p",
];

/// Python `valid_messages_request`: shape-only admission for one shared body.
///
/// Python's `bool` is an `int` subclass, so `max_tokens: true` is explicitly
/// not a positive integer; `serde_json`'s `as_u64` already refuses bools,
/// floats, strings and negative numbers.
pub fn valid_messages_request(body: &Map<String, Value>) -> bool {
    if body
        .keys()
        .any(|key| !MESSAGES_FIELDS.contains(&key.as_str()))
    {
        return false;
    }
    if !body
        .get("model")
        .and_then(Value::as_str)
        .is_some_and(|value| !value.is_empty())
    {
        return false;
    }
    if !body
        .get("messages")
        .and_then(Value::as_array)
        .is_some_and(|value| !value.is_empty())
    {
        return false;
    }
    if !body
        .get("max_tokens")
        .and_then(Value::as_u64)
        .is_some_and(|value| value >= 1)
    {
        return false;
    }
    body.get("stream").map_or(true, Value::is_boolean)
}

struct AdmissionGuard<'a> {
    state: &'a AppState,
    admission: Option<Admission>,
}

impl Drop for AdmissionGuard<'_> {
    fn drop(&mut self) {
        if let (Some(gate), Some(admission)) = (self.state.gate.as_deref(), self.admission.take()) {
            gate.unregister_inflight(&admission.key_id, &admission.ctx);
            gate.release(&admission.key_id);
        }
    }
}

struct MessagesContext<'a, 'dispatch> {
    state: &'a AppState,
    dispatch: &'a crate::server::ModelDispatch<'dispatch>,
    model: &'a str,
    started_at: Instant,
    deadline: Instant,
    client_stream: bool,
    input_estimate: u64,
    key_id: Option<&'a str>,
    request_id: Option<&'a str>,
    http_request_id: &'a str,
    attribution: &'a str,
    upstream_body: Map<String, Value>,
    anthropic_headers: Vec<(String, String)>,
    origin: Option<String>,
}

/// Serve one Anthropic Messages request.
pub fn handle_messages(
    state: &AppState,
    request: &Request,
    stream: &mut TcpStream,
    admission: Option<Admission>,
) -> ChatResult {
    let dispatch = crate::server::ModelDispatch::new(state, request, stream);
    handle_messages_with_dispatch(state, request, stream, admission, &dispatch)
}

pub(crate) fn handle_messages_with_dispatch(
    state: &AppState,
    request: &Request,
    stream: &mut TcpStream,
    admission: Option<Admission>,
    dispatch: &crate::server::ModelDispatch<'_>,
) -> ChatResult {
    let key_id = admission.as_ref().map(|value| value.key_id.clone());
    let request_id = key_id.as_ref().map(|_| random_request_id());
    let attribution = if key_id.is_some() {
        "verified"
    } else {
        "absent"
    };
    let _guard = AdmissionGuard { state, admission };
    let body = match read_json_body(
        request,
        BodyPolicy::Share {
            max_request_bytes: state.config.share_max_request_bytes,
        },
    ) {
        Ok(Some(body)) => body,
        Ok(None) => {
            return ChatResult::Response(
                GatewayError::unsupported_messages_request().anthropic_response(),
            )
        }
        Err(error) => return ChatResult::Response(error.anthropic_response()),
    };
    if state.gate.is_some() && !valid_messages_request(&body) {
        return ChatResult::Response(
            GatewayError::unsupported_messages_request().anthropic_response(),
        );
    }
    let client_stream = body.get("stream").is_some_and(truthy);
    let model = body
        .get("model")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let started_at = Instant::now();
    let deadline = dispatch.deadline(started_at);
    dispatch.track_usage(&model, client_stream, "messages", "daily", started_at);
    let context = MessagesContext {
        state,
        dispatch,
        model: &model,
        started_at,
        deadline,
        client_stream,
        input_estimate: message_tokens(body.get("messages")),
        key_id: key_id.as_deref(),
        request_id: request_id.as_deref(),
        http_request_id: &request.request_id,
        attribution,
        upstream_body: body,
        anthropic_headers: anthropic_headers(request),
        origin: request
            .headers
            .get("Origin")
            .filter(|origin| state.config.allowed_origins.contains(*origin))
            .map(str::to_string),
    };
    if client_stream {
        forward_stream(&context, stream)
    } else {
        forward_json(&context)
    }
}

fn compat_ledger_status(status: u16) -> String {
    match status {
        401 => "reauthentication_required".to_string(),
        400 | 422 => format!("HTTP{status}"),
        _ => "upstream_unavailable".to_string(),
    }
}

fn record_usage(
    context: &MessagesContext<'_, '_>,
    status: &str,
    usage: Option<&Value>,
    output_estimate: u64,
) {
    record_usage_with_first_token(context, status, usage, output_estimate, None);
}

fn record_usage_with_first_token(
    context: &MessagesContext<'_, '_>,
    status: &str,
    usage: Option<&Value>,
    output_estimate: u64,
    first_token_ms: Option<u64>,
) {
    context.dispatch.record_usage(UsageRecord {
        model: context.model,
        stream: context.client_stream,
        started_at: context.started_at,
        usage,
        input_estimate: context.input_estimate,
        output_estimate,
        status,
        protocol: Some("messages"),
        key_id: context.key_id,
        request_id: crate::ledger::request_id(
            context.request_id,
            context.http_request_id,
            context.state.config.desktop_instance,
        ),
        attribution: context.attribution,
        first_token_ms,
    });
}

fn finish_client_disconnected(context: &MessagesContext<'_, '_>) -> ChatResult {
    context.dispatch.record_usage(UsageRecord {
        model: context.model,
        stream: context.client_stream,
        started_at: context.started_at,
        usage: None,
        input_estimate: if context.dispatch.sent_any() {
            context.input_estimate
        } else {
            0
        },
        output_estimate: 0,
        status: "client_disconnected",
        protocol: Some("messages"),
        key_id: context.key_id,
        request_id: crate::ledger::request_id(
            context.request_id,
            context.http_request_id,
            context.state.config.desktop_instance,
        ),
        attribution: context.attribution,
        first_token_ms: None,
    });
    ChatResult::ClientDisconnected
}

fn log_final_failure(context: &MessagesContext<'_, '_>, stats: &AttemptStats, result: &ChatResult) {
    let Some(final_status) = result.final_failure_status() else {
        return;
    };
    context.state.event_log.final_failure(FinalFailure {
        request_id: context.http_request_id,
        protocol: "messages",
        final_status,
        stats: *stats,
        started_at: context.started_at,
    });
}

fn forward_json(context: &MessagesContext<'_, '_>) -> ChatResult {
    let mut stats = AttemptStats::default();
    let result = forward_json_inner(context, &mut stats);
    log_final_failure(context, &stats, &result);
    result
}

fn forward_json_inner(context: &MessagesContext<'_, '_>, stats: &mut AttemptStats) -> ChatResult {
    let mut retry_state = RetryState::default();
    let mut last = LastAttempt::default();
    let mut auth_wait_budget = AuthWaitBudget::new(context.state.config.auth_wait_budget());
    let limits = RetryLimits::from_config(&context.state.config);
    loop {
        if Instant::now() >= context.deadline {
            record_usage(context, "request_deadline_exceeded", None, 0);
            return ChatResult::Response(last.deadline_error().anthropic_response());
        }
        if retry_state.physical_attempts >= context.state.config.max_physical_attempts {
            record_usage(context, "upstream_attempt_budget_exhausted", None, 0);
            return ChatResult::Response(
                reauth::final_error(&last, &retry_state).anthropic_response(),
            );
        }
        retry_state.record_attempt();
        stats.record_attempt();
        let attempt_started = Instant::now();
        let attempt = post_compat(
            context.dispatch,
            "/api/v1/messages",
            &serde_json::to_vec(&Value::Object(context.upstream_body.clone())).unwrap_or_default(),
            false,
            context.deadline,
            &context.anthropic_headers,
        );
        let attempt_elapsed = context.dispatch.attempt_elapsed(attempt_started);
        let (mut response, credential) = match attempt {
            Ok(response) => response,
            Err(PostError::Admission(result)) => {
                stats.tries -= 1;
                stats.physical_attempts -= 1;
                if matches!(result, ChatResult::ClientDisconnected) {
                    return finish_client_disconnected(context);
                }
                return result;
            }
            Err(PostError::Transport(failure)) => {
                context.state.proxy.observe_business_failure(None);
                last.record_transport(failure);
                if let Some(plan) = retry_state.plan(
                    RetryOutcome::Transport,
                    &limits,
                    context.deadline,
                    attempt_elapsed,
                ) {
                    match context.dispatch.wait_retry(plan.delay, context.deadline) {
                        retry::WaitOutcome::Elapsed => continue,
                        retry::WaitOutcome::ClientDisconnected => {
                            return finish_client_disconnected(context);
                        }
                        retry::WaitOutcome::Shutdown => {
                            return ChatResult::Written {
                                close: true,
                                failed: false,
                            };
                        }
                        retry::WaitOutcome::Deadline => {
                            record_usage(context, "request_deadline_exceeded", None, 0);
                            return ChatResult::Response(
                                last.deadline_error().anthropic_response(),
                            );
                        }
                    }
                }
                record_usage(context, failure.name(), None, 0);
                context
                    .state
                    .proxy
                    .record_business_transport_failure(failure);
                return ChatResult::Response(last.response(ErrorProtocol::Anthropic));
            }
        };
        let status = response.status;
        if status != 200 {
            match reauth::handle_non_success(
                context.state,
                context.dispatch,
                &mut retry_state,
                &mut last,
                response,
                attempt_elapsed,
                context.deadline,
                &mut auth_wait_budget,
                &credential,
            ) {
                StatusAction::Retry => continue,
                StatusAction::ClientDisconnected => {
                    return finish_client_disconnected(context);
                }
                StatusAction::Shutdown => {
                    return ChatResult::Written {
                        close: true,
                        failed: false,
                    };
                }
                StatusAction::Final {
                    error,
                    status,
                    deadline_exceeded,
                } => {
                    let ledger_status = if deadline_exceeded {
                        "request_deadline_exceeded".to_string()
                    } else {
                        status
                            .map(compat_ledger_status)
                            .unwrap_or_else(|| "request_deadline_exceeded".to_string())
                    };
                    record_usage(context, &ledger_status, None, 0);
                    return ChatResult::Response(error.anthropic_response());
                }
            }
        }
        let raw = match response.body.read_all() {
            Ok(raw) => raw,
            Err(failure) => {
                last.record_transport(failure);
                record_usage(context, failure.name(), None, 0);
                context
                    .state
                    .proxy
                    .record_business_transport_failure(failure);
                return ChatResult::Response(last.response(ErrorProtocol::Anthropic));
            }
        };
        let payload = serde_json::from_slice::<Value>(&raw).ok();
        let usage = payload.as_ref().and_then(anthropic_message_usage);
        let output_estimate = payload.as_ref().map(anthropic_output_estimate).unwrap_or(0);
        let usage_value = usage.as_ref().map(usage_fields_to_json);
        if payload
            .as_ref()
            .and_then(Value::as_object)
            .and_then(|payload| payload.get("content"))
            .and_then(Value::as_array)
            .is_some_and(|content| !content.is_empty())
        {
            context
                .state
                .proxy
                .record_business_success(context.http_request_id, "messages_completion", Some(200));
        }
        record_usage(context, "ok", usage_value.as_ref(), output_estimate);
        return ChatResult::Response(passthrough_response(status, &response, raw));
    }
}

fn forward_stream(context: &MessagesContext<'_, '_>, stream: &mut TcpStream) -> ChatResult {
    let mut stats = AttemptStats::default();
    let result = forward_stream_inner(context, stream, &mut stats);
    log_final_failure(context, &stats, &result);
    result
}

fn forward_stream_inner(
    context: &MessagesContext<'_, '_>,
    stream: &mut TcpStream,
    stats: &mut AttemptStats,
) -> ChatResult {
    let mut retry_state = RetryState::default();
    let mut last = LastAttempt::default();
    let mut auth_wait_budget = AuthWaitBudget::new(context.state.config.auth_wait_budget());
    let limits = RetryLimits::from_config(&context.state.config);
    loop {
        if Instant::now() >= context.deadline {
            record_usage(context, "request_deadline_exceeded", None, 0);
            return ChatResult::Response(last.deadline_error().anthropic_response());
        }
        if retry_state.physical_attempts >= context.state.config.max_physical_attempts {
            record_usage(context, "upstream_attempt_budget_exhausted", None, 0);
            return ChatResult::Response(
                reauth::final_error(&last, &retry_state).anthropic_response(),
            );
        }
        retry_state.record_attempt();
        stats.record_attempt();
        let attempt_started = Instant::now();
        let attempt = post_compat(
            context.dispatch,
            "/api/v1/messages",
            &serde_json::to_vec(&Value::Object(context.upstream_body.clone())).unwrap_or_default(),
            true,
            context.deadline,
            &context.anthropic_headers,
        );
        let attempt_elapsed = context.dispatch.attempt_elapsed(attempt_started);
        let (response, credential) = match attempt {
            Ok(response) => response,
            Err(PostError::Admission(result)) => {
                stats.tries -= 1;
                stats.physical_attempts -= 1;
                if matches!(result, ChatResult::ClientDisconnected) {
                    return finish_client_disconnected(context);
                }
                return result;
            }
            Err(PostError::Transport(failure)) => {
                context.state.proxy.observe_business_failure(None);
                last.record_transport(failure);
                if let Some(plan) = retry_state.plan(
                    RetryOutcome::Transport,
                    &limits,
                    context.deadline,
                    attempt_elapsed,
                ) {
                    match context.dispatch.wait_retry(plan.delay, context.deadline) {
                        retry::WaitOutcome::Elapsed => continue,
                        retry::WaitOutcome::ClientDisconnected => {
                            return finish_client_disconnected(context);
                        }
                        retry::WaitOutcome::Shutdown => {
                            return ChatResult::Written {
                                close: true,
                                failed: false,
                            };
                        }
                        retry::WaitOutcome::Deadline => {
                            record_usage(context, "request_deadline_exceeded", None, 0);
                            return ChatResult::Response(
                                last.deadline_error().anthropic_response(),
                            );
                        }
                    }
                }
                record_usage(context, failure.name(), None, 0);
                context
                    .state
                    .proxy
                    .record_business_transport_failure(failure);
                return ChatResult::Response(last.response(ErrorProtocol::Anthropic));
            }
        };
        let status = response.status;
        if status != 200 {
            match reauth::handle_non_success(
                context.state,
                context.dispatch,
                &mut retry_state,
                &mut last,
                response,
                attempt_elapsed,
                context.deadline,
                &mut auth_wait_budget,
                &credential,
            ) {
                StatusAction::Retry => continue,
                StatusAction::ClientDisconnected => {
                    return finish_client_disconnected(context);
                }
                StatusAction::Shutdown => {
                    return ChatResult::Written {
                        close: true,
                        failed: false,
                    };
                }
                StatusAction::Final {
                    error,
                    status,
                    deadline_exceeded,
                } => {
                    let ledger_status = if deadline_exceeded {
                        "request_deadline_exceeded".to_string()
                    } else {
                        status
                            .map(compat_ledger_status)
                            .unwrap_or_else(|| "request_deadline_exceeded".to_string())
                    };
                    record_usage(context, &ledger_status, None, 0);
                    return ChatResult::Response(error.anthropic_response());
                }
            }
        }
        let diagnostic = context.state.event_log.local_model_stream(
            &context.state.config,
            context.http_request_id,
            stats.physical_attempts,
            &response.headers,
        );
        let outcome = consume_stream(
            context,
            stream,
            response.body,
            &response.headers,
            attempt_started,
        );
        if let Some(diagnostic) = diagnostic {
            diagnostic.record(ModelStreamEnd {
                protocol: ModelStreamProtocol::Messages,
                outcome: outcome.status.reason(),
                body: outcome.body_end,
                markers: StreamTerminalMarkers::Messages {
                    message_stop: outcome.message_stop_seen,
                },
                output: outcome.output,
            });
        }
        if outcome.status == MessagesStreamStatus::ClientDisconnected {
            record_stream_usage(context, &outcome);
            return ChatResult::ClientDisconnected;
        }
        if !outcome.committed && outcome.status.is_retryable_precommit() {
            if let Some(plan) = retry_state.plan(
                RetryOutcome::Stream,
                &limits,
                context.deadline,
                outcome.elapsed,
            ) {
                match context.dispatch.wait_retry(plan.delay, context.deadline) {
                    retry::WaitOutcome::Elapsed => {}
                    retry::WaitOutcome::ClientDisconnected => {
                        return finish_client_disconnected(context);
                    }
                    retry::WaitOutcome::Shutdown => {
                        return ChatResult::Written {
                            close: true,
                            failed: false,
                        };
                    }
                    retry::WaitOutcome::Deadline => {
                        record_usage(context, "request_deadline_exceeded", None, 0);
                        return ChatResult::Response(
                            last.deadline_error().anthropic_response(),
                        );
                    }
                }
                continue;
            }
        }
        if outcome.committed && !outcome.status.is_success() {
            if matches!(
                outcome.status,
                MessagesStreamStatus::UpstreamReadError
                    | MessagesStreamStatus::UpstreamEofWithoutEvent
            ) {
                write_stream_error(stream, &outcome, context.http_request_id, context);
            }
            record_stream_usage(context, &outcome);
        } else if !outcome.committed && !outcome.status.is_success() {
            record_usage(context, "upstream_stream_error", None, 0);
            return ChatResult::Response(stream_error_response(&outcome));
        } else {
            record_stream_usage(context, &outcome);
        }
        return ChatResult::Written {
            close: true,
            failed: outcome.committed && !outcome.status.is_success(),
        };
    }
}

fn record_stream_usage(context: &MessagesContext<'_, '_>, outcome: &MessagesStreamOutcome) {
    if outcome.status.is_success() {
        context
            .state
            .proxy
            .record_business_success(context.http_request_id, "messages_stream", Some(200));
    } else if outcome.status != MessagesStreamStatus::ClientDisconnected {
        let class = match outcome.status {
            MessagesStreamStatus::RequestDeadline | MessagesStreamStatus::UpstreamFirstByteTimeout => {
                crate::upstream_fault::FaultClass::Timeout
            }
            MessagesStreamStatus::UpstreamReadError => {
                crate::upstream_fault::FaultClass::NetworkError
            }
            _ => crate::upstream_fault::FaultClass::StreamError,
        };
        context.state.proxy.record_business_failure(
            class,
            None,
            outcome.exception.map(str::to_string),
        );
    }
    record_usage_with_first_token(
        context,
        outcome.status.reason(),
        outcome.usage.as_ref(),
        outcome.output_chars / 4,
        outcome.first_token_ms,
    );
}

struct MessagesSseState {
    committed: bool,
    first_token_ms: Option<u64>,
    output: StreamOutputTiming,
    staged: Vec<u8>,
    staged_has_output: bool,
    event_lines: Vec<String>,
    message_stop_seen: bool,
    status: MessagesStreamStatus,
    exception: Option<&'static str>,
    usage: AnthropicUsageAccumulator,
}

impl MessagesSseState {
    fn new() -> Self {
        Self {
            committed: false,
            first_token_ms: None,
            output: StreamOutputTiming::default(),
            staged: Vec::new(),
            staged_has_output: false,
            event_lines: Vec::new(),
            message_stop_seen: false,
            status: MessagesStreamStatus::Ok,
            exception: None,
            usage: AnthropicUsageAccumulator::default(),
        }
    }
}

#[derive(Default)]
struct AnthropicUsageAccumulator {
    fields: NormalizedUsage,
    saw_input: bool,
    saw_output: bool,
    output_chars: u64,
}

impl AnthropicUsageAccumulator {
    fn observe(&mut self, event: &Value) {
        let event_type = event.get("type").and_then(Value::as_str);
        match event_type {
            Some("message_start") => {
                let usage = event
                    .get("message")
                    .and_then(Value::as_object)
                    .and_then(|message| message.get("usage"));
                let fields = anthropic_usage_fields(usage, true, false);
                self.saw_input = !fields.is_empty();
                self.merge(fields);
            }
            Some("message_delta") => {
                let fields = anthropic_usage_fields(event.get("usage"), false, true);
                if fields.completion_tokens.is_some() {
                    self.saw_output = true;
                }
                self.merge(fields);
            }
            _ => {}
        }
    }

    fn merge(&mut self, fields: NormalizedUsage) {
        self.fields = merge_usage_max(self.fields.clone(), fields);
    }

    fn observe_text(&mut self, piece: Option<&str>) {
        if let Some(piece) = piece.filter(|piece| !piece.is_empty()) {
            self.output_chars += piece.chars().count() as u64;
        }
    }

    fn usage(&self) -> Option<Value> {
        if self.fields.is_empty() {
            None
        } else {
            Some(usage_fields_to_json(&self.fields))
        }
    }
}

struct MessagesStreamOutcome {
    committed: bool,
    first_token_ms: Option<u64>,
    output: StreamOutputTiming,
    body_end: BodyEndEvidence,
    message_stop_seen: bool,
    status: MessagesStreamStatus,
    usage: Option<Value>,
    output_chars: u64,
    exception: Option<&'static str>,
    elapsed: Duration,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MessagesStreamStatus {
    Ok,
    ClientDisconnected,
    UpstreamFirstByteTimeout,
    RequestDeadline,
    UpstreamReadError,
    UpstreamEofWithoutEvent,
    UpstreamStreamError,
}

impl MessagesStreamStatus {
    fn reason(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::ClientDisconnected => "client_disconnected",
            Self::RequestDeadline => "request_deadline_exceeded",
            Self::UpstreamFirstByteTimeout => "upstream_first_byte_timeout",
            Self::UpstreamReadError => "upstream_read_error",
            Self::UpstreamEofWithoutEvent => "upstream_eof_without_event",
            Self::UpstreamStreamError => "upstream_stream_error",
        }
    }

    fn is_success(self) -> bool {
        self == Self::Ok
    }

    fn is_retryable_precommit(self) -> bool {
        matches!(
            self,
            Self::UpstreamFirstByteTimeout
                | Self::UpstreamReadError
                | Self::UpstreamEofWithoutEvent
        )
    }
}

enum EventAction {
    Continue,
    Stop(MessagesStreamStatus),
}

fn consume_stream(
    context: &MessagesContext<'_, '_>,
    stream: &mut TcpStream,
    body: UpstreamBody,
    upstream_headers: &HashMap<String, String>,
    attempt_started: Instant,
) -> MessagesStreamOutcome {
    let reader = StreamReader::start(body);
    let mut state = MessagesSseState::new();
    let first_data_deadline=context.dispatch.first_deadline(context.deadline);
    loop {
        if peer_disconnected_nonblocking_preserving_timeout(stream) {
            state.status = MessagesStreamStatus::ClientDisconnected;
            break;
        }
        if context.state.config.desktop_limits.is_some() && Instant::now()>=context.deadline {
            state.status=MessagesStreamStatus::RequestDeadline;
            break;
        }
        if !state.committed && Instant::now() >= first_data_deadline {
            state.status = MessagesStreamStatus::UpstreamFirstByteTimeout;
            break;
        }
        match reader.next_item(Duration::from_millis(50)) {
            NextItem::Timeout => continue,
            NextItem::End => {
                if !state.event_lines.is_empty() {
                    if let EventAction::Stop(status) =
                        process_event(stream, context, &mut state, upstream_headers, false)
                    {
                        state.status = status;
                    }
                }
                if state.status == MessagesStreamStatus::Ok && !state.message_stop_seen {
                    state.status = if peer_disconnected_nonblocking_preserving_timeout(stream) {
                        MessagesStreamStatus::ClientDisconnected
                    } else {
                        MessagesStreamStatus::UpstreamEofWithoutEvent
                    };
                }
                break;
            }
            NextItem::Error(error) => {
                state.status = MessagesStreamStatus::UpstreamReadError;
                state.exception = Some(error.name);
                break;
            }
            NextItem::Line(line) => {
                let text = line_text(&line);
                if text.is_empty() {
                    let action = process_event(stream, context, &mut state, upstream_headers, true);
                    state.event_lines.clear();
                    if let EventAction::Stop(status) = action {
                        state.status = status;
                        break;
                    }
                } else {
                    state.event_lines.push(text);
                }
            }
        }
    }
    let body_end = reader.body_end_evidence();
    reader.cancel();
    drop(reader);
    MessagesStreamOutcome {
        committed: state.committed,
        first_token_ms: state.first_token_ms,
        output: state.output,
        body_end,
        message_stop_seen: state.message_stop_seen,
        status: state.status,
        usage: state.usage.usage(),
        output_chars: state.usage.output_chars,
        exception: state.exception,
        elapsed: attempt_started.elapsed(),
    }
}

fn process_event(
    stream: &mut TcpStream,
    context: &MessagesContext<'_, '_>,
    state: &mut MessagesSseState,
    upstream_headers: &HashMap<String, String>,
    had_separator: bool,
) -> EventAction {
    let merged = state.event_lines.join("\n");
    let wire = if state.event_lines.is_empty() {
        b"\n".to_vec()
    } else {
        let mut wire = merged.into_bytes();
        if had_separator {
            wire.extend_from_slice(b"\n\n");
        } else {
            wire.push(b'\n');
        }
        wire
    };
    let data_text = state
        .event_lines
        .iter()
        .filter_map(|line| line.strip_prefix("data:"))
        .map(str::trim_start)
        .collect::<Vec<_>>()
        .join("\n");
    let event = if !data_text.is_empty() && data_text != "[DONE]" {
        serde_json::from_str::<Value>(&data_text).ok()
    } else {
        None
    };

    let mut text_piece = None;
    let mut thinking_piece = None;
    let mut tool_action = false;
    let mut terminal = false;
    if let Some(event) = event.as_ref() {
        state.usage.observe(event);
        if let Some(delta) = event.get("delta").and_then(Value::as_object) {
            if let Some(text) = delta.get("text").and_then(Value::as_str) {
                text_piece = Some(text);
            }
            if let Some(thinking) = delta.get("thinking").and_then(Value::as_str) {
                thinking_piece = Some(thinking);
            }
            if delta.get("type").and_then(Value::as_str) == Some("input_json_delta")
                && delta.get("partial_json").is_some_and(truthy)
            {
                tool_action = true;
            }
        }
        if let Some(block) = event.get("content_block").and_then(Value::as_object) {
            if block.get("type").and_then(Value::as_str) == Some("tool_use")
                && block
                    .get("input")
                    .and_then(Value::as_object)
                    .is_some_and(|input| !input.is_empty())
            {
                tool_action = true;
            }
        }
        let event_type = event.get("type").and_then(Value::as_str);
        terminal = matches!(event_type, Some("message_stop" | "error"));
        if event_type == Some("message_stop") {
            state.message_stop_seen = true;
        } else if event_type == Some("error") {
            state.status = MessagesStreamStatus::UpstreamStreamError;
        }
    }
    state.usage.observe_text(thinking_piece);
    state.usage.observe_text(text_piece);
    let content_block_text = event
        .as_ref()
        .and_then(|event| event.get("content_block"))
        .and_then(Value::as_object)
        .and_then(|block| block.get("text"))
        .and_then(Value::as_str);
    let substantive = thinking_piece.is_some_and(|piece| !piece.is_empty())
        || text_piece.is_some_and(|piece| !piece.is_empty())
        || content_block_text.is_some_and(|text| !text.is_empty())
        || tool_action;
    if substantive {
        // Prelude overflow and terminal-only streams commit without any
        // substantive output; only the first real delta starts the clock.
        crate::ledger::mark_first_token(context.started_at, &mut state.first_token_ms);
    }

    if terminal && state.status == MessagesStreamStatus::UpstreamStreamError {
        if state.committed && !peer_disconnected_nonblocking_preserving_timeout(stream) {
            if write_chunk(stream, &wire).is_err() {
                context.dispatch.capture_write_failed();
                return EventAction::Stop(MessagesStreamStatus::ClientDisconnected);
            }
            context.dispatch.capture_stream_event(&wire);
            if substantive {
                state.output.observe(context.started_at);
            }
        }
        // An upstream error before any substantive event never reaches the
        // client: the 200 stays uncommitted so the request can fail as HTTP 502
        // (or be retried) instead of relaying an error behind a success status.
        // A confirmed client half-close also must not mask an explicit upstream
        // error or cause another write to that client.
        return EventAction::Stop(state.status);
    }
    if peer_disconnected_nonblocking_preserving_timeout(stream) {
        return EventAction::Stop(MessagesStreamStatus::ClientDisconnected);
    }
    if state.committed {
        if write_chunk(stream, &wire).is_err() {
            context.dispatch.capture_write_failed();
            return EventAction::Stop(MessagesStreamStatus::ClientDisconnected);
        }
        context.dispatch.capture_stream_event(&wire);
        if substantive {
            state.output.observe(context.started_at);
        }
        return if terminal {
            EventAction::Stop(state.status)
        } else {
            EventAction::Continue
        };
    }
    state.staged.extend_from_slice(&wire);
    state.staged_has_output |= substantive;
    if state.staged.len() > PRELUDE_MAX_BYTES {
        if !flush_prelude(stream, context, state, upstream_headers) {
            return EventAction::Stop(MessagesStreamStatus::ClientDisconnected);
        }
        return if terminal {
            EventAction::Stop(state.status)
        } else {
            EventAction::Continue
        };
    }
    if thinking_piece.is_some_and(|piece| !piece.is_empty()) {
        if !flush_prelude(stream, context, state, upstream_headers) {
            return EventAction::Stop(MessagesStreamStatus::ClientDisconnected);
        }
        return if terminal {
            EventAction::Stop(state.status)
        } else {
            EventAction::Continue
        };
    }
    if text_piece.is_some_and(|piece| !piece.is_empty()) || tool_action || terminal {
        if !flush_prelude(stream, context, state, upstream_headers) {
            return EventAction::Stop(MessagesStreamStatus::ClientDisconnected);
        }
        return if terminal {
            EventAction::Stop(state.status)
        } else {
            EventAction::Continue
        };
    }
    EventAction::Continue
}

fn flush_prelude(
    stream: &mut TcpStream,
    context: &MessagesContext<'_, '_>,
    state: &mut MessagesSseState,
    upstream_headers: &HashMap<String, String>,
) -> bool {
    state.committed = true;
    if !commit_headers(stream, context, upstream_headers) {
        return false;
    }
    let staged = std::mem::take(&mut state.staged);
    if write_chunk(stream, &staged).is_err() {
        context.dispatch.capture_write_failed();
        return false;
    }
    context.dispatch.capture_stream_event(&staged);
    if std::mem::take(&mut state.staged_has_output) {
        state.output.observe(context.started_at);
    }
    true
}

fn commit_headers(
    stream: &mut TcpStream,
    context: &MessagesContext<'_, '_>,
    upstream_headers: &HashMap<String, String>,
) -> bool {
    let mut headers = Vec::new();
    match upstream_headers.get("content-type") {
        Some(value) => headers.push(("Content-Type".to_string(), value.clone())),
        None => headers.push(("Content-Type".to_string(), SSE_CONTENT_TYPE.to_string())),
    }
    if let Some(value) = upstream_headers.get("cache-control") {
        headers.push(("Cache-Control".to_string(), value.clone()));
    }
    headers.push((
        "X-Request-Id".to_string(),
        context.http_request_id.to_string(),
    ));
    if let Some(origin) = &context.origin {
        headers.push(("Access-Control-Allow-Origin".to_string(), origin.clone()));
    }
    headers.push(("Connection".to_string(), "close".to_string()));
    if write_response_head(stream, 200, &headers).is_err() {
        context.dispatch.capture_write_failed();
        return false;
    }
    true
}

fn stream_error_response(outcome: &MessagesStreamOutcome) -> Response {
    let error = match outcome.status {
        MessagesStreamStatus::RequestDeadline | MessagesStreamStatus::UpstreamFirstByteTimeout => GatewayError::upstream_timeout(),
        _ => GatewayError::new(
            502,
            "Upstream compatibility stream failed before any event",
            "upstream_stream_error",
        ),
    };
    error
        .with_detail(Value::String(outcome.status.reason().to_string()))
        .anthropic_response()
}

fn write_stream_error(
    stream: &mut TcpStream,
    outcome: &MessagesStreamOutcome,
    request_id: &str,
    context: &MessagesContext<'_, '_>,
) {
    let (code, message, reason) = match outcome.status {
        MessagesStreamStatus::UpstreamReadError => {
            let name = outcome.exception.unwrap_or("ConnectionError");
            (
                "upstream_stream_error",
                format!(
                    "Upstream connection failed mid-stream ({name}); the completion is incomplete."
                ),
                "upstream_read_error",
            )
        }
        MessagesStreamStatus::UpstreamEofWithoutEvent => (
            "upstream_eof_without_event",
            "Upstream closed the stream before the terminal event; the completion is incomplete."
                .to_string(),
            "upstream_eof_without_event",
        ),
        _ => (
            "upstream_stream_error",
            "Upstream stream failed; the completion is incomplete.".to_string(),
            outcome.status.reason(),
        ),
    };
    let mut payload = json!({"type": "error", "error": {
        "type": "api_error",
        "message": message,
        "code": code,
        "detail": {
            "reason": reason,
            "request_id": request_id,
        },
    }});
    if let Some(exception) = outcome.exception {
        payload["error"]["detail"]["exception"] = json!(exception);
    }
    let mut event = b"event: error\ndata: ".to_vec();
    if let Ok(raw) = serde_json::to_vec(&payload) {
        event.extend_from_slice(&raw);
    }
    event.extend_from_slice(b"\n\n");
    if write_chunk(stream, &event).is_err() {
        context.dispatch.capture_write_failed();
    }
}

fn passthrough_response(status: u16, upstream: &UpstreamResponse, raw: Vec<u8>) -> Response {
    let mut response = Response::new(status, raw);
    for name in ["content-type", "content-length", "cache-control"] {
        if let Some(value) = upstream.headers.get(name) {
            response = response.with_header(name, value);
        }
    }
    response
}

fn anthropic_headers(request: &Request) -> Vec<(String, String)> {
    let mut headers = Vec::new();
    for name in ["Anthropic-Version", "Anthropic-Beta"] {
        if let Some(value) = request.headers.get(name).filter(|value| !value.is_empty()) {
            headers.push((name.to_string(), value.to_string()));
        }
    }
    headers
}

fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(value) => *value,
        Value::Number(value) => value.as_f64().is_some_and(|value| value != 0.0),
        Value::String(value) => !value.is_empty(),
        Value::Array(value) => !value.is_empty(),
        Value::Object(value) => !value.is_empty(),
    }
}

/// Python `secrets.token_hex(16)`: 32 lowercase hex characters.
fn random_request_id() -> String {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let mut hasher = Sha256::new();
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    hasher.update(nanos.to_le_bytes());
    hasher.update(COUNTER.fetch_add(1, Ordering::SeqCst).to_le_bytes());
    hasher.update(std::process::id().to_le_bytes());
    let digest = hasher.finalize();
    digest[..16]
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::{Shutdown, TcpListener};
    use std::sync::Arc;
    use std::thread;

    fn test_state() -> Arc<AppState> {
        let mut config = crate::config::GatewayConfig::default();
        config.upstream_base_url = "http://127.0.0.1:9".to_string();
        let proxy = Arc::new(
            crate::readonly::ProxyState::new(&config).expect("proxy state"),
        );
        Arc::new(AppState {
            config: config.clone(),
            ledger: Arc::clone(&proxy.ledger),
            event_log: Arc::clone(&proxy.event_log),
            proxy,
            gate: None,
            control_token: None,
            local_api_key: config.local_api_key.clone(),
            require_local_api_key: false,
            reauth: Arc::new(crate::reauth::ReauthenticationService::new(
                Arc::new(crate::reauth::MissingLoginProvider),
                crate::reauth::ReauthLimits::from_config(&config),
            )),
            login: None,
            watch: Arc::new(crate::watch::WatchStatus::new()),
            shutdown_request: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            capture: None,
            desktop_drain: None,
        })
    }

    fn test_request() -> Request {
        Request {
            method: "POST".to_string(),
            target: "/v1/messages".to_string(),
            headers: crate::http::Headers::default(),
            body: crate::http::BodyRead::Complete(b"{}".to_vec()),
            peer_ip: "127.0.0.1".parse().expect("peer ip"),
            request_id: "request-id".to_string(),
        }
    }

    fn loopback_pair() -> (TcpStream, TcpStream) {
        let listener = TcpListener::bind("127.0.0.1:0").expect("listener");
        let addr = listener.local_addr().expect("listener address");
        let peer = thread::spawn(move || TcpStream::connect(addr).expect("client stream"));
        let (stream, _) = listener.accept().expect("gateway stream");
        (stream, peer.join().expect("client thread"))
    }

    fn half_close_with_unread_bytes(stream: &TcpStream, peer: &TcpStream) {
        let mut peer = peer.try_clone().expect("clone peer");
        peer.write_all(b"unread").expect("write unread bytes");
        peer.shutdown(Shutdown::Write).expect("half-close client");
        let deadline = Instant::now() + Duration::from_secs(1);
        while !peer_disconnected_nonblocking_preserving_timeout(stream) {
            assert!(
                Instant::now() < deadline,
                "client half-close was not observed before the deadline"
            );
            thread::yield_now();
            thread::sleep(Duration::from_millis(1));
        }
    }

    fn assert_no_peer_bytes(peer: &mut TcpStream) {
        peer.set_nonblocking(true).expect("nonblocking peer");
        let mut buffer = [0u8; 256];
        match peer.read(&mut buffer) {
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {}
            Ok(0) => panic!("unexpected peer EOF"),
            Ok(read) => panic!(
                "unexpected bytes after client cancellation: {}",
                String::from_utf8_lossy(&buffer[..read])
            ),
            Err(error) => panic!("unexpected peer read error: {error}"),
        }
    }

    fn read_peer_available(peer: &mut TcpStream) -> Vec<u8> {
        peer.set_read_timeout(Some(Duration::from_millis(100)))
            .expect("peer read timeout");
        let mut raw = Vec::new();
        let mut buffer = [0u8; 512];
        match peer.read(&mut buffer) {
            Ok(0) => {}
            Ok(read) => raw.extend_from_slice(&buffer[..read]),
            Err(error)
                if error.kind() == std::io::ErrorKind::WouldBlock
                    || error.kind() == std::io::ErrorKind::TimedOut => {}
            Err(error) => panic!("unexpected peer read error: {error}"),
        }
        raw
    }

    fn test_context<'a, 'dispatch>(
        state: &'a AppState,
        dispatch: &'a crate::server::ModelDispatch<'dispatch>,
    ) -> MessagesContext<'a, 'dispatch> {
        MessagesContext {
            state,
            dispatch,
            model: "claude-x",
            started_at: Instant::now(),
            deadline: Instant::now() + Duration::from_secs(5),
            client_stream: true,
            input_estimate: 0,
            key_id: None,
            request_id: None,
            http_request_id: "request-id",
            attribution: "absent",
            upstream_body: Map::new(),
            anthropic_headers: Vec::new(),
            origin: None,
        }
    }

    #[test]
    fn message_stop_is_not_written_after_unread_half_close() {
        let state = test_state();
        let (mut stream, mut peer) = loopback_pair();
        let request = test_request();
        let dispatch = crate::server::ModelDispatch::new(&state, &request, &stream);
        let context = test_context(&state, &dispatch);
        half_close_with_unread_bytes(&stream, &peer);
        let mut sse = MessagesSseState::new();
        sse.committed = true;
        sse.event_lines = vec![
            "event: message_stop".to_string(),
            "data: {\"type\":\"message_stop\"}".to_string(),
        ];

        let action = process_event(
            &mut stream,
            &context,
            &mut sse,
            &HashMap::new(),
            true,
        );
        assert!(matches!(
            action,
            EventAction::Stop(MessagesStreamStatus::ClientDisconnected)
        ));
        assert_no_peer_bytes(&mut peer);
    }

    #[test]
    fn message_stop_before_commit_is_not_committed_after_unread_half_close() {
        let state = test_state();
        let (mut stream, mut peer) = loopback_pair();
        let request = test_request();
        let dispatch = crate::server::ModelDispatch::new(&state, &request, &stream);
        let context = test_context(&state, &dispatch);
        half_close_with_unread_bytes(&stream, &peer);
        let mut sse = MessagesSseState::new();
        sse.event_lines = vec![
            "event: message_stop".to_string(),
            "data: {\"type\":\"message_stop\"}".to_string(),
        ];

        let action = process_event(
            &mut stream,
            &context,
            &mut sse,
            &HashMap::new(),
            true,
        );
        assert!(matches!(
            action,
            EventAction::Stop(MessagesStreamStatus::ClientDisconnected)
        ));
        assert!(!sse.committed);
        assert_no_peer_bytes(&mut peer);
    }

    #[test]
    fn explicit_upstream_error_is_not_masked_by_unread_half_close() {
        let state = test_state();
        let (mut stream, mut peer) = loopback_pair();
        let request = test_request();
        let dispatch = crate::server::ModelDispatch::new(&state, &request, &stream);
        let context = test_context(&state, &dispatch);
        half_close_with_unread_bytes(&stream, &peer);
        let mut sse = MessagesSseState::new();
        sse.committed = true;
        sse.event_lines = vec![
            "event: error".to_string(),
            "data: {\"type\":\"error\",\"error\":{\"type\":\"overloaded_error\",\"message\":\"overloaded\"}}"
                .to_string(),
        ];

        let action = process_event(
            &mut stream,
            &context,
            &mut sse,
            &HashMap::new(),
            true,
        );
        assert!(matches!(
            action,
            EventAction::Stop(MessagesStreamStatus::UpstreamStreamError)
        ));
        assert_no_peer_bytes(&mut peer);
    }

    #[test]
    fn delivered_message_stop_stays_ok_when_client_closes_after_receiving_it() {
        let state = test_state();
        let (mut stream, mut peer) = loopback_pair();
        let request = test_request();
        let dispatch = crate::server::ModelDispatch::new(&state, &request, &stream);
        let context = test_context(&state, &dispatch);
        let mut sse = MessagesSseState::new();
        sse.committed = true;
        sse.event_lines = vec![
            "event: message_stop".to_string(),
            "data: {\"type\":\"message_stop\"}".to_string(),
        ];

        let action = process_event(
            &mut stream,
            &context,
            &mut sse,
            &HashMap::new(),
            true,
        );
        assert!(matches!(
            action,
            EventAction::Stop(MessagesStreamStatus::Ok)
        ));
        let raw = read_peer_available(&mut peer);
        assert!(
            raw.windows(b"event: message_stop".len())
                .any(|window| window == b"event: message_stop"),
            "the connected client must receive the successful terminal frame"
        );
        let mut peer = peer.try_clone().expect("clone peer");
        peer.write_all(b"unread").expect("write unread bytes");
        peer.shutdown(Shutdown::Write).expect("close client");
        assert_eq!(sse.status, MessagesStreamStatus::Ok);
    }

    #[test]
    fn delivered_error_stays_upstream_error_when_client_closes_after_receiving_it() {
        let state = test_state();
        let (mut stream, mut peer) = loopback_pair();
        let request = test_request();
        let dispatch = crate::server::ModelDispatch::new(&state, &request, &stream);
        let context = test_context(&state, &dispatch);
        let mut sse = MessagesSseState::new();
        sse.committed = true;
        sse.event_lines = vec![
            "event: error".to_string(),
            "data: {\"type\":\"error\",\"error\":{\"type\":\"overloaded_error\",\"message\":\"overloaded\"}}"
                .to_string(),
        ];

        let action = process_event(
            &mut stream,
            &context,
            &mut sse,
            &HashMap::new(),
            true,
        );
        assert!(matches!(
            action,
            EventAction::Stop(MessagesStreamStatus::UpstreamStreamError)
        ));
        let raw = read_peer_available(&mut peer);
        assert!(
            raw.windows(b"event: error".len())
                .any(|window| window == b"event: error"),
            "the connected client must receive the upstream error event"
        );
        let mut peer = peer.try_clone().expect("clone peer");
        peer.write_all(b"unread").expect("write unread bytes");
        peer.shutdown(Shutdown::Write).expect("close client");
        assert_eq!(
            sse.status,
            MessagesStreamStatus::UpstreamStreamError,
            "closing after delivery must not overwrite the upstream error outcome"
        );
    }
}
