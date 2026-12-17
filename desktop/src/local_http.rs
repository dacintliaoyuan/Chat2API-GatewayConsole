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

pub(crate) fn unconfirmed_transport(error: &ureq::Transport) -> bool {
    use std::error::Error;
    error
        .source()
        .and_then(|source| source.downcast_ref::<std::io::Error>())
        .and_then(std::io::Error::get_ref)
        .is_some_and(|cause| cause.is::<UnconfirmedInstance>())
}

pub(crate) fn redirect_error(status: u16) -> String {
    format!("已拒绝重定向（HTTP {status}）")
}

pub(crate) fn request_error(url: &str, error: ureq::Error) -> String {
    match error {
        ureq::Error::Status(status, _) if (300..400).contains(&status) => redirect_error(status),
        ureq::Error::Transport(error) if unconfirmed_transport(&error) => {
            UnconfirmedInstance.to_string()
        }
        error => format!("{url}: {error}"),
    }
}
