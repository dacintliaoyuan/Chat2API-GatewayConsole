//! S2a acceptance 3: the Anthropic SSE event sequence is relayed byte for
//! byte, `message_stop` is the only successful terminal event, EOF before it is
//! never a success, and an `error` event terminates the relay immediately.
//!
//! Python source: `chat2api/chat2api.py:9710-10030` (`_passthrough_stream`) and
//! `tests/test_chat2api_endpoints.py:501-610` (the official sequence, a
//! `message_delta` stop_reason is not terminal, EOF before `message_stop`, and an
//! `error` event terminates immediately).

mod support;

use std::fs;
use std::time::Duration;

use serde_json::{json, Value};

use support::{
    parse_raw_response, start_chat_gateway, ChatAttempt, ChatChunk, ChatStub, ClientRequest,
    ChatSignal, StreamingClient, TempDir, SHARE_SECRET, wait_jsonl,
};

fn request() -> ClientRequest {
    ClientRequest::post(
        "/v1/messages",
        &json!({
            "model": "claude-x",
            "max_tokens": 16,
            "stream": true,
            "messages": [{"role": "user", "content": "hi"}],
        })
        .to_string(),
    )
    .bearer(SHARE_SECRET)
    .header("Content-Type", "application/json")
    .header("Anthropic-Version", "2023-06-01")
}

fn event(name: &str, data: Value) -> Vec<u8> {
    format!(
        "event: {name}\ndata: {}\n\n",
        serde_json::to_string(&data).unwrap()
    )
    .into_bytes()
}

fn event_payloads(body: &[u8]) -> Vec<(String, Value)> {
    let text = String::from_utf8_lossy(body);
    text.split("\n\n")
        .filter_map(|chunk| {
            let name = chunk
                .lines()
                .find_map(|line| line.strip_prefix("event: "))?
                .to_string();
            let data = chunk
                .lines()
                .filter(|line| line.starts_with("data:"))
                .map(|line| line.strip_prefix("data:").unwrap_or(line))
                .map(str::trim_start)
                .collect::<Vec<_>>()
                .join("\n");
            Some((name, serde_json::from_str::<Value>(&data).ok()?))
        })
        .collect()
}

