//! Read-only 8003 surface: health, readiness, version and model catalog.
//!
//! The shapes follow `chat2api/chat2api.py` (`health_snapshot`,
//! `readiness_snapshot`, the `/v1/version` handler and `list_models`). Missing
//! observations stay `null` and are never folded into 0/false.

use std::collections::{HashMap, VecDeque};
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::{json, Number, Value};
use sha2::{Digest, Sha256};

use crate::config::{
    parse_upstream_base_url, upstream_host_header, upstream_uses_tls, ConfigError, GatewayConfig, Role,
};
use crate::error::GatewayError;
use crate::event_log::EventLog;
use crate::http::Response;
use crate::login::{
    CredentialEvidence, CredentialProbe, CredentialSink, CredentialVerdict, VerifiedLogin,
};
use crate::tls::{self, UpstreamStream};
use crate::upstream::MAX_UPSTREAM_ERROR_TEXT;
use crate::upstream_fault::{
    fault_class_of_status, summarize_error_text, FaultClass, FaultObservation, FaultSource,
    UpstreamFaultLog, NO_HEALTHY_UPSTREAM,
};

pub const CHAT2API_VERSION: &str = "1.0.0";
pub const CHAT2API_SOURCE_REV: &str = "e2d60349";
pub const DEFAULT_BUILD_ID: &str = "e2d60349+rust-s1a";
/// Python `AUTH_WATCH_PROBE_TIMEOUT_S`: the readiness/auth probe budget.
pub const PROBE_TIMEOUT: Duration = Duration::from_secs(20);
pub const MODELS_CACHE_TTL: Duration = Duration::from_secs(60);
pub const REPETITION_GUARD_AUTO_RETRIES: u32 = 5;
pub const UPSTREAM_AUTO_RETRIES: u32 = 5;
pub const UPSTREAM_SLOW_AUTO_RETRIES: u32 = 2;
pub const UPSTREAM_SLOW_RETRY_THRESHOLD_S: f64 = 30.0;
pub const MAX_TOTAL_ATTEMPTS: u32 = 12;
pub const MAX_REQUEST_SECONDS: u32 = 540;
pub const MAX_IMAGES: u32 = 16;
pub const AUTO_TRIM_HISTORICAL_IMAGES: bool = true;
pub const AUTO_TRIM_CURRENT_TURN_IMAGES: bool = false;
pub const REAUTH_MAX_SESSIONS_PER_CYCLE: u32 = 6;
/// Python `EFFORT_LEVELS`: suffix -> OpenAI `reasoning_effort`.
pub const EFFORT_LEVELS: [(&str, &str); 4] = [
    ("Fast", "none"),
    ("Low", "low"),
    ("Medium", "medium"),
    ("High", "high"),
];
/// Python `Proxy.call`'s non-stream socket budget for a local `/api/*`
/// passthrough.
pub const PASSTHROUGH_TIMEOUT: Duration = Duration::from_secs(600);

/// One upstream HTTP observation.
#[derive(Debug)]
pub struct UpstreamResponse {
    pub status: u16,
    pub headers: HashMap<String, String>,
    pub body: Vec<u8>,
}

/// Why an upstream request could not produce an HTTP response.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UpstreamFailure {
    Timeout,
    ConnectionError,
}

impl UpstreamFailure {
    pub fn name(self) -> &'static str {
        match self {
            Self::Timeout => "Timeout",
            Self::ConnectionError => "ConnectionError",
        }
    }
}

/// A browser-like User-Agent: the public Cloudflare edge refuses requests
/// without a browser signature (error 1010); the loopback upstream ignores the
/// header. It is a request header, not a credential.
pub const USER_AGENT: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/120.0 Safari/537.36";

/// A minimal HTTP/1.1 client for the loopback upstream.
pub struct UpstreamClient {
    host: String,
    host_header: String,
    port: u16,
    timeout: Duration,
    tls: bool,
    /// Only the public Key probe sets a browser UA; the gateway's own upstream
    /// calls keep no User-Agent.
    user_agent: Option<String>,
}

impl UpstreamClient {
    pub fn from_config(config: &GatewayConfig) -> Result<Self, ConfigError> {
        let (host, port) = parse_upstream_base_url(&config.upstream_base_url)?;
        Ok(Self {
            host_header: upstream_host_header(&config.upstream_base_url)?,
            host,
            port,
            timeout: config.upstream_timeout,
            tls: upstream_uses_tls(&config.upstream_base_url),
            user_agent: None,
        })
    }

    /// Attach the browser-like User-Agent used only by the public Key probe.
    pub fn with_user_agent(mut self, user_agent: &str) -> Self {
        self.user_agent = Some(user_agent.to_string());
        self
    }

    pub fn get(
        &self,
        path: &str,
        bearer: Option<&str>,
    ) -> Result<UpstreamResponse, UpstreamFailure> {
        self.request("GET", path, bearer, None, self.timeout)
    }

    /// One upstream request for the local `/api/*` passthrough.
    ///
    /// Python `Proxy.call` sends the stored bearer, the JSON body and the
    /// default 600 second non-stream socket budget; the client's own credential
    /// never leaves this process.
    pub fn request(
        &self,
        method: &str,
        path: &str,
        bearer: Option<&str>,
        body: Option<&[u8]>,
        timeout: Duration,
    ) -> Result<UpstreamResponse, UpstreamFailure> {
        let addresses: Vec<std::net::SocketAddr> = format!("{}:{}", self.host, self.port)
            .to_socket_addrs()
            .map_err(|_| UpstreamFailure::ConnectionError)?
            .collect();
        if addresses.is_empty() {
            return Err(UpstreamFailure::ConnectionError);
        }
        let mut last = UpstreamFailure::ConnectionError;
        let mut connected = None;
        for address in addresses {
            match TcpStream::connect_timeout(&address, timeout) {
                Ok(stream) => {
                    connected = Some(stream);
                    break;
                }
                Err(error) if error.kind() == std::io::ErrorKind::TimedOut => {
                    last = UpstreamFailure::Timeout
                }
                Err(_) => {}
            }
        }
        let stream = connected.ok_or(last)?;
        let _ = stream.set_read_timeout(Some(timeout));
        let _ = stream.set_write_timeout(Some(timeout));
        let mut stream: UpstreamStream = if self.tls {
            Box::new(tls::wrap(stream, &self.host).map_err(|_| UpstreamFailure::ConnectionError)?)
        } else {
            Box::new(stream)
        };
        let mut request = format!(
            "{method} {path} HTTP/1.1\r\nHost: {}\r\nAccept: application/json\r\n\
             Connection: close\r\n",
            self.host_header
        );
        if let Some(user_agent) = &self.user_agent {
            request.push_str(&format!("User-Agent: {user_agent}\r\n"));
        }
        if let Some(bearer) = bearer {
            request.push_str(&format!("Authorization: Bearer {bearer}\r\n"));
        }
        if let Some(body) = body {
            request.push_str("Content-Type: application/json\r\n");
            request.push_str(&format!("Content-Length: {}\r\n", body.len()));
        }
        request.push_str("\r\n");
        stream
            .write_all(request.as_bytes())
            .map_err(|_| UpstreamFailure::ConnectionError)?;
        if let Some(body) = body {
            stream
                .write_all(body)
                .map_err(|_| UpstreamFailure::ConnectionError)?;
        }
        stream
            .flush()
            .map_err(|_| UpstreamFailure::ConnectionError)?;
        read_upstream_response(&mut stream)
    }

    pub fn get_json(
        &self,
        path: &str,
        bearer: Option<&str>,
    ) -> Result<(u16, Option<Value>), UpstreamFailure> {
        let response = self.get(path, bearer)?;
        let payload = serde_json::from_slice(&response.body).ok();
        Ok((response.status, payload))
    }

    /// The readiness/auth probe budget: Python `AUTH_WATCH_PROBE_TIMEOUT_S`.
    ///
    /// A probe is a single `/api/models` read; the 15 s request default is too
    /// tight for a slow UM catalog and turned a transient timeout into a 503
    /// readiness flip even when the credential was still valid.
    pub fn get_json_probe(
        &self,
        path: &str,
        bearer: Option<&str>,
    ) -> Result<(u16, Option<Value>), UpstreamFailure> {
        self.get_json_probe_with_timeout(path, bearer, PROBE_TIMEOUT)
    }

    pub(crate) fn get_json_probe_with_timeout(
        &self,
        path: &str,
        bearer: Option<&str>,
        timeout: Duration,
    ) -> Result<(u16, Option<Value>), UpstreamFailure> {
        let response = self.request("GET", path, bearer, None, timeout)?;
        let payload = serde_json::from_slice(&response.body).ok();
        Ok((response.status, payload))
    }
}

