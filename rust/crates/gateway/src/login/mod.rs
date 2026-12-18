//! Real UM login executor for Rust 8003.
//!
//! This is the Rust port of the login/recovery half of
//! `chat2api/chat2api.py`: headless-first, one shared re-authentication
//! session, an explicit visible round only when the operator asks for it, the
//! per-profile OS lock, Python-compatible token storage, the manual-takeover
//! reasons, operator cancel, `BrowserDisabled`, and the rolling global sign-in
//! start limit. The browser, the profile filesystem, the credential probe and
//! the credential sink are seams: tests use fakes and never open a browser.

pub mod browser;
pub mod history;
#[cfg(windows)]
mod playwright;
pub mod probe;
pub mod profile;
mod round_policy;
pub mod token;

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime};

use serde_json::{json, Value};

use crate::auth_state::{self, AuthStateFile};
use crate::config::{GatewayConfig, Role};
use crate::reauth::{ReauthProviderResult, ReauthTrigger, ReauthenticationProvider};
use crate::watch::WatchStatus;

use self::profile::{acquire_profile_lock, manual_display, visible_login_supported};
use self::round_policy::OpenWebUiRetry;
use self::token::TokenStore;

pub use self::browser::{
    BrowserUnavailable, ControlObservation, CredentialField, LaunchRequest, LoginBrowser, LoginBrowserFactory,
    LoginFailure, LoginPage, SystemBrowserFactory, VisibleTarget,
};
pub use self::probe::{CredentialProbe, CredentialVerdict, HttpCredentialProbe};
pub use self::profile::DisplayEnvironment;
pub use self::token::{TokenDocument, TokenStore as TokenStoreSeam};

pub(crate) fn production_browser_factory(config: &GatewayConfig) -> Arc<dyn LoginBrowserFactory> {
    #[cfg(windows)]
    if let Some(factory) = local_playwright(config, std::env::var_os("CHAT2API_LOGIN_PLAYWRIGHT_PYTHON")) {
        return factory;
    }
    let _ = config;
    Arc::new(SystemBrowserFactory)
}

#[cfg(windows)]
fn local_playwright(
    config: &GatewayConfig,
    python: Option<std::ffi::OsString>,
) -> Option<Arc<dyn LoginBrowserFactory>> {
    // 只有原生驱动支持在同一最小化窗口完成提交并按需展示 Duo。
    if !config.desktop_instance && !config.candidate && config.role == crate::config::Role::Local {
        if let Some(python) = python.filter(|python| !python.is_empty()) {
            return Some(Arc::new(playwright::PlaywrightFactory(python.into())));
        }
    }
    None
}

pub const MANUAL_TAKEOVER_REQUIRED_PREFIX: &str = "manual_takeover_required:";
const PROTECTED_AUTOFILL_REASON: &str = "umpass_autofill_protected";
const PROTECTED_AUTOFILL_HINT: &str = "Edge 已预填，请在 UMPASS 页面点击登录";
const MISSING_FIELDS_HINT: &str = "UMPASS 表单未就绪，请在 Edge 窗口中完成登录";
const AMBIGUOUS_SUBMIT_HINT: &str = "UMPASS 页面有多个提交按钮，请在 Edge 窗口中手动登录";
const UNRECOGNIZED_SUBMIT_HINT: &str = "UMPASS 页面未识别到唯一提交按钮，请在 Edge 窗口中手动登录";
const SUBMITTED_HINT: &str = "已自动提交 UMPASS 登录，正在等待结果";
const FORM_NOTICE_HINT: &str = "UMPASS 页面出现提示，请使用浏览器登录确认";
const UNTRUSTED_ORIGIN_HINT: &str = "UMPASS 页面来源不可信，已停止自动提交";
const REJECTED_HINT: &str = "上游拒绝了当前账号密码，请人工处理";
const ACCOUNT_MISMATCH_HINT: &str = "UMPASS 页面账号与已保存账号不一致，请确认使用哪个账号";
const FORM_READY: &str = "ready";
const FORM_PROTECTED_AUTOFILL: &str = "protected_autofill";
const FORM_MISSING_FIELDS: &str = "missing_fields";
const FORM_SUBMIT_AMBIGUOUS: &str = "submit_ambiguous";
const FORM_SUBMIT_UNRECOGNIZED: &str = "submit_unrecognized";
const FORM_SUBMITTED: &str = "submitted";
const FORM_UNTRUSTED_ORIGIN: &str = "untrusted_origin";
const FORM_REJECTED: &str = "rejected";
const FORM_ACCOUNT_MISMATCH: &str = "account_mismatch";
pub const LOGIN_TERMINAL_MANUAL_REASONS: [&str; 4] = [
    "umpass_mfa_required",
    "umpass_prefill_missing",
    PROTECTED_AUTOFILL_REASON,
    "unrecognized_page",
];
pub const REAUTH_RECOVERY_BACKOFF: [Duration; 5] = [
    Duration::ZERO,
    Duration::from_secs(30),
    Duration::from_secs(60),
    Duration::from_secs(300),
    Duration::from_secs(600),
];
pub const LOGIN_DISPLAY_FILE_ENV: &str = "CHAT2API_LOGIN_DISPLAY_FILE";
pub const LOGIN_DISPLAY_FILE: &str = "/run/um-share/login-display.env";
pub const BROWSER_PATH_ENV: &str = "CHAT2API_BROWSER_PATH";
pub const TOKEN_FILE_ENV: &str = "CHAT2API_TOKEN_FILE";
pub const PROFILE_DIR_ENV: &str = "CHAT2API_PROFILE_DIR";
pub const AUTH_WAIT_RECHECK: Duration = Duration::from_secs(1);

pub const OPENWEBUI_SSO_BUTTON_SELECTORS: [&str; 2] = [
    "button:has-text(\"使用 UMPASS 继续\")",
    "button:has-text(\"Continue with UMPASS\")",
];
const OPENWEBUI_BUTTON_UNRECOGNIZED: &str = "openwebui_button_unrecognized";
pub const UMPASS_SSO_HOSTS: [&str; 2] = ["websso.um.edu.mo", "login.um.edu.mo"];
pub const UMPASS_ACCOUNT_SELECTORS: [&str; 4] = [
    "input[name=\"UserName\"]",
    "input[id=\"userNameInput\"]",
    "input[name=\"username\"]",
    "input[id=\"username\"]",
];
pub const UMPASS_PASSWORD_SELECTORS: [&str; 5] = [
    "input[name=\"Password\"]",
    "input[id=\"passwordInput\"]",
    "input[name=\"password\"]",
    "input[id=\"password\"]",
    "input[type=\"password\"]",
];
pub const UMPASS_SUBMIT_SELECTORS: [&str; 4] = [
    "input[type=\"submit\"]",
    "button[type=\"submit\"]",
    "span#submitButton[role=\"button\"]",
    "#kc-login",
];
pub const UMPASS_MFA_SELECTORS: [&str; 7] = [
    "input[autocomplete=\"one-time-code\"]",
    "input[name*=\"otp\" i]",
    "input[id*=\"otp\" i]",
    "input[name*=\"code\" i]",
    "input[id*=\"code\" i]",
    "text=\"验证码\"",
    "text=\"Verification code\"",
];
pub const UMPASS_ERROR_SELECTORS: [&str; 8] = [
    "[role=\"alert\"]",
    "#errorText",
    ".error",
    "#usernameError",
    "#passwordError",
    "#input-error",
    "[id$=\"-error\"]",
    ".pf-c-form__helper-text.pf-m-error",
];
const UMPASS_FIELD_ERROR_SELECTORS: [&str; 5] = [
    "#usernameError",
    "#passwordError",
    "#input-error",
    "[id$=\"-error\"]",
    ".pf-c-form__helper-text.pf-m-error",
];
const UMPASS_GENERIC_NOTICE_SELECTORS: [&str; 3] = [
    "[role=\"alert\"]",
    "#errorText",
    ".error",
];
const UMPASS_FORM_NOTICE: &str = "umpass_form_notice";
pub const DUO_WAIT_HOSTS: [&str; 1] = ["duosecurity.com"];

const AUTH_LABELS: [(&str, &str); 6] = [
    ("valid", "认证有效"),
    ("unknown", "认证暂时无法核验"),
    ("needs_login", "需要登录"),
    ("logging_in", "登录中"),
    ("failed", "登录失败"),
    ("cancelled", "已取消登录"),
];
const LOGIN_CREDENTIAL_PREPARATION_TTL: Duration = Duration::from_secs(30);
static LOGIN_CREDENTIAL_PREPARATION_SEQUENCE: AtomicU64 = AtomicU64::new(1);

/// The upstream authentication state the console reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuthState {
    Valid,
    Unknown,
    NeedsLogin,
    LoggingIn,
    Failed,
    Cancelled,
}

impl AuthState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Valid => "valid",
            Self::Unknown => "unknown",
            Self::NeedsLogin => "needs_login",
            Self::LoggingIn => "logging_in",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
        }
    }

    fn label(self) -> &'static str {
        AUTH_LABELS
            .iter()
            .find(|(state, _)| *state == self.as_str())
            .map(|(_, label)| *label)
            .unwrap_or("需要登录")
    }
}

/// One login round's terminal outcome.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LoginOutcome {
    Valid,
    VerificationUnknown { reason: String },
    Token {
        token: String,
        verified_at: SystemTime,
        upstream_status: Option<u16>,
    },
    Manual { reason: String },
    Rejected { reason: String },
    Unavailable { reason: String },
    Busy { reason: String },
    Transient { reason: String },
    Cancelled { reason: String },
    Terminal { reason: String },
}

impl LoginOutcome {
    fn reason(&self) -> Option<&str> {
        match self {
            Self::Valid => None,
            Self::Token { .. } => None,
            Self::Manual { reason, .. }
            | Self::VerificationUnknown { reason }
            | Self::Rejected { reason }
            | Self::Unavailable { reason }
            | Self::Busy { reason }
            | Self::Transient { reason }
            | Self::Cancelled { reason }
            | Self::Terminal { reason } => Some(reason),
        }
    }
}

/// The credential evidence the durable auth state file records.
///
/// It never carries the token, the API key or a full `jti`; only the fields the
/// operator needs to distinguish "token expired" from "upstream rejected a token
/// that was still inside its `exp`".
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CredentialEvidence {
    pub checked_epoch: Option<f64>,
    pub verdict: Option<String>,
    pub reason: Option<String>,
    pub upstream_status: Option<u16>,
    pub last_valid_epoch: Option<f64>,
    pub upstream_401_summary: Option<String>,
    pub api_key_present: bool,
    pub api_key_rejected: bool,
}

/// The token/API-key sink a successful login publishes into.
pub trait CredentialSink: Send + Sync {
    fn publish_credential(&self, token: &str, api_key: Option<&str>);

    fn publish_verified_credential(
        &self,
        token: &str,
        api_key: Option<&str>,
        _login: VerifiedLogin,
    ) {
        self.publish_credential(token, api_key);
    }

    /// The latest credential probe evidence, if the sink records any.
    fn credential_evidence(&self) -> CredentialEvidence {
        CredentialEvidence::default()
    }

    /// Rejection of the current bearer, optionally matched to a browser candidate.
    fn bearer_rejection(&self, _candidate: Option<&str>) -> Option<(u16, bool)> {
        None
    }
}

/// Identifies a completed verification without carrying the credential itself.
#[derive(Debug)]
pub struct VerifiedLogin {
    pub round: u64,
    pub round_started_epoch: Option<f64>,
    pub verified_at: SystemTime,
}

/// Resolved login paths and budgets.
#[derive(Clone)]
pub struct LoginConfig {
    pub role: Role,
    pub desktop_instance: bool,
    pub base_url: String,
    pub token_file: PathBuf,
    pub profile_dir: PathBuf,
    pub display_file: PathBuf,
    pub login_timeout: Duration,
    pub idle_timeout: Duration,
    pub poll_interval: Duration,
    pub click_observe_timeout: Duration,
    pub stage_settle_timeout: Duration,
    pub max_clicks_per_stage: usize,
    pub navigation_attempts: usize,
    pub attempt_window: Duration,
    pub max_attempts_per_window: usize,
    pub max_sessions: usize,
    pub browser_disabled: bool,
    /// The bounded automatic re-open interval after a retryable exhausted round.
    pub recovery_retry_interval: Duration,
    /// Automatic re-open rounds allowed inside one rolling day.
    pub recovery_retry_max_per_day: usize,
    /// Durable auth evidence file; `None` keeps the executor in memory only.
    pub auth_state_file: Option<PathBuf>,
    /// Durable login-round history file (#115); `None` keeps it in memory only.
    pub login_history_file: Option<PathBuf>,
    /// UMPASS account and password the login executor may type into an empty
    /// ADFS form; both empty keeps the browser-managed prefill path.
    pub um_account: String,
    pub um_password: String,
}

impl std::fmt::Debug for LoginConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LoginConfig")
            .field("base_url", &self.base_url)
            .field("profile_dir", &self.profile_dir)
            .finish_non_exhaustive()
    }
}

impl LoginConfig {
    pub fn from_gateway(config: &GatewayConfig) -> Self {
        Self {
            role: config.role,
            desktop_instance: config.desktop_instance,
            base_url: config.upstream_base_url.clone(),
            token_file: config.token_file.clone().unwrap_or_else(default_token_file),
            profile_dir: config
                .profile_dir
                .clone()
                .unwrap_or_else(default_profile_dir),
            display_file: config
                .login_display_file
                .clone()
                .unwrap_or_else(default_display_file),
            login_timeout: config.login_timeout,
            idle_timeout: config.login_idle_timeout,
            poll_interval: config.login_poll_interval,
            click_observe_timeout: config.login_click_observe_timeout,
            stage_settle_timeout: config.login_stage_settle_timeout,
            max_clicks_per_stage: config.login_max_clicks_per_stage,
            navigation_attempts: config.login_navigation_attempts,
            attempt_window: config.reauth_attempt_window,
            max_attempts_per_window: config.reauth_max_attempts_per_window,
            max_sessions: config.login_max_sessions,
            browser_disabled: config.browser_disabled,
            recovery_retry_interval: config.recovery_retry_interval,
            recovery_retry_max_per_day: config.recovery_retry_max_per_day,
            auth_state_file: config.effective_auth_state_file(),
            login_history_file: config.effective_login_history_file(),
            um_account: std::env::var("CHAT2API_UM_ACCOUNT")
                .unwrap_or_default()
                .trim()
                .to_string(),
            um_password: std::env::var("CHAT2API_UM_PASSWORD")
                .unwrap_or_default()
                .to_string(),
        }
    }
}

/// The Python production token path.
pub fn default_token_file() -> PathBuf {
    if let Ok(value) = std::env::var(TOKEN_FILE_ENV) {
        if !value.trim().is_empty() {
            return PathBuf::from(value);
        }
    }
    #[cfg(windows)]
    {
        let root = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
        root.join("chat2api").join("token.json")
    }
    #[cfg(not(windows))]
    {
        PathBuf::from("/var/lib/um-share-console/share-backend/token.json")
    }
}

/// Load the saved credential without assembling a login executor.
///
/// The gateway needs both the JWT bearer and the operator-saved API key at
/// startup, even when a test injects a scripted re-authentication provider.
pub fn load_saved_token(config: &GatewayConfig) -> Option<TokenDocument> {
    let path = config.token_file.clone().unwrap_or_else(default_token_file);
    if config.desktop_instance && signed_out(&path){return None;}
    TokenStore::new(path, config.upstream_base_url.clone()).load()
}

