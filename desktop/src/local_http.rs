//! Local gateway requests are bound to the selected endpoint. A redirect
//! cannot provide a status, an address or an alternative control endpoint.

use std::time::Duration;

pub(crate) fn agent(timeout: Duration) -> ureq::Agent {
    ureq::AgentBuilder::new()
        .timeout(timeout)
        .redirects(0)
        .middleware(|request: ureq::Request, next: ureq::MiddlewareNext<'_>| {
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
        })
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

pub(crate) fn request_error(_url: &str, error: ureq::Error) -> String {
    match error {
        ureq::Error::Status(status, _) if (300..400).contains(&status) => redirect_error(status),
        ureq::Error::Status(status, _) => format!("本机网关返回 HTTP {status}"),
        ureq::Error::Transport(error) => transport_error(&error).message(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