/// The production credential probe over the configured loopback upstream.
pub(crate) struct CatalogCredentialProbe {
    client: UpstreamClient,
}

impl CatalogCredentialProbe {
    pub(crate) fn from_config(config: &GatewayConfig) -> Result<Self, ConfigError> {
        UpstreamClient::from_config(config).map(|client| Self { client })
    }
}

impl CredentialProbe for CatalogCredentialProbe {
    fn classify(&self, bearer: &str) -> CredentialVerdict {
        self.classify_with_budget(bearer, PROBE_TIMEOUT)
    }

    fn classify_with_budget(&self, bearer: &str, budget: Duration) -> CredentialVerdict {
        if bearer.is_empty() {
            return CredentialVerdict::needs_login();
        }
        if budget.is_zero() {
            return CredentialVerdict::unknown("Timeout", None);
        }
        let response = match self.client.request(
            "GET",
            "/api/models",
            Some(bearer),
            None,
            budget.min(PROBE_TIMEOUT),
        ) {
            Ok(response) => response,
            Err(failure) => return CredentialVerdict::unknown(failure.name(), None),
        };
        let status = response.status;
        let payload: Option<Value> = serde_json::from_slice(&response.body).ok();
        let body_text = String::from_utf8_lossy(&response.body);
        let bounded_text: String = body_text
            .chars()
            .take(MAX_UPSTREAM_ERROR_TEXT)
            .collect();
        if status == 401
            || (status == 403 && crate::retry::is_reauthentication_text(&bounded_text))
        {
            return CredentialVerdict::rejected(status);
        }
        if status == 403 {
            return CredentialVerdict::unknown("upstream_forbidden", Some(status));
        }
        if (500..=599).contains(&status) {
            return CredentialVerdict::unknown("upstream_5xx", Some(status));
        }
        if status != 200 {
            return CredentialVerdict::unknown("unexpected_status", Some(status));
        }
        let Some(payload) = payload else {
            return CredentialVerdict::unknown("non_json_response", Some(status));
        };
        if payload
            .as_object()
            .and_then(|payload| payload.get("data"))
            .and_then(Value::as_array)
            .is_none()
        {
            return CredentialVerdict::unknown("invalid_catalog_shape", Some(status));
        }
        CredentialVerdict::valid(status)
    }
}

fn read_upstream_response(stream: &mut dyn Read) -> Result<UpstreamResponse, UpstreamFailure> {
    let mut raw = Vec::new();
    let mut buffer = [0u8; 4096];
    let mut header_end = None;
    let mut content_length: Option<usize> = None;
    let mut chunked = false;
    loop {
        if let Some(end) = header_end {
            let body = &raw[end..];
            let complete = if chunked {
                body.ends_with(b"0\r\n\r\n")
            } else if let Some(length) = content_length {
                body.len() >= length
            } else {
                false
            };
            if complete {
                break;
            }
        }
        let read = match stream.read(&mut buffer) {
            Ok(read) => read,
            Err(error)
                if error.kind() == std::io::ErrorKind::TimedOut
                    || error.kind() == std::io::ErrorKind::WouldBlock =>
            {
                return Err(UpstreamFailure::Timeout)
            }
            // The upstream may close without a TLS close_notify after a complete
            // response; that is a clean EOF, like Python's requests.
            Err(error)
                if error.kind() == std::io::ErrorKind::UnexpectedEof
                    || error.kind() == std::io::ErrorKind::ConnectionReset
                    || error.kind() == std::io::ErrorKind::ConnectionAborted =>
            {
                break
            }
            Err(_) => return Err(UpstreamFailure::ConnectionError),
        };
        if read == 0 {
            if header_end.is_none() {
                return Err(UpstreamFailure::ConnectionError);
            }
            break;
        }
        raw.extend_from_slice(&buffer[..read]);
        if raw.len() > 64 * 1024 * 1024 {
            return Err(UpstreamFailure::ConnectionError);
        }
        if header_end.is_none() {
            if let Some(position) = raw.windows(4).position(|window| window == b"\r\n\r\n") {
                header_end = Some(position + 4);
                let head = String::from_utf8_lossy(&raw[..position]);
                for line in head.split("\r\n").skip(1) {
                    if let Some((name, value)) = line.split_once(':') {
                        let name = name.trim().to_ascii_lowercase();
                        let value = value.trim();
                        if name == "content-length" {
                            content_length = value.parse::<usize>().ok();
                        }
                        if name == "transfer-encoding"
                            && value.to_ascii_lowercase().contains("chunked")
                        {
                            chunked = true;
                        }
                    }
                }
            }
        }
    }
    parse_upstream_response(&raw)
}

fn parse_upstream_response(raw: &[u8]) -> Result<UpstreamResponse, UpstreamFailure> {
    let header_end = raw
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .ok_or(UpstreamFailure::ConnectionError)?;
    let head = String::from_utf8_lossy(&raw[..header_end]);
    let mut lines = head.split("\r\n");
    let status = lines
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|value| value.parse::<u16>().ok())
        .ok_or(UpstreamFailure::ConnectionError)?;
    let mut headers = HashMap::new();
    for line in lines {
        if let Some((name, value)) = line.split_once(':') {
            headers.insert(name.trim().to_ascii_lowercase(), value.trim().to_string());
        }
    }
    let body = &raw[header_end + 4..];
    let body = if headers
        .get("transfer-encoding")
        .is_some_and(|value| value.to_ascii_lowercase().contains("chunked"))
    {
        decode_chunked(body)?
    } else if let Some(length) = headers
        .get("content-length")
        .filter(|_| !matches!(status, 100..=199 | 204 | 304))
    {
        let length = length
            .parse::<usize>()
            .map_err(|_| UpstreamFailure::ConnectionError)?;
        // JSON can be parseable even though the declared body ended early.
        body.get(..length)
            .ok_or(UpstreamFailure::ConnectionError)?
            .to_vec()
    } else {
        body.to_vec()
    };
    Ok(UpstreamResponse {
        status,
        headers,
        body,
    })
}

fn decode_chunked(raw: &[u8]) -> Result<Vec<u8>, UpstreamFailure> {
    let mut output = Vec::new();
    let mut index = 0;
    loop {
        let line_end = raw[index..]
            .windows(2)
            .position(|window| window == b"\r\n")
            .ok_or(UpstreamFailure::ConnectionError)?
            + index;
        let size_line = std::str::from_utf8(&raw[index..line_end])
            .map_err(|_| UpstreamFailure::ConnectionError)?;
        let size = usize::from_str_radix(size_line.split(';').next().unwrap_or("0").trim(), 16)
            .map_err(|_| UpstreamFailure::ConnectionError)?;
        index = line_end + 2;
        if size == 0 {
            return Ok(output);
        }
        if index + size + 2 > raw.len() {
            return Err(UpstreamFailure::ConnectionError);
        }
        output.extend_from_slice(&raw[index..index + size]);
        index += size + 2;
    }
}

#[derive(Debug, Clone, Default)]
struct ConfigFreshness {
    checked_epoch: Option<f64>,
    attempt_epoch: Option<f64>,
    refreshing: bool,
    last_failure: Option<Value>,
}

#[derive(Debug, Clone)]
struct UpstreamState {
    state: String,
    reason: Option<String>,
    upstream_status: Option<u16>,
    checked_epoch: Option<f64>,
    changed_epoch: f64,
    outage_started_epoch: Option<f64>,
    last_ok_epoch: Option<f64>,
}

/// The credential used for one upstream request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpstreamCredential {
    pub value: String,
    /// True when the value is the operator-saved Open WebUI API key.
    pub api_key: bool,
}

/// The last completed credential probe, kept for the durable auth state file.
#[derive(Debug, Clone)]
struct StoredCredentialObservation {
    checked_epoch: f64,
    verdict: &'static str,
    reason: Option<&'static str>,
    upstream_status: Option<u16>,
    summary: Option<String>,
}

struct BearerRejection {
    fingerprint: [u8; 32],
    status: u16,
    before_expiry: bool,
}

/// One current catalog rejection that the login surface may reflect.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CatalogRejection {
    pub(crate) status: u16,
    pub(crate) summary: Option<String>,
}

type CatalogRejectionHook = Arc<dyn Fn(&CatalogRejection) + Send + Sync>;