/// The Python production profile path.
pub fn default_profile_dir() -> PathBuf {
    if let Ok(value) = std::env::var(PROFILE_DIR_ENV) {
        if !value.trim().is_empty() {
            return PathBuf::from(value);
        }
    }
    #[cfg(windows)]
    {
        let root = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
        root.join("chat2api").join(".edge-profile")
    }
    #[cfg(not(windows))]
    {
        PathBuf::from("/var/lib/um-share-console/share-backend/.edge-profile")
    }
}

/// The on-demand manual display marker path.
pub fn default_display_file() -> PathBuf {
    if let Ok(value) = std::env::var(LOGIN_DISPLAY_FILE_ENV) {
        if !value.trim().is_empty() {
            return PathBuf::from(value);
        }
    }
    PathBuf::from(LOGIN_DISPLAY_FILE)
}

#[derive(Clone, Default, serde::Deserialize)]
struct Evidence {
    verdict: Option<String>,
    reason: Option<String>,
    upstream_status: Option<u16>,
    checked_epoch: Option<f64>,
    last_valid_epoch: Option<f64>,
    source: Option<String>,
}

impl Evidence {
    fn as_json(&self) -> Value {
        json!({
            "verdict": self.verdict,
            "reason": self.reason,
            "upstream_status": self.upstream_status,
            "checked_epoch": self.checked_epoch,
            "last_valid_epoch": self.last_valid_epoch,
            "source": self.source,
        })
    }
}

#[derive(Debug, Clone, Default)]
struct LoginProgress {
    phase: Option<String>,
    origin: Option<String>,
    manual_reason: Option<String>,
    detail: Option<String>,
    form: Option<String>,
    submit_count: usize,
}

impl LoginProgress {
    fn as_json(&self) -> Value {
        json!({
            "phase": self.phase,
            "origin": self.origin,
            "manual_reason": self.manual_reason,
            "detail": self.detail,
            "form": self.form,
            "submit_count": self.submit_count,
        })
    }
}

#[derive(Debug, Clone, Default)]
struct Recovery {
    state: String,
    round: u64,
    /// Why the current (or last) round started; null when no round started.
    trigger_source: Option<String>,
    /// When the current (or last) round started.
    trigger_epoch: Option<f64>,
    /// The terminal result of the last round, including the concrete reason.
    last_outcome: Option<String>,
    session_starts: usize,
    max_sessions: usize,
    next_attempt_epoch: Option<f64>,
    last_failure_epoch: Option<f64>,
    last_failure_reason: Option<String>,
    pause_reason: Option<String>,
    visible: bool,
    /// A retryable terminal round scheduled its bounded automatic re-open.
    retry_scheduled: bool,
    /// Automatic re-open rounds already used inside the rolling day.
    retry_count: usize,
    /// The last UMPASS form state and automatic submission count observed in
    /// the current (or last) round.
    last_form: Option<String>,
    last_submit_count: usize,
}

impl Recovery {
    fn as_json(&self) -> Value {
        json!({
            "state": self.state,
            "round": self.round,
            "trigger_source": self.trigger_source,
            "trigger_epoch": self.trigger_epoch,
            "last_outcome": self.last_outcome,
            "session_starts": self.session_starts,
            "max_sessions": self.max_sessions,
            "next_attempt_epoch": self.next_attempt_epoch,
            "last_failure_epoch": self.last_failure_epoch,
            "last_failure_reason": self.last_failure_reason,
            "pause_reason": self.pause_reason,
            "retry_scheduled": self.retry_scheduled,
            "retry_count": self.retry_count,
            "visible": self.visible,
            "last_form": self.last_form,
            "last_submit_count": self.last_submit_count,
        })
    }
}

#[derive(Debug, Clone)]
struct LoginWindow {
    window_s: f64,
    deadline_epoch: f64,
}

struct LoginState {
    auth_state: AuthState,
    error: Option<String>,
    primary: Option<String>,
    evidence: Evidence,
    // Keep a probe's completion time separate from cached and terminal evidence.
    latest_verification: Option<Evidence>,
    login: Option<LoginProgress>,
    gate: Option<Value>,
    quota_recheck_at: Option<Instant>,
    openwebui_retry: OpenWebUiRetry,
    recovery: Recovery,
    login_window: Option<LoginWindow>,
    round: u64,
    session: Option<Arc<LoginSession>>,
    shutdown: bool,
    browser_catalog_valid: bool,
}

struct LoginSession {
    supplied: Option<(String,String)>,
    manual_browser: bool,
    deadline: Instant,
    cancel: AtomicBool,
    result: Mutex<Option<LoginOutcome>>,
    condvar: Condvar,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum DesktopLoginCredentials {
    Remembered(String, String),
    Cleared,
}

#[derive(Clone)]
struct LoginCredentialPreparation {
    token: String,
    round: u64,
    expires: Instant,
}

impl std::fmt::Debug for LoginCredentialPreparation {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("LoginCredentialPreparation")
            .field("token", &"<redacted>")
            .field("round", &self.round)
            .field("expires", &self.expires)
            .finish()
    }
}

struct LoginInner {
    config: LoginConfig,
    factory: Arc<dyn LoginBrowserFactory>,
    probe: Arc<dyn CredentialProbe>,
    credentials: Arc<dyn CredentialSink>,
    token_store: TokenStore,
    auth_state: AuthStateFile,
    history: history::LoginHistory,
    state: Mutex<LoginState>,
    condvar: Condvar,
    attempts: Mutex<VecDeque<Instant>>,
    retry_attempts: Mutex<VecDeque<Instant>>,
    watch: Arc<WatchStatus>,
    desktop_credentials: Mutex<Option<DesktopLoginCredentials>>,
    credential_preparation: Mutex<Option<LoginCredentialPreparation>>,
}

/// One shared UM login executor.
#[derive(Clone)]
pub struct LoginService {
    inner: Arc<LoginInner>,
}

fn signed_out(path:&std::path::Path)->bool {
    path.with_file_name("signed-out").try_exists().unwrap_or(true)
}

impl LoginService {
    pub(crate) fn signed_out(&self)->bool{
        self.inner.config.desktop_instance && signed_out(&self.inner.config.token_file)
    }

    pub fn new(
        config: LoginConfig,
        factory: Arc<dyn LoginBrowserFactory>,
        probe: Arc<dyn CredentialProbe>,
        credentials: Arc<dyn CredentialSink>,
    ) -> Self {
        Self::new_with_watch(
            config,
            factory,
            probe,
            credentials,
            Arc::new(WatchStatus::new()),
        )
    }

    /// Construct with the auth-watch state shared with the HTTP surface.
    pub fn new_with_watch(
        config: LoginConfig,
        factory: Arc<dyn LoginBrowserFactory>,
        probe: Arc<dyn CredentialProbe>,
        credentials: Arc<dyn CredentialSink>,
        watch: Arc<WatchStatus>,
    ) -> Self {
        let token_store = TokenStore::new(config.token_file.clone(), config.base_url.clone());
        let saved = if config.desktop_instance && signed_out(&config.token_file) {None}else{token_store.load()};
        let mut auth_state = if saved
            .as_ref()
            .is_some_and(|document| !document.token.is_empty())
        {
            AuthState::Valid
        } else {
            AuthState::NeedsLogin
        };
        let mut recovery = Recovery {
            state: "idle".to_string(),
            max_sessions: config.max_sessions,
            ..Recovery::default()
        };
        let auth_state_file = AuthStateFile::open(config.auth_state_file.clone());
        let mut openwebui_retry = OpenWebUiRetry::default();
        let mut latest_verification = None;
        let mut error = None;
        let mut login = None;
        if config.role == Role::Local && !config.desktop_instance {
            let previous = auth_state_file.read();
            if let Some(previous) = previous.as_ref() {
                latest_verification =
                    serde_json::from_value(previous["latest_verification"].clone()).ok();
                let (retry, failure) = OpenWebUiRetry::restore(previous);
                openwebui_retry = retry;
                if let Some(reason) = failure {
                    auth_state = AuthState::Failed;
                    recovery.state = "exhausted".to_string();
                    recovery.pause_reason = Some(reason.to_string());
                    error = Some(reason.to_string());
                    login = (reason == "idle_timeout").then(|| LoginProgress {
                        manual_reason: Some(OPENWEBUI_BUTTON_UNRECOGNIZED.to_string()),
                        ..LoginProgress::default()
                    });
                }
            }
        }
        let history_path = config.login_history_file.clone();
        let driver = Some(factory.driver_name().to_string());
        let history = if config.desktop_instance {
            history::LoginHistory::open_desktop(history_path, driver, profile::epoch_now())
        } else {
            history::LoginHistory::open_with_driver(history_path, driver)
        };
        let service = Self {
            inner: Arc::new(LoginInner {
                config,
                factory,
                probe,
                credentials,
                token_store,
                auth_state: auth_state_file,
                history,
                state: Mutex::new(LoginState {
                    auth_state,
                    error,
                    primary: None,
                    evidence: Evidence::default(),
                    latest_verification,
                    login,
                    gate: None,
                    quota_recheck_at: None,
                    openwebui_retry,
                    recovery,
                    login_window: None,
                    round: 0,
                    session: None,
                    shutdown: false,
                    browser_catalog_valid: false,
                }),
                condvar: Condvar::new(),
                attempts: Mutex::new(VecDeque::new()),
                retry_attempts: Mutex::new(VecDeque::new()),
                watch,
                desktop_credentials: Mutex::new(None),
                credential_preparation: Mutex::new(None),
            }),
        };
        service.persist_auth_state();
        service
    }

    pub fn from_gateway(
        config: &GatewayConfig,
        factory: Arc<dyn LoginBrowserFactory>,
        probe: Arc<dyn CredentialProbe>,
        credentials: Arc<dyn CredentialSink>,
    ) -> Self {
        Self::new(
            LoginConfig::from_gateway(config),
            factory,
            probe,
            credentials,
        )
    }

    /// Construct from the gateway config with the shared auth-watch state.
    pub fn from_gateway_with_watch(
        config: &GatewayConfig,
        factory: Arc<dyn LoginBrowserFactory>,
        probe: Arc<dyn CredentialProbe>,
        credentials: Arc<dyn CredentialSink>,
        watch: Arc<WatchStatus>,
    ) -> Self {
        Self::new_with_watch(
            LoginConfig::from_gateway(config),
            factory,
            probe,
            credentials,
            watch,
        )
    }

    /// The saved credential this instance starts with, if any.
    pub fn saved_token(&self) -> Option<TokenDocument> {
        self.inner.token_store.load()
    }

    pub fn token_store(&self) -> &TokenStore {
        &self.inner.token_store
    }

    pub fn config(&self) -> &LoginConfig {
        &self.inner.config
    }

    /// The auth-watch state shared with the server's watch thread.
    pub fn watch(&self) -> Arc<WatchStatus> {
        Arc::clone(&self.inner.watch)
    }

    /// The console-visible authentication status, with the same keys as Python.
    pub fn status(&self) -> Value {
        let state = self.inner.state.lock().expect("login state poisoned");
        status_from_locked(&state, &self.inner)
    }

    /// Write the durable auth state document once.
    fn persist_auth_state(&self) {
        let state = self.inner.state.lock().expect("login state poisoned");
        persist_auth_state_locked(&self.inner, &state);
    }

    /// The explicit `/admin/auth/login` entry: start or join the ONE round.
    pub fn start_explicit(&self, visible: bool) -> Value {
        self.start_desktop_login(visible, None)
    }

    /// 在独立桌面登录实例中核验候选账号，等浏览器工作线程退出后才释放临时目录。
    pub fn verify_desktop_candidate(
        &self,
        account: String,
        password: String,
        cancel: &AtomicBool,
        mut progress: impl FnMut(&str),
    ) -> Result<(), String> {
        if !self.inner.config.desktop_instance || self.inner.config.role != Role::Local {
            return Err("仅允许本机桌面实例核验".into());
        }
        let initial = self.start_desktop_login(false, Some((account, password)));
        let session = self.inner.state.lock().expect("login state poisoned").session.clone();
        if let Some(session) = session {
            loop {
                let status = self.status();
                let reason = status["login"]["manual_reason"].as_str();
                if cancel.load(Ordering::Acquire)
                    || reason.is_some_and(|value| value != "duo_prompt_waiting")
                {
                    session.cancel.store(true, Ordering::SeqCst);
                    self.inner.condvar.notify_all();
                } else if reason == Some("duo_prompt_waiting") {
                    progress("请在手机上确认新账号的 Duo 推送");
                } else if status["login"]["phase"] == "awaiting_duo" {
                    progress("正在完成新账号的 Duo 验证");
                }
                let result = session.result.lock().expect("login session poisoned");
                if result.is_some() {
                    break;
                }
                // 窗口取消标志无法唤醒登录条件变量。短时等待只用于读取该信号，
                // 登录总截止时间仍由原有会话控制。
                let _wait = session.condvar.wait_timeout(result, Duration::from_millis(150))
                    .expect("login session poisoned");
            }
        } else if initial["state"] != "valid" {
            return Err("无法启动新账号核验，原账号未变".into());
        }
        let status = self.status();
        if cancel.load(Ordering::Acquire) {
            Err("已取消更换账号".into())
        } else if status["state"] == "valid" {
            Ok(())
        } else if status["error"].as_str().is_some_and(|v| v.contains("timeout")) {
            Err("新账号登录超时，原账号未变".into())
        } else {
            Err("新账号认证未通过，请检查账号、密码和验证状态".into())
        }
    }

    pub(crate) fn start_desktop_login(&self, visible: bool, supplied: Option<(String,String)>) -> Value {
        {
            let mut state = self.inner.state.lock().expect("login state poisoned");
            if self
                .inner
                .credential_preparation
                .lock()
                .expect("credential preparation poisoned")
                .as_ref()
                .is_some_and(|preparation| preparation.expires > Instant::now())
            {
                return json!({
                    "state": "failed",
                    "label": "正在同步登录凭据，请稍后重试",
                });
            }
            if self.inner.config.browser_disabled {
                state.auth_state = AuthState::Failed;
                state.error = Some("BrowserDisabled".to_string());
                state.primary = None;
                state.recovery.state = "exhausted".to_string();
                state.recovery.pause_reason = Some("BrowserDisabled".to_string());
                state.recovery.next_attempt_epoch = None;
                state.recovery.retry_scheduled = false;
                self.inner.condvar.notify_all();
                persist_auth_state_locked(&self.inner, &state);
                return status_from_locked(&state, &self.inner);
            }
            // Only a live login task owns the round. A refusal gate also leaves
            // `recovery.state = waiting`, but without a session; it must fall
            // through and re-check the budget so a released window accepts the
            // explicit request directly.
            if active_round(&state) && state.session.is_some() {
                if supplied.is_some() {
                    return json!({"state":"failed","label":"已有登录正在进行，请等待本轮结束"});
                }
                if visible && !state.recovery.visible {
                    state.recovery.visible = true;
                    self.inner.history.note_visible(state.round);
                }
                self.inner.condvar.notify_all();
                return status_from_locked(&state, &self.inner);
            }
            if state.auth_state == AuthState::Failed || state.auth_state == AuthState::Cancelled {
                state.error = None;
                state.primary = None;
                state.login = None;
            }
            if let Err(release) = self.inner.allow_start() {
                self.inner.record_quota_refusal(&mut state, release);
                return status_from_locked(&state, &self.inner);
            }
            begin_round_locked(
                &self.inner,
                &mut state,
                visible,
                Some(ReauthTrigger::Explicit),
                supplied,
            );
        }
        self.status()
    }

