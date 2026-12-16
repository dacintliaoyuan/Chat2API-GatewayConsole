//! S1b acceptance 6: a client disconnect is checked at every byte, closes the
//! upstream and writes `client_disconnected` to the ledger.
//!
//! Python behavior: `_client_disconnected` is probed on every producer byte and
//! every consumer poll (`chat2api/chat2api.py:5621-5640,6748-6750,9536-9544`);
//! the producer closes the upstream in its own `finally`
//! (`chat2api/chat2api.py:6874-6893`); the ledger row is
//! `record_usage(..., status="client_disconnected")` (`chat2api/chat2api.py:9173-9181`).
//! ADR 0004 removed the reader cap, so a disconnect never frees a permit that
//! another request could reuse.

mod support;

use std::sync::atomic::Ordering;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use serde_json::json;
use um_gateway::config::Role;
use um_gateway::reauth::{ReauthProviderResult, ReauthenticationProvider};

use support::{
    assert_estimated_usage, assert_upstream_usage, parse_raw_response, read_jsonl,
    sse_payloads, start_chat_gateway_with_reauth, start_desktop_capture,
    start_desktop_capture_gateway, start_stream_gateway, wait_capture_record,
    wait_interrupted_capture, wait_jsonl, wait_until, ChatAttempt, ChatChunk, ChatSignal,
    ChatStub, ClientRequest, StreamingClient, TempDir, SECOND_SECRET, SHARE_SECRET,
};

fn request() -> ClientRequest {
    ClientRequest::post(
        "/v1/chat/completions",
        &json!({
            "model": "fixture-model",
            "messages": [{"role": "user", "content": "hi"}],
            "stream": true,
            "max_tokens": 16,
        })
        .to_string(),
    )
    .bearer(SHARE_SECRET)
    .header("Content-Type", "application/json")
}

fn request_with_stream(stream: bool) -> ClientRequest {
    ClientRequest::post(
        "/v1/chat/completions",
        &json!({
            "model": "fixture-model",
            "messages": [{"role": "user", "content": "hi"}],
            "stream": stream,
            "max_tokens": 16,
        })
        .to_string(),
    )
    .bearer(SHARE_SECRET)
    .header("Content-Type", "application/json")
}

fn non_stream_success() -> ChatAttempt {
    ChatAttempt::Json {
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
    }
}

fn metadata_event() -> Vec<u8> {
    b"data: {\"choices\":[{\"delta\":{\"role\":\"assistant\"},\"finish_reason\":null}]}\n\n"
        .to_vec()
}

fn content_event() -> Vec<u8> {
    b"data: {\"choices\":[{\"delta\":{\"content\":\"OK\"},\"finish_reason\":null}]}\n\n".to_vec()
}

fn success_stream() -> ChatAttempt {
    ChatAttempt::Sse {
        chunks: vec![
            ChatChunk::now(content_event()),
            ChatChunk::now(
                b"data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n".to_vec(),
            ),
            ChatChunk::now(b"data: [DONE]\n\n".to_vec()),
        ],
        hold: Duration::ZERO,
    }
}

#[test]
fn a_client_disconnect_during_retry_backoff_does_not_send_again() {
    let temp = TempDir::new("um-rust-chat-retry-cancel-");
    let stub = ChatStub::start();
    let first_response = ChatSignal::new();
    stub.push(ChatAttempt::SignaledHttpStatus {
        status: 502,
        body: "upstream failed".to_string(),
        retry_after: None,
        signal: first_response.clone(),
        hold: Duration::from_secs(2),
    });
    stub.push(success_stream());
    let ledger = temp.path().join("usage.jsonl");
    let gateway = start_stream_gateway(&stub, &temp, ledger.clone(), |config| {
        config.request_total = Duration::from_secs(5);
        config.first_byte_timeout = Duration::from_secs(2);
        config.socket_silence_timeout = Duration::from_secs(2);
        config.retry_delay_base = Duration::from_millis(500);
        config.slow_retry_threshold = Duration::from_secs(30);
        config.max_fast_retries = 1;
        config.max_slow_retries = 0;
        config.max_physical_attempts = 12;
    });
    let client = StreamingClient::send(gateway.addr, &request()).expect("stream request");
    assert!(
        first_response.wait(Duration::from_secs(2)),
        "the first 502 response was not written"
    );
    drop(client);

    let rows = wait_jsonl(&ledger, 1, Duration::from_secs(3));
    assert_eq!(rows.len(), 1, "exactly one ledger row");
    assert_eq!(rows[0]["status"], json!("client_disconnected"));
    assert_eq!(stub.attempts(), 1, "the retry was not sent");
}

#[test]
fn a_desktop_disconnect_during_retry_backoff_marks_only_the_first_send() {
    let temp = TempDir::new("um-rust-chat-retry-cancel-trace-");
    let stub = ChatStub::start();
    let first_response = ChatSignal::new();
    stub.push(ChatAttempt::SignaledHttpStatus {
        status: 502,
        body: "upstream failed".to_string(),
        retry_after: None,
        signal: first_response.clone(),
        hold: Duration::from_secs(2),
    });
    stub.push(success_stream());
    let ledger = temp.path().join("usage.jsonl");
    let gateway = start_desktop_capture_gateway(
        &stub,
        &temp,
        temp.path().join("unused-capture"),
        ledger.clone(),
        |config| {
            config.request_total = Duration::from_secs(5);
            config.first_byte_timeout = Duration::from_secs(2);
            config.socket_silence_timeout = Duration::from_secs(2);
            config.retry_delay_base = Duration::from_millis(500);
            config.slow_retry_threshold = Duration::from_secs(30);
            config.max_fast_retries = 1;
            config.max_slow_retries = 0;
            config.max_physical_attempts = 12;
        },
    );
    let client = StreamingClient::send(gateway.addr, &request()).expect("stream request");
    assert!(
        first_response.wait(Duration::from_secs(2)),
        "the first 502 response was not written"
    );
    drop(client);

    let rows = wait_jsonl(&ledger, 1, Duration::from_secs(3));
    assert_eq!(rows.len(), 1, "exactly one ledger row");
    assert_eq!(rows[0]["status"], json!("client_disconnected"));
    let trace = rows[0]["desktop_trace"]
        .as_array()
        .expect("desktop events");
    let events: Vec<_> = trace
        .iter()
        .map(|step| step["event"].as_str().expect("event"))
        .collect();
    assert_eq!(
        events,
        ["received", "sent", "finished"],
        "the unsent retry is not recorded as sent"
    );
    assert_eq!(stub.attempts(), 1);
}