fn official_events() -> Vec<Vec<u8>> {
    vec![
        event(
            "message_start",
            json!({
                "type": "message_start",
                "message": {
                    "id": "msg_1",
                    "type": "message",
                    "role": "assistant",
                    "model": "claude-x",
                    "content": [],
                    "stop_reason": null,
                    "stop_sequence": null,
                    "usage": {
                        "input_tokens": 7,
                        "output_tokens": 0,
                        "cache_read_input_tokens": 2,
                        "cache_creation_input_tokens": 3,
                    },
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
        event("ping", json!({"type": "ping"})),
        event(
            "content_block_delta",
            json!({
                "type": "content_block_delta",
                "index": 0,
                "delta": {"type": "text_delta", "text": "hello"},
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
                "usage": {"output_tokens": 16},
            }),
        ),
        event("message_stop", json!({"type": "message_stop"})),
    ]
}

fn start_stream(gateway: &support::Gateway) -> Vec<u8> {
    let mut client = StreamingClient::send(gateway.addr, &request()).expect("streaming request");
    client.read_all(Duration::from_secs(5)).expect("read SSE")
}

#[test]
fn the_official_event_sequence_is_forwarded_byte_for_byte() {
    let temp = TempDir::new("um-rust-messages-stream-");
    let stub = ChatStub::start();
    let events = official_events();
    stub.push(ChatAttempt::Sse {
        chunks: events.iter().cloned().map(ChatChunk::now).collect(),
        hold: Duration::ZERO,
    });
    let gateway = start_chat_gateway(&stub, &temp, true, |config| {
        config.first_byte_timeout = Duration::from_secs(2);
        config.socket_silence_timeout = Duration::from_secs(2);
        config.request_total = Duration::from_secs(5);
    });
    let raw = start_stream(&gateway);
    let (status, headers, body) = parse_raw_response(&raw);
    assert_eq!(status, 200);
    let header = |name: &str| {
        headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    };
    assert_eq!(
        header("content-type"),
        Some("text/event-stream; charset=utf-8")
    );
    assert_eq!(header("cache-control"), Some("no-cache"));
    assert_eq!(header("connection"), Some("close"));
    assert_eq!(
        body,
        events.concat(),
        "the upstream bytes are relayed verbatim"
    );

    let seen = stub.seen();
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0].path, "/api/v1/messages");
    assert_eq!(seen[0].body["stream"], json!(true));
}

#[test]
fn a_chunked_upstream_sse_body_is_decoded_before_forwarding() {
    let temp = TempDir::new("um-rust-messages-stream-");
    let stub = ChatStub::start();
    let events = official_events();
    stub.push(ChatAttempt::SseChunked {
        chunks: events.iter().cloned().map(ChatChunk::now).collect(),
        hold: Duration::ZERO,
    });
    let gateway = start_chat_gateway(&stub, &temp, true, |config| {
        config.first_byte_timeout = Duration::from_secs(2);
        config.socket_silence_timeout = Duration::from_secs(2);
        config.request_total = Duration::from_secs(5);
    });
    let raw = start_stream(&gateway);
    let (status, _, body) = parse_raw_response(&raw);
    assert_eq!(status, 200);
    assert_eq!(body, events.concat());
}

#[test]
fn eof_before_message_stop_is_not_a_success() {
    let temp = TempDir::new("um-rust-messages-stream-");
    let stub = ChatStub::start();
    let mut events = official_events();
    events.pop();
    stub.push(ChatAttempt::Sse {
        chunks: events.iter().cloned().map(ChatChunk::now).collect(),
        hold: Duration::ZERO,
    });
    let gateway = start_chat_gateway(&stub, &temp, true, |config| {
        config.first_byte_timeout = Duration::from_secs(2);
        config.socket_silence_timeout = Duration::from_secs(2);
        config.request_total = Duration::from_secs(5);
    });
    let raw = start_stream(&gateway);
    let (status, headers, body) = parse_raw_response(&raw);
    assert_eq!(status, 200);
    assert!(
        body.starts_with(&events.concat()),
        "the upstream bytes are relayed verbatim"
    );
    assert!(
        !body
            .windows(b"event: message_stop".len())
            .any(|window| window == b"event: message_stop"),
        "the relay must never synthesize a missing message_stop"
    );
    let payloads = event_payloads(&body);
    let (name, error) = payloads.last().expect("one local in-band error");
    assert_eq!(name, "error");
    assert_eq!(error["type"], json!("error"));
    assert_eq!(error["error"]["type"], json!("api_error"));
    assert_eq!(error["error"]["code"], json!("upstream_eof_without_event"));
    assert_eq!(
        error["error"]["detail"]["reason"],
        json!("upstream_eof_without_event")
    );
    let header_id = headers
        .iter()
        .find(|(key, _)| key.eq_ignore_ascii_case("x-request-id"))
        .map(|(_, value)| value.as_str())
        .expect("X-Request-Id header");
    assert_eq!(error["error"]["detail"]["request_id"], json!(header_id));
}

#[test]
fn local_stream_diagnostics_distinguish_a_real_message_stop_from_a_complete_http_body() {
    let upstream_id = "0427db96-4aac-407f-83f0-e575e496c116";
    for (with_message_stop, header) in [
        (true, upstream_id),
        (false, "forbidden\r\n folded-header-value"),
    ] {
        let temp = TempDir::new("um-rust-messages-termination-");
        let log = temp.path().join("service.log");
        let stub = ChatStub::start();
        let mut events = official_events();
        if !with_message_stop {
            events.pop();
        }
        let payload = events.concat();
        let mut response = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\
             X-Request-Id: {header}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            payload.len()
        )
        .into_bytes();
        response.extend_from_slice(&payload);
        stub.push(ChatAttempt::RawResponse {
            bytes: response,
            hold: Duration::ZERO,
        });
        let gateway = start_chat_gateway(&stub, &temp, false, |config| {
            config.role = um_gateway::config::Role::Local;
            config.service_log = Some(log.clone());
            config.max_fast_retries = 1;
        });
        let raw = start_stream(&gateway);
        let (status, headers, body) = parse_raw_response(&raw);
        assert_eq!(status, 200);
        assert_eq!(stub.seen().len(), 1);
        let request_id = headers
            .iter()
            .find(|(name, _)| name.eq_ignore_ascii_case("x-request-id"))
            .expect("gateway request ID")
            .1
            .as_str();
        let events = event_payloads(&body);
        let (last_event, last_payload) = events.last().expect("terminal client event");

        let log = fs::read_to_string(&log).expect("service log");
        let row = log
            .lines()
            .map(|line| serde_json::from_str::<Value>(line).expect("JSON service event"))
            .find(|row| row["event"] == "upstream_messages_stream_end")
            .expect("stream evidence");
        assert_eq!(row["request_id"], request_id);
        assert_eq!(row["upstream_protocol"], "messages");
        assert_eq!(row["attempt"], 1);
        assert_eq!(row["message_stop_seen"], with_message_stop);
        assert!(row["done_seen"].is_null());
        let first = row["first_output_ms"].as_u64().expect("first output timing");
        assert!(row["last_output_ms"].as_u64().expect("last output timing") >= first);
        if with_message_stop {
            assert_eq!(body, payload);
            assert_eq!(last_event, "message_stop");
            assert_eq!(row["upstream_request_id"], upstream_id);
            assert_eq!(row["outcome"], "ok");
        } else {
            assert!(body.starts_with(&payload));
            assert_eq!(last_event, "error");
            assert_eq!(last_payload["error"]["code"], "upstream_eof_without_event");
            assert_eq!(last_payload["error"]["detail"]["request_id"], request_id);
            assert_eq!(row["outcome"], "upstream_eof_without_event");
            assert_eq!(row["http_body"], "complete");
            assert!(row["upstream_request_id"].is_null());
            assert!(!log.contains("folded-header-value"));
        }
    }
}

#[test]
fn a_pre_commit_eof_is_retried_before_the_200() {
    let temp = TempDir::new("um-rust-messages-precommit-retry-");
    let stub = ChatStub::start();
    stub.push(ChatAttempt::Sse {
        chunks: Vec::new(),
        hold: Duration::ZERO,
    });
    stub.push(ChatAttempt::Sse {
        chunks: official_events().into_iter().map(ChatChunk::now).collect(),
        hold: Duration::ZERO,
    });
    let gateway = start_chat_gateway(&stub, &temp, true, |config| {
        config.first_byte_timeout = Duration::from_secs(2);
        config.socket_silence_timeout = Duration::from_secs(2);
        config.request_total = Duration::from_secs(5);
        config.retry_delay_base = Duration::ZERO;
        config.max_fast_retries = 1;
        config.max_slow_retries = 0;
        config.max_physical_attempts = 12;
    });
    let raw = start_stream(&gateway);
    let (status, _, body) = parse_raw_response(&raw);
    assert_eq!(status, 200);
    assert_eq!(
        stub.attempts(),
        2,
        "the zero-event attempt was retried once"
    );
    assert_eq!(body, official_events().concat());
    assert!(!event_payloads(&body)
        .iter()
        .any(|(name, _)| name == "error"));
}

#[test]
fn a_pre_commit_eof_is_an_anthropic_502() {
    let temp = TempDir::new("um-rust-messages-precommit-");
    let stub = ChatStub::start();
    stub.push(ChatAttempt::Sse {
        chunks: Vec::new(),
        hold: Duration::ZERO,
    });
    let gateway = start_chat_gateway(&stub, &temp, true, |config| {
        config.max_fast_retries = 0;
        config.max_slow_retries = 0;
        config.max_physical_attempts = 1;
        config.first_byte_timeout = Duration::from_secs(2);
        config.socket_silence_timeout = Duration::from_secs(2);
        config.request_total = Duration::from_secs(5);
    });
    let response = support::client_request(gateway.addr, &request()).expect("pre-commit EOF");
    assert_eq!(response.status, 502);
    assert!(response.header("x-request-id").is_some());
    let body = response.json();
    assert_eq!(body["type"], json!("error"));
    assert_eq!(body["error"]["type"], json!("upstream_error"));
    assert_eq!(body["error"]["code"], json!("upstream_stream_error"));
    assert_eq!(body["error"]["detail"], json!("upstream_eof_without_event"));
    assert_eq!(stub.attempts(), 1, "no retry budget was configured");
}

#[test]
fn an_error_event_before_the_200_is_an_anthropic_502() {
    let temp = TempDir::new("um-rust-messages-error-precommit-");
    let stub = ChatStub::start();
    stub.push(ChatAttempt::Sse {
        chunks: vec![ChatChunk::now(event(
            "error",
            json!({
                "type": "error",
                "error": {"type": "overloaded_error", "message": "overloaded"},
            }),
        ))],
        hold: Duration::ZERO,
    });
    let gateway = start_chat_gateway(&stub, &temp, true, |config| {
        config.max_fast_retries = 0;
        config.max_slow_retries = 0;
        config.max_physical_attempts = 1;
        config.first_byte_timeout = Duration::from_secs(2);
        config.socket_silence_timeout = Duration::from_secs(2);
        config.request_total = Duration::from_secs(5);
    });
    let response =
        support::client_request(gateway.addr, &request()).expect("pre-commit error event");
    assert_eq!(response.status, 502);
    let body = response.json();
    assert_eq!(body["type"], json!("error"));
    assert_eq!(body["error"]["type"], json!("upstream_error"));
    assert_eq!(body["error"]["code"], json!("upstream_stream_error"));
    assert_eq!(body["error"]["detail"], json!("upstream_stream_error"));
    assert_eq!(stub.attempts(), 1, "an explicit error is not retried");
}

#[test]
fn an_error_event_terminates_immediately() {
    let temp = TempDir::new("um-rust-messages-stream-");
    let stub = ChatStub::start();
    let mut events = official_events();
    events.truncate(4);
    let error = event(
        "error",
        json!({
            "type": "error",
            "error": {"type": "overloaded_error", "message": "overloaded"},
        }),
    );
    events.push(error);
    let after_error = event(
        "content_block_delta",
        json!({
            "type": "content_block_delta",
            "index": 0,
            "delta": {"type": "text_delta", "text": "after-error"},
        }),
    );
    let mut chunks: Vec<ChatChunk> = events.iter().cloned().map(ChatChunk::now).collect();
    chunks.push(ChatChunk::now(after_error.clone()));
    stub.push(ChatAttempt::Sse {
        chunks,
        hold: Duration::ZERO,
    });
    let gateway = start_chat_gateway(&stub, &temp, true, |config| {
        config.first_byte_timeout = Duration::from_secs(2);
        config.socket_silence_timeout = Duration::from_secs(2);
        config.request_total = Duration::from_secs(5);
    });
    let raw = start_stream(&gateway);
    let (status, _, body) = parse_raw_response(&raw);
    assert_eq!(status, 200);
    assert_eq!(body, events.concat());
    assert!(
        !body
            .windows(b"after-error".len())
            .any(|window| window == b"after-error"),
        "the relay must stop at the error event"
    );
}

#[test]
fn a_message_delta_stop_reason_is_not_a_terminal_event() {
    let temp = TempDir::new("um-rust-messages-stream-");
    let stub = ChatStub::start();
    let mut events = official_events();
    let first_delta = events.remove(5);
    let stop = events.pop().expect("message_stop");
    events.push(event(
        "message_delta",
        json!({
            "type": "message_delta",
            "delta": {"stop_reason": "end_turn", "stop_sequence": null},
            "usage": {"output_tokens": 3},
        }),
    ));
    events.push(event(
        "message_delta",
        json!({
            "type": "message_delta",
            "delta": {"stop_reason": null, "stop_sequence": null},
            "usage": {"output_tokens": 19},
        }),
    ));
    events.push(stop);
    let mut all = vec![first_delta];
    all.extend(events);
    stub.push(ChatAttempt::Sse {
        chunks: all.iter().cloned().map(ChatChunk::now).collect(),
        hold: Duration::ZERO,
    });
    let gateway = start_chat_gateway(&stub, &temp, true, |config| {
        config.first_byte_timeout = Duration::from_secs(2);
        config.socket_silence_timeout = Duration::from_secs(2);
        config.request_total = Duration::from_secs(5);
    });
    let raw = start_stream(&gateway);
    let (status, _, body) = parse_raw_response(&raw);
    assert_eq!(status, 200);
    assert_eq!(body, all.concat());
}

#[test]
fn a_delivered_error_event_is_not_overwritten_by_unread_half_close() {
    let temp = TempDir::new("um-rust-messages-delivered-error-");
    let stub = ChatStub::start();
    let delivered = ChatSignal::new();
    let mut chunks: Vec<ChatChunk> = official_events()
        .into_iter()
        .take(4)
        .map(ChatChunk::now)
        .collect();
    chunks.push(ChatChunk::now(event(
        "error",
        json!({
            "type": "error",
            "error": {"type": "overloaded_error", "message": "overloaded"},
        }),
    )));
    stub.push(ChatAttempt::SignaledSse {
        chunks,
        signal: delivered.clone(),
        hold: Duration::from_secs(2),
    });
    let ledger = temp.path().join("usage.jsonl");
    let gateway = start_chat_gateway(&stub, &temp, true, |config| {
        config.usage_log = Some(ledger.clone());
        config.first_byte_timeout = Duration::from_secs(2);
        config.socket_silence_timeout = Duration::from_secs(2);
        config.request_total = Duration::from_secs(5);
        config.max_fast_retries = 0;
        config.max_slow_retries = 0;
    });
    let mut client =
        StreamingClient::send(gateway.addr, &request()).expect("streaming request");
    let raw = client
        .read_until_contains(b"event: error", Duration::from_secs(2))
        .expect("delivered error event");
    assert!(delivered.wait(Duration::from_secs(2)));
    assert!(
        raw.windows(b"event: error".len())
            .any(|window| window == b"event: error"),
        "the client must receive the error event"
    );
    let _ = client.write_all(b"extra request bytes");
    let _ = client.shutdown_write();

    let rows = wait_jsonl(&ledger, 1, Duration::from_secs(2));
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["status"], json!("upstream_stream_error"));
    assert_eq!(rows[0]["protocol"], json!("messages"));
    assert_eq!(stub.attempts(), 1);
}

