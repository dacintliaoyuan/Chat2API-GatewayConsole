//! A client disconnect must wake a stream reader blocked on a silent upstream.
//!
//! The upstream remains connected well past the observation window. These tests
//! exercise the public Chat, Messages, Responses and Responses aggregate routes.

mod support;

use std::time::{Duration, Instant};

use serde_json::{json, Value};
use um_gateway::Role;

use support::{
    client_request, parse_raw_response, read_jsonl, start_chat_gateway, wait_jsonl, wait_until,
    ChatAttempt, ChatChunk, ChatStub, ClientRequest, StreamingClient, TempDir, CONTROL_TOKEN,
    SHARE_SECRET,
};

const OWNER: &str = "dddddddddddddddddddddddddddddddd";

#[derive(Clone, Copy)]
enum Protocol {
    Chat,
    Messages,
    Responses,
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

fn start_capture(gateway: &support::Gateway) {
    let response = client_request(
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
    assert_eq!(response.status, 200);
}

fn wait_capture_record(gateway: &support::Gateway) -> um_gateway::capture::CaptureRecord {
    let store = gateway
        .server
        .state()
        .capture
        .as_ref()
        .expect("capture store")
        .clone();
    let mut record_id = None;
    wait_until(Duration::from_secs(2), || {
        let status = client_request(
            gateway.addr,
            &ClientRequest::get("/admin/desktop/capture")
                .header("X-Admin-Control", CONTROL_TOKEN)
                .header("X-Desktop-Capture-Instance", OWNER),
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
            .read(OWNER, &record_id, um_gateway::capture::now_ms())
            .is_ok_and(|record| record.finished_at_ms.is_some())
    });
    store
        .read(OWNER, &record_id, um_gateway::capture::now_ms())
        .expect("capture record")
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

fn run_precontent_disconnect(protocol: Protocol) {
    let temp = TempDir::new("um-rust-silent-precontent-");
    let stub = ChatStub::start();
    stub.push(ChatAttempt::Sse {
        chunks: Vec::new(),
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
    start_capture(&gateway);

    let mut client =
        StreamingClient::send(gateway.addr, &protocol.request()).expect("stream request");
    assert_eq!(
        client
            .read_some(Duration::from_millis(100))
            .expect("precontent read"),
        None,
        "no client response is committed before the first content"
    );
    let disconnected_at = Instant::now();
    drop(client);

    let record = wait_capture_record(&gateway);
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
    assert_eq!(rows[0]["protocol"], json!(protocol.name()));
    assert_eq!(rows[0]["output_tokens"], json!(0));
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
    let gateway = start_chat_gateway(&stub, &temp, true, |config| {
        config.usage_log = Some(ledger.clone());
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

#[test]
fn a_silent_messages_disconnect_interrupts_capture_and_wakes_the_reader() {
    let temp = TempDir::new("um-rust-messages-silent-disconnect-");
    let stub = ChatStub::start();
    stub.push(ChatAttempt::Sse {
        chunks: messages_before_silence(),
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
    start_capture(&gateway);

    let mut client =
        StreamingClient::send(gateway.addr, &messages_request()).expect("messages request");
    client
        .read_until(b"\"output_tokens\":9", Duration::from_secs(2))
        .expect("messages content and usage");
    let disconnected_at = Instant::now();
    drop(client);

    let record = wait_capture_record(&gateway);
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
    assert_eq!(rows[0]["protocol"], json!("messages"));
    assert_eq!(rows[0]["output_tokens"], json!(9));
    assert_eq!(read_jsonl(&ledger).len(), 1);
}

#[test]
fn a_silent_responses_disconnect_interrupts_capture_and_wakes_the_reader() {
    let temp = TempDir::new("um-rust-responses-silent-disconnect-");
    let stub = ChatStub::start();
    stub.push(ChatAttempt::Sse {
        chunks: responses_before_silence(),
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
    start_capture(&gateway);

    let mut client =
        StreamingClient::send(gateway.addr, &responses_request()).expect("responses request");
    client
        .read_until(b"response.output_text.delta", Duration::from_secs(2))
        .expect("responses content");
    let disconnected_at = Instant::now();
    drop(client);

    let record = wait_capture_record(&gateway);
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
    assert_eq!(rows[0]["protocol"], json!("responses"));
    assert_eq!(rows[0]["output_tokens"], json!(7));
    assert_eq!(read_jsonl(&ledger).len(), 1);
}

#[test]
fn a_silent_responses_aggregate_disconnect_wakes_reader_and_releases_share_admission() {
    let temp = TempDir::new("um-rust-responses-aggregate-silent-disconnect-");
    let stub = ChatStub::start();
    stub.push(ChatAttempt::Sse {
        chunks: Vec::new(),
        hold: Duration::from_secs(10),
    });
    stub.push(ChatAttempt::Sse {
        chunks: responses_complete(),
        hold: Duration::ZERO,
    });
    let ledger = temp.path().join("usage.jsonl");
    let gateway = start_chat_gateway(&stub, &temp, true, |config| {
        config.usage_log = Some(ledger.clone());
        config.nonstream_upstream_aggregate = true;
        config.nonstream_aggregate_scope = Some(responses_aggregate_scope());
        config.request_total = Duration::from_secs(30);
        config.first_byte_timeout = Duration::from_secs(2);
        config.socket_silence_timeout = Duration::from_secs(10);
        config.max_fast_retries = 0;
        config.max_slow_retries = 0;
    });

    let client = StreamingClient::send(gateway.addr, &responses_aggregate_request())
        .expect("responses aggregate request");
    assert!(
        stub.wait_for_attempts(1, Duration::from_secs(2)),
        "aggregate request reached the upstream"
    );
    assert_eq!(
        stub.seen()[0].body["stream"],
        json!(true),
        "the aggregate path requests an upstream SSE body"
    );
    let disconnected_at = Instant::now();
    drop(client);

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
    assert_eq!(rows[0]["output_tokens"], json!(0));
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
}
