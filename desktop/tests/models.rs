//! Domain reads for the settings page's UM model catalog (#153).
//!
//! The tests exercise the read/refresh state machine: the catalog rows, the
//! status copy and the empty/stale states. They never assert private helpers.

use serde_json::{json, Value};

use um_desktop::models::parse_catalog;

#[test]
fn the_catalog_parses_names_context_efforts_and_last_test() {
    let view = parse_catalog(&json!({
        "models": [
            {
                "id": "fixture-model-a",
                "name": "Fixture A",
                "context": 128000,
                "context_known": true,
                "efforts": ["low", "high"],
                "default_effort": "high",
                "last_test": {
                    "status": "verified",
                    "observed_floor": 256000,
                    "last_run": "2026-11-22T10:00:00Z",
                },
            },
            {
                "id": "fixture-model-b",
                "name": "Fixture B",
                "context": null,
                "context_known": false,
                "efforts": [],
                "default_effort": null,
                "last_test": null,
            },
        ],
    }))
    .expect("catalog");

    assert_eq!(view.models.len(), 2);
    let first = &view.models[0];
    assert_eq!(first.id, "fixture-model-a");
    assert_eq!(first.name, "Fixture A");
    assert_eq!(first.context, "128,000 Token");
    assert_eq!(first.efforts, "low · high（默认 high）");
    assert!(first.last_test.contains("已验证"));
    assert!(first.last_test.contains("≥256,000 Token"));
    assert!(first.detail.contains("模型 ID：fixture-model-a"));
    assert!(first.detail.contains("上下文：128,000 Token"));
    assert!(first.detail.contains("思考档位：low · high（默认 high）"));
    assert!(first.detail.contains("最近测试：已验证"));

    let second = &view.models[1];
    assert_eq!(second.id, "fixture-model-b");
    assert_eq!(second.context, "未知");
    assert_eq!(second.efforts, "未知");
    assert_eq!(second.last_test, "未测");
    assert!(second.detail.contains("上下文：未知"));
    assert!(second.detail.contains("思考档位：未知"));
    assert!(second.detail.contains("最近测试：未测"));
}

use std::sync::Mutex;

use um_desktop::gateway::ControlToken;
use um_desktop::models::{refresh_catalog, CatalogReader, CatalogView};
use um_desktop::overview::Tone;

struct FakeReader {
    result: Result<Value, String>,
    calls: Mutex<Vec<(String, bool)>>,
}

impl FakeReader {
    fn new(result: Result<Value, String>) -> Self {
        Self {
            result,
            calls: Mutex::new(Vec::new()),
        }
    }
}

impl CatalogReader for FakeReader {
    fn read_catalog(
        &self,
        base_url: &str,
        _token: &ControlToken,
        fresh: bool,
    ) -> Result<Value, String> {
        self.calls
            .lock()
            .expect("calls poisoned")
            .push((base_url.to_string(), fresh));
        self.result.clone()
    }
}

fn token() -> ControlToken {
    ControlToken::parse(&"ab".repeat(32)).expect("token")
}

fn catalog(models: Value) -> CatalogView {
    parse_catalog(&json!({ "models": models })).expect("catalog")
}

#[test]
fn a_failed_refresh_keeps_the_previous_rows_and_marks_them_stale() {
    let previous = catalog(json!([
        {"id": "fixture-model-a", "name": "Fixture A", "context": 128000, "efforts": ["low"]},
    ]));
    let reader = FakeReader::new(Err("upstream 503".to_string()));
    let refreshed = refresh_catalog(&reader, "http://127.0.0.1:7999", &token(), Some(&previous));
    assert_eq!(refreshed.models, previous.models);
    assert!(refreshed.stale);
    assert!(
        refreshed.status.contains("刷新失败"),
        "{}",
        refreshed.status
    );
    assert!(refreshed.status.contains("已过期"), "{}", refreshed.status);
    assert_eq!(refreshed.tone, Tone::Bad);
    assert_eq!(
        reader.calls.lock().expect("calls poisoned").as_slice(),
        [("http://127.0.0.1:7999".to_string(), true)]
    );
}