/// The read-only proxy state shared by every request.
pub struct ProxyState {
    pub base_url: String,
    bearer: Arc<Mutex<String>>,
    // Serializes credential publication with committing a catalog observation.
    credential_revision: Mutex<u64>,
    local_recovery: bool,
    bearer_rejection: Mutex<Option<BearerRejection>>,
    verified_bearers: Mutex<VecDeque<VerifiedBearer>>,
    pub(crate) ledger: Arc<crate::ledger::Ledger>,
    pub(crate) event_log: Arc<EventLog>,
    api_key: Mutex<Option<String>>,
    api_key_rejected: AtomicBool,
    background_reauth_active: AtomicBool,
    catalog_rejection_hook: Mutex<Option<CatalogRejectionHook>>,
    credential_observation: Mutex<Option<StoredCredentialObservation>>,
    last_valid_epoch: Mutex<Option<f64>>,
    last_auth_rejection_summary: Mutex<Option<String>>,
    pub build_id: String,
    upstream_config: Mutex<Option<Value>>,
    config_freshness: Mutex<ConfigFreshness>,
    upstream_state: Mutex<UpstreamState>,
    models_cache: Mutex<Option<(Instant, Value)>>,
    effort_models: Vec<String>,
    upstream: UpstreamClient,
    faults: UpstreamFaultLog,
    admin: crate::admin::AdminState,
    pub(crate) recovery: Option<crate::upstream_recovery::Recovery>,
}

struct VerifiedBearer {
    fingerprint: [u8; 32],
    login: VerifiedLogin,
    issued_epoch: Option<Number>,
    first_rejection_logged: bool,
}

impl ProxyState {
    pub fn new(config: &GatewayConfig) -> Result<Self, ConfigError> {
        Self::new_with_bearer(config, Arc::new(Mutex::new(config.upstream_token.clone())))
    }

    pub fn new_with_bearer(
        config: &GatewayConfig,
        bearer: Arc<Mutex<String>>,
    ) -> Result<Self, ConfigError> {
        let build_id = std::env::var("CHAT2API_BUILD")
            .ok()
            .filter(|value| !value.trim().is_empty())
            .unwrap_or_else(|| DEFAULT_BUILD_ID.to_string());
        Ok(Self {
            base_url: config.upstream_base_url.clone(),
            bearer,
            credential_revision: Mutex::new(0),
            local_recovery: config.role == Role::Local,
            bearer_rejection: Mutex::new(None),
            verified_bearers: Mutex::new(VecDeque::new()),
            ledger: Arc::new(crate::ledger::Ledger::for_gateway(
                config.usage_log.clone(),
                config.desktop_instance,
            )),
            event_log: Arc::new(EventLog::for_gateway(
                config.service_log.clone(),
                config.desktop_instance,
            )),
            api_key: Mutex::new(None),
            api_key_rejected: AtomicBool::new(false),
            background_reauth_active: AtomicBool::new(false),
            catalog_rejection_hook: Mutex::new(None),
            credential_observation: Mutex::new(None),
            last_valid_epoch: Mutex::new(None),
            last_auth_rejection_summary: Mutex::new(None),
            build_id,
            upstream_config: Mutex::new(None),
            config_freshness: Mutex::new(ConfigFreshness::default()),
            upstream_state: Mutex::new(UpstreamState {
                state: "unknown".to_string(),
                reason: Some("not_probed".to_string()),
                upstream_status: None,
                checked_epoch: None,
                changed_epoch: epoch_now(),
                outage_started_epoch: None,
                last_ok_epoch: None,
            }),
            models_cache: Mutex::new(None),
            effort_models: config.effort_models.clone(),
            upstream: UpstreamClient::from_config(config)?,
            faults: UpstreamFaultLog::open(config.effective_upstream_fault_log()),
            admin: crate::admin::AdminState::new(config),
            recovery: (config.role == Role::Local
                && config.run_mode == crate::config::RunMode::Worker
                && !config.desktop_instance)
                .then(crate::upstream_recovery::Recovery::new),
        })
    }

    /// The desktop admin read state: bound address, in-process probes and the
    /// last stop marker.
    pub fn admin_state(&self) -> &crate::admin::AdminState {
        &self.admin
    }

    /// Publish the actually bound loopback address once the listener exists.
    pub fn set_bound_addr(&self, addr: SocketAddr) {
        self.admin.set_bound_addr(addr);
    }

    /// Install the single login-surface sink for current catalog rejections.
    pub(crate) fn set_catalog_rejection_hook(&self, hook: CatalogRejectionHook) {
        *self
            .catalog_rejection_hook
            .lock()
            .expect("catalog rejection hook poisoned") = Some(hook);
    }

    /// Claim the one background recovery waiter for the current cycle.
    pub(crate) fn try_begin_background_reauth(&self) -> bool {
        !self
            .background_reauth_active
            .swap(true, Ordering::SeqCst)
    }

    pub(crate) fn finish_background_reauth(&self) {
        self.background_reauth_active
            .store(false, Ordering::SeqCst);
    }

    /// One public `/api/config` observation, without the user's bearer.
    pub fn probe_config(&self) {
        let observed = self.upstream.get_json("/api/config", None);
        let (config, result, status, summary) = match observed {
            Ok((status, payload)) => {
                if status == 200 {
                    match payload {
                        Some(payload) if payload.is_object() => {
                            (Some(payload), "valid_config", Some(status), None)
                        }
                        _ => (None, "invalid_config_shape", Some(status), None),
                    }
                } else if status == 401 || status == 403 {
                    (None, "upstream_rejected", Some(status), None)
                } else if (500..=599).contains(&status) {
                    (
                        None,
                        "upstream_5xx",
                        Some(status),
                        summarize_payload(&payload),
                    )
                } else {
                    (
                        None,
                        "unexpected_status",
                        Some(status),
                        summarize_payload(&payload),
                    )
                }
            }
            Err(UpstreamFailure::Timeout) => (None, "timeout", None, None),
            Err(UpstreamFailure::ConnectionError) => (None, "network_error", None, None),
        };
        let mut freshness = self.config_freshness.lock().expect("config poisoned");
        freshness.attempt_epoch = Some(epoch_now());
        if let Some(config) = config {
            *self.upstream_config.lock().expect("config poisoned") = Some(config);
            freshness.checked_epoch = Some(epoch_now());
            freshness.last_failure = None;
            self.record_reachability("ok", Some("config_probe_ok"), status);
        } else {
            freshness.last_failure = Some(json!({
                "reason": result,
                "at_epoch": epoch_now(),
                "upstream_status": status,
            }));
            self.record_reachability("unknown", Some("config_probe_failed"), status);
        }
        drop(freshness);
        self.faults.record_probe(
            FaultSource::BackgroundProbe,
            result,
            status,
            summary,
            None,
        );
    }

    fn config_summary(&self) -> Value {
        let config = self
            .upstream_config
            .lock()
            .expect("config poisoned")
            .clone()
            .unwrap_or(Value::Null);
        let freshness = self
            .config_freshness
            .lock()
            .expect("config poisoned")
            .clone();
        let features = config.get("features");
        let oauth = config.get("oauth");
        let providers = oauth.and_then(|oauth| oauth.get("providers"));
        let oauth_providers: Vec<Value> = providers
            .and_then(Value::as_object)
            .map(|providers| {
                let mut keys: Vec<&String> = providers.keys().collect();
                keys.sort();
                keys.into_iter().cloned().map(Value::String).collect()
            })
            .unwrap_or_default();
        json!({
            "name": config.get("name").cloned().unwrap_or(Value::Null),
            "version": config.get("version").cloned().unwrap_or(Value::Null),
            "enable_api_keys": features
                .and_then(|features| features.get("enable_api_keys"))
                .cloned()
                .unwrap_or(Value::Null),
            "oauth_providers": oauth_providers,
            "config_checked_epoch": freshness.checked_epoch,
            "config_attempt_epoch": freshness.attempt_epoch,
            "config_refreshing": freshness.refreshing,
            "config_last_failure": freshness.last_failure,
        })
    }

