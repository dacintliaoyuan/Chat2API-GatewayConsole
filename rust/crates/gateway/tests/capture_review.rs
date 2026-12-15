mod support;

use std::net::{IpAddr, Ipv4Addr};
use std::sync::Arc;
use std::time::Duration;

use serde_json::json;
use support::{
    client_request, start_local_gateway_with, ClientRequest, StubUpstream, TempDir, CONTROL_TOKEN,
};

use um_gateway::capture::{CaptureRecord, CaptureState, CaptureStore};
use um_gateway::http::{BodyRead, Headers, Request, Response};

const OWNER: &str = "11111111111111111111111111111111";

fn request(id: &str, content: &str) -> Request {
    Request {
        method: "POST".to_string(),
        target: "/v1/chat/completions".to_string(),
        headers: Headers::new(),
        body: BodyRead::Complete(
            serde_json::to_vec(&json!({
                "model": "fixture",
                "messages": [{"role": "user", "content": content}]
            }))
            .expect("request JSON"),
        ),
        peer_ip: IpAddr::V4(Ipv4Addr::LOCALHOST),
        request_id: id.to_string(),
    }
}

fn response(content: &str) -> Response {
    Response::json(
        200,
        &json!({
            "id": "chatcmpl-fixture",
            "choices": [{
                "message": {"role": "assistant", "content": content},
                "finish_reason": "stop"
            }]
        }),
    )
}

fn record(id: &str, created_at_ms: i64, finished_at_ms: i64) -> CaptureRecord {
    CaptureRecord {
        version: 1,
        id: id.to_string(),
        created_at_ms,
        finished_at_ms: Some(finished_at_ms),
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
    }
}

fn write_record(store: &CaptureStore, record: &CaptureRecord) {
    std::fs::write(
        store.records_dir().join(format!("{}.json", record.id)),
        serde_json::to_vec_pretty(record).expect("record JSON"),
    )
    .expect("fixture record");
}

#[test]
fn a_restart_in_the_same_millisecond_uses_a_new_session_generation() {
    let dir = TempDir::new("capture-session-generation");
    let store = Arc::new(CaptureStore::new(dir.path().join("capture"), 24).expect("capture store"));
    store.start_at(OWNER, 15, 1_000).expect("first start");
    let old = store
        .begin_current_request(
            &request("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", "old request"),
            1_000,
        )
        .expect("old request");
    old.capture_response(&response("old answer"), 1_000);
    store.stop_at(OWNER, 1_000).expect("stop");
    store.start_at(OWNER, 15, 1_000).expect("same-ms restart");
    let current = store
        .begin_current_request(
            &request("bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb", "new request"),
            1_000,
        )
        .expect("new request");
    old.finish(CaptureState::Complete, 1_001);
    current.capture_response(&response("new answer"), 1_001);
    current.finish(CaptureState::Complete, 1_002);

    let records = store.records_at(OWNER, 1_002).expect("records");
    assert_eq!(records.len(), 2);
    let old = store
        .read(OWNER, "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", 1_002)
        .expect("old record");
    assert_eq!(old.state, "interrupted");
    let current = store
        .read(OWNER, "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb", 1_002)
        .expect("current record");
    assert_eq!(current.state, "complete");
    assert!(current.response_body.contains("new answer"));
}

#[test]
fn an_invalid_start_does_not_activate_capture() {
    let dir = TempDir::new("capture-start-failure");
    let store = Arc::new(CaptureStore::new(dir.path().join("capture"), 24).expect("capture store"));
    store
        .start_at(OWNER, 7, 1_000)
        .expect_err("invalid duration");
    assert!(store
        .begin_current_request(
            &request("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", "must not capture"),
            1_000,
        )
        .is_none());
}

#[test]
fn status_does_not_scan_or_delete_records_and_an_expired_session_is_inactive() {
    let dir = TempDir::new("capture-status-no-scan");
    let root = dir.path().join("capture");
    let store = Arc::new(CaptureStore::new(root, 24).expect("capture store"));
    let now = 1_800_000_000_000;
    let old = record(
        "cccccccccccccccccccccccccccccccc",
        now - 25 * 60 * 60 * 1000,
        now - 25 * 60 * 60 * 1000 + 1,
    );
    write_record(&store, &old);
    store.refresh_index();
    store.start_at(OWNER, 5, now - 300_000).expect("start");

    let status = store.status_at(OWNER, now).expect("status");
    assert!(!status.active);
    assert_eq!(status.record_count, 1);
    assert_eq!(status.records.len(), 1);
    assert!(status.storage_error.is_none(), "{status:?}");
    assert!(
        store
            .records_dir()
            .join(format!("{}.json", old.id))
            .exists(),
        "status must not apply the desktop retention"
    );
    assert_eq!(
        store.cleanup_expired_at(now, 24).expect("explicit cleanup"),
        1
    );
}