#[test]
fn a_desktop_disconnect_during_retry_backoff_interrupts_capture() {
    const OWNER: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

    let temp = TempDir::new("um-rust-chat-retry-capture-");
    let stub = ChatStub::start();
    let first_response = ChatSignal::new();
    stub.push(ChatAttempt::SignaledHttpStatus {
        status: 502,
        body: "upstream failed".to_string(),
        retry_after: Some("1".to_string()),
        signal: first_response.clone(),
        hold: Duration::from_secs(2),
    });
    stub.push(success_stream());
    let capture_dir = temp.path().join("capture");
    let ledger = temp.path().join("usage.jsonl");
    let gateway =
        start_desktop_capture_gateway(&stub, &temp, capture_dir, ledger.clone(), |config| {
            config.request_total = Duration::from_secs(5);
            config.first_byte_timeout = Duration::from_secs(2);
            config.socket_silence_timeout = Duration::from_secs(2);
            config.retry_delay_base = Duration::from_millis(500);
            config.slow_retry_threshold = Duration::from_secs(30);
            config.max_fast_retries = 1;
            config.max_slow_retries = 0;
            config.max_physical_attempts = 12;
        });
    start_desktop_capture(&gateway, OWNER);

    let client = StreamingClient::send(gateway.addr, &request()).expect("stream request");
    assert!(
        first_response.wait(Duration::from_secs(2)),
        "the first 502 response was not written"
    );
    drop(client);

    let rows = wait_jsonl(&ledger, 1, Duration::from_secs(3));
    assert_eq!(rows.len(), 1, "exactly one ledger row");
    assert_eq!(rows[0]["status"], json!("client_disconnected"));
    wait_interrupted_capture(&gateway, OWNER);
    assert_eq!(stub.attempts(), 1);
}

#[test]
fn a_completed_desktop_request_keeps_capture_complete() {
    const OWNER: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

    let temp = TempDir::new("um-rust-chat-capture-complete-");
    let stub = ChatStub::start();
    stub.push(success_stream());
    let capture_dir = temp.path().join("capture");
    let ledger = temp.path().join("usage.jsonl");
    let gateway =
        start_desktop_capture_gateway(&stub, &temp, capture_dir, ledger.clone(), |_| {});
    start_desktop_capture(&gateway, OWNER);

    let mut client = StreamingClient::send(gateway.addr, &request()).expect("stream request");
    client
        .read_all(Duration::from_secs(5))
        .expect("read stream");
    wait_jsonl(&ledger, 1, Duration::from_secs(2));
    let record = wait_capture_record(&gateway, OWNER);
    assert_eq!(record.state, "complete");
}

#[test]
fn a_connected_client_still_retries_after_502() {
    let temp = TempDir::new("um-rust-chat-retry-connected-");
    let stub = ChatStub::start();
    stub.push(ChatAttempt::HttpStatus {
        status: 502,
        body: "upstream failed".to_string(),
        retry_after: None,
    });
    stub.push(success_stream());
    let gateway =
        start_stream_gateway(&stub, &temp, temp.path().join("usage.jsonl"), |config| {
            config.request_total = Duration::from_secs(5);
            config.first_byte_timeout = Duration::from_secs(2);
            config.socket_silence_timeout = Duration::from_secs(2);
            config.retry_delay_base = Duration::ZERO;
            config.slow_retry_threshold = Duration::from_secs(30);
            config.max_fast_retries = 1;
            config.max_slow_retries = 0;
            config.max_physical_attempts = 12;
        });
    let mut client = StreamingClient::send(gateway.addr, &request()).expect("stream request");
    let raw = client
        .read_all(Duration::from_secs(5))
        .expect("read stream");
    let (status, _, body) = parse_raw_response(&raw);
    assert_eq!(status, 200);
    assert_eq!(stub.attempts(), 2, "the connected client retried once");
    assert_eq!(
        sse_payloads(&body)
            .into_iter()
            .filter(|payload| payload["choices"][0]["delta"]["content"] == json!("OK"))
            .count(),
        1,
        "the retry produced one completion"
    );
}

#[test]
fn a_disconnect_after_the_retry_is_sent_keeps_both_sent_events() {
    let temp = TempDir::new("um-rust-chat-retry-sent-");
    let stub = ChatStub::start();
    stub.push(ChatAttempt::HttpStatus {
        status: 502,
        body: "upstream failed".to_string(),
        retry_after: None,
    });
    stub.push(ChatAttempt::Sse {
        chunks: Vec::new(),
        hold: Duration::from_secs(2),
    });
    let ledger = temp.path().join("usage.jsonl");
    let gateway = start_desktop_capture_gateway(
        &stub,
        &temp,
        temp.path().join("unused-capture"),
        ledger.clone(),
        |config| {
            config.request_total = Duration::from_secs(5);
            config.first_byte_timeout = Duration::from_secs(2);
            config.socket_silence_timeout = Duration::from_secs(2);
            config.retry_delay_base = Duration::ZERO;
            config.slow_retry_threshold = Duration::from_secs(30);
            config.max_fast_retries = 1;
            config.max_slow_retries = 0;
            config.max_physical_attempts = 12;
        },
    );
    let client = StreamingClient::send(gateway.addr, &request()).expect("stream request");
    assert!(
        stub.wait_for_attempts(2, Duration::from_secs(2)),
        "the retry request was not sent"
    );
    drop(client);

    let rows = wait_jsonl(&ledger, 1, Duration::from_secs(3));
    assert_eq!(rows.len(), 1, "exactly one ledger row");
    assert_eq!(rows[0]["status"], json!("client_disconnected"));
    assert_eq!(rows[0]["input_tokens"], json!(5));
    let trace = rows[0]["desktop_trace"]
        .as_array()
        .expect("desktop events");
    let events: Vec<_> = trace
        .iter()
        .map(|step| step["event"].as_str().expect("event"))
        .collect();
    assert_eq!(
        events,
        ["received", "sent", "retry", "sent", "finished"],
        "both actual sends remain visible"
    );
    assert_eq!(stub.attempts(), 2);
}

