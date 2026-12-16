//! Domain reads for the settings page's access info (#152).
//!
//! The tests exercise the gateway's `/admin/connection` read: missing fields
//! keep their reason and an error never fabricates an address or relays
//! credentials. They never assert private helpers.

use serde_json::json;
use um_desktop::access_info::{parse_connection, AccessInfoReader};

#[test]
fn a_connection_without_interface_type_or_hints_shows_the_reason() {
    let view = parse_connection(&json!({
        "ok": true,
        "port": 8123,
        "base_url": "http://127.0.0.1:8123/v1",
        "protocol_path": "/v1",
        "reason": "",
    }))
    .expect("connection");

    assert!(
        view.interface_type.contains("未提供"),
        "缺失接口类型必须显示原因：{}",
        view.interface_type
    );
    assert!(
        view.interface_type.contains("接口类型"),
        "缺失原因必须说明缺的是接口类型：{}",
        view.interface_type
    );
    assert_eq!(view.hints.len(), 1, "缺失 hints 必须显示一条原因");
    assert!(
        view.hints[0].contains("未提供"),
        "缺失 hints 必须显示原因：{:?}",
        view.hints
    );
    assert!(
        view.hints[0].contains("接入提示"),
        "缺失原因必须说明缺的是接入提示：{:?}",
        view.hints
    );
}

#[test]
fn a_connection_without_a_base_url_is_an_error_not_a_fabricated_address() {
    let error = parse_connection(&json!({
        "ok": true,
        "port": 8123,
        "protocol": "openai-compatible",
        "protocol_path": "/v1",
        "hints": ["有提示但没有地址"],
    }))
    .expect_err("base_url 必须存在");
    assert!(error.contains("缺少 base_url"), "{error}");
}

fn token() -> um_desktop::gateway::ControlToken {
    um_desktop::gateway::ControlToken::parse(&"ab".repeat(32)).expect("token")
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

    let listener = TcpListener::bind(("127.0.0.1", 0)).expect("fake connection server");
    let address = listener.local_addr().unwrap();
    let (sender, receiver) = channel();
    let status = status.to_string();
    let body = body.to_string();
    let handle = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("connection request");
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
fn the_reader_requests_admin_connection_with_the_control_token() {
    use um_desktop::access_info::HttpAccessInfoReader;

    let (address, request, server) = serve_once(
        "200 OK",
        r#"{"port":8123,"base_url":"http://127.0.0.1:8123/v1","protocol":"openai-compatible","protocol_path":"/v1","hints":["在客户端里填 Base URL"]}"#,
    );
    let reader = HttpAccessInfoReader::new();
    let payload = reader
        .read_connection(&format!("http://{address}"), &token())
        .expect("connection");
    assert_eq!(payload["port"], 8123);
    let request = request.recv().expect("request");
    assert!(
        request.starts_with("GET /admin/connection HTTP/1.1\r\n"),
        "{request}"
    );
    assert!(
        request.contains(&format!("X-Admin-Control: {}", token().expose())),
        "{request}"
    );
    server.join().unwrap();
}

#[test]
fn the_reader_reports_a_gateway_error_without_relaying_credentials() {
    use um_desktop::access_info::HttpAccessInfoReader;

    let (address, _request, server) = serve_once(
        "503 Service Unavailable",
        r#"{"error":{"code":"connection_info_unavailable","message":"bound address unknown","password":"super-secret"}}"#,
    );
    let reader = HttpAccessInfoReader::new();
    let error = reader
        .read_connection(&format!("http://{address}"), &token())
        .expect_err("503 must fail");
    assert!(error.contains("503"), "{error}");
    assert!(error.contains("connection_info_unavailable"), "{error}");
    assert!(!error.contains("super-secret"), "{error}");
    assert!(!error.contains("password"), "{error}");
    server.join().unwrap();
}

#[path = "common/redirect.rs"]
mod redirect;

#[test]
fn redirects_are_rejected_without_contacting_the_location_target() {
    use std::time::Duration;
    use um_desktop::access_info::HttpAccessInfoReader;
    let body = r#"{"base_url":"http://127.0.0.1:1/v1","error":{"code":"redirect-body-marker","message":"redirect-body-marker"}}"#;
    redirect::assert_rejected("/admin/connection", "HTTP", true, body, |base| {
        HttpAccessInfoReader::with_timeout(Duration::from_secs(1))
            .read_connection(base, &token())
            .expect_err("a redirect must never be a connection snapshot")
    });
}

#[test]
fn a_redirect_without_location_is_rejected_even_with_a_valid_body() {
    use std::time::Duration;
    use um_desktop::access_info::HttpAccessInfoReader;
    let body = r#"{"port":12345,"base_url":"http://127.0.0.1:12345/v1","protocol":"openai-compatible","protocol_path":"/v1","hints":["redirect-body-marker"]}"#;
    redirect::assert_rejected("/admin/connection", "HTTP", false, body, |base| {
        HttpAccessInfoReader::with_timeout(Duration::from_secs(1))
            .read_connection(base, &token())
            .expect_err("a redirect without a destination must be rejected")
    });
}
