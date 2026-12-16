//! A client disconnect must wake a stream reader blocked on a silent upstream.
//!
//! The upstream remains connected well past the observation window. These tests
//! exercise the public Chat, Messages, Responses and Responses aggregate routes.

mod support;

use std::thread;
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use support::{
    assert_estimated_usage, assert_upstream_usage, client_request, parse_raw_response,
    read_jsonl, start_desktop_capture, start_desktop_capture_gateway,
    start_stream_gateway, wait_interrupted_capture, wait_jsonl, wait_until, ChatAttempt,
    ChatChunk, ChatSignal, ChatStub, ClientRequest, StreamingClient, TempDir, SHARE_SECRET,
};

const OWNER: &str = "dddddddddddddddddddddddddddddddd";

#[derive(Clone, Copy)]
enum Protocol {
    Chat,
    Messages,
    Responses,
}

#[derive(Clone, Copy)]
enum AggregateUsage {
    Estimated,
    Upstream,
}

#[derive(Clone, Copy)]
enum ClientClose {
    Drop,
    UnreadHalfClose,
}

impl Protocol {
    fn name(self) -> &'static str {
        match self {
            Self::Chat => "chat",
            Self::Messages => "messages",
            Self::Responses => "responses",
        }
    }

    fn request(self) -> ClientRequest {
        match self {
            Self::Chat => chat_request(),
            Self::Messages => messages_request(),
            Self::Responses => responses_request(),
        }
    }

    fn complete_chunks(self) -> Vec<ChatChunk> {
        match self {
            Self::Chat => vec![
                ChatChunk::now(
                    b"data: {\"choices\":[{\"delta\":{\"content\":\"A\"},\"finish_reason\":null}]}\n\n"
                        .to_vec(),
                ),
                ChatChunk::after(
                    Duration::from_secs(1),
                    b"data: {\"choices\":[{\"delta\":{\"content\":\"B\"},\"finish_reason\":\"stop\"}],\"usage\":{\"prompt_tokens\":11,\"completion_tokens\":7,\"total_tokens\":18}}\n\ndata: [DONE]\n\n"
                        .to_vec(),
                ),
            ],
            Self::Messages => vec![
                ChatChunk::now(anthropic_event(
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
                            "usage": {"input_tokens": 7, "output_tokens": 0},
                        },
                    }),
                )),
                ChatChunk::now(anthropic_event(
                    "content_block_start",
                    json!({
                        "type": "content_block_start",
                        "index": 0,
                        "content_block": {"type": "text", "text": ""},
                    }),
                )),
                ChatChunk::now(anthropic_event(
                    "content_block_delta",
                    json!({
                        "type": "content_block_delta",
                        "index": 0,
                        "delta": {"type": "text_delta", "text": "A"},
                    }),
                )),
                ChatChunk::after(
                    Duration::from_secs(1),
                    [
                        anthropic_event(
                            "content_block_delta",
                            json!({
                                "type": "content_block_delta",
                                "index": 0,
                                "delta": {"type": "text_delta", "text": "B"},
                            }),
                        ),
                        anthropic_event(
                            "message_delta",
                            json!({
                                "type": "message_delta",
                                "delta": {"stop_reason": "end_turn", "stop_sequence": null},
                                "usage": {"output_tokens": 9},
                            }),
                        ),
                        anthropic_event("message_stop", json!({"type": "message_stop"})),
                    ]
                    .concat(),
                ),
            ],
            Self::Responses => vec![
                ChatChunk::now(
                    b"data: {\"choices\":[{\"delta\":{\"content\":\"A\"},\"finish_reason\":null}]}\n\n"
                        .to_vec(),
                ),
                ChatChunk::after(
                    Duration::from_secs(1),
                    b"data: {\"choices\":[{\"delta\":{\"content\":\"B\"},\"finish_reason\":\"stop\"}],\"usage\":{\"prompt_tokens\":11,\"completion_tokens\":7,\"total_tokens\":18}}\n\ndata: [DONE]\n\n"
                        .to_vec(),
                ),
            ],
        }
    }

    fn assert_complete(self, body: &[u8]) {
        let text = String::from_utf8_lossy(body);
        assert!(text.contains("\"A\""), "{text}");
        assert!(text.contains("\"B\""), "{text}");
        match self {
            Self::Chat => assert!(text.contains("data: [DONE]"), "{text}"),
            Self::Messages => assert!(text.contains("event: message_stop"), "{text}"),
            Self::Responses => assert!(text.contains("event: response.completed"), "{text}"),
        }
    }
}

