//! Chat Completions forwarding (`POST /v1/chat/completions` and the two local
//! compatibility aliases).
//!
//! This is the S1b slice: non-stream JSON relay, SSE byte passthrough, the
//! pre-commit staging/commit gate, pre-commit 502 vs post-commit in-band error,
//! the first-byte/silence/total budgets, hidden retries before any SSE event,
//! client-disconnect cancellation and the share ledger row. The Python behavior
//! being ported is `chat2api.Handler._chat` and `_UpstreamStream`.

use std::net::TcpStream;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};

use crate::body::{read_json_body, BodyPolicy};
use crate::error::{ErrorProtocol, GatewayError};
use crate::event_log::{
    AttemptStats, ChatAttemptEvidence, FinalFailure, ModelStreamEnd, ModelStreamProtocol,
    StreamOutputTiming, StreamTerminalMarkers,
};
use crate::gate::{Admission, ShareGate};
use crate::http::{write_chunk, write_response_head, Request, Response};
use crate::ledger::{estimate_tokens, merge_usage_snapshots, message_tokens, UsageRecord};
use crate::reauth::{self, AuthWaitBudget, StatusAction};
use crate::retry::{self, LastAttempt, RetryLimits, RetryOutcome, RetryState};
use crate::server::{valid_chat_request, AppState};
use crate::upstream::{
    BodyEndEvidence, NextItem, PostError, StreamReader, UpstreamBody, UpstreamFailure,
    UpstreamResponse,
};

/// SSE content type used after the 200 commit.
pub const SSE_CONTENT_TYPE: &str = "text/event-stream; charset=utf-8";
/// Maximum held-back prelude bytes before the 200 commit.
pub const PRELUDE_MAX_BYTES: usize = 64 * 1024;
/// Python `STREAM_ERROR_MESSAGES` values.
pub const UPSTREAM_EOF_WITHOUT_DONE: &str =
    "Upstream closed the stream before the completion finished (no [DONE] received).";
pub const UPSTREAM_READ_ERROR: &str = "Upstream connection failed while streaming.";
pub const UPSTREAM_FIRST_BYTE_TIMEOUT: &str =
    "Upstream sent no stream data within the first-byte budget.";
pub const UPSTREAM_MISSING_FINISH_REASON: &str =
    "Upstream finished the stream ([DONE]) without a finish_reason; the completion is incomplete.";
pub const UPSTREAM_PRELUDE_OVERFLOW: &str =
    "Upstream sent too much non-event data before the first event; the held-back prelude exceeded its byte bound.";
pub const UPSTREAM_STREAM_ERROR: &str =
    "Upstream reported an explicit stream error; the completion is incomplete.";
pub const REQUEST_DEADLINE_EXCEEDED: &str = "Upstream request could not start another attempt";

/// The outcome of one Chat route.
pub enum ChatResult {
    /// A normal response, written by the connection loop.
    Response(Response),
    /// The route wrote the response itself; `close` ends the connection and
    /// `failed` marks an in-band error as a final failure for the event log.
    Written { close: bool, failed: bool },
    /// The client disconnected. Before commit no response was written; after
    /// commit the open stream ended without being treated as a route failure.
    ClientDisconnected,
}

impl ChatResult {
    /// The final failure label used by the runtime event log.
    pub fn final_failure_status(&self) -> Option<String> {
        match self {
            Self::Response(response) if response.status >= 400 => {
                Some(format!("HTTP{}", response.status))
            }
            Self::Written { failed: true, .. } => Some("stream_error".to_string()),
            _ => None,
        }
    }
}

struct AdmissionGuard<'a> {
    gate: Option<&'a ShareGate>,
    admission: Option<Admission>,
}

impl Drop for AdmissionGuard<'_> {
    fn drop(&mut self) {
        if let (Some(gate), Some(admission)) = (self.gate, self.admission.take()) {
            gate.unregister_inflight(&admission.key_id, &admission.ctx);
            gate.release(&admission.key_id);
        }
    }
}

/// Serve one Chat request.
pub fn handle_chat(
    state: &AppState,
    request: &Request,
    stream: &mut TcpStream,
    admission: Option<Admission>,
) -> ChatResult {
    let dispatch = crate::server::ModelDispatch::new(state, request, stream);
    handle_chat_with_dispatch(state, request, stream, admission, &dispatch)
}

pub(crate) fn handle_chat_with_dispatch(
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
    let _guard = AdmissionGuard {
        gate: state.gate.as_deref(),
        admission,
    };
    let body = match read_json_body(
        request,
        BodyPolicy::Share {
            max_request_bytes: state.config.share_max_request_bytes,
        },
    ) {
        Ok(Some(body)) => body,
        Ok(None) => Map::new(),
        Err(error) => return ChatResult::Response(error.response()),
    };
    if state.gate.is_some() && !valid_chat_request(&body) {
        return ChatResult::Response(GatewayError::unsupported_chat_request().response());
    }
    if !body
        .get("messages")
        .and_then(Value::as_array)
        .is_some_and(|messages| !messages.is_empty())
    {
        return ChatResult::Response(
            GatewayError::new(
                400,
                "Request body is missing the messages field",
                "chat2api_error",
            )
            .response(),
        );
    }

    let model = body
        .get("model")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let client_stream = body.get("stream").is_some_and(truthy);
    let source = if state.config.desktop_instance
        && client_stream
        && request.headers.get("X-Model-Test") == Some("speed")
    {
        if let Err(error) = crate::server::control_allowed(state, request) {
            return ChatResult::Response(error.response());
        }
        "speed_test"
    } else {
        "daily"
    };
    let started_at = Instant::now();
    let deadline = dispatch.deadline(started_at);
    let mut upstream_body = body.clone();
    if client_stream {
        upstream_body
            .entry("stream_options".to_string())
            .or_insert_with(|| json!({"include_usage": true}));
        upstream_body.insert("stream".to_string(), Value::Bool(true));
    }
    let origin = request
        .headers
        .get("Origin")
        .filter(|origin| state.config.allowed_origins.contains(*origin))
        .map(str::to_string);
    dispatch.track_usage(&model, client_stream, "chat", source, started_at);
    let context = ChatContext {
        source,
        state,
        dispatch,
        model: &model,
        started_at,
        deadline,
        input_estimate: message_tokens(upstream_body.get("messages")),
        key_id: key_id.as_deref(),
        request_id: request_id.as_deref(),
        http_request_id: &request.request_id,
        attribution,
        upstream_body,
        origin,
    };
    if client_stream {
        forward_stream(&context, stream)
    } else {
        forward_json(&context)
    }
}

struct ChatContext<'a, 'dispatch> {
    source: &'static str,
    state: &'a AppState,
    dispatch: &'a crate::server::ModelDispatch<'dispatch>,
    model: &'a str,
    started_at: Instant,
    deadline: Instant,
    input_estimate: u64,
    key_id: Option<&'a str>,
    request_id: Option<&'a str>,
    http_request_id: &'a str,
    attribution: &'a str,
    upstream_body: Map<String, Value>,
    origin: Option<String>,
}

impl ChatContext<'_, '_> {
    fn record(&self, record: UsageRecord<'_>) {
        self.dispatch.record_sourced_usage(record, self.source);
    }
}

fn finish_unwritten_chat_shutdown(context: &ChatContext<'_, '_>) -> Option<ChatResult> {
    context
        .dispatch
        .shutdown_requested()
        .then(|| context.dispatch.unwritten_chat_shutdown_result())
}

fn unwritten_shutdown_overrides(
    context: &ChatContext<'_, '_>,
    committed: bool,
    status: StreamStatus,
) -> bool {
    !committed
        && status != StreamStatus::UpstreamStreamError
        && context.dispatch.shutdown_requested()
}

fn finish_json_response(context: &ChatContext<'_, '_>, response: Response) -> ChatResult {
    finish_unwritten_chat_shutdown(context).unwrap_or(ChatResult::Response(response))
}

