//! Domain reads for the settings page's context probes (#154).
//!
//! The tests exercise the snapshot parser, the batch selection, the run/stop
//! actions and a fake admin read/write seam. They never assert private helpers.

use serde_json::{json, Value};

use um_desktop::gateway::ControlToken;
use um_desktop::models::{
    parse_catalog, parse_probe_snapshot, probe_failure, CatalogView, ProbeClient,
};
use um_desktop::overview::Tone;

fn token() -> ControlToken {
    ControlToken::parse(&"ab".repeat(32)).expect("token")
}

fn catalog() -> CatalogView {
    parse_catalog(&json!({
        "models": [
            {"id": "fixture-model-a", "name": "Fixture A"},
            {"id": "fixture-model-b", "name": "Fixture B"},
            {"id": "fixture-model-c", "name": "Fixture C"},
        ],
    }))
    .expect("catalog")
}

fn snapshot() -> Value {
    json!({
        "status": "ok",
        "running": true,
        "stop_requested": false,
        "queue": [{"model_id": "fixture-model-b", "status": "pending"}],
        "records": [
            {
                "model_id": "fixture-model-a",
                "status": "running",
                "attempts": 2,
                "last_run": "2026-11-23T10:00:00Z",
                "history": [],
            },
            {
                "model_id": "fixture-model-c",
                "status": "verified",
                "observed_floor": 256000,
                "attempts": 4,
                "last_run": "2026-11-23T10:01:00Z",
                "last_success": "2026-11-23T10:01:00Z",
                "history": [{
                    "status": "verified",
                    "observed_floor": 256000,
                    "last_run": "2026-11-23T10:01:00Z",
                    "reason": "probe_completed",
                }],
            },
            {
                "model_id": "fixture-model-d",
                "status": "failed",
                "observed_ceiling": 64000,
                "attempts": 2,
                "last_run": "2026-11-23T10:02:00Z",
                "last_error": "ContextLimitRefused",
                "history": [{
                    "status": "failed",
                    "observed_ceiling": 64000,
                    "last_error": "ContextLimitRefused",
                    "last_run": "2026-11-23T10:02:00Z",
                }],
            },
        ],
        "steps": [4000, 16000, 64000, 256000],
        "budget": {"max_requests": 20, "max_tokens": 64},
    })
}

fn probe_view() -> um_desktop::models::ProbeView {
    parse_probe_snapshot(
        &snapshot(),
        Some(&[
            "fixture-model-a".to_string(),
            "fixture-model-b".to_string(),
            "fixture-model-c".to_string(),
            "fixture-model-d".to_string(),
        ]),
        Some(&catalog()),
    )
    .expect("probe view")
}

#[test]
fn the_snapshot_reports_queue_progress_budget_and_results() {
    let view = probe_view();
    assert!(
        view.status.contains("正在执行上下文探测"),
        "{}",
        view.status
    );
    assert_eq!(view.progress, "已完成 2/4 · 排队 1");
    assert_eq!(view.budget, "请求预算：最多 20 次 · 每次最多 64 Token");
    assert_eq!(view.rows.len(), 4);

    assert_eq!(view.rows[0].state, "测试中");
    assert_eq!(view.rows[0].name, "Fixture A");
    assert_eq!(view.rows[1].state, "等待中");
    assert_eq!(view.rows[1].summary, "排在后面");
    assert_eq!(view.rows[2].state, "已验证");
    assert!(view.rows[2].summary.contains("≥256,000 Token"));
    assert_eq!(view.rows[3].state, "未通过");
    assert!(view.rows[3].summary.contains("上限 64,000 Token"));
    assert!(
        view.rows[3].summary.contains("ContextLimitRefused"),
        "{}",
        view.rows[3].summary
    );

    assert_eq!(view.history.len(), 2);
    assert_eq!(view.history[0].model, "fixture-model-d");
    assert_eq!(view.history[0].result, "未通过");
    assert!(view.history[0].summary.contains("ContextLimitRefused"));
    assert_eq!(view.history[1].model, "fixture-model-c");
    assert_eq!(view.history[1].result, "已验证");
}

