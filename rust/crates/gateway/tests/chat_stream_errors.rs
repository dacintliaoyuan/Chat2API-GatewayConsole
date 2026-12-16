//! S1b acceptance 3: pre-commit failures answer 502; post-commit failures
//! write exactly one in-band `error` event and end the stream.
//!
//! Python behavior: `Handler._chat` maps a zero-data failure to HTTP 502
//! (`chat2api/chat2api.py:9646-9660`) and a committed failure to
//! `_stream_error_event` (`chat2api/chat2api.py:9680-9690`). A partial
//! completion is never reported as a success.

mod support;

use std::fs;
use std::sync::atomic::Ordering;
use std::time::Duration;

use serde_json::{json, Value};

use support::{
    assert_upstream_usage, parse_raw_response, read_jsonl, sse_payloads, start_chat_gateway,
    start_desktop_capture, start_desktop_capture_gateway, wait_capture_record, wait_jsonl,
    wait_until, ChatAttempt, ChatChunk, ChatSignal, ChatStub, ClientRequest, StreamingClient,
    TempDir, SHARE_SECRET,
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
    b"data: {\"choices\":[{\"delta\":{\"content\":\"partial\"},\"finish_reason\":null}]}\n\n"
        .to_vec()
}

fn usage_content_event() -> Vec<u8> {
    b"data: {\"choices\":[{\"delta\":{\"content\":\"partial\"},\"finish_reason\":null}],\"usage\":{\"prompt_tokens\":11,\"completion_tokens\":7,\"total_tokens\":18}}\n\n"
        .to_vec()
}

fn finish_event() -> Vec<u8> {
    b"data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n".to_vec()
}

fn done_event() -> Vec<u8> {
    b"data: [DONE]\n\n".to_vec()
}

fn explicit_error_event() -> Vec<u8> {
    b"data: {\"error\":{\"message\":\"upstream boom\"}}\n\n".to_vec()
}

fn gateway(stub: &ChatStub, temp: &TempDir, retries: u32) -> support::Gateway {
    start_chat_gateway(stub, temp, true, |config| {
        config.first_byte_timeout = Duration::from_secs(2);
        config.socket_silence_timeout = Duration::from_secs(2);
        config.request_total = Duration::from_secs(5);
        config.max_fast_retries = retries;
        config.max_slow_retries = 0;
        config.retry_delay_base = Duration::ZERO;
    })
}

fn in_band_error(body: &[u8]) -> Value {
    sse_payloads(body)
        .into_iter()
        .find(|payload| payload.get("error").is_some())
        .expect("one in-band error event")
}

#[test]
fn a_zero_data_eof_before_the_200_is_502() {
    let temp = TempDir::new("um-rust-chat-errors-");
    let stub = ChatStub::start();
    stub.push(ChatAttempt::Sse {
        chunks: vec![ChatChunk::now(metadata_event())],
        hold: Duration::ZERO,
    });
    let gateway = gateway(&stub, &temp, 0);
    let response = support::client_request(gateway.addr, &request()).expect("pre-commit EOF");
    assert_eq!(response.status, 502);
    let body = response.json();
    assert_eq!(body["error"]["type"], json!("upstream_error"));
    assert_eq!(
        body["error"]["detail"]["reason"],
        json!("upstream_eof_without_done")
    );
    assert_eq!(
        body["error"]["message"],
        json!("Upstream closed the stream before the completion finished (no [DONE] received).")
    );
}

#[test]
fn an_explicit_error_event_before_the_200_is_502() {
    let temp = TempDir::new("um-rust-chat-errors-");
    let stub = ChatStub::start();
    stub.push(ChatAttempt::Sse {
        chunks: vec![
            ChatChunk::now(explicit_error_event()),
            ChatChunk::now(done_event()),
        ],
        hold: Duration::ZERO,
    });
    let gateway = gateway(&stub, &temp, 0);
    let response = support::client_request(gateway.addr, &request()).expect("pre-commit error");
    assert_eq!(response.status, 502);
    let body = response.json();
    assert_eq!(body["error"]["type"], json!("upstream_error"));
    assert_eq!(
        body["error"]["detail"]["reason"],
        json!("upstream_stream_error")
    );
    assert_eq!(
        body["error"]["detail"]["upstream_message"],
        json!("upstream boom")
    );
}