    fn auth_state(&self) -> &'static str {
        let credential = self.upstream_credential();
        if credential.value.is_empty() || self.current_credential_rejected(&credential) {
            "needs_login"
        } else {
            "valid"
        }
    }

    fn current_credential_rejected(&self, credential: &UpstreamCredential) -> bool {
        if credential.value.is_empty() {
            return false;
        }
        if credential.api_key {
            return self.api_key_rejected.load(Ordering::SeqCst);
        }
        let fingerprint: [u8; 32] = Sha256::digest(credential.value.as_bytes()).into();
        self.bearer_rejection
            .lock()
            .expect("bearer rejection poisoned")
            .as_ref()
            .is_some_and(|rejection| rejection.fingerprint == fingerprint)
    }

    fn auth_label(&self) -> &'static str {
        match self.auth_state() {
            "valid" => "认证有效",
            _ => "需要登录",
        }
    }

    fn record_reachability(&self, state: &str, reason: Option<&str>, upstream_status: Option<u16>) {
        let now = epoch_now();
        let mut upstream = self.upstream_state.lock().expect("upstream state poisoned");
        let previous = upstream.state.clone();
        let had_observation = upstream.checked_epoch.is_some();
        let changed = previous != state;
        let outage_started = if state == "unreachable" {
            upstream.outage_started_epoch.or(Some(now))
        } else {
            upstream.outage_started_epoch
        };
        let last_ok = if state == "ok" {
            Some(now)
        } else {
            upstream.last_ok_epoch
        };
        let changed_epoch = if changed { now } else { upstream.changed_epoch };
        *upstream = UpstreamState {
            state: state.to_string(),
            reason: reason.map(str::to_string),
            upstream_status,
            checked_epoch: Some(now),
            changed_epoch,
            outage_started_epoch: if state == "ok" { None } else { outage_started },
            last_ok_epoch: last_ok,
        };
        let _ = had_observation;
    }

    fn upstream_snapshot(&self) -> Value {
        let upstream = self.upstream_state.lock().expect("upstream state poisoned");
        json!({
            "state": upstream.state,
            "reason": upstream.reason,
            "upstream_status": upstream.upstream_status,
            "checked_epoch": upstream.checked_epoch,
            "changed_epoch": upstream.changed_epoch,
            "outage_started_epoch": upstream.outage_started_epoch,
            "last_ok_epoch": upstream.last_ok_epoch,
        })
    }

    pub fn health_snapshot(&self) -> Value {
        let models = self
            .models_cache
            .lock()
            .expect("models cache poisoned")
            .as_ref()
            .and_then(|(_, payload)| payload.get("data"))
            .and_then(Value::as_array)
            .map(Vec::len)
            .unwrap_or(0);
        json!({
            "status": "ok",
            "chat2api_version": CHAT2API_VERSION,
            "chat2api_build": self.build_id,
            "backend": self.base_url,
            "models": models,
            "authentication": {
                "state": self.auth_state(),
                "label": self.auth_label(),
                "error": Value::Null,
                "primary": Value::Null,
            },
            "watch": {
                "thread_alive": false,
                "last_round_epoch": Value::Null,
                "last_round_outcome": Value::Null,
                "next_round_due": Value::Null,
                "rounds": 0,
            },
            "recovery": {
                "state": "idle",
                "session_starts": 0,
                "max_sessions": REAUTH_MAX_SESSIONS_PER_CYCLE,
                "next_attempt_epoch": Value::Null,
            },
            "login_window_deadline_epoch": Value::Null,
            "login_window_s": Value::Null,
            "upstream": self.config_summary(),
            "upstream_reachability": self.upstream_snapshot(),
            "docs": "POST /v1/chat/completions",
        })
    }

    /// Side-effect-free readiness: the current bearer must fetch a catalog.
    pub fn readiness_snapshot(&self) -> (bool, Value) {
        self.readiness_snapshot_from(FaultSource::ActiveProbe)
    }

    /// One readiness observation attributed to its real source.
    ///
    /// The periodic auth watch uses [`FaultSource::BackgroundProbe`]; `/ready`
    /// and the explicit verify entry use [`FaultSource::ActiveProbe`]. The
    /// upstream fault record is updated here, and the response shape stays the
    /// frozen readiness contract.
    pub fn readiness_snapshot_from(&self, source: FaultSource) -> (bool, Value) {
        let render = |observation: &CredentialObservation| {
            let ready = observation.is_valid();
            (
                ready,
                json!({
                    "status": if ready { "ready" } else { "not_ready" },
                    "authentication": observation.verdict,
                    "reason": observation.reason,
                    "upstream_status": observation.upstream_status,
                    "upstream": self.config_summary(),
                    "upstream_reachability": self.upstream_snapshot(),
                }),
            )
        };
        self.observe_catalog(source, false, render)
            .unwrap_or_else(|| render(&CredentialObservation::superseded()))
    }

    /// Apply a current catalog observation to each consumer while credential
    /// publication is excluded. The upstream I/O runs outside this boundary.
    pub(crate) fn observe_catalog<T>(
        &self,
        source: FaultSource,
        shared_recheck: bool,
        apply: impl FnOnce(&CredentialObservation) -> T,
    ) -> Option<T> {
        self.with_catalog_probe(
            source == FaultSource::BackgroundProbe,
            |observation| {
                let reachability = match observation.reason {
                    Some("timeout" | "network_error") => "unreachable",
                    _ if observation.upstream_status.is_some() => "ok",
                    _ => "unknown",
                };
                self.record_reachability(
                    reachability,
                    observation.reason,
                    observation.upstream_status,
                );
                // The shared recheck applies this fault when it completes its
                // generation. Registering it here would replace that generation.
                if !shared_recheck && observation.confirms_outage() {
                    self.observe_business_failure(observation.summary.as_deref());
                }
                self.record_catalog_fault(source, observation);
                apply(observation)
            },
        )
    }

    fn record_catalog_fault(&self, source: FaultSource, observation: &CredentialObservation) {
        self.faults.record_probe(
            source,
            observation.result_label(),
            observation.upstream_status,
            observation.summary.clone(),
            None,
        );
    }

    fn with_catalog_probe<T>(
        &self,
        remember_rejection: bool,
        apply: impl FnOnce(&CredentialObservation) -> T,
    ) -> Option<T> {
        let (mut revision, mut credential) = {
            let revision = self.credential_revision.lock().expect("credential revision");
            (*revision, self.upstream_credential())
        };
        let mut observation = self.probe_credential(&credential.value);
        if credential.api_key && observation.verdict == "rejected" {
            // Preserve API key fallback, while allowing only the current key
            // to change the preferred credential.
            let mut current = self.credential_revision.lock().expect("credential revision");
            if *current != revision || self.upstream_credential() != credential {
                return None;
            }
            self.reject_api_key(&mut current);
            if let Some(summary) = observation.summary.clone() {
                self.record_auth_rejection(observation.upstream_status.unwrap_or(0), Some(summary));
            }
            revision = *current;
            credential = self.upstream_credential();
            drop(current);
            if !credential.value.is_empty() {
                observation = self.probe_credential(&credential.value);
            }
        }
        let current = self.credential_revision.lock().expect("credential revision");
        let stale = *current != revision || self.upstream_credential() != credential;
        if !credential.api_key && observation.verdict == "rejected" {
            if let Some(status) = observation.upstream_status {
                // Keep the old bearer's lifecycle log even when its result
                // cannot be applied to the active credential.
                if !self.observe_bearer_rejection(
                    &credential.value,
                    status,
                    remember_rejection && !stale,
                ) {
                    return None;
                }
            }
        }
        if stale {
            return None;
        }
        self.record_credential_observation(&observation);
        Some(apply(&observation))
    }

    fn probe_credential(&self, credential: &str) -> CredentialObservation {
        if credential.is_empty() {
            return CredentialObservation {
                verdict: "needs_login",
                reason: Some("no_local_credential"),
                upstream_status: None,
                summary: None,
            };
        }
        match self.upstream.request(
            "GET",
            "/api/models",
            Some(credential),
            None,
            PROBE_TIMEOUT,
        ) {
            Err(UpstreamFailure::Timeout) => CredentialObservation {
                verdict: "unknown",
                reason: Some("timeout"),
                upstream_status: None,
                summary: None,
            },
            Err(UpstreamFailure::ConnectionError) => CredentialObservation {
                verdict: "unknown",
                reason: Some("network_error"),
                upstream_status: None,
                summary: None,
            },
            Ok(response) => {
                let status = response.status;
                let payload = serde_json::from_slice(&response.body).ok();
                let body_text = String::from_utf8_lossy(&response.body);
                let bounded_text: String = body_text
                    .chars()
                    .take(MAX_UPSTREAM_ERROR_TEXT)
                    .collect();
                let auth_rejection = status == 401
                    || (status == 403
                        && crate::retry::is_reauthentication_text(&bounded_text));
                if auth_rejection {
                    CredentialObservation {
                        verdict: "rejected",
                        reason: Some("upstream_rejected"),
                        upstream_status: Some(status),
                        summary: summarize_payload(&payload),
                    }
                } else if status == 403 {
                    CredentialObservation {
                        verdict: "unknown",
                        reason: Some("upstream_forbidden"),
                        upstream_status: Some(status),
                        summary: summarize_payload(&payload),
                    }
                } else if (500..=599).contains(&status) {
                    let summary = summarize_payload(&payload).or_else(|| {
                        self.recovery.as_ref()?;
                        explicit_outage_summary(&String::from_utf8_lossy(&response.body))
                    });
                    CredentialObservation {
                        verdict: "unknown",
                        reason: Some("upstream_5xx"),
                        upstream_status: Some(status),
                        summary,
                    }
                } else if status != 200 {
                    CredentialObservation {
                        verdict: "unknown",
                        reason: Some("unexpected_status"),
                        upstream_status: Some(status),
                        summary: summarize_payload(&payload),
                    }
                } else if payload
                    .as_ref()
                    .and_then(Value::as_object)
                    .and_then(|payload| payload.get("data"))
                    .and_then(Value::as_array)
                    .is_none()
                {
                    CredentialObservation {
                        verdict: "unknown",
                        reason: Some("invalid_catalog_shape"),
                        upstream_status: Some(status),
                        summary: None,
                    }
                } else {
                    CredentialObservation {
                        verdict: "valid",
                        reason: None,
                        upstream_status: Some(status),
                        summary: None,
                    }
                }
            }
        }
    }

    fn record_credential_observation(&self, observation: &CredentialObservation) {
        let now = epoch_now();
        if observation.is_valid() {
            *self.last_valid_epoch.lock().expect("last valid poisoned") = Some(now);
        }
        *self
            .credential_observation
            .lock()
            .expect("credential observation poisoned") = Some(StoredCredentialObservation {
            checked_epoch: now,
            verdict: observation.verdict,
            reason: observation.reason,
            upstream_status: observation.upstream_status,
            summary: observation.summary.clone(),
        });
    }

    pub fn version(&self) -> Result<Value, GatewayError> {
        match self.upstream.get_json("/api/version", None) {
            Err(failure) => Err(GatewayError::new(
                502,
                "Failed to fetch upstream version",
                failure.name(),
            )),
            Ok((status, payload)) => {
                if status != 200 {
                    return Ok(json!({
                        "openwebui": Value::Null,
                        "chat2api": CHAT2API_VERSION,
                        "chat2api_build": self.build_id,
                        "chat2api_source_rev": CHAT2API_SOURCE_REV,
                        "retry_policy": retry_policy(),
                    }));
                }
                match payload {
                    Some(payload) => Ok(json!({
                        "openwebui": payload,
                        "chat2api": CHAT2API_VERSION,
                        "chat2api_build": self.build_id,
                        "chat2api_source_rev": CHAT2API_SOURCE_REV,
                        "retry_policy": retry_policy(),
                    })),
                    None => Err(GatewayError::new(
                        502,
                        "Upstream version response was not valid JSON",
                        "ValueError",
                    )),
                }
            }
        }
    }

    /// The model catalog; `raw_fresh` is the share entry's strict refresh.
    pub fn models(&self, raw_fresh: bool) -> Result<(Value, bool), GatewayError> {
        self.models_with_rejection(raw_fresh).0
    }

    /// The model catalog plus the current-credential rejection, when observed.
    pub(crate) fn models_with_rejection(
        &self,
        raw_fresh: bool,
    ) -> (
        Result<(Value, bool), GatewayError>,
        Option<CatalogRejection>,
    ) {
        let mut stale_retry_used = false;
        let mut attempts = 0usize;
        loop {
            attempts += 1;
            if attempts > 4 {
                return (
                    Err(GatewayError::reauthentication_required(Some(
                        "upstream_rejected",
                    ))),
                    None,
                );
            }
            let (revision, credential) = {
                let revision = self
                    .credential_revision
                    .lock()
                    .expect("credential revision");
                (*revision, self.upstream_credential())
            };
            let response = match self
                .upstream
                .get("/api/models", Some(&credential.value))
            {
                Ok(response) => response,
                Err(failure) => {
                    let class = match failure {
                        UpstreamFailure::Timeout => FaultClass::Timeout,
                        UpstreamFailure::ConnectionError => FaultClass::NetworkError,
                    };
                    self.faults.record_failure(FaultObservation {
                        class,
                        upstream_status: None,
                        summary: None,
                        source: FaultSource::BusinessRequest,
                    });
                    return (self.models_fallback(raw_fresh), None);
                }
            };
            let status = response.status;
            let retry_after = response
                .headers
                .get("retry-after")
                .map(String::as_str);
            let body_text = String::from_utf8_lossy(&response.body);
            let bounded_text: String = body_text
                .chars()
                .take(MAX_UPSTREAM_ERROR_TEXT)
                .collect();
            let summary = summarize_error_text(&bounded_text);
            let payload: Option<Value> = serde_json::from_slice(&response.body).ok();

            if credential.api_key && matches!(status, 401 | 403) {
                match self.commit_catalog_api_key_rejection(
                    revision,
                    &credential,
                    status,
                    summary,
                ) {
                    CatalogApiKeyCommit::Stale => {
                        if stale_retry_used {
                            return (
                                Err(GatewayError::reauthentication_required(Some(
                                    "upstream_rejected",
                                ))),
                                None,
                            );
                        }
                        stale_retry_used = true;
                        continue;
                    }
                    CatalogApiKeyCommit::Fallback => {
                        continue;
                    }
                    CatalogApiKeyCommit::NoCredential(rejection) => {
                        return (
                            Err(GatewayError::reauthentication_required(Some(
                                "upstream_rejected",
                            ))),
                            Some(rejection),
                        );
                    }
                }
            }

            let auth_rejection = status == 401
                || (status == 403
                    && crate::retry::is_reauthentication_text(&bounded_text));
            if auth_rejection {
                if let Some(rejection) = self.commit_catalog_rejection(
                    revision,
                    &credential,
                    status,
                    summary,
                ) {
                    return (
                        Err(GatewayError::reauthentication_required(Some(
                            "upstream_rejected",
                        ))),
                        Some(rejection),
                    );
                }
                if stale_retry_used {
                    return (
                        Err(GatewayError::reauthentication_required(Some(
                            "upstream_rejected",
                        ))),
                        None,
                    );
                }
                stale_retry_used = true;
                continue;
            }

            if status == 403 {
                return (
                    Err(GatewayError::upstream_status_error(
                        403,
                        summary.as_deref(),
                        retry_after,
                    )),
                    None,
                );
            }

            if status == 200 {
                let valid = payload.as_ref().is_some_and(|payload| {
                    payload.is_object()
                        && payload.get("data").and_then(Value::as_array).is_some()
                });
                if valid {
                    let payload = payload.expect("validated catalog payload");
                    if self.commit_models_cache_if_current(revision, &credential, &payload) {
                        self.faults.record_recovery(
                            FaultSource::BusinessRequest,
                            Some(200),
                            "model_catalog",
                        );
                    }
                    if raw_fresh {
                        return (Ok((payload, true)), None);
                    }
                    return (
                        Ok((append_effort_models(&payload, &self.effort_models), false)),
                        None,
                    );
                }
            } else if let Some(class) = fault_class_of_status(status) {
                self.faults.record_failure(FaultObservation {
                    class,
                    upstream_status: Some(status),
                    summary,
                    source: FaultSource::BusinessRequest,
                });
            }
            return (self.models_fallback(raw_fresh), None);
        }
    }

    fn models_fallback(&self, raw_fresh: bool) -> Result<(Value, bool), GatewayError> {
        if raw_fresh {
            return Err(GatewayError::models_unavailable());
        }
        let cached = self
            .models_cache
            .lock()
            .expect("models cache poisoned")
            .clone();
        match cached {
            Some((_, payload)) => Ok((append_effort_models(&payload, &self.effort_models), false)),
            None => Err(GatewayError::models_unavailable()),
        }
    }

    fn commit_models_cache_if_current(
        &self,
        revision: u64,
        credential: &UpstreamCredential,
        payload: &Value,
    ) -> bool {
        let current = self
            .credential_revision
            .lock()
            .expect("credential revision");
        if *current != revision || self.upstream_credential() != credential.clone() {
            return false;
        }
        *self.models_cache.lock().expect("models cache poisoned") =
            Some((Instant::now(), payload.clone()));
        true
    }

    fn commit_catalog_api_key_rejection(
        &self,
        revision: u64,
        credential: &UpstreamCredential,
        status: u16,
        summary: Option<String>,
    ) -> CatalogApiKeyCommit {
        let mut current = self
            .credential_revision
            .lock()
            .expect("credential revision");
        if *current != revision || self.upstream_credential() != credential.clone() {
            return CatalogApiKeyCommit::Stale;
        }
        if let Some(summary) = summary.clone() {
            self.record_auth_rejection(status, Some(summary));
        }
        self.reject_api_key(&mut current);
        if self.upstream_credential().value.is_empty() {
            let rejection = CatalogRejection { status, summary };
            self.record_catalog_rejection(&rejection);
            return CatalogApiKeyCommit::NoCredential(rejection);
        }
        CatalogApiKeyCommit::Fallback
    }

    fn commit_catalog_rejection(
        &self,
        revision: u64,
        credential: &UpstreamCredential,
        status: u16,
        summary: Option<String>,
    ) -> Option<CatalogRejection> {
        let _revision = self
            .credential_revision
            .lock()
            .expect("credential revision");
        if *_revision != revision || self.upstream_credential() != credential.clone() {
            return None;
        }
        if !credential.api_key
            && !self.observe_bearer_rejection(&credential.value, status, true)
        {
            return None;
        }
        let rejection = CatalogRejection { status, summary };
        self.record_catalog_rejection(&rejection);
        Some(rejection)
    }

    fn record_catalog_rejection(&self, rejection: &CatalogRejection) {
        if let Some(summary) = rejection.summary.clone() {
            self.record_auth_rejection(rejection.status, Some(summary));
        }
        self.record_credential_observation(&CredentialObservation {
            verdict: "rejected",
            reason: Some("upstream_rejected"),
            upstream_status: Some(rejection.status),
            summary: rejection.summary.clone(),
        });
        let hook = self
            .catalog_rejection_hook
            .lock()
            .expect("catalog rejection hook poisoned")
            .clone();
        if let Some(hook) = hook {
            hook(rejection);
        }
    }

    /// One general `/api/*` passthrough with the stored upstream bearer.
    ///
    /// Python `Handler._passthrough` keeps the upstream status, copies only
    /// `content-type`/`cache-control` on success, and rebuilds an upstream
    /// 4xx/5xx in the unified error envelope with a bounded message.
    pub fn passthrough(
        &self,
        method: &str,
        path: &str,
        body: Option<&[u8]>,
    ) -> Result<Response, GatewayError> {
        let credential = self.upstream_credential();
        let mut response = self
            .upstream
            .request(
                method,
                path,
                Some(&credential.value),
                body,
                PASSTHROUGH_TIMEOUT,
            )
            .map_err(passthrough_failure)?;
        if credential.api_key && matches!(response.status, 401 | 403) {
            self.mark_api_key_rejected();
            self.record_auth_rejection(
                response.status,
                summarize_error_text(&String::from_utf8_lossy(&response.body)),
            );
            let bearer = self.bearer();
            if !bearer.is_empty() {
                response = self
                    .upstream
                    .request(method, path, Some(&bearer), body, PASSTHROUGH_TIMEOUT)
                    .map_err(passthrough_failure)?;
            }
        }
        if response.status >= 400 {
            let text = String::from_utf8_lossy(&response.body).to_string();
            return Err(GatewayError::upstream_status_error(
                response.status,
                Some(&text),
                response.headers.get("retry-after").map(String::as_str),
            ));
        }
        let mut result = Response::new(response.status, response.body);
        for name in ["content-type", "cache-control"] {
            if let Some(value) = response.headers.get(name) {
                result = result.with_header(name, value);
            }
        }
        Ok(result)
    }

    /// Whether the current bearer is accepted right now.
    pub fn credential_valid(&self) -> bool {
        self.with_catalog_probe(false, |observation| observation.is_valid())
            .unwrap_or(false)
    }

    /// Publish the next periodic check as an interval from now.
    pub fn record_next_check_after(&self, interval: Duration) {
        self.faults
            .record_next_check(epoch_now() + interval.as_secs_f64());
    }

    /// Whether the upstream currently has an unrecovered outage record.
    pub(crate) fn has_active_upstream_fault(&self) -> bool {
        self.faults.has_active()
    }

    /// Record contract-valid business success as recovery evidence.
    pub fn record_business_success(
        &self,
        request_id: &str,
        detail: &str,
        upstream_status: Option<u16>,
    ) {
        if let Some(recovery) = &self.recovery {
            recovery.business_succeeded(request_id);
        }
        self.faults.record_recovery(
            FaultSource::BusinessRequest,
            upstream_status,
            detail,
        );
    }

    /// Record one final business failure exactly once.
    pub fn record_business_failure(
        &self,
        class: crate::upstream_fault::FaultClass,
        upstream_status: Option<u16>,
        summary: Option<String>,
    ) {
        self.observe_business_failure(summary.as_deref());
        self.faults.record_failure(FaultObservation {
            class,
            upstream_status,
            summary,
            source: FaultSource::BusinessRequest,
        });
    }

    pub(crate) fn observe_business_failure(&self, summary: Option<&str>) {
        if let Some(recovery) = &self.recovery {
            recovery.observe_failure(summary == Some(NO_HEALTHY_UPSTREAM));
        }
    }

    pub(crate) fn observe_explicit_outage(&self, text: &str) {
        if let Some(recovery) = &self.recovery {
            if explicit_outage_summary(text).is_some() {
                recovery.observe_failure(true);
            }
        }
    }

    /// Record one final transport failure of a business request.
    pub fn record_business_transport_failure(
        &self,
        failure: crate::upstream::UpstreamFailure,
    ) {
        let class = match failure {
            crate::upstream::UpstreamFailure::Timeout => FaultClass::Timeout,
            crate::upstream::UpstreamFailure::ConnectionError
            | crate::upstream::UpstreamFailure::Protocol => FaultClass::NetworkError,
        };
        self.record_business_failure(class, None, None);
    }

    /// The current in-memory bearer.
    pub fn bearer(&self) -> String {
        self.bearer.lock().expect("bearer poisoned").clone()
    }

    /// Return false for an observation that completed after the bearer changed.
    pub(crate) fn record_bearer_rejection(&self, used: &str, status: u16) -> bool {
        self.observe_bearer_rejection(used, status, true)
    }

    fn observe_bearer_rejection(&self, used: &str, status: u16, remember: bool) -> bool {
        if !self.local_recovery || used.is_empty() {
            return true;
        }
        let bearer = self.bearer.lock().expect("bearer poisoned");
        let fingerprint: [u8; 32] = Sha256::digest(used.as_bytes()).into();
        let now = epoch_now();
        if self.event_log.enabled() {
            let mut verified = self.verified_bearers.lock().expect("verified bearers poisoned");
            if let Some(record) = verified.iter_mut().rev().find(|row| row.fingerprint == fingerprint) {
                if !record.first_rejection_logged {
                    self.event_log.credential_lifecycle(
                        &record.login,
                        record.issued_epoch.as_ref(),
                        Some((now, status)),
                    );
                    record.first_rejection_logged = true;
                }
            }
        }
        if bearer.as_str() != used {
            return false;
        }
        if !remember {
            return true;
        }
        let mut rejection = self.bearer_rejection.lock().expect("bearer rejection poisoned");
        if rejection.is_none() {
            *rejection = Some(BearerRejection {
                fingerprint,
                status,
                before_expiry: crate::auth_state::rejected_before_expiry(used, now),
            });
        }
        true
    }

    /// The preferred upstream credential: the saved API key first, the JWT bearer
    /// second. A rejected API key is skipped until a new one is published or the
    /// process restarts.
    pub fn upstream_credential(&self) -> UpstreamCredential {
        let api_key = self
            .api_key
            .lock()
            .expect("api key poisoned")
            .clone()
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty());
        if let Some(api_key) = api_key {
            if !self.api_key_rejected.load(Ordering::SeqCst) {
                return UpstreamCredential {
                    value: api_key,
                    api_key: true,
                };
            }
        }
        UpstreamCredential {
            value: self.bearer(),
            api_key: false,
        }
    }

    /// Store the operator-saved API key loaded from `token.json`.
    pub fn set_api_key(&self, api_key: Option<&str>) {
        let normalized = api_key
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_string);
        let mut revision = self.credential_revision.lock().expect("credential revision");
        let mut stored = self.api_key.lock().expect("api key poisoned");
        let was_rejected = self.api_key_rejected.swap(false, Ordering::SeqCst);
        if *stored != normalized || was_rejected {
            *revision = revision.wrapping_add(1);
        }
        *stored = normalized;
    }

    /// Mark the operator-saved API key as rejected by the upstream.
    pub fn mark_api_key_rejected(&self) {
        let mut revision = self.credential_revision.lock().expect("credential revision");
        self.reject_api_key(&mut revision);
    }

    fn reject_api_key(&self, revision: &mut u64) {
        if !self.api_key_rejected.swap(true, Ordering::SeqCst) {
            *revision = revision.wrapping_add(1);
        }
    }

    /// Whether an operator-saved API key exists (never its value).
    pub fn api_key_present(&self) -> bool {
        self.api_key
            .lock()
            .expect("api key poisoned")
            .as_deref()
            .is_some_and(|value| !value.trim().is_empty())
    }

    /// Whether the operator-saved API key was rejected by the upstream.
    pub fn api_key_rejected(&self) -> bool {
        self.api_key_rejected.load(Ordering::SeqCst)
    }

    /// Record one 401/403 observation without storing the credential.
    pub fn record_auth_rejection(&self, _status: u16, summary: Option<String>) {
        if let Some(summary) = summary {
            *self
                .last_auth_rejection_summary
                .lock()
                .expect("auth rejection summary poisoned") = Some(summary);
        }
    }

    /// The latest credential evidence, without any credential value.
    pub fn credential_evidence(&self) -> CredentialEvidence {
        let observation = self
            .credential_observation
            .lock()
            .expect("credential observation poisoned")
            .clone();
        CredentialEvidence {
            checked_epoch: observation
                .as_ref()
                .map(|observation| observation.checked_epoch),
            verdict: observation
                .as_ref()
                .map(|observation| observation.verdict.to_string()),
            reason: observation
                .as_ref()
                .and_then(|observation| observation.reason.map(str::to_string)),
            upstream_status: observation
                .as_ref()
                .and_then(|observation| observation.upstream_status),
            last_valid_epoch: *self.last_valid_epoch.lock().expect("last valid poisoned"),
            upstream_401_summary: self
                .last_auth_rejection_summary
                .lock()
                .expect("auth rejection summary poisoned")
                .clone()
                .or_else(|| {
                    observation
                        .as_ref()
                        .and_then(|observation| observation.summary.clone())
                }),
            api_key_present: self.api_key_present(),
            api_key_rejected: self.api_key_rejected(),
        }
    }

    /// Publish a newly committed credential into the running process.
    pub fn set_bearer(&self, token: &str) {
        let mut revision = self.credential_revision.lock().expect("credential revision");
        let mut bearer = self.bearer.lock().expect("bearer poisoned");
        self.replace_bearer(&mut bearer, token, &mut revision);
    }

    fn replace_bearer(&self, bearer: &mut String, token: &str, revision: &mut u64) {
        if bearer.as_str() != token {
            *bearer = token.to_string();
            *revision = revision.wrapping_add(1);
            *self.bearer_rejection.lock().expect("bearer rejection poisoned") = None;
        }
    }

    /// Drop the cached catalog after a credential change.
    pub fn invalidate_models(&self) {
        *self.models_cache.lock().expect("models cache poisoned") = None;
    }

    /// The `/admin/auth/verify` single-shot observation.
    pub fn verify_snapshot(&self) -> Value {
        let render = |observation: &CredentialObservation| {
            json!({
                "verify": observation.verdict,
                "reason": observation.reason,
                "upstream_status": observation.upstream_status,
                "checked_epoch": epoch_now() as u64,
                "note": "single-shot upstream /api/models probe; auth state and model cache untouched",
            })
        };
        self.with_catalog_probe(false, |observation| {
            self.record_catalog_fault(FaultSource::ActiveProbe, observation);
            render(observation)
        })
        .unwrap_or_else(|| render(&CredentialObservation::superseded()))
    }

    /// One billed context-probe request against the upstream chat endpoint.
    ///
    /// The admin probe runner reuses the same upstream client and credential
    /// fallback as every other gateway call; it never builds a second UM client.
    pub(crate) fn probe_chat(
        &self,
        model_id: &str,
        input_chars: i64,
        max_tokens: i64,
    ) -> crate::admin::ProbeCall {
        let started_at=std::time::Instant::now();
        let credential = self.upstream_credential();
        let content = format!(
            "The user message below contains numbered anchor lines. Reply with ONLY the text of the FINAL anchor line, verbatim, nothing else.\n\n{}anchor-{input_chars}",
            "x".repeat(input_chars.max(0) as usize)
        );
        let body = json!({
            "model": model_id,
            "messages": [{"role": "user", "content": content}],
            "max_tokens": max_tokens,
            "stream": false,
        });
        let payload = serde_json::to_vec(&body).unwrap_or_default();
        let mut response = match self.upstream.request(
            "POST",
            "/api/chat/completions",
            Some(&credential.value),
            Some(&payload),
            crate::admin::PROBE_TIMEOUT,
        ) {
            Ok(response) => response,
            Err(failure) => return crate::admin::ProbeCall::Failure(failure.name()),
        };
        if credential.api_key && matches!(response.status, 401 | 403) {
            self.mark_api_key_rejected();
            self.record_auth_rejection(
                response.status,
                summarize_error_text(&String::from_utf8_lossy(&response.body)),
            );
            let bearer = self.bearer();
            if !bearer.is_empty() {
                response = match self.upstream.request(
                    "POST",
                    "/api/chat/completions",
                    Some(&bearer),
                    Some(&payload),
                    crate::admin::PROBE_TIMEOUT,
                ) {
                    Ok(response) => response,
                    Err(failure) => return crate::admin::ProbeCall::Failure(failure.name()),
                };
            }
        }
        let body:Value=serde_json::from_slice(&response.body).unwrap_or(Value::Null);
        if self.ledger.is_desktop() {
            self.ledger.record_from(crate::ledger::UsageRecord{
                model:model_id, stream:false, started_at, usage:body.get("usage"),
                input_estimate:crate::ledger::estimate_tokens(&content),
                output_estimate:body["choices"][0]["message"]["content"].as_str().map(crate::ledger::estimate_tokens).unwrap_or(0),
                status:if response.status==200 {"ok"}else{"failed"},protocol:Some("chat"),key_id:None,
                request_id:Some(&crate::chat::random_request_id()),attribution:"absent",first_token_ms:None,
            },"context_probe");
        }
        crate::admin::ProbeCall::Response {
            status: response.status, body,
        }
    }
}