#[test]
fn a_delivered_message_stop_is_not_overwritten_by_unread_half_close() {
    let temp = TempDir::new("um-rust-messages-delivered-stop-");
    let stub = ChatStub::start();
    let delivered = ChatSignal::new();
    stub.push(ChatAttempt::SignaledSse {
        chunks: official_events().into_iter().map(ChatChunk::now).collect(),
        signal: delivered.clone(),
        hold: Duration::from_secs(2),
    });
    let ledger = temp.path().join("usage.jsonl");
    let gateway = start_chat_gateway(&stub, &temp, true, |config| {
        config.usage_log = Some(ledger.clone());
        config.first_byte_timeout = Duration::from_secs(2);
        config.socket_silence_timeout = Duration::from_secs(2);
        config.request_total = Duration::from_secs(5);
        config.max_fast_retries = 0;
        config.max_slow_retries = 0;
    });
    let mut client =
        StreamingClient::send(gateway.addr, &request()).expect("streaming request");
    let raw = client
        .read_until_contains(b"event: message_stop", Duration::from_secs(2))
        .expect("delivered terminal event");
    assert!(delivered.wait(Duration::from_secs(2)));
    assert!(
        raw.windows(b"event: message_stop".len())
            .any(|window| window == b"event: message_stop"),
        "the client must receive the successful terminal frame"
    );
    let _ = client.write_all(b"extra request bytes");
    let _ = client.shutdown_write();

    let rows = wait_jsonl(&ledger, 1, Duration::from_secs(2));
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["status"], json!("ok"));
    assert_eq!(rows[0]["protocol"], json!("messages"));
    assert_eq!(stub.attempts(), 1);
}