#[test]
fn shutdown_before_an_unobserved_sse_error_closes_without_bytes_or_settlement() {
    let temp = TempDir::new("um-rust-chat-errors-shutdown-");
    let stub = ChatStub::start();
    let headers_written = ChatSignal::new();
    let release = ChatSignal::new();
    stub.push(ChatAttempt::SignaledHeadSseGate {
        chunks: vec![ChatChunk::now(explicit_error_event())],
        headers_written: headers_written.clone(),
        release: release.clone(),
        hold: Duration::from_secs(2),
    });
    let ledger = temp.path().join("usage.jsonl");
    let mut gateway = start_chat_gateway(&stub, &temp, true, |config| {
        config.usage_log = Some(ledger.clone());
        config.first_byte_timeout = Duration::from_secs(2);
        config.socket_silence_timeout = Duration::from_secs(2);
        config.request_total = Duration::from_secs(5);
        config.max_fast_retries = 0;
        config.max_slow_retries = 0;
    });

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

    let (raw, eof) = client
        .read_to_eof(Duration::from_secs(2))
        .expect("read zero-byte shutdown close");
    release.signal();
    assert!(eof, "shutdown must close before the unobserved error event");
    assert!(
        raw.is_empty(),
        "unobserved queued SSE error must not write a 502 or stream error"
    );
    wait_until(Duration::from_secs(2), || stub.closed());
    assert_eq!(stub.attempts(), 1, "shutdown must not retry upstream");

    gateway.server.shutdown();
    assert!(
        read_jsonl(&ledger).is_empty(),
        "unwritten shutdown must not record a settlement"
    );
}

#[test]
fn a_post_commit_eof_writes_one_in_band_error_and_no_done() {
    let temp = TempDir::new("um-rust-chat-errors-");
    let stub = ChatStub::start();
    let content = content_event();
    stub.push(ChatAttempt::Sse {
        chunks: vec![ChatChunk::now(content.clone())],
        hold: Duration::ZERO,
    });
    let gateway = gateway(&stub, &temp, 0);
    let mut client = StreamingClient::send(gateway.addr, &request()).expect("stream request");
    let raw = client
        .read_all(Duration::from_secs(5))
        .expect("read stream");
    let (status, headers, body) = parse_raw_response(&raw);
    assert_eq!(status, 200);
    assert!(body.starts_with(&content), "content was forwarded");
    assert!(
        !body.windows(12).any(|window| window == b"data: [DONE]"),
        "a failed stream must not forward [DONE]"
    );
    let error = in_band_error(&body);
    assert_eq!(error["error"]["type"], json!("upstream_error"));
    assert_eq!(error["error"]["code"], json!("upstream_eof_without_done"));
    assert_eq!(
        error["error"]["detail"]["reason"],
        json!("upstream_eof_without_done")
    );
    let header_id = headers
        .iter()
        .find(|(key, _)| key.eq_ignore_ascii_case("x-request-id"))
        .map(|(_, value)| value.as_str())
        .expect("X-Request-Id header");
    assert_eq!(error["error"]["detail"]["request_id"], json!(header_id));
}

