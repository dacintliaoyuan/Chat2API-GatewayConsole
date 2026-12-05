//! Admission, follow-up and durable retry policy for a UM authentication round.
//! Callers hold the login state lock. Browser IO and persistence remain with
//! the executor, and the request's wait budget stays outside the round.

use std::time::Instant;

use serde_json::Value;

use super::{
    active_round, quota_retry_after, AuthState, LoginConfig, LoginInner, LoginOutcome, LoginState,
    OPENWEBUI_BUTTON_UNRECOGNIZED,
};
use crate::config::Role;
use crate::reauth::ReauthProviderResult;

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum OpenWebUiRetry {
    #[default]
    None,
    AwaitingProbe,
    Approved,
    Used,
}

impl OpenWebUiRetry {
    pub(super) fn restore(document: &Value) -> (Self, Option<&'static str>) {
        match document["openwebui_retry"].as_str() {
            Some("awaiting_probe") => (Self::AwaitingProbe, Some("idle_timeout")),
            Some("used") => {
                let reason = match document["openwebui_retry_failure"].as_str() {
                    Some("idle_timeout") => "idle_timeout",
                    Some("upstream_credential_rejected") => "upstream_credential_rejected",
                    _ => "login_retry_used",
                };
                (Self::Used, Some(reason))
            }
            _ => (Self::None, None),
        }
    }

    pub(super) fn pending(self) -> bool {
        matches!(self, Self::AwaitingProbe | Self::Approved)
    }

    pub(super) fn persisted(self) -> Option<&'static str> {
        match self {
            Self::None => None,
            // A new worker always checks the credential again before retrying.
            Self::AwaitingProbe | Self::Approved => Some("awaiting_probe"),
            Self::Used => Some("used"),
        }
    }

    pub(super) fn on_begin(&mut self) {
        if self.pending() {
            *self = Self::Used;
        }
    }

    pub(super) fn can_retry_exhausted_round(self) -> bool {
        self != Self::Used
    }
}

fn entry_was_unrecognized(state: &LoginState) -> bool {
    state
        .login
        .as_ref()
        .and_then(|login| login.manual_reason.as_deref())
        == Some(OPENWEBUI_BUTTON_UNRECOGNIZED)
}

pub(super) fn durable_failure(state: &LoginState) -> Option<&str> {
    state.error.as_deref().filter(|reason| {
        *reason == "upstream_credential_rejected"
            || (*reason == "idle_timeout" && entry_was_unrecognized(state))
    })
}

pub(super) fn observe_round_outcome(
    state: &mut LoginState,
    config: &LoginConfig,
    outcome: &LoginOutcome,
) {
    match outcome {
        LoginOutcome::Valid => state.openwebui_retry = OpenWebUiRetry::None,
        LoginOutcome::Manual { reason, .. }
            if config.role == Role::Local
                && !config.desktop_instance
                && !state.recovery.visible
                && state.openwebui_retry == OpenWebUiRetry::None
                && reason == "idle_timeout"
                && entry_was_unrecognized(state)
                && matches!(
                    state.recovery.trigger_source.as_deref(),
                    Some("auth_watch" | "business_request")
                ) =>
        {
            state.openwebui_retry = OpenWebUiRetry::AwaitingProbe;
        }
        _ => {}
    }
}

pub(super) fn apply_watch_result(
    inner: &LoginInner,
    state: &mut LoginState,
    verdict: &str,
    upstream_status: Option<u16>,
    quota_check: Option<Instant>,
) {
    if quota_check.is_some() || (verdict == "valid" && state.quota_recheck_at.is_some()) {
        inner.clear_quota_recheck(state);
        state.error = None;
        state.gate = None;
        state.recovery.state = "idle".to_string();
        state.recovery.next_attempt_epoch = None;
    }
    if state.session.is_none() {
        if verdict == "valid" && state.openwebui_retry != OpenWebUiRetry::None {
            state.openwebui_retry = OpenWebUiRetry::None;
            state.login = None;
            state.login_window = None;
            state.recovery.last_failure_epoch = None;
            state.recovery.last_failure_reason = None;
            state.auth_state = AuthState::Valid;
        } else if state.openwebui_retry.pending() {
            state.openwebui_retry = if verdict == "rejected" && upstream_status == Some(401) {
                OpenWebUiRetry::Approved
            } else {
                OpenWebUiRetry::AwaitingProbe
            };
            if state.quota_recheck_at.is_none() {
                state.auth_state = AuthState::Failed;
                state.error = Some("idle_timeout".to_string());
                state.recovery.state = "exhausted".to_string();
                state.recovery.pause_reason = Some("idle_timeout".to_string());
            }
        }
    }
    if state.quota_recheck_at.is_some()
        || active_round(state)
        || matches!(state.auth_state, AuthState::Failed | AuthState::Cancelled)
    {
        return;
    }
    match verdict {
        "valid" => {
            state.auth_state = AuthState::Valid;
            state.error = None;
            state.primary = None;
            state.gate = None;
            state.recovery.state = "idle".to_string();
            state.recovery.next_attempt_epoch = None;
            state.recovery.pause_reason = None;
            state.recovery.retry_scheduled = false;
        }
        // Python only lets these two verdicts move the state to
        // `needs_login`; an unknown probe only records evidence.
        "needs_login" | "rejected" => {
            state.auth_state = AuthState::NeedsLogin;
            state.error = None;
        }
        "unknown" if quota_check.is_some() => {
            state.auth_state = AuthState::Unknown;
        }
        _ => {}
    }
}

fn failure_reason(state: &LoginState) -> String {
    state
        .error
        .clone()
        .unwrap_or_else(|| "login_failed".to_string())
}

pub(super) fn automatic_admission(
    state: &mut LoginState,
    now: f64,
) -> Result<(), ReauthProviderResult> {
    if let Some(release) = state.quota_recheck_at.filter(|_| state.session.is_none()) {
        return Err(ReauthProviderResult::Unavailable {
            reason: if Instant::now() < release {
                "global_attempt_cap"
            } else {
                "recovery_in_progress"
            }
            .to_string(),
            retry_after: Some(quota_retry_after(release)),
        });
    }
    if state.session.is_none()
        && matches!(
            state.openwebui_retry,
            OpenWebUiRetry::AwaitingProbe | OpenWebUiRetry::Used
        )
        && state.auth_state != AuthState::Valid
    {
        return Err(ReauthProviderResult::Failed {
            reason: failure_reason(state),
        });
    }
    if (state.auth_state == AuthState::Failed || state.auth_state == AuthState::Cancelled)
        && !(state.openwebui_retry == OpenWebUiRetry::Approved
            && state.auth_state == AuthState::Failed)
    {
        let retry_due = state.auth_state == AuthState::Failed
            && state.recovery.retry_scheduled
            && state
                .recovery
                .next_attempt_epoch
                .is_some_and(|next| now >= next);
        if !retry_due {
            return Err(ReauthProviderResult::Failed {
                reason: failure_reason(state),
            });
        }
        // A retryable exhausted round is due: the schedule already
        // checked the daily bound; clear the terminal failure and fall
        // through to the normal start gate.
        state.auth_state = AuthState::NeedsLogin;
        state.error = None;
        state.primary = None;
        state.login = None;
        state.session = None;
        state.recovery.retry_scheduled = false;
        state.recovery.next_attempt_epoch = None;
    }
    Ok(())
}
