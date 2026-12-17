//! Local gateway requests are bound to the selected endpoint. A redirect
//! cannot provide a status, an address or an alternative control endpoint.

use std::io;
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
