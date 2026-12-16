mod support;

use std::time::Duration;

use serde_json::json;

use support::{
    parse_raw_response, start_stream_gateway, wait_jsonl, ChatAttempt, ChatChunk, ChatStub,
    ClientRequest, StreamingClient, TempDir, SHARE_SECRET,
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

#[test]
fn a_completed_chat_stream_reaches_eof_without_the_client_closing_first() {
    let temp = TempDir::new("um-rust-chat-completion-eof-");
    let stub = ChatStub::start();
    let content =
        b"data: {\"choices\":[{\"delta\":{\"content\":\"OK\"},\"finish_reason\":null}]}\n\n"
            .to_vec();
    let terminal =
        b"data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n"
            .to_vec();
    stub.push(ChatAttempt::Sse {
        chunks: vec![
            ChatChunk::now(content.clone()),
            ChatChunk::now(terminal.clone()),
        ],
        hold: Duration::from_secs(10),
    });
    let gateway = start_stream_gateway(&stub, &temp, temp.path().join("usage.jsonl"), |config| {
        config.request_total = Duration::from_secs(5);
        config.first_byte_timeout = Duration::from_secs(2);
        config.socket_silence_timeout = Duration::from_secs(10);
        config.max_fast_retries = 0;
        config.max_slow_retries = 0;
    });

    let mut client = StreamingClient::send(gateway.addr, &request()).expect("stream request");
    let raw = client
        .read_until_contains(b"data: [DONE]\n\n", Duration::from_secs(2))
        .expect("complete stream");
    let (status, _, body) = parse_raw_response(&raw);
    assert_eq!(status, 200);
    assert!(body.windows(content.len()).any(|window| window == content));
    assert!(body
        .windows(terminal.len())
        .any(|window| window == terminal));
    assert!(body.windows(12).any(|window| window == b"data: [DONE]"));

    let (tail, eof) = client
        .read_to_eof(Duration::from_secs(2))
        .expect("read final EOF");
    assert!(eof, "the server did not close the completed chat response");
    assert!(tail.is_empty(), "unexpected bytes after [DONE]");
}

#[test]
fn a_completed_chat_stream_stays_ok_when_client_closes_after_done() {
    let temp = TempDir::new("um-rust-chat-completion-close-");
    let stub = ChatStub::start();
    let content =
        b"data: {\"choices\":[{\"delta\":{\"content\":\"OK\"},\"finish_reason\":null}]}\n\n"
            .to_vec();
    let terminal =
        b"data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n"
            .to_vec();
    stub.push(ChatAttempt::Sse {
        chunks: vec![
            ChatChunk::now(content.clone()),
            ChatChunk::now(terminal.clone()),
        ],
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
        .read_until_contains(b"data: [DONE]\n\n", Duration::from_secs(2))
        .expect("complete stream");
    let (status, _, body) = parse_raw_response(&raw);
    assert_eq!(status, 200);
    assert!(body.windows(content.len()).any(|window| window == content));
    assert!(body
        .windows(terminal.len())
        .any(|window| window == terminal));
    client
        .shutdown_write()
        .expect("client closes after receiving [DONE]");

    let rows = wait_jsonl(&ledger, 1, Duration::from_secs(2));
    assert_eq!(rows.len(), 1, "exactly one ledger row");
    assert_eq!(
        rows[0]["status"],
        json!("ok"),
        "a legal close after [DONE] is not cancellation"
    );
    assert_eq!(rows[0]["protocol"], json!("chat"));
    let (tail, eof) = client
        .read_to_eof(Duration::from_secs(2))
        .expect("read final EOF");
    assert!(eof, "the server did not close the completed chat response");
    assert!(tail.is_empty(), "unexpected bytes after [DONE]");
}