fn chat_request() -> ClientRequest {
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

fn messages_request() -> ClientRequest {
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

fn anthropic_event(name: &str, data: Value) -> Vec<u8> {
    format!(
        "event: {name}\ndata: {}\n\n",
        serde_json::to_string(&data).unwrap()
    )
    .into_bytes()
}

fn messages_before_silence() -> Vec<ChatChunk> {
    vec![
        ChatChunk::now(anthropic_event(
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
                    },
                },
            }),
        )),
        ChatChunk::now(anthropic_event(
            "content_block_start",
            json!({
                "type": "content_block_start",
                "index": 0,
                "content_block": {"type": "text", "text": ""},
            }),
        )),
        ChatChunk::now(anthropic_event(
            "content_block_delta",
            json!({
                "type": "content_block_delta",
                "index": 0,
                "delta": {"type": "text_delta", "text": "OK"},
            }),
        )),
        ChatChunk::now(anthropic_event(
            "message_delta",
            json!({
                "type": "message_delta",
                "delta": {"stop_reason": null, "stop_sequence": null},
                "usage": {"output_tokens": 9},
            }),
        )),
    ]
}

fn body_waiting_comment() -> Vec<ChatChunk> {
    vec![ChatChunk::now(b": waiting for first content\n\n".to_vec())]
}

fn run_precontent_disconnect(protocol: Protocol) {
    let temp = TempDir::new("um-rust-silent-precontent-");
    let stub = ChatStub::start();
    let body_written = ChatSignal::new();
    stub.push(ChatAttempt::SignaledSse {
        chunks: body_waiting_comment(),
        signal: body_written.clone(),
        hold: Duration::from_secs(10),
    });
    stub.push(ChatAttempt::Sse {
        chunks: protocol.complete_chunks(),
        hold: Duration::ZERO,
    });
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

    let mut client =
        StreamingClient::send(gateway.addr, &protocol.request()).expect("stream request");
    assert!(
        body_written.wait(Duration::from_secs(2)),
        "the upstream response headers and body comment were not written"
    );
    assert_eq!(
        client
            .read_some(Duration::from_millis(100))
            .expect("precontent read"),
        None,
        "no client response is committed before the first content"
    );
    let disconnected_at = Instant::now();
    drop(client);

    let record = wait_interrupted_capture(&gateway, OWNER);
    assert!(
        disconnected_at.elapsed() < Duration::from_secs(2),
        "the silent upstream must finish well before its 10 second silence timeout"
    );
    assert_eq!(record.state, "interrupted");
    wait_until(Duration::from_secs(2), || stub.closed());
    assert_eq!(
        stub.attempts(),
        1,
        "a disconnect does not use the available fast retry"
    );

    let rows = wait_jsonl(&ledger, 1, Duration::from_secs(2));
    assert_eq!(rows.len(), 1, "exactly one logical settlement");
    assert_eq!(rows[0]["status"], json!("client_disconnected"));
    assert_eq!(rows[0]["protocol"], json!(protocol.name()));
    assert_estimated_usage(&rows[0], 5, 0);
    assert_eq!(read_jsonl(&ledger).len(), 1);
}

#[test]
fn a_silent_disconnect_before_content_is_independent_for_each_protocol() {
    for protocol in [Protocol::Chat, Protocol::Messages, Protocol::Responses] {
        run_precontent_disconnect(protocol);
    }
}