#[test]
fn a_delivered_post_commit_error_preserves_upstream_usage_and_truncated_capture() {
    const OWNER: &str = "dddddddddddddddddddddddddddddddd";

    let temp = TempDir::new("um-rust-chat-errors-capture-");
    let stub = ChatStub::start();
    let content = usage_content_event();
    stub.push(ChatAttempt::Sse {
        chunks: vec![ChatChunk::now(content.clone())],
        hold: Duration::ZERO,
    });
    let capture_dir = temp.path().join("capture");
    let ledger = temp.path().join("usage.jsonl");
    let service_log = temp.path().join("service.log");
    let gateway =
        start_desktop_capture_gateway(&stub, &temp, capture_dir, ledger.clone(), |config| {
            config.first_byte_timeout = Duration::from_secs(2);
            config.socket_silence_timeout = Duration::from_secs(2);
            config.request_total = Duration::from_secs(5);
            config.max_fast_retries = 0;
            config.max_slow_retries = 0;
            config.service_log = Some(service_log.clone());
        });
    start_desktop_capture(&gateway, OWNER);

    let mut client = StreamingClient::send(gateway.addr, &request()).expect("stream request");
    let (raw, eof) = client
        .read_to_eof(Duration::from_secs(5))
        .expect("gateway closes after the delivered error event");
    assert!(eof, "gateway did not close after the delivered error event");
    let (status, headers, body) = parse_raw_response(&raw);
    assert_eq!(status, 200);
    assert!(body.starts_with(&content), "content was forwarded");
    assert_eq!(
        sse_payloads(&body)
            .into_iter()
            .filter(|payload| payload.get("error").is_some())
            .count(),
        1,
        "the delivered stream has exactly one error event"
    );
    assert!(
        body.windows(b"upstream_eof_without_done".len())
            .any(|window| window == b"upstream_eof_without_done"),
        "the delivered error event names the upstream failure"
    );
    assert!(
        !body.windows(12).any(|window| window == b"data: [DONE]"),
        "a failed stream must not forward [DONE]"
    );

    let rows = wait_jsonl(&ledger, 1, Duration::from_secs(2));
    assert_eq!(rows.len(), 1, "exactly one upstream settlement");
    assert_eq!(rows[0]["status"], json!("upstream_eof_without_done"));
    assert_upstream_usage(&rows[0], 11, 7);
    assert!(
        !rows[0].to_string().contains("client_disconnected"),
        "successful error delivery must not overwrite the upstream outcome"
    );
    assert_eq!(read_jsonl(&ledger).len(), 1);

    let record = wait_capture_record(&gateway, OWNER);
    assert_eq!(record.state, "truncated");
    assert!(record.response_truncated);
    assert!(
        record.response_body.contains("partial"),
        "the capture keeps the upstream content it observed"
    );

    let request_id = headers
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case("x-request-id"))
        .map(|(_, value)| value.as_str())
        .expect("gateway request ID");
    let summaries = fs::read_to_string(&service_log)
        .expect("service log")
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).expect("JSON service event"))
        .filter(|row| row["event"] == "request_summary")
        .collect::<Vec<_>>();
    assert_eq!(summaries.len(), 1, "exactly one final-failure summary");
    assert_eq!(summaries[0]["request_id"], request_id);
    assert_eq!(summaries[0]["final"], "stream_error");
}