fn post_chat_attempt(
    context: &ChatContext<'_, '_>,
    body: &Map<String, Value>,
    streaming: bool,
    compat_retry_used: bool,
    attempt: u32,
    attempt_started: Instant,
) -> (Result<(UpstreamResponse, crate::readonly::UpstreamCredential, bool), PostError>, Duration) {
    let mut result = crate::upstream::post_compat(
        context.dispatch,
        "/api/chat/completions",
        &serde_json::to_vec(&Value::Object(body.clone())).unwrap_or_default(),
        streaming,
        context.deadline,
        &[],
    );
    let elapsed = context.dispatch.attempt_elapsed(attempt_started);
    let sent_stream_options = body.contains_key("stream_options");
    let status = result.as_ref().ok().map(|(response, _)| response.status);
    let retry_without_stream_options = status == Some(400) && sent_stream_options && !compat_retry_used;

    let log = &context.state.event_log;
    if context.state.config.role == crate::config::Role::Local
        && log.enabled()
        && (status == Some(400) || compat_retry_used)
    {
        let (reason, error_body) = match &mut result {
            Ok((response, _)) if retry_without_stream_options => {
                let text = response.read_discarded_error_text();
                if text == Err(UpstreamFailure::Timeout) {
                    (Some("unknown"), Some("not_ready"))
                } else {
                    chat_error_evidence(text.as_deref().map_err(|error| *error))
                }
            }
            Ok((response, _)) if response.status == 400 => {
                chat_error_evidence(response.capture_error_text())
            }
            _ => (None, None),
        };
        log.chat_attempt(ChatAttemptEvidence {
            request_id: context.http_request_id,
            attempt,
            upstream_status: status,
            upstream_request_id: result
                .as_ref()
                .ok()
                .and_then(|(response, _)| crate::upstream::safe_upstream_request_id(&response.headers)),
            transport_error: match &result {
                Err(PostError::Transport(error)) => Some(error.name()),
                _ => None,
            },
            reason,
            error_body,
            stream_options: if compat_retry_used {
                "removed_for_retry"
            } else if sent_stream_options {
                "sent"
            } else {
                "absent"
            },
            retry_without_stream_options,
        });
    }
    (result.map(|(response, credential)| (response, credential, retry_without_stream_options)), elapsed)
}

fn chat_error_evidence(
    text: Result<&str, UpstreamFailure>,
) -> (Option<&'static str>, Option<&'static str>) {
    let text = match text {
        Err(_) => return (Some("unknown"), Some("read_failed")),
        Ok(text) if text.trim().is_empty() => return (Some("unknown"), Some("empty")),
        Ok(text) => text,
    };
    let value = serde_json::from_str::<Value>(text).unwrap_or(Value::Null);
    let reason = [&value["error"], &value["detail"], &value]
        .into_iter()
        .find_map(|detail| {
            if detail["param"].as_str() == Some("stream_options") {
                return Some("stream_options");
            }
            [detail["code"].as_str(), detail["type"].as_str()]
                .into_iter()
                .flatten()
                .find_map(|code| match code {
                    "context_length_exceeded" => Some("context_length_exceeded"),
                    "image_too_large" => Some("image_too_large"),
                    "invalid_image" | "invalid_image_url" => Some("invalid_image"),
                    "invalid_tool_call" | "invalid_tool_calls" => Some("invalid_tool_call"),
                    "invalid_json" => Some("invalid_json"),
                    "model_not_found" => Some("model_not_found"),
                    _ => None,
                })
        })
        .unwrap_or("unknown");
    (Some(reason), Some("present"))
}

fn forward_json(context: &ChatContext<'_, '_>) -> ChatResult {
    let mut stats = AttemptStats::default();
    let result = forward_json_inner(context, &mut stats);
    record_desktop_failure(context, false, &result);
    log_final_failure(context, &stats, &result);
    result
}

fn forward_json_inner(context: &ChatContext<'_, '_>, stats: &mut AttemptStats) -> ChatResult {
    let mut body = context.upstream_body.clone();
    let mut compat_retry_used = false;
    let mut retry_state = RetryState::default();
    let mut last = LastAttempt::default();
    let mut auth_wait_budget = AuthWaitBudget::new(context.state.config.auth_wait_budget());
    let limits = RetryLimits::from_config(&context.state.config);
    loop {
        if let Some(result) = finish_unwritten_chat_shutdown(context) {
            return result;
        }
        if Instant::now() >= context.deadline {
            return ChatResult::Response(last.deadline_error().response());
        }
        if retry_state.physical_attempts >= context.state.config.max_physical_attempts {
            return ChatResult::Response(reauth::final_error(&last, &retry_state).response());
        }
        retry_state.record_attempt();
        stats.record_attempt();
        let attempt_started = Instant::now();
        let (attempt, attempt_elapsed) = post_chat_attempt(
            context,
            &body,
            false,
            compat_retry_used,
            stats.physical_attempts,
            attempt_started,
        );
        let (mut response, credential, retry_without_stream_options) = match attempt {
            Ok(attempt) => attempt,
            Err(PostError::Admission(result)) => {
                stats.tries -= 1;
                stats.physical_attempts -= 1;
                if let Some(result) = finish_unwritten_chat_shutdown(context) {
                    return result;
                }
                if matches!(result, ChatResult::ClientDisconnected) {
                    return finish_json_client_disconnected(context);
                }
                return result;
            }
            Err(PostError::Transport(failure)) => {
                if let Some(result) = finish_unwritten_chat_shutdown(context) {
                    return result;
                }
                context.state.proxy.observe_business_failure(None);
                last.record_transport(failure);
                if let Some(plan) = retry_state.plan(
                    RetryOutcome::Transport,
                    &limits,
                    context.deadline,
                    attempt_elapsed,
                ) {
                    match context.dispatch.wait_retry(plan.delay, context.deadline) {
                        retry::WaitOutcome::Elapsed => {}
                        retry::WaitOutcome::ClientDisconnected => {
                            return finish_json_client_disconnected(context);
                        }
                        retry::WaitOutcome::Shutdown => {
                            return context.dispatch.unwritten_chat_shutdown_result();
                        }
                        retry::WaitOutcome::Deadline => {
                            if let Some(result) = finish_unwritten_chat_shutdown(context) {
                                return result;
                            }
                            return ChatResult::Response(last.deadline_error().response());
                        }
                    }
                    continue;
                }
                context
                    .state
                    .proxy
                    .record_business_transport_failure(failure);
                return ChatResult::Response(last.response(ErrorProtocol::OpenAi));
            }
        };
        let status = response.status;
        if retry_without_stream_options {
            body.remove("stream_options");
            compat_retry_used = true;
            drop(response);
            continue;
        }
        if status != 200 {
            if let Some(result) = finish_unwritten_chat_shutdown(context) {
                return result;
            }
            let action = reauth::handle_non_success(
                context.state,
                context.dispatch,
                &mut retry_state,
                &mut last,
                response,
                attempt_elapsed,
                context.deadline,
                &mut auth_wait_budget,
                &credential,
            );
            if let Some(result) = finish_unwritten_chat_shutdown(context) {
                return result;
            }
            match action {
                StatusAction::Retry => continue,
                StatusAction::ClientDisconnected => {
                    if let Some(result) = finish_unwritten_chat_shutdown(context) {
                        return result;
                    }
                    return finish_json_client_disconnected(context);
                }
                StatusAction::Shutdown => {
                    return context.dispatch.unwritten_chat_shutdown_result();
                }
                StatusAction::Final { error, .. } => {
                    if let Some(result) = finish_unwritten_chat_shutdown(context) {
                        return result;
                    }
                    return ChatResult::Response(error.response());
                }
            }
        }
        if let Some(result) = finish_unwritten_chat_shutdown(context) {
            return result;
        }
        let raw = match response.body.read_all() {
            Ok(raw) => raw,
            Err(_) => {
                return finish_json_response(
                    context,
                    GatewayError::new(502, "Upstream returned invalid JSON", "JSONDecodeError")
                        .response(),
                )
            }
        };
        if let Some(result) = finish_unwritten_chat_shutdown(context) {
            return result;
        }
        let data: Value = match serde_json::from_slice(&raw) {
            Ok(data) => data,
            Err(_) => {
                return finish_json_response(
                    context,
                    GatewayError::new(502, "Upstream returned invalid JSON", "JSONDecodeError")
                        .response(),
                )
            }
        };
        let Value::Object(data) = data else {
            return finish_json_response(
                context,
                GatewayError::new(
                    502,
                    "Upstream returned an invalid JSON shape",
                    json_type_name(&data),
                )
                .response(),
            );
        };
        if let Some(result) = finish_unwritten_chat_shutdown(context) {
            return result;
        }
        if let Some(reason) = explicit_error_reason(&Value::Object(data.clone())) {
            return finish_json_response(
                context,
                GatewayError::new(502, "Upstream request failed", "upstream_explicit_error")
                    .with_detail(json!({
                        "reason": "upstream_explicit_error",
                        "upstream_message": reason,
                    }))
                    .response(),
            );
        }
        let out_est = data
            .get("choices")
            .and_then(Value::as_array)
            .and_then(|choices| choices.first())
            .and_then(|choice| choice.get("message"))
            .and_then(|message| message.get("content"))
            .and_then(Value::as_str)
            .map(estimate_tokens)
            .unwrap_or(0);
        if let Some(result) = finish_unwritten_chat_shutdown(context) {
            return result;
        }
        context.record(UsageRecord {
            model: context.model,
            stream: false,
            started_at: context.started_at,
            usage: data.get("usage"),
            input_estimate: context.input_estimate,
            output_estimate: out_est,
            status: "ok",
            protocol: Some("chat"),
            key_id: context.key_id,
            request_id: crate::ledger::request_id(
                context.request_id,
                context.http_request_id,
                context.state.config.desktop_instance,
            ),
            attribution: context.attribution,
            first_token_ms: None,
        });
        if data
            .get("choices")
            .and_then(Value::as_array)
            .is_some_and(|choices| !choices.is_empty())
        {
            context
                .state
                .proxy
                .record_business_success(context.http_request_id, "chat_completion", Some(200));
        }
        let mut response = Response::new(200, raw);
        response = response.with_header("Content-Type", "application/json; charset=utf-8");
        return ChatResult::Response(response);
    }
}