fn run_keepalive(protocol: Protocol) {
    let temp = TempDir::new("um-rust-stream-keepalive-");
    let stub = ChatStub::start();
    stub.push(ChatAttempt::Sse {
        chunks: protocol.complete_chunks(),
        hold: Duration::ZERO,
    });
    let ledger = temp.path().join("usage.jsonl");
    let gateway = start_stream_gateway(&stub, &temp, ledger.clone(), |config| {
        config.request_total = Duration::from_secs(10);
        config.first_byte_timeout = Duration::from_secs(2);
        config.socket_silence_timeout = Duration::from_secs(3);
        config.max_fast_retries = 0;
        config.max_slow_retries = 0;
    });

    let mut client =
        StreamingClient::send(gateway.addr, &protocol.request()).expect("stream request");
    let raw = client
        .read_all(Duration::from_secs(5))
        .expect("complete stream");
    let (status, _, body) = parse_raw_response(&raw);
    assert_eq!(status, 200);
    protocol.assert_complete(&body);
    assert_eq!(stub.attempts(), 1);

    let rows = wait_jsonl(&ledger, 1, Duration::from_secs(2));
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["status"], json!("ok"));
    assert_eq!(rows[0]["protocol"], json!(protocol.name()));
    assert_eq!(read_jsonl(&ledger).len(), 1);
}

#[test]
fn a_connected_stream_survives_silence_for_each_protocol() {
    for protocol in [Protocol::Chat, Protocol::Messages, Protocol::Responses] {
        run_keepalive(protocol);
    }
}

fn run_unread_bytes_connected(protocol: Protocol) {
    let temp = TempDir::new("um-rust-stream-unread-connected-");
    let stub = ChatStub::start();
    let headers_written = ChatSignal::new();
    let release = ChatSignal::new();
    stub.push(ChatAttempt::SignaledHeadSseGate {
        chunks: protocol.complete_chunks(),
        headers_written: headers_written.clone(),
        release: release.clone(),
        hold: Duration::ZERO,
    });
    let ledger = temp.path().join("usage.jsonl");
    let gateway = start_stream_gateway(&stub, &temp, ledger.clone(), |config| {
        config.request_total = Duration::from_secs(10);
        config.first_byte_timeout = Duration::from_secs(2);
        config.socket_silence_timeout = Duration::from_secs(3);
        config.max_fast_retries = 0;
        config.max_slow_retries = 0;
    });

    let mut client =
        StreamingClient::send(gateway.addr, &protocol.request()).expect("stream request");
    assert!(
        headers_written.wait(Duration::from_secs(2)),
        "the upstream response headers were not written"
    );
    client
        .write_all(b"extra request bytes")
        .expect("write unread bytes without half-close");
    release.signal();
    let (raw, closed) = client
        .read_to_close(Duration::from_secs(5))
        .expect("complete connected stream");
    assert!(closed, "the gateway must close the completed stream");
    let (status, _, body) = parse_raw_response(&raw);
    assert_eq!(status, 200);
    protocol.assert_complete(&body);
    assert_eq!(stub.attempts(), 1);

    let rows = wait_jsonl(&ledger, 1, Duration::from_secs(2));
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["status"], json!("ok"));
    assert_eq!(rows[0]["protocol"], json!(protocol.name()));
    assert_eq!(read_jsonl(&ledger).len(), 1);
}

#[test]
fn unread_bytes_without_half_close_still_complete_each_protocol() {
    for protocol in [Protocol::Chat, Protocol::Messages, Protocol::Responses] {
        run_unread_bytes_connected(protocol);
    }
}

fn run_unread_half_close_before_terminal(protocol: Protocol) {
    let temp = TempDir::new("um-rust-stream-unread-terminal-");
    let stub = ChatStub::start();
    let headers_written = ChatSignal::new();
    let release = ChatSignal::new();
    stub.push(ChatAttempt::SignaledHeadSseGate {
        chunks: protocol.complete_chunks(),
        headers_written: headers_written.clone(),
        release: release.clone(),
        hold: Duration::from_secs(10),
    });
    let ledger = temp.path().join("usage.jsonl");
    let gateway = start_stream_gateway(&stub, &temp, ledger.clone(), |config| {
        config.request_total = Duration::from_secs(10);
        config.first_byte_timeout = Duration::from_secs(2);
        config.socket_silence_timeout = Duration::from_secs(3);
        config.max_fast_retries = 1;
        config.max_slow_retries = 0;
    });

    let mut client =
        StreamingClient::send(gateway.addr, &protocol.request()).expect("stream request");
    assert!(
        headers_written.wait(Duration::from_secs(2)),
        "the upstream response headers were not written"
    );
    client
        .write_all(b"extra request bytes")
        .expect("write unread bytes");
    client.shutdown_write().expect("half-close client");
    thread::sleep(Duration::from_millis(120));
    release.signal();
    wait_until(Duration::from_secs(2), || stub.closed());

    let (raw, closed) = client
        .read_to_close(Duration::from_secs(2))
        .expect("close half-closed client");
    assert!(closed, "the gateway must close the half-closed client");
    assert!(
        raw.is_empty(),
        "the gateway must not commit a terminal frame after client disconnect: {}",
        String::from_utf8_lossy(&raw)
    );
    assert_eq!(stub.attempts(), 1, "a disconnect does not retry");

    let rows = wait_jsonl(&ledger, 1, Duration::from_secs(2));
    assert_eq!(rows.len(), 1, "exactly one logical settlement");
    assert_eq!(rows[0]["status"], json!("client_disconnected"));
    assert_eq!(rows[0]["protocol"], json!(protocol.name()));
    assert_eq!(read_jsonl(&ledger).len(), 1);
}