#[test]
fn a_post_commit_disconnect_closes_the_upstream() {
    let temp = TempDir::new("um-rust-chat-disconnect-");
    let stub = ChatStub::start();
    let content = content_event();
    stub.push(ChatAttempt::Sse {
        chunks: vec![ChatChunk::now(content.clone())],
        hold: Duration::from_secs(2),
    });
    let ledger = temp.path().join("usage.jsonl");
    let gateway = start_stream_gateway(&stub, &temp, ledger.clone(), |config| {
        config.request_total = Duration::from_secs(5);
        config.first_byte_timeout = Duration::from_secs(2);
        config.socket_silence_timeout = Duration::from_millis(300);
        config.max_fast_retries = 0;
        config.max_slow_retries = 0;
    });
    let mut client = StreamingClient::send(gateway.addr, &request()).expect("stream request");
    let raw = client
        .read_until(b"\"content\":\"OK\"", Duration::from_secs(2))
        .expect("read content");
    let (status, _, body) = parse_raw_response(&raw);
    assert_eq!(status, 200);
    assert!(body.starts_with(&content));
    client.shutdown_write().expect("half-close client");

    wait_until(Duration::from_secs(2), || stub.closed());
    let rows = wait_jsonl(&ledger, 1, Duration::from_secs(2));
    assert_eq!(rows.len(), 1, "exactly one ledger row");
    assert_eq!(rows[0]["status"], json!("client_disconnected"));
    assert_eq!(rows[0]["stream"], json!(true));
    assert_eq!(rows[0]["protocol"], json!("chat"));
    assert_eq!(rows[0]["attribution"], json!("verified"));
    assert_eq!(rows[0]["key_id"], json!("friend"));
    assert_estimated_usage(&rows[0], 5, 0);
    let request_id = rows[0]["request_id"].as_str().expect("request id");
    assert_eq!(request_id.len(), 16);
    assert!(request_id.bytes().all(|byte| byte.is_ascii_hexdigit()));

    // There is no reader cap: a second stream is admitted even if the first
    // upstream has not closed yet.
    stub.push(success_stream());
    let second = StreamingClient::send(gateway.addr, &request()).expect("second stream");
    let mut second = second;
    let raw = second
        .read_all(Duration::from_secs(5))
        .expect("second stream body");
    let (status, _, _) = parse_raw_response(&raw);
    assert_eq!(status, 200);
    assert_eq!(stub.attempts(), 2);
    drop(client);
}

#[test]
fn a_post_commit_disconnect_with_unread_bytes_closes_the_upstream() {
    let temp = TempDir::new("um-rust-chat-disconnect-unread-");
    let stub = ChatStub::start();
    let content = content_event();
    stub.push(ChatAttempt::Sse {
        chunks: vec![ChatChunk::now(content.clone())],
        hold: Duration::from_secs(10),
    });
    let ledger = temp.path().join("usage.jsonl");
    let gateway = start_stream_gateway(&stub, &temp, ledger.clone(), |config| {
        config.request_total = Duration::from_secs(5);
        config.first_byte_timeout = Duration::from_secs(2);
        config.socket_silence_timeout = Duration::from_secs(10);
        config.max_fast_retries = 0;
        config.max_slow_retries = 0;
    });
    let mut client = StreamingClient::send(gateway.addr, &request()).expect("stream request");
    let raw = client
        .read_until(b"\"content\":\"OK\"", Duration::from_secs(2))
        .expect("read content");
    let (status, _, body) = parse_raw_response(&raw);
    assert_eq!(status, 200);
    assert!(body.starts_with(&content));
    client
        .write_all(b"extra request bytes")
        .expect("write bytes after the request body");
    client.shutdown_write().expect("half-close client");

    wait_until(Duration::from_secs(2), || stub.closed());
    assert_eq!(stub.attempts(), 1, "a disconnect must not retry");
    let rows = wait_jsonl(&ledger, 1, Duration::from_secs(2));
    assert_eq!(rows.len(), 1, "exactly one ledger row");
    assert_eq!(rows[0]["status"], json!("client_disconnected"));
    assert_eq!(rows[0]["protocol"], json!("chat"));
}

#[test]
fn a_silent_desktop_disconnect_interrupts_capture_and_wakes_the_reader() {
    const OWNER: &str = "cccccccccccccccccccccccccccccccc";

    let temp = TempDir::new("um-rust-chat-silent-disconnect-");
    let stub = ChatStub::start();
    let body_written = ChatSignal::new();
    stub.push(ChatAttempt::SignaledSse {
        chunks: vec![ChatChunk::now(
            b"data: {\"choices\":[{\"delta\":{\"content\":\"OK\"},\"finish_reason\":null}],\"usage\":{\"prompt_tokens\":11,\"completion_tokens\":7,\"total_tokens\":18}}\n\n"
                .to_vec(),
        )],
        signal: body_written.clone(),
        hold: Duration::from_secs(10),
    });
    stub.push(success_stream());
    let capture_dir = temp.path().join("capture");
    let ledger = temp.path().join("usage.jsonl");
    let gateway =
        start_desktop_capture_gateway(&stub, &temp, capture_dir, ledger.clone(), |config| {
            config.request_total = Duration::from_secs(30);
            config.first_byte_timeout = Duration::from_secs(2);
            config.socket_silence_timeout = Duration::from_secs(10);
            config.max_fast_retries = 1;
            config.max_slow_retries = 0;
        });
    start_desktop_capture(&gateway, OWNER);

    let mut client = StreamingClient::send(gateway.addr, &request()).expect("stream request");
    assert!(
        body_written.wait(Duration::from_secs(2)),
        "the upstream response headers and content fragment were not written"
    );
    client
        .read_until_contains(b"\"content\":\"OK\"", Duration::from_secs(2))
        .expect("first content");
    let disconnected_at = Instant::now();
    drop(client);

    wait_interrupted_capture(&gateway, OWNER);
    assert!(
        disconnected_at.elapsed() < Duration::from_secs(2),
        "the silent upstream must finish well before its 10 second silence timeout"
    );
    wait_until(Duration::from_secs(2), || stub.closed());
    assert_eq!(
        stub.attempts(),
        1,
        "a disconnect does not use the available fast retry"
    );

    let rows = wait_jsonl(&ledger, 1, Duration::from_secs(2));
    assert_eq!(rows.len(), 1, "exactly one logical settlement");
    assert_eq!(rows[0]["status"], json!("client_disconnected"));
    assert_eq!(rows[0]["protocol"], json!("chat"));
    assert_upstream_usage(&rows[0], 11, 7);
    assert_eq!(read_jsonl(&ledger).len(), 1);
}

