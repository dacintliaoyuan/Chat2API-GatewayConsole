//! Shared services for the GPUI console pages.
//!
//! The pages read the same instance paths, saved settings, gateway status and
//! HTTP clients; this aggregate is the one injection point so every page can be
//! constructed with `Services` in tests without a live gateway.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU16, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use crate::access_info::HttpAccessInfoReader;
use crate::account::{HttpAuthAdmin, LoadOutcome};
use crate::config::{self, DesktopConfig};
use crate::gateway::{self, ControlToken, GatewayStatus, GatewaySupervisor, InstancePaths};
use crate::log_history::HttpHistoryClient;
use crate::login_rounds::HttpLoginRounds;
use crate::maintenance::HttpRecordsApi;
use crate::models::{HttpCatalogReader, HttpProbeClient};
use crate::overview::HttpProbe;
use crate::recent_issues::HttpLoginRoundsReader;
use crate::um_service::HttpServiceApi;

/// Every HTTP client the console pages share.
pub struct HttpClients {
    pub auth_admin: HttpAuthAdmin,
    pub access_info: HttpAccessInfoReader,
    pub catalog: HttpCatalogReader,
    pub probe_client: HttpProbeClient,
    pub history: HttpHistoryClient,
    pub login_rounds: HttpLoginRounds,
    pub login_rounds_reader: HttpLoginRoundsReader,
    pub service: HttpServiceApi,
    pub records: HttpRecordsApi,
    pub overview_probe: HttpProbe,
}

impl HttpClients {
    pub fn new() -> Self {
        Self {
            auth_admin: HttpAuthAdmin::new(),
            access_info: HttpAccessInfoReader::new(),
            catalog: HttpCatalogReader::new(),
            probe_client: HttpProbeClient::new(),
            history: HttpHistoryClient::new(),
            login_rounds: HttpLoginRounds::new(),
            login_rounds_reader: HttpLoginRoundsReader::new(),
            service: HttpServiceApi::new(),
            records: HttpRecordsApi::new(),
            overview_probe: HttpProbe::new(),
        }
    }
}

impl Default for HttpClients {
    fn default() -> Self {
        Self::new()
    }
}

/// The one state bundle the console pages and the shell share.
pub struct Services {
    pub paths: InstancePaths,
    pub config_path: Option<PathBuf>,
    pub config: Mutex<DesktopConfig>,
    pub gateway: Arc<Mutex<GatewayStatus>>,
    pub supervisor: Arc<Mutex<Option<GatewaySupervisor>>>,
    pub port: Arc<AtomicU16>,
    pub credentials: Arc<Mutex<LoadOutcome>>,
    pub clients: HttpClients,
    refresh_epoch: AtomicU64,
    paused: AtomicBool,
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
        let port = AtomicU16::new(config.model_api_port);
        Self {
            paths,
            config_path,
            config: Mutex::new(config),
            gateway,
            supervisor,
            port: Arc::new(port),
            credentials: Arc::new(Mutex::new(credentials)),
            clients: HttpClients::new(),
            refresh_epoch: AtomicU64::new(0),
            paused: AtomicBool::new(false),
        }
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
}