    /// Cancel THIS round; the service keeps running.
    pub fn cancel(&self) -> Value {
        let mut state = self.inner.state.lock().expect("login state poisoned");
        cancel_locked(&self.inner, &mut state)
    }

    /// 仅取消调用方指定的当前轮次。
    ///
    /// 轮次比较与取消在同一状态锁内完成，因此旧窗口的取消不会误伤新轮次。
    pub fn cancel_round(&self, round: u64) -> Result<Value, crate::GatewayError> {
        if !self.inner.config.desktop_instance || self.inner.config.role != Role::Local {
            return Err(crate::GatewayError::new(
                403,
                "desktop_login_only",
                "desktop_login_only",
            ));
        }
        if round == 0 {
            return Err(crate::GatewayError::invalid_request(
                "invalid desktop login round",
            ));
        }
        let mut state = self.inner.state.lock().expect("login state poisoned");
        if state.round != round {
            return Err(crate::GatewayError::new(
                409,
                "login_round_stale",
                "login_round_stale",
            ));
        }
        Ok(cancel_locked(&self.inner, &mut state))
    }

    /// 预检一次已经核验成功的轮次，为随后落盘和提交建立短时栅栏。
    ///
    /// 预检只读登录状态，不写磁盘、不修改运行态凭据。预检成功后，新的
    /// 登录轮次会暂缓，直到提交、取消或 30 秒租约到期。
    pub fn prepare_desktop_login_credentials(
        &self,
        round: u64,
        remember: bool,
    ) -> Result<Value, crate::GatewayError> {
        if !self.inner.config.desktop_instance || self.inner.config.role != Role::Local {
            return Err(crate::GatewayError::new(
                403,
                "desktop_login_only",
                "desktop_login_only",
            ));
        }
        if round == 0 {
            return Err(crate::GatewayError::invalid_request(
                "invalid desktop login credentials",
            ));
        }
        let state = self.inner.state.lock().expect("login state poisoned");
        if state.round != round {
            return Err(crate::GatewayError::new(
                409,
                "login_round_stale",
                "login_round_stale",
            ));
        }
        if state.auth_state != AuthState::Valid || state.session.is_some() {
            return Err(crate::GatewayError::new(
                409,
                "login_round_not_verified",
                "login_round_not_verified",
            ));
        }
        let mut preparation = self
            .inner
            .credential_preparation
            .lock()
            .expect("credential preparation poisoned");
        if let Some(existing) = preparation
            .as_ref()
            .filter(|preparation| preparation.expires > Instant::now())
        {
            if existing.round == round {
                return Ok(json!({
                    "prepared": true,
                    "round": round,
                    "remember": remember,
                    "sync_token": existing.token.clone(),
                    "expires_in_s": existing
                        .expires
                        .saturating_duration_since(Instant::now())
                        .as_secs(),
                }));
            }
            return Err(crate::GatewayError::new(
                409,
                "login_round_stale",
                "login_round_stale",
            ));
        }
        let sequence = LOGIN_CREDENTIAL_PREPARATION_SEQUENCE.fetch_add(1, Ordering::Relaxed);
        let token = format!("{:x}-{:x}", std::process::id(), sequence);
        let expires = Instant::now() + LOGIN_CREDENTIAL_PREPARATION_TTL;
        *preparation = Some(LoginCredentialPreparation {
            token: token.clone(),
            round,
            expires,
        });
        Ok(json!({
            "prepared": true,
            "round": round,
            "remember": remember,
            "sync_token": token,
            "expires_in_s": LOGIN_CREDENTIAL_PREPARATION_TTL.as_secs(),
        }))
    }

    /// 提交一次已预检轮次的运行态凭据。
    ///
    /// 本方法不启动或取消登录轮次，也不替换当前 token；已经接收的模型
    /// 请求继续使用原凭据。轮次、令牌、租约或核验状态任一不匹配时不更新。
    pub fn set_desktop_login_credentials(
        &self,
        sync_token: &str,
        round: u64,
        remembered: Option<(String, String)>,
    ) -> Result<Value, crate::GatewayError> {
        if !self.inner.config.desktop_instance || self.inner.config.role != Role::Local {
            return Err(crate::GatewayError::new(
                403,
                "desktop_login_only",
                "desktop_login_only",
            ));
        }
        let remembered = remembered
            .map(|(account, password)| (account.trim().to_string(), password))
            .filter(|(account, password)| !account.is_empty() && !password.is_empty());
        if round == 0 {
            return Err(crate::GatewayError::invalid_request(
                "invalid desktop login credentials",
            ));
        }
        let next = match remembered {
            Some((account, password)) => {
                DesktopLoginCredentials::Remembered(account, password)
            }
            None => DesktopLoginCredentials::Cleared,
        };
        let state = self.inner.state.lock().expect("login state poisoned");
        let mut preparations = self
            .inner
            .credential_preparation
            .lock()
            .expect("credential preparation poisoned");
        let Some(preparation) = preparations.as_ref() else {
            return Err(crate::GatewayError::new(
                409,
                "login_credentials_not_prepared",
                "login_credentials_not_prepared",
            ));
        };
        if preparation.expires <= Instant::now() {
            *preparations = None;
            return Err(crate::GatewayError::new(
                409,
                "login_credentials_expired",
                "login_credentials_expired",
            ));
        }
        if preparation.token != sync_token || preparation.round != round {
            return Err(crate::GatewayError::invalid_request(
                "invalid desktop login credentials",
            ));
        }
        if state.round != round {
            return Err(crate::GatewayError::new(
                409,
                "login_round_stale",
                "login_round_stale",
            ));
        }
        if state.auth_state != AuthState::Valid || state.session.is_some() {
            return Err(crate::GatewayError::new(
                409,
                "login_round_not_verified",
                "login_round_not_verified",
            ));
        }
        preparations
            .take()
            .expect("validated credential preparation");
        let remember = matches!(next, DesktopLoginCredentials::Remembered(_, _));
        *self
            .inner
            .desktop_credentials
            .lock()
            .expect("desktop credentials poisoned") = Some(next);
        Ok(json!({
            "updated": true,
            "remember": remember,
            "round": round,
        }))
    }

    /// Record one auth-watch probe so `/admin/auth/status` carries evidence
    /// without a login round. Python records the same fields from its watch.
    pub fn note_probe(&self, verdict: &str, reason: Option<&str>, upstream_status: Option<u16>) {
        self.note_watch_probe(verdict, reason, upstream_status, None);
    }

    pub(crate) fn quota_recheck_at(&self) -> Option<Instant> {
        self.inner
            .state
            .lock()
            .expect("login state poisoned")
            .quota_recheck_at
    }

    /// The next scheduled bounded recovery retry epoch and deadline, if waiting.
    pub(crate) fn scheduled_retry_deadline(&self) -> Option<(f64, Instant)> {
        let state = self.inner.state.lock().expect("login state poisoned");
        if state.auth_state != AuthState::Failed
            || !state.recovery.retry_scheduled
            || state.session.is_some()
        {
            return None;
        }
        let target_epoch = state.recovery.next_attempt_epoch?;
        let remaining_secs = (target_epoch - profile::epoch_now()).max(0.0);
        Some((
            target_epoch,
            Instant::now() + Duration::from_secs_f64(remaining_secs),
        ))
    }

    /// Keep the quota reservation until the probe completes, so concurrent
    /// business requests cannot start a round while this check is in flight.
    pub(crate) fn begin_quota_recheck(&self, deadline: Instant) -> bool {
        let mut state = self.inner.state.lock().expect("login state poisoned");
        if state.quota_recheck_at != Some(deadline) || state.shutdown {
            return false;
        }
        state.error = None;
        state.gate = None;
        state.recovery.state = "idle".to_string();
        state.recovery.next_attempt_epoch = None;
        self.inner.watch.set_quota_recheck(None);
        true
    }

    /// False means the scheduled quota check was superseded by another round.
    pub(crate) fn note_watch_probe(
        &self,
        verdict: &str,
        reason: Option<&str>,
        upstream_status: Option<u16>,
        quota_check: Option<Instant>,
    ) -> bool {
        let mut state = self.inner.state.lock().expect("login state poisoned");
        if quota_check.is_some() && state.quota_recheck_at != quota_check {
            return false;
        }
        if self.inner.config.role == Role::Local
            && state
                .login
                .as_ref()
                .and_then(|login| login.phase.as_deref())
                == Some("verifying_login")
        {
            // 巡检查的是已发布的凭据，进行中的轮次需要保留候选凭据的核验证据。
            return true;
        }
        let now = profile::epoch_now();
        let last_valid_epoch = if verdict == "valid" {
            Some(now)
        } else {
            state.evidence.last_valid_epoch
        };
        state.evidence = Evidence {
            verdict: Some(verdict.to_string()),
            reason: reason.map(str::to_string),
            upstream_status,
            checked_epoch: Some(now),
            last_valid_epoch,
            source: Some("auth_watch".to_string()),
        };
        state.latest_verification = Some(state.evidence.clone());
        round_policy::apply_watch_result(&self.inner, &mut state, verdict, upstream_status, quota_check);
        persist_auth_state_locked(&self.inner, &state);
        true
    }

    /// Stop the executor for shutdown: the current round is cancelled.
    pub fn shutdown(&self) {
        let mut state = self.inner.state.lock().expect("login state poisoned");
        state.shutdown = true;
        self.inner.clear_quota_recheck(&mut state);
        if let Some(session) = &state.session {
            session.cancel.store(true, Ordering::SeqCst);
            session.condvar.notify_all();
        }
        state.recovery.state = "exhausted".to_string();
        state.recovery.next_attempt_epoch = None;
        state.recovery.pause_reason = Some("stopped".to_string());
        state.recovery.retry_scheduled = false;
        self.inner.condvar.notify_all();
        persist_auth_state_locked(&self.inner, &state);
    }

    /// Whether shutdown already stopped the executor (test/observability seam).
    pub fn is_shutdown(&self) -> bool {
        self.inner
            .state
            .lock()
            .expect("login state poisoned")
            .shutdown
    }
}

impl ReauthenticationProvider for LoginService {
    fn browser_available(&self) -> bool {
        !self.inner.config.browser_disabled
    }

    fn unavailable_reason(&self) -> &'static str {
        "BrowserDisabled"
    }

    fn manual_wait_reason(&self) -> Option<String> {
        let state = self.inner.state.lock().expect("login state poisoned");
        state
            .login
            .as_ref()
            .and_then(|login| login.manual_reason.clone())
            .filter(|reason| reason == "duo_prompt_waiting")
    }

    fn reauthenticate(&self, deadline: Instant) -> ReauthProviderResult {
        self.reauthenticate_round(deadline, None)
    }

    fn reauthenticate_for(
        &self,
        deadline: Instant,
        trigger: ReauthTrigger,
    ) -> ReauthProviderResult {
        self.reauthenticate_round(deadline, Some(trigger))
    }
}

impl LoginService {
    fn reauthenticate_round(
        &self,
        deadline: Instant,
        trigger: Option<ReauthTrigger>,
    ) -> ReauthProviderResult {
        if self.signed_out(){return ReauthProviderResult::Unavailable{reason:"signed_out".into(),retry_after:None};}
        let session = {
            let mut state = self.inner.state.lock().expect("login state poisoned");
            if self
                .inner
                .credential_preparation
                .lock()
                .expect("credential preparation poisoned")
                .as_ref()
                .is_some_and(|preparation| preparation.expires > Instant::now())
            {
                return ReauthProviderResult::Unavailable {
                    reason: "login_credentials_preparing".to_string(),
                    retry_after: Some(1),
                };
            }
            if self.inner.config.browser_disabled {
                return ReauthProviderResult::Unavailable {
                    reason: "BrowserDisabled".to_string(),
                    retry_after: None,
                };
            }
            if let Err(refusal) = round_policy::automatic_admission(&mut state, profile::epoch_now()) {
                return refusal;
            }
            if let Some(session) = state.session.clone() {
                session
            } else if self.inner.config.role == Role::Local
                && trigger == Some(ReauthTrigger::AuthWatch)
                && state.auth_state == AuthState::Valid
            {
                return ReauthProviderResult::Restored;
            } else if let Some(reason) = state
                .error
                .as_deref()
                .filter(|error| error.starts_with("reauth_refused:"))
            {
                let reason = reason
                    .split_once(':')
                    .map(|(_, reason)| reason)
                    .unwrap_or("recovery_in_progress");
                let retry_after = state
                    .recovery
                    .next_attempt_epoch
                    .map(|next| ((next - profile::epoch_now()).max(1.0).ceil() as u64).min(900));
                return ReauthProviderResult::Unavailable {
                    reason: reason.to_string(),
                    retry_after,
                };
            } else if state.recovery.state == "waiting" {
                let retry_after = state
                    .recovery
                    .next_attempt_epoch
                    .map(|next| ((next - profile::epoch_now()).max(1.0).ceil() as u64).min(900));
                return ReauthProviderResult::Unavailable {
                    reason: "recovery_in_progress".to_string(),
                    retry_after,
                };
            } else {
                if let Err(release) = self.inner.allow_start() {
                    self.inner.record_quota_refusal(&mut state, release);
                    return ReauthProviderResult::Unavailable {
                        reason: "global_attempt_cap".to_string(),
                        retry_after: Some(quota_retry_after(release)),
                    };
                }
                begin_round_locked(&self.inner, &mut state, false, trigger, None)
            }
        };
        let mut result = session.result.lock().expect("login session poisoned");
        loop {
            if let Some(outcome) = result.clone() {
                return outcome_to_provider(outcome);
            }
            let now = Instant::now();
            if now >= deadline {
                // ADR 0011: the request's own wait budget does not end the
                // round. A live Duo manual wait is reported as such so the
                // client retries while the account holder is still confirming.
                if let Some(reason) = self.manual_wait_reason() {
                    return ReauthProviderResult::Unavailable {
                        reason,
                        retry_after: Some(30),
                    };
                }
                return ReauthProviderResult::Unavailable {
                    reason: "auth_wait_timeout".to_string(),
                    retry_after: None,
                };
            }
            let timeout = (deadline - now).min(AUTH_WAIT_RECHECK);
            let (guard, _) = session
                .condvar
                .wait_timeout(result, timeout)
                .expect("login session poisoned");
            result = guard;
        }
    }
}

fn outcome_to_provider(outcome: LoginOutcome) -> ReauthProviderResult {
    match outcome {
        LoginOutcome::Valid => ReauthProviderResult::Restored,
        LoginOutcome::Token { .. } => ReauthProviderResult::Unavailable {
            reason: "login_uncommitted".to_string(),
            retry_after: None,
        },
        LoginOutcome::Busy { reason } => ReauthProviderResult::Unavailable {
            reason,
            retry_after: None,
        },
        LoginOutcome::Transient { reason }
        | LoginOutcome::VerificationUnknown { reason }
        | LoginOutcome::Unavailable { reason } => ReauthProviderResult::Unavailable {
            reason,
            retry_after: None,
        },
        other => ReauthProviderResult::Failed {
            reason: other.reason().unwrap_or("login_failed").to_string(),
        },
    }
}

