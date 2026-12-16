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
