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

/// The one state bundle the console pages and the shell share.
pub struct Services {
    pub paths: InstancePaths,
    pub config_path: Option<PathBuf>,
    pub config: Mutex<DesktopConfig>,
    pub gateway: Arc<Mutex<GatewayStatus>>,
    pub supervisor: Arc<Mutex<Option<GatewaySupervisor>>>,
    pub capture_startup: Arc<CaptureStartup>,
    pub port: Arc<AtomicU16>,
    pub credentials: Arc<Mutex<LoadOutcome>>,
    // Kept only in this process. An unchecked remember box never stores a password or name.
    session_name: Mutex<Option<String>>,
    request_source: Mutex<crate::usage::RequestSource>,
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
        Self {
            paths,
            config_path,
            config: Mutex::new(config),
            gateway,
            supervisor,
            capture_startup,
            port: Arc::new(port),
            credentials: Arc::new(Mutex::new(credentials)),
            session_name: Mutex::default(),
            request_source: Mutex::default(),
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
        let status = self
            .gateway
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        matches!(status.state, gateway::GatewayState::Running { .. })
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
        *current = outcome;
    }

    pub(super) fn set_session_name(&self, account: Option<String>) {
        *self.session_name.lock().unwrap_or_else(|e| e.into_inner()) = account;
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
        self.port.store(port, Ordering::SeqCst);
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

    pub fn retention_inventory_at(
        &self,
        now_ms: i64,
    ) -> Result<RetentionInventory, String> {
        let config = self.config_snapshot();
        self.retention
            .inventory_at(now_ms, &config.retention)
    }

    /// Call off the UI thread. The supervisor owns the arguments for future
    /// launches. A running process has a separate, in-memory retention limit.
    pub fn sync_capture_retention(&self) -> Result<(), String> {
        let mut guard = self.supervisor.lock().unwrap_or_else(|e| e.into_inner());
        let hours = self.config_snapshot().retention.content_capture_hours;
        if let Some(supervisor) = guard.as_mut() {
            supervisor.set_capture_retention_hours(hours);
        }
        if self.gateway_running() {
            let client = crate::capture::CaptureClient::new(self.base_url(), self.control_token()?);
            let status = client.set_retention(hours)?;
            if status.retention_hours != hours {
                return Err("网关没有确认新的正文保留期限".into());
            }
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
