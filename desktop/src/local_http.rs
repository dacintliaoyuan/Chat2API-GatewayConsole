//! Local gateway requests are bound to the selected endpoint. A redirect
//! cannot provide a status, an address or an alternative control endpoint.

use std::io::{self, Read};
use std::time::Duration;
use um_gateway::desktop_identity::{Challenge, CHALLENGE_HEADER, PROOF_HEADER};

fn unconfirmed() -> ureq::Error {
    io::Error::new(io::ErrorKind::PermissionDenied, UnconfirmedInstance).into()
}

/// Check the proof before parsing or relaying anything sent by the listener.
/// A normal /health response alone does not establish the instance's identity.
pub(crate) fn verified_health(
    probe: &ureq::Agent,
    base: &str,
    token: &str,
) -> Result<ureq::Response, ureq::Error> {
    let challenge = Challenge::generate().map_err(|_| unconfirmed())?;
    let response = probe
        .get(&format!("{}/health", base.trim_end_matches('/')))
        .set(CHALLENGE_HEADER, challenge.value())
        .call()
        .map_err(|error| match error {
            ureq::Error::Status(..) => unconfirmed(),
            transport => transport,
        })?;
    let mut proofs = response.all(PROOF_HEADER).into_iter();
    if response.status() == 200
        && proofs
            .next()
            .is_some_and(|proof| challenge.accepts(token, proof))
        && proofs.next().is_none()
    {
        Ok(response)
    } else {
        Err(unconfirmed())
    }
}

use serde::de::DeserializeOwned;
use serde_json::Value;

pub(crate) fn agent(timeout: Duration) -> ureq::Agent {
    // A long streaming timeout should not make verifying a local listener slow.
    // The probe has no control header, cookies, request body or redirect target.
    let probe = ureq::AgentBuilder::new()
        .timeout(timeout.min(Duration::from_secs(2)))
        .redirects(0)
        .build();
    ureq::AgentBuilder::new()
        .timeout(timeout)
        .redirects(0)
        .middleware(
            move |request: ureq::Request, next: ureq::MiddlewareNext<'_>| {
                if let Some(token) = request.header("X-Admin-Control") {
                    let target = request.request_url()?;
                    let url = target.as_url();
                    if target.scheme() != "http"
                        || target.host() != "127.0.0.1"
                        || !url.username().is_empty()
                        || url.password().is_some()
                    {
                        return Err(unconfirmed());
                    }
                    let port = url.port_or_known_default().ok_or_else(unconfirmed)?;
                    verified_health(&probe, &format!("http://127.0.0.1:{port}"), token)?;
                }
                let response = next.handle(request)?;
                let status = response.status();
                // ureq 2 returns 3xx as Ok when redirect following is disabled.
                // Replace it with a status-only error so the redirect body can never
                // be parsed as a successful payload or an error reason.
                if (300..400).contains(&status) {
                    let rejected = ureq::Response::new(status, "Redirect refused", "")?;
                    return Err(ureq::Error::Status(status, rejected));
                }
                Ok(response)
            },
        )
        .build()
}

/// Only an explicit identity check failure carries this marker. Ordinary
/// socket errors (including OS permission failures) keep their own meaning.
#[derive(Debug)]
pub(crate) struct UnconfirmedInstance;

impl std::fmt::Display for UnconfirmedInstance {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("未能确认本机网关归属，未发送管理请求")
    }
}

impl std::error::Error for UnconfirmedInstance {}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TransportError {
    UnconfirmedInstance,
    Timeout,
    Refused,
    Interrupted,
    Other,
}

impl TransportError {
    pub(crate) fn message(self) -> String {
        match self {
            Self::UnconfirmedInstance => UnconfirmedInstance.to_string(),
            Self::Timeout => "连接本机网关超时".to_string(),
            Self::Refused => "无法连接本机网关（连接被拒绝）".to_string(),
            Self::Interrupted => "本机网关连接中断".to_string(),
            Self::Other => "无法连接本机网关".to_string(),
        }
    }
}

