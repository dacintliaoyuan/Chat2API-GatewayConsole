//! Stage 3 cancellation matrix across the seven model entry points.

mod support;

use std::time::Duration;

use serde_json::{json, Value};
use um_gateway::Role;

use support::{
    client_request, start_chat_gateway, wait_jsonl, ChatAttempt, ChatChunk, ChatSignal, ChatStub,
    ClientRequest, StreamingClient, TempDir, SHARE_SECRET,
};

#[derive(Clone, Copy)]
enum Entry {
    ChatSse,
    ChatJson,
    ResponsesSse,
    ResponsesJson,
    MessagesSse,
    MessagesJson,
    Embeddings,
}

impl Entry {
    fn path(self) -> &'static str {
        match self {
            Self::ChatSse | Self::ChatJson => "/v1/chat/completions",
            Self::ResponsesSse | Self::ResponsesJson => "/v1/responses",
            Self::MessagesSse | Self::MessagesJson => "/v1/messages",
            Self::Embeddings => "/v1/embeddings",
        }
    }

    fn body(self) -> Value {
        match self {
            Self::ChatSse | Self::ChatJson => json!({
                "model": "fixture-model",
                "messages": [{"role": "user", "content": "hi"}],
                "stream": matches!(self, Self::ChatSse),
                "max_tokens": 16,
            }),
            Self::ResponsesSse | Self::ResponsesJson => json!({
                "model": "fixture-model",
                "input": "hi",
                "stream": matches!(self, Self::ResponsesSse),
            }),
            Self::MessagesSse | Self::MessagesJson => json!({
                "model": "fixture-model",
                "messages": [{"role": "user", "content": "hi"}],
                "max_tokens": 16,
                "stream": matches!(self, Self::MessagesSse),
            }),
            Self::Embeddings => json!({
                "model": "fixture-model",
                "input": ["first", "second"],
                "encoding_format": "float",
            }),
        }
    }

    fn is_stream(self) -> bool {
        matches!(
            self,
            Self::ChatSse | Self::ResponsesSse | Self::MessagesSse
        )
    }

    fn request(self) -> ClientRequest {
        let mut request = ClientRequest::post(self.path(), &self.body().to_string())
            .bearer(SHARE_SECRET)
            .header("Content-Type", "application/json");
        if matches!(self, Self::MessagesSse | Self::MessagesJson) {
            request = request.header("Anthropic-Version", "2023-06-01");
        }
        request
    }

    fn success(self) -> ChatAttempt {
        match self {
            Self::ChatSse | Self::ResponsesSse => ChatAttempt::Sse {
                chunks: vec![
                    ChatChunk::now(
                        b"data: {\"choices\":[{\"delta\":{\"content\":\"OK\"},\"finish_reason\":null}]}\n\n"
                            .to_vec(),
                    ),
                    ChatChunk::now(
                        b"data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n"
                            .to_vec(),
                    ),
                    ChatChunk::now(b"data: [DONE]\n\n".to_vec()),
                ],
                hold: Duration::ZERO,
            },
            Self::ChatJson | Self::ResponsesJson => ChatAttempt::Json {
                status: 200,
                body: json!({
                    "id": "chatcmpl-fixture",
                    "object": "chat.completion",
                    "model": "fixture-model",
                    "choices": [{
                        "index": 0,
                        "message": {"role": "assistant", "content": "OK"},
                        "finish_reason": "stop",
                    }],
                    "usage": {"prompt_tokens": 5, "completion_tokens": 1, "total_tokens": 6},
                }),
            },
            Self::MessagesSse => ChatAttempt::Sse {
                chunks: vec![
                    event(
                        "message_start",
                        json!({
                            "type": "message_start",
                            "message": {
                                "id": "msg_fixture",
                                "type": "message",
                                "role": "assistant",
                                "model": "fixture-model",
                                "content": [],
                                "stop_reason": null,
                                "stop_sequence": null,
                                "usage": {"input_tokens": 5, "output_tokens": 0},
                            },
                        }),
                    ),
                    event(
                        "content_block_start",
                        json!({
                            "type": "content_block_start",
                            "index": 0,
                            "content_block": {"type": "text", "text": ""},
                        }),
                    ),
                    event(
                        "content_block_delta",
                        json!({
                            "type": "content_block_delta",
                            "index": 0,
                            "delta": {"type": "text_delta", "text": "OK"},
                        }),
                    ),
                    event(
                        "content_block_stop",
                        json!({"type": "content_block_stop", "index": 0}),
                    ),
                    event(
                        "message_delta",
                        json!({
                            "type": "message_delta",
                            "delta": {"stop_reason": "end_turn", "stop_sequence": null},
                            "usage": {"output_tokens": 1},
                        }),
                    ),
                    event("message_stop", json!({"type": "message_stop"})),
                ]
                .into_iter()
                .map(ChatChunk::now)
                .collect(),
                hold: Duration::ZERO,
            },
            Self::MessagesJson => ChatAttempt::Json {
                status: 200,
                body: json!({
                    "id": "msg_fixture",
                    "type": "message",
                    "role": "assistant",
                    "model": "fixture-model",
                    "content": [{"type": "text", "text": "OK"}],
                    "stop_reason": "end_turn",
                    "stop_sequence": null,
                    "usage": {"input_tokens": 5, "output_tokens": 1},
                }),
            },
            Self::Embeddings => ChatAttempt::Json {
                status: 200,
                body: json!({
                    "object": "list",
                    "data": [{"object": "embedding", "index": 0, "embedding": [0.1, 0.2]}],
                    "model": "fixture-model",
                    "usage": {"prompt_tokens": 5, "total_tokens": 5},
                }),
            },
        }
    }
}

