//! Shared services for the GPUI console pages.
//!
//! The pages read the same instance paths, saved settings and gateway status; this
//! aggregate is the one injection point so every page can be constructed with
//! `Services` in tests without a live gateway.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU16, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use crate::account::LoadOutcome;
use crate::capture::CaptureStartup;
use crate::config::{self, DesktopConfig};
use crate::gateway::{self, ControlToken, GatewayStatus, GatewaySupervisor, InstancePaths};
use crate::retention::{
    CleanupReport, RetentionCategory, RetentionCoordinator, RetentionInventory, RetentionRun,
};

#[derive(Clone)]
pub(crate) struct GatewayReadTarget {
    identity: GatewayInstanceIdentity,
    token: ControlToken,
}

impl GatewayReadTarget {
    pub(crate) fn token(&self) -> &ControlToken {
        &self.token
    }

    pub(crate) fn port(&self) -> u16 {
        self.identity.port
    }

    pub(crate) fn base_url(&self) -> &str {
        &self.identity.base_url
    }

    pub(crate) fn identity(&self) -> &GatewayInstanceIdentity {
        &self.identity
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct GatewayInstanceIdentity {
    pub port: u16,
    pub base_url: String,
    instance_generation: u64,
    credentials_generation: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GatewayInstanceBinding {
    pub generation: u64,
    pub port: u16,
}

impl GatewayInstanceIdentity {
    pub(crate) fn same_instance(&self, other: &Self) -> bool {
        self.port == other.port
            && self.base_url == other.base_url
            && self.instance_generation == other.instance_generation
    }

    pub(crate) fn binding(&self) -> GatewayInstanceBinding {
        GatewayInstanceBinding {
            generation: self.instance_generation,
            port: self.port,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum GatewayReadTargetError {
    NotRunning {
        port: u16,
        state: String,
        detail: String,
    },
    Unconfirmed {
        port: u16,
    },
    InstanceChanged {
        port: u16,
    },
    TokenMissing {
        port: u16,
        base_url: String,
    },
    TokenUnreadable {
        port: u16,
        base_url: String,
        reason: String,
    },
}

impl GatewayReadTargetError {
    pub(crate) fn reason(&self, subject: &str) -> String {
        match self {
            Self::NotRunning { state, detail, .. } => {
                if detail.is_empty() || detail == state {
                    format!("本机网关状态为「{state}」，未读取{subject}")
                } else {
                    format!("本机网关状态为「{state}」（{detail}），未读取{subject}")
                }
            }
            Self::Unconfirmed { .. } => {
                format!("本机网关状态与本实例端口或地址不一致，未读取{subject}")
            }
            Self::InstanceChanged { .. } => {
                format!("本机网关实例已变化，未读取{subject}")
            }
            Self::TokenMissing { .. } => {
                format!("本机网关控制令牌尚未就绪，未读取{subject}")
            }
            Self::TokenUnreadable { reason, .. } => {
                format!("无法读取本机网关控制令牌（{reason}），未读取{subject}")
            }
        }
    }
}

/// The one state bundle the console pages and the shell share.
pub struct Services {
    pub paths: InstancePaths,
    pub config_path: Option<PathBuf>,
    pub config: Mutex<DesktopConfig>,
    pub gateway: Arc<Mutex<GatewayStatus>>,
    pub supervisor: Arc<Mutex<Option<GatewaySupervisor>>>,
    pub status_revision: crate::gateway::StatusRevision,
    pub capture_startup: Arc<CaptureStartup>,
    pub port: Arc<AtomicU16>,
    pub credentials: Arc<Mutex<LoadOutcome>>,
    // Kept only in this process. An unchecked remember box never stores a password or name.
    session_name: Mutex<Option<String>>,
    request_source: Mutex<crate::usage::RequestSource>,
    gateway_instance_generation: AtomicU64,
    credentials_generation: AtomicU64,
    refresh_epoch: AtomicU64,
    paused: AtomicBool,
    pub retention: RetentionCoordinator,
}

impl Services {
    pub fn new(
        paths: InstancePaths,
        config_path: Option<PathBuf>,
        config: DesktopConfig,
        credentials: LoadOutcome,
        gateway: Arc<Mutex<GatewayStatus>>,
        supervisor: Arc<Mutex<Option<GatewaySupervisor>>>,
    ) -> Self {
        Self::new_with_capture_startup(
            paths,
            config_path,
            config,
            credentials,
            gateway,
            supervisor,
            Arc::new(CaptureStartup::new()),
        )
    }

    pub fn new_with_capture_startup(
        paths: InstancePaths,
        config_path: Option<PathBuf>,
        config: DesktopConfig,
        credentials: LoadOutcome,
        gateway: Arc<Mutex<GatewayStatus>>,
        supervisor: Arc<Mutex<Option<GatewaySupervisor>>>,
        capture_startup: Arc<CaptureStartup>,
    ) -> Self {
        let port = AtomicU16::new(config.model_api_port);
        let retention = RetentionCoordinator::new(paths.clone());
        let status_revision = supervisor
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .as_ref()
            .map(|owner| owner.status_revision().clone())
            .unwrap_or_default();
        Self {
            paths,
            config_path,
            config: Mutex::new(config),
            gateway,
            supervisor,
            status_revision,
            capture_startup,
            port: Arc::new(port),
            credentials: Arc::new(Mutex::new(credentials)),
            session_name: Mutex::default(),
            request_source: Mutex::default(),
            gateway_instance_generation: AtomicU64::new(0),
            credentials_generation: AtomicU64::new(0),
            refresh_epoch: AtomicU64::new(0),
            paused: AtomicBool::new(false),
            retention,
        }
    }

    pub fn request_source(&self) -> crate::usage::RequestSource {
        *self
            .request_source
            .lock()
            .unwrap_or_else(|e| e.into_inner())
    }

    pub fn set_request_source(&self, value: crate::usage::RequestSource) {
        *self
            .request_source
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = value;
    }

    pub fn base_url(&self) -> String {
        format!("http://127.0.0.1:{}", self.port.load(Ordering::SeqCst))
    }

    pub fn control_token(&self) -> Result<ControlToken, String> {
        gateway::load_control_token(&self.paths.control_token)
    }

    pub fn gateway_running(&self) -> bool {
        matches!(
            self.gateway_status().state,
            gateway::GatewayState::Running { .. }
        )
    }

    pub(crate) fn gateway_instance_running(&self) -> bool {
        self.gateway_instance_identity().is_some()
    }

    pub fn gateway_status(&self) -> GatewayStatus {
        self.gateway
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    /// Publish a supervisor transition before releasing the supervisor lock.
    /// Ordinary page refreshes must only bump the refresh epoch.
    pub fn publish_gateway_status(&self, status: GatewayStatus) -> u64 {
        let port = status.port;
        let mut gateway = self
            .gateway
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        *gateway = status;
        self.port.store(port, Ordering::SeqCst);
        let generation = self
            .gateway_instance_generation
            .fetch_add(1, Ordering::SeqCst)
            .wrapping_add(1);
        self.status_revision.advance();
        self.bump_refresh();
        generation
    }

    pub fn gateway_instance_generation(&self) -> u64 {
        self.gateway_instance_generation.load(Ordering::SeqCst)
    }

    pub fn gateway_instance_binding(&self) -> GatewayInstanceBinding {
        let (status, generation, _) = self.gateway_snapshot();
        GatewayInstanceBinding {
            generation,
            port: status.port,
        }
    }

    pub(crate) fn gateway_instance_identity(&self) -> Option<GatewayInstanceIdentity> {
        self.gateway_instance_state().1
    }

    pub(crate) fn gateway_instance_state(
        &self,
    ) -> (GatewayStatus, Option<GatewayInstanceIdentity>, u64) {
        let (status, instance_generation, credentials_generation) = self.gateway_snapshot();
        let identity =
            self.gateway_status_matches_instance(&status)
                .then(|| GatewayInstanceIdentity {
                    port: status.port,
                    base_url: status.base_url.clone(),
                    instance_generation,
                    credentials_generation,
                });
        (status, identity, instance_generation)
    }

    pub(crate) fn gateway_read_target(&self) -> Result<GatewayReadTarget, GatewayReadTargetError> {
        let (status, instance_generation, credentials_generation) = self.gateway_snapshot();
        if !matches!(status.state, gateway::GatewayState::Running { .. }) {
            return Err(GatewayReadTargetError::NotRunning {
                port: self.port.load(Ordering::SeqCst),
                state: status.state.value().to_string(),
                detail: status.state.detail(),
            });
        }
        if !self.gateway_status_matches_instance(&status) {
            return Err(GatewayReadTargetError::Unconfirmed {
                port: self.port.load(Ordering::SeqCst),
            });
        }
        let token = self.read_page_control_token(&status)?;
        let identity = GatewayInstanceIdentity {
            port: status.port,
            base_url: status.base_url,
            instance_generation,
            credentials_generation,
        };
        if self.gateway_instance_identity().as_ref() != Some(&identity) {
            return Err(GatewayReadTargetError::InstanceChanged {
                port: self.port.load(Ordering::SeqCst),
            });
        }
        Ok(GatewayReadTarget { identity, token })
    }

    pub(crate) fn gateway_read_target_is_current(&self, target: &GatewayReadTarget) -> bool {
        self.gateway_instance_identity().as_ref() == Some(target.identity())
    }

    pub(crate) fn gateway_read_target_same_instance(&self, target: &GatewayReadTarget) -> bool {
        self.gateway_instance_identity()
            .is_some_and(|identity| identity.same_instance(target.identity()))
    }

    pub(super) fn gateway_snapshot(&self) -> (GatewayStatus, u64, u64) {
        let gateway = self
            .gateway
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let status = gateway.clone();
        let instance_generation = self.gateway_instance_generation.load(Ordering::SeqCst);
        drop(gateway);
        let credentials_generation = self.credentials_generation.load(Ordering::SeqCst);
        (status, instance_generation, credentials_generation)
    }

    fn gateway_status_matches_instance(&self, status: &GatewayStatus) -> bool {
        matches!(status.state, gateway::GatewayState::Running { .. })
            && status.port == self.port.load(Ordering::SeqCst)
            && status.base_url == self.paths.base_url(status.port)
            && status.supervision_log == self.paths.supervision_log
    }

    fn read_page_control_token(
        &self,
        status: &GatewayStatus,
    ) -> Result<ControlToken, GatewayReadTargetError> {
        match std::fs::read_to_string(&self.paths.control_token) {
            Ok(raw) => ControlToken::parse(&raw).map_err(|reason| {
                GatewayReadTargetError::TokenUnreadable {
                    port: status.port,
                    base_url: status.base_url.clone(),
                    reason,
                }
            }),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                Err(GatewayReadTargetError::TokenMissing {
                    port: status.port,
                    base_url: status.base_url.clone(),
                })
            }
            Err(_) => Err(GatewayReadTargetError::TokenUnreadable {
                port: status.port,
                base_url: status.base_url.clone(),
                reason: "读取控制令牌文件失败".to_string(),
            }),
        }
    }

    fn gateway_files_active(&self) -> bool {
        let status = self
            .gateway
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        !matches!(
            status.state,
            gateway::GatewayState::Stopped | gateway::GatewayState::SetupFailed { .. }
        )
    }

    pub fn config_snapshot(&self) -> DesktopConfig {
        self.config
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    pub fn save_config(&self, config: &DesktopConfig) -> Result<(), String> {
        self.store_config(config);
        let Some(path) = self.config_path.as_ref() else {
            return Err("无法定位配置文件".to_string());
        };
        config::save_to(path, config)
    }

    /// Replaces the in-memory config without touching the disk. The settings
    /// page uses it after an `apply_*` helper already persisted the change.
    pub fn store_config(&self, config: &DesktopConfig) {
        let mut current = self
            .config
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        *current = config.clone();
    }

    /// Replaces the saved-credential outcome after the file changes.
    pub fn set_credentials(&self, outcome: LoadOutcome) {
        let mut current = self
            .credentials
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if *current != outcome {
            *current = outcome;
            self.credentials_generation.fetch_add(1, Ordering::SeqCst);
        }
    }

    pub(super) fn set_session_name(&self, account: Option<String>) {
        let mut current = self.session_name.lock().unwrap_or_else(|e| e.into_inner());
        if *current != account {
            *current = account;
            self.credentials_generation.fetch_add(1, Ordering::SeqCst);
        }
    }

    pub(super) fn session_name(&self) -> Option<String> {
        self.session_name
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub fn refresh_epoch(&self) -> u64 {
        self.refresh_epoch.load(Ordering::SeqCst)
    }

    /// Marks a manual refresh or navigation so pages read once immediately.
    pub fn bump_refresh(&self) -> u64 {
        self.refresh_epoch.fetch_add(1, Ordering::SeqCst) + 1
    }

    pub fn set_port(&self, port: u16) {
        let mut status = self
            .gateway
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        self.port.store(port, Ordering::SeqCst);
        if port != 0 && !matches!(status.state, gateway::GatewayState::Running { .. }) {
            status.port = port;
            status.base_url = self.paths.base_url(port);
        }
    }

    /// Marks the shell as hidden or restored so page refresh loops pause.
    pub fn set_paused(&self, paused: bool) {
        self.paused.store(paused, Ordering::SeqCst);
    }

    pub fn paused(&self) -> bool {
        self.paused.load(Ordering::SeqCst)
    }

    pub fn is_paused(&self) -> bool {
        self.paused()
    }

    pub fn retention_generation(&self) -> u64 {
        self.retention.generation()
    }

    pub fn last_retention_report(&self) -> Option<CleanupReport> {
        self.retention.last_report()
    }

    pub fn retention_inventory_at(&self, now_ms: i64) -> Result<RetentionInventory, String> {
        let config = self.config_snapshot();
        self.retention.inventory_at(now_ms, &config.retention)
    }

    /// Call off the UI thread. The supervisor owns the arguments for future
    /// launches. A running process has a separate, in-memory retention limit.
    pub fn sync_capture_retention(&self) -> Result<(), String> {
        let hours = self.config_snapshot().retention.content_capture_hours;
        {
            let mut guard = self.supervisor.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(supervisor) = guard.as_mut() {
                supervisor.set_capture_retention_hours(hours);
            }
        }
        let target = match self.gateway_read_target() {
            Ok(target) => target,
            Err(GatewayReadTargetError::NotRunning { .. }) => return Ok(()),
            Err(error) => return Err(error.reason("正文保留期限")),
        };
        let client = crate::capture::CaptureClient::new(
            target.base_url().to_string(),
            target.token().clone(),
        );
        let status = client.set_retention(hours)?;
        if !self.gateway_read_target_is_current(&target) {
            return Err("本机网关实例已变化，未确认正文保留期限".into());
        }
        if status.retention_hours != hours {
            return Err("网关没有确认新的正文保留期限".into());
        }
        Ok(())
    }

    pub fn cleanup_retention_at(
        &self,
        now_ms: i64,
        categories: &[RetentionCategory],
        model_tests_running: bool,
    ) -> Result<RetentionRun, String> {
        let config = self.config_snapshot();
        if let Some(reason) = self.config_path.as_deref().and_then(config::write_blocker) {
            let reason = format!("已暂停自动清理。{reason}");
            self.retention.record_failure(categories, &reason);
            return Err(reason);
        }
        let result = self.retention.cleanup_at(
            now_ms,
            &config.retention,
            categories,
            model_tests_running,
            self.gateway_files_active(),
        );
        if let Err(error) = &result {
            self.retention.record_failure(categories, error);
        }
        result
    }

    pub fn clear_retention_at(
        &self,
        cutoff_ms: i64,
        categories: &[RetentionCategory],
        model_tests_running: bool,
    ) -> Result<RetentionRun, String> {
        let result = self.retention.clear_at(
            cutoff_ms,
            categories,
            model_tests_running,
            self.gateway_files_active(),
        );
        if let Err(error) = &result {
            self.retention.record_failure(categories, error);
        }
        result
    }
}