#[test]
fn a_post_commit_eof_logs_the_http_body_boundary_without_changing_the_client_error() {
    let upstream_id = "0427db96-4aac-407f-83f0-e575e496c116";
    let mut payload = content_event();
    payload.extend(content_event());
    payload.extend(finish_event());
    let mut truncated_chunked = format!("{:X}\r\n", payload.len()).into_bytes();
    truncated_chunked.extend_from_slice(&payload);
    truncated_chunked.extend_from_slice(b"\r\n");
    let mut complete_chunked = truncated_chunked.clone();
    complete_chunked.extend_from_slice(b"0\r\n\r\n");

    for (framing, bytes, expected, transport) in [
        (
            format!("Content-Length: {}\r\n", payload.len()),
            payload.clone(),
            "complete",
            "unknown",
        ),
        (
            format!("Content-Length: {}\r\n", payload.len() + 64),
            payload.clone(),
            "truncated",
            "tcp_eof",
        ),
        (String::new(), payload, "unknown", "tcp_eof"),
        (
            "Transfer-Encoding: chunked\r\n".to_string(),
            truncated_chunked,
            "truncated",
            "tcp_eof",
        ),
        (
            "Transfer-Encoding: chunked\r\n".to_string(),
            complete_chunked,
            "complete",
            "unknown",
        ),
    ] {
        let temp = TempDir::new("um-rust-chat-termination-");
        let log = temp.path().join("service.log");
        let stub = ChatStub::start();
        let mut response = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\
             X-Request-Id: {upstream_id}\r\n{framing}Connection: close\r\n\r\n"
        )
        .into_bytes();
        response.extend(bytes);
        stub.push(ChatAttempt::RawResponse {
            bytes: response,
            hold: Duration::ZERO,
        });
        let gateway = start_chat_gateway(&stub, &temp, false, |config| {
            config.role = um_gateway::config::Role::Local;
            config.service_log = Some(log.clone());
        });
        let mut client = StreamingClient::send(gateway.addr, &request()).expect("stream request");
        let raw = client.read_all(Duration::from_secs(5)).expect("read response");
        let (status, headers, body) = parse_raw_response(&raw);
        assert_eq!(status, 200);
        assert_eq!(
            in_band_error(&body)["error"]["code"],
            "upstream_eof_without_done"
        );
        assert_eq!(stub.seen().len(), 1);
        let request_id = headers
            .iter()
            .find(|(name, _)| name.eq_ignore_ascii_case("x-request-id"))
            .expect("gateway request ID")
            .1
            .as_str();
        let row: Value = fs::read_to_string(&log).expect("service log")
            .lines()
            .filter_map(|line| serde_json::from_str::<Value>(line).ok())
            .find(|row| row["event"] == "upstream_chat_stream_end")
            .expect("stream evidence");
        assert_eq!(row["request_id"], request_id);
        assert_eq!(row["upstream_request_id"], upstream_id);
        assert_eq!(row["http_body"], expected, "{framing}");
        assert_eq!(row["transport_end"], transport, "{framing}");
        assert_eq!(row["finish_reason_seen"], true);
        assert_eq!(row["done_seen"], false);
        let first = row["first_output_ms"].as_u64().expect("first output timing");
        assert!(row["last_output_ms"].as_u64().expect("last output timing") >= first);
        assert!(!row.to_string().contains("partial"));
    }
}

#[test]
fn a_post_commit_explicit_error_keeps_its_sanitized_message() {
    let temp = TempDir::new("um-rust-chat-errors-");
    let stub = ChatStub::start();
    stub.push(ChatAttempt::Sse {
        chunks: vec![
            ChatChunk::now(content_event()),
            ChatChunk::now(explicit_error_event()),
            ChatChunk::now(done_event()),
        ],
        hold: Duration::ZERO,
    });
    let gateway = gateway(&stub, &temp, 0);
    let mut client = StreamingClient::send(gateway.addr, &request()).expect("stream request");
    let raw = client
        .read_all(Duration::from_secs(5))
        .expect("read stream");
    let (status, headers, body) = parse_raw_response(&raw);
    assert_eq!(status, 200);
    let error = in_band_error(&body);
    assert_eq!(error["error"]["type"], json!("upstream_error"));
    assert_eq!(error["error"]["code"], json!("upstream_stream_error"));
    assert_eq!(error["error"]["param"], Value::Null);
    assert_eq!(
        error["error"]["detail"]["upstream_message"],
        json!("upstream boom")
    );
    assert!(
        !body.windows(12).any(|window| window == b"data: [DONE]"),
        "an in-band error must not be followed by [DONE]"
    );
    let header_id = headers
        .iter()
        .find(|(key, _)| key.eq_ignore_ascii_case("x-request-id"))
        .map(|(_, value)| value.as_str())
        .expect("X-Request-Id header");
    assert_eq!(error["error"]["detail"]["request_id"], json!(header_id));
    assert_eq!(
        sse_payloads(&body)
            .into_iter()
            .filter(|payload| payload.get("error").is_some())
            .count(),
        1,
        "exactly one in-band error event"
    );
}