#[test]
fn a_client_reset_after_content_interrupts_the_stream() {
    let temp = TempDir::new("um-rust-chat-reset-");
    let stub = ChatStub::start();
    let content = content_event();
    stub.push(ChatAttempt::Sse {
        chunks: vec![ChatChunk::now(content.clone())],
        hold: Duration::from_secs(10),
    });
    let ledger = temp.path().join("usage.jsonl");
    let gateway = start_stream_gateway(&stub, &temp, ledger.clone(), |config| {
        config.request_total = Duration::from_secs(30);
        config.first_byte_timeout = Duration::from_secs(2);
        config.socket_silence_timeout = Duration::from_secs(10);
        config.max_fast_retries = 0;
        config.max_slow_retries = 0;
    });
    let mut client = StreamingClient::send(gateway.addr, &request()).expect("stream request");
    client
        .read_until_contains(b"\"content\":\"OK\"", Duration::from_secs(2))
        .expect("first content");
    client.abort().expect("reset client");

    wait_until(Duration::from_secs(2), || stub.closed());
    let rows = wait_jsonl(&ledger, 1, Duration::from_secs(2));
    assert_eq!(rows.len(), 1, "exactly one ledger row");
    assert_eq!(rows[0]["status"], json!("client_disconnected"));
    assert_eq!(stub.attempts(), 1, "a reset does not retry");
}

#[test]
fn a_second_stream_is_admitted_while_the_first_upstream_is_still_open() {
    let temp = TempDir::new("um-rust-chat-disconnect-");
    let stub = ChatStub::start();
    let content = content_event();
    stub.push(ChatAttempt::Sse {
        chunks: vec![ChatChunk::now(content.clone())],
        hold: Duration::from_secs(2),
    });
    stub.push(success_stream());
    let gateway =
        start_stream_gateway(&stub, &temp, temp.path().join("usage.jsonl"), |config| {
            config.request_total = Duration::from_secs(5);
            config.first_byte_timeout = Duration::from_secs(2);
            config.socket_silence_timeout = Duration::from_millis(300);
            config.max_fast_retries = 0;
            config.max_slow_retries = 0;
        });
    let mut first = StreamingClient::send(gateway.addr, &request()).expect("first stream");
    first
        .read_until(b"\"content\":\"OK\"", Duration::from_secs(2))
        .expect("first content");
    assert!(!stub.closed(), "the first upstream is still open");

    let mut second_request = request();
    second_request
        .headers
        .retain(|(name, _)| name != "Authorization");
    second_request.headers.push((
        "Authorization".to_string(),
        format!("Bearer {SECOND_SECRET}"),
    ));
    let mut second = StreamingClient::send(gateway.addr, &second_request).expect("second stream");
    let raw = second
        .read_until(b"\"content\":\"OK\"", Duration::from_secs(2))
        .expect("second stream must not be refused by a reader cap");
    let (status, _, _) = parse_raw_response(&raw);
    assert_eq!(status, 200);
    assert_eq!(stub.attempts(), 2);
    drop(first);
}

#[test]
fn a_pre_commit_disconnect_records_client_disconnected_without_a_200() {
    let temp = TempDir::new("um-rust-chat-disconnect-");
    let stub = ChatStub::start();
    stub.push(ChatAttempt::Sse {
        chunks: vec![ChatChunk::now(metadata_event())],
        hold: Duration::from_secs(2),
    });
    stub.push(success_stream());
    let ledger = temp.path().join("usage.jsonl");
    let gateway = start_stream_gateway(&stub, &temp, ledger.clone(), |config| {
        config.request_total = Duration::from_secs(5);
        config.first_byte_timeout = Duration::from_secs(2);
        config.socket_silence_timeout = Duration::from_millis(300);
        config.max_fast_retries = 1;
        config.max_slow_retries = 0;
    });
    let mut client = StreamingClient::send(gateway.addr, &request()).expect("stream request");
    assert!(
        stub.wait_for_attempts(1, Duration::from_secs(2)),
        "the precommit request reached the upstream"
    );
    assert_eq!(
        client
            .read_some(Duration::from_millis(100))
            .expect("first read"),
        None,
        "no 200 was committed before the disconnect"
    );
    drop(client);

    let rows = wait_jsonl(&ledger, 1, Duration::from_secs(2));
    assert_eq!(rows.len(), 1, "exactly one ledger row");
    assert_eq!(rows[0]["status"], json!("client_disconnected"));
    assert_eq!(rows[0]["stream"], json!(true));
    assert_estimated_usage(&rows[0], 5, 0);
    assert_eq!(read_jsonl(&ledger).len(), 1);
    wait_until(Duration::from_secs(2), || stub.closed());
    assert_eq!(
        stub.attempts(),
        1,
        "a disconnect does not use the available fast retry"
    );
}