pub(crate) struct CredentialObservation {
    pub(crate) verdict: &'static str,
    pub(crate) reason: Option<&'static str>,
    pub(crate) upstream_status: Option<u16>,
    summary: Option<String>,
}

impl CredentialObservation {
    pub(crate) fn is_valid(&self) -> bool {
        self.verdict == "valid"
    }

    pub(crate) fn needs_login(&self) -> bool {
        matches!(self.verdict, "rejected" | "needs_login")
    }

    fn superseded() -> Self {
        Self {
            verdict: "unknown",
            reason: Some("credential_changed"),
            upstream_status: None,
            summary: None,
        }
    }

    fn confirms_outage(&self) -> bool {
        self.verdict == "unknown" && self.summary.as_deref() == Some(NO_HEALTHY_UPSTREAM)
    }

    pub(crate) fn recovery_evidence(&self) -> crate::upstream_recovery::ProbeEvidence {
        use crate::upstream_recovery::ProbeEvidence;
        match self.verdict {
            "valid" => ProbeEvidence::Valid,
            "rejected" if self.upstream_status.is_some() => ProbeEvidence::AuthRequired,
            "unknown"
                if self.confirms_outage()
                    || matches!(
                        self.reason,
                        Some("upstream_5xx" | "timeout" | "network_error" | "invalid_catalog_shape")
                    ) =>
            {
                ProbeEvidence::Unavailable
            }
            _ => ProbeEvidence::Inconclusive,
        }
    }