impl LoginInner {
    fn allow_start(&self) -> Result<usize, Instant> {
        let now = Instant::now();
        let mut attempts = self.attempts.lock().expect("login attempts poisoned");
        while attempts.front().is_some_and(|oldest| {
            now.saturating_duration_since(*oldest) >= self.config.attempt_window
        }) {
            attempts.pop_front();
        }
        if attempts.len() >= self.config.max_attempts_per_window {
            return Err(attempts
                .front()
                .map(|oldest| *oldest + self.config.attempt_window)
                .unwrap_or(now + Duration::from_secs(1)));
        }
        attempts.push_back(now);
        Ok(attempts.len())
    }

    fn record_quota_refusal(&self, state: &mut LoginState, release: Instant) {
        let epoch =
            profile::epoch_now() + release.saturating_duration_since(Instant::now()).as_secs_f64();
        state.auth_state = AuthState::NeedsLogin;
        state.error = Some("reauth_refused:global_attempt_cap".to_string());
        state.recovery.state = "waiting".to_string();
        state.recovery.next_attempt_epoch = Some(epoch);
        state.recovery.pause_reason = None;
        state.recovery.retry_scheduled = false;
        state.gate = Some(self.refused_gate("global_attempt_cap"));
        if self.config.role == Role::Local {
            state.quota_recheck_at = Some(release);
            self.watch.set_quota_recheck(Some(epoch));
        }
        self.condvar.notify_all();
        persist_auth_state_locked(self, state);
    }

    fn clear_quota_recheck(&self, state: &mut LoginState) {
        if state.quota_recheck_at.take().is_some() {
            self.watch.set_quota_recheck(None);
        }
    }

    fn refund_start(&self, start: Instant) {
        let mut attempts = self.attempts.lock().expect("login attempts poisoned");
        if let Some(position) = attempts.iter().position(|attempt| *attempt == start) {
            attempts.remove(position);
        }
    }

    fn attempts_in_window(&self) -> usize {
        let now = Instant::now();
        let attempts = self.attempts.lock().expect("login attempts poisoned");
        attempts
            .iter()
            .filter(|attempt| now.saturating_duration_since(**attempt) < self.config.attempt_window)
            .count()
    }

    /// Automatic re-open rounds used inside the rolling day.
    fn retry_count(&self) -> usize {
        let now = Instant::now();
        let mut attempts = self
            .retry_attempts
            .lock()
            .expect("recovery retry attempts poisoned");
        while attempts.front().is_some_and(|oldest| {
            now.saturating_duration_since(*oldest) >= Duration::from_secs(86_400)
        }) {
            attempts.pop_front();
        }
        attempts.len()
    }

    /// Whether one more retryable round may be scheduled today.
    fn retry_schedule_allowed(&self) -> bool {
        self.retry_count() < self.config.recovery_retry_max_per_day
    }

    /// Record one automatic re-open round and return the rolling-day count.
    fn record_retry(&self) -> usize {
        let now = Instant::now();
        let mut attempts = self
            .retry_attempts
            .lock()
            .expect("recovery retry attempts poisoned");
        while attempts.front().is_some_and(|oldest| {
            now.saturating_duration_since(*oldest) >= Duration::from_secs(86_400)
        }) {
            attempts.pop_front();
        }
        attempts.push_back(now);
        attempts.len()
    }

    fn refused_gate(&self, reason: &str) -> Value {
        json!({
            "granted": false,
            "reason": reason,
            "owner_pid": Value::Null,
            "expires_epoch": Value::Null,
            "attempts_in_window": self.attempts_in_window(),
            "max_attempts": self.config.max_attempts_per_window,
            "window_s": self.config.attempt_window.as_secs_f64(),
            "checked_epoch": profile::epoch_now(),
        })
    }
}

fn cancel_locked(inner: &Arc<LoginInner>, state: &mut LoginState) -> Value {
    let active = state.session.is_some() || state.auth_state == AuthState::LoggingIn;
    if !active {
        if state.auth_state == AuthState::Cancelled {
            return json!({
                "cancelled": false,
                "state": "cancelled",
                "detail": "本轮登录已取消；服务继续运行",
            });
        }
        return json!({
            "cancelled": false,
            "state": "no_login_in_progress",
            "detail": "当前没有进行中的登录",
        });
    }
    if let Some(session) = &state.session {
        session.cancel.store(true, Ordering::SeqCst);
        session.condvar.notify_all();
    }
    let round = state.round;
    inner.history.finish(
        round,
        "cancelled",
        Some("cancelled"),
        state.evidence.upstream_status,
        state.evidence.verdict.as_deref(),
    );
    state.round += 1;
    state.recovery.round = state.round;
    state.session = None;
    state.auth_state = AuthState::Cancelled;
    state.error = Some("cancelled".to_string());
    state.primary = None;
    state.login = None;
    state.recovery.state = "exhausted".to_string();
    state.recovery.next_attempt_epoch = None;
    state.recovery.pause_reason = Some("cancelled".to_string());
    state.recovery.last_outcome = Some("cancelled".to_string());
    state.recovery.retry_scheduled = false;
    inner.condvar.notify_all();
    persist_auth_state_locked(inner, state);
    json!({
        "cancelled": true,
        "state": "cancelled",
        "detail": "已取消本轮登录；服务继续运行，普通请求不会自动重开",
    })
}

fn quota_retry_after(release: Instant) -> u64 {
    release
        .saturating_duration_since(Instant::now())
        .as_secs_f64()
        .ceil()
        .clamp(1.0, 900.0) as u64
}

fn begin_round_locked(
    inner: &Arc<LoginInner>,
    state: &mut LoginState,
    visible: bool,
    trigger: Option<ReauthTrigger>,
    supplied: Option<(String,String)>,
) -> Arc<LoginSession> {
    inner.clear_quota_recheck(state);
    state.openwebui_retry.on_begin();
    let timeout = inner.config.login_timeout;
    let deadline = Instant::now() + timeout;
    let started_epoch = profile::epoch_now();
    state.login_window = Some(LoginWindow {
        window_s: timeout.as_secs_f64(),
        deadline_epoch: profile::epoch_now() + timeout.as_secs_f64(),
    });
    state.round += 1;
    state.recovery.round = state.round;
    state.recovery.state = "running".to_string();
    state.browser_catalog_valid = false;
    state.recovery.trigger_source = trigger.map(|trigger| trigger.as_str().to_string());
    state.recovery.trigger_epoch = Some(started_epoch);
    state.recovery.last_outcome = None;
    state.recovery.session_starts = 1;
    state.recovery.next_attempt_epoch = None;
    state.recovery.last_failure_epoch = None;
    state.recovery.last_failure_reason = None;
    state.recovery.pause_reason = None;
    state.recovery.visible = visible;
    state.recovery.last_form = None;
    state.recovery.last_submit_count = 0;
    state.recovery.retry_scheduled = false;
    state.recovery.max_sessions = inner.config.max_sessions;
    state.auth_state = AuthState::LoggingIn;
    state.error = None;
    state.primary = None;
    state.login = None;
    state.gate = Some(json!({
        "granted": true,
        "reason": Value::Null,
        "owner_pid": std::process::id(),
        "expires_epoch": Value::Null,
        "attempts_in_window": inner.attempts_in_window(),
        "max_attempts": inner.config.max_attempts_per_window,
        "window_s": inner.config.attempt_window.as_secs_f64(),
        "checked_epoch": profile::epoch_now(),
    }));
    let manual_browser = inner.config.desktop_instance
        && inner.config.role == Role::Local
        && visible
        && supplied.is_none();
    let session = Arc::new(LoginSession {
        supplied,
        manual_browser,
        deadline,
        cancel: AtomicBool::new(false),
        result: Mutex::new(None),
        condvar: Condvar::new(),
    });
    state.session = Some(Arc::clone(&session));
    inner
        .history
        .begin_at(state.round, trigger, visible, started_epoch);
    if let Some((status, true)) = inner.credentials.bearer_rejection(None) {
        inner.history.note_early_rejection(state.round, status);
    }
    persist_auth_state_locked(inner, state);
    let worker = Arc::clone(inner);
    let round = state.round;
    let session_worker = Arc::clone(&session);
    thread::spawn(move || run_round(worker, round, session_worker));
    session
}

fn active_round(state: &LoginState) -> bool {
    state.recovery.state == "running" || state.recovery.state == "waiting"
}

/// Compose and write the durable auth state document while the login state lock
/// is held. A write failure only logs; the login state machine never fails.
fn persist_auth_state_locked(inner: &LoginInner, state: &LoginState) {
    if !inner.auth_state.is_persistent() {
        return;
    }
    let evidence = state.evidence.as_json();
    let credential = inner.credentials.credential_evidence();
    let token = inner.token_store.load();
    let claims = auth_state::token_claims(token.as_ref());
    let recovery = &state.recovery;
    let document = json!({
        "schema_version": 1,
        "checked_epoch": evidence.get("checked_epoch").cloned().unwrap_or(Value::Null),
        "verdict": evidence.get("verdict").cloned().unwrap_or(Value::Null),
        "reason": evidence.get("reason").cloned().unwrap_or(Value::Null),
        "upstream_status": evidence.get("upstream_status").cloned().unwrap_or(Value::Null),
        "source": evidence.get("source").cloned().unwrap_or(Value::Null),
        "last_valid_epoch": evidence.get("last_valid_epoch").cloned().unwrap_or(Value::Null),
        "latest_verification": state.latest_verification.as_ref().map(Evidence::as_json),
        "openwebui_retry": state.openwebui_retry.persisted(),
        "openwebui_retry_failure": round_policy::durable_failure(state),
        "trigger_epoch": recovery.trigger_epoch,
        "trigger_source": recovery.trigger_source,
        "round": recovery.round,
        "recovery": {
            "state": recovery.state,
            "last_outcome": recovery.last_outcome,
            "last_form": recovery.last_form,
            "last_submit_count": recovery.last_submit_count,
            "session_starts": recovery.session_starts,
            "pause_reason": recovery.pause_reason,
            "last_failure_epoch": recovery.last_failure_epoch,
            "last_failure_reason": recovery.last_failure_reason,
            "next_attempt_epoch": recovery.next_attempt_epoch,
            "retry_scheduled": recovery.retry_scheduled,
            "retry_count": recovery.retry_count,
        },
        "saved_at": claims.get("saved_at").cloned().unwrap_or(Value::Null),
        "token_iat": claims.get("token_iat").cloned().unwrap_or(Value::Null),
        "token_exp": claims.get("token_exp").cloned().unwrap_or(Value::Null),
        "token_jti_sha12": claims.get("token_jti_sha12").cloned().unwrap_or(Value::Null),
        "token_id_sha12": claims.get("token_id_sha12").cloned().unwrap_or(Value::Null),
        "api_key_present": credential.api_key_present,
        "api_key_rejected": credential.api_key_rejected,
        "upstream_401_summary": credential.upstream_401_summary,
    });
    inner.auth_state.write(&document);
}

/// Schedule the bounded automatic re-open after a retryable exhausted round.
fn schedule_recovery_retry(inner: &LoginInner, state: &mut LoginState, reason: &str) {
    if inner.retry_schedule_allowed() {
        state.recovery.retry_count = inner.record_retry();
        state.recovery.retry_scheduled = true;
        state.recovery.next_attempt_epoch =
            Some(profile::epoch_now() + inner.config.recovery_retry_interval.as_secs_f64());
        state.recovery.pause_reason = Some(reason.to_string());
    } else {
        state.recovery.retry_count = inner.retry_count();
        state.recovery.retry_scheduled = false;
        state.recovery.next_attempt_epoch = None;
        state.recovery.pause_reason = Some("retry_exhausted".to_string());
        state.recovery.last_outcome = Some("retry_exhausted".to_string());
    }
}

fn status_from_locked(state: &LoginState, inner: &LoginInner) -> Value {
    let manual_reason = state
        .login
        .as_ref()
        .and_then(|login| login.manual_reason.clone());
    let phase = state
        .login
        .as_ref()
        .and_then(|login| login.phase.as_deref());
    let verifying = phase == Some("verifying_login");
    let early_rejection = inner
        .credentials
        .bearer_rejection(None)
        .and_then(|(status, early)| early.then_some(status));
    let mut label = state.auth_state.label().to_string();
    if state.error.as_deref() == Some("timeout") {
        label = "登录窗口已超时".to_string();
    } else if let Some(reason) = &manual_reason {
        label = format!("{label}（需人工：{reason}）");
    } else if verifying {
        label = if inner.config.role == Role::Local {
            "正在核验登录结果".to_string()
        } else {
            format!("{label}（正在核验登录结果）")
        };
    } else if phase == Some("receiving_session") {
        label = "正在接收 UM 登录结果".to_string();
    } else if phase == Some("awaiting_duo") {
        label = "正在完成 Duo 验证".to_string();
    } else if early_rejection.is_some() && matches!(state.auth_state, AuthState::NeedsLogin) {
        label = "UM 已拒绝当前凭据（尚未到期）".to_string();
    } else if inner.config.role == Role::Local && state.auth_state == AuthState::Unknown {
        label = "暂时无法核验".to_string();
    } else if state.evidence.verdict.as_deref() == Some("unknown")
        && !matches!(state.auth_state, AuthState::Cancelled | AuthState::Failed)
    {
        label = format!(
            "{label}（最近一次检查无法判断：{}）",
            state.evidence.reason.as_deref().unwrap_or("unknown")
        );
    }
    let window = state.login_window.as_ref();
    json!({
        "state": state.auth_state.as_str(),
        "label": label,
        "error": state.error,
        "openwebui_retry_pending": state.openwebui_retry.pending(),
        "primary": state.primary,
        "evidence": state.evidence.as_json(),
        "latest_verification": state.latest_verification.as_ref().map(Evidence::as_json),
        "login": state.login.as_ref().map(LoginProgress::as_json),
        "gate": state.gate,
        "watch": inner.watch.snapshot(),
        "recovery": state.recovery.as_json(),
        "rejected_before_expiry_status": early_rejection,
        "browser_catalog_valid": verifying && state.browser_catalog_valid,
        "login_window_deadline_epoch": window.map(|window| window.deadline_epoch),
        "login_window_s": window.map(|window| window.window_s),
    })
}