#[test]
fn desktop_shutdown_before_send_closes_without_bytes_and_interrupts_capture() {
    const OWNER: &str = "dddddddddddddddddddddddddddddddd";

    let temp = TempDir::new("um-rust-chat-shutdown-before-send-");
    let stub = ChatStub::start();
    stub.push(success_stream());
    let capture_dir = temp.path().join("capture");
    let ledger = temp.path().join("usage.jsonl");
    let mut gateway =
        start_desktop_capture_gateway(&stub, &temp, capture_dir, ledger.clone(), |config| {
            config.request_total = Duration::from_secs(5);
            config.first_byte_timeout = Duration::from_secs(2);
            config.socket_silence_timeout = Duration::from_secs(2);
            config.max_fast_retries = 1;
            config.max_slow_retries = 0;
        });
    start_desktop_capture(&gateway, OWNER);
    gateway
        .server
        .state()
        .shutdown_request
        .store(true, Ordering::SeqCst);

    let mut client = StreamingClient::send(gateway.addr, &request()).expect("stream request");
    let (raw, eof) = client
        .read_to_eof(Duration::from_secs(2))
        .expect("read zero-byte shutdown close");
    assert!(eof, "shutdown must end the connection");
    assert!(
        raw.is_empty(),
        "unwritten shutdown must not write response bytes"
    );

    let record = wait_interrupted_capture(&gateway, OWNER);
    assert!(record.response_truncated);
    assert_eq!(
        stub.attempts(),
        0,
        "shutdown before send must not POST upstream"
    );

    gateway.server.shutdown();
    let rows = wait_jsonl(&ledger, 1, Duration::from_secs(2));
    assert_eq!(rows.len(), 1, "exactly one cancelled settlement");
    assert_eq!(rows[0]["status"], json!("cancelled"));
    assert!(
        !rows[0].to_string().contains("client_disconnected"),
        "proactive shutdown is not a client disconnect"
    );
    assert!(
        !rows[0].to_string().contains("stream_error"),
        "proactive shutdown is not a business failure"
    );
    assert!(
        !rows[0].to_string().contains("\"ok\""),
        "proactive shutdown is not a successful settlement"
    );
}

#[test]
fn desktop_shutdown_during_retry_backoff_closes_without_retry_and_interrupts_capture() {
    const OWNER: &str = "eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee";

    for stream in [true, false] {
        let temp = TempDir::new(if stream {
            "um-rust-chat-shutdown-backoff-stream-"
        } else {
            "um-rust-chat-shutdown-backoff-json-"
        });
        let stub = ChatStub::start();
        let first_response = ChatSignal::new();
        stub.push(ChatAttempt::SignaledHttpStatus {
            status: 502,
            body: "upstream failed".to_string(),
            retry_after: Some("1".to_string()),
            signal: first_response.clone(),
            hold: Duration::from_secs(2),
        });
        stub.push(if stream {
            success_stream()
        } else {
            non_stream_success()
        });
        let capture_dir = temp.path().join("capture");
        let ledger = temp.path().join("usage.jsonl");
        let mut gateway =
            start_desktop_capture_gateway(&stub, &temp, capture_dir, ledger.clone(), |config| {
                config.request_total = Duration::from_secs(5);
                config.first_byte_timeout = Duration::from_secs(2);
                config.socket_silence_timeout = Duration::from_secs(2);
                config.retry_delay_base = Duration::from_millis(500);
                config.slow_retry_threshold = Duration::from_secs(30);
                config.max_fast_retries = 1;
                config.max_slow_retries = 0;
                config.max_physical_attempts = 12;
            });
        start_desktop_capture(&gateway, OWNER);

        let mut client = StreamingClient::send(gateway.addr, &request_with_stream(stream))
            .expect("chat request");
        assert!(
            first_response.wait(Duration::from_secs(2)),
            "the first 502 response was not written"
        );
        gateway
            .server
            .state()
            .shutdown_request
            .store(true, Ordering::SeqCst);

        let (raw, eof) = client
            .read_to_eof(Duration::from_secs(2))
            .expect("read zero-byte shutdown close");
        assert!(eof, "shutdown must end the connection ({stream})");
        assert!(
            raw.is_empty(),
            "unwritten shutdown must not write response bytes ({stream})"
        );

        let record = wait_interrupted_capture(&gateway, OWNER);
        assert!(record.response_truncated);
        assert_eq!(
            stub.attempts(),
            1,
            "shutdown during backoff must not retry ({stream})"
        );

        gateway.server.shutdown();
        let rows = wait_jsonl(&ledger, 1, Duration::from_secs(2));
        assert_eq!(rows.len(), 1, "exactly one cancelled settlement ({stream})");
        assert_eq!(rows[0]["status"], json!("cancelled"));
        assert!(!rows[0].to_string().contains("client_disconnected"));
        assert!(!rows[0].to_string().contains("stream_error"));
        assert!(!rows[0].to_string().contains("\"ok\""));
    }
}

struct BlockingReauthProvider {
    result: ReauthProviderResult,
    entered: Arc<(Mutex<bool>, Condvar)>,
    release: Arc<(Mutex<bool>, Condvar)>,
}

impl BlockingReauthProvider {
    fn new(result: ReauthProviderResult) -> Self {
        Self {
            result,
            entered: Arc::new((Mutex::new(false), Condvar::new())),
            release: Arc::new((Mutex::new(false), Condvar::new())),
        }
    }

    fn wait_entered(&self, timeout: Duration) -> bool {
        let (lock, changed) = &*self.entered;
        let entered = lock.lock().expect("reauth entered");
        let (entered, _) = changed
            .wait_timeout_while(entered, timeout, |entered| !*entered)
            .expect("reauth entered wait");
        *entered
    }

    fn release(&self) {
        let (lock, changed) = &*self.release;
        let mut released = lock.lock().expect("reauth release");
        *released = true;
        changed.notify_all();
    }
}

impl ReauthenticationProvider for BlockingReauthProvider {
    fn reauthenticate(&self, _deadline: Instant) -> ReauthProviderResult {
        {
            let (lock, changed) = &*self.entered;
            let mut entered = lock.lock().expect("reauth entered");
            *entered = true;
            changed.notify_all();
        }
        let (lock, changed) = &*self.release;
        let mut released = lock.lock().expect("reauth release");
        while !*released {
            released = changed.wait(released).expect("reauth release wait");
        }
        self.result.clone()
    }
}