#[test]
fn unread_bytes_before_the_terminal_frame_do_not_commit_each_protocol() {
    for protocol in [Protocol::Chat, Protocol::Messages, Protocol::Responses] {
        run_unread_half_close_before_terminal(protocol);
    }
}

fn responses_request() -> ClientRequest {
    ClientRequest::post(
        "/v1/responses",
        &json!({
            "model": "responses-model",
            "input": "hi",
            "stream": true,
        })
        .to_string(),
    )
    .bearer(SHARE_SECRET)
    .header("Content-Type", "application/json")
}

fn responses_aggregate_request() -> ClientRequest {
    ClientRequest::post(
        "/v1/responses",
        &json!({
            "model": "responses-model",
            "input": "hi",
            "stream": false,
        })
        .to_string(),
    )
    .bearer(SHARE_SECRET)
    .header("Content-Type", "application/json")
}

fn responses_aggregate_scope() -> um_gateway::config::AggregateScope {
    um_gateway::config::parse_nonstream_aggregate_scope(Some(
        r#"{"key_ids":["friend"],"models":["responses-model"],"protocols":["responses"]}"#,
    ))
    .expect("aggregate scope")
}

fn responses_before_silence() -> Vec<ChatChunk> {
    vec![ChatChunk::now(
        b"data: {\"id\":\"chatcmpl-1\",\"created\":1700000000,\"model\":\"um-model\",\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\",\"content\":\"OK\"}}],\"usage\":{\"prompt_tokens\":11,\"completion_tokens\":7,\"total_tokens\":18}}\n\n"
            .to_vec(),
    )]
}

fn responses_complete() -> Vec<ChatChunk> {
    vec![
        ChatChunk::now(
            b"data: {\"id\":\"chatcmpl-2\",\"created\":1700000001,\"model\":\"um-model\",\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\",\"content\":\"recovered\"}}]}\n\n"
                .to_vec(),
        ),
        ChatChunk::now(
            b"data: {\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}],\"usage\":{\"prompt_tokens\":11,\"completion_tokens\":3,\"total_tokens\":14}}\n\n"
                .to_vec(),
        ),
        ChatChunk::now(b"data: [DONE]\n\n".to_vec()),
    ]
}

fn run_postcontent_disconnect(
    protocol: Protocol,
    chunks: Vec<ChatChunk>,
    marker: &[u8],
    input_tokens: u64,
    output_tokens: u64,
    close: ClientClose,
) {
    let temp = TempDir::new("um-rust-postcontent-silent-disconnect-");
    let stub = ChatStub::start();
    let body_written = ChatSignal::new();
    stub.push(ChatAttempt::SignaledSse {
        chunks,
        signal: body_written.clone(),
        hold: Duration::from_secs(10),
    });
    stub.push(ChatAttempt::Sse {
        chunks: protocol.complete_chunks(),
        hold: Duration::ZERO,
    });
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

    let mut client =
        StreamingClient::send(gateway.addr, &protocol.request()).expect("stream request");
    assert!(
        body_written.wait(Duration::from_secs(2)),
        "the upstream response headers and content fragments were not written"
    );
    client
        .read_until_contains(marker, Duration::from_secs(2))
        .expect("protocol content");
    let disconnected_at = Instant::now();
    match close {
        ClientClose::Drop => drop(client),
        ClientClose::UnreadHalfClose => {
            client
                .write_all(b"extra request bytes")
                .expect("write unread bytes after the request body");
            client.shutdown_write().expect("half-close client");
        }
    }

    let record = wait_interrupted_capture(&gateway, OWNER);
    assert!(
        disconnected_at.elapsed() < Duration::from_secs(2),
        "the silent upstream must finish well before its 10 second silence timeout"
    );
    assert_eq!(record.state, "interrupted");
    wait_until(Duration::from_secs(2), || stub.closed());
    assert_eq!(
        stub.attempts(),
        1,
        "a disconnect does not use the available fast retry"
    );

    let rows = wait_jsonl(&ledger, 1, Duration::from_secs(2));
    assert_eq!(rows.len(), 1, "exactly one logical settlement");
    assert_eq!(rows[0]["status"], json!("client_disconnected"));
    assert_eq!(rows[0]["protocol"], json!(protocol.name()));
    assert_upstream_usage(&rows[0], input_tokens, output_tokens);
    assert_eq!(read_jsonl(&ledger).len(), 1);
}