#[test]
fn a_done_without_finish_reason_is_an_incomplete_stream() {
    let temp = TempDir::new("um-rust-chat-errors-");
    let stub = ChatStub::start();
    let content = content_event();
    stub.push(ChatAttempt::Sse {
        chunks: vec![
            ChatChunk::now(content.clone()),
            ChatChunk::now(done_event()),
        ],
        hold: Duration::ZERO,
    });
    let gateway = gateway(&stub, &temp, 0);
    let mut client = StreamingClient::send(gateway.addr, &request()).expect("stream request");
    let raw = client
        .read_all(Duration::from_secs(5))
        .expect("read stream");
    let (status, _, body) = parse_raw_response(&raw);
    assert_eq!(status, 200);
    assert!(body.starts_with(&content));
    assert!(!body.windows(12).any(|window| window == b"data: [DONE]"));
    let error = in_band_error(&body);
    assert_eq!(
        error["error"]["code"],
        json!("upstream_missing_finish_reason")
    );
}

#[test]
fn an_empty_finish_reason_is_not_a_finish_reason() {
    let temp = TempDir::new("um-rust-chat-errors-");
    let stub = ChatStub::start();
    let content = content_event();
    stub.push(ChatAttempt::Sse {
        chunks: vec![
            ChatChunk::now(content.clone()),
            ChatChunk::now(
                b"data: {\"choices\":[{\"delta\":{\"content\":\"oops\"},\"finish_reason\":\"\"}]}

"
                .to_vec(),
            ),
            ChatChunk::now(done_event()),
        ],
        hold: Duration::ZERO,
    });
    let gateway = gateway(&stub, &temp, 0);
    let mut client = StreamingClient::send(gateway.addr, &request()).expect("stream request");
    let raw = client
        .read_all(Duration::from_secs(5))
        .expect("read stream");
    let (status, _, body) = parse_raw_response(&raw);
    assert_eq!(status, 200);
    let error = in_band_error(&body);
    assert_eq!(
        error["error"]["code"],
        json!("upstream_missing_finish_reason")
    );
}

#[test]
fn a_successful_stream_never_writes_an_error_event() {
    let temp = TempDir::new("um-rust-chat-errors-");
    let log = temp.path().join("service.log");
    let stub = ChatStub::start();
    let content = content_event();
    stub.push(ChatAttempt::Sse {
        chunks: vec![
            ChatChunk::now(content.clone()),
            ChatChunk::now(finish_event()),
            ChatChunk::now(done_event()),
        ],
        hold: Duration::ZERO,
    });
    let gateway = start_chat_gateway(&stub, &temp, false, |config| {
        config.role = um_gateway::config::Role::Local;
        config.service_log = Some(log.clone());
    });
    let mut client = StreamingClient::send(gateway.addr, &request()).expect("stream request");
    let raw = client
        .read_all(Duration::from_secs(5))
        .expect("read stream");
    let (status, headers, body) = parse_raw_response(&raw);
    assert_eq!(status, 200);
    assert!(!sse_payloads(&body)
        .iter()
        .any(|payload| payload.get("error").is_some()));
    let request_id = &headers
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case("x-request-id"))
        .expect("gateway request ID")
        .1;
    let row: Value = fs::read_to_string(&log)
        .expect("service log")
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).expect("JSON service event"))
        .find(|row| row["event"] == "upstream_chat_stream_end")
        .expect("stream evidence");
    assert_eq!(row["request_id"], request_id.as_str());
    assert_eq!(row["attempt"], 1);
    assert_eq!(row["outcome"], "ok");
    assert_eq!(row["upstream_protocol"], "chat");
    assert_eq!(row["finish_reason_seen"], true);
    assert_eq!(row["done_seen"], true);
    assert!(row["first_output_ms"].is_u64());
    assert_eq!(row["first_output_ms"], row["last_output_ms"]);
}