fn assert_desktop_shutdown_during_reauth_wait(
    prefix: &str,
    result: ReauthProviderResult,
    request_total: Duration,
    release_before_eof: bool,
    stream: bool,
) {
    const OWNER: &str = "ffffffffffffffffffffffffffffffff";

    let temp = TempDir::new(prefix);
    let stub = ChatStub::start();
    stub.push(ChatAttempt::HttpStatus {
        status: 401,
        body: "{\"detail\":\"Not authenticated\"}".to_string(),
        retry_after: None,
    });
    stub.push(success_stream());
    let provider = Arc::new(BlockingReauthProvider::new(result));
    let capture_dir = temp.path().join("capture");
    let ledger = temp.path().join("usage.jsonl");
    let mut gateway = start_chat_gateway_with_reauth(
        &stub,
        &temp,
        false,
        Some(provider.clone()),
        |config| {
            config.role = Role::Local;
            config.desktop_instance = true;
            config.capture_dir = Some(capture_dir);
            config.usage_log = Some(ledger.clone());
            config.request_total = request_total;
            config.first_byte_timeout = Duration::from_secs(2);
            config.socket_silence_timeout = Duration::from_secs(2);
            config.retry_delay_base = Duration::ZERO;
            config.max_fast_retries = 1;
            config.max_slow_retries = 0;
            config.max_physical_attempts = 12;
        },
    );
    start_desktop_capture(&gateway, OWNER);

    let mut client = StreamingClient::send(gateway.addr, &request_with_stream(stream))
        .expect("chat request");
    assert!(
        provider.wait_entered(Duration::from_secs(2)),
        "the request entered the reauthentication wait"
    );
    gateway
        .server
        .state()
        .shutdown_request
        .store(true, Ordering::SeqCst);
    if release_before_eof {
        provider.release();
    }

    let (raw, eof) = client
        .read_to_eof(Duration::from_secs(2))
        .expect("read zero-byte shutdown close");
    if !release_before_eof {
        provider.release();
    }
    assert!(
        eof,
        "shutdown after auth wait must end the connection ({stream})"
    );
    assert!(
        raw.is_empty(),
        "unwritten shutdown must not write response bytes ({stream})"
    );

    let record = wait_interrupted_capture(&gateway, OWNER);
    assert!(record.response_truncated);
    assert_eq!(
        stub.attempts(),
        1,
        "shutdown after auth wait must not POST the retry ({stream})"
    );

    gateway.server.shutdown();
    let rows = wait_jsonl(&ledger, 1, Duration::from_secs(2));
    assert_eq!(
        rows.len(),
        1,
        "exactly one cancelled settlement ({stream})"
    );
    assert_eq!(rows[0]["status"], json!("cancelled"));
    assert!(!rows[0].to_string().contains("client_disconnected"));
    assert!(!rows[0].to_string().contains("stream_error"));
    assert!(!rows[0].to_string().contains("\"ok\""));
}

#[test]
fn desktop_shutdown_during_reauth_wait_closes_without_retry_and_interrupts_capture() {
    for stream in [true, false] {
        assert_desktop_shutdown_during_reauth_wait(
            "um-rust-chat-shutdown-reauth-restored-",
            ReauthProviderResult::Restored,
            Duration::from_secs(5),
            true,
            stream,
        );
    }
}

#[test]
fn desktop_shutdown_during_reauth_wait_final_results_close_without_bytes() {
    for (prefix, result) in [
        (
            "um-rust-chat-shutdown-reauth-failed-",
            ReauthProviderResult::Failed {
                reason: "fixture".to_string(),
            },
        ),
        (
            "um-rust-chat-shutdown-reauth-unavailable-",
            ReauthProviderResult::Unavailable {
                reason: "fixture".to_string(),
                retry_after: None,
            },
        ),
    ] {
        for stream in [true, false] {
            assert_desktop_shutdown_during_reauth_wait(
                prefix,
                result.clone(),
                Duration::from_secs(5),
                true,
                stream,
            );
        }
    }
}

#[test]
fn desktop_shutdown_during_reauth_wait_before_deadline_exceeded_closes_without_bytes() {
    for stream in [true, false] {
        assert_desktop_shutdown_during_reauth_wait(
            "um-rust-chat-shutdown-reauth-deadline-",
            ReauthProviderResult::Unavailable {
                reason: "late".to_string(),
                retry_after: None,
            },
            Duration::from_millis(500),
            false,
            stream,
        );
    }
}

#[test]
fn non_desktop_shutdown_before_first_send_closes_without_post() {
    let temp = TempDir::new("um-rust-chat-shutdown-non-desktop-");
    let stub = ChatStub::start();
    stub.push(success_stream());
    let ledger = temp.path().join("usage.jsonl");
    let mut gateway = start_chat_gateway_with_reauth(
        &stub,
        &temp,
        false,
        Some(Arc::new(support::UnavailableProvider)),
        |config| {
            config.role = Role::Cloud;
            config.usage_log = Some(ledger.clone());
            config.request_total = Duration::from_secs(5);
            config.first_byte_timeout = Duration::from_secs(2);
            config.socket_silence_timeout = Duration::from_secs(2);
            config.max_fast_retries = 1;
            config.max_slow_retries = 0;
        },
    );
    gateway
        .server
        .state()
        .shutdown_request
        .store(true, Ordering::SeqCst);

    let mut client = StreamingClient::send(gateway.addr, &request()).expect("stream request");
    let (raw, eof) = client
        .read_to_eof(Duration::from_secs(2))
        .expect("read zero-byte shutdown close");
    assert!(eof, "shutdown must end the connection");
    assert!(
        raw.is_empty(),
        "non-desktop shutdown before first send must not write response bytes"
    );
    assert_eq!(
        stub.attempts(),
        0,
        "shutdown before first send must not POST upstream"
    );
    gateway.server.shutdown();
    assert!(
        read_jsonl(&ledger).is_empty(),
        "unwritten shutdown must not record a usage settlement"
    );
}