#[test]
fn a_successful_refresh_replaces_the_rows_and_clears_the_stale_mark() {
    let previous = CatalogView {
        status: "刷新失败：upstream 503；下表仍是上次取到的目录，已过期。".to_string(),
        tone: Tone::Bad,
        stale: true,
        empty: false,
        models: catalog(json!([
            {"id": "fixture-model-old", "name": "Old"},
        ]))
        .models,
    };
    let reader = FakeReader::new(Ok(json!({
        "models": [
            {"id": "fixture-model-a", "name": "Fixture A"},
            {"id": "fixture-model-b", "name": "Fixture B"},
        ],
    })));
    let refreshed = refresh_catalog(&reader, "http://127.0.0.1:7999", &token(), Some(&previous));
    assert_eq!(refreshed.models.len(), 2);
    assert_eq!(refreshed.models[0].id, "fixture-model-a");
    assert!(!refreshed.stale);
    assert_eq!(refreshed.tone, Tone::Good);
    assert!(
        refreshed.status.contains("已从 UM 取到最新目录"),
        "{}",
        refreshed.status
    );
    assert!(!refreshed.status.contains("已过期"), "{}", refreshed.status);
}

#[test]
fn an_empty_catalog_replaces_the_previous_rows_and_says_no_models() {
    let previous = catalog(json!([
        {"id": "fixture-model-a", "name": "Fixture A"},
    ]));
    let reader = FakeReader::new(Ok(json!({ "models": [] })));
    let refreshed = refresh_catalog(&reader, "http://127.0.0.1:7999", &token(), Some(&previous));
    assert!(refreshed.models.is_empty());
    assert!(!refreshed.stale);
    assert!(refreshed.status.contains("无模型"), "{}", refreshed.status);
}

#[test]
fn a_failed_first_read_keeps_the_reason_and_has_no_stale_table() {
    let reader = FakeReader::new(Err("connection refused".to_string()));
    let refreshed = refresh_catalog(&reader, "http://127.0.0.1:7999", &token(), None);
    assert!(refreshed.models.is_empty());
    assert!(!refreshed.stale);
    assert_eq!(refreshed.tone, Tone::Bad);
    assert!(
        refreshed.status.contains("刷新失败：connection refused"),
        "{}",
        refreshed.status
    );
    assert!(!refreshed.status.contains("已过期"), "{}", refreshed.status);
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

    let listener = TcpListener::bind(("127.0.0.1", 0)).expect("fake catalog server");
    let address = listener.local_addr().unwrap();
    let (sender, receiver) = channel();
    let status = status.to_string();
    let body = body.to_string();
    let handle = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("catalog request");
        let mut buffer = Vec::new();
        let mut chunk = [0u8; 1024];
        loop {
            let read = stream.read(&mut chunk).expect("read request");
            if read == 0 {
                break;
            }
            buffer.extend_from_slice(&chunk[..read]);
            if String::from_utf8_lossy(&buffer).contains("\r\n\r\n") {
                break;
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
fn the_reader_requests_the_strict_fresh_catalog_with_the_control_token() {
    use um_desktop::models::HttpCatalogReader;

    let (address, request, server) = serve_once(
        "200 OK",
        r#"{"models":[{"id":"fixture-model-a","name":"Fixture A"}]}"#,
    );
    let reader = HttpCatalogReader::new();
    let token = token();
    let payload = reader
        .read_catalog(&format!("http://{address}"), &token, true)
        .expect("catalog");
    assert_eq!(payload["models"].as_array().expect("models").len(), 1);
    let request = request.recv().expect("request");
    assert!(
        request.starts_with("GET /admin/models?fresh=1 HTTP/1.1\r\n"),
        "{request}"
    );
    assert!(
        request.contains(&format!("X-Admin-Control: {}", token.expose())),
        "{request}"
    );
    server.join().unwrap();
}

#[test]
fn the_reader_reports_a_gateway_error_without_relaying_credentials() {
    use um_desktop::models::HttpCatalogReader;

    let (address, _request, server) = serve_once(
        "403 Forbidden",
        r#"{"error":{"code":"control_denied","message":"control_denied_token","password":"super-secret"}}"#,
    );
    let reader = HttpCatalogReader::new();
    let error = reader
        .read_catalog(&format!("http://{address}"), &token(), true)
        .expect_err("403 must fail");
    assert!(error.contains("403"), "{error}");
    assert!(error.contains("control_denied_token"), "{error}");
    assert!(!error.contains("super-secret"), "{error}");
    assert!(!error.contains("password"), "{error}");
    server.join().unwrap();
}