    fn result_label(&self) -> &'static str {
        if self.verdict == "valid" {
            "valid"
        } else {
            self.reason.unwrap_or("unknown")
        }
    }
}

fn summarize_payload(payload: &Option<Value>) -> Option<String> {
    payload
        .as_ref()
        .and_then(|payload| summarize_error_text(&payload.to_string()))
}

fn explicit_outage_summary(text: &str) -> Option<String> {
    summarize_error_text(text).filter(|summary| summary == NO_HEALTHY_UPSTREAM)
}

enum CatalogApiKeyCommit {
    Stale,
    Fallback,
    NoCredential(CatalogRejection),
}

impl CredentialSink for ProxyState {
    fn publish_credential(&self, token: &str, api_key: Option<&str>) {
        let mut revision = self.credential_revision.lock().expect("credential revision");
        {
            let mut bearer = self.bearer.lock().expect("bearer poisoned");
            self.replace_bearer(&mut bearer, token, &mut revision);
        }
        self.publish_login_api_key(api_key, &mut revision);
    }

    fn publish_verified_credential(&self, token: &str, api_key: Option<&str>, login: VerifiedLogin) {
        let mut revision = self.credential_revision.lock().expect("credential revision");
        {
            let mut bearer = self.bearer.lock().expect("bearer poisoned");
            self.replace_bearer(&mut bearer, token, &mut revision);
            if self.local_recovery && self.event_log.enabled() {
                let issued_epoch = crate::auth_state::jwt_payload(token)
                    .and_then(|claims| claims.get("iat").and_then(Value::as_number).cloned());
                let fingerprint = Sha256::digest(token.as_bytes()).into();
                let mut verified = self.verified_bearers.lock().expect("verified bearers poisoned");
                if !verified.iter().any(|record| record.fingerprint == fingerprint) {
                    self.event_log.credential_lifecycle(&login, issued_epoch.as_ref(), None);
                    // Keep recently replaced credentials for in-flight responses.
                    if verified.len() == 16 {
                        verified.pop_front();
                    }
                    verified.push_back(VerifiedBearer {
                        fingerprint,
                        login,
                        issued_epoch,
                        first_rejection_logged: false,
                    });
                }
            }
        }
        self.publish_login_api_key(api_key, &mut revision);
    }

