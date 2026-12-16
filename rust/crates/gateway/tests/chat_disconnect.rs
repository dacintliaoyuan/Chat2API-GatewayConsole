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

use std::time::{Duration, Instant};

use serde_json::json;
use um_gateway::Role;

use support::{
    parse_raw_response, read_jsonl, sse_payloads, start_chat_gateway, wait_jsonl, wait_until,
    ChatAttempt, ChatChunk, ChatSignal, ChatStub, ClientRequest, StreamingClient, TempDir,
    CONTROL_TOKEN, SECOND_SECRET, SHARE_SECRET,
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

fn wait_capture_record(
    gateway: &support::Gateway,
    owner: &str,
) -> um_gateway::capture::CaptureRecord {
    let store = gateway
        .server
        .state()
        .capture
        .as_ref()
        .expect("capture store")
        .clone();
    let mut record_id = None;
    wait_until(Duration::from_secs(2), || {
        let status = support::client_request(
            gateway.addr,
            &ClientRequest::get("/admin/desktop/capture")
                .header("X-Admin-Control", CONTROL_TOKEN)
                .header("X-Desktop-Capture-Instance", owner),
        )
        .expect("capture status")
        .json();
        record_id = status["records"]
            .as_array()
            .and_then(|records| records.first())
            .and_then(|record| record["id"].as_str())
            .map(str::to_string);
        record_id.is_some()
    });
    let record_id = record_id.expect("capture record id");
    wait_until(Duration::from_secs(2), || {
        store
            .read(owner, &record_id, um_gateway::capture::now_ms())
            .is_ok_and(|record| record.finished_at_ms.is_some())
    });
    store
        .read(owner, &record_id, um_gateway::capture::now_ms())
        .expect("capture record")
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
    let gateway = start_chat_gateway(&stub, &temp, true, |config| {
        config.usage_log = Some(ledger.clone());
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
    let gateway = start_chat_gateway(&stub, &temp, false, |config| {
        config.role = Role::Local;
        config.desktop_instance = true;
        config.usage_log = Some(ledger.clone());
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
    let gateway = start_chat_gateway(&stub, &temp, false, |config| {
        config.role = Role::Local;
        config.desktop_instance = true;
        config.capture_dir = Some(capture_dir);
        config.usage_log = Some(ledger.clone());
        config.request_total = Duration::from_secs(5);
        config.first_byte_timeout = Duration::from_secs(2);
        config.socket_silence_timeout = Duration::from_secs(2);
        config.retry_delay_base = Duration::from_millis(500);
        config.slow_retry_threshold = Duration::from_secs(30);
        config.max_fast_retries = 1;
        config.max_slow_retries = 0;
        config.max_physical_attempts = 12;
    });
    let started = support::client_request(
        gateway.addr,
        &ClientRequest::post(
            "/admin/desktop/capture/start",
            &json!({"minutes": 5}).to_string(),
        )
        .header("X-Admin-Control", CONTROL_TOKEN)
        .header("X-Desktop-Capture-Instance", OWNER)
        .header("Content-Type", "application/json"),
    )
    .expect("capture start");
    assert_eq!(started.status, 200);

    let client = StreamingClient::send(gateway.addr, &request()).expect("stream request");
    assert!(
        first_response.wait(Duration::from_secs(2)),
        "the first 502 response was not written"
    );
    drop(client);

    let rows = wait_jsonl(&ledger, 1, Duration::from_secs(3));
    assert_eq!(rows.len(), 1, "exactly one ledger row");
    assert_eq!(rows[0]["status"], json!("client_disconnected"));
    let record = wait_capture_record(&gateway, OWNER);
    assert_eq!(record.state, "interrupted");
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
    let gateway = start_chat_gateway(&stub, &temp, false, |config| {
        config.role = Role::Local;
        config.desktop_instance = true;
        config.capture_dir = Some(capture_dir);
        config.usage_log = Some(ledger.clone());
    });
    let started = support::client_request(
        gateway.addr,
        &ClientRequest::post(
            "/admin/desktop/capture/start",
            &json!({"minutes": 5}).to_string(),
        )
        .header("X-Admin-Control", CONTROL_TOKEN)
        .header("X-Desktop-Capture-Instance", OWNER)
        .header("Content-Type", "application/json"),
    )
    .expect("capture start");
    assert_eq!(started.status, 200);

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
    let gateway = start_chat_gateway(&stub, &temp, true, |config| {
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
    let gateway = start_chat_gateway(&stub, &temp, false, |config| {
        config.role = Role::Local;
        config.desktop_instance = true;
        config.usage_log = Some(ledger.clone());
        config.request_total = Duration::from_secs(5);
        config.first_byte_timeout = Duration::from_secs(2);
        config.socket_silence_timeout = Duration::from_secs(2);
        config.retry_delay_base = Duration::ZERO;
        config.slow_retry_threshold = Duration::from_secs(30);
        config.max_fast_retries = 1;
        config.max_slow_retries = 0;
        config.max_physical_attempts = 12;
    });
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
    let gateway = start_chat_gateway(&stub, &temp, true, |config| {
        config.usage_log = Some(ledger.clone());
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
    drop(client);

    wait_until(Duration::from_secs(2), || stub.closed());
    let rows = wait_jsonl(&ledger, 1, Duration::from_secs(2));
    assert_eq!(rows.len(), 1, "exactly one ledger row");
    assert_eq!(rows[0]["status"], json!("client_disconnected"));
    assert_eq!(rows[0]["stream"], json!(true));
    assert_eq!(rows[0]["protocol"], json!("chat"));
    assert_eq!(rows[0]["attribution"], json!("verified"));
    assert_eq!(rows[0]["key_id"], json!("friend"));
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
}

#[test]
fn a_silent_desktop_disconnect_interrupts_capture_and_wakes_the_reader() {
    const OWNER: &str = "cccccccccccccccccccccccccccccccc";

    let temp = TempDir::new("um-rust-chat-silent-disconnect-");
    let stub = ChatStub::start();
    stub.push(ChatAttempt::Sse {
        chunks: vec![ChatChunk::now(
            b"data: {\"choices\":[{\"delta\":{\"content\":\"OK\"},\"finish_reason\":null}],\"usage\":{\"prompt_tokens\":11,\"completion_tokens\":7,\"total_tokens\":18}}\n\n"
                .to_vec(),
        )],
        hold: Duration::from_secs(10),
    });
    let capture_dir = temp.path().join("capture");
    let ledger = temp.path().join("usage.jsonl");
    let gateway = start_chat_gateway(&stub, &temp, false, |config| {
        config.role = Role::Local;
        config.desktop_instance = true;
        config.capture_dir = Some(capture_dir);
        config.usage_log = Some(ledger.clone());
        config.request_total = Duration::from_secs(30);
        config.first_byte_timeout = Duration::from_secs(2);
        config.socket_silence_timeout = Duration::from_secs(10);
        config.max_fast_retries = 0;
        config.max_slow_retries = 0;
    });
    let started = support::client_request(
        gateway.addr,
        &ClientRequest::post(
            "/admin/desktop/capture/start",
            &json!({"minutes": 5}).to_string(),
        )
        .header("X-Admin-Control", CONTROL_TOKEN)
        .header("X-Desktop-Capture-Instance", OWNER)
        .header("Content-Type", "application/json"),
    )
    .expect("capture start");
    assert_eq!(started.status, 200);

    let mut client = StreamingClient::send(gateway.addr, &request()).expect("stream request");
    client
        .read_until(b"\"content\":\"OK\"", Duration::from_secs(2))
        .expect("first content");
    let disconnected_at = Instant::now();
    drop(client);

    let record = wait_capture_record(&gateway, OWNER);
    assert!(
        disconnected_at.elapsed() < Duration::from_secs(2),
        "the silent upstream must finish well before its 10 second silence timeout"
    );
    assert_eq!(record.state, "interrupted");
    wait_until(Duration::from_secs(2), || stub.closed());
    assert_eq!(stub.attempts(), 1, "a disconnect does not retry");

    let rows = wait_jsonl(&ledger, 1, Duration::from_secs(2));
    assert_eq!(rows.len(), 1, "exactly one logical settlement");
    assert_eq!(rows[0]["status"], json!("client_disconnected"));
    assert_eq!(rows[0]["protocol"], json!("chat"));
    assert_eq!(rows[0]["output_tokens"], json!(7));
    assert_eq!(read_jsonl(&ledger).len(), 1);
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
    let gateway = start_chat_gateway(&stub, &temp, true, |config| {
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
    let ledger = temp.path().join("usage.jsonl");
    let gateway = start_chat_gateway(&stub, &temp, true, |config| {
        config.usage_log = Some(ledger.clone());
        config.request_total = Duration::from_secs(5);
        config.first_byte_timeout = Duration::from_secs(2);
        config.socket_silence_timeout = Duration::from_millis(300);
        config.max_fast_retries = 0;
        config.max_slow_retries = 0;
    });
    let mut client = StreamingClient::send(gateway.addr, &request()).expect("stream request");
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
    assert_eq!(rows[0]["estimated"], json!(true));
    assert_eq!(read_jsonl(&ledger).len(), 1);
    wait_until(Duration::from_secs(2), || stub.closed());
}