#[test]
fn missing_budget_and_result_fields_are_unavailable_not_zero() {
    let view = parse_probe_snapshot(
        &json!({
            "running": false,
            "queue": [],
            "records": [
                {"model_id": "fixture-model-a", "status": "verified"},
                {"model_id": "fixture-model-b", "status": "failed", "last_error": "HTTP500"},
            ],
            "budget": {"max_requests": null, "max_tokens": null},
        }),
        None,
        None,
    )
    .expect("probe view");

    assert_eq!(view.budget, "请求预算：不可用");
    assert!(!view.budget.contains("0 "), "{}", view.budget);
    assert!(
        view.rows[0].summary.contains("不可用"),
        "{}",
        view.rows[0].summary
    );
    assert!(
        view.rows[1].summary.contains("上限不可用"),
        "{}",
        view.rows[1].summary
    );
    assert!(view.rows[1].summary.contains("HTTP500"));
    assert!(!view.rows[0].summary.contains("0 Token"));
}

#[test]
fn a_stopped_batch_marks_unstarted_models_cancelled() {
    let view = parse_probe_snapshot(
        &json!({
            "running": false,
            "stop_requested": true,
            "queue": [],
            "records": [
                {
                    "model_id": "fixture-model-a",
                    "status": "verified",
                    "observed_floor": 256000,
                    "history": [],
                },
                {
                    "model_id": "fixture-model-b",
                    "status": "cancelled",
                    "last_error": "stopped_by_user",
                    "history": [{"status": "cancelled", "last_error": "stopped_by_user"}],
                },
                {
                    "model_id": "fixture-model-c",
                    "status": "cancelled",
                    "last_error": "stopped_by_user",
                    "history": [{"status": "cancelled", "last_error": "stopped_by_user"}],
                },
            ],
            "budget": {"max_requests": 20, "max_tokens": 64},
        }),
        Some(&[
            "fixture-model-a".to_string(),
            "fixture-model-b".to_string(),
            "fixture-model-c".to_string(),
        ]),
        None,
    )
    .expect("probe view");

    assert!(
        view.status.contains("已请求停止") || view.status.contains("已停止"),
        "{}",
        view.status
    );
    assert_eq!(view.rows[1].state, "已取消");
    assert!(
        view.rows[1].summary.contains("停止后续探测"),
        "{}",
        view.rows[1].summary
    );
    assert_eq!(view.rows[2].state, "已取消");
    assert_eq!(view.progress, "已完成 3/3 · 排队 0");
    assert!(view
        .history
        .iter()
        .any(|row| row.result == "已取消" && row.summary.contains("停止后续探测")));
}

#[test]
fn a_malformed_snapshot_is_an_error_not_an_empty_history() {
    let missing_records = parse_probe_snapshot(&json!({"running": false, "queue": []}), None, None)
        .expect_err("records must be an array");
    assert!(missing_records.contains("格式无效"), "{missing_records}");

    let row_without_id = parse_probe_snapshot(
        &json!({"running": false, "queue": [], "records": [{"status": "verified"}]}),
        None,
        None,
    )
    .expect_err("a probe record needs a model id");
    assert!(row_without_id.contains("缺少模型 ID"), "{row_without_id}");
}

#[test]
fn a_failed_snapshot_read_keeps_the_rows_and_keeps_the_reason() {
    let previous = probe_view();
    let failed = probe_failure("connection refused".to_string(), Some(&previous));
    assert_eq!(failed.rows, previous.rows);
    assert_eq!(failed.history, previous.history);
    assert!(failed
        .status
        .contains("读取上下文探测失败：connection refused"));
    assert_eq!(failed.tone, Tone::Bad);
    assert_eq!(failed.budget, previous.budget);
}