fn event(name: &str, payload: Value) -> Vec<u8> {
    format!(
        "event: {name}\ndata: {}\n\n",
        serde_json::to_string(&payload).expect("serialize event")
    )
    .into_bytes()
}

fn configure(config: &mut um_gateway::GatewayConfig, ledger: &std::path::Path) {
    config.role = Role::Local;
    config.desktop_instance = true;
    config.usage_log = Some(ledger.to_path_buf());
    config.request_total = Duration::from_secs(5);
    config.first_byte_timeout = Duration::from_secs(2);
    config.socket_silence_timeout = Duration::from_secs(2);
    config.retry_delay_base = Duration::ZERO;
    config.slow_retry_threshold = Duration::from_secs(30);
    config.max_fast_retries = 1;
    config.max_slow_retries = 0;
    config.max_physical_attempts = 12;
}

fn trace_events(row: &Value) -> Vec<&str> {
    row["desktop_trace"]
        .as_array()
        .expect("desktop trace")
        .iter()
        .map(|step| step["event"].as_str().expect("trace event"))
        .collect()
}

fn assert_cancel_during_backoff(entry: Entry) {
    let temp = TempDir::new("um-rust-cancel-matrix-");
    let stub = ChatStub::start();
    let first_response = ChatSignal::new();
    stub.push(ChatAttempt::SignaledHttpStatus {
        status: 502,
        body: "upstream failed".to_string(),
        retry_after: Some("8".to_string()),
        signal: first_response.clone(),
        hold: Duration::from_secs(2),
    });
    stub.push(entry.success());
    let ledger = temp.path().join("usage.jsonl");
    let gateway = start_chat_gateway(&stub, &temp, false, |config| {
        configure(config, &ledger);
        config.request_total = Duration::from_secs(12);
    });
    // 3 < 8 < 12: ledger wait must expire before the still-valid 8s retry.
    let client = StreamingClient::send(gateway.addr, &entry.request()).expect("model request");
    assert!(
        first_response.wait(Duration::from_secs(2)),
        "the first 502 response was not written"
    );
    drop(client);

    let rows = wait_jsonl(&ledger, 1, Duration::from_secs(3));
    assert_eq!(rows.len(), 1, "exactly one ledger row");
    assert_eq!(rows[0]["status"], json!("client_disconnected"));
    let expected_input = if matches!(entry, Entry::Embeddings) {
        0
    } else {
        5
    };
    assert_eq!(rows[0]["input_tokens"], json!(expected_input));
    assert_eq!(stub.attempts(), 1, "the retry was not sent");
    assert_eq!(
        trace_events(&rows[0]),
        ["received", "sent", "finished"],
        "the unsent retry is not recorded as sent"
    );
}

fn assert_connected_retry(entry: Entry, final_status: u16) {
    let temp = TempDir::new("um-rust-connected-retry-");
    let stub = ChatStub::start();
    stub.push(ChatAttempt::HttpStatus {
        status: 502,
        body: "upstream failed".to_string(),
        retry_after: Some("0".to_string()),
    });
    if final_status == 200 {
        stub.push(entry.success());
    } else {
        stub.push(ChatAttempt::HttpStatus {
            status: final_status,
            body: "upstream final".to_string(),
            retry_after: None,
        });
    }
    let ledger = temp.path().join("usage.jsonl");
    let gateway = start_chat_gateway(&stub, &temp, false, |config| {
        configure(config, &ledger);
    });
    let response = client_request(gateway.addr, &entry.request()).expect("connected retry");
    assert_eq!(response.status, final_status);
    assert_eq!(stub.attempts(), 2, "the connected client retried once");
    let rows = wait_jsonl(&ledger, 1, Duration::from_secs(2));
    assert_eq!(rows.len(), 1, "exactly one ledger row");
    let mut expected = vec!["received", "sent", "retry", "sent"];
    if final_status == 200 && entry.is_stream() {
        expected.push("first_token");
    }
    expected.push("finished");
    assert_eq!(trace_events(&rows[0]), expected);
}

fn assert_entry(entry: Entry) {
    assert_cancel_during_backoff(entry);
    assert_connected_retry(entry, 404);
    assert_connected_retry(entry, 200);
}

#[test]
fn chat_sse_cancellation_and_connected_controls() {
    assert_entry(Entry::ChatSse);
}

#[test]
fn chat_json_cancellation_and_connected_controls() {
    assert_entry(Entry::ChatJson);
}

#[test]
fn responses_sse_cancellation_and_connected_controls() {
    assert_entry(Entry::ResponsesSse);
}

#[test]
fn responses_json_cancellation_and_connected_controls() {
    assert_entry(Entry::ResponsesJson);
}

#[test]
fn messages_sse_cancellation_and_connected_controls() {
    assert_entry(Entry::MessagesSse);
}

#[test]
fn messages_json_cancellation_and_connected_controls() {
    assert_entry(Entry::MessagesJson);
}

#[test]
fn embeddings_cancellation_and_connected_controls() {
    assert_entry(Entry::Embeddings);
}