pub(crate) fn is_timeout_kind(kind: std::io::ErrorKind) -> bool {
    matches!(
        kind,
        std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BodyReadError {
    Timeout,
    Interrupted,
    Truncated,
    InvalidJson,
}

impl BodyReadError {
    pub(crate) fn message(self, invalid_json: &str) -> String {
        match self {
            Self::Timeout => "读取响应超时".to_string(),
            Self::Interrupted => "响应未完整接收（连接中断）".to_string(),
            Self::Truncated => "响应未完整接收（响应体被截断）".to_string(),
            Self::InvalidJson => invalid_json.to_string(),
        }
    }
}

fn io_read_error(kind: io::ErrorKind) -> BodyReadError {
    if is_timeout_kind(kind) {
        BodyReadError::Timeout
    } else if kind == io::ErrorKind::UnexpectedEof {
        BodyReadError::Truncated
    } else {
        BodyReadError::Interrupted
    }
}

pub(crate) fn body_io_error(error: &io::Error) -> BodyReadError {
    io_read_error(error.kind())
}

fn read_json_reader<R: Read, T: DeserializeOwned>(reader: R) -> Result<T, BodyReadError> {
    serde_json::from_reader(reader).map_err(|error| match error.io_error_kind() {
        Some(kind) => io_read_error(kind),
        None => BodyReadError::InvalidJson,
    })
}

pub(crate) fn read_json<T: DeserializeOwned>(response: ureq::Response) -> Result<T, BodyReadError> {
    read_json_reader(response.into_reader())
}

pub(crate) fn transport_error(error: &ureq::Transport) -> TransportError {
    use std::error::Error;
    let mut io_kind = None;
    let mut unconfirmed = false;
    let mut source = error.source();
    while let Some(current) = source {
        if current.is::<UnconfirmedInstance>() {
            unconfirmed = true;
        }
        if let Some(io) = current.downcast_ref::<std::io::Error>() {
            if io
                .get_ref()
                .is_some_and(|inner| inner.is::<UnconfirmedInstance>())
            {
                unconfirmed = true;
            }
            if io_kind.is_none() {
                io_kind = Some(io.kind());
            }
        }
        source = current.source();
    }
    if unconfirmed {
        return TransportError::UnconfirmedInstance;
    }
    match io_kind {
        Some(kind) if is_timeout_kind(kind) => TransportError::Timeout,
        Some(std::io::ErrorKind::ConnectionRefused) => TransportError::Refused,
        Some(
            std::io::ErrorKind::ConnectionReset
            | std::io::ErrorKind::ConnectionAborted
            | std::io::ErrorKind::UnexpectedEof
            | std::io::ErrorKind::BrokenPipe
            | std::io::ErrorKind::NotConnected,
        ) => TransportError::Interrupted,
        _ => TransportError::Other,
    }
}

pub(crate) fn redirect_error(status: u16) -> String {
    format!("已拒绝重定向（HTTP {status}）")
}

fn known_error_code(status: u16, body: &Value) -> Option<&'static str> {
    let code = match body.get("error") {
        Some(Value::String(code)) => code.as_str(),
        Some(Value::Object(error)) => error.get("code").and_then(Value::as_str)?,
        _ => return None,
    };
    match (status, code) {
        (400, "invalid_request") => Some("invalid_request"),
        (400, "invalid_json") => Some("invalid_json"),
        (400, "invalid_body") => Some("invalid_body"),
        (400, "invalid_content_length") => Some("invalid_content_length"),
        (400, "incomplete_body") => Some("incomplete_body"),
        (400, "content_type_required") => Some("content_type_required"),
        (400, "unsupported_body_encoding") => Some("unsupported_body_encoding"),
        (400, "invalid_capture_duration") => Some("invalid_capture_duration"),
        (400, "invalid_capture_retention") => Some("invalid_capture_retention"),
        (401, "um_login_required") => Some("um_login_required"),
        // A legacy reply can put a more specific, fixed code in the nested
        // message. A generic denial alone does not identify a bad token.
        (403, "control_denied") => Some(
            match body.pointer("/error/message").and_then(Value::as_str) {
                Some("control_denied_token") => "control_denied_token",
                Some("control_denied_endpoint") => "control_denied_endpoint",
                _ => "control_denied",
            },
        ),
        (403, "control_denied_endpoint") => Some("control_denied_endpoint"),
        (403, "control_denied_token") => Some("control_denied_token"),
        (403, "desktop_login_only") => Some("desktop_login_only"),
        (404, "capture_not_found") => Some("capture_not_found"),
        (404, "unknown_path") => Some("unknown_path"),
        (405, "method_not_allowed") => Some("method_not_allowed"),
        (409, "probe_run_in_progress") => Some("probe_run_in_progress"),
        (409, "login_round_stale") => Some("login_round_stale"),
        (409, "login_round_not_verified") => Some("login_round_not_verified"),
        (409, "login_credentials_not_prepared") => Some("login_credentials_not_prepared"),
        (409, "login_credentials_expired") => Some("login_credentials_expired"),
        (409, "desktop_drain_conflict") => Some("desktop_drain_conflict"),
        (409, "desktop_port_switch_in_progress") => Some("desktop_port_switch_in_progress"),
        (413, "payload_too_large") => Some("payload_too_large"),
        (413, "request_too_large") => Some("request_too_large"),
        (415, "unsupported_content_encoding") => Some("unsupported_content_encoding"),
        (500, "capture_corrupt") => Some("capture_corrupt"),
        (500, "capture_storage_error") => Some("capture_storage_error"),
        (500, "probe_runner_unavailable") => Some("probe_runner_unavailable"),
        (500, "internal_error") => Some("internal_error"),
        (501, "not_implemented") => Some("not_implemented"),
        (502, "models_unavailable") => Some("models_unavailable"),
        (503, "connection_info_unavailable") => Some("connection_info_unavailable"),
        (503, "service_start_failed") => Some("service_start_failed"),
        (503, "desktop_queue_full") => Some("desktop_queue_full"),
        (503, "control_denied") => Some("control_denied"),
        (503, "control_denied_token") => Some("control_denied_token"),
        _ => None,
    }
}

fn gateway_http_error(status: u16, code: Option<&str>) -> String {
    match code {
        Some(code) => format!("本机网关返回 HTTP {status}（{code}）"),
        None => format!("本机网关返回 HTTP {status}"),
    }
}

pub(crate) fn response_failure(
    status: u16,
    response: ureq::Response,
) -> (String, Option<&'static str>) {
    let code = read_json::<Value>(response)
        .ok()
        .and_then(|body| known_error_code(status, &body));
    (gateway_http_error(status, code), code)
}

pub(crate) fn request_error(_url: &str, error: ureq::Error) -> String {
    match error {
        ureq::Error::Status(status, _) if (300..400).contains(&status) => redirect_error(status),
        ureq::Error::Status(status, response) => response_failure(status, response).0,
        ureq::Error::Transport(error) => transport_error(&error).message(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Error, ErrorKind, Read, Write};
    use std::net::TcpListener;
    use std::thread;

    #[test]
    fn generic_access_denial_does_not_invent_a_bad_token() {
        let denial = |error| known_error_code(403, &serde_json::json!({ "error": error }));
        assert_eq!(
            denial(serde_json::json!("control_denied")),
            Some("control_denied")
        );
        for (message, expected) in [
            ("control_denied_token", "control_denied_token"),
            ("control_denied_endpoint", "control_denied_endpoint"),
            (
                "control_denied_token?debug=fixture-private",
                "control_denied",
            ),
            ("fixture-private", "control_denied"),
        ] {
            assert_eq!(
                denial(serde_json::json!({ "code": "control_denied", "message": message })),
                Some(expected)
            );
        }
        assert_eq!(
            denial(serde_json::json!({ "code": "other", "message": "control_denied_token" })),
            None
        );
    }

    struct ErrorReader(ErrorKind);

    impl Read for ErrorReader {
        fn read(&mut self, _: &mut [u8]) -> std::io::Result<usize> {
            Err(Error::new(self.0, "fixture-io-response-secret"))
        }
    }

    #[test]
    fn request_error_keeps_timeout_refusal_interruption_http_and_marker_distinct() {
        let url = "http://127.0.0.1:0/admin/models?fresh=1&proof=fixture-proof-secret";
        for (kind, expected) in [
            (std::io::ErrorKind::TimedOut, "连接本机网关超时"),
            (std::io::ErrorKind::WouldBlock, "连接本机网关超时"),
            (
                std::io::ErrorKind::ConnectionRefused,
                "无法连接本机网关（连接被拒绝）",
            ),
            (std::io::ErrorKind::ConnectionReset, "本机网关连接中断"),
            (std::io::ErrorKind::ConnectionAborted, "本机网关连接中断"),
            (std::io::ErrorKind::UnexpectedEof, "本机网关连接中断"),
            (std::io::ErrorKind::BrokenPipe, "本机网关连接中断"),
            (std::io::ErrorKind::PermissionDenied, "无法连接本机网关"),
            (std::io::ErrorKind::InvalidData, "无法连接本机网关"),
        ] {
            let error: ureq::Error =
                std::io::Error::new(kind, "fixture-raw-transport-secret").into();
            let reason = request_error(url, error);
            assert_eq!(reason, expected, "{kind:?}");
            for leaked in [
                "127.0.0.1",
                "/admin/models",
                "fresh=1",
                "proof",
                "fixture-proof-secret",
                "fixture-raw-transport-secret",
                "Network Error",
                "PermissionDenied",
            ] {
                assert!(!reason.contains(leaked), "{leaked} leaked in {reason}");
            }
        }

        let error: ureq::Error =
            std::io::Error::new(std::io::ErrorKind::PermissionDenied, UnconfirmedInstance).into();
        let reason = request_error(url, error);
        assert_eq!(reason, UnconfirmedInstance.to_string());
        for leaked in [
            "127.0.0.1",
            "/admin/models",
            "fresh=1",
            "proof",
            "fixture-proof-secret",
            "无法连接",
            "连接被拒绝",
            "超时",
            "PermissionDenied",
            "Network Error",
        ] {
            assert!(!reason.contains(leaked), "{leaked} leaked in {reason}");
        }

        let response = ureq::Response::new(302, "Found", "").unwrap();
        assert_eq!(
            request_error(url, ureq::Error::Status(302, response)),
            "已拒绝重定向（HTTP 302）"
        );
        let response = ureq::Response::new(503, "Service Unavailable", "").unwrap();
        let reason = request_error(url, ureq::Error::Status(503, response));
        assert_eq!(reason, "本机网关返回 HTTP 503");
        for leaked in [
            "127.0.0.1",
            "/admin/models",
            "fresh=1",
            "proof",
            "fixture-proof-secret",
            "status code",
        ] {
            assert!(!reason.contains(leaked), "{leaked} leaked in {reason}");
        }
    }

    #[test]
    fn real_connect_refusal_uses_the_io_source_kind() {
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let address = listener.local_addr().unwrap();
        drop(listener);
        let url = format!("http://{address}/health");
        let error = agent(Duration::from_secs(1))
            .get(&url)
            .call()
            .expect_err("closed loopback port must fail");
        let ureq::Error::Transport(transport) = error else {
            panic!("expected a transport error, got {error:?}");
        };
        assert_eq!(transport.kind(), ureq::ErrorKind::ConnectionFailed);
        assert_eq!(transport_error(&transport), TransportError::Refused);
        assert_eq!(
            request_error(&url, ureq::Error::Transport(transport)),
            "无法连接本机网关（连接被拒绝）"
        );
    }

    #[test]
    fn json_read_distinguishes_short_body_reset_and_syntax_errors() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let address = listener.local_addr().unwrap();
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut request = [0u8; 1024];
            let _ = stream.read(&mut request);
            stream
                .write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Length: 64\r\nConnection: close\r\n\r\n\
                      {\"secret\":\"fixture-truncated-response-secret\"}",
                )
                .unwrap();
            stream.flush().unwrap();
        });
        let response = agent(Duration::from_secs(2))
            .get(&format!(
                "http://{address}/admin/models?proof=fixture-proof-secret"
            ))
            .call()
            .unwrap();
        let truncated = read_json::<Value>(response).unwrap_err();
        assert_eq!(truncated, BodyReadError::Truncated);
        let message = truncated.message("模型目录不是有效 JSON");
        assert!(message.contains("响应未完整接收"), "{message}");
        assert!(message.contains("截断"), "{message}");
        assert!(!message.contains("无效 JSON"), "{message}");
        for leaked in [
            "127.0.0.1",
            "proof=fixture-proof-secret",
            "fixture-truncated-response-secret",
        ] {
            assert!(!message.contains(leaked), "{leaked} leaked in {message}");
        }
        server.join().unwrap();

        let interrupted =
            read_json_reader::<_, Value>(ErrorReader(ErrorKind::ConnectionReset)).unwrap_err();
        assert_eq!(interrupted, BodyReadError::Interrupted);
        let message = interrupted.message("模型目录不是有效 JSON");
        assert!(message.contains("响应未完整接收"), "{message}");
        assert!(message.contains("连接中断"), "{message}");
        assert!(!message.contains("截断"), "{message}");
        assert!(!message.contains("fixture-io-response-secret"), "{message}");

        let timeout = read_json_reader::<_, Value>(ErrorReader(ErrorKind::TimedOut)).unwrap_err();
        assert_eq!(timeout, BodyReadError::Timeout);
        let message = timeout.message("模型目录不是有效 JSON");
        assert!(message.contains("超时"), "{message}");
        assert!(!message.contains("连接中断"), "{message}");
        assert!(!message.contains("截断"), "{message}");
        assert!(!message.contains("无效 JSON"), "{message}");
        assert!(!message.contains("fixture-io-response-secret"), "{message}");

        let response =
            ureq::Response::new(200, "OK", r#"{"secret":"fixture-invalid-json-secret""#).unwrap();
        let invalid = read_json::<Value>(response).unwrap_err();
        assert_eq!(invalid, BodyReadError::InvalidJson);
        let message = invalid.message("模型目录不是有效 JSON");
        assert_eq!(message, "模型目录不是有效 JSON");
        assert!(
            !message.contains("fixture-invalid-json-secret"),
            "{message}"
        );
    }
}