fn finish_json_client_disconnected(context: &ChatContext<'_, '_>) -> ChatResult {
    context.record(UsageRecord {
        model: context.model,
        stream: false,
        started_at: context.started_at,
        usage: None,
        input_estimate: if context.dispatch.sent_any() {
            context.input_estimate
        } else {
            0
        },
        output_estimate: 0,
        status: "client_disconnected",
        protocol: Some("chat"),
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

fn log_final_failure(context: &ChatContext<'_, '_>, stats: &AttemptStats, result: &ChatResult) {
    let Some(final_status) = result.final_failure_status() else {
        return;
    };
    context.state.event_log.final_failure(FinalFailure {
        request_id: context.http_request_id,
        protocol: "chat",
        final_status,
        stats: *stats,
        started_at: context.started_at,
    });
}

fn record_desktop_failure(context: &ChatContext<'_, '_>, stream: bool, result: &ChatResult) {
    if !context.state.config.desktop_instance {
        return;
    }
    let Some(status) = result.final_failure_status() else {
        return;
    };
    context.record(UsageRecord {
        model: context.model,
        stream,
        started_at: context.started_at,
        usage: None,
        input_estimate: 0,
        output_estimate: 0,
        status: &status,
        protocol: Some("chat"),
        key_id: context.key_id,
        request_id: Some(context.http_request_id),
        attribution: context.attribution,
        first_token_ms: None,
    });
}

fn forward_stream(context: &ChatContext<'_, '_>, stream: &mut TcpStream) -> ChatResult {
    let mut stats = AttemptStats::default();
    let mut recorded_final = false;
    let result = forward_stream_inner(context, stream, &mut stats, &mut recorded_final);
    if !recorded_final {
        record_desktop_failure(context, true, &result);
    }
    log_final_failure(context, &stats, &result);
    result
}

fn forward_stream_inner(
    context: &ChatContext<'_, '_>,
    stream: &mut TcpStream,
    stats: &mut AttemptStats,
    recorded_final: &mut bool,
) -> ChatResult {
    let mut retry_state = RetryState::default();
    let mut last = LastAttempt::default();
    let mut auth_wait_budget = AuthWaitBudget::new(context.state.config.auth_wait_budget());
    let limits = RetryLimits::from_config(&context.state.config);
    let mut compat_retry_used = false;
    let mut upstream_body = context.upstream_body.clone();
    loop {
        if let Some(result) = finish_unwritten_chat_shutdown(context) {
            return result;
        }
        if Instant::now() >= context.deadline {
            return ChatResult::Response(last.deadline_error().response());
        }
        if retry_state.physical_attempts >= context.state.config.max_physical_attempts {
            return ChatResult::Response(reauth::final_error(&last, &retry_state).response());
        }
        retry_state.record_attempt();
        stats.record_attempt();
        let attempt_started = Instant::now();
        let (attempt, attempt_elapsed) = post_chat_attempt(
            context,
            &upstream_body,
            true,
            compat_retry_used,
            stats.physical_attempts,
            attempt_started,
        );
        let (response, credential, retry_without_stream_options) = match attempt {
            Ok(attempt) => attempt,
            Err(PostError::Admission(result)) => {
                stats.tries -= 1;
                stats.physical_attempts -= 1;
                if let Some(result) = finish_unwritten_chat_shutdown(context) {
                    return result;
                }
                if matches!(result, ChatResult::ClientDisconnected) {
                    return finish_client_disconnected(context, recorded_final);
                }
                return result;
            }
            Err(PostError::Transport(failure)) => {
                if let Some(result) = finish_unwritten_chat_shutdown(context) {
                    return result;
                }
                context.state.proxy.observe_business_failure(None);
                last.record_transport(failure);
                if let Some(plan) = retry_state.plan(
                    RetryOutcome::Transport,
                    &limits,
                    context.deadline,
                    attempt_elapsed,
                ) {
                    match context.dispatch.wait_retry(plan.delay, context.deadline) {
                        retry::WaitOutcome::Elapsed => {}
                        retry::WaitOutcome::ClientDisconnected => {
                            return finish_client_disconnected(context, recorded_final);
                        }
                        retry::WaitOutcome::Shutdown => {
                            return context.dispatch.unwritten_chat_shutdown_result();
                        }
                        retry::WaitOutcome::Deadline => {
                            if let Some(result) = finish_unwritten_chat_shutdown(context) {
                                return result;
                            }
                            return ChatResult::Response(last.deadline_error().response());
                        }
                    }
                    continue;
                }
                context
                    .state
                    .proxy
                    .record_business_transport_failure(failure);
                return ChatResult::Response(last.response(ErrorProtocol::OpenAi));
            }
        };
        if retry_without_stream_options {
            compat_retry_used = true;
            upstream_body.remove("stream_options");
            drop(response);
            continue;
        }
        if response.status != 200 {
            if let Some(result) = finish_unwritten_chat_shutdown(context) {
                return result;
            }
            let action = reauth::handle_non_success(
                context.state,
                context.dispatch,
                &mut retry_state,
                &mut last,
                response,
                attempt_elapsed,
                context.deadline,
                &mut auth_wait_budget,
                &credential,
            );
            if let Some(result) = finish_unwritten_chat_shutdown(context) {
                return result;
            }
            match action {
                StatusAction::Retry => continue,
                StatusAction::ClientDisconnected => {
                    if let Some(result) = finish_unwritten_chat_shutdown(context) {
                        return result;
                    }
                    return finish_client_disconnected(context, recorded_final);
                }
                StatusAction::Shutdown => {
                    return context.dispatch.unwritten_chat_shutdown_result();
                }
                StatusAction::Final { error, .. } => {
                    if let Some(result) = finish_unwritten_chat_shutdown(context) {
                        return result;
                    }
                    return ChatResult::Response(error.response());
                }
            }
        }
        let diagnostic = context.state.event_log.local_model_stream(
            &context.state.config,
            context.http_request_id,
            stats.physical_attempts,
            &response.headers,
        );
        let outcome = consume_stream(context, stream, response.body);
        if outcome.unwritten_shutdown
            || unwritten_shutdown_overrides(context, outcome.committed, outcome.status)
        {
            return context.dispatch.unwritten_chat_shutdown_result();
        }
        if let Some(diagnostic) = diagnostic {
            diagnostic.record(ModelStreamEnd {
                protocol: ModelStreamProtocol::Chat,
                outcome: outcome.status.reason(),
                body: outcome.body_end,
                markers: StreamTerminalMarkers::Chat {
                    finish_reason: outcome.finish_reason_seen,
                    done: outcome.done_seen,
                },
                output: outcome.output,
            });
        }
        if outcome.status == StreamStatus::ClientDisconnected {
            return finish_stream_outcome(
                context,
                &outcome,
                ChatResult::ClientDisconnected,
                recorded_final,
            );
        }
        if !outcome.committed
            && matches!(
                outcome.status,
                StreamStatus::UpstreamEofWithoutDone
                    | StreamStatus::UpstreamReadError
                    | StreamStatus::UpstreamFirstByteTimeout
            )
        {
            if let Some(plan) = retry_state.plan(
                RetryOutcome::Stream,
                &limits,
                context.deadline,
                outcome.elapsed,
            ) {
                context.state.proxy.observe_business_failure(None);
                if outcome.reasoning_chars > 0 {
                    context.record(UsageRecord {
                        model: context.model,
                        stream: true,
                        started_at: context.started_at,
                        usage: outcome.usage.as_ref(),
                        input_estimate: context.input_estimate,
                        output_estimate: outcome.reasoning_chars / 4,
                        status: "upstream_transient_retried",
                        protocol: Some("chat"),
                        key_id: context.key_id,
                        request_id: crate::ledger::request_id(
                            context.request_id,
                            context.http_request_id,
                            context.state.config.desktop_instance,
                        ),
                        attribution: context.attribution,
                        first_token_ms: None,
                    });
                }
                match context.dispatch.wait_retry(plan.delay, context.deadline) {
                    retry::WaitOutcome::Elapsed => {}
                    retry::WaitOutcome::ClientDisconnected => {
                        return finish_client_disconnected(context, recorded_final);
                    }
                    retry::WaitOutcome::Shutdown => {
                        return context.dispatch.unwritten_chat_shutdown_result();
                    }
                    retry::WaitOutcome::Deadline => {
                        if let Some(result) = finish_unwritten_chat_shutdown(context) {
                            return result;
                        }
                        return ChatResult::Response(last.deadline_error().response());
                    }
                }
                continue;
            }
        }
        if !outcome.committed && !outcome.status.is_success() {
            if outcome.status == StreamStatus::UpstreamStreamError {
                context.dispatch.mark_explicit_stream_error_response();
            }
            return finish_stream_outcome(
                context,
                &outcome,
                ChatResult::Response(stream_error_response(&outcome, context.http_request_id)),
                recorded_final,
            );
        }
        let result = if outcome.committed && !outcome.status.is_success() {
            write_stream_error_result(
                stream,
                &outcome,
                context.http_request_id,
                || context.dispatch.mark_delivery_failed(),
            )
        } else {
            ChatResult::Written {
                close: true,
                failed: false,
            }
        };
        return finish_stream_outcome(context, &outcome, result, recorded_final);
    }
}

struct SseState {
    committed: bool,
    output: StreamOutputTiming,
    staged: Vec<u8>,
    event_raw: Vec<u8>,
    event_lines: Vec<String>,
    saw_finish_reason: bool,
    done_seen: bool,
    usage: Option<Value>,
    completion_chars: u64,
    reasoning_chars: u64,
    data_lines: u64,
    status: StreamStatus,
    exception: Option<&'static str>,
    explicit_reason: Option<String>,
    unwritten_shutdown: bool,
}

impl SseState {
    fn new() -> Self {
        Self {
            committed: false,
            output: StreamOutputTiming::default(),
            staged: Vec::new(),
            event_raw: Vec::new(),
            event_lines: Vec::new(),
            saw_finish_reason: false,
            done_seen: false,
            usage: None,
            completion_chars: 0,
            reasoning_chars: 0,
            data_lines: 0,
            status: StreamStatus::Ok,
            exception: None,
            explicit_reason: None,
            unwritten_shutdown: false,
        }
    }
}

struct StreamOutcome {
    committed: bool,
    output: StreamOutputTiming,
    body_end: BodyEndEvidence,
    finish_reason_seen: bool,
    done_seen: bool,
    status: StreamStatus,
    usage: Option<Value>,
    completion_chars: u64,
    reasoning_chars: u64,
    data_lines: u64,
    exception: Option<&'static str>,
    explicit_reason: Option<String>,
    elapsed: Duration,
    unwritten_shutdown: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StreamStatus {
    Ok,
    UpstreamEofWithoutDone,
    UpstreamReadError,
    UpstreamFirstByteTimeout,
    UpstreamPreludeOverflow,
    UpstreamStreamError,
    UpstreamMissingFinishReason,
    RequestDeadlineExceeded,
    ClientDisconnected,
}

impl StreamStatus {
    fn reason(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::UpstreamEofWithoutDone => "upstream_eof_without_done",
            Self::UpstreamReadError => "upstream_read_error",
            Self::UpstreamFirstByteTimeout => "upstream_first_byte_timeout",
            Self::UpstreamPreludeOverflow => "upstream_prelude_overflow",
            Self::UpstreamStreamError => "upstream_stream_error",
            Self::UpstreamMissingFinishReason => "upstream_missing_finish_reason",
            Self::RequestDeadlineExceeded => "request_deadline_exceeded",
            Self::ClientDisconnected => "client_disconnected",
        }
    }

    fn message(self) -> &'static str {
        match self {
            Self::UpstreamEofWithoutDone => UPSTREAM_EOF_WITHOUT_DONE,
            Self::UpstreamReadError => UPSTREAM_READ_ERROR,
            Self::UpstreamFirstByteTimeout => UPSTREAM_FIRST_BYTE_TIMEOUT,
            Self::UpstreamMissingFinishReason => UPSTREAM_MISSING_FINISH_REASON,
            Self::UpstreamPreludeOverflow => UPSTREAM_PRELUDE_OVERFLOW,
            Self::UpstreamStreamError => UPSTREAM_STREAM_ERROR,
            Self::RequestDeadlineExceeded => REQUEST_DEADLINE_EXCEEDED,
            Self::Ok => "Upstream stream failed.",
            Self::ClientDisconnected => "Client disconnected.",
        }
    }

    fn is_success(self) -> bool {
        self == Self::Ok
    }
}

enum EventAction {
    Continue,
    Stop(StreamStatus),
}

fn peer_disconnected(stream: &TcpStream) -> bool {
    crate::http::peer_disconnected_nonblocking_preserving_timeout(stream)
}

fn consume_stream(
    context: &ChatContext<'_, '_>,
    stream: &mut TcpStream,
    body: UpstreamBody,
) -> StreamOutcome {
    let reader = StreamReader::start(body);
    let mut state = SseState::new();
    let first_byte_deadline = context.dispatch.first_deadline(context.deadline);
    loop {
        if unwritten_shutdown_overrides(context, state.committed, state.status) {
            state.unwritten_shutdown = true;
            break;
        }
        if peer_disconnected(stream) {
            state.status = StreamStatus::ClientDisconnected;
            break;
        }
        if Instant::now() >= context.deadline {
            state.status = StreamStatus::RequestDeadlineExceeded;
            break;
        }
        if !state.committed && Instant::now() >= first_byte_deadline {
            state.status = StreamStatus::UpstreamFirstByteTimeout;
            break;
        }
        match reader.next_item(Duration::from_millis(50)) {
            NextItem::Timeout => continue,
            NextItem::End => {
                state.status = finish_upstream_end(stream, context, &mut state);
                break;
            }
            NextItem::Error(error) => {
                if unwritten_shutdown_overrides(context, state.committed, state.status) {
                    state.unwritten_shutdown = true;
                    break;
                }
                state.status = if error.timed_out && !state.committed {
                    StreamStatus::UpstreamFirstByteTimeout
                } else if error.timed_out && Instant::now() >= context.deadline {
                    StreamStatus::RequestDeadlineExceeded
                } else {
                    StreamStatus::UpstreamReadError
                };
                state.exception = Some(error.name);
                break;
            }
            NextItem::Line(line) => {
                state.event_raw.extend_from_slice(&line);
                let text = line_text(&line);
                if text.is_empty() {
                    let action = process_event(stream, context, &mut state, true);
                    state.event_raw.clear();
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
    StreamOutcome {
        committed: state.committed,
        output: state.output,
        body_end,
        finish_reason_seen: state.saw_finish_reason,
        done_seen: state.done_seen,
        status: state.status,
        usage: state.usage,
        completion_chars: state.completion_chars,
        reasoning_chars: state.reasoning_chars,
        data_lines: state.data_lines,
        exception: state.exception,
        explicit_reason: state.explicit_reason,
        elapsed: context.started_at.elapsed(),
        unwritten_shutdown: state.unwritten_shutdown,
    }
}

fn finish_upstream_end(
    stream: &mut TcpStream,
    context: &ChatContext<'_, '_>,
    state: &mut SseState,
) -> StreamStatus {
    if !state.event_raw.is_empty() {
        if let EventAction::Stop(status) = process_event(stream, context, state, false) {
            return status;
        }
    }
    if state.unwritten_shutdown {
        return state.status;
    }
    if unwritten_shutdown_overrides(context, state.committed, state.status) {
        state.unwritten_shutdown = true;
        return state.status;
    }
    if state.status.is_success() {
        if peer_disconnected(stream) {
            return StreamStatus::ClientDisconnected;
        }
        if !state.done_seen {
            return StreamStatus::UpstreamEofWithoutDone;
        }
    }
    state.status
}

fn process_event(
    stream: &mut TcpStream,
    context: &ChatContext<'_, '_>,
    state: &mut SseState,
    had_separator: bool,
) -> EventAction {
    let data_lines: Vec<&String> = state
        .event_lines
        .iter()
        .filter(|line| line.starts_with("data:"))
        .collect();
    let payload = data_lines
        .iter()
        .map(|line| data_value(line))
        .collect::<Vec<_>>()
        .join("\n");
    let chunk = if !payload.is_empty() && payload != "[DONE]" {
        serde_json::from_str::<Value>(&payload).ok()
    } else {
        None
    };
    if let Some(chunk) = chunk.as_ref() {
        if let Some(reason) = explicit_error_reason(chunk) {
            context.state.proxy.observe_explicit_outage(&payload);
            state.data_lines += data_lines.len() as u64;
            state.explicit_reason = Some(reason);
            state.status = StreamStatus::UpstreamStreamError;
            return EventAction::Stop(state.status);
        }
    }
    if unwritten_shutdown_overrides(context, state.committed, state.status) {
        state.unwritten_shutdown = true;
        return EventAction::Stop(state.status);
    }
    let mut substantive = false;
    let mut has_output = false;
    let mut saw_finish = false;
    if let Some(Value::Object(chunk)) = chunk.as_ref() {
        if let Some(usage) = chunk.get("usage") {
            state.usage = merge_usage_snapshots(state.usage.as_ref(), usage);
        }
        if let Some(choices) = chunk.get("choices").and_then(Value::as_array) {
            for choice in choices {
                if choice.get("finish_reason").is_some_and(truthy) {
                    saw_finish = true;
                }
                let Some(delta) = choice.get("delta").and_then(Value::as_object) else {
                    continue;
                };
                if delta
                    .get("content")
                    .and_then(Value::as_str)
                    .is_some_and(|text| !text.is_empty())
                    || delta.get("tool_calls").is_some_and(truthy)
                    || delta.get("function_call").is_some_and(truthy)
                {
                    substantive = true;
                }
                if let Some(text) = delta.get("content").and_then(Value::as_str) {
                    state.completion_chars += text.chars().count() as u64;
                    has_output |= !text.is_empty();
                }
                let has_arguments = |call: &Value| {
                    call.get("arguments")
                        .and_then(Value::as_str)
                        .is_some_and(|arguments| !arguments.is_empty())
                };
                has_output |= delta.get("function_call").is_some_and(has_arguments)
                    || delta.get("tool_calls").and_then(Value::as_array).is_some_and(|calls| {
                        calls.iter().any(|call| call.get("function").is_some_and(has_arguments))
                    });
                let reasoning = delta
                    .get("reasoning_content")
                    .and_then(Value::as_str)
                    .or_else(|| delta.get("reasoning").and_then(Value::as_str));
                if let Some(text) = reasoning {
                    state.reasoning_chars += text.chars().count() as u64;
                    // Python 的 preflight 在首段思考内容到达时提交响应。
                    // 思考属于业务输出，不能继续计入 64 KiB 无事件前导缓冲。
                    substantive |= !text.is_empty();
                    has_output |= !text.is_empty();
                }
            }
        }
        if saw_finish {
            substantive = true;
        }
    } else if !data_lines.is_empty() && !payload.is_empty() && payload != "[DONE]" {
        substantive = true;
    }
    state.saw_finish_reason |= saw_finish;
    if !data_lines.is_empty() {
        state.data_lines += data_lines.len() as u64;
    }
    let raw = std::mem::take(&mut state.event_raw);
    let _ = had_separator;
    if payload == "[DONE]" {
        state.done_seen = true;
        if !state.saw_finish_reason {
            return EventAction::Stop(StreamStatus::UpstreamMissingFinishReason);
        }
        if state.committed {
            if peer_disconnected(stream) {
                return EventAction::Stop(StreamStatus::ClientDisconnected);
            }
            if write_chunk(stream, &raw).is_err() {
                context.dispatch.capture_write_failed();
                return EventAction::Stop(StreamStatus::ClientDisconnected);
            }
            context.dispatch.capture_stream_event(&raw);
        }
        return EventAction::Stop(StreamStatus::Ok);
    }
    if substantive {
        if unwritten_shutdown_overrides(context, state.committed, state.status) {
            state.unwritten_shutdown = true;
            return EventAction::Stop(state.status);
        }
        if peer_disconnected(stream) {
            return EventAction::Stop(StreamStatus::ClientDisconnected);
        }
        if !state.committed {
            match commit(stream, context, state) {
                CommitOutcome::Committed => {}
                CommitOutcome::WriteFailed => {
                    return EventAction::Stop(StreamStatus::ClientDisconnected);
                }
                CommitOutcome::Shutdown => {
                    state.unwritten_shutdown = true;
                    return EventAction::Stop(state.status);
                }
            }
        }
        if write_chunk(stream, &raw).is_err() {
            context.dispatch.capture_write_failed();
            return EventAction::Stop(StreamStatus::ClientDisconnected);
        }
        context.dispatch.capture_stream_event(&raw);
        if has_output {
            state.output.observe(context.started_at);
        }
        return EventAction::Continue;
    }
    if state.committed {
        if peer_disconnected(stream) {
            return EventAction::Stop(StreamStatus::ClientDisconnected);
        }
        if write_chunk(stream, &raw).is_err() {
            context.dispatch.capture_write_failed();
            return EventAction::Stop(StreamStatus::ClientDisconnected);
        }
        context.dispatch.capture_stream_event(&raw);
    } else {
        state.staged.extend_from_slice(&raw);
        if state.staged.len() > PRELUDE_MAX_BYTES {
            return EventAction::Stop(StreamStatus::UpstreamPreludeOverflow);
        }
    }
    EventAction::Continue
}

enum CommitOutcome {
    Committed,
    WriteFailed,
    Shutdown,
}

fn commit(
    stream: &mut TcpStream,
    context: &ChatContext<'_, '_>,
    state: &mut SseState,
) -> CommitOutcome {
    if context.dispatch.shutdown_requested() {
        return CommitOutcome::Shutdown;
    }
    state.committed = true;
    let mut headers = vec![
        ("Content-Type".to_string(), SSE_CONTENT_TYPE.to_string()),
        ("Cache-Control".to_string(), "no-cache".to_string()),
        (
            "X-Request-Id".to_string(),
            context.http_request_id.to_string(),
        ),
        ("Connection".to_string(), "close".to_string()),
    ];
    if let Some(origin) = &context.origin {
        headers.push(("Access-Control-Allow-Origin".to_string(), origin.clone()));
    }
    if write_response_head(stream, 200, &headers).is_err() {
        context.dispatch.capture_write_failed();
        return CommitOutcome::WriteFailed;
    }
    let staged = std::mem::take(&mut state.staged);
    if write_chunk(stream, &staged).is_err() {
        context.dispatch.capture_write_failed();
        return CommitOutcome::WriteFailed;
    }
    context.dispatch.capture_stream_event(&staged);
    CommitOutcome::Committed
}

fn record_stream_usage(context: &ChatContext<'_, '_>, outcome: &StreamOutcome) {
    if outcome.status.is_success() {
        context
            .state
            .proxy
            .record_business_success(context.http_request_id, "chat_stream", Some(200));
    } else if outcome.status != StreamStatus::ClientDisconnected {
        let class = match outcome.status {
            StreamStatus::UpstreamFirstByteTimeout
            | StreamStatus::RequestDeadlineExceeded => {
                crate::upstream_fault::FaultClass::Timeout
            }
            StreamStatus::UpstreamReadError => {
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
    let output_chars = outcome.completion_chars + outcome.reasoning_chars;
    let out_est = if outcome.status.is_success() {
        (output_chars / 4).max(1)
    } else {
        output_chars / 4
    };
    context.record(UsageRecord {
        model: context.model,
        stream: true,
        started_at: context.started_at,
        usage: outcome.usage.as_ref(),
        input_estimate: if outcome.status == StreamStatus::ClientDisconnected
            && !context.dispatch.sent_any()
        {
            0
        } else {
            context.input_estimate
        },
        output_estimate: out_est,
        status: outcome.status.reason(),
        protocol: Some("chat"),
        key_id: context.key_id,
        request_id: crate::ledger::request_id(
            context.request_id,
            context.http_request_id,
            context.state.config.desktop_instance,
        ),
        attribution: context.attribution,
        first_token_ms: outcome.output.first_ms,
    });
}

fn finish_client_disconnected(
    context: &ChatContext<'_, '_>,
    recorded_final: &mut bool,
) -> ChatResult {
    let outcome = StreamOutcome {
        committed: false,
        output: StreamOutputTiming::default(),
        body_end: BodyEndEvidence::default(),
        finish_reason_seen: false,
        done_seen: false,
        status: StreamStatus::ClientDisconnected,
        usage: None,
        completion_chars: 0,
        reasoning_chars: 0,
        data_lines: 0,
        exception: None,
        explicit_reason: None,
        elapsed: context.started_at.elapsed(),
        unwritten_shutdown: false,
    };
    finish_stream_outcome(
        context,
        &outcome,
        ChatResult::ClientDisconnected,
        recorded_final,
    )
}

fn finish_stream_outcome(
    context: &ChatContext<'_, '_>,
    outcome: &StreamOutcome,
    result: ChatResult,
    recorded_final: &mut bool,
) -> ChatResult {
    record_stream_usage(context, outcome);
    *recorded_final = true;
    result
}

fn stream_error_response(outcome: &StreamOutcome, request_id: &str) -> Response {
    let error = match outcome.status {
        StreamStatus::UpstreamFirstByteTimeout => GatewayError::upstream_timeout(),
        StreamStatus::RequestDeadlineExceeded => GatewayError::request_deadline_exceeded(None),
        _ => GatewayError::new(502, outcome.status.message(), "upstream_stream_error"),
    };
    error
        .with_detail(stream_error_detail(outcome, request_id))
        .response()
}

fn write_stream_error_result(
    stream: &mut TcpStream,
    outcome: &StreamOutcome,
    request_id: &str,
    on_delivery_failed: impl FnOnce(),
) -> ChatResult {
    // Business failure and delivery are separate: never send a synthetic
    // frame to a peer whose cancellation we can already observe.
    if peer_disconnected(stream) || write_stream_error_event(stream, outcome, request_id).is_err() {
        on_delivery_failed();
    }
    ChatResult::Written {
        close: true,
        failed: true,
    }
}

fn write_stream_error_event(
    stream: &mut TcpStream,
    outcome: &StreamOutcome,
    request_id: &str,
) -> std::io::Result<()> {
    let payload = json!({
        "error": GatewayError::new(
            502,
            outcome.status.message(),
            outcome.status.reason()
        )
        .with_detail(stream_error_detail(outcome, request_id))
        .object()
    });
    let raw = serde_json::to_vec(&payload).unwrap_or_default();
    let mut event = Vec::new();
    event.extend_from_slice(b"data: ");
    event.extend_from_slice(&raw);
    event.extend_from_slice(b"\n\n");
    write_chunk(stream, &event)
}

fn stream_error_detail(outcome: &StreamOutcome, request_id: &str) -> Value {
    let mut detail = json!({
        "reason": outcome.status.reason(),
        "events": outcome.data_lines,
        "duration_s": (outcome.elapsed.as_secs_f64() * 10.0).round() / 10.0,
        "request_id": request_id,
    });
    if let Some(exception) = outcome.exception {
        detail["exception"] = json!(exception);
    }
    if let Some(reason) = &outcome.explicit_reason {
        detail["upstream_message"] = json!(reason);
    }
    detail
}

pub(crate) fn line_text(line: &[u8]) -> String {
    let text = String::from_utf8_lossy(line);
    text.trim_end_matches('\n')
        .trim_end_matches('\r')
        .to_string()
}

fn data_value(line: &str) -> &str {
    let value = line.strip_prefix("data:").unwrap_or(line);
    value.strip_prefix(' ').unwrap_or(value)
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

pub(crate) fn explicit_error_reason(chunk: &Value) -> Option<String> {
    let error = chunk.get("error")?;
    if !truthy(error) {
        return None;
    }
    let message = match error {
        Value::Object(map) => map.get("message"),
        other => Some(other),
    };
    match message {
        Some(Value::String(text)) if !text.trim().is_empty() => Some(sanitize_reason(text)),
        _ => Some("upstream reported an explicit stream error".to_string()),
    }
}

fn sanitize_reason(text: &str) -> String {
    let text = text.replace(['\r', '\n'], " ");
    let collapsed = text.split_whitespace().collect::<Vec<_>>().join(" ");
    collapsed.chars().take(200).collect()
}

fn json_type_name(value: &Value) -> &'static str {
    match value {
        Value::Null => "NoneType",
        Value::Bool(_) => "bool",
        Value::Number(_) => "int",
        Value::String(_) => "str",
        Value::Array(_) => "list",
        Value::Object(_) => "dict",
    }
}

pub(crate) fn random_request_id() -> String {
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
    digest[..8]
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

#[cfg(test)]
fn failed_stream_outcome() -> StreamOutcome {
    StreamOutcome {
        committed: true,
        output: StreamOutputTiming::default(),
        body_end: BodyEndEvidence::default(),
        finish_reason_seen: false,
        done_seen: false,
        status: StreamStatus::UpstreamEofWithoutDone,
        usage: None,
        completion_chars: 1,
        reasoning_chars: 0,
        data_lines: 1,
        exception: None,
        explicit_reason: None,
        elapsed: Duration::ZERO,
        unwritten_shutdown: false,
    }
}

#[cfg(test)]
pub(crate) fn write_failed_stream_error_for_test(
    stream: &mut TcpStream,
    request_id: &str,
    on_delivery_failed: impl FnOnce(),
) -> ChatResult {
    let outcome = failed_stream_outcome();
    write_stream_error_result(stream, &outcome, request_id, on_delivery_failed)
}

#[cfg(test)]
pub(crate) mod stream_test_support {
    use super::*;
    use std::io::{Read, Write};
    use std::net::{Shutdown, TcpListener};
    use std::sync::atomic::AtomicBool;
    use std::sync::Arc;
    use std::thread;

    pub(crate) fn test_state() -> Arc<AppState> {
        let mut config = crate::config::GatewayConfig::default();
        config.upstream_base_url = "http://127.0.0.1:9".to_string();
        let proxy = Arc::new(crate::readonly::ProxyState::new(&config).expect("proxy state"));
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
            shutdown_request: Arc::new(AtomicBool::new(false)),
            capture: None,
            desktop_drain: None,
        })
    }

    pub(crate) fn test_request(path: &str) -> Request {
        Request {
            method: "POST".to_string(),
            target: path.to_string(),
            headers: crate::http::Headers::default(),
            body: crate::http::BodyRead::Complete(b"{}".to_vec()),
            peer_ip: "127.0.0.1".parse().expect("peer ip"),
            request_id: "request-id".to_string(),
        }
    }

    pub(crate) fn loopback_pair() -> (TcpStream, TcpStream) {
        let listener = TcpListener::bind("127.0.0.1:0").expect("listener");
        let addr = listener.local_addr().expect("listener address");
        let peer = TcpStream::connect(addr).expect("client stream");
        let (stream, _) = listener.accept().expect("gateway stream");
        (stream, peer)
    }

    pub(crate) fn half_close_with_unread_bytes(stream: &TcpStream, mut peer: &TcpStream) {
        peer.write_all(b"unread").expect("write unread bytes");
        half_close_peer(stream, peer);
    }

    pub(crate) fn half_close_peer(stream: &TcpStream, peer: &TcpStream) {
        peer.shutdown(Shutdown::Write).expect("half-close client");
        let deadline = Instant::now() + Duration::from_secs(1);
        while !crate::http::peer_disconnected_nonblocking_preserving_timeout(stream) {
            assert!(
                Instant::now() < deadline,
                "client half-close was not observed before the deadline"
            );
            thread::yield_now();
        }
    }

    pub(crate) fn assert_no_peer_bytes(peer: &mut TcpStream) {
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

    pub(crate) fn read_peer_available(peer: &mut TcpStream) -> Vec<u8> {
        // A single TCP read may contain only the chunk length. Wait for the
        // end of the event before simulating a disconnect after delivery.
        peer.set_read_timeout(Some(Duration::from_secs(1)))
            .expect("peer read timeout");
        let mut raw = Vec::new();
        let mut buffer = [0u8; 512];
        while !raw.windows(2).any(|bytes| bytes == b"\n\n") {
            let n = peer.read(&mut buffer).expect("read delivered event");
            assert_ne!(n, 0, "unexpected EOF before the delivered event");
            raw.extend_from_slice(&buffer[..n]);
        }
        raw
    }
}

#[cfg(test)]
mod tests {
    use super::stream_test_support::*;
    use super::*;
    use std::io::Read;
    use std::net::{Shutdown, TcpListener};

    fn test_context<'a, 'dispatch>(
        state: &'a AppState,
        dispatch: &'a crate::server::ModelDispatch<'dispatch>,
    ) -> ChatContext<'a, 'dispatch> {
        ChatContext {
            source: "daily",
            state,
            dispatch,
            model: "fixture-model",
            started_at: Instant::now(),
            deadline: Instant::now() + Duration::from_secs(5),
            input_estimate: 0,
            key_id: None,
            request_id: None,
            http_request_id: "request-id",
            attribution: "absent",
            upstream_body: Map::new(),
            origin: None,
        }
    }

    #[test]
    fn error_event_write_failure_marks_delivery_but_keeps_business_result() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let _client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (mut stream, _) = listener.accept().unwrap();
        stream.shutdown(Shutdown::Write).unwrap();

        let outcome = failed_stream_outcome();
        let mut delivery_failed = false;
        let result = write_stream_error_result(
            &mut stream,
            &outcome,
            "request-id",
            || delivery_failed = true,
        );
        assert!(matches!(
            result,
            ChatResult::Written {
                close: true,
                failed: true
            }
        ));
        assert!(delivery_failed, "the actual write result must mark delivery");
        assert_eq!(
            result.final_failure_status().as_deref(),
            Some("stream_error"),
            "transport failure must not overwrite the upstream business failure"
        );
        assert_eq!(
            outcome.status,
            StreamStatus::UpstreamEofWithoutDone,
            "delivery failure must not overwrite the observed upstream failure"
        );
    }

    #[test]
    fn synthetic_chat_error_skips_a_closed_peer_without_changing_the_failure() {
        for status in [
            StreamStatus::UpstreamStreamError,
            StreamStatus::UpstreamReadError,
            StreamStatus::UpstreamEofWithoutDone,
        ] {
            let (mut stream, mut peer) = loopback_pair();
            half_close_with_unread_bytes(&stream, &peer);
            let outcome = StreamOutcome {
                status,
                ..failed_stream_outcome()
            };
            let mut delivery_failed = false;
            let result = write_stream_error_result(&mut stream, &outcome, "request-id", || {
                delivery_failed = true;
            });
            assert_no_peer_bytes(&mut peer);
            assert!(delivery_failed);
            assert_eq!(outcome.status, status);
            assert_eq!(
                result.final_failure_status().as_deref(),
                Some("stream_error")
            );
        }
    }

    #[test]
    fn delivered_error_event_keeps_the_business_failure_result() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let mut client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (mut stream, _) = listener.accept().unwrap();
        let outcome = failed_stream_outcome();
        let mut delivery_failed = false;
        let result = write_stream_error_result(
            &mut stream,
            &outcome,
            "request-id",
            || delivery_failed = true,
        );
        stream.shutdown(Shutdown::Write).unwrap();
        client
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        let mut raw = Vec::new();
        client.read_to_end(&mut raw).unwrap();
        assert!(
            raw.windows(b"upstream_eof_without_done".len())
                .any(|window| window == b"upstream_eof_without_done"),
            "the peer must receive the business error event"
        );
        assert!(matches!(
            result,
            ChatResult::Written {
                close: true,
                failed: true
            }
        ));
        assert!(!delivery_failed, "a delivered error is not a write failure");
        assert_eq!(
            result.final_failure_status().as_deref(),
            Some("stream_error")
        );
    }

    #[test]
    fn ordinary_client_disconnect_has_no_summary_status() {
        assert_eq!(ChatResult::ClientDisconnected.final_failure_status(), None);
    }

    #[test]
    fn done_before_blank_separator_is_cancelled_after_client_half_close() {
        let state = test_state();
        let (mut stream, mut peer) = loopback_pair();
        let request = test_request("/v1/chat/completions");
        let dispatch = crate::server::ModelDispatch::new(&state, &request, &stream);
        let context = test_context(&state, &dispatch);
        half_close_peer(&stream, &peer);
        let mut sse = SseState::new();
        sse.committed = true;
        sse.saw_finish_reason = true;
        sse.event_lines.push("data: [DONE]".to_string());
        sse.event_raw.extend_from_slice(b"data: [DONE]\n\n");

        let action = process_event(&mut stream, &context, &mut sse, true);
        assert!(matches!(
            action,
            EventAction::Stop(StreamStatus::ClientDisconnected)
        ));
        assert_no_peer_bytes(&mut peer);
    }

    #[test]
    fn normal_content_is_not_written_after_client_half_close() {
        let state = test_state();
        let (mut stream, mut peer) = loopback_pair();
        let request = test_request("/v1/chat/completions");
        let dispatch = crate::server::ModelDispatch::new(&state, &request, &stream);
        let context = test_context(&state, &dispatch);
        half_close_peer(&stream, &peer);
        let mut sse = SseState::new();
        sse.committed = true;
        let event = b"data: {\"choices\":[{\"delta\":{\"content\":\"OK\"},\"finish_reason\":null}]}\n\n";
        sse.event_lines.push(
            "data: {\"choices\":[{\"delta\":{\"content\":\"OK\"},\"finish_reason\":null}]}"
                .to_string(),
        );
        sse.event_raw.extend_from_slice(event);

        let action = process_event(&mut stream, &context, &mut sse, true);
        assert!(matches!(
            action,
            EventAction::Stop(StreamStatus::ClientDisconnected)
        ));
        assert_no_peer_bytes(&mut peer);
    }

    #[test]
    fn buffered_done_at_upstream_end_is_cancelled_after_client_half_close() {
        let state = test_state();
        let (mut stream, mut peer) = loopback_pair();
        let request = test_request("/v1/chat/completions");
        let dispatch = crate::server::ModelDispatch::new(&state, &request, &stream);
        let context = test_context(&state, &dispatch);
        half_close_peer(&stream, &peer);
        let mut sse = SseState::new();
        sse.committed = true;
        sse.saw_finish_reason = true;
        sse.event_lines.push("data: [DONE]".to_string());
        sse.event_raw.extend_from_slice(b"data: [DONE]\n");

        let status = finish_upstream_end(&mut stream, &context, &mut sse);
        assert_eq!(status, StreamStatus::ClientDisconnected);
        assert_no_peer_bytes(&mut peer);
    }

    #[test]
    fn upstream_end_without_done_is_cancelled_after_client_half_close() {
        let state = test_state();
        let (mut stream, mut peer) = loopback_pair();
        let request = test_request("/v1/chat/completions");
        let dispatch = crate::server::ModelDispatch::new(&state, &request, &stream);
        let context = test_context(&state, &dispatch);
        half_close_peer(&stream, &peer);
        let mut sse = SseState::new();
        sse.committed = true;

        let status = finish_upstream_end(&mut stream, &context, &mut sse);
        assert_eq!(status, StreamStatus::ClientDisconnected);
        assert_no_peer_bytes(&mut peer);
    }

    #[test]
    fn explicit_upstream_error_is_not_masked_by_client_half_close() {
        let state = test_state();
        let (mut stream, mut peer) = loopback_pair();
        let request = test_request("/v1/chat/completions");
        let dispatch = crate::server::ModelDispatch::new(&state, &request, &stream);
        let context = test_context(&state, &dispatch);
        half_close_peer(&stream, &peer);
        let mut sse = SseState::new();
        sse.committed = true;
        sse.event_lines.push(
            "data: {\"error\":{\"message\":\"upstream boom\"}}".to_string(),
        );
        sse.event_raw
            .extend_from_slice(b"data: {\"error\":{\"message\":\"upstream boom\"}}\n");

        let status = finish_upstream_end(&mut stream, &context, &mut sse);
        assert_eq!(status, StreamStatus::UpstreamStreamError);
        assert_no_peer_bytes(&mut peer);
    }

    #[test]
    fn explicit_upstream_error_is_not_masked_by_shutdown() {
        let state = test_state();
        let (mut stream, _peer) = loopback_pair();
        let request = test_request("/v1/chat/completions");
        let dispatch = crate::server::ModelDispatch::new(&state, &request, &stream);
        let context = test_context(&state, &dispatch);
        state.shutdown_request.store(true, Ordering::SeqCst);
        let mut sse = SseState::new();
        sse.event_lines.push(
            "data: {\"error\":{\"message\":\"upstream boom\"}}".to_string(),
        );
        sse.event_raw
            .extend_from_slice(b"data: {\"error\":{\"message\":\"upstream boom\"}}\n");

        let action = process_event(&mut stream, &context, &mut sse, true);
        assert!(matches!(
            action,
            EventAction::Stop(StreamStatus::UpstreamStreamError)
        ));
        assert_eq!(sse.explicit_reason.as_deref(), Some("upstream boom"));
        assert!(!sse.unwritten_shutdown);
    }

    #[test]
    fn buffered_explicit_upstream_error_is_not_masked_by_shutdown() {
        let state = test_state();
        let (mut stream, _peer) = loopback_pair();
        let request = test_request("/v1/chat/completions");
        let dispatch = crate::server::ModelDispatch::new(&state, &request, &stream);
        let context = test_context(&state, &dispatch);
        state.shutdown_request.store(true, Ordering::SeqCst);
        let mut sse = SseState::new();
        sse.event_lines.push(
            "data: {\"error\":{\"message\":\"upstream boom\"}}".to_string(),
        );
        sse.event_raw
            .extend_from_slice(b"data: {\"error\":{\"message\":\"upstream boom\"}}\n");

        let status = finish_upstream_end(&mut stream, &context, &mut sse);
        assert_eq!(status, StreamStatus::UpstreamStreamError);
        assert_eq!(sse.explicit_reason.as_deref(), Some("upstream boom"));
        assert!(!sse.unwritten_shutdown);
    }

    #[test]
    fn explicit_stream_error_outcome_is_not_overridden_by_shutdown() {
        let state = test_state();
        let (stream, _peer) = loopback_pair();
        let request = test_request("/v1/chat/completions");
        let dispatch = crate::server::ModelDispatch::new(&state, &request, &stream);
        let context = test_context(&state, &dispatch);
        state.shutdown_request.store(true, Ordering::SeqCst);

        assert!(!unwritten_shutdown_overrides(
            &context,
            false,
            StreamStatus::UpstreamStreamError
        ));
        assert!(unwritten_shutdown_overrides(
            &context,
            false,
            StreamStatus::UpstreamEofWithoutDone
        ));
        assert!(!unwritten_shutdown_overrides(
            &context,
            true,
            StreamStatus::UpstreamStreamError
        ));
    }

    #[test]
    fn shutdown_still_precedes_an_unwritten_substantive_event() {
        let state = test_state();
        let (mut stream, mut peer) = loopback_pair();
        let request = test_request("/v1/chat/completions");
        let dispatch = crate::server::ModelDispatch::new(&state, &request, &stream);
        let context = test_context(&state, &dispatch);
        state.shutdown_request.store(true, Ordering::SeqCst);
        let mut sse = SseState::new();
        sse.event_lines.push(
            "data: {\"choices\":[{\"delta\":{\"content\":\"late\"},\"finish_reason\":null}]}"
                .to_string(),
        );
        sse.event_raw.extend_from_slice(
            b"data: {\"choices\":[{\"delta\":{\"content\":\"late\"},\"finish_reason\":null}]}\n",
        );

        let action = process_event(&mut stream, &context, &mut sse, true);
        assert!(matches!(action, EventAction::Stop(StreamStatus::Ok)));
        assert!(sse.unwritten_shutdown);
        assert_no_peer_bytes(&mut peer);
    }

    #[test]
    fn delivered_done_stays_ok_when_client_closes_after_receiving_it() {
        for extra in [false, true] {
            delivered_done_then_closed(extra);
        }
    }

    fn delivered_done_then_closed(extra: bool) {
        let state = test_state();
        let (mut stream, mut peer) = loopback_pair();
        let request = test_request("/v1/chat/completions");
        let dispatch = crate::server::ModelDispatch::new(&state, &request, &stream);
        let context = test_context(&state, &dispatch);
        let mut sse = SseState::new();
        sse.committed = true;
        sse.saw_finish_reason = true;
        sse.event_lines.push("data: [DONE]".to_string());
        sse.event_raw.extend_from_slice(b"data: [DONE]\n\n");

        let action = process_event(&mut stream, &context, &mut sse, true);
        let status = match action {
            EventAction::Stop(status) => status,
            EventAction::Continue => sse.status,
        };
        assert_eq!(status, StreamStatus::Ok);

        peer.set_nonblocking(true).expect("nonblocking peer");
        let mut raw = Vec::new();
        let mut chunk = [0u8; 256];
        loop {
            match peer.read(&mut chunk) {
                Ok(0) => break,
                Ok(read) => raw.extend_from_slice(&chunk[..read]),
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => break,
                Err(error) => panic!("read delivered terminal frame: {error}"),
            }
        }
        assert!(raw
            .windows(b"data: [DONE]\n\n".len())
            .any(|window| window == b"data: [DONE]\n\n"));
        if extra {
            half_close_with_unread_bytes(&stream, &peer);
        } else {
            peer.shutdown(Shutdown::Write).expect("close client");
        }
        assert!(!dispatch.delivery_failed());
        assert_eq!(status, StreamStatus::Ok);
    }
}