fn run_round(inner: Arc<LoginInner>, round: u64, session: Arc<LoginSession>) {
    let mut session_starts = 0usize;
    loop {
        if inner.state.lock().expect("login state poisoned").shutdown {
            finish(
                &inner,
                round,
                &session,
                LoginOutcome::Cancelled {
                    reason: "stopped".to_string(),
                },
            );
            return;
        }
        if session.cancel.load(Ordering::SeqCst) {
            finish(
                &inner,
                round,
                &session,
                LoginOutcome::Cancelled {
                    reason: "cancelled".to_string(),
                },
            );
            return;
        }
        if Instant::now() >= session.deadline {
            finish(
                &inner,
                round,
                &session,
                LoginOutcome::Manual {
                    reason: "timeout".to_string(),
                },
            );
            return;
        }
        if session_starts >= inner.config.max_sessions {
            finish(
                &inner,
                round,
                &session,
                LoginOutcome::Terminal {
                    reason: "attempts_exhausted".to_string(),
                },
            );
            return;
        }
        let start = Instant::now();
        session_starts += 1;
        let visible = {
            let mut state = inner.state.lock().expect("login state poisoned");
            if state.round != round {
                return;
            }
            state.recovery.session_starts = session_starts;
            state.recovery.state = "running".to_string();
            state.recovery.next_attempt_epoch = None;
            state.auth_state = AuthState::LoggingIn;
            state.error = None;
            inner.condvar.notify_all();
            state.recovery.visible
        };
        let outcome = run_browser_session(&inner, round, &session, visible);
        match outcome {
            LoginOutcome::Busy { reason } => {
                inner.refund_start(start);
                let mut state = inner.state.lock().expect("login state poisoned");
                if state.round != round {
                    return;
                }
                state.auth_state = AuthState::NeedsLogin;
                state.error = Some(reason.clone());
                state.recovery.state = "waiting".to_string();
                state.recovery.next_attempt_epoch = None;
                state.recovery.last_failure_epoch = Some(profile::epoch_now());
                state.recovery.last_failure_reason = Some(reason);
                state.recovery.pause_reason = None;
                session_starts = session_starts.saturating_sub(1);
                state.recovery.session_starts = session_starts;
                inner.condvar.notify_all();
                drop(state);
                if !wait_for_retry(&inner, &session, Duration::from_secs(1)) {
                    finish(
                        &inner,
                        round,
                        &session,
                        LoginOutcome::Cancelled {
                            reason: "cancelled".to_string(),
                        },
                    );
                    return;
                }
            }
            LoginOutcome::Transient { reason } => {
                let mut state = inner.state.lock().expect("login state poisoned");
                if state.round != round {
                    return;
                }
                state.recovery.last_failure_epoch = Some(profile::epoch_now());
                state.recovery.last_failure_reason = Some(reason.clone());
                if session_starts >= inner.config.max_sessions {
                    drop(state);
                    finish(
                        &inner,
                        round,
                        &session,
                        LoginOutcome::Terminal {
                            reason: "attempts_exhausted".to_string(),
                        },
                    );
                    return;
                }
                let backoff = REAUTH_RECOVERY_BACKOFF
                    .get(session_starts.saturating_sub(1))
                    .copied()
                    .unwrap_or(Duration::from_secs(600));
                state.recovery.state = "waiting".to_string();
                state.recovery.next_attempt_epoch =
                    Some(profile::epoch_now() + backoff.as_secs_f64());
                state.auth_state = AuthState::NeedsLogin;
                state.error = None;
                state.recovery.pause_reason = None;
                inner.condvar.notify_all();
                drop(state);
                let woke = wait_for_retry(&inner, &session, backoff);
                if !woke {
                    finish(
                        &inner,
                        round,
                        &session,
                        LoginOutcome::Cancelled {
                            reason: "cancelled".to_string(),
                        },
                    );
                    return;
                }
            }
            LoginOutcome::Manual { reason, .. } if reason == "duo_prompt_waiting" && !visible => {
                // ADR 0011: a background round cannot show the Duo prompt and
                // must not open Edge on its own. Keep this round waiting until
                // the account holder explicitly chooses the visible continue.
                let mut state = inner.state.lock().expect("login state poisoned");
                if state.round != round {
                    return;
                }
                state.recovery.state = "waiting".to_string();
                state.recovery.next_attempt_epoch = None;
                state.recovery.last_failure_epoch = None;
                state.recovery.last_failure_reason = None;
                state.recovery.pause_reason = None;
                state.auth_state = AuthState::LoggingIn;
                state.error = None;
                session_starts = session_starts.saturating_sub(1);
                state.recovery.session_starts = session_starts;
                inner.condvar.notify_all();
                drop(state);
                if !wait_for_visible_continue(&inner, &session) {
                    finish(
                        &inner,
                        round,
                        &session,
                        LoginOutcome::Cancelled {
                            reason: "cancelled".to_string(),
                        },
                    );
                    return;
                }
            }
            outcome => {
                finish(&inner, round, &session, outcome);
                return;
            }
        }
    }
}

fn wait_for_retry(inner: &Arc<LoginInner>, session: &Arc<LoginSession>, wait: Duration) -> bool {
    let deadline = (Instant::now() + wait).min(session.deadline);
    while Instant::now() < deadline {
        if session.cancel.load(Ordering::SeqCst) {
            return false;
        }
        if inner.state.lock().expect("login state poisoned").shutdown {
            return false;
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            break;
        }
        let result = session.result.lock().expect("login session poisoned");
        let _ = session
            .condvar
            .wait_timeout(result, remaining.min(Duration::from_secs(1)))
            .expect("login session poisoned");
    }
    true
}

/// Wait until the account holder chooses the visible continue, cancels the
/// round, or the service shuts down.
fn wait_for_visible_continue(inner: &Arc<LoginInner>, session: &Arc<LoginSession>) -> bool {
    loop {
        if session.cancel.load(Ordering::SeqCst) {
            return false;
        }
        let state = inner.state.lock().expect("login state poisoned");
        if state.shutdown || state.recovery.visible {
            return !state.shutdown;
        }
        let remaining = session.deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            // The round loop publishes the expired deadline.
            return true;
        }
        let (state, _) = inner
            .condvar
            .wait_timeout(state, remaining.min(Duration::from_millis(250)))
            .expect("login state poisoned");
        drop(state);
    }
}

fn session_finish(session: &Arc<LoginSession>, outcome: LoginOutcome) {
    *session.result.lock().expect("login session poisoned") = Some(outcome);
    session.condvar.notify_all();
}

fn finish(inner: &Arc<LoginInner>, round: u64, session: &Arc<LoginSession>, outcome: LoginOutcome) {
    let session_outcome = outcome.clone();
    let mut state = inner.state.lock().expect("login state poisoned");
    if state.round != round {
        drop(state);
        session_finish(session, outcome);
        return;
    }
    // An inconclusive network check never carried an upstream HTTP status; do not
    // borrow the previous round's status for this round's record.
    let upstream_status = match &outcome {
        LoginOutcome::VerificationUnknown { .. } => None,
        _ => state.evidence.upstream_status,
    };
    let evidence_verdict = match &outcome {
        LoginOutcome::Valid => Some("valid".to_string()),
        LoginOutcome::VerificationUnknown { .. } => Some("unknown".to_string()),
        LoginOutcome::Rejected { .. } => Some("rejected".to_string()),
        _ => state.evidence.verdict.clone(),
    };
    let (outcome_category, outcome_reason) = history_outcome(&outcome);
    let outcome_reason = if outcome_reason.as_deref() == Some("verification_timeout") {
        state.evidence.reason.as_ref().or(outcome_reason.as_ref())
    } else {
        outcome_reason.as_ref()
    };
    // The durable record is written before the outcome becomes visible to
    // `status()` or the waiting provider, so a caller that observed the finished
    // round can read its history immediately.
    inner.history.finish_at(
        round,
        outcome_category,
        outcome_reason.map(String::as_str),
        upstream_status,
        evidence_verdict.as_deref(),
        profile::epoch_now(),
    );
    if let Some((last_form, last_submit_count)) = state
        .login
        .as_ref()
        .map(|login| (login.form.clone(), login.submit_count))
    {
        state.recovery.last_form = last_form;
        state.recovery.last_submit_count = last_submit_count;
    }
    round_policy::observe_round_outcome(&mut state, &inner.config, &outcome);
    match outcome {
        LoginOutcome::VerificationUnknown { reason } => {
            state.auth_state = AuthState::Unknown;
            state.error = None;
            state.primary = None;
            state.login = None;
            state.login_window = None;
            state.gate = None;
            state.recovery.state = "idle".to_string();
            state.recovery.next_attempt_epoch = None;
            state.recovery.pause_reason = None;
            state.recovery.last_outcome = Some(format!("verification_unknown:{reason}"));
            if reason == "verification_timeout" {
                state.recovery.last_failure_reason = state.evidence.reason.clone();
            }
            let now = profile::epoch_now();
            state.evidence = Evidence {
                verdict: Some("unknown".to_string()),
                reason: Some(reason),
                upstream_status: None,
                checked_epoch: Some(now),
                last_valid_epoch: state.evidence.last_valid_epoch,
                source: Some("login".to_string()),
            };
        }
        LoginOutcome::Valid => {
            state.auth_state = AuthState::Valid;
            state.error = None;
            state.primary = None;
            state.login = None;
            state.recovery.state = "idle".to_string();
            state.recovery.last_outcome = Some("restored".to_string());
            state.recovery.next_attempt_epoch = None;
            state.recovery.retry_scheduled = false;
            state.recovery.last_failure_epoch = None;
            state.recovery.last_failure_reason = None;
            state.recovery.pause_reason = None;
        }
        LoginOutcome::Cancelled { reason } => {
            state.auth_state = AuthState::Cancelled;
            state.error = Some(reason.clone());
            state.primary = None;
            state.login = None;
            state.recovery.state = "exhausted".to_string();
            state.recovery.last_outcome = Some(format!("cancelled:{reason}"));
            state.recovery.next_attempt_epoch = None;
            state.recovery.retry_scheduled = false;
            state.recovery.pause_reason = Some("cancelled".to_string());
        }
        LoginOutcome::Busy { .. } => {
            // The round loop keeps waiting; this branch is not reached.
        }
        LoginOutcome::Transient { .. } | LoginOutcome::Token { .. } => {
            // The round loop keeps waiting; this branch is not reached.
        }
        LoginOutcome::Manual { reason, .. } => {
            state.auth_state = AuthState::Failed;
            state.error = Some(reason.clone());
            state.primary = None;
            state.recovery.state = "exhausted".to_string();
            state.recovery.last_outcome = Some(reason.clone());
            state.recovery.next_attempt_epoch = None;
            state.recovery.last_failure_epoch = Some(profile::epoch_now());
            state.recovery.last_failure_reason = Some(reason.clone());
            state.recovery.pause_reason = Some(reason.clone());
            state.recovery.retry_scheduled = false;
            let has_manual_page_reason = state
                .login
                .as_ref()
                .and_then(|login| login.manual_reason.as_deref())
                .is_some();
            let retryable_timeout = reason == "timeout"
                || (reason == "idle_timeout"
                    && !has_manual_page_reason
                    && !state.openwebui_retry.pending());
            if retryable_timeout && state.openwebui_retry.can_retry_exhausted_round() {
                // Total-budget and non-manual idle timeouts are retryable inside
                // the daily bound; an observed manual-takeover page is not.
                schedule_recovery_retry(inner, &mut state, &reason);
            }
        }
        LoginOutcome::Rejected { reason }
        | LoginOutcome::Unavailable { reason }
        | LoginOutcome::Terminal { reason } => {
            state.auth_state = AuthState::Failed;
            state.error = Some(reason.clone());
            state.primary = None;
            state.login = None;
            state.recovery.state = "exhausted".to_string();
            state.recovery.last_outcome = Some(format!("failed:{reason}"));
            state.recovery.next_attempt_epoch = None;
            state.recovery.last_failure_epoch = Some(profile::epoch_now());
            state.recovery.last_failure_reason = Some(reason.clone());
            state.recovery.pause_reason = Some(reason.clone());
            state.recovery.retry_scheduled = false;
            if reason == "attempts_exhausted" && state.openwebui_retry.can_retry_exhausted_round() {
                schedule_recovery_retry(inner, &mut state, &reason);
            }
        }
    }
    state.session = None;
    persist_auth_state_locked(inner, &state);
    inner.condvar.notify_all();
    drop(state);
    session_finish(session, session_outcome);
}

/// The bounded result category and concrete reason one finished round records.
fn history_outcome(outcome: &LoginOutcome) -> (&'static str, Option<String>) {
    match outcome {
        LoginOutcome::Valid => ("restored", None),
        LoginOutcome::VerificationUnknown { reason } => {
            ("verification_unknown", Some(reason.clone()))
        }
        LoginOutcome::Manual { reason } => {
            let reason = reason
                .strip_prefix(MANUAL_TAKEOVER_REQUIRED_PREFIX)
                .unwrap_or(reason);
            ("manual_takeover", Some(reason.to_string()))
        }
        LoginOutcome::Rejected { reason } => ("rejected", Some(reason.clone())),
        LoginOutcome::Unavailable { reason } => ("unavailable", Some(reason.clone())),
        LoginOutcome::Terminal { reason } => ("terminal", Some(reason.clone())),
        LoginOutcome::Cancelled { reason } => ("cancelled", Some(reason.clone())),
        LoginOutcome::Busy { reason } => ("busy", Some(reason.clone())),
        LoginOutcome::Transient { reason } => ("transient", Some(reason.clone())),
        LoginOutcome::Token { .. } => ("token_uncommitted", None),
    }
}

fn run_browser_session(
    inner: &Arc<LoginInner>,
    round: u64,
    session: &Arc<LoginSession>,
    visible: bool,
) -> LoginOutcome {
    let lock = match acquire_profile_lock(&inner.config.profile_dir) {
        Ok(lock) => lock,
        Err(_busy) => {
            return LoginOutcome::Busy {
                reason: "login_already_running".to_string(),
            }
        }
    };
    if session.cancel.load(Ordering::SeqCst) {
        return LoginOutcome::Cancelled {
            reason: "cancelled".to_string(),
        };
    }
    let browser_path = match inner.factory.resolve_browser() {
        Ok(path) => path,
        Err(error) => {
            return LoginOutcome::Unavailable {
                reason: error.reason,
            }
        }
    };
    inner.factory.cleanup_profile(&inner.config.profile_dir);
    let display = manual_display(&inner.config.display_file);
    if visible && display.is_none() && !visible_login_supported() {
        return LoginOutcome::Unavailable {
            reason: "visible_login_unavailable".to_string(),
        };
    }
    // Windows 桌面巡检与主动登录共用可恢复的最小化会话。仅在确认需要
    // 本人处理 Duo 时显示同一个窗口，不重开浏览器，也不再次提交密码。
    let start_minimized = inner.config.desktop_instance
        && (cfg!(windows) || session.supplied.is_some())
        && !visible
        && (visible_login_supported() || display.is_some());
    let headful = visible || display.is_some() || start_minimized;
    let mut request = LaunchRequest {
        executable: browser_path,
        profile_dir: inner.config.profile_dir.clone(),
        headful,
        start_minimized,
        display,
        initial_url: inner.config.base_url.clone(),
    };
    if inner.config.desktop_instance {
        note_entry_progress(inner, round, "opening_browser", None, None, None);
    }
    let mut browser = match inner.factory.launch(&request) {
        Ok(browser) => Some(browser),
        Err(error) => {
            return LoginOutcome::Unavailable {
                reason: error.reason,
            }
        }
    };
    let outcome = drive_login(inner, round, session, &mut browser, &mut request, visible);
    let close_error = browser.as_mut().and_then(|browser| browser.close().err());
    drop(browser);
    drop(lock);
    match outcome {
        LoginOutcome::Token {
            token,
            verified_at,
            upstream_status,
        } => match close_error {
            None => commit_token(inner, round, session, &token, verified_at, upstream_status),
            // 已核验的令牌独立保存。仅桌面端已确认浏览器退出且验证成功时，
            // 不因浏览器配置文件可能未写完而丢弃令牌。其他清理错误仍失败。
            Some(detail) if inner.config.desktop_instance
                && detail == "browser_graceful_close_timeout"
                && matches!(upstream_status, Some(200..=299)) =>
            {
                inner.history.note_detail(round, Some("browser_graceful_close_timeout"));
                commit_token(inner, round, session, &token, verified_at, upstream_status)
            }
            Some(detail) => LoginOutcome::Terminal {
                reason: format!("browser_cleanup_failed: {detail}"),
            },
        },
        outcome => match close_error {
            None => outcome,
            Some(detail) => LoginOutcome::Terminal {
                reason: format!(
                    "{}; primary outcome: {detail}",
                    outcome.reason().unwrap_or("login_failed")
                ),
            },
        },
    }
}

