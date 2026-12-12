//! Tray notifications for the two states that need the operator (#175).
//!
//! The app only notifies while the window is hidden. A routine automatic
//! re-login is progress, not an operator task, so it stays silent. The tracker
//! remembers the last posted state so a low-frequency poll cannot repeat the same
//! notification.

use gpui_kit::SystemNotification;

use crate::account::{self, AuthStatus};

/// One notification the shell posts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notification {
    pub tag: &'static str,
    pub title: String,
    pub body: String,
}

impl Notification {
    pub fn system(&self) -> SystemNotification {
        SystemNotification {
            tag: self.tag.into(),
            title: self.title.clone().into(),
            body: self.body.clone().into(),
            actions: Vec::new(),
        }
    }
}

/// Whether the gateway is waiting for the operator to approve a Duo push.
pub fn duo_waiting(auth: &AuthStatus) -> bool {
    auth.phase.as_deref() == Some("awaiting_duo")
        || auth.manual_reason.as_deref() == Some("duo_prompt_waiting")
}

/// The notification for one auth state, or `None` when no operator action is
/// needed.
///
/// `paused` means the main window is hidden; a visible window already shows the
/// same state in the account card.
pub fn notification_for(auth: &AuthStatus, paused: bool) -> Option<Notification> {
    if !paused {
        return None;
    }
    if auth.manual_reason.as_deref() == Some("duo_prompt_waiting") {
        return Some(Notification {
            tag: "um-desktop-duo-wait",
            title: "UM 登录等待 Duo 确认".to_string(),
            body: "自动登录正在等待本人批准 Duo 推送，请在手机上确认。".to_string(),
        });
    }
    if account::manual_takeover_status(auth) {
        let reason = auth
            .manual_reason
            .as_deref()
            .map(account::manual_reason_label)
            .unwrap_or_else(|| "UM 登录需要人工接管".to_string());
        return Some(Notification {
            tag: "um-desktop-manual-takeover",
            title: "UM 登录需要人工接管".to_string(),
            body: reason,
        });
    }
    None
}

/// Remembers the last notification so the same state is not posted twice.
#[derive(Debug, Default)]
pub struct NotificationTracker {
    last: Option<Notification>,
}

impl NotificationTracker {
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns the notification to post, or `None` when this state was already
    /// posted or needs no operator action.
    pub fn update(&mut self, auth: &AuthStatus, paused: bool) -> Option<Notification> {
        let next = notification_for(auth, paused);
        if next == self.last {
            return None;
        }
        self.last = next.clone();
        next
    }

    pub fn last(&self) -> Option<&Notification> {
        self.last.as_ref()
    }
}
