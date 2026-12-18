mod common;

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use common::TempDir;
use serde_json::{json, Value};
use um_desktop::capture::{CaptureClient, CaptureStartup, CaptureStartupState, CaptureStatus};
use um_desktop::gateway::ControlToken;
use um_gateway::capture::{CaptureRecord, CaptureStore};
use um_gateway::config::{GatewayConfig, Role};
use um_gateway::reauth::{ReauthProviderResult, ReauthTrigger, ReauthenticationProvider};
use um_gateway::{GatewayServer, ServerHandle};

const CONTROL_TOKEN: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const INSTANCE_A: &str = "11111111111111111111111111111111";
const INSTANCE_B: &str = "22222222222222222222222222222222";

struct NoLogin;

impl ReauthenticationProvider for NoLogin {
    fn browser_available(&self) -> bool {
        false
    }

    fn reauthenticate(&self, _deadline: Instant) -> ReauthProviderResult {
        ReauthProviderResult::Unavailable {
            reason: "fixture_no_login".to_string(),
            retry_after: None,
        }
    }

    fn reauthenticate_for(
        &self,
        _deadline: Instant,
        _trigger: ReauthTrigger,
    ) -> ReauthProviderResult {
        self.reauthenticate(Instant::now())
    }
}

struct Upstream {
    addr: SocketAddr,
    handle: Option<thread::JoinHandle<()>>,
    stop: Arc<AtomicBool>,
}

impl Upstream {
    fn start(body: Value) -> Self {
        let encoded = serde_json::to_vec(&body).expect("fixture JSON");
        Self::start_raw("application/json", encoded)
    }

    fn start_raw(content_type: &str, encoded: Vec<u8>) -> Self {
        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind fixture upstream");
        listener
            .set_nonblocking(true)
            .expect("nonblocking fixture upstream");
        let addr = listener.local_addr().expect("fixture address");
        let content_type = content_type.to_string();
        let stop = Arc::new(AtomicBool::new(false));
        let thread_stop = Arc::clone(&stop);
        let handle = thread::spawn(move || {
            while !thread_stop.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        // Windows can inherit nonblocking mode from the listener.
                        // Only accept polls for shutdown. Let the two-second read
                        // timeout cover headers and bodies arriving in pieces.
                        stream.set_nonblocking(false).expect("blocking fixture I/O");
                        read_request(&mut stream);
                        let head = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            encoded.len()
                        );
                        let _ = stream.write_all(head.as_bytes());
                        let _ = stream.write_all(&encoded);
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(10));
                    }
                    Err(_) => return,
                }
            }
        });
        Self {
            addr,
            handle: Some(handle),
            stop,
        }
    }
}