    fn credential_evidence(&self) -> CredentialEvidence {
        self.credential_evidence()
    }

    fn bearer_rejection(&self, candidate: Option<&str>) -> Option<(u16, bool)> {
        let rejection = self.bearer_rejection.lock().expect("bearer rejection poisoned");
        let rejection = rejection.as_ref()?;
        if let Some(candidate) = candidate {
            let fingerprint: [u8; 32] = Sha256::digest(candidate.as_bytes()).into();
            if fingerprint != rejection.fingerprint {
                return None;
            }
        }
        Some((rejection.status, rejection.before_expiry))
    }
}

impl ProxyState {
    fn publish_login_api_key(&self, api_key: Option<&str>, revision: &mut u64) {
        if let Some(api_key) = api_key {
            let api_key = api_key.trim();
            let mut stored = self.api_key.lock().expect("api key poisoned");
            let changed = stored.as_deref() != (!api_key.is_empty()).then_some(api_key);
            *stored = (!api_key.is_empty()).then(|| api_key.to_string());
            if changed {
                self.api_key_rejected.store(false, Ordering::SeqCst);
                *revision = revision.wrapping_add(1);
            }
        }
        self.invalidate_models();
    }

}

/// Python `Proxy.list_models` default catalog: append one virtual variant per
/// configured base model that is actually present in the upstream snapshot. A base
/// that disappeared never exposes selectable variants, and an existing variant id
/// is never duplicated.
fn append_effort_models(payload: &Value, bases: &[String]) -> Value {
    let mut payload = payload.clone();
    let Some(items) = payload
        .as_object_mut()
        .and_then(|object| object.get_mut("data"))
        .and_then(Value::as_array_mut)
    else {
        return payload;
    };
    let sources = items.clone();
    for base in bases {
        let Some(source) = sources
            .iter()
            .find(|model| model.get("id").and_then(Value::as_str) == Some(base.as_str()))
        else {
            continue;
        };
        for (suffix, _effort) in EFFORT_LEVELS {
            let variant_id = format!("{base}-{suffix}");
            if items
                .iter()
                .any(|model| model.get("id").and_then(Value::as_str) == Some(variant_id.as_str()))
            {
                continue;
            }
            let mut variant = source.clone();
            if let Some(object) = variant.as_object_mut() {
                object.insert("id".to_string(), Value::String(variant_id.clone()));
                object.insert("name".to_string(), Value::String(variant_id));
            }
            items.push(variant);
        }
    }
    payload
}