fn navigate_login_page(inner: &Arc<LoginInner>, round: u64, page: &dyn LoginPage, foreground: bool) {
    let mut navigation_error = None;
    for _ in 0..inner.config.navigation_attempts.max(1) {
        if foreground && page.bring_to_front().is_err() {
            // A missing front-most window is not a credential verdict.
        }
        match page.goto(&inner.config.base_url) {
            Ok(()) => {
                navigation_error = None;
                break;
            }
            Err(error) => navigation_error = Some(error),
        }
    }
    if navigation_error.is_some() {
        // The page did not load on any attempt: keep polling (it may still
        // arrive) but record the failure as visible evidence.
        note_progress(
            inner,
            round,
            "navigation_failed",
            Some(&inner.config.base_url),
            None,
            None,
        );
    }
}

/// Change presentation with the existing profile lock held. Chromium's
/// headless flag belongs to the process and cannot be changed via DevTools.
fn reopen_visible_browser(
    inner: &LoginInner,
    session: &LoginSession,
    browser: &mut Option<Box<dyn LoginBrowser>>,
    request: &mut LaunchRequest,
) -> Result<(), LoginOutcome> {
    request.display = manual_display(&inner.config.display_file);
    if request.display.is_none() && !visible_login_supported() {
        return Err(LoginOutcome::Unavailable {
            reason: "visible_login_unavailable".to_string(),
        });
    }
    let mut previous = browser.take().expect("active headless browser");
    previous.close().map_err(|detail| LoginOutcome::Terminal {
        reason: format!("browser_cleanup_failed: {detail}"),
    })?;
    drop(previous);
    if session.cancel.load(Ordering::SeqCst) {
        return Err(LoginOutcome::Cancelled {
            reason: "cancelled".to_string(),
        });
    }
    if Instant::now() >= session.deadline {
        return Err(LoginOutcome::Manual {
            reason: "timeout".to_string(),
        });
    }
    request.headful = true;
    *browser = Some(
        inner
            .factory
            .launch(request)
            .map_err(|error| LoginOutcome::Unavailable {
                reason: error.reason,
            })?,
    );
    Ok(())
}