#[test]
fn a_silent_messages_disconnect_interrupts_capture_and_wakes_the_reader() {
    run_postcontent_disconnect(
        Protocol::Messages,
        messages_before_silence(),
        b"\"output_tokens\":9",
        7,
        9,
        ClientClose::Drop,
    );
}

#[test]
fn a_silent_messages_disconnect_with_unread_bytes_wakes_the_reader() {
    run_postcontent_disconnect(
        Protocol::Messages,
        messages_before_silence(),
        b"\"output_tokens\":9",
        7,
        9,
        ClientClose::UnreadHalfClose,
    );
}

#[test]
fn a_silent_responses_disconnect_interrupts_capture_and_wakes_the_reader() {
    run_postcontent_disconnect(
        Protocol::Responses,
        responses_before_silence(),
        b"response.output_text.delta",
        11,
        7,
        ClientClose::Drop,
    );
}

#[test]
fn a_silent_responses_disconnect_with_unread_bytes_wakes_the_reader() {
    run_postcontent_disconnect(
        Protocol::Responses,
        responses_before_silence(),
        b"response.output_text.delta",
        11,
        7,
        ClientClose::UnreadHalfClose,
    );
}

fn run_responses_aggregate_disconnect(
    chunks: Vec<ChatChunk>,
    expected: AggregateUsage,
    close: ClientClose,
) {
    let temp = TempDir::new("um-rust-responses-aggregate-silent-disconnect-");
    let stub = ChatStub::start();
    let body_written = ChatSignal::new();
    stub.push(ChatAttempt::SignaledSse {
        chunks,
        signal: body_written.clone(),
        hold: Duration::from_secs(10),
    });
    stub.push(ChatAttempt::Sse {
        chunks: responses_complete(),
        hold: Duration::ZERO,
    });
    let ledger = temp.path().join("usage.jsonl");
    let gateway = start_stream_gateway(&stub, &temp, ledger.clone(), |config| {
        config.nonstream_upstream_aggregate = true;
        config.nonstream_aggregate_scope = Some(responses_aggregate_scope());
        config.request_total = Duration::from_secs(30);
        config.first_byte_timeout = Duration::from_secs(2);
        config.socket_silence_timeout = Duration::from_secs(10);
        config.max_fast_retries = 1;
        config.max_slow_retries = 0;
    });

    let mut client = StreamingClient::send(gateway.addr, &responses_aggregate_request())
        .expect("responses aggregate request");
    assert!(
        body_written.wait(Duration::from_secs(2)),
        "the aggregate response headers and body fragments were not written"
    );
    assert_eq!(
        stub.seen()[0].body["stream"],
        json!(true),
        "the aggregate path requests an upstream SSE body"
    );
    assert_eq!(
        client
            .read_some(Duration::from_millis(100))
            .expect("aggregate response before a complete terminal"),
        None,
        "an incomplete aggregate must not write a client response"
    );
    let disconnected_at = Instant::now();
    match close {
        ClientClose::Drop => drop(client),
        ClientClose::UnreadHalfClose => {
            client
                .write_all(b"extra request bytes")
                .expect("write unread bytes after the aggregate request");
            client.shutdown_write().expect("half-close client");
        }
    }

    wait_until(Duration::from_secs(2), || stub.closed());
    assert!(
        disconnected_at.elapsed() < Duration::from_secs(2),
        "the silent upstream must finish well before its 10 second silence timeout"
    );
    assert_eq!(stub.attempts(), 1, "a disconnect does not retry");

    let rows = wait_jsonl(&ledger, 1, Duration::from_secs(2));
    assert_eq!(rows.len(), 1, "exactly one logical settlement");
    assert_eq!(rows[0]["status"], json!("client_disconnected"));
    assert_eq!(rows[0]["protocol"], json!("responses"));
    match expected {
        AggregateUsage::Estimated => assert_estimated_usage(&rows[0], 5, 0),
        AggregateUsage::Upstream => assert_upstream_usage(&rows[0], 11, 7),
    }
    assert_eq!(read_jsonl(&ledger).len(), 1);

    let recovered = client_request(gateway.addr, &responses_aggregate_request())
        .expect("recovered responses aggregate request");
    assert_eq!(
        recovered.status, 200,
        "the interrupted share request released its admission"
    );
    assert_eq!(recovered.json()["status"], json!("completed"));
    assert_eq!(stub.attempts(), 2);
    let rows = wait_jsonl(&ledger, 2, Duration::from_secs(2));
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0]["status"], json!("client_disconnected"));
    assert_eq!(rows[1]["status"], json!("ok"));
    assert_upstream_usage(&rows[1], 11, 3);
}