fn serve_once(
    status: &str,
    body: &str,
) -> (
    std::net::SocketAddr,
    std::sync::mpsc::Receiver<String>,
    std::thread::JoinHandle<()>,
) {
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::mpsc::channel;

    let listener = TcpListener::bind(("127.0.0.1", 0)).expect("fake probe server");
    let address = listener.local_addr().unwrap();
    let (sender, receiver) = channel();
    let status = status.to_string();
    let body = body.to_string();
    let handle = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("probe request");
        let mut buffer = Vec::new();
        let mut chunk = [0u8; 1024];
        loop {
            let read = stream.read(&mut chunk).expect("read request");
            if read == 0 {
                break;
            }
            buffer.extend_from_slice(&chunk[..read]);
            let text = String::from_utf8_lossy(&buffer);
            if let Some(head_end) = text.find("\r\n\r\n") {
                let content_length = text[..head_end]
                    .lines()
                    .find_map(|line| {
                        line.to_ascii_lowercase()
                            .strip_prefix("content-length:")
                            .and_then(|value| value.trim().parse::<usize>().ok())
                    })
                    .unwrap_or(0);
                if buffer.len() >= head_end + 4 + content_length {
                    break;
                }
            }
        }
        sender
            .send(String::from_utf8_lossy(&buffer).into_owned())
            .expect("send request");
        let response = format!(
            "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        stream
            .write_all(response.as_bytes())
            .expect("write response");
    });
    (address, receiver, handle)
}

#[test]
fn the_probe_client_reads_the_admin_snapshot_with_the_control_token() {
    use um_desktop::models::HttpProbeClient;

    let (address, request, server) = serve_once(
        "200 OK",
        r#"{"running":false,"queue":[],"records":[],"budget":{"max_requests":20,"max_tokens":64}}"#,
    );
    let client = HttpProbeClient::new();
    let token = token();
    let payload = client
        .read_probes(&format!("http://{address}"), &token)
        .expect("snapshot");
    assert_eq!(payload["running"], json!(false));
    let request = request.recv().expect("request");
    assert!(
        request.starts_with("GET /admin/model-context/probes HTTP/1.1\r\n"),
        "{request}"
    );
    assert!(
        request.contains(&format!("X-Admin-Control: {}", token.expose())),
        "{request}"
    );
    server.join().unwrap();
}

#[test]
fn the_probe_client_posts_the_selected_models() {
    use um_desktop::models::HttpProbeClient;

    let (address, request, server) =
        serve_once("202 Accepted", r#"{"status":"started","queued":1}"#);
    let client = HttpProbeClient::new();
    let token = token();
    let models = vec!["fixture-model-a".to_string()];
    let payload = client
        .start_probes(&format!("http://{address}"), &token, &models)
        .expect("start");
    assert_eq!(payload["status"], json!("started"));
    let request = request.recv().expect("request");
    assert!(
        request.starts_with("POST /admin/model-context/probes HTTP/1.1\r\n"),
        "{request}"
    );
    assert!(
        request.contains(&format!("X-Admin-Control: {}", token.expose())),
        "{request}"
    );
    let body = request.split("\r\n\r\n").nth(1).expect("request body");
    assert!(body.contains("fixture-model-a"), "{body}");
    server.join().unwrap();
}

#[test]
fn the_probe_client_deletes_to_stop_the_batch() {
    use um_desktop::models::HttpProbeClient;

    let (address, request, server) =
        serve_once("200 OK", r#"{"status":"stopping","stopped":true}"#);
    let client = HttpProbeClient::new();
    let token = token();
    let payload = client
        .stop_probes(&format!("http://{address}"), &token)
        .expect("stop");
    assert_eq!(payload["stopped"], json!(true));
    let request = request.recv().expect("request");
    assert!(
        request.starts_with("DELETE /admin/model-context/probes HTTP/1.1\r\n"),
        "{request}"
    );
    assert!(
        request.contains(&format!("X-Admin-Control: {}", token.expose())),
        "{request}"
    );
    server.join().unwrap();
}