fn drive_login(
    inner: &Arc<LoginInner>,
    round: u64,
    session: &Arc<LoginSession>,
    browser: &mut Option<Box<dyn LoginBrowser>>,
    request: &mut LaunchRequest,
    mut visible: bool,
) -> LoginOutcome {
    let runtime = inner
        .desktop_credentials
        .lock()
        .expect("desktop credentials poisoned")
        .clone();
    let (um_account, um_password) = match &session.supplied {
        Some((name, password)) => (name.clone(), password.clone()),
        None => match runtime {
            Some(DesktopLoginCredentials::Remembered(name, password)) => (name, password),
            Some(DesktopLoginCredentials::Cleared) => (String::new(), String::new()),
            None => (
                inner.config.um_account.clone(),
                inner.config.um_password.clone(),
            ),
        },
    };
    let (um_account, um_password) = (&um_account, &um_password);
    let page = browser.as_ref().expect("active login browser").page();
    if inner.config.desktop_instance {
        note_entry_progress(inner, round, "opening_login_page", None, None, None);
    }
    navigate_login_page(inner, round, page, !request.start_minimized);
    let deadline = session.deadline;
    let mut idle_deadline = Instant::now() + inner.config.idle_timeout;
    let mut last_url = page.url();
    let mut last_token: Option<String> = None;
    let mut rejected_tokens: HashSet<String> = HashSet::new();
    let mut verifying: Option<String> = None;
    let mut use_pending_candidate = false;
    let mut verification_retries = 0;
    let mut next_verification = Instant::now();
    let mut clicks = HashMap::new();
    let mut stage_seen: HashMap<String, Instant> = HashMap::new();
    let mut protected_pair_since = None;
    let mut manual_reason: Option<String> = None;
    let mut duo_manual_since: Option<Instant> = None;
    let mut duo_manual_published = false;
    // #101: the UMPASS form may be submitted automatically at most once per
    // round. The submit count and the observed form state are part of the status.
    let mut auto_submissions = inner
        .state
        .lock()
        .expect("login state poisoned")
        .login
        .as_ref()
        .map_or(0, |progress| progress.submit_count);
    let mut last_click_swallowed = false;
    let mut saw_umpass_form = false;
    let mut manual_account_takeover = false;
    let mut manual_input = session.manual_browser;

    while Instant::now() < deadline {
        if session.cancel.load(Ordering::SeqCst) {
            return LoginOutcome::Cancelled {
                reason: "cancelled".to_string(),
            };
        }
        if !visible
            && inner.config.role == Role::Local
            && inner.state.lock().expect("login state poisoned").recovery.visible
        {
            if request.start_minimized {
                let page = browser.as_ref().expect("active login browser").page();
                if page.reveal_for_confirmation().is_err() {
                    return stop_for_manual(inner, round, page, "visible_login_unavailable");
                }
                manual_input = true;
            }
            visible = true;
            if !request.headful {
                if let Err(outcome) = reopen_visible_browser(inner, session, browser, request) {
                    return outcome;
                }
                let page = browser.as_ref().expect("active visible browser").page();
                if inner.config.desktop_instance {
                    note_entry_progress(inner, round, "opening_login_page", None, None, None);
                }
                navigate_login_page(inner, round, page, !request.start_minimized);
                if session.cancel.load(Ordering::SeqCst) {
                    return LoginOutcome::Cancelled {
                        reason: "cancelled".to_string(),
                    };
                }
                if Instant::now() >= deadline {
                    break;
                }
                // Continue verifying the candidate already acquired in this
                // round, even if the new page has yet to restore localStorage.
                use_pending_candidate = verifying.is_some();
                next_verification = Instant::now();
                idle_deadline = Instant::now() + inner.config.idle_timeout;
                last_url = page.url();
                if !use_pending_candidate {
                    clicks.clear();
                    stage_seen.clear();
                    protected_pair_since = None;
                    manual_reason = None;
                    duo_manual_since = None;
                    duo_manual_published = false;
                }
            }
        }
        let page = browser.as_ref().expect("active login browser").page();
        let recheck_headless = !visible && inner.config.role == Role::Local;
        if let Some(outcome) = check_login_window(page, visible) {
            return outcome;
        }
        if !manual_account_takeover && Instant::now() >= idle_deadline {
            return LoginOutcome::Manual {
                reason: "idle_timeout".to_string(),
            };
        }
        let token = match page.read_token() {
            Some(token) => {
                use_pending_candidate = false;
                Some(token)
            }
            None if use_pending_candidate => verifying.clone(),
            None => None,
        };
        if let Some(token) = token.as_ref() {
            if last_token.as_ref() != Some(token) {
                last_token = Some(token.clone());
                idle_deadline = Instant::now() + inner.config.idle_timeout;
                verification_retries = 0;
                next_verification = Instant::now();
                if verifying.is_some() {
                    note_browser_catalog(inner, round, false);
                }
            }
            if let Some((status, early)) = inner.credentials.bearer_rejection(Some(token)) {
                if rejected_tokens.insert(token.clone()) {
                    note_login_evidence(
                        inner,
                        round,
                        "rejected",
                        Some("upstream_rejected"),
                        Some(status),
                        false, // Skipping a previously rejected token is not a new probe.
                    );
                    if early {
                        inner.history.note_early_rejection(round, status);
                    }
                    let _ = page.drop_token();
                    let _ = page.reload();
                    verifying = None;
                    continue;
                }
            }
            if !rejected_tokens.contains(token) && Instant::now() >= next_verification {
                let verdict = if recheck_headless || visible {
                    inner.probe.classify_with_budget(
                        token,
                        deadline.saturating_duration_since(Instant::now()),
                    )
                } else {
                    inner.probe.classify(token)
                };
                if let Some(outcome) = check_login_window(page, visible) {
                    return outcome;
                }
                if (recheck_headless || visible) && Instant::now() >= deadline {
                    return LoginOutcome::VerificationUnknown {
                        reason: "verification_timeout".to_string(),
                    };
                }
                match verdict.verdict {
                    "valid" => {
                        let verified_at = SystemTime::now();
                        // Keep the valid probe's upstream status in the round
                        // evidence; the history record reads it before the round
                        // finishes.
                        note_login_evidence(
                            inner,
                            round,
                            "valid",
                            verdict.reason.as_deref(),
                            verdict.upstream_status,
                            true,
                        );
                        return LoginOutcome::Token {
                            token: token.clone(),
                            verified_at,
                            upstream_status: verdict.upstream_status,
                        };
                    }
                    "rejected" => {
                        rejected_tokens.insert(token.clone());
                        note_login_evidence(
                            inner,
                            round,
                            "rejected",
                            verdict.reason,
                            verdict.upstream_status,
                            true,
                        );
                        if let Some(status) = verdict.upstream_status.filter(|_| {
                            auth_state::rejected_before_expiry(token, profile::epoch_now())
                        }) {
                            inner.history.note_early_rejection(round, status);
                        }
                        if verifying.is_some() {
                            note_browser_catalog(inner, round, false);
                        }
                        let _ = page.drop_token();
                        let _ = page.reload();
                        verifying = None;
                        continue;
                    }
                    _ if visible
                        || (recheck_headless
                            && matches!(
                                verdict.reason,
                                Some("Timeout" | "timeout" | "ConnectionError" | "network_error")
                            )) =>
                    {
                        let first_check_for_candidate = verifying.as_ref() != Some(token);
                        verifying = Some(token.clone());
                        note_login_evidence(
                            inner,
                            round,
                            "unknown",
                            verdict.reason,
                            verdict.upstream_status,
                            true,
                        );
                        note_progress(
                            inner,
                            round,
                            "verifying_login",
                            Some(&page.url()),
                            None,
                            None,
                        );
                        if first_check_for_candidate && inner.config.role == Role::Local {
                            let budget = deadline
                                .saturating_duration_since(Instant::now())
                                .min(Duration::from_secs(3));
                            if !budget.is_zero() {
                                let accessible =
                                    page.catalog_access(&inner.config.base_url, token, budget);
                                note_browser_catalog(inner, round, accessible);
                            }
                        }
                        idle_deadline = Instant::now() + inner.config.idle_timeout;
                        if recheck_headless {
                            // 暂时断连复用现有恢复退避，期间继续观察取消和页面变化。
                            let delay = REAUTH_RECOVERY_BACKOFF[verification_retries];
                            verification_retries =
                                (verification_retries + 1).min(REAUTH_RECOVERY_BACKOFF.len() - 1);
                            next_verification = Instant::now() + delay;
                        }
                    }
                    _ => {
                        // 后台会话没有可见窗口可保留；结束本次会话，后续认证
                        // 巡检负责重新核验。
                        note_login_evidence(
                            inner,
                            round,
                            "unknown",
                            verdict.reason,
                            verdict.upstream_status,
                            true,
                        );
                        return LoginOutcome::VerificationUnknown {
                            reason: verdict
                                .reason
                                .unwrap_or("credential_probe_inconclusive")
                                .to_string(),
                        };
                    }
                }
            }
        }
        if verifying.is_some() && verifying.as_ref() != token.as_ref() {
            // 页面换上了别的 token 或清掉了 token：旧的核验目标已消失。
            verifying = None;
            idle_deadline = Instant::now() + inner.config.idle_timeout;
            note_browser_catalog(inner, round, false);
        }
        if recheck_headless && verifying.is_some() {
            idle_deadline = deadline;
        }

        let url = page.url();
        if url != last_url {
            // The SSO broker and the credential form share a stage name.
            // Give the next page its own rendering and autofill budget.
            if origin_without_query(&url) != origin_without_query(&last_url) {
                stage_seen.remove("umpass");
            }
            protected_pair_since = None;
            last_url = url.clone();
            idle_deadline = Instant::now() + inner.config.idle_timeout;
        }
        if let Some(outcome) = check_login_window(page, visible) {
            return outcome;
        }
        let host = url_host(&url);
        let stage = if !url.is_empty() && url_origin(&url) == url_origin(&inner.config.base_url) {
            "openwebui".to_string()
        } else if UMPASS_SSO_HOSTS
            .iter()
            .any(|allowed| host_matches(&host, allowed))
        {
            "umpass".to_string()
        } else if DUO_WAIT_HOSTS
            .iter()
            .any(|allowed| host_matches(&host, allowed))
        {
            "duo".to_string()
        } else {
            "unknown".to_string()
        };

        // 首次渲染 SSO 按钮的时间不能计入返回页。手机确认期间可能早已耗尽
        // 那个窗口。保留整轮截止时间、点击和提交次数，只重置页面渲染计时。
        if inner.config.desktop_instance && stage != "openwebui" {
            stage_seen.remove("openwebui");
        }
        if stage != "duo" {
            duo_manual_since = None;
            duo_manual_published = false;
        }
        if inner.config.desktop_instance
            && stage == "openwebui"
            && stage_seen.remove("duo").is_some()
            && manual_reason.is_none()
            && verifying.is_none()
        {
            note_progress(
                inner,
                round,
                "receiving_session",
                Some(&url),
                None,
                Some("已返回 UM，正在等待页面完成登录。"),
            );
        }

        if stage == "duo" {
            stage_seen.entry(stage.clone()).or_insert_with(Instant::now);
            idle_deadline = Instant::now() + inner.config.idle_timeout;
            // ADR 0011: entering Duo only publishes progress. A trusted
            // device passes through without any interaction, so a manual reason
            // requires positive page evidence that persists past the short
            // transition window; the request-side auth wait must never mistake
            // the transition for a live manual wait.
            if page.duo_requires_confirmation() {
                let since = *duo_manual_since.get_or_insert_with(Instant::now);
                if since.elapsed() >= inner.config.click_observe_timeout {
                    if !duo_manual_published {
                        if request.start_minimized && !visible {
                            if page.reveal_for_confirmation().is_err() {
                                return stop_for_manual(inner, round, page, "duo_prompt_waiting");
                            }
                            visible = true;
                        }
                        duo_manual_published = true;
                        note_progress(
                            inner,
                            round,
                            "awaiting_duo",
                            Some(&url),
                            Some("duo_prompt_waiting"),
                            Some("请在 Duo 页面确认本次登录"),
                        );
                    }
                    // The desktop form owns this round. Keep its browser alive for
                    // phone approval instead of starting a second sign-in.
                    if !visible && session.supplied.is_none() {
                        return LoginOutcome::Manual {
                            reason: "duo_prompt_waiting".to_string(),
                        };
                    }
                } else {
                    note_progress(
                        inner,
                        round,
                        "awaiting_duo",
                        Some(&url),
                        None,
                        Some("正在完成 Duo 验证"),
                    );
                }
            } else {
                duo_manual_since = None;
                duo_manual_published = false;
                note_progress(
                    inner,
                    round,
                    "awaiting_duo",
                    Some(&url),
                    None,
                    Some("正在完成 Duo 验证"),
                );
            }
        } else if stage == "unknown" && verifying.is_none() {
            stage_seen.entry(stage.clone()).or_insert_with(Instant::now);
            return stop_for_manual(inner, round, page, "unrecognized_page");
        } else if inner.config.desktop_instance
            && stage == "umpass"
            && verifying.is_none()
            && manual_reason.as_deref() == Some("umpass_click_swallowed")
        {
            // 提交后页面可能延迟出现提示。只观察，不再填写或点击。
            if !page.duo_requires_confirmation() && page.any_visible(&UMPASS_MFA_SELECTORS) {
                return stop_for_manual(inner, round, page, "umpass_mfa_required");
            }
            if let Some(outcome) =
                desktop_umpass_notice_outcome(inner, round, page, &url, auto_submissions)
            {
                return outcome;
            }
        } else if manual_reason.is_some() || verifying.is_some() {
            // The automatic flow already stopped (an inconclusive probe, a
            // human-only page, a changed site): never act on a page again,
            // only keep polling for the token or a decisive verdict.
        } else if stage == "openwebui" {
            let count = clicks.entry(stage.clone()).or_insert(0);
            let observation = (*count < inner.config.max_clicks_per_stage)
                .then(|| page.observe_controls(&OPENWEBUI_SSO_BUTTON_SELECTORS))
                .flatten();
            if *count >= inner.config.max_clicks_per_stage {
                manual_reason = Some("openwebui_click_swallowed".to_string());
                note_progress(
                    inner,
                    round,
                    "manual_takeover",
                    Some(&url),
                    manual_reason.as_deref(),
                    None,
                );
            } else if let Some(target) = observation.as_ref().and_then(|sample| sample.target.as_ref()) {
                *count += 1;
                if request.start_minimized {
                    let _ = page.activate_background_sso(target, &url);
                } else {
                    let _ = page.click(target);
                }
                match observe_click(inner, session, page, target, &url) {
                    ClickOutcome::Cancelled => {
                        return LoginOutcome::Cancelled {
                            reason: "cancelled".to_string(),
                        }
                    }
                    ClickOutcome::Advanced => {
                        idle_deadline = Instant::now() + inner.config.idle_timeout;
                    }
                    ClickOutcome::Swallowed => {}
                }
                note_progress(inner, round, "openwebui_clicked", Some(&url), None, None);
            } else {
                let settled = stage_seen.entry(stage.clone()).or_insert_with(Instant::now);
                if settled.elapsed() >= inner.config.stage_settle_timeout {
                    manual_reason = Some(OPENWEBUI_BUTTON_UNRECOGNIZED.to_string());
                    let counts = observation.map(|sample| (sample.matched, sample.visible));
                    let host = url_host(&url);
                    let detail = match counts {
                        Some((matched, visible)) => format!(
                            "openwebui_button_unrecognized phase=openwebui host={host} matched={matched} visible={visible}"
                        ),
                        None => format!(
                            "openwebui_button_unrecognized phase=openwebui host={host} counts=unavailable"
                        ),
                    };
                    inner.history.note_detail(round, Some(&detail));
                    note_progress(
                        inner,
                        round,
                        "manual_takeover",
                        Some(&url),
                        manual_reason.as_deref(),
                        None,
                    );
                }
            }
        } else if stage == "umpass" && !manual_account_takeover {
            let seen = *stage_seen.entry(stage.clone()).or_insert_with(Instant::now);
            if inner.config.desktop_instance {
                note_entry_progress(inner, round, "umpass_form", None, None, None);
            }
            // After the one allowed submission the old form can disappear
            // during navigation. Observe rejection, MFA and session evidence
            // without inspecting the credential inputs again.
            let fields = if auto_submissions == 0 {
                [
                    page.credential_field(&UMPASS_ACCOUNT_SELECTORS),
                    page.credential_field(&UMPASS_PASSWORD_SELECTORS),
                ]
            } else {
                [CredentialField::Missing; 2]
            };
            if fields.iter().any(|field| {
                matches!(field, CredentialField::Filled | CredentialField::ProtectedAutofill)
            }) {
                saw_umpass_form = true;
            }
            if manual_input {
                let fields_trusted = !fields.iter().any(|field| {
                    matches!(
                        field,
                        CredentialField::ReadFailed | CredentialField::Ambiguous
                    )
                });
                let mfa_visible = page.any_visible(&UMPASS_MFA_SELECTORS);
                let field_rejected = umpass_credential_rejected(page, true).is_some();
                let generic_notice = umpass_generic_notice(page).is_some();
                let correction = fields_trusted && (field_rejected || generic_notice);
                let form = if fields == [CredentialField::Filled; 2] {
                    FORM_READY
                } else if fields.contains(&CredentialField::ProtectedAutofill) {
                    FORM_PROTECTED_AUTOFILL
                } else {
                    FORM_MISSING_FIELDS
                };
                if verifying.is_some() {
                    // 核验中的候选凭据优先，不被表单观察覆盖。
                } else if mfa_visible {
                    note_form(
                        inner,
                        round,
                        "browser_input",
                        None,
                        Some("umpass_mfa_required"),
                        FormState {
                            form,
                            detail: None,
                            submit_count: auto_submissions,
                        },
                    );
                } else if correction {
                    note_form(
                        inner,
                        round,
                        "browser_correction",
                        None,
                        None,
                        FormState {
                            form,
                            detail: None,
                            submit_count: auto_submissions,
                        },
                    );
                } else if fields_trusted && seen.elapsed() >= inner.config.stage_settle_timeout {
                    note_form(
                        inner,
                        round,
                        "browser_input",
                        None,
                        None,
                        FormState {
                            form,
                            detail: None,
                            submit_count: auto_submissions,
                        },
                    );
                }
                let poll = inner
                    .config
                    .poll_interval
                    .min(deadline.saturating_duration_since(Instant::now()));
                if let Err(error) = page.wait(poll) {
                    if let Some(outcome) = check_login_window(page, visible) {
                        return outcome;
                    }
                    return LoginOutcome::Transient { reason: error };
                }
                continue;
            }
            let desktop = inner.config.desktop_instance;
            if desktop
                && !page.duo_requires_confirmation()
                && page.any_visible(&UMPASS_MFA_SELECTORS)
            {
                return stop_for_manual(inner, round, page, "umpass_mfa_required");
            }
            // #125: a browser-prefilled account is never overwritten or
            // submitted when it differs from the account the app saved. Pause
            // the automatic round and ask the user which account to use.
            if auto_submissions == 0 && !um_account.is_empty() {
                let account_problem = match page.credential_value(&UMPASS_ACCOUNT_SELECTORS) {
                    Ok(Some(account))
                        if !account.eq_ignore_ascii_case(um_account.trim()) =>
                    {
                        Some(("umpass_account_mismatch", FORM_ACCOUNT_MISMATCH, ACCOUNT_MISMATCH_HINT))
                    }
                    Err(_) => Some((
                        "umpass_account_unreadable",
                        FORM_MISSING_FIELDS,
                        "暂时无法读取 UMPASS 页面账号，请在可见窗口确认",
                    )),
                    _ => None,
                };
                if let Some((reason, form, hint)) = account_problem {
                    note_form(
                        inner,
                        round,
                        "manual_takeover",
                        Some(&url),
                        Some(reason),
                        FormState {
                            form,
                            detail: Some(hint),
                            submit_count: auto_submissions,
                        },
                    );
                    if !visible {
                        return LoginOutcome::Manual {
                            reason: reason.to_string(),
                        };
                    }
                    // Keep observing this window, but leave the form under
                    // the operator's control for the rest of this round.
                    manual_account_takeover = true;
                    manual_reason = Some(reason.to_string());
                    continue;
                }
            }
            // A rejection is only acted on once a UMPASS form was recognized in
            // this round (automatically submitted or completed by the operator).
            // A page that only prompts for credentials must stay a form wait.
            let rejection = if desktop && page.duo_requires_confirmation() {
                None
            } else {
                umpass_credential_rejected(page, desktop)
            };
            let rejection_visible = rejection.is_some();
            let manual_rejection = auto_submissions == 0
                && saw_umpass_form
                && rejection_visible
                && fields[1] != CredentialField::ProtectedAutofill;
            if (auto_submissions > 0 && rejection_visible) || manual_rejection {
                note_form(
                    inner,
                    round,
                    "manual_takeover",
                    Some(&url),
                    None,
                    FormState {
                        form: FORM_REJECTED,
                        detail: Some(REJECTED_HINT),
                        submit_count: auto_submissions,
                    },
                );
                if let Some(selector) = rejection {
                    inner.history.note_detail(round, Some(selector));
                }
                return LoginOutcome::Rejected {
                    reason: "upstream_credential_rejected".to_string(),
                };
            }
            if !desktop && page.any_visible(&UMPASS_MFA_SELECTORS) {
                return stop_for_manual(inner, round, page, "umpass_mfa_required");
            }
            if auto_submissions > 0 {
                // #101: one automatic submission per round. A swallowed submit
                // must not type and submit the same old credentials again.
                if desktop {
                    if let Some(outcome) = desktop_umpass_notice_outcome(
                        inner,
                        round,
                        page,
                        &url,
                        auto_submissions,
                    ) {
                        return outcome;
                    }
                }
                if manual_reason.is_none() && last_click_swallowed {
                    manual_reason = Some("umpass_click_swallowed".to_string());
                    note_form(
                        inner,
                        round,
                        "manual_takeover",
                        Some(&url),
                        manual_reason.as_deref(),
                        FormState {
                            form: FORM_SUBMITTED,
                            detail: Some(SUBMITTED_HINT),
                            submit_count: auto_submissions,
                        },
                    );
                }
            } else if fields != [CredentialField::Filled; 2] {
                // Edge 分步提交预填内容。用同一页两项都处于受保护状态的持续时间，
                // 避免把短暂过渡当作稳定值。复用既有轮询，不为普通空表单增加等待。
                let settled_protected_pair = if fields == [CredentialField::ProtectedAutofill; 2] {
                    protected_pair_since
                        .get_or_insert_with(Instant::now)
                        .elapsed()
                        >= Duration::from_millis(250)
                } else {
                    protected_pair_since = None;
                    false
                };
                let ready_to_fill = desktop
                    && trusted_umpass_credential_origin(&url)
                    && !um_account.is_empty()
                    && !um_password.is_empty()
                    && (fields == [CredentialField::Empty; 2] || settled_protected_pair);
                if !ready_to_fill && seen.elapsed() < inner.config.stage_settle_timeout {
                    // 下一轮重新读取字段，避免在表单就绪前写入或误报缺少凭据。
                } else {
                    // Only type credentials into the exact HTTPS SSO origins.
                    if !trusted_umpass_credential_origin(&url) {
                        note_form(
                            inner,
                            round,
                            "manual_takeover",
                            Some(&url),
                            Some("umpass_credentials_untrusted_origin"),
                            FormState {
                                form: FORM_UNTRUSTED_ORIGIN,
                                detail: Some(UNTRUSTED_ORIGIN_HINT),
                                submit_count: auto_submissions,
                            },
                        );
                        return LoginOutcome::Terminal {
                            reason: "umpass_credentials_untrusted_origin".to_string(),
                        };
                    }
                    let protected_autofill = fields.contains(&CredentialField::ProtectedAutofill);
                    if um_account.is_empty() || um_password.is_empty() {
                        note_umpass_fields(inner, round, fields, "not_attempted_no_credentials");
                        let (reason, form, detail) = if protected_autofill {
                            (
                                PROTECTED_AUTOFILL_REASON,
                                FORM_PROTECTED_AUTOFILL,
                                PROTECTED_AUTOFILL_HINT,
                            )
                        } else {
                            (
                                "umpass_prefill_missing",
                                FORM_MISSING_FIELDS,
                                MISSING_FIELDS_HINT,
                            )
                        };
                        note_form(
                            inner,
                            round,
                            "waiting_for_credentials",
                            Some(&url),
                            Some(reason),
                            FormState {
                                form,
                                detail: Some(detail),
                                submit_count: auto_submissions,
                            },
                        );
                        if !visible {
                            return stop_for_manual(inner, round, page, reason);
                        }
                    } else {
                        // Explicit environment credentials are a pair. Never combine a
                        // browser-prefilled account with another password.
                        let failure = if page
                            .fill(&UMPASS_ACCOUNT_SELECTORS, um_account)
                            .is_err()
                        {
                            Some("account_fill_failed")
                        } else if page
                            .fill(&UMPASS_PASSWORD_SELECTORS, um_password)
                            .is_err()
                        {
                            Some("password_fill_failed")
                        } else {
                            None
                        };
                        note_umpass_fields(
                            inner,
                            round,
                            fields,
                            failure.unwrap_or("fill_calls_succeeded"),
                        );
                        if failure.is_some() {
                            return stop_for_manual(inner, round, page, "umpass_prefill_missing");
                        }
                    }
                }
            } else if !trusted_umpass_credential_origin(&url) {
                // A filled form is only submitted on the exact HTTPS SSO origin.
                note_form(
                    inner,
                    round,
                    "manual_takeover",
                    Some(&url),
                    Some("umpass_credentials_untrusted_origin"),
                    FormState {
                        form: FORM_UNTRUSTED_ORIGIN,
                        detail: Some(UNTRUSTED_ORIGIN_HINT),
                        submit_count: auto_submissions,
                    },
                );
                return LoginOutcome::Terminal {
                    reason: "umpass_credentials_untrusted_origin".to_string(),
                };
            } else if let Some(target) = page.one_visible(&UMPASS_SUBMIT_SELECTORS) {
                auto_submissions += 1;
                note_submission(inner, round, Some(&url), auto_submissions);
                if request.start_minimized && !visible {
                    let _ = page.submit_background_form(&target, &url);
                } else {
                    let _ = page.click(&target);
                }
                last_click_swallowed = match observe_click(inner, session, page, &target, &url) {
                    ClickOutcome::Cancelled => {
                        return LoginOutcome::Cancelled {
                            reason: "cancelled".to_string(),
                        }
                    }
                    ClickOutcome::Advanced => {
                        idle_deadline = Instant::now() + inner.config.idle_timeout;
                        false
                    }
                    ClickOutcome::Swallowed => true,
                };
                if let Some(outcome) = check_login_window(page, visible) {
                    return outcome;
                }
                if desktop {
                    if let Some(outcome) = desktop_umpass_notice_outcome(
                        inner,
                        round,
                        page,
                        &url,
                        auto_submissions,
                    ) {
                        return outcome;
                    }
                } else if let Some(selector) = umpass_credential_rejected(page, false) {
                    note_form(
                        inner,
                        round,
                        "manual_takeover",
                        Some(&url),
                        None,
                        FormState {
                            form: FORM_REJECTED,
                            detail: Some(REJECTED_HINT),
                            submit_count: auto_submissions,
                        },
                    );
                    inner.history.note_detail(round, Some(selector));
                    return LoginOutcome::Rejected {
                        reason: "upstream_credential_rejected".to_string(),
                    };
                }
            } else {
                let (form, detail) = if page.any_visible(&UMPASS_SUBMIT_SELECTORS) {
                    (FORM_SUBMIT_AMBIGUOUS, AMBIGUOUS_SUBMIT_HINT)
                } else {
                    (FORM_SUBMIT_UNRECOGNIZED, UNRECOGNIZED_SUBMIT_HINT)
                };
                let settled = stage_seen.entry(stage.clone()).or_insert_with(Instant::now);
                if settled.elapsed() >= inner.config.stage_settle_timeout && manual_reason.is_none()
                {
                    manual_reason = Some("umpass_submit_unrecognized".to_string());
                    note_form(
                        inner,
                        round,
                        "manual_takeover",
                        Some(&url),
                        manual_reason.as_deref(),
                        FormState {
                            form,
                            detail: Some(detail),
                            submit_count: auto_submissions,
                        },
                    );
                }
            }
        }

        let poll = inner
            .config
            .poll_interval
            .min(deadline.saturating_duration_since(Instant::now()));
        if let Err(error) = page.wait(poll) {
            if let Some(outcome) = check_login_window(page, visible) {
                return outcome;
            }
            return LoginOutcome::Transient { reason: error };
        }
    }

    if verifying.is_some() {
        // 本轮截止时仍未核验出结论：凭据保持未发布、未落盘。
        return LoginOutcome::VerificationUnknown {
            reason: "verification_timeout".to_string(),
        };
    }
    // A round that runs out of its total budget reports the real result. A Duo
    // prompt that was still waiting is progress evidence, not a guess that the
    // account holder failed to confirm.
    let reason = manual_reason.unwrap_or_else(|| "timeout".to_string());
    LoginOutcome::Manual {
        reason: reason.clone(),
    }
}

