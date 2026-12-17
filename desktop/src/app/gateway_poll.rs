//! Background reads shared by the five-second shell poll.
//!
//! The local failure ledger is independent of the gateway control token. Gateway
//! reads use the confirmed instance target and are dropped if the instance changes
//! before or after the I/O.

use serde_json::Value;

use crate::account::{AuthAdmin as _, AuthStatus, HttpAuthAdmin};
use crate::app::notify;
use crate::app::services::{GatewayInstanceIdentity, GatewayReadTarget, Services};
use crate::overview::Probe as _;

pub(super) struct GatewayPollRead {
    pub(super) source: Option<GatewayInstanceIdentity>,
    pub(super) target: Option<GatewayReadTarget>,
    pub(super) auth: Option<Result<AuthStatus, String>>,
    pub(super) health: Option<Value>,
    pub(super) failure: Option<(i64, String)>,
}

pub(super) fn read(services: &Services, check_failures: bool) -> GatewayPollRead {
    let failure = if check_failures {
        crate::tail::read_tail(&services.paths.usage_log, 65536)
            .ok()
            .and_then(|lines| lines.lines().rev().find_map(notify::failed_request))
    } else {
        None
    };
    let source = services.gateway_instance_identity();
    let Ok(target) = services.gateway_read_target() else {
        return GatewayPollRead {
            source,
            target: None,
            auth: None,
            health: None,
            failure,
        };
    };
    let source = Some(target.identity().clone());
    if !services.gateway_read_target_is_current(&target) {
        return GatewayPollRead {
            source,
            target: None,
            auth: None,
            health: None,
            failure,
        };
    }
    let base = target.base_url().to_string();
    let token = target.token().clone();
    let auth = HttpAuthAdmin::new().read_status(&base, &token);
    if !services.gateway_read_target_is_current(&target) {
        return GatewayPollRead {
            source,
            target: None,
            auth: None,
            health: None,
            failure,
        };
    }
    let health = crate::overview::HttpProbe::new()
        .get_json(&format!("{base}/health"))
        .ok();
    if !services.gateway_read_target_is_current(&target) {
        return GatewayPollRead {
            source,
            target: None,
            auth: None,
            health: None,
            failure,
        };
    }
    GatewayPollRead {
        source,
        target: Some(target),
        auth: Some(auth),
        health,
        failure,
    }
}

pub(super) fn current_target<'a>(
    services: &Services,
    read: &'a GatewayPollRead,
) -> Option<&'a GatewayReadTarget> {
    read.target
        .as_ref()
        .filter(|target| services.gateway_read_target_is_current(target))
}