fn passthrough_failure(failure: UpstreamFailure) -> GatewayError {
    match failure {
        UpstreamFailure::Timeout => GatewayError::upstream_timeout_with_reason(failure.name()),
        UpstreamFailure::ConnectionError => {
            GatewayError::upstream_transport_failure(failure.name())
        }
    }
}

fn retry_policy() -> Value {
    json!({
        "repetition_retries": REPETITION_GUARD_AUTO_RETRIES,
        "upstream_fast_retries": UPSTREAM_AUTO_RETRIES,
        "upstream_slow_retries": UPSTREAM_SLOW_AUTO_RETRIES,
        "slow_threshold_seconds": UPSTREAM_SLOW_RETRY_THRESHOLD_S,
        "max_physical_attempts": MAX_TOTAL_ATTEMPTS,
        "max_request_seconds": MAX_REQUEST_SECONDS,
        "max_images": MAX_IMAGES,
        "auto_trim_historical_images": AUTO_TRIM_HISTORICAL_IMAGES,
        "auto_trim_current_turn_images": AUTO_TRIM_CURRENT_TURN_IMAGES,
    })
}

fn epoch_now() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs_f64())
        .unwrap_or(0.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_chunked_response_stops_at_the_terminator() {
        let server = um_test_harness::TestServer::start(|request| {
            assert_eq!(request.path, "/v1/models");
            um_test_harness::HttpResponse::new(200, b"5\r\nhello\r\n0\r\n\r\n".to_vec())
                .with_header("transfer-encoding", "chunked")
        })
        .expect("upstream server");
        let config = GatewayConfig {
            upstream_base_url: format!("http://127.0.0.1:{}", server.port()),
            ..GatewayConfig::default()
        };
        let client = UpstreamClient::from_config(&config).expect("upstream client");
        let (status, payload) = client.get_json_probe("/v1/models", None).expect("probe");
        assert_eq!(status, 200);
        assert!(payload.is_none(), "chunked hello is not a JSON object");
    }

    #[test]
    fn a_content_length_response_is_read_without_waiting_for_close() {
        let server = um_test_harness::TestServer::start(|request| {
            assert_eq!(request.path, "/v1/models");
            um_test_harness::HttpResponse::json(200, r#"{"data":[{"id":"fixture-model"}]}"#)
        })
        .expect("upstream server");
        let config = GatewayConfig {
            upstream_base_url: format!("http://127.0.0.1:{}", server.port()),
            ..GatewayConfig::default()
        };
        let client = UpstreamClient::from_config(&config).expect("upstream client");
        let (status, payload) = client.get_json_probe("/v1/models", None).expect("probe");
        assert_eq!(status, 200);
        assert_eq!(payload.expect("payload")["data"][0]["id"], json!("fixture-model"));
    }

    use super::*;

    fn proxy() -> ProxyState {
        let config = GatewayConfig {
            upstream_base_url: "http://127.0.0.1:9".to_string(),
            ..GatewayConfig::default()
        };
        ProxyState::new(&config).expect("proxy state")
    }

    #[test]
    fn publish_credential_writes_the_api_key_and_keeps_it_without_a_new_one() {
        let proxy = proxy();
        assert_eq!(
            proxy.upstream_credential(),
            UpstreamCredential {
                value: String::new(),
                api_key: false,
            }
        );
        proxy.publish_credential("jwt-token", Some("api-key"));
        assert_eq!(
            proxy.upstream_credential(),
            UpstreamCredential {
                value: "api-key".to_string(),
                api_key: true,
            }
        );
        proxy.publish_credential("jwt-token-2", None);
        assert_eq!(
            proxy.upstream_credential(),
            UpstreamCredential {
                value: "api-key".to_string(),
                api_key: true,
            },
            "登录提交新 token 时不得清掉已保存的 API key"
        );
    }

    #[test]
    fn a_rejected_api_key_is_skipped_until_a_new_value_is_published() {
        let proxy = proxy();
        proxy.publish_credential("jwt-token", Some("api-key"));
        proxy.mark_api_key_rejected();
        assert_eq!(
            proxy.upstream_credential(),
            UpstreamCredential {
                value: "jwt-token".to_string(),
                api_key: false,
            }
        );
        proxy.publish_credential("jwt-token-2", Some("api-key"));
        assert!(!proxy.upstream_credential().api_key);
        proxy.publish_credential("jwt-token-3", Some("new-key"));
        assert_eq!(
            proxy.upstream_credential(),
            UpstreamCredential {
                value: "new-key".to_string(),
                api_key: true,
            }
        );
    }

    #[test]
    fn the_default_credential_probe_only_rejects_authentication_403() {
        for (status, body, expected_verdict, expected_reason) in [
            (
                403,
                r#"{"detail":"forbidden"}"#,
                "unknown",
                Some("upstream_forbidden"),
            ),
            (
                403,
                r#"{"detail":"Not authenticated"}"#,
                "rejected",
                Some("upstream_rejected"),
            ),
            (
                401,
                r#"{"detail":"401 Unauthorized"}"#,
                "rejected",
                Some("upstream_rejected"),
            ),
        ] {
            let server = um_test_harness::TestServer::start(move |request| {
                assert_eq!(request.path, "/api/models");
                um_test_harness::HttpResponse::json(status, body)
            })
            .expect("upstream server");
            let config = GatewayConfig {
                upstream_base_url: format!("http://127.0.0.1:{}", server.port()),
                ..GatewayConfig::default()
            };
            let probe = CatalogCredentialProbe::from_config(&config).expect("probe");
            let verdict = probe.classify("fixture-token");
            assert_eq!(verdict.verdict, expected_verdict);
            assert_eq!(verdict.reason, expected_reason);
            assert_eq!(verdict.upstream_status, Some(status));
        }
    }
}