impl Drop for Upstream {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

#[test]
fn upstream_waits_for_request_bytes_after_accepting_a_connection() {
    use std::io::ErrorKind;

    let upstream = Upstream::start(json!({"ok":true}));
    let mut client = TcpStream::connect(upstream.addr).expect("connect to fixture");
    // The listener polls every 10 ms. Keep the request incomplete across
    // several polls to expose an early close before the next packet arrives.
    client
        .set_read_timeout(Some(Duration::from_millis(100)))
        .unwrap();
    for part in [
        b"".as_slice(),
        b"POST / HTTP/1.1\r\nContent-Length: 2\r\n\r\n",
    ] {
        client.write_all(part).unwrap();
        let read = client.read(&mut [0u8; 1]);
        assert!(
            matches!(&read, Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut)),
            "fixture must wait for the complete request, got {read:?}"
        );
    }
    client
        .set_read_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    client.write_all(b"{}").unwrap();
    let mut response = String::new();
    client
        .read_to_string(&mut response)
        .expect("fixture response");
    assert!(response.starts_with("HTTP/1.1 200 OK\r\n"));
    assert!(response.ends_with(r#"{"ok":true}"#));
}

fn read_request(stream: &mut TcpStream) {
    stream
        .set_read_timeout(Some(Duration::from_secs(2)))
        .expect("fixture timeout");
    let mut bytes = Vec::new();
    let mut chunk = [0u8; 1024];
    while !bytes.windows(4).any(|window| window == b"\r\n\r\n") {
        let read = stream.read(&mut chunk).expect("read request head");
        if read == 0 {
            break;
        }
        bytes.extend_from_slice(&chunk[..read]);
    }
    let head_end = bytes
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .map(|index| index + 4)
        .unwrap_or(bytes.len());
    let head = String::from_utf8_lossy(&bytes[..head_end]);
    let length = head
        .lines()
        .find_map(|line| {
            let (name, value) = line.split_once(':')?;
            name.eq_ignore_ascii_case("Content-Length")
                .then(|| value.trim().parse::<usize>().ok())
                .flatten()
        })
        .unwrap_or(0);
    while bytes.len().saturating_sub(head_end) < length {
        let read = stream.read(&mut chunk).expect("read request body");
        if read == 0 {
            break;
        }
        bytes.extend_from_slice(&chunk[..read]);
    }
}

fn write_json_response(stream: &mut TcpStream, status: u16, body: &Value) {
    let body = serde_json::to_vec(body).expect("fixture JSON");
    let reason = if status == 200 { "OK" } else { "ERROR" };
    let head = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    let _ = stream.write_all(head.as_bytes());
    let _ = stream.write_all(&body);
}

fn start_gateway(upstream: SocketAddr, dir: &TempDir) -> ServerHandle {
    let control = dir.path().join("admin-control-token");
    std::fs::write(&control, format!("{CONTROL_TOKEN}\n")).expect("control token");
    let capture = dir.path().join("instance/capture");
    let config = GatewayConfig {
        candidate: true,
        role: Role::Local,
        desktop_instance: true,
        upstream_base_url: format!("http://{upstream}"),
        upstream_token: "upstream-secret".to_string(),
        control_token_file: Some(control),
        capture_dir: Some(capture),
        capture_retention_hours: 24,
        request_total: Duration::from_secs(5),
        ..GatewayConfig::default()
    };
    GatewayServer::start_with_reauth(config, Some(Arc::new(NoLogin))).expect("start gateway")
}

fn client(server: &ServerHandle, instance: &str) -> CaptureClient {
    CaptureClient::with_instance_id(
        format!("http://{}", server.addr()),
        ControlToken::parse(CONTROL_TOKEN).expect("control token"),
        instance,
    )
    .expect("capture client")
}

fn send_chat(addr: SocketAddr, body: Value) -> Value {
    let response = match ureq::post(&format!("http://{addr}/v1/chat/completions"))
        .set("Content-Type", "application/json")
        .send_json(body)
    {
        Ok(response) => response,
        Err(ureq::Error::Status(status, response)) => {
            let body = response
                .into_string()
                .unwrap_or_else(|_| "<unreadable>".to_string());
            panic!("chat response HTTP {status}: {body}");
        }
        Err(error) => panic!("chat response: {error}"),
    };
    response.into_json().expect("chat JSON")
}

fn post_json(addr: SocketAddr, path: &str, body: Value) -> String {
    let response = match ureq::post(&format!("http://{addr}{path}"))
        .set("Content-Type", "application/json")
        .send_json(body)
    {
        Ok(response) => response,
        Err(ureq::Error::Status(status, response)) => {
            let body = response
                .into_string()
                .unwrap_or_else(|_| "<unreadable>".to_string());
            panic!("protocol response HTTP {status}: {body}");
        }
        Err(error) => panic!("protocol response: {error}"),
    };
    response.into_string().expect("protocol response text")
}

fn wait_records(client: &CaptureClient, expected: usize) -> CaptureStatus {
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        let status = client.status().expect("capture status");
        if status.record_count == expected {
            return status;
        }
        assert!(
            Instant::now() < deadline,
            "capture records did not settle: {status:?}"
        );
        thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn loopback_capture_records_only_visible_request_and_answer_text() {
    let dir = TempDir::new("capture-api-visible");
    let upstream = Upstream::start(json!({
        "id": "chatcmpl-fixture",
        "object": "chat.completion",
        "model": "fixture-model",
        "choices": [{
            "index": 0,
            "message": {
                "role": "assistant",
                "content": "visible answer",
                "reasoning_content": "hidden reasoning",
                "tool_calls": [{
                    "id": "call-1",
                    "type": "function",
                    "function": {
                        "name": "write_secret",
                        "arguments": "{\"password\":\"tool-secret\"}"
                    }
                }]
            },
            "finish_reason": "stop"
        }]
    }));
    let server = start_gateway(upstream.addr, &dir);
    let capture = client(&server, INSTANCE_A);
    assert!(!capture.status().expect("initial status").active);
    capture.start(15).expect("start capture");
    assert_eq!(
        capture
            .set_retention(48)
            .expect("sync capture retention")
            .retention_hours,
        48
    );

    let answer = send_chat(
        server.addr(),
        json!({
            "model": "fixture-model",
            "messages": [{
                "role": "user",
                "content": "visible request"
            }],
            "metadata": {"authorization": "Bearer header-secret"},
            "tools": [{
                "type": "function",
                "function": {
                    "name": "write_secret",
                    "parameters": {"token": "tool-secret"}
                }
            }],
            "reasoning": {"encrypted_content": "reasoning-secret"}
        }),
    );
    assert_eq!(answer["choices"][0]["message"]["content"], "visible answer");

    let status = wait_records(&capture, 1);
    let id = status.records[0].id.as_str();
    let record = capture.read_request(id).expect("capture record");
    assert!(
        record.request_body.contains("visible request"),
        "{record:?}"
    );
    assert!(
        record.response_body.contains("visible answer"),
        "{record:?}"
    );
    let serialized = serde_json::to_string(&record).expect("record JSON");
    for secret in [
        "header-secret",
        "tool-secret",
        "reasoning-secret",
        "Authorization",
    ] {
        assert!(
            !serialized.contains(secret),
            "capture leaked {secret}: {serialized}"
        );
    }

    capture.stop().expect("stop capture");
    let _ = send_chat(
        server.addr(),
        json!({
            "model": "fixture-model",
            "messages": [{"role": "user", "content": "after stop"}]
        }),
    );
    thread::sleep(Duration::from_millis(100));
    assert_eq!(capture.status().expect("status after stop").record_count, 1);
    assert!(capture.delete_request(id).expect("delete captured request"));
    assert!(!capture.delete_request(id).expect("idempotent delete"));
    assert_eq!(
        capture.status().expect("status after delete").record_count,
        0
    );
}

#[test]
fn capture_lease_stops_when_the_desktop_instance_changes() {
    let store = CaptureStore::new(
        std::env::temp_dir().join(format!("capture-lease-{}", std::process::id())),
        24,
    )
    .expect("capture store");
    let now = 1_800_000_000_000;
    let first = store.start_at(INSTANCE_A, 5, now).expect("start A");
    assert!(first.active);
    assert!(
        store
            .status_at(INSTANCE_A, now + 299_999)
            .expect("before expiry")
            .active
    );
    assert!(
        !store
            .status_at(INSTANCE_A, now + 300_000)
            .expect("expired")
            .active
    );

    store.start_at(INSTANCE_A, 5, now).expect("restart A");
    assert!(
        !store
            .status_at(INSTANCE_B, now + 1)
            .expect("new App instance")
            .active
    );
    assert!(
        !store
            .status_at(INSTANCE_A, now + 2)
            .expect("old App instance cannot revive")
            .active
    );
}

#[test]
fn gateway_restart_and_separate_instance_directories_do_not_reuse_capture_state() {
    let dir = TempDir::new("capture-gateway-restart");
    let root = dir.path().join("instance/capture");
    let first = CaptureStore::new(root.clone(), 24).expect("first store");
    let now = 1_800_000_000_000;
    assert!(
        first
            .start_at(INSTANCE_A, 15, now)
            .expect("first start")
            .active
    );
    let restarted = CaptureStore::new(root.clone(), 24).expect("restarted store");
    assert!(
        !restarted
            .status_at(INSTANCE_A, now + 1)
            .expect("restart status")
            .active
    );

    let other_root = dir.path().join("other-instance/capture");
    let other = CaptureStore::new(other_root.clone(), 24).expect("other store");
    let record = CaptureRecord {
        version: 1,
        id: "44444444444444444444444444444444".to_string(),
        created_at_ms: now,
        finished_at_ms: Some(now + 1),
        path: "/v1/chat/completions".to_string(),
        protocol: "chat".to_string(),
        model: "fixture".to_string(),
        request_format: "visible-text".to_string(),
        request_body: "visible request".to_string(),
        response_format: "visible-text".to_string(),
        response_body: "visible answer".to_string(),
        response_status: Some(200),
        state: "complete".to_string(),
        request_truncated: false,
        response_truncated: false,
    };
    std::fs::write(
        other.records_dir().join(format!("{}.json", record.id)),
        serde_json::to_vec_pretty(&record).expect("record JSON"),
    )
    .expect("other record");
    assert_eq!(first.delete_all(INSTANCE_A, now).expect("delete first"), 0);
    assert!(other
        .read(INSTANCE_B, &record.id, now)
        .expect("other instance record stays isolated")
        .response_body
        .contains("visible answer"));
}

#[test]
fn startup_reconcile_reports_an_unknown_status_instead_of_ignoring_it() {
    let startup = CaptureStartup::new();
    let client = CaptureClient::with_instance_id(
        "http://127.0.0.1:1",
        ControlToken::parse(CONTROL_TOKEN).expect("control token"),
        INSTANCE_A,
    )
    .expect("capture client");
    client.reconcile_startup(&startup);
    match startup.state() {
        CaptureStartupState::Unknown { reason } => {
            assert!(!reason.is_empty());
        }
        state => panic!("startup error was hidden: {state:?}"),
    }
}

#[test]
fn capture_cleanup_uses_whole_beijing_hours_and_retains_corrupt_records() {
    let dir = TempDir::new("capture-cleanup");
    let store = CaptureStore::new(dir.path().join("instance/capture"), 24).expect("capture store");
    let now = 1_800_000_000_000;
    let old = now - 25 * 60 * 60 * 1000;
    let record = CaptureRecord {
        version: 1,
        id: "33333333333333333333333333333333".to_string(),
        created_at_ms: old,
        finished_at_ms: Some(old + 1),
        path: "/v1/chat/completions".to_string(),
        protocol: "chat".to_string(),
        model: "fixture".to_string(),
        request_format: "visible-text".to_string(),
        request_body: "visible request".to_string(),
        response_format: "visible-text".to_string(),
        response_body: "visible answer".to_string(),
        response_status: Some(200),
        state: "complete".to_string(),
        request_truncated: false,
        response_truncated: false,
    };
    let path = store.records_dir().join(format!("{}.json", record.id));
    std::fs::write(
        &path,
        serde_json::to_vec_pretty(&record).expect("record JSON"),
    )
    .expect("old record");
    assert_eq!(store.cleanup_expired_at(now, 24).expect("cleanup"), 1);
    assert!(!path.exists());

    let corrupt = store.records_dir().join(format!("{}.json", INSTANCE_B));
    std::fs::write(&corrupt, "{not-json").expect("corrupt record");
    let error = store
        .cleanup_expired_at(now, 24)
        .expect_err("corrupt records are reported");
    assert!(error.contains("损坏"), "{error}");
    assert!(corrupt.exists(), "corrupt records are retained");
}

#[test]
fn retention_can_be_synchronized_immediately_and_is_capped_at_720_hours() {
    let dir = TempDir::new("capture-retention-sync");
    let store = CaptureStore::new(dir.path().join("instance/capture"), 24).expect("capture store");
    let now = 1_800_000_000_000;
    let record = CaptureRecord {
        version: 1,
        id: "55555555555555555555555555555555".to_string(),
        created_at_ms: now - 25 * 60 * 60 * 1000,
        finished_at_ms: Some(now - 25 * 60 * 60 * 1000 + 1),
        path: "/v1/chat/completions".to_string(),
        protocol: "chat".to_string(),
        model: "fixture".to_string(),
        request_format: "visible-text".to_string(),
        request_body: "visible request".to_string(),
        response_format: "visible-text".to_string(),
        response_body: "visible answer".to_string(),
        response_status: Some(200),
        state: "complete".to_string(),
        request_truncated: false,
        response_truncated: false,
    };
    let path = store.records_dir().join(format!("{}.json", record.id));
    std::fs::write(
        &path,
        serde_json::to_vec_pretty(&record).expect("record JSON"),
    )
    .expect("old record");
    let status = store
        .set_retention_at(INSTANCE_A, 48, now)
        .expect("retain 48 hours");
    assert_eq!(status.retention_hours, 48);
    assert!(path.exists(), "the old gateway is no longer forced to 24h");
    let status = store
        .set_retention_at(INSTANCE_A, 24, now)
        .expect("retain 24 hours");
    assert_eq!(status.retention_hours, 24);
    assert!(!path.exists());
    assert!(CaptureStore::new(dir.path().join("too-long"), 721).is_err());
}

#[test]
fn a_failed_post_start_status_check_stops_capture_and_reports_why() {
    let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind capture API");
    let addr = listener.local_addr().expect("capture API address");
    let handle = thread::spawn(move || {
        for index in 0..3 {
            desktop_identity::prove(&listener, CONTROL_TOKEN);
            let mut stream = desktop_identity::accept(&listener);
            read_request(&mut stream);
            let body = match index {
                0 => json!({
                    "active": true,
                    "minutes": 15,
                    "started_at_ms": 1,
                    "expires_at_ms": 900001,
                    "remaining_seconds": 900,
                    "retention_hours": 24,
                    "record_count": 0,
                    "total_bytes": 0,
                    "records": [],
                    "storage_error": null
                }),
                1 => json!({"error": {"message": "fixture status failure"}}),
                _ => json!({
                    "active": false,
                    "minutes": null,
                    "started_at_ms": null,
                    "expires_at_ms": null,
                    "remaining_seconds": null,
                    "retention_hours": 24,
                    "record_count": 0,
                    "total_bytes": 0,
                    "records": [],
                    "storage_error": null
                }),
            };
            write_json_response(&mut stream, if index == 1 { 500 } else { 200 }, &body);
        }
    });
    let capture = CaptureClient::with_instance_id(
        format!("http://{addr}"),
        ControlToken::parse(CONTROL_TOKEN).expect("control token"),
        INSTANCE_A,
    )
    .expect("capture client");
    let error = capture
        .start(15)
        .expect_err("the status failure must be visible");
    assert!(error.contains("已停止"), "{error}");
    handle.join().expect("capture API fixture");
}

#[test]
fn a_stream_without_done_is_stored_as_truncated_visible_text() {
    let dir = TempDir::new("capture-api-stream");
    let upstream = Upstream::start_raw(
        "text/event-stream",
        b"data: {\"choices\":[{\"delta\":{\"content\":\"visible stream\",\"reasoning_content\":\"hidden reasoning\"},\"finish_reason\":null}]}\n\n"
            .to_vec(),
    );
    let server = start_gateway(upstream.addr, &dir);
    let capture = client(&server, INSTANCE_A);
    capture.start(15).expect("start capture");
    let response = ureq::post(&format!("http://{}/v1/chat/completions", server.addr()))
        .set("Content-Type", "application/json")
        .send_json(json!({
            "model": "fixture-model",
            "messages": [{"role": "user", "content": "visible stream request"}],
            "stream": true
        }))
        .expect("stream response");
    let _ = response.into_string().expect("stream text");

    let status = wait_records(&capture, 1);
    let record = capture
        .read_request(&status.records[0].id)
        .expect("stream capture");
    assert_eq!(record.state, "truncated");
    assert!(record.response_truncated);
    assert!(record.response_body.contains("visible stream"));
    let serialized = serde_json::to_string(&record).expect("record JSON");
    assert!(!serialized.contains("hidden reasoning"), "{serialized}");
}

#[test]
fn malformed_json_is_marked_as_an_error_without_storing_the_raw_text() {
    let dir = TempDir::new("capture-api-invalid-json");
    let upstream = Upstream::start(json!({
        "id": "chatcmpl-fixture",
        "object": "chat.completion",
        "model": "fixture-model",
        "choices": [{
            "index": 0,
            "message": {"role": "assistant", "content": "visible answer"},
            "finish_reason": "stop"
        }]
    }));
    let server = start_gateway(upstream.addr, &dir);
    let capture = client(&server, INSTANCE_A);
    capture.start(15).expect("start capture");
    let response = ureq::post(&format!("http://{}/v1/chat/completions", server.addr()))
        .set("Content-Type", "application/json")
        .send_string(
            r#"{"model":"fixture-model","messages":[],"authorization":"Bearer raw-secret"#,
        );
    assert!(response.is_err(), "malformed JSON is rejected");

    let status = wait_records(&capture, 1);
    let record = capture
        .read_request(&status.records[0].id)
        .expect("error capture");
    assert_eq!(record.state, "error");
    assert!(record.request_body.is_empty());
    let serialized = serde_json::to_string(&record).expect("record JSON");
    assert!(!serialized.contains("raw-secret"), "{serialized}");
}

#[test]
fn messages_nonstream_capture_records_only_visible_text() {
    let dir = TempDir::new("capture-api-messages-json");
    let upstream = Upstream::start(json!({
        "id": "msg_fixture",
        "type": "message",
        "role": "assistant",
        "content": [
            {"type": "text", "text": "visible messages answer"},
            {"type": "thinking", "thinking": "hidden messages reasoning"},
            {"type": "tool_use", "id": "tool-1", "name": "secret", "input": {"token": "tool-secret"}}
        ],
        "stop_reason": "end_turn",
        "usage": {"input_tokens": 3, "output_tokens": 4}
    }));
    let server = start_gateway(upstream.addr, &dir);
    let capture = client(&server, INSTANCE_A);
    capture.start(15).expect("start capture");
    let _ = post_json(
        server.addr(),
        "/v1/messages",
        json!({
            "model": "fixture-model",
            "max_tokens": 16,
            "messages": [{"role": "user", "content": "visible messages request"}],
            "metadata": {"authorization": "Bearer messages-secret"}
        }),
    );
    let status = wait_records(&capture, 1);
    let record = capture
        .read_request(&status.records[0].id)
        .expect("messages capture");
    assert!(record.request_body.contains("visible messages request"));
    assert!(record.response_body.contains("visible messages answer"));
    let serialized = serde_json::to_string(&record).expect("record JSON");
    for secret in [
        "hidden messages reasoning",
        "tool-secret",
        "messages-secret",
    ] {
        assert!(
            !serialized.contains(secret),
            "leaked {secret}: {serialized}"
        );
    }
}

#[test]
fn messages_stream_without_message_stop_is_captured_as_truncated_text() {
    let dir = TempDir::new("capture-api-messages-stream");
    let upstream = Upstream::start_raw(
        "text/event-stream",
        b"event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"delta\":{\"type\":\"text_delta\",\"text\":\"visible messages stream\"}}\n\n"
            .to_vec(),
    );
    let server = start_gateway(upstream.addr, &dir);
    let capture = client(&server, INSTANCE_A);
    capture.start(15).expect("start capture");
    let body = post_json(
        server.addr(),
        "/v1/messages",
        json!({
            "model": "fixture-model",
            "max_tokens": 16,
            "stream": true,
            "messages": [{"role": "user", "content": "visible messages stream request"}]
        }),
    );
    assert!(body.contains("visible messages stream"));
    let status = wait_records(&capture, 1);
    let record = capture
        .read_request(&status.records[0].id)
        .expect("messages stream capture");
    assert_eq!(record.state, "truncated");
    assert!(record.response_truncated);
    assert!(record.response_body.contains("visible messages stream"));
}

#[test]
fn responses_nonstream_capture_records_only_visible_text() {
    let dir = TempDir::new("capture-api-responses-json");
    let upstream = Upstream::start(json!({
        "id": "chatcmpl-fixture",
        "object": "chat.completion",
        "model": "fixture-model",
        "choices": [{
            "index": 0,
            "message": {
                "role": "assistant",
                "content": "visible responses answer",
                "reasoning_content": "hidden responses reasoning",
                "tool_calls": [{
                    "id": "call-1",
                    "type": "function",
                    "function": {
                        "name": "write_secret",
                        "arguments": "{\"password\":\"responses-tool-secret\"}"
                    }
                }]
            },
            "finish_reason": "stop"
        }]
    }));
    let server = start_gateway(upstream.addr, &dir);
    let capture = client(&server, INSTANCE_A);
    capture.start(15).expect("start capture");
    let _ = post_json(
        server.addr(),
        "/v1/responses",
        json!({
            "model": "fixture-model",
            "input": "visible responses request"
        }),
    );
    let status = wait_records(&capture, 1);
    let record = capture
        .read_request(&status.records[0].id)
        .expect("responses capture");
    assert!(record.request_body.contains("visible responses request"));
    assert!(record.response_body.contains("visible responses answer"));
    let serialized = serde_json::to_string(&record).expect("record JSON");
    for secret in [
        "hidden responses reasoning",
        "responses-tool-secret",
        "responses-secret",
    ] {
        assert!(
            !serialized.contains(secret),
            "leaked {secret}: {serialized}"
        );
    }
}

#[test]
fn responses_incomplete_stream_is_captured_as_truncated_text() {
    let dir = TempDir::new("capture-api-responses-stream");
    let upstream = Upstream::start_raw(
        "text/event-stream",
        b"data: {\"choices\":[{\"delta\":{\"content\":\"visible responses stream\",\"reasoning_content\":\"hidden responses stream reasoning\"},\"finish_reason\":null}]}\n\ndata: {\"choices\":[{\"delta\":{},\"finish_reason\":\"length\"}]}\n\ndata: [DONE]\n\n"
            .to_vec(),
    );
    let server = start_gateway(upstream.addr, &dir);
    let capture = client(&server, INSTANCE_A);
    capture.start(15).expect("start capture");
    let body = post_json(
        server.addr(),
        "/v1/responses",
        json!({
            "model": "fixture-model",
            "input": "visible responses stream request",
            "stream": true
        }),
    );
    assert!(body.contains("visible responses stream"));
    let status = wait_records(&capture, 1);
    let record = capture
        .read_request(&status.records[0].id)
        .expect("responses stream capture");
    assert_eq!(record.state, "truncated");
    assert!(record.response_truncated);
    assert!(record.response_body.contains("visible responses stream"));
    assert!(!record
        .response_body
        .contains("hidden responses stream reasoning"));
}

fn active_record(
    root: &TempDir,
    now: i64,
) -> (Arc<CaptureStore>, um_gateway::capture::CaptureDraft) {
    use um_gateway::http::{BodyRead, Headers, Request};
    let store = Arc::new(CaptureStore::new(root.path().join("capture"), 24).unwrap());
    store.start_at(INSTANCE_A, 5, now).unwrap();
    let request = Request {
        method: "POST".into(),
        target: "/v1/chat/completions".into(),
        headers: Headers::new(),
        peer_ip: "127.0.0.1".parse().unwrap(),
        request_id: INSTANCE_B.into(),
        body: BodyRead::Complete(
            serde_json::to_vec(&json!({
                "model":"fixture",
                "messages":[{"role":"user","content":"问题\npassword=fixture-private\n第二行"}]
            }))
            .unwrap(),
        ),
    };
    let draft = store.begin_current_request(&request, now).unwrap();
    (store, draft)
}

#[test]
fn late_answer_and_expired_body_are_never_shown() {
    let root = TempDir::new("capture-no-late-answer");
    let now = 1_800_000_000_000;
    let (store, draft) = active_record(&root, now);
    store.stop_at(INSTANCE_A, now + 1).unwrap();
    draft.capture_response(
        &um_gateway::http::Response::json(
            200,
            &json!({"choices":[{"message":{"content":"after-stop"}}]}),
        ),
        now + 2,
    );
    draft.finish(um_gateway::capture::CaptureState::Complete, now + 3);
    let record = store.read(INSTANCE_A, INSTANCE_B, now + 4).unwrap();
    assert_eq!(record.state, "interrupted");
    assert!(!record.response_body.contains("after-stop"));
    assert!(store
        .read(INSTANCE_A, INSTANCE_B, now + 25 * 3600_000)
        .is_err());
}

#[test]
fn visible_text_protects_credentials_across_stream_chunks_and_marks_length() {
    let root = TempDir::new("capture-stream-privacy");
    let (store, draft) = active_record(&root, 1000);
    for part in ["合成回答\nBeAr", "Er fixture-private\n", "尾部"] {
        let data = json!({"choices":[{"delta":{"content":part}}]});
        draft.capture_stream_event(format!("data: {data}\n\n").as_bytes(), 1001);
    }
    draft.capture_stream_event(
        b"data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"length\"}]}\n\ndata: [DONE]\n\n",
        1002,
    );
    draft.finish(um_gateway::capture::CaptureState::Complete, 1003);
    let record = store.read(INSTANCE_A, INSTANCE_B, 1004).unwrap();
    assert!(record.request_body.contains("问题"));
    assert!(record.response_body.contains("合成回答") && record.response_body.contains("尾部"));
    assert!(!record.request_body.contains("fixture-private"));
    assert!(!record.response_body.contains("fixture-private"));
    assert!(record.response_truncated);
    assert_eq!(record.state, "truncated");
}

#[test]
fn explicit_cleanup_preserves_foreign_json_and_rejects_mismatched_ids() {
    let root = TempDir::new("capture-known-files");
    let (store, draft) = active_record(&root, 1000);
    draft.finish(um_gateway::capture::CaptureState::Complete, 1001);
    let other = store.records_dir().join("unrelated.json");
    std::fs::write(&other, "{}").unwrap();
    let path = store.records_dir().join(format!("{INSTANCE_B}.json"));
    let mismatch = store.records_dir().join(format!("{INSTANCE_A}.json"));
    std::fs::copy(&path, &mismatch).unwrap();
    assert!(store.read(INSTANCE_A, INSTANCE_A, 1002).is_err());
    assert!(store.delete_all(INSTANCE_A, 1002).is_err());
    assert!(mismatch.is_file() && other.is_file());
}

#[test]
fn error_response_is_not_a_successful_body_or_a_source_of_diagnostics() {
    let root = TempDir::new("capture-response-error");
    let (store, draft) = active_record(&root, 1000);
    draft.capture_response(
        &um_gateway::http::Response::json(
            502,
            &json!({"error":{"message":"hidden-upstream-error"}}),
        ),
        1001,
    );
    draft.finish(um_gateway::capture::CaptureState::Complete, 1002);
    let record = store.read(INSTANCE_A, INSTANCE_B, 1003).unwrap();
    assert_eq!(record.state, "error");
    assert!(!record.response_body.contains("hidden-upstream-error"));
}

#[test]
fn capture_only_belongs_to_the_local_desktop_and_tracks_accepted_model_calls() {
    use um_gateway::config::RunMode;
    let dir = TempDir::new("capture-role");
    let config = GatewayConfig {
        candidate: true,
        role: Role::Cloud,
        desktop_instance: true,
        capture_dir: Some(dir.path().join("capture")),
        ..GatewayConfig::default()
    };
    assert!(config.validate_bind_policy().is_err());
    assert!(GatewayConfig {
        role: Role::Local,
        run_mode: RunMode::Worker,
        ..config
    }
    .validate_bind_policy()
    .is_err());

    let upstream = Upstream::start(json!({}));
    let server = start_gateway(upstream.addr, &dir);
    let capture = client(&server, INSTANCE_A);
    capture.start(15).unwrap();
    let response = ureq::request(
        "OPTIONS",
        &format!("http://{}/v1/chat/completions", server.addr()),
    )
    .call()
    .unwrap();
    assert!(response.status() < 300);
    drop(response);
    capture.stop().unwrap();
    assert!(capture.status().unwrap().records.is_empty());
}

#[test]
fn attached_gateway_ends_the_old_recording_before_the_saved_retention_is_applied() {
    let dir = TempDir::new("capture-reconnect-retention");
    let upstream = Upstream::start(json!({}));
    let server = start_gateway(upstream.addr, &dir);
    let old = client(&server, INSTANCE_A);
    old.start(5).unwrap();
    assert!(old.state().unwrap().active);
    let attached = client(&server, INSTANCE_B);
    let startup = CaptureStartup::new();
    attached.reconcile_with_retention(&startup, Some(48));
    let CaptureStartupState::Ready(state) = startup.state() else {
        panic!("重连后应有明确的正文状态")
    };
    assert!(!state.active);
    assert_eq!(state.retention_hours, 48);
    assert!(!attached.state().unwrap().active);
    attached.reconcile_with_retention(&startup, None);
    assert_eq!(attached.state().unwrap().retention_hours, 48);
}

#[path = "common/desktop_identity.rs"]
mod desktop_identity;

#[path = "common/redirect.rs"]
mod redirect;

#[test]
fn capture_client_rejects_redirects_without_contacting_the_target() {
    let body = r#"{"error":{"message":"redirect-body-marker"}}"#;
    redirect::assert_rejected(
        Some(CONTROL_TOKEN),
        "/admin/desktop/capture",
        true,
        body,
        |base| {
            CaptureClient::with_instance_id(
                base.to_owned(),
                ControlToken::parse(CONTROL_TOKEN).expect("control token"),
                INSTANCE_A,
            )
            .expect("capture client")
            .status()
            .expect_err("a redirect must never be a capture status")
        },
    );
}

#[test]
fn capture_client_rejects_a_redirect_without_location_and_a_valid_body() {
    let body = json!({
        "active": false,
        "minutes": null,
        "started_at_ms": null,
        "expires_at_ms": null,
        "remaining_seconds": null,
        "retention_hours": 24,
        "record_count": 0,
        "total_bytes": 0,
        "records": [],
        "storage_error": null
    });
    let body = serde_json::to_string(&body).expect("capture status JSON");
    redirect::assert_rejected(
        Some(CONTROL_TOKEN),
        "/admin/desktop/capture",
        false,
        &body,
        |base| {
            CaptureClient::with_instance_id(
                base.to_owned(),
                ControlToken::parse(CONTROL_TOKEN).expect("control token"),
                INSTANCE_A,
            )
            .expect("capture client")
            .status()
            .expect_err("a redirect without a destination must be rejected")
        },
    );
}