#[test]
fn status_ignores_a_corrupt_record_and_write_failure_stays_visible() {
    let dir = TempDir::new("capture-status-error");
    let store = Arc::new(CaptureStore::new(dir.path().join("capture"), 24).expect("capture store"));
    std::fs::write(
        store
            .records_dir()
            .join("dddddddddddddddddddddddddddddddd.json"),
        "{bad",
    )
    .expect("corrupt record");
    store.start_at(OWNER, 15, 1_000).expect("start");
    let status = store
        .status_at(OWNER, 1_000)
        .expect("status ignores corrupt file");
    assert_eq!(status.record_count, 0);
    store.stop_at(OWNER, 1_000).expect("stop");

    store.start_at(OWNER, 15, 2_000).expect("restart");
    let draft = store
        .begin_current_request(
            &request("eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee", "write failure"),
            2_000,
        )
        .expect("draft");
    draft.write_failed();
    draft.finish(CaptureState::Complete, 2_001);
    let failed = store
        .read(OWNER, "eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee", 2_001)
        .expect("interrupted record");
    assert_eq!(failed.state, "interrupted");
    assert!(failed.response_truncated);

    let blocked = store
        .records_dir()
        .join("ffffffffffffffffffffffffffffffff.json");
    std::fs::create_dir(&blocked).expect("block final record path");
    let blocked_draft = store
        .begin_current_request(
            &request("ffffffffffffffffffffffffffffffff", "storage failure"),
            2_002,
        )
        .expect("blocked draft");
    blocked_draft.finish(CaptureState::Complete, 2_003);
    let status = store
        .status_at(OWNER, 2_003)
        .expect("status after write failure");
    assert!(
        status
            .storage_error
            .as_deref()
            .is_some_and(|error| error.contains("替换采集记录失败")),
        "{status:?}"
    );
}

#[test]
fn explicit_retention_cleanup_does_not_block_start_or_status() {
    let dir = TempDir::new("capture-retention-explicit");
    let store = Arc::new(CaptureStore::new(dir.path().join("capture"), 24).expect("capture store"));
    std::fs::write(
        store
            .records_dir()
            .join("99999999999999999999999999999999.json"),
        "{bad",
    )
    .expect("corrupt record");
    let now = 1_800_000_000_000;
    store
        .start_at(OWNER, 15, now)
        .expect("start ignores corrupt file");
    store
        .status_at(OWNER, now)
        .expect("status ignores corrupt file");
    store
        .stop_at(OWNER, now)
        .expect("stop ignores corrupt file");
    std::thread::sleep(Duration::from_millis(1));
}

#[test]
fn lightweight_state_omits_the_record_list() {
    let dir = TempDir::new("capture-lightweight-state");
    let store = Arc::new(CaptureStore::new(dir.path().join("capture"), 24).expect("capture store"));
    store.start_at(OWNER, 15, 1_000).expect("start");
    let state = store.status_at(OWNER, 1_000).expect("status").state_json();
    assert_eq!(state["active"], true);
    assert!(state.get("records").is_none(), "{state}");
    assert_eq!(state["record_count"], 0);
}

#[test]
fn the_loopback_state_route_omits_the_record_list() {
    let dir = TempDir::new("capture-state-route");
    let upstream = StubUpstream::start();
    let capture_dir = dir.path().join("capture");
    let gateway = start_local_gateway_with(&upstream, &dir, |config| {
        config.desktop_instance = true;
        config.capture_dir = Some(capture_dir);
    });
    let request = ClientRequest::get("/admin/desktop/capture/state")
        .header("X-Admin-Control", CONTROL_TOKEN)
        .header("X-Desktop-Capture-Instance", OWNER);
    let response = client_request(gateway.addr, &request).expect("state response");
    assert_eq!(response.status, 200);
    let state = response.json();
    assert!(state.get("records").is_none(), "{state}");
    assert_eq!(state["active"], false);
}