fn note_browser_catalog(inner: &LoginInner, round: u64, valid: bool) {
    let mut state = inner.state.lock().expect("login state poisoned");
    if state.round == round {
        state.browser_catalog_valid = valid;
    }
}

fn note_login_evidence(
    inner: &Arc<LoginInner>,
    round: u64,
    verdict: &str,
    reason: Option<&str>,
    upstream_status: Option<u16>,
    measured: bool,
) {
    let mut state = inner.state.lock().expect("login state poisoned");
    if state.round != round {
        return;
    }
    let now = profile::epoch_now();
    let last_valid_epoch = if verdict == "valid" {
        Some(now)
    } else {
        state.evidence.last_valid_epoch
    };
    state.evidence = Evidence {
        verdict: Some(verdict.to_string()),
        reason: reason.map(str::to_string),
        upstream_status,
        checked_epoch: Some(now),
        last_valid_epoch,
        source: Some("login".to_string()),
    };
    if measured {
        state.latest_verification = Some(state.evidence.clone());
    }
}

fn commit_token(
    inner: &Arc<LoginInner>,
    round: u64,
    session: &Arc<LoginSession>,
    token: &str,
    verified_at: SystemTime,
    verified_status: Option<u16>,
) -> LoginOutcome {
    if session.cancel.load(Ordering::SeqCst) {
        return LoginOutcome::Cancelled {
            reason: "cancelled".to_string(),
        };
    }
    let round_started_epoch = {
        let state = inner.state.lock().expect("login state poisoned");
        if state.round != round {
            return LoginOutcome::Terminal {
                reason: "superseded".to_string(),
            };
        }
        state.recovery.trigger_epoch
    };
    let document = match inner.token_store.save(token, None) {
        Ok(document) => document,
        Err(_) => {
            return LoginOutcome::Terminal {
                reason: "token_save_failed".to_string(),
            }
        }
    };
    if inner.config.desktop_instance && signed_out(&inner.config.token_file) {
        if std::fs::remove_file(inner.config.token_file.with_file_name("signed-out")).is_err(){
            return LoginOutcome::Terminal{reason:"sign_in_state_write_failed".into()};
        }
    }
    inner.credentials.publish_verified_credential(
        &document.token,
        document.api_key.as_deref(),
        VerifiedLogin {
            round,
            round_started_epoch,
            verified_at,
        },
    );
    let now = profile::epoch_now();
    let mut state = inner.state.lock().expect("login state poisoned");
    // Prefer the verified probe's own status so a concurrent watch probe using
    // the previous token during browser close cannot leak a stale 401 here.
    let upstream_status = verified_status.or_else(|| {
        state
            .evidence
            .upstream_status
            .filter(|status| (200..300).contains(status))
    });
    state.evidence = Evidence {
        verdict: Some("valid".to_string()),
        reason: None,
        upstream_status,
        checked_epoch: Some(now),
        last_valid_epoch: Some(now),
        source: Some("login".to_string()),
    };
    LoginOutcome::Valid
}

fn check_login_window(page: &dyn LoginPage, visible: bool) -> Option<LoginOutcome> {
    if !page.is_closed() {
        return None;
    }
    if visible {
        return Some(LoginOutcome::Cancelled {
            reason: "window_closed".to_string(),
        });
    }
    Some(LoginOutcome::Transient {
        reason: "window_closed".to_string(),
    })
}

fn note_umpass_fields(
    inner: &LoginInner,
    round: u64,
    [account, password]: [CredentialField; 2],
    fallback: &'static str,
) {
    let detail = format!(
        "umpass_form account:{} password:{} fallback:{fallback}",
        account.diagnostic_name(),
        password.diagnostic_name()
    );
    inner.history.note_detail(round, Some(&detail));
}

fn stop_for_manual(
    inner: &Arc<LoginInner>,
    round: u64,
    page: &dyn LoginPage,
    reason: &str,
) -> LoginOutcome {
    let url = page.url();
    note_progress(
        inner,
        round,
        "manual_takeover",
        Some(&url),
        Some(reason),
        None,
    );
    LoginOutcome::Manual {
        reason: format!("{MANUAL_TAKEOVER_REQUIRED_PREFIX}{reason}"),
    }
}

fn note_progress(
    inner: &Arc<LoginInner>,
    round: u64,
    phase: &str,
    origin: Option<&str>,
    manual_reason: Option<&str>,
    detail: Option<&str>,
) {
    let mut state = inner.state.lock().expect("login state poisoned");
    if state.round != round {
        return;
    }
    let previous = state.login.take().unwrap_or_default();
    let origin = origin
        .filter(|origin| !origin.is_empty())
        .map(origin_without_query);
    state.login = Some(LoginProgress {
        phase: Some(phase.to_string()),
        origin,
        manual_reason: manual_reason.map(str::to_string),
        detail: detail.map(str::to_string),
        form: previous.form,
        submit_count: previous.submit_count,
    });
    if let Some(reason) = manual_reason {
        if LOGIN_TERMINAL_MANUAL_REASONS.contains(&reason) {
            state.error = Some(format!("{MANUAL_TAKEOVER_REQUIRED_PREFIX}{reason}"));
        }
    }
    inner.condvar.notify_all();
}

#[derive(Clone, Copy)]
struct FormState<'a> {
    form: &'a str,
    detail: Option<&'a str>,
    submit_count: usize,
}

fn note_form(
    inner: &Arc<LoginInner>,
    round: u64,
    phase: &str,
    origin: Option<&str>,
    manual_reason: Option<&str>,
    form: FormState<'_>,
) {
    let mut state = inner.state.lock().expect("login state poisoned");
    if state.round != round {
        return;
    }
    let origin = origin
        .filter(|origin| !origin.is_empty())
        .map(origin_without_query);
    state.login = Some(LoginProgress {
        phase: Some(phase.to_string()),
        origin,
        manual_reason: manual_reason.map(str::to_string),
        detail: form.detail.map(str::to_string),
        form: Some(form.form.to_string()),
        submit_count: form.submit_count,
    });
    if let Some(reason) = manual_reason {
        // 已在可见窗口等待用户完成验证，当前轮次仍然运行。
        if phase != "browser_input" && LOGIN_TERMINAL_MANUAL_REASONS.contains(&reason) {
            state.error = Some(format!("{MANUAL_TAKEOVER_REQUIRED_PREFIX}{reason}"));
        }
    }
    inner.history.note_submission(round, form.submit_count);
    inner.condvar.notify_all();
}

fn note_entry_progress(
    inner: &Arc<LoginInner>,
    round: u64,
    phase: &str,
    origin: Option<&str>,
    manual_reason: Option<&str>,
    detail: Option<&str>,
) {
    let allowed = {
        let state = inner.state.lock().expect("login state poisoned");
        if state.round != round {
            return;
        }
        let current = state
            .login
            .as_ref()
            .and_then(|login| login.phase.as_deref());
        match phase {
            "opening_browser" => current.is_none(),
            "opening_login_page" => matches!(
                current,
                None | Some("opening_browser" | "opening_login_page")
            ),
            "umpass_form" => matches!(
                current,
                None | Some(
                    "opening_browser"
                        | "opening_login_page"
                        | "openwebui_clicked"
                        | "umpass_form"
                )
            ),
            _ => false,
        }
    };
    if allowed {
        note_progress(inner, round, phase, origin, manual_reason, detail);
    }
}

fn note_submission(inner: &Arc<LoginInner>, round: u64, origin: Option<&str>, submit_count: usize) {
    note_form(
        inner,
        round,
        "umpass_submitted",
        origin,
        None,
        FormState {
            form: FORM_READY,
            detail: Some(SUBMITTED_HINT),
            submit_count,
        },
    );
}

fn on_umpass_host(page: &dyn LoginPage) -> bool {
    let host = url_host(&page.url());
    UMPASS_SSO_HOSTS
        .iter()
        .any(|allowed| host_matches(&host, allowed))
}

fn umpass_credential_rejected(
    page: &dyn LoginPage,
    desktop_instance: bool,
) -> Option<&'static str> {
    if !on_umpass_host(page) {
        return None;
    }
    if desktop_instance {
        page.first_visible(&UMPASS_FIELD_ERROR_SELECTORS)
    } else {
        page.first_visible(&UMPASS_ERROR_SELECTORS)
    }
}

fn umpass_generic_notice(page: &dyn LoginPage) -> Option<&'static str> {
    if !on_umpass_host(page) {
        return None;
    }
    page.first_visible(&UMPASS_GENERIC_NOTICE_SELECTORS)
}

fn desktop_umpass_notice_outcome(
    inner: &Arc<LoginInner>,
    round: u64,
    page: &dyn LoginPage,
    url: &str,
    submit_count: usize,
) -> Option<LoginOutcome> {
    if !inner.config.desktop_instance
        || !on_umpass_host(page)
        || page.duo_requires_confirmation()
    {
        return None;
    }
    let may_handle = {
        let state = inner.state.lock().expect("login state poisoned");
        if state.round != round {
            return None;
        }
        let login = state.login.as_ref();
        let phase = login.and_then(|login| login.phase.as_deref());
        let manual_reason = login.and_then(|login| login.manual_reason.as_deref());
        phase.is_none()
            || phase == Some("umpass_submitted")
            || (phase == Some("manual_takeover")
                && manual_reason == Some("umpass_click_swallowed"))
    };
    if !may_handle {
        return None;
    }
    if page.any_visible(&UMPASS_MFA_SELECTORS) {
        return None;
    }
    if let Some(selector) = umpass_credential_rejected(page, true) {
        note_form(
            inner,
            round,
            "manual_takeover",
            Some(url),
            None,
            FormState {
                form: FORM_REJECTED,
                detail: Some(REJECTED_HINT),
                submit_count,
            },
        );
        inner.history.note_detail(round, Some(selector));
        return Some(LoginOutcome::Rejected {
            reason: "upstream_credential_rejected".to_string(),
        });
    }
    if umpass_generic_notice(page).is_some() {
        note_form(
            inner,
            round,
            "umpass_submitted",
            None,
            Some(UMPASS_FORM_NOTICE),
            FormState {
                form: FORM_SUBMITTED,
                detail: Some(FORM_NOTICE_HINT),
                submit_count,
            },
        );
        return Some(LoginOutcome::Manual {
            reason: UMPASS_FORM_NOTICE.to_string(),
        });
    }
    None
}

enum ClickOutcome {
    Advanced,
    Swallowed,
    Cancelled,
}

fn observe_click(
    inner: &Arc<LoginInner>,
    session: &Arc<LoginSession>,
    page: &dyn LoginPage,
    target: &VisibleTarget,
    before_url: &str,
) -> ClickOutcome {
    let deadline = Instant::now() + inner.config.click_observe_timeout;
    while Instant::now() < deadline {
        if session.cancel.load(Ordering::SeqCst) {
            return ClickOutcome::Cancelled;
        }
        if page.url() != before_url {
            return ClickOutcome::Advanced;
        }
        if !page.any_visible(&[target.selector.as_str()]) {
            return ClickOutcome::Advanced;
        }
        if let Err(error) = page.wait(Duration::from_millis(250)) {
            let _ = error;
            return ClickOutcome::Swallowed;
        }
    }
    ClickOutcome::Swallowed
}

fn url_origin(url: &str) -> String {
    let Some((scheme, rest)) = url.split_once("://") else {
        return String::new();
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    if scheme.is_empty() || authority.is_empty() {
        return String::new();
    }
    format!(
        "{}://{}",
        scheme.to_ascii_lowercase(),
        authority.to_ascii_lowercase()
    )
}

fn url_host(url: &str) -> String {
    let Some((_, rest)) = url.split_once("://") else {
        return String::new();
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    let host = authority
        .rsplit_once('@')
        .map_or(authority, |(_, host)| host);
    let host = host.split(':').next().unwrap_or(host);
    host.to_ascii_lowercase()
}

fn trusted_umpass_credential_origin(url: &str) -> bool {
    let origin = url_origin(url);
    UMPASS_SSO_HOSTS
        .iter()
        .any(|host| origin == format!("https://{host}") || origin == format!("https://{host}:443"))
}

fn host_matches(host: &str, allowed: &str) -> bool {
    host == allowed || host.ends_with(&format!(".{allowed}"))
}

fn origin_without_query(url: &str) -> String {
    let Some((scheme, rest)) = url.split_once("://") else {
        return String::new();
    };
    let authority_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..authority_end];
    let path = rest[authority_end..]
        .split(['?', '#'])
        .next()
        .unwrap_or_default();
    if scheme.is_empty() || authority.is_empty() {
        return String::new();
    }
    format!(
        "{}://{}{}",
        scheme.to_ascii_lowercase(),
        authority.to_ascii_lowercase(),
        path
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn desktop_credentials_do_not_inherit_the_visible_playwright_driver() {
        let mut config = GatewayConfig {
            role: crate::config::Role::Local,
            candidate: false,
            desktop_instance: true,
            ..GatewayConfig::default()
        };
        let choose = |config: &GatewayConfig| local_playwright(config, Some("fixture".into()));
        assert!(choose(&config).is_none());
        config.desktop_instance = false;
        assert_eq!(choose(&config).unwrap().driver_name(), "playwright");
        config.candidate = true;
        assert!(choose(&config).is_none());
    }

    #[test]
    fn hosts_match_only_the_exact_host_or_a_subdomain() {
        assert!(host_matches("websso.um.edu.mo", "websso.um.edu.mo"));
        assert!(host_matches("login.websso.um.edu.mo", "websso.um.edu.mo"));
        assert!(!host_matches(
            "websso.um.edu.mo.evil.example",
            "websso.um.edu.mo"
        ));
    }

    #[test]
    fn the_url_origin_and_host_ignore_userinfo_and_query() {
        assert_eq!(
            url_origin("https://chat.example/path?code=secret"),
            "https://chat.example"
        );
        assert_eq!(
            url_host("https://user@chat.example:8443/path"),
            "chat.example"
        );
        assert_eq!(
            origin_without_query("https://chat.example/path?code=secret"),
            "https://chat.example/path"
        );
        assert_eq!(origin_without_query("not a url"), "");
    }
}