#[test]
fn desktop_shutdown_during_transport_backoff_closes_without_retry_and_interrupts_capture() {
    const OWNER: &str = "11111111111111111111111111111111";

    for stream in [true, false] {
        let temp = TempDir::new(if stream {
            "um-rust-chat-shutdown-transport-stream-"
        } else {
            "um-rust-chat-shutdown-transport-json-"
        });
        let stub = ChatStub::start();
        stub.push(ChatAttempt::RawResponse {
            bytes: Vec::new(),
            hold: Duration::ZERO,
        });
        stub.push(if stream {
            success_stream()
        } else {
            non_stream_success()
        });
        let capture_dir = temp.path().join("capture");
        let ledger = temp.path().join("usage.jsonl");
        let mut gateway =
            start_desktop_capture_gateway(&stub, &temp, capture_dir, ledger.clone(), |config| {
                config.request_total = Duration::from_secs(5);
                config.first_byte_timeout = Duration::from_secs(2);
                config.socket_silence_timeout = Duration::from_secs(2);
                config.retry_delay_base = Duration::from_millis(500);
                config.slow_retry_threshold = Duration::from_secs(30);
                config.max_fast_retries = 1;
                config.max_slow_retries = 0;
                config.max_physical_attempts = 12;
            });
        start_desktop_capture(&gateway, OWNER);

        let mut client = StreamingClient::send(gateway.addr, &request_with_stream(stream))
            .expect("chat request");
        assert!(
            stub.wait_for_attempts(1, Duration::from_secs(2)),
            "the first upstream request was not sent"
        );
        gateway
            .server
            .state()
            .shutdown_request
            .store(true, Ordering::SeqCst);

        let (raw, eof) = client
            .read_to_eof(Duration::from_secs(2))
            .expect("read zero-byte shutdown close");
        assert!(eof, "shutdown must end the connection ({stream})");
        assert!(
            raw.is_empty(),
            "unwritten shutdown must not write response bytes ({stream})"
        );

        let record = wait_interrupted_capture(&gateway, OWNER);
        assert!(record.response_truncated);
        assert_eq!(
            stub.attempts(),
            1,
            "shutdown during transport backoff must not retry ({stream})"
        );

        gateway.server.shutdown();
        let rows = wait_jsonl(&ledger, 1, Duration::from_secs(2));
        assert_eq!(rows.len(), 1, "exactly one cancelled settlement ({stream})");
        assert_eq!(rows[0]["status"], json!("cancelled"));
        assert!(!rows[0].to_string().contains("client_disconnected"));
        assert!(!rows[0].to_string().contains("stream_error"));
        assert!(!rows[0].to_string().contains("\"ok\""));
    }
}

#[test]
fn desktop_shutdown_during_precommit_stream_backoff_closes_without_retry_and_interrupts_capture() {
    const OWNER: &str = "22222222222222222222222222222222";

    let temp = TempDir::new("um-rust-chat-shutdown-precommit-");
    let stub = ChatStub::start();
    let headers_written = ChatSignal::new();
    stub.push(ChatAttempt::SignaledSse {
        chunks: Vec::new(),
        signal: headers_written.clone(),
        hold: Duration::from_millis(100),
    });
    stub.push(success_stream());
    let capture_dir = temp.path().join("capture");
    let ledger = temp.path().join("usage.jsonl");
    let mut gateway =
        start_desktop_capture_gateway(&stub, &temp, capture_dir, ledger.clone(), |config| {
            config.request_total = Duration::from_secs(5);
            config.first_byte_timeout = Duration::from_secs(2);
            config.socket_silence_timeout = Duration::from_secs(2);
            config.retry_delay_base = Duration::from_millis(500);
            config.slow_retry_threshold = Duration::from_secs(30);
            config.max_fast_retries = 1;
            config.max_slow_retries = 0;
            config.max_physical_attempts = 12;
        });
    start_desktop_capture(&gateway, OWNER);

    let mut client = StreamingClient::send(gateway.addr, &request()).expect("stream request");
    assert!(
        headers_written.wait(Duration::from_secs(2)),
        "the first stream headers were not written"
    );
    gateway
        .server
        .state()
        .shutdown_request
        .store(true, Ordering::SeqCst);

    let (raw, eof) = client
        .read_to_eof(Duration::from_secs(2))
        .expect("read zero-byte shutdown close");
    assert!(eof, "shutdown must end the connection");
    assert!(
        raw.is_empty(),
        "unwritten shutdown must not write response bytes"
    );

    let record = wait_interrupted_capture(&gateway, OWNER);
    assert!(record.response_truncated);
    assert_eq!(
        stub.attempts(),
        1,
        "shutdown during precommit backoff must not retry"
    );

    gateway.server.shutdown();
    let rows = wait_jsonl(&ledger, 1, Duration::from_secs(2));
    assert_eq!(rows.len(), 1, "exactly one cancelled settlement");
    assert_eq!(rows[0]["status"], json!("cancelled"));
    assert!(!rows[0].to_string().contains("client_disconnected"));
    assert!(!rows[0].to_string().contains("stream_error"));
    assert!(!rows[0].to_string().contains("\"ok\""));
}

#[test]
fn desktop_shutdown_after_upstream_200_before_commit_closes_without_bytes() {
    const OWNER: &str = "33333333333333333333333333333333";

    let temp = TempDir::new("um-rust-chat-shutdown-head-wait-");
    let stub = ChatStub::start();
    let headers_written = ChatSignal::new();
    stub.push(ChatAttempt::SignaledHeadSse {
        chunks: vec![ChatChunk::after(
            Duration::from_millis(150),
            content_event(),
        )],
        signal: headers_written.clone(),
        hold: Duration::from_secs(1),
    });
    stub.push(success_stream());
    let capture_dir = temp.path().join("capture");
    let ledger = temp.path().join("usage.jsonl");
    let mut gateway =
        start_desktop_capture_gateway(&stub, &temp, capture_dir, ledger.clone(), |config| {
            config.request_total = Duration::from_secs(10);
            config.first_byte_timeout = Duration::from_secs(10);
            config.socket_silence_timeout = Duration::from_secs(10);
            config.retry_delay_base = Duration::ZERO;
            config.max_fast_retries = 1;
            config.max_slow_retries = 0;
            config.max_physical_attempts = 12;
        });
    start_desktop_capture(&gateway, OWNER);

    let mut client = StreamingClient::send(gateway.addr, &request()).expect("stream request");
    assert!(
        headers_written.wait(Duration::from_secs(2)),
        "the upstream 200 headers were not written"
    );
    gateway
        .server
        .state()
        .shutdown_request
        .store(true, Ordering::SeqCst);
    let started = Instant::now();

    let (raw, eof) = client
        .read_to_eof(Duration::from_secs(2))
        .expect("read zero-byte shutdown close");
    assert!(eof, "shutdown must end the connection before commit");
    assert!(
        raw.is_empty(),
        "shutdown before commit must not write a 200 or late stream data"
    );
    assert!(
        started.elapsed() < Duration::from_secs(1),
        "shutdown must not wait for the delayed first byte"
    );
    wait_until(Duration::from_secs(2), || stub.closed());
    assert_eq!(
        stub.attempts(),
        1,
        "shutdown before commit must not retry upstream"
    );

    let record = wait_interrupted_capture(&gateway, OWNER);
    assert!(record.response_truncated);

    gateway.server.shutdown();
    let rows = wait_jsonl(&ledger, 1, Duration::from_secs(2));
    assert_eq!(rows.len(), 1, "exactly one cancelled settlement");
    assert_eq!(rows[0]["status"], json!("cancelled"));
    assert!(!rows[0].to_string().contains("client_disconnected"));
    assert!(!rows[0].to_string().contains("stream_error"));
    assert!(!rows[0].to_string().contains("\"ok\""));
}