#[test]
fn a_silent_responses_aggregate_disconnect_estimates_an_empty_body() {
    run_responses_aggregate_disconnect(Vec::new(), AggregateUsage::Estimated, ClientClose::Drop);
}

#[test]
fn a_silent_responses_aggregate_disconnect_keeps_parsed_usage() {
    run_responses_aggregate_disconnect(
        responses_before_silence(),
        AggregateUsage::Upstream,
        ClientClose::Drop,
    );
}

#[test]
fn a_silent_responses_aggregate_disconnect_with_unread_bytes_releases_capacity() {
    run_responses_aggregate_disconnect(
        responses_before_silence(),
        AggregateUsage::Upstream,
        ClientClose::UnreadHalfClose,
    );
}

#[test]
fn responses_aggregate_with_unread_bytes_and_connected_client_completes() {
    let temp = TempDir::new("um-rust-responses-aggregate-unread-connected-");
    let stub = ChatStub::start();
    let headers_written = ChatSignal::new();
    let release = ChatSignal::new();
    let mut chunks = responses_before_silence();
    chunks.extend(responses_complete());
    stub.push(ChatAttempt::SignaledHeadSseGate {
        chunks,
        headers_written: headers_written.clone(),
        release: release.clone(),
        hold: Duration::ZERO,
    });
    let ledger = temp.path().join("usage.jsonl");
    let gateway = start_stream_gateway(&stub, &temp, ledger.clone(), |config| {
        config.nonstream_upstream_aggregate = true;
        config.nonstream_aggregate_scope = Some(responses_aggregate_scope());
        config.request_total = Duration::from_secs(10);
        config.first_byte_timeout = Duration::from_secs(2);
        config.socket_silence_timeout = Duration::from_secs(3);
        config.max_fast_retries = 0;
        config.max_slow_retries = 0;
    });

    let mut client = StreamingClient::send(gateway.addr, &responses_aggregate_request())
        .expect("responses aggregate request");
    assert!(
        headers_written.wait(Duration::from_secs(2)),
        "the aggregate upstream response headers were not written"
    );
    client
        .write_all(b"extra request bytes")
        .expect("write unread bytes without half-close");
    release.signal();
    let raw = client
        .read_all(Duration::from_secs(5))
        .expect("complete aggregate response");
    let (status, _, body) = parse_raw_response(&raw);
    assert_eq!(status, 200);
    assert!(
        String::from_utf8_lossy(&body).contains("\"status\":\"completed\""),
        "aggregate body: {}",
        String::from_utf8_lossy(&body)
    );
    assert_eq!(stub.attempts(), 1);

    let rows = wait_jsonl(&ledger, 1, Duration::from_secs(2));
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["status"], json!("ok"));
    assert_eq!(rows[0]["protocol"], json!("responses"));
    assert_eq!(read_jsonl(&ledger).len(), 1);
}