#[test]
fn desktop_shutdown_during_json_body_read_closes_without_bytes() {
    const OWNER: &str = "44444444444444444444444444444444";

    let temp = TempDir::new("um-rust-chat-shutdown-json-body-");
    let stub = ChatStub::start();
    let body = br#"{"id":"chatcmpl-fixture","object":"chat.completion","model":"fixture-model","choices":[{"index":0,"message":{"role":"assistant","content":"OK"},"finish_reason":"stop"}],"usage":{"prompt_tokens":5,"completion_tokens":1,"total_tokens":6}}"#;
    let mut raw = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\n\
         Content-Length: {}\r\nConnection: close\r\n\r\n",
        body.len() + 32
    )
    .into_bytes();
    raw.extend_from_slice(&body[..body.len() / 2]);
    let body_written = ChatSignal::new();
    stub.push(ChatAttempt::SignaledRawResponse {
        bytes: raw,
        signal: body_written.clone(),
        hold: Duration::from_secs(1),
    });
    stub.push(non_stream_success());
    let capture_dir = temp.path().join("capture");
    let ledger = temp.path().join("usage.jsonl");
    let mut gateway =
        start_desktop_capture_gateway(&stub, &temp, capture_dir, ledger.clone(), |config| {
            config.request_total = Duration::from_secs(10);
            config.first_byte_timeout = Duration::from_secs(10);
            config.socket_silence_timeout = Duration::from_secs(10);
            config.retry_delay_base = Duration::ZERO;
            config.max_fast_retries = 1;
            config.max_slow_retries = 0;
            config.max_physical_attempts = 12;
        });
    start_desktop_capture(&gateway, OWNER);

    let mut client =
        StreamingClient::send(gateway.addr, &request_with_stream(false)).expect("chat request");
    assert!(
        body_written.wait(Duration::from_secs(2)),
        "the partial JSON body was not written"
    );
    gateway
        .server
        .state()
        .shutdown_request
        .store(true, Ordering::SeqCst);

    let (raw, eof) = client
        .read_to_eof(Duration::from_secs(2))
        .expect("read zero-byte shutdown close");
    assert!(eof, "shutdown must end the connection");
    assert!(
        raw.is_empty(),
        "shutdown during JSON body read must not write a 502 or 200"
    );
    wait_until(Duration::from_secs(2), || stub.closed());
    assert_eq!(
        stub.attempts(),
        1,
        "shutdown during JSON body read must not retry upstream"
    );

    let record = wait_interrupted_capture(&gateway, OWNER);
    assert!(record.response_truncated);

    gateway.server.shutdown();
    let rows = wait_jsonl(&ledger, 1, Duration::from_secs(2));
    assert_eq!(rows.len(), 1, "exactly one cancelled settlement");
    assert_eq!(rows[0]["status"], json!("cancelled"));
    assert!(!rows[0].to_string().contains("client_disconnected"));
    assert!(!rows[0].to_string().contains("stream_error"));
    assert!(!rows[0].to_string().contains("\"ok\""));
}

#[test]
fn desktop_shutdown_while_waiting_for_capacity_closes_without_bytes() {
    use um_gateway::config::DesktopLimits;

    let temp = TempDir::new("um-rust-chat-shutdown-capacity-");
    let stub = ChatStub::start();
    let headers_written = ChatSignal::new();
    stub.push(ChatAttempt::SignaledHeadSse {
        chunks: Vec::new(),
        signal: headers_written.clone(),
        hold: Duration::from_secs(2),
    });
    stub.push(success_stream());
    let ledger = temp.path().join("usage.jsonl");
    let mut gateway = start_desktop_capture_gateway(
        &stub,
        &temp,
        temp.path().join("capture"),
        ledger.clone(),
        |config| {
            config.desktop_limits = Some(DesktopLimits {
                concurrency: 1,
                queue: 1,
                first: 2,
                silence: 2,
                total: 10,
            });
            config.max_fast_retries = 1;
            config.max_slow_retries = 0;
        },
    );

    let mut first = StreamingClient::send(gateway.addr, &request()).expect("first chat request");
    assert!(
        headers_written.wait(Duration::from_secs(2)),
        "the first request did not acquire the only capacity slot"
    );
    let mut queued =
        StreamingClient::send(gateway.addr, &request()).expect("queued chat request");
    wait_until(Duration::from_secs(2), || {
        let health = support::client_request(
            gateway.addr,
            &ClientRequest::get("/health"),
        )
        .expect("health")
        .json();
        health["activity"]["queued"].as_u64().unwrap_or(0) >= 1
    });
    gateway
        .server
        .state()
        .shutdown_request
        .store(true, Ordering::SeqCst);

    let (queued_raw, queued_eof) = queued
        .read_to_eof(Duration::from_secs(2))
        .expect("read queued zero-byte shutdown close");
    assert!(queued_eof, "queued shutdown must end the connection");
    assert!(
        queued_raw.is_empty(),
        "queued Chat shutdown must not write a 499 or other response"
    );
    let (first_raw, first_eof) = first
        .read_to_eof(Duration::from_secs(2))
        .expect("read active zero-byte shutdown close");
    assert!(first_eof, "active shutdown must end the connection");
    assert!(
        first_raw.is_empty(),
        "active Chat shutdown before commit must not write bytes"
    );
    assert_eq!(
        stub.attempts(),
        1,
        "the queued request must not reach upstream"
    );
    wait_until(Duration::from_secs(2), || {
        let health = support::client_request(
            gateway.addr,
            &ClientRequest::get("/health"),
        )
        .expect("health")
        .json();
        health["activity"]["in_flight"].as_u64().unwrap_or(1) == 0
    });

    gateway.server.shutdown();
    let rows = wait_jsonl(&ledger, 1, Duration::from_secs(2));
    assert_eq!(rows.len(), 1, "only the admitted request was tracked");
    assert_eq!(rows[0]["status"], json!("cancelled"));
}
