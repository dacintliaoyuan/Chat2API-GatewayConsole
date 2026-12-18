//! Gateway HTTP router.
//!
//! The default candidate mode binds only a loopback ephemeral port
//! (`127.0.0.1:0`) and refuses a governed production port before the bind.
//! Production mode must be selected explicitly and binds only 8003/8002 on
//! loopback. Both modes share the same routes, authentication, ledger and error
//! contracts. The gateway never starts `chat2api.py`, the broker or the display
//! relay, and it never reads or writes production data on its own.

use std::io::{self, Write};
use std::net::{IpAddr, Shutdown, SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use crate::body::{read_json_body, BodyPolicy};
use crate::capture::{CaptureDraft, CaptureState, CaptureStore};
use crate::chat::{handle_chat_with_dispatch, ChatResult};
use crate::config::{AuthMode, ConfigError, GatewayConfig, Role, RunMode};
use crate::embeddings::handle_embeddings_with_dispatch;
use crate::error::{ErrorProtocol, GatewayError};
use crate::event_log::EventLog;
use crate::gate::{
    constant_time_eq, ensure_control_token, Admission, InflightCtx, RefusalReason, ShareGate,
};
use crate::http::{
    accept_connections, random_hex, read_request_body, read_request_head, write_response, BodyRead,
    Headers, Request, RequestHead, Response, HARD_BODY_CAP,
};
use crate::ledger::Ledger;
use crate::login::{
    production_browser_factory, CredentialProbe, LoginBrowserFactory, LoginService,
};
use crate::messages::handle_messages_with_dispatch;
use crate::readonly::{CatalogRejection, ProxyState};
use crate::reauth::{
    AuthWaitBudget, MissingLoginProvider, ReauthLimits, ReauthTrigger, ReauthenticationProvider,
    ReauthenticationService,
};
use crate::responses::handle_responses_with_dispatch;
use crate::watch::WatchStatus;

const IDLE_CONNECTION_TIMEOUT: Duration = Duration::from_secs(30);
const DESKTOP_DRAIN_LEASE: Duration = Duration::from_secs(8);
const DESKTOP_PORT_SWITCH_PATH: &str = "/admin/desktop/port-switch";
/// Python `AUTH_WATCH_INTERVAL_S`: the periodic credential probe interval.
const AUTH_WATCH_INTERVAL: Duration = Duration::from_secs(300);
/// Python `AUTH_WATCH_MAX_INTERVAL_S`: the rejected-credential backoff ceiling.
const AUTH_WATCH_MAX_INTERVAL: Duration = Duration::from_secs(1800);

/// A running gateway.
pub struct GatewayServer;

/// The state shared by every accepted connection.
pub struct AppState {
    pub config: GatewayConfig,
    pub proxy: Arc<ProxyState>,
    pub gate: Option<Arc<ShareGate>>,
    pub control_token: Option<String>,
    pub local_api_key: String,
    pub require_local_api_key: bool,
    pub ledger: Arc<Ledger>,
    pub event_log: Arc<EventLog>,
    pub reauth: Arc<ReauthenticationService>,
    pub login: Option<Arc<LoginService>>,
    /// The auth-watch state shared with `LoginService`; `/health` reads it even
    /// when the admin login surface is unassembled.
    pub watch: Arc<WatchStatus>,
    /// Set by `POST /admin/shutdown`; the process entry waits on it and then
    /// performs the graceful stop (listener, login browser, instance channel).
    pub shutdown_request: Arc<AtomicBool>,
    /// The desktop-only visible-text capture store.
    pub capture: Option<Arc<CaptureStore>>,
    /// The desktop-only port-switch gate; `None` outside `--desktop-instance`.
    ///
    /// Handler tests construct `AppState` directly and pass `None`; the gateway
    /// start path derives the gate from `config.desktop_instance`.
    #[doc(hidden)]
    pub desktop_drain: Option<Mutex<DesktopDrain>>,
}

#[doc(hidden)]
#[derive(Default)]
pub struct DesktopDrain {
    capacity: desktop_capacity::Capacity,
    pending_usage: std::collections::HashMap<String, desktop_trace::PendingUsage>,
    models:usize,
    active: usize,
    lease: Option<DrainLease>,
    stopping: bool,
}

struct DrainLease {
    owner: String,
    expires_at: Instant,
}

impl DesktopDrain {
    fn expire_lease(&mut self, now: Instant) {
        if self
            .lease
            .as_ref()
            .is_some_and(|lease| lease.expires_at <= now)
        {
            self.lease = None;
        }
    }
}

/// Counts a request from admission through its last response write, including
/// streamed output. An idle keep-alive connection does not own an admission.
struct DesktopRequest<'a>(&'a Mutex<DesktopDrain>,bool);

impl<'a> DesktopRequest<'a> {
    fn admit(drain: &'a Mutex<DesktopDrain>,model:bool) -> Option<Self> {
        let mut state = drain.lock().unwrap_or_else(|error| error.into_inner());
        state.expire_lease(Instant::now());
        if state.stopping || state.lease.is_some() {
            return None;
        }
        state.active += 1;
        state.models+=usize::from(model);
        Some(Self(drain,model))
    }
}

impl Drop for DesktopRequest<'_> {
    fn drop(&mut self) {
        let mut state = self.0.lock().unwrap_or_else(|error| error.into_inner());
        state.active -= 1;
        state.models-=usize::from(self.1);
    }
}

/// A started gateway server.
pub struct ServerHandle {
    addr: SocketAddr,
    shutdown: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
    watcher: Option<JoinHandle<()>>,
    state: Arc<AppState>,
    #[cfg(unix)]
    instance: Option<crate::instance::InstanceChannel>,
}

impl GatewayServer {
    /// Start a gateway server; the socket is bound before the thread starts.
    pub fn start(config: GatewayConfig) -> Result<ServerHandle, ServerError> {
        Self::start_with_reauth(config, None)
    }

    /// Start a gateway server with an optional re-authentication provider.
    ///
    /// `None` assembles the production login executor: the real
    /// [`LoginService`] with the system browser factory and the HTTP
    /// credential probe. Tests use `Some` to script a session without opening
    /// a browser; the admin `/admin/auth/*` surface is then unassembled.
    pub fn start_with_reauth(
        config: GatewayConfig,
        provider: Option<Arc<dyn ReauthenticationProvider>>,
    ) -> Result<ServerHandle, ServerError> {
        Self::start_internal(config, provider, None)
    }

    /// Start a candidate server with an injected login executor seam.
    ///
    /// The injected factory and probe never open a real browser in tests; the
    /// real login service still owns the profile lock, token store, status,
    /// verify, login and cancel surfaces.
    pub fn start_with_login(
        config: GatewayConfig,
        factory: Arc<dyn LoginBrowserFactory>,
        probe: Arc<dyn CredentialProbe>,
    ) -> Result<ServerHandle, ServerError> {
        Self::start_internal(config, None, Some((factory, probe)))
    }

    fn start_internal(
        config: GatewayConfig,
        provider: Option<Arc<dyn ReauthenticationProvider>>,
        login_seam: Option<(Arc<dyn LoginBrowserFactory>, Arc<dyn CredentialProbe>)>,
    ) -> Result<ServerHandle, ServerError> {
        config.validate_bind_policy().map_err(ServerError::Config)?;
        let mut config=config;
        if let Some(limits)=config.desktop_limits{
            config.first_byte_timeout=Duration::from_secs(limits.first);
            config.socket_silence_timeout=Duration::from_secs(limits.silence);
            config.request_total=Duration::from_secs(limits.total);
        }
        let bearer = Arc::new(Mutex::new(config.upstream_token.clone()));
        let proxy = Arc::new(
            ProxyState::new_with_bearer(&config, Arc::clone(&bearer))
                .map_err(ServerError::Config)?,
        );
        proxy.probe_config();
        if let Some(document) = crate::login::load_saved_token(&config) {
            if !document.token.is_empty() {
                proxy.set_bearer(&document.token);
            }
            proxy.set_api_key(document.api_key.as_deref());
        }
        let watch = Arc::new(WatchStatus::new());
        let login = if provider.is_some() {
            None
        } else {
            let (factory, probe): (Arc<dyn LoginBrowserFactory>, Arc<dyn CredentialProbe>) =
                match login_seam {
                    Some(seam) => seam,
                    None => {
                        let probe = crate::login::HttpCredentialProbe::from_config(&config)
                            .map_err(ServerError::Config)?;
                        (
                            production_browser_factory(&config),
                            Arc::new(probe) as Arc<dyn CredentialProbe>,
                        )
                    }
                };
            Some(Arc::new(LoginService::from_gateway_with_watch(
                &config,
                factory,
                probe,
                Arc::clone(&proxy) as Arc<dyn crate::login::CredentialSink>,
                Arc::clone(&watch),
            )))
        };
        if let Some(login) = login.as_ref() {
            // LoginService already owns the proxy as its credential sink.
            let login = Arc::downgrade(login);
            proxy.set_catalog_rejection_hook(Arc::new(move |rejection| {
                if let Some(login) = login.upgrade() {
                    login.note_probe(
                        "rejected",
                        Some("upstream_rejected"),
                        Some(rejection.status),
                    );
                }
            }));
        }
        let provider = provider
            .or_else(|| {
                login
                    .clone()
                    .map(|login| login as Arc<dyn ReauthenticationProvider>)
            })
            .unwrap_or_else(|| Arc::new(MissingLoginProvider) as Arc<dyn ReauthenticationProvider>);
        let mut limits = ReauthLimits::from_config(&config);
        if login.is_some() {
            // The login executor owns the rolling global start limit because
            // the explicit `/admin/auth/login` entry must be gated too.
            limits.max_attempts_per_window = usize::MAX;
        }
        let reauth = Arc::new(ReauthenticationService::new(provider, limits));
        let gate = match &config.share_config {
            Some(path) => Some(Arc::new(
                ShareGate::new(path, config.auth_mode).map_err(ServerError::Config)?,
            )),
            None => None,
        };
        // The broker's publish/drain/emergency verbs address this process over
        // the instance channel; without it every key change would fall back to an
        // emergency host stop.
        #[cfg(unix)]
        let instance = match (&gate, &config.instance_key_file) {
            (Some(gate), Some(key_file)) => {
                let secret =
                    crate::instance::read_instance_secret(key_file).map_err(ServerError::Io)?;
                let handler = Arc::new(crate::instance::InstanceHandler::new(
                    Arc::clone(gate),
                    secret,
                ));
                let prefix = config
                    .instance_pipe_prefix
                    .clone()
                    .unwrap_or_else(|| "/run/um-share/instance-".to_string());
                let path = std::path::PathBuf::from(format!("{prefix}{}", handler.instance_id()));
                Some(
                    crate::instance::InstanceChannel::start(
                        path,
                        handler,
                        config.registration_file.clone(),
                    )
                    .map_err(ServerError::Io)?,
                )
            }
            _ => None,
        };
        let control_token = config
            .control_token_file
            .as_ref()
            .and_then(|path| ensure_control_token(path));
        let local_api_key = config.local_api_key.clone();
        let require_local_api_key = !local_api_key.is_empty();
        let ledger = Arc::clone(&proxy.ledger);
        let event_log = Arc::clone(&proxy.event_log);
        let desktop_drain = config.desktop_instance.then(Mutex::<DesktopDrain>::default);
        let capture = match &config.capture_dir {
            Some(path) => Some(Arc::new(
                CaptureStore::new(path.clone(), config.capture_retention_hours)
                    .map_err(|error| ServerError::Config(ConfigError(error)))?,
            )),
            None => None,
        };
        let state = Arc::new(AppState {
            config: config.clone(),
            proxy: Arc::clone(&proxy),
            gate,
            control_token,
            local_api_key,
            require_local_api_key,
            ledger,
            event_log,
            reauth,
            login,
            watch,
            shutdown_request: Arc::new(AtomicBool::new(false)),
            desktop_drain,
            capture,
        });
        let listener = TcpListener::bind((config.bind_host.as_str(), config.bind_port))
            .map_err(ServerError::Io)?;
        listener.set_nonblocking(true).map_err(ServerError::Io)?;
        let addr = listener.local_addr().map_err(ServerError::Io)?;
        proxy.set_bound_addr(addr);
        let shutdown = Arc::new(AtomicBool::new(false));
        let worker_shutdown = Arc::clone(&shutdown);
        let worker_state = Arc::clone(&state);
        let component = if config.run_mode == RunMode::Worker {
            "worker"
        } else {
            "gateway"
        };
        let handle = thread::Builder::new()
            .spawn(move || {
                accept_connections(
                    &worker_shutdown,
                    || listener.accept(),
                    |stream, peer| {
                        let state = Arc::clone(&worker_state);
                        thread::Builder::new()
                            .spawn(move || handle_connection(state, stream, peer.ip()))?;
                        Ok(())
                    },
                    |operation, error| {
                        worker_state
                            .event_log
                            .listener_failure(component, operation, error);
                    },
                );
            })
            .map_err(ServerError::Io)?;
        let watcher = spawn_auth_watch(Arc::clone(&state), Arc::clone(&shutdown));
        Ok(ServerHandle {
            addr,
            shutdown,
            handle: Some(handle),
            watcher: Some(watcher),
            state,
            #[cfg(unix)]
            instance,
        })
    }
}

impl std::fmt::Debug for ServerHandle {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ServerHandle")
            .field("addr", &self.addr)
            .finish_non_exhaustive()
    }
}

impl ServerHandle {
    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    pub fn state(&self) -> Arc<AppState> {
        Arc::clone(&self.state)
    }

    pub fn shutdown(&mut self) {
        if let Some(handle) = self.handle.take() {
            // Close the listener before stopping the login executor and the
            // auth watch. A supervisor waits for the port to be released before
            // it switches ports; stopping the browser first could keep the port
            // open for the whole login shutdown and make that wait time out.
            self.state.shutdown_request.store(true, Ordering::SeqCst);
            self.shutdown.store(true, Ordering::SeqCst);
            let _ = TcpStream::connect_timeout(&self.addr, Duration::from_millis(200));
            let _ = handle.join();
            // 请求线程可能仍阻塞在上游读取，进程退出时它们不会执行析构。
            desktop_trace::interrupt_pending(&self.state);
            #[cfg(unix)]
            if let Some(instance) = &mut self.instance {
                instance.stop();
            }
            if let Some(login) = &self.state.login {
                login.shutdown();
            }
        }
        if let Some(watcher) = self.watcher.take() {
            let _ = watcher.join();
        }
    }
}

impl Drop for ServerHandle {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// The Python `run_auth_watch_round` loop: every five minutes probe the
/// credential and start the ONE login round when it is no longer valid.
///
/// The first round waits one full base interval, like Python's
/// `begin_auth_watch()`: the startup probe already covers process start. A valid
/// round resets the interval to the base; any non-valid round (including
/// `unknown` and `browser_disabled`) doubles it up to 30 minutes. The interval
/// gating the next round is published to the shared `watch` view so
/// `next_round_due` follows the real backoff. Without this loop a token that
/// expires server-side leaves `/ready` at 503 until a client request happens to
/// trigger the round.
fn spawn_auth_watch(state: Arc<AppState>, shutdown: Arc<AtomicBool>) -> JoinHandle<()> {
    let watch = Arc::clone(&state.watch);
    thread::spawn(move || {
        watch.mark_started();
        let base_interval = state
            .config
            .auth_watch_interval
            .unwrap_or(AUTH_WATCH_INTERVAL);
        let mut interval = base_interval;
        let mut next_probe = Instant::now() + interval;
        let mut probed_retry_epoch: Option<f64> = None;
        state.proxy.record_next_check_after(interval);
        while !shutdown.load(Ordering::SeqCst) {
            if state.config.role != crate::config::Role::Local {
                next_probe = Instant::now() + interval;
            }
            let recovery = state.proxy.recovery.as_ref();
            let mut shared_probe = None;
            let mut quota_check = None;
            let mut retry_wakeup_epoch = None;
            while !shutdown.load(Ordering::SeqCst) {
                let now = Instant::now();
                shared_probe = recovery.and_then(|gate| gate.take_probe(now));
                let quota_deadline = state.login.as_ref().and_then(|login| login.quota_recheck_at());
                quota_check = quota_deadline.filter(|deadline| {
                    *deadline <= now
                        && state.login.as_ref().is_some_and(|login| login.begin_quota_recheck(*deadline))
                });
                let retry_schedule = state
                    .login
                    .as_ref()
                    .and_then(|login| login.scheduled_retry_deadline())
                    .filter(|(epoch, _)| probed_retry_epoch != Some(*epoch));
                let retry_due = retry_schedule.filter(|(_, deadline)| *deadline <= now);
                if let Some((epoch, _)) = retry_due {
                    retry_wakeup_epoch = Some(epoch);
                }
                let mut wake_at = quota_deadline.map_or(next_probe, |quota| next_probe.min(quota));
                if let Some((_, retry_deadline)) = retry_schedule {
                    wake_at = wake_at.min(retry_deadline);
                }
                if shared_probe.is_some()
                    || quota_check.is_some()
                    || retry_due.is_some()
                    || next_probe <= now
                {
                    break;
                }
                let tick = if recovery.is_some() {
                    Duration::from_millis(100)
                } else {
                    Duration::from_secs(1)
                };
                let remaining = wake_at.saturating_duration_since(now);
                thread::sleep(if remaining.is_zero() {
                    tick
                } else {
                    remaining.min(tick)
                });
            }
            if shutdown.load(Ordering::SeqCst) {
                break;
            }
            if let Some(epoch) = retry_wakeup_epoch {
                probed_retry_epoch = Some(epoch);
            }
            let needs_login = state.proxy.observe_catalog(
                crate::upstream_fault::FaultSource::BackgroundProbe,
                shared_probe.is_some(),
                |observation| {
                    let current_probe = state.login.as_ref().map_or(true, |login| {
                        login.note_watch_probe(
                            observation.verdict,
                            observation.reason,
                            observation.upstream_status,
                            quota_check,
                        )
                    });
                    if let Some((gate, generation)) = recovery.zip(shared_probe) {
                        gate.finish_probe(generation, observation.recovery_evidence());
                    }
                    if shared_probe.is_none() || quota_check.is_some() || Instant::now() >= next_probe {
                        let next_interval = if observation.is_valid() {
                            base_interval
                        } else {
                            (interval * 2).min(AUTH_WATCH_MAX_INTERVAL)
                        };
                        watch.record_round(observation.verdict, next_interval);
                        state.proxy.record_next_check_after(next_interval);
                        // 本机巡检可能先等待认证恢复，复查仍按已公布的时间执行。
                        next_probe = Instant::now() + next_interval;
                        interval = next_interval;
                    }
                    current_probe && observation.needs_login()
                },
            );
            let Some(needs_login) = needs_login else {
                // Preserve the authentication deadline and the recovery backoff.
                // The next iteration can take both due checks with the new credential.
                if let Some((gate, generation)) = recovery.zip(shared_probe) {
                    gate.finish_probe(
                        generation,
                        crate::upstream_recovery::ProbeEvidence::Superseded,
                    );
                }
                continue;
            };
            // Unavailable or malformed catalogs follow the existing recheck
            // schedule. Only current missing or explicitly rejected credentials log in,
            // and never while an active upstream outage is still open.
            if !needs_login
                || state.config.browser_disabled
                || state.proxy.has_active_upstream_fault()
            {
                continue;
            }
            let budget_limit = state
                .config
                .auth_wait_budget
                .unwrap_or_else(|| state.config.role.default_auth_wait_budget());
            let mut budget = AuthWaitBudget::new(budget_limit);
            let deadline = Instant::now() + state.config.login_timeout;
            let _ = state
                .reauth
                .trigger(ReauthTrigger::AuthWatch, &mut budget, deadline);
        }
        watch.mark_stopped();
    })
}

#[derive(Debug)]
pub enum ServerError {
    Config(ConfigError),
    Io(std::io::Error),
}

impl std::fmt::Display for ServerError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Config(error) => write!(formatter, "{error}"),
            Self::Io(error) => write!(formatter, "{error}"),
        }
    }
}

impl std::error::Error for ServerError {}

mod desktop_trace;
mod desktop_capacity;

/// Request-scoped upstream admission. A successful trial only releases its
/// slot after dispatch has delivered the response to the client.
pub(crate) struct ModelDispatch<'a> {
    started: Instant,
    capacity_slot: std::cell::Cell<bool>,
    pub(crate) first_sent:std::cell::Cell<Option<Instant>>,
    trace: Option<desktop_trace::DesktopTrace>,
    capture: Option<CaptureDraft>,
    state: &'a AppState,
    request: &'a Request,
    client: Option<TcpStream>,
    permit: std::cell::RefCell<Option<crate::upstream_recovery::Permit<'a>>>,
    attempts: std::cell::Cell<u32>,
    sent: std::cell::Cell<bool>,
    delivery_failed: std::cell::Cell<bool>,
    chat_shutdown_unwritten: std::cell::Cell<bool>,
    chat_explicit_stream_error_response: std::cell::Cell<bool>,
    waiting: std::cell::Cell<Duration>,
}

impl<'a> ModelDispatch<'a> {
    pub(crate) fn new(state: &'a AppState, request: &'a Request, stream: &TcpStream) -> Self {
        let client = (request.method == "POST" && is_model_path(request.path()))
            .then(|| stream.try_clone().ok())
            .flatten();
        Self {
            state,
            request,
            started:Instant::now(),
            capacity_slot:std::cell::Cell::new(false),
            first_sent:std::cell::Cell::new(None),
            trace: (state.config.desktop_instance && state.config.role == Role::Local
                && request.method == "POST" && is_model_path(request.path()))
                .then(desktop_trace::DesktopTrace::start),
            capture: state.capture.as_ref().filter(|_| {
                request.method == "POST"
                    && is_model_path(request.path())
                    && local_key_allowed(state, request).is_ok()
                    && origin_allowed(state, request).is_ok()
            }).and_then(|store| store.begin_current_request(request, crate::capture::now_ms())),
            client,
            permit: std::cell::RefCell::new(None),
            attempts: std::cell::Cell::new(0),
            sent: std::cell::Cell::new(false),
            delivery_failed: std::cell::Cell::new(false),
            chat_shutdown_unwritten: std::cell::Cell::new(false),
            chat_explicit_stream_error_response: std::cell::Cell::new(false),
            waiting: std::cell::Cell::new(Duration::ZERO),
        }
    }

    pub(crate) fn wait(&self, deadline: Instant) -> Result<(), ChatResult> {
        use crate::upstream_recovery::AdmissionError;

        let Some(recovery) = &self.state.proxy.recovery else {
            return Ok(());
        };
        if self.sent.get() {
            return Ok(());
        }
        // A connection establishment may outlast the admission which
        // preceded it. Release that permit before joining the queue again.
        self.permit.take();
        let bytes = match &self.request.body {
            BodyRead::Complete(body) => body.capacity() as u64,
            _ => 0,
        };
        let started = Instant::now();
        let result = recovery.admit(&self.request.request_id, bytes, deadline, || self.cancelled(), || self.mark("queued"));
        self.waiting.set(self.waiting.get() + started.elapsed());
        let error = match result {
            Ok(permit) => {
                self.permit.replace(permit);
                return Ok(());
            }
            Err(AdmissionError::Cancelled) => {
                return Err(
                    if self.client_cancelled()
                        && !(is_chat_path(self.request.path()) && self.shutdown_requested())
                    {
                        ChatResult::ClientDisconnected
                    } else {
                        self.unwritten_chat_shutdown_result()
                    },
                );
            }
            Err(AdmissionError::Timeout) => GatewayError::new(
                503, "UM did not recover before the request deadline", "upstream_recovery_timeout",
            ),
            Err(AdmissionError::QueueFull) => GatewayError::new(
                503, "UM recovery wait queue is full", "upstream_recovery_queue_full",
            ),
        };
        Err(ChatResult::Response(error.response_for(error_protocol(self.request.path()))))
    }

    pub(crate) fn config(&self) -> &GatewayConfig {
        &self.state.config
    }

    pub(crate) fn capture_response(&self, response: &Response) {
        if let Some(capture) = &self.capture {
            capture.capture_response(response, crate::capture::now_ms());
        }
    }

    pub(crate) fn capture_stream_event(&self, raw: &[u8]) {
        if let Some(capture) = &self.capture {
            capture.capture_stream_event(raw, crate::capture::now_ms());
        }
    }

    pub(crate) fn finish_capture(&self, state: CaptureState) {
        if let Some(capture) = &self.capture {
            capture.finish(state, crate::capture::now_ms());
        }
    }

    pub(crate) fn capture_write_failed(&self) {
        if let Some(capture) = &self.capture {
            capture.write_failed();
        }
    }

    pub(crate) fn mark_delivery_failed(&self) {
        self.delivery_failed.set(true);
        self.capture_write_failed();
    }

    pub(crate) fn delivery_failed(&self) -> bool {
        self.delivery_failed.get()
    }

    fn mark_chat_shutdown_unwritten(&self) {
        if is_chat_path(self.request.path()) {
            self.chat_shutdown_unwritten.set(true);
        }
    }

    pub(crate) fn shutdown_requested(&self) -> bool {
        self.state.shutdown_request.load(Ordering::SeqCst)
    }

    pub(crate) fn unwritten_chat_shutdown_result(&self) -> ChatResult {
        self.mark_chat_shutdown_unwritten();
        ChatResult::Written {
            close: true,
            failed: false,
        }
    }

    pub(crate) fn mark_explicit_stream_error_response(&self) {
        if is_chat_path(self.request.path()) {
            self.chat_explicit_stream_error_response.set(true);
        }
    }

    fn response_write_cancelled(&self) -> bool {
        if self.permit.borrow().is_none() {
            return false;
        }
        self.client_cancelled()
            || (self.shutdown_requested()
                && !self.chat_explicit_stream_error_response.get())
    }

    /// Settle a route that wrote its response itself. A failed delivery
    /// or an unwritten Chat shutdown interrupts capture, skips the chat
    /// half-close, and reports the write as unsuccessful so the permit cannot
    /// complete a trial.
    fn settle_written(&self, close: bool, chat_path: bool) -> (bool, bool) {
        let delivery_failed = self.delivery_failed();
        let unwritten_shutdown = chat_path && self.chat_shutdown_unwritten.get();
        self.finish_capture(if delivery_failed || unwritten_shutdown {
            CaptureState::Interrupted
        } else {
            CaptureState::Complete
        });
        let write_ok = !delivery_failed && !unwritten_shutdown;
        let shutdown_chat_write = close && chat_path && write_ok;
        (write_ok, shutdown_chat_write)
    }

    pub(crate) fn attempt_elapsed(&self, started_at: Instant) -> Duration {
        started_at.elapsed().saturating_sub(self.waiting.replace(Duration::ZERO))
    }

    pub(crate) fn wait_retry(
        &self,
        delay: Duration,
        deadline: Instant,
    ) -> crate::retry::WaitOutcome {
        let outcome = crate::retry::wait_with_deadline(delay, deadline, || {
            if self.state.shutdown_request.load(Ordering::SeqCst) {
                self.mark_chat_shutdown_unwritten();
                Some(crate::retry::WaitOutcome::Shutdown)
            } else if self.client.is_some() && self.client_cancelled() {
                Some(crate::retry::WaitOutcome::ClientDisconnected)
            } else {
                None
            }
        });
        if is_chat_path(self.request.path())
            && self.shutdown_requested()
            && outcome != crate::retry::WaitOutcome::Shutdown
        {
            self.mark_chat_shutdown_unwritten();
            return crate::retry::WaitOutcome::Shutdown;
        }
        outcome
    }

    pub(crate) fn upstream_credential(&self) -> crate::readonly::UpstreamCredential {
        self.state.proxy.upstream_credential()
    }

    pub(crate) fn first_gated_send(&self) -> bool {
        self.state.proxy.recovery.is_some() && !self.sent.get()
    }

    pub(crate) fn authorize_send(&self) -> Result<bool, ChatResult> {
        if is_chat_path(self.request.path()) && self.shutdown_requested() {
            return Err(self.unwritten_chat_shutdown_result());
        }
        if self.trace.is_some() && self.shutdown_requested() {
            return Err(self.unwritten_chat_shutdown_result());
        }
        if self.attempts.get() > 1 {
            if self.shutdown_requested() {
                return Err(self.unwritten_chat_shutdown_result());
            }
            if self.client_cancelled() {
                return Err(ChatResult::ClientDisconnected);
            }
        }
        let Some(recovery) = &self.state.proxy.recovery else {
            return Ok(true);
        };
        if self.sent.get() {
            return Ok(true);
        }
        let permit = self.permit.borrow();
        if permit.is_some() && self.cancelled() {
            return Err(
                if self.client_cancelled()
                    && !(is_chat_path(self.request.path()) && self.shutdown_requested())
                {
                    ChatResult::ClientDisconnected
                } else {
                    self.unwritten_chat_shutdown_result()
                },
            );
        }
        let allowed = recovery.can_send(permit.as_ref());
        self.sent.set(allowed);
        Ok(allowed)
    }

    fn cancelled(&self) -> bool {
        self.state.shutdown_request.load(Ordering::SeqCst) || self.client_cancelled()
    }

    pub(crate) fn client_cancelled(&self) -> bool {
        self.client.as_ref().is_some_and(|stream| {
            crate::http::peer_disconnected_nonblocking_preserving_timeout(stream)
        })
    }

    pub(crate) fn sent_any(&self) -> bool {
        self.first_sent.get().is_some()
    }

    fn complete(&self, delivered: bool) {
        self.release_capacity();
        if let Some(permit) = self.permit.take() {
            permit.complete(delivered);
        }
    }
}

enum RouteOutcome {
    Response(Response),
    Written { close: bool },
    ClientDisconnected,
}

fn handle_connection(state: Arc<AppState>, mut stream: TcpStream, peer_ip: IpAddr) {
    // The accept loop polls in non-blocking mode; Windows copies that mode into
    // accepted sockets, so restore blocking reads and let the read timeout cover
    // a client that connects before it sends its request.
    let _ = stream.set_nonblocking(false);
    let _ = stream.set_read_timeout(Some(IDLE_CONNECTION_TIMEOUT));
    let _ = stream.set_write_timeout(Some(IDLE_CONNECTION_TIMEOUT));
    loop {
        let head = match read_request_head(&mut stream, peer_ip) {
            Ok(Some(head)) => head,
            Ok(None) => return,
            Err(_) => {
                let request_id = random_hex(16);
                let response = with_error_headers(
                    GatewayError::invalid_request("Invalid request line or headers").response(),
                    &request_id,
                );
                let _ = write_response(&mut stream, &response);
                return;
            }
        };
        let path = head.path().to_string();
        // Method semantics come before authentication and before the body is
        // read: an unimplemented method on a known API path is a 405 with
        // `Allow`, not a 501/404 or a body-read timeout. In share mode the
        // non-whitelisted `/v1/*` paths keep their 404 `route_not_shared`
        // answer, so the route gate keeps precedence over the method check.
        let share_path_is_hidden = state.gate.is_some()
            && path.starts_with("/v1/")
            && !matches!(
                path.as_str(),
                "/v1/models" | "/v1/chat/completions" | "/v1/messages" | "/v1/responses"
            );
        if head.method != "OPTIONS" && !share_path_is_hidden {
            let desktop_allow = desktop_capture_method(&path, state.capture.is_some()).or_else(|| {
                (path == DESKTOP_PORT_SWITCH_PATH && state.desktop_drain.is_some())
                    .then_some("POST")
            });
            if let Some(allow) = allowed_methods(&path).or(desktop_allow) {
                if !method_allowed(allow, &head.method) {
                    let mut response =
                        GatewayError::method_not_allowed().response_for(error_protocol(&path));
                    response = response.with_header("Allow", allow);
                    if let Some(origin) = cors_allow_origin(&state, &head.headers) {
                        response = response.with_header("Access-Control-Allow-Origin", origin);
                    }
                    let response = with_error_headers(response, &head.request_id);
                    let _ = write_response(&mut stream, &response);
                    return;
                }
            }
        }
        let request_id = head.request_id.clone();
        let _desktop_request = match &state.desktop_drain {
            Some(drain)
                if head.method != "OPTIONS"
                    && (path.starts_with("/v1/") || path.starts_with("/api/")) =>
            {
                match DesktopRequest::admit(drain,head.method=="POST" && is_model_path(&path)) {
                    Some(request) => Some(request),
                    None => {
                        let mut response = GatewayError::new(
                            503,
                            "Desktop gateway is preparing to switch ports",
                            "desktop_port_switch_in_progress",
                        )
                        .with_retry_after("1")
                        .with_should_retry(true)
                        .response_for(error_protocol(&path))
                        .closing();
                        if let Some(origin) = cors_allow_origin(&state, &head.headers) {
                            response = response.with_header("Access-Control-Allow-Origin", origin);
                        }
                        let response = with_error_headers(response, &request_id);
                        if write_response(&mut stream, &response).is_ok() {
                            head.finish_rejected_upload(&mut stream, body_read_cap(&state, &head));
                        }
                        return;
                    }
                }
            }
            _ => None,
        };
        let max_body = body_read_cap(&state, &head);
        let _ = stream.set_read_timeout(Some(state.config.body_read_timeout));
        let body_result = read_request_body(&mut stream, head, max_body);
        let _ = stream.set_read_timeout(Some(IDLE_CONNECTION_TIMEOUT));
        let request = match body_result {
            Ok((request, _trailing)) => request,
            Err(error) if error.kind() == io::ErrorKind::OutOfMemory => {
                let _ = write_memory_pressure(&mut stream, error_protocol(&path), &request_id);
                return;
            }
            Err(error) if is_timeout_error(&error) => {
                let response = with_error_headers(
                    GatewayError::request_timeout().response_for(error_protocol(&path)),
                    &request_id,
                );
                let _ = write_response(&mut stream, &response);
                return;
            }
            Err(_) => {
                let response = with_error_headers(
                    GatewayError::invalid_request("Invalid request line or headers").response(),
                    &request_id,
                );
                let _ = write_response(&mut stream, &response);
                return;
            }
        };
        let model_dispatch = ModelDispatch::new(&state, &request, &stream);
        let (outcome, admission) = dispatch(&state, &request, &mut stream, &model_dispatch);
        let (close, write_ok) = settle_route(
            &state,
            &path,
            &mut stream,
            &model_dispatch,
            outcome,
            admission,
        );
        if close || !write_ok {
            return;
        }
    }
}

fn settle_route(
    state: &AppState,
    path: &str,
    stream: &mut TcpStream,
    model_dispatch: &ModelDispatch<'_>,
    outcome: RouteOutcome,
    admission: Option<Admission>,
) -> (bool, bool) {
    let mut shutdown_chat_write = false;
    let (close, write_ok) = match outcome {
        RouteOutcome::Response(response) => {
            let close = response.close;
            // The ingress can close its worker connection as soon as it
            // has the full response. Check for cancellation before writing.
            let cancelled = model_dispatch.response_write_cancelled();
            let written = !cancelled && write_response(stream, &response).is_ok();
            model_dispatch.finish_capture(if written {
                model_dispatch.capture_response(&response);
                CaptureState::Complete
            } else {
                CaptureState::Interrupted
            });
            if path == DESKTOP_PORT_SWITCH_PATH && response.status == 202 {
                state.shutdown_request.store(true, Ordering::SeqCst);
            }
            shutdown_chat_write = close && is_chat_path(path) && written;
            (close, written)
        }
        RouteOutcome::Written { close } => {
            let (written, route_shutdown_chat_write) =
                model_dispatch.settle_written(close, is_chat_path(path));
            shutdown_chat_write = route_shutdown_chat_write;
            (close, written)
        }
        RouteOutcome::ClientDisconnected => {
            model_dispatch.finish_capture(CaptureState::Interrupted);
            (true, false)
        }
    };
    model_dispatch.complete(write_ok);
    release_admission(state, admission);
    if shutdown_chat_write {
        // Settlement and permit completion are final above. A failed
        // half-close falls back to dropping the connection, without a retry
        // or a second settlement.
        let _ = stream.shutdown(Shutdown::Write);
    }
    (close, write_ok)
}

/// The request has not reached dispatch. Use static bodies so constructing
/// this response cannot repeat the failed allocation.
pub(crate) fn write_memory_pressure(
    stream: &mut impl Write,
    protocol: ErrorProtocol,
    request_id: &str,
) -> io::Result<()> {
    const ERROR: &str = r#"{"message":"Gateway is temporarily low on memory","type":"overloaded_error","code":"gateway_memory_pressure","param":null}"#;
    let prefix = match protocol {
        ErrorProtocol::OpenAi => r#"{"error":"#,
        ErrorProtocol::Anthropic => r#"{"type":"error","error":"#,
    };
    write!(
        stream,
        "HTTP/1.1 503 Service Unavailable\r\nContent-Type: application/json; charset=utf-8\r\n\
         Content-Length: {}\r\nCache-Control: no-store\r\nX-Request-Id: {request_id}\r\n\
         Connection: close\r\n\r\n{prefix}{ERROR}}}",
        prefix.len() + ERROR.len() + 1
    )
}

/// The methods implemented for a known API path; `None` keeps the path's
/// existing 404 behavior (unknown paths are not 405s).
fn allowed_methods(path: &str) -> Option<&'static str> {
    match path {
        "/" | "/health" | "/ready" | "/v1/version" | "/v1/models" | "/api/models"
        | "/api/v1/models" => Some("GET"),
        "/v1/chat/completions"
        | "/api/chat/completions"
        | "/api/v1/chat/completions"
        | "/v1/messages"
        | "/api/v1/messages"
        | "/v1/responses"
        | "/api/v1/responses"
        | "/v1/embeddings"
        | "/api/v1/embeddings"
        | "/admin/share/revoke"
        | "/admin/auth/login"
        | "/admin/auth/login-credentials/prepare"
        | "/admin/auth/login-credentials"
        | "/admin/auth/cancel"
        | "/admin/shutdown" => Some("POST"),
        "/admin/auth/status" | "/admin/auth/verify" => Some("GET"),
        "/admin/models" => Some("GET"),
        "/admin/model-context/probes" => Some("GET, POST, DELETE"),
        "/admin/um/services" => Some("GET"),
        "/admin/um/services/start" => Some("POST"),
        "/admin/um/login-rounds" => Some("GET"),
        "/admin/um/logs" => Some("GET"),
        "/admin/um/maintenance" => Some("GET"),
        "/admin/connection" => Some("GET"),
        _ => None,
    }
}

fn method_allowed(allow: &str, method: &str) -> bool {
    allow
        .split(',')
        .map(str::trim)
        .any(|allowed| allowed == method)
}

fn is_timeout_error(error: &std::io::Error) -> bool {
    matches!(
        error.kind(),
        std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock
    )
}

/// Add the error-response headers every self-produced error carries.
///
/// The request ID is generated once per request, so an in-band stream error can
/// repeat the same value inside its event body.
pub(crate) fn with_error_headers(mut response: Response, request_id: &str) -> Response {
    if response.status < 400 {
        return response;
    }
    if response.header("cache-control").is_none() {
        response = response.with_header("Cache-Control", "no-store");
    }
    if response.header("x-request-id").is_none() {
        response = response.with_header("X-Request-Id", request_id);
    }
    response
}

/// The pre-read body cap for one request.
///
/// The Python handler only checks `Content-Length` inside `_read_body`, so the
/// cap applies exactly to the routes that call it: the 8003 share routes and the
/// local `/api/*` passthrough use the share limit while a share gate is
/// assembled and `MAX_REQUEST_BYTES` otherwise; `/admin/share/revoke` uses the
/// same `_read_body`; every other route never reads a body and keeps the hard
/// transport cap.
fn body_read_cap(state: &AppState, head: &RequestHead) -> u64 {
    let path = head.path();
    let reads_body = head.method == "POST"
        && (path.starts_with("/v1/") || path.starts_with("/api/") || path == "/admin/share/revoke");
    if !reads_body {
        return HARD_BODY_CAP;
    }
    if state.gate.is_some() {
        state.config.share_max_request_bytes
    } else {
        state.config.max_request_bytes
    }
}

fn release_admission(state: &AppState, admission: Option<Admission>) {
    let Some(admission) = admission else {
        return;
    };
    if let Some(gate) = &state.gate {
        gate.unregister_inflight(&admission.key_id, &admission.ctx);
        gate.release(&admission.key_id);
    }
}

fn dispatch(
    state: &AppState,
    request: &Request,
    stream: &mut TcpStream,
    model_dispatch: &ModelDispatch<'_>,
) -> (RouteOutcome, Option<Admission>) {
    let (outcome, admission) = dispatch_inner(state, request, stream, model_dispatch);
    let outcome = match outcome {
        RouteOutcome::Response(mut response) => {
            response = with_error_headers(response, &request.request_id);
            if response.header("access-control-allow-origin").is_none() {
                if let Some(origin) = cors_allow_origin(state, &request.headers) {
                    response = response.with_header("Access-Control-Allow-Origin", origin);
                }
            }
            RouteOutcome::Response(response)
        }
        written => written,
    };
    (outcome, admission)
}

fn dispatch_inner(
    state: &AppState,
    request: &Request,
    stream: &mut TcpStream,
    model_dispatch: &ModelDispatch<'_>,
) -> (RouteOutcome, Option<Admission>) {
    if request.method == "OPTIONS" {
        return (
            RouteOutcome::Response(options_response(state, &request.headers)),
            None,
        );
    }

    let path = request.path();
    let protocol = error_protocol(path);
    let share_mode = state.gate.is_some();
    let mut admission = None;
    if share_mode && path.starts_with("/v1/") {
        let allow_api_key = request.method == "GET" || path.starts_with("/v1/messages");
        match admit_share(state, request, stream, allow_api_key) {
            Ok(value) => admission = Some(value),
            Err(error) => return (RouteOutcome::Response(error.response_for(protocol)), None),
        }
    }

    if state.config.desktop_limits.is_some() && request.method == "POST" && is_model_path(path) {
        if let Err(error) = local_key_allowed(state,request).and_then(|_| origin_allowed(state, request)) {
            return (RouteOutcome::Response(error.response_for(protocol)),admission);
        }
        if is_chat_path(path) && model_dispatch.shutdown_requested() {
            let _ = model_dispatch.unwritten_chat_shutdown_result();
            return (RouteOutcome::Written { close: true }, admission);
        }
        if let Err(error)=model_dispatch.acquire_capacity(){
            if is_chat_path(path)
                && error.code == "client_disconnected"
                && model_dispatch.shutdown_requested()
            {
                let _ = model_dispatch.unwritten_chat_shutdown_result();
                return (RouteOutcome::Written { close: true }, admission);
            }
            return (RouteOutcome::Response(error.response_for(protocol).closing()),admission);
        }
    }
    if request.method == "POST" && is_chat_path(path) {
        if let Err(error) = local_key_allowed(state, request) {
            return (RouteOutcome::Response(error.response()), admission);
        }
        if let Err(error) = origin_allowed(state, request) {
            return (RouteOutcome::Response(error.response()), admission);
        }
        let result = handle_chat_with_dispatch(state, request, stream, admission.take(), model_dispatch);
        return (
            match result {
                ChatResult::Response(response) => RouteOutcome::Response(response),
                ChatResult::Written { close, .. } => RouteOutcome::Written { close },
                ChatResult::ClientDisconnected => RouteOutcome::ClientDisconnected,
            },
            None,
        );
    }

    if request.method == "POST" && (path == "/v1/messages" || path == "/api/v1/messages") {
        if let Err(error) = local_key_allowed(state, request) {
            return (
                RouteOutcome::Response(error.response_for(protocol)),
                admission,
            );
        }
        if let Err(error) = origin_allowed(state, request) {
            return (
                RouteOutcome::Response(error.response_for(protocol)),
                admission,
            );
        }
        let result = handle_messages_with_dispatch(state, request, stream, admission.take(), model_dispatch);
        return (
            match result {
                ChatResult::Response(response) => RouteOutcome::Response(response),
                ChatResult::Written { close, .. } => RouteOutcome::Written { close },
                ChatResult::ClientDisconnected => RouteOutcome::ClientDisconnected,
            },
            None,
        );
    }

    if request.method == "POST" && (path == "/v1/responses" || path == "/api/v1/responses") {
        if let Err(error) = local_key_allowed(state, request) {
            return (RouteOutcome::Response(error.response()), admission);
        }
        if let Err(error) = origin_allowed(state, request) {
            return (RouteOutcome::Response(error.response()), admission);
        }
        let result = handle_responses_with_dispatch(state, request, stream, admission.take(), model_dispatch);
        return (
            match result {
                ChatResult::Response(response) => RouteOutcome::Response(response),
                ChatResult::Written { close, .. } => RouteOutcome::Written { close },
                ChatResult::ClientDisconnected => RouteOutcome::ClientDisconnected,
            },
            None,
        );
    }

    if request.method == "POST" && (path == "/v1/embeddings" || path == "/api/v1/embeddings") {
        if let Err(error) = local_key_allowed(state, request) {
            return (RouteOutcome::Response(error.response()), admission);
        }
        if let Err(error) = origin_allowed(state, request) {
            return (RouteOutcome::Response(error.response()), admission);
        }
        let result = handle_embeddings_with_dispatch(state, request, model_dispatch);
        return (
            match result {
                ChatResult::Response(response) => RouteOutcome::Response(response),
                ChatResult::Written { close, .. } => RouteOutcome::Written { close },
                ChatResult::ClientDisconnected => RouteOutcome::ClientDisconnected,
            },
            None,
        );
    }

    let response = match request.method.as_str() {
        "GET" => handle_get(state, request),
        "POST" => handle_post(state, request),
        "DELETE" => handle_delete(state, request),
        _ => GatewayError::unknown_path(path).response(),
    };
    (RouteOutcome::Response(response), admission)
}

/// The R13 gate: only a verified `(key, model, protocol)` triple selected in the
/// trusted startup scope may use the aggregated upstream SSE transport.
pub fn nonstream_aggregate_allowed(
    state: &AppState,
    protocol: &str,
    model: &str,
    key_id: Option<&str>,
) -> bool {
    if !state.config.nonstream_upstream_aggregate {
        return false;
    }
    let Some(scope) = &state.config.nonstream_aggregate_scope else {
        return false;
    };
    let Some(key_id) = key_id.filter(|key_id| !key_id.is_empty()) else {
        return false;
    };
    !model.is_empty()
        && scope.key_ids.contains(key_id)
        && scope.models.contains(model)
        && scope.protocols.contains(protocol)
}

fn is_model_path(path: &str) -> bool {
    is_chat_path(path)
        || matches!(
            path,
            "/v1/messages" | "/api/v1/messages" | "/v1/responses" | "/api/v1/responses"
                | "/v1/embeddings" | "/api/v1/embeddings"
        )
}

fn is_chat_path(path: &str) -> bool {
    matches!(
        path,
        "/v1/chat/completions" | "/api/chat/completions" | "/api/v1/chat/completions"
    )
}

/// `/v1/messages` and its local alias use the Anthropic error shape; every
/// other gateway route uses the OpenAI shape.
pub(crate) fn error_protocol(path: &str) -> ErrorProtocol {
    if path == "/v1/messages" || path == "/api/v1/messages" {
        ErrorProtocol::Anthropic
    } else {
        ErrorProtocol::OpenAi
    }
}

fn admit_share(
    state: &AppState,
    request: &Request,
    stream: &TcpStream,
    allow_api_key: bool,
) -> Result<Admission, GatewayError> {
    let path = request.path();
    if path.starts_with("/v1/models") {
        model_catalog_limit(request.raw_target()).map_err(|_| GatewayError::route_not_shared())?;
    } else if path.starts_with("/v1/messages") {
        messages_query(request.raw_target()).map_err(|_| GatewayError::route_not_shared())?;
    } else if !matches!(path, "/v1/chat/completions" | "/v1/responses") {
        return Err(GatewayError::route_not_shared());
    }
    let gate = state.gate.as_ref().expect("share mode gate");
    let (entry, config) = match gate.authenticate(&request.headers, allow_api_key) {
        Ok(Some(found)) => found,
        Ok(None) => return Err(GatewayError::invalid_api_key()),
        Err(error) => return Err(GatewayError::share_config_unavailable(error.to_string())),
    };
    let mut reason = RefusalReason::default();
    match gate.acquire(
        &entry.key_id,
        Some(config.config_generation),
        Some(entry.secret_version),
        Some(&mut reason),
    ) {
        Ok(true) => {}
        Ok(false) => {
            let mut error = GatewayError::sharing_limit_reached(
                reason.reason.as_deref(),
                reason.detail.as_deref(),
            );
            if let Some(seconds) = reason.retry_after_seconds {
                error = error.with_retry_after(seconds.to_string());
            }
            if let Some(should_retry) = reason.should_retry {
                error = error.with_should_retry(should_retry);
            }
            return Err(error);
        }
        Err(error) => return Err(GatewayError::share_config_unavailable(error.to_string())),
    }
    let context = match stream.try_clone() {
        Ok(clone) => InflightCtx::new(clone),
        Err(_) => {
            gate.release(&entry.key_id);
            return Err(GatewayError::new(
                500,
                "cannot observe the client connection",
                "chat2api_error",
            ));
        }
    };
    gate.register_inflight(&entry.key_id, Arc::clone(&context));
    Ok(Admission {
        key_id: entry.key_id,
        ctx: context,
    })
}

// 登录前缺凭据的检查没有访问上游。仅用更晚的实际认证响应补齐它。
fn reconcile_login_reachability(health: &mut Value, status: &Value) {
    let evidence = &status["evidence"];
    if health["state"] != "unknown" || health["reason"] != "no_local_credential"
        || status["state"] != "valid" || evidence["verdict"] != "valid"
        || !matches!(evidence["upstream_status"].as_u64(), Some(200..=299))
    {
        return;
    }
    let (Some(previous), Some(current)) =
        (health["checked_epoch"].as_f64(), evidence["checked_epoch"].as_f64())
    else {
        return;
    };
    if current > previous {
        health["state"] = json!("ok");
        health["reason"] = Value::Null;
        health["upstream_status"] = evidence["upstream_status"].clone();
        for field in ["checked_epoch", "changed_epoch", "last_ok_epoch"] {
            health[field] = evidence["checked_epoch"].clone();
        }
        health["outage_started_epoch"] = Value::Null;
    }
}

fn health_snapshot(state: &AppState) -> Value {
    let mut snapshot = state.proxy.health_snapshot();
    if let Some(drain)=&state.desktop_drain {
        let (active,local_queue)={
            let counters=drain.lock().unwrap_or_else(|e|e.into_inner());
            (counters.models,counters.capacity.queued())
        };
        let queued=local_queue+state.proxy.recovery.as_ref().map_or(0,|r|r.queued());
        if let Some(limits)=state.config.desktop_limits {snapshot["desktop_limits"]=json!(limits);}
        let (first,rate)=state.ledger.latest_performance();
        snapshot["activity"]=json!({
            "in_flight":active.saturating_sub(queued),"queued":queued,
            "first_token_ms":first,"output_per_second":rate
        });
    }
    // `ProxyState::health_snapshot()` keeps the honest pre-watch defaults;
    // the server owns the real watch state, shared with `LoginService`.
    let watch = state.watch.snapshot();
    if let Some(object) = snapshot.as_object_mut() {
        object.insert("watch".to_string(), watch);
    }
    let Some(login) = &state.login else {
        return snapshot;
    };
    let status = login.status();
    if state.config.desktop_instance {
        reconcile_login_reachability(&mut snapshot["upstream_reachability"], &status);
    }
    let Some(object) = snapshot.as_object_mut() else {
        return snapshot;
    };
    let error = status.get("error").cloned().unwrap_or(Value::Null);
    let manual_error = error
        .as_str()
        .filter(|error| error.starts_with(crate::login::MANUAL_TAKEOVER_REQUIRED_PREFIX))
        .map(|error| Value::String(error.to_string()))
        .unwrap_or(Value::Null);
    let primary = status.get("primary").cloned().unwrap_or(Value::Null);
    object.insert(
        "authentication".to_string(),
        json!({
            "state": status.get("state").cloned().unwrap_or(Value::Null),
            "label": status.get("label").cloned().unwrap_or(Value::Null),
            "error": manual_error,
            "primary": health_primary(&primary),
        }),
    );
    let recovery = status.get("recovery").cloned().unwrap_or(Value::Null);
    object.insert(
        "recovery".to_string(),
        json!({
            "state": recovery.get("state").cloned().unwrap_or(Value::Null),
            "session_starts": recovery.get("session_starts").cloned().unwrap_or(Value::Null),
            "max_sessions": recovery.get("max_sessions").cloned().unwrap_or(Value::Null),
            "next_attempt_epoch": recovery
                .get("next_attempt_epoch")
                .cloned()
                .unwrap_or(Value::Null),
        }),
    );
    object.insert(
        "login_window_deadline_epoch".to_string(),
        status
            .get("login_window_deadline_epoch")
            .cloned()
            .unwrap_or(Value::Null),
    );
    object.insert(
        "login_window_s".to_string(),
        status.get("login_window_s").cloned().unwrap_or(Value::Null),
    );
    snapshot
}

fn trigger_background_reauth(state: &AppState, rejection: &CatalogRejection) {
    let Some(recovery) = state.proxy.try_begin_background_reauth(rejection) else {
        return;
    };
    let reauth = Arc::clone(&state.reauth);
    let budget_limit = state.config.auth_wait_budget();
    let deadline = Instant::now() + state.config.login_timeout;
    // The client already receives its original rejection. A failed worker start must
    // leave the next request able to recover, without blocking this response.
    let _ = thread::Builder::new()
        .name("catalog-reauth".into())
        .spawn(move || {
            if recovery.is_current() {
                let mut budget = AuthWaitBudget::new(budget_limit);
                let _ = reauth.trigger(ReauthTrigger::BusinessRequest, &mut budget, deadline);
            }
        });
}

/// `/health` has no control token: only a reason code or class name may pass.
fn health_primary(value: &Value) -> Value {
    let Some(value) = value.as_str() else {
        return Value::Null;
    };
    if !value.is_empty()
        && value.split(':').all(|part| {
            !part.is_empty()
                && part
                    .chars()
                    .all(|character| character == '_' || character.is_alphanumeric())
        })
    {
        Value::String(value.to_string())
    } else {
        Value::Null
    }
}

fn handle_get(state: &AppState, request: &Request) -> Response {
    let path = request.path();
    match path {
        "/" | "/health" => {
            use crate::desktop_identity::{answer, CHALLENGE_HEADER, PROOF_HEADER};

            let response = Response::json(200, &health_snapshot(state));
            if path == "/health"
                && state.config.desktop_instance
                && state.config.role == Role::Local
                && is_local_control_request(
                    request.peer_ip,
                    request.headers.get("Host").unwrap_or_default(),
                    request.headers.get("Origin"),
                )
            {
                if let (Some(token), Some(challenge)) = (
                    state.control_token.as_deref(),
                    request.headers.get(CHALLENGE_HEADER),
                ) {
                    if let Some(proof) = answer(token, challenge) {
                        return response.with_header(PROOF_HEADER, proof);
                    }
                }
            }
            response
        }
        "/admin/desktop/capture" => handle_capture_status(state, request),
        "/admin/desktop/capture/state" => handle_capture_state(state, request),
        "/ready" => {
            let (ready, snapshot) = state.proxy.readiness_snapshot();
            Response::json(if ready { 200 } else { 503 }, &snapshot)
        }
        "/v1/version" => {
            if let Err(error) = local_key_allowed(state, request) {
                return error.response();
            }
            match state.proxy.version() {
                Ok(payload) => Response::json(200, &payload),
                Err(error) => error.response(),
            }
        }
        "/v1/models" | "/api/models" | "/api/v1/models" => {
            if let Err(error) = local_key_allowed(state, request) {
                return error.response();
            }
            let raw_fresh = request
                .headers
                .get("X-Chat2Api-Models")
                .is_some_and(|value| value.to_ascii_lowercase().contains("raw-fresh"));
            match state.proxy.models_with_rejection(raw_fresh) {
                (Ok((payload, marker)), _) => {
                    let mut response = Response::json(200, &payload);
                    if marker {
                        response = response.with_header("X-Chat2Api-Raw-Models", "1");
                    }
                    response
                }
                (Err(error), rejection) => {
                    if let Some(rejection) = rejection {
                        trigger_background_reauth(state, &rejection);
                    }
                    error.response()
                }
            }
        }
        "/admin/auth/status" => {
            if let Err(error) = control_allowed(state, request) {
                return error.response();
            }
            match &state.login {
                Some(login) => Response::json(200, &login.status()),
                None => GatewayError::not_implemented("login_unassembled").response(),
            }
        }
        "/admin/auth/verify" => {
            if let Err(error) = control_allowed(state, request) {
                return error.response();
            }
            Response::json(200, &state.proxy.verify_snapshot())
        }
        "/admin/models" => {
            if let Err(error) = control_allowed(state, request) {
                return error.response();
            }
            match crate::admin::model_catalog(&state.proxy, request.raw_target()) {
                Ok(payload) => Response::json(200, &payload),
                Err(error) => error.response(),
            }
        }
        "/admin/model-context/probes" => {
            if let Err(error) = control_allowed(state, request) {
                return error.response();
            }
            Response::json(200, &state.proxy.admin_state().probes_snapshot())
        }
        "/admin/um/services" => {
            if let Err(error) = control_allowed(state, request) {
                return error.response();
            }
            Response::json(200, &state.proxy.admin_state().services_payload())
        }
        "/admin/um/login-rounds" => {
            if let Err(error) = control_allowed(state, request) {
                return error.response();
            }
            match crate::admin::login_rounds(&state.config, request.raw_target()) {
                Ok(payload) => Response::json(200, &payload),
                Err(error) => error.response(),
            }
        }
        "/admin/um/logs" => {
            if let Err(error) = control_allowed(state, request) {
                return error.response();
            }
            match crate::admin::logs(&state.config, request.raw_target()) {
                Ok(payload) => Response::json(200, &payload),
                Err(error) => error.response(),
            }
        }
        "/admin/um/maintenance" => {
            if let Err(error) = control_allowed(state, request) {
                return error.response();
            }
            Response::json(200, &crate::admin::maintenance())
        }
        "/admin/connection" => {
            if let Err(error) = control_allowed(state, request) {
                return error.response();
            }
            match crate::admin::connection(state.proxy.admin_state(), state.require_local_api_key) {
                Ok(payload) => Response::json(200, &payload),
                Err(error) => error.response(),
            }
        }
        "/admin/auth/login"
        | "/admin/auth/login-credentials/prepare"
        | "/admin/auth/login-credentials"
        | "/admin/auth/cancel"
        | "/admin/shutdown" => {
            if let Err(error) = control_allowed(state, request) {
                return error.response();
            }
            GatewayError::method_not_allowed().response()
        }
        path if path.starts_with("/api/") => {
            if let Err(error) = control_allowed(state, request) {
                return error.response();
            }
            if state.config.role == Role::Local {
                return match state.proxy.passthrough("GET", path, None) {
                    Ok(response) => response,
                    Err(error) => error.response(),
                };
            }
            GatewayError::not_implemented("local_api_surface_s1a").response()
        }
        path if capture_request_id(path).is_some() => handle_capture_request(state, request),
        _ => GatewayError::unknown_path(path).response(),
    }
}

fn handle_post(state: &AppState, request: &Request) -> Response {
    let path = request.path();
    match path {
        "/admin/desktop/capture/start" => handle_capture_start(state, request),
        "/admin/desktop/capture/stop" => handle_capture_stop(state, request),
        "/admin/desktop/capture/retention" => handle_capture_retention(state, request),
        DESKTOP_PORT_SWITCH_PATH => handle_desktop_port_switch(state, request),
        "/admin/share/revoke" => {
            let Some(gate) = &state.gate else {
                return GatewayError::new(
                    503,
                    "Share revoke endpoint is not assembled in this role",
                    "share_revoke_unassembled",
                )
                .with_detail(json!({
                    "released": 0,
                    "reason": "share_backend_unassembled",
                }))
                .response();
            };
            if let Err(error) = control_allowed(state, request) {
                return error.response();
            }
            // The 8003 revoke route uses `_read_body`, not the 8002 console
            // boundary: no Content-Type requirement, duplicate sensitive
            // headers tolerated, share body limit and share error codes.
            let body = match read_json_body(
                request,
                BodyPolicy::Share {
                    max_request_bytes: state.config.share_max_request_bytes,
                },
            ) {
                Ok(body) => body,
                Err(error) => return error.response(),
            };
            let body = body.unwrap_or_default();
            let key_id = body.get("key_id").and_then(Value::as_str);
            let Some(key_id) = key_id.filter(|value| !value.is_empty()) else {
                return GatewayError::invalid_request("key_id is required").response();
            };
            Response::json(200, &json!({"released": gate.terminate_key(key_id)}))
        }
        "/admin/auth/login" => {
            if let Err(error) = control_allowed(state, request) {
                return error.response();
            }
            let body = match read_json_body(request, body_policy_for(state, state.gate.is_some())) {
                Ok(body) => body.unwrap_or_default(),
                Err(error) => return error.response(),
            };
            let visible = match body.get("visible") {
                None => false,
                Some(Value::Bool(value)) => *value,
                Some(_) => {
                    return GatewayError::invalid_request("visible must be a boolean").response()
                }
            };
            let supplied = match (body.get("account"), body.get("password")) {
                (None, None) => None,
                (Some(Value::String(name)),Some(Value::String(password)))
                    if state.config.desktop_instance && !name.trim().is_empty() && !password.is_empty() =>
                    Some((name.trim().to_owned(), password.to_owned())),
                _ => return GatewayError::invalid_request("invalid desktop login").response(),
            };
            match &state.login {
                Some(login) => Response::json(202, &login.start_desktop_login(visible, supplied)).closing(),
                None => GatewayError::not_implemented("login_unassembled").response(),
            }
        }
        "/admin/auth/login-credentials" => {
            if let Err(error) = control_allowed(state, request) {
                return error.response();
            }
            let body = match read_json_body(
                request,
                BodyPolicy::Share {
                    max_request_bytes: state.config.max_request_bytes,
                },
            ) {
                Ok(body) => body.unwrap_or_default(),
                Err(error) => return error.response(),
            };
            let allowed = ["sync_token", "round", "remember", "account", "password"];
            if body.keys().any(|key| !allowed.contains(&key.as_str())) {
                return GatewayError::invalid_request("invalid desktop login credentials").response();
            }
            let round = body
                .get("round")
                .and_then(Value::as_u64)
                .filter(|round| *round > 0);
            let remember = body.get("remember").and_then(Value::as_bool);
            let sync_token = body
                .get("sync_token")
                .and_then(Value::as_str)
                .filter(|token| !token.is_empty());
            let (Some(round), Some(remember), Some(sync_token)) =
                (round, remember, sync_token)
            else {
                return GatewayError::invalid_request("invalid desktop login credentials").response();
            };
            let remembered = if remember {
                let account = body
                    .get("account")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|account| !account.is_empty());
                let password = body
                    .get("password")
                    .and_then(Value::as_str)
                    .filter(|password| !password.is_empty());
                match (account, password) {
                    (Some(account), Some(password)) => {
                        Some((account.to_string(), password.to_string()))
                    }
                    _ => {
                        return GatewayError::invalid_request(
                            "invalid desktop login credentials",
                        )
                        .response()
                    }
                }
            } else {
                if body.contains_key("account") || body.contains_key("password") {
                    return GatewayError::invalid_request(
                        "invalid desktop login credentials",
                    )
                    .response();
                }
                None
            };
            match &state.login {
                Some(login) => match login.set_desktop_login_credentials(
                    sync_token,
                    round,
                    remembered,
                ) {
                    Ok(payload) => Response::json(200, &payload),
                    Err(error) => error.response(),
                },
                None => GatewayError::not_implemented("login_unassembled").response(),
            }
        }
        "/admin/auth/login-credentials/prepare" => {
            if let Err(error) = control_allowed(state, request) {
                return error.response();
            }
            let body = match read_json_body(
                request,
                BodyPolicy::Share {
                    max_request_bytes: state.config.max_request_bytes,
                },
            ) {
                Ok(body) => body.unwrap_or_default(),
                Err(error) => return error.response(),
            };
            let allowed = ["round", "remember"];
            if body.keys().any(|key| !allowed.contains(&key.as_str())) {
                return GatewayError::invalid_request("invalid desktop login credentials").response();
            }
            let round = body
                .get("round")
                .and_then(Value::as_u64)
                .filter(|round| *round > 0);
            let remember = body.get("remember").and_then(Value::as_bool);
            let (Some(round), Some(remember)) = (round, remember) else {
                return GatewayError::invalid_request("invalid desktop login credentials").response();
            };
            match &state.login {
                Some(login) => match login.prepare_desktop_login_credentials(round, remember) {
                    Ok(payload) => Response::json(200, &payload),
                    Err(error) => error.response(),
                },
                None => GatewayError::not_implemented("login_unassembled").response(),
            }
        }
        "/admin/auth/cancel" => {
            if let Err(error) = control_allowed(state, request) {
                return error.response();
            }
            let body = match read_json_body(
                request,
                BodyPolicy::Share {
                    max_request_bytes: state.config.max_request_bytes,
                },
            ) {
                Ok(body) => body.unwrap_or_default(),
                Err(error) => return error.response(),
            };
            if body.keys().any(|key| key != "round") {
                return GatewayError::invalid_request("invalid desktop login round").response();
            }
            let round = body.get("round").and_then(Value::as_u64);
            if body.contains_key("round") && round.is_none_or(|round| round == 0) {
                return GatewayError::invalid_request("invalid desktop login round").response();
            }
            match &state.login {
                Some(login) => match round {
                    Some(round) => match login.cancel_round(round) {
                        Ok(payload) => Response::json(200, &payload).closing(),
                        Err(error) => error.response(),
                    },
                    None => Response::json(200, &login.cancel()).closing(),
                },
                None => GatewayError::not_implemented("login_unassembled").response(),
            }
        }
        "/admin/model-context/probes" => {
            if let Err(error) = control_allowed(state, request) {
                return error.response();
            }
            let body = match read_json_body(request, body_policy_for(state, state.gate.is_some())) {
                Ok(Some(body)) => body,
                Ok(None) => {
                    return GatewayError::invalid_request("Request body must be a JSON object")
                        .response()
                }
                Err(error) => return error.response(),
            };
            match state
                .proxy
                .admin_state()
                .start_probes_from_body(Arc::clone(&state.proxy), &body)
            {
                Ok(payload) => Response::json(202, &payload),
                Err(error) => error.response(),
            }
        }
        "/admin/um/services/start" => {
            if let Err(error) = control_allowed(state, request) {
                return error.response();
            }
            match state.proxy.admin_state().start_service() {
                Ok(payload) => Response::json(200, &payload),
                Err(error) => error.response(),
            }
        }
        "/admin/auth/status" | "/admin/auth/verify" => {
            if let Err(error) = control_allowed(state, request) {
                return error.response();
            }
            GatewayError::method_not_allowed().response()
        }
        "/admin/shutdown" => {
            if let Err(error) = control_allowed(state, request) {
                return error.response();
            }
            state.shutdown_request.store(true, Ordering::SeqCst);
            Response::json(202, &serde_json::json!({"status": "stopping"})).closing()
        }
        path if path.starts_with("/api/") => {
            if let Err(error) = control_allowed(state, request) {
                return error.response();
            }
            if state.config.role != Role::Local {
                return GatewayError::not_implemented("local_api_surface_s1a").response();
            }
            let body = match read_json_body(
                request,
                BodyPolicy::Share {
                    max_request_bytes: state.config.max_request_bytes,
                },
            ) {
                Ok(Some(body)) => serde_json::to_vec(&Value::Object(body)).unwrap_or_default(),
                Ok(None) => b"{}".to_vec(),
                Err(error) => return error.response(),
            };
            match state.proxy.passthrough("POST", path, Some(&body)) {
                Ok(response) => response,
                Err(error) => error.response(),
            }
        }
        _ => GatewayError::unknown_path(path).response(),
    }
}

fn handle_delete(state: &AppState, request: &Request) -> Response {
    match request.path() {
        path if capture_request_id(path).is_some() => handle_capture_delete(state, request),
        "/admin/model-context/probes" => {
            if let Err(error) = control_allowed(state, request) {
                return error.response();
            }
            Response::json(200, &state.proxy.admin_state().stop_probes())
        }
        _ => GatewayError::unknown_path(request.path()).response(),
    }
}

fn desktop_capture_method(path: &str, enabled: bool) -> Option<&'static str> {
    if !enabled {
        return None;
    }
    match path {
        "/admin/desktop/capture" | "/admin/desktop/capture/state" => Some("GET"),
        "/admin/desktop/capture/start"
        | "/admin/desktop/capture/stop"
        | "/admin/desktop/capture/retention" => Some("POST"),
        _ if capture_request_id(path).is_some() => Some("GET, DELETE"),
        _ => None,
    }
}

fn capture_request_id(path: &str) -> Option<&str> {
    path.strip_prefix("/admin/desktop/capture/requests/")
        .filter(|id| {
            id.len() == 32
                && id
                    .bytes()
                    .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
        })
}

fn capture_owner(request: &Request) -> Result<&str, GatewayError> {
    let owner = request
        .headers
        .get(crate::capture::CAPTURE_INSTANCE_HEADER)
        .ok_or_else(|| {
            GatewayError::invalid_request("missing desktop capture instance header")
        })?;
    crate::capture::validate_owner(owner)
        .map_err(|_| GatewayError::invalid_request("invalid desktop capture instance header"))?;
    Ok(owner)
}

fn capture_error(error: String) -> GatewayError {
    if error == "capture_not_found" {
        GatewayError::new(404, "Capture record not found", "capture_not_found")
    } else if error.starts_with("采集记录损坏") {
        GatewayError::new(500, error.clone(), "capture_corrupt")
    } else {
        GatewayError::new(500, error, "capture_storage_error")
    }
}

fn handle_capture_status(state: &AppState, request: &Request) -> Response {
    let Some(store) = &state.capture else {
        return GatewayError::unknown_path(request.path()).response();
    };
    if let Err(error) = control_allowed(state, request) {
        return error.response();
    }
    let owner = match capture_owner(request) {
        Ok(owner) => owner,
        Err(error) => return error.response(),
    };
    store.refresh_index();
    match store.status_at(owner, crate::capture::now_ms()) {
        Ok(status) => Response::json(200, &status.json()),
        Err(error) => capture_error(error).response(),
    }
}

fn handle_capture_state(state: &AppState, request: &Request) -> Response {
    let Some(store) = &state.capture else {
        return GatewayError::unknown_path(request.path()).response();
    };
    if let Err(error) = control_allowed(state, request) {
        return error.response();
    }
    let owner = match capture_owner(request) {
        Ok(owner) => owner,
        Err(error) => return error.response(),
    };
    match store.state_at(owner, crate::capture::now_ms()) {
        Ok(status) => Response::json(200, &status.state_json()),
        Err(error) => capture_error(error).response(),
    }
}

fn handle_capture_start(state: &AppState, request: &Request) -> Response {
    let Some(store) = &state.capture else {
        return GatewayError::unknown_path(request.path()).response();
    };
    if let Err(error) = control_allowed(state, request) {
        return error.response();
    }
    let owner = match capture_owner(request) {
        Ok(owner) => owner,
        Err(error) => return error.response(),
    };
    let body = match read_json_body(
        request,
        BodyPolicy::Console {
            max_request_bytes: crate::body::console_max_request_bytes(),
        },
    ) {
        Ok(Some(body)) => body,
        Ok(None) => {
            return GatewayError::invalid_request("capture duration is required").response()
        }
        Err(error) => return error.response(),
    };
    let Some(minutes) = body.get("minutes").and_then(Value::as_u64) else {
        return GatewayError::new(
            400,
            "capture duration must be 5, 15, 30 or 60 minutes",
            "invalid_capture_duration",
        )
        .response();
    };
    match store.start_at(owner, minutes, crate::capture::now_ms()) {
        Ok(status) => Response::json(200, &status.json()),
        Err(error) => GatewayError::new(
            400,
            error,
            "invalid_capture_duration",
        )
        .response(),
    }
}

fn handle_capture_stop(state: &AppState, request: &Request) -> Response {
    let Some(store) = &state.capture else {
        return GatewayError::unknown_path(request.path()).response();
    };
    if let Err(error) = control_allowed(state, request) {
        return error.response();
    }
    let owner = match capture_owner(request) {
        Ok(owner) => owner,
        Err(error) => return error.response(),
    };
    match store.stop_at(owner, crate::capture::now_ms()) {
        Ok(status) => Response::json(200, &status.json()),
        Err(error) => capture_error(error).response(),
    }
}

fn handle_capture_retention(state: &AppState, request: &Request) -> Response {
    let Some(store) = &state.capture else {
        return GatewayError::unknown_path(request.path()).response();
    };
    if let Err(error) = control_allowed(state, request) {
        return error.response();
    }
    let owner = match capture_owner(request) {
        Ok(owner) => owner,
        Err(error) => return error.response(),
    };
    let body = match read_json_body(
        request,
        BodyPolicy::Console {
            max_request_bytes: crate::body::console_max_request_bytes(),
        },
    ) {
        Ok(Some(body)) => body,
        Ok(None) => {
            return GatewayError::invalid_request("capture retention is required").response()
        }
        Err(error) => return error.response(),
    };
    let Some(hours) = body.get("hours").and_then(Value::as_u64) else {
        return GatewayError::new(
            400,
            "capture retention must be 1-720 hours",
            "invalid_capture_retention",
        )
        .response();
    };
    let Ok(hours) = u32::try_from(hours) else {
        return GatewayError::new(
            400,
            "capture retention must be 1-720 hours",
            "invalid_capture_retention",
        )
        .response();
    };
    match store.set_retention_at(owner, hours, crate::capture::now_ms()) {
        Ok(status) => Response::json(200, &status.json()),
        Err(error) => GatewayError::new(
            400,
            error,
            "invalid_capture_retention",
        )
        .response(),
    }
}

fn handle_capture_request(state: &AppState, request: &Request) -> Response {
    let Some(store) = &state.capture else {
        return GatewayError::unknown_path(request.path()).response();
    };
    if let Err(error) = control_allowed(state, request) {
        return error.response();
    }
    let owner = match capture_owner(request) {
        Ok(owner) => owner,
        Err(error) => return error.response(),
    };
    let Some(id) = capture_request_id(request.path()) else {
        return GatewayError::unknown_path(request.path()).response();
    };
    match store.read(owner, id, crate::capture::now_ms()) {
        Ok(record) => Response::json(
            200,
            &serde_json::to_value(record)
                .unwrap_or_else(|_| json!({"error": "capture_serialization_failed"})),
        ),
        Err(error) => capture_error(error).response(),
    }
}

fn handle_capture_delete(state: &AppState, request: &Request) -> Response {
    let Some(store) = &state.capture else {
        return GatewayError::unknown_path(request.path()).response();
    };
    if let Err(error) = control_allowed(state, request) {
        return error.response();
    }
    let owner = match capture_owner(request) {
        Ok(owner) => owner,
        Err(error) => return error.response(),
    };
    let Some(id) = capture_request_id(request.path()) else {
        return GatewayError::unknown_path(request.path()).response();
    };
    match store.delete(owner, id, crate::capture::now_ms()) {
        Ok(deleted) => Response::json(200, &json!({"deleted": deleted, "id": id})),
        Err(error) => capture_error(error).response(),
    }
}

fn handle_desktop_port_switch(state: &AppState, request: &Request) -> Response {
    let Some(drain) = &state.desktop_drain else {
        return GatewayError::unknown_path(request.path()).response();
    };
    if let Err(error) = control_allowed(state, request) {
        return error.response();
    }
    let Some(owner) = request
        .headers
        .get("X-Desktop-Port-Switch")
        .filter(|value| value.len() == 32 && value.bytes().all(|byte| byte.is_ascii_hexdigit()))
    else {
        return GatewayError::invalid_request("Invalid desktop port switch lease").response();
    };
    let now = Instant::now();
    let mut drain = drain.lock().unwrap_or_else(|error| error.into_inner());
    drain.expire_lease(now);
    let owns_lease = drain
        .lease
        .as_ref()
        .is_some_and(|lease| lease.owner == owner);
    let other_owner = drain.lease.is_some() && !owns_lease;
    let conflict = || {
        GatewayError::new(
            409,
            "Desktop port switch lease is unavailable",
            "desktop_drain_conflict",
        )
        .response()
    };
    match request.headers.get("X-Desktop-Port-Switch-Action") {
        Some("wait") if !other_owner && !drain.stopping => {
            drain.lease = Some(DrainLease {
                owner: owner.to_string(),
                expires_at: now + DESKTOP_DRAIN_LEASE,
            });
            Response::json(200, &json!({"in_flight": drain.active}))
        }
        Some("cancel") if !other_owner && !drain.stopping => {
            drain.lease = None;
            Response::json(200, &json!({"status": "accepting"}))
        }
        Some("commit") if owns_lease && !drain.stopping && drain.active == 0 => {
            drain.stopping = true;
            Response::json(202, &json!({"status": "stopping"})).closing()
        }
        Some("wait" | "cancel" | "commit") => conflict(),
        _ => GatewayError::invalid_request("Invalid desktop port switch action").response(),
    }
}

fn options_response(state: &AppState, headers: &Headers) -> Response {
    let mut response = Response::new(204, Vec::<u8>::new());
    if let Some(origin) = cors_allow_origin(state, headers) {
        response = response.with_header("Access-Control-Allow-Origin", origin);
    }
    response
        .with_header("Access-Control-Allow-Methods", "GET, POST, OPTIONS")
        .with_header(
            "Access-Control-Allow-Headers",
            "Content-Type, Authorization, X-Api-Key, Anthropic-Version, Anthropic-Beta",
        )
        .with_header("Content-Length", "0")
}

fn origin_allowed(state: &AppState, request: &Request) -> Result<(), GatewayError> {
    let Some(origin) = request.headers.get("Origin") else {
        return Ok(());
    };
    if state.config.allowed_origins.contains(origin) {
        Ok(())
    } else {
        Err(GatewayError::origin_denied())
    }
}

fn cors_allow_origin(state: &AppState, headers: &Headers) -> Option<String> {
    headers
        .get("Origin")
        .filter(|origin| state.config.allowed_origins.contains(*origin))
        .map(str::to_string)
}

fn local_key_allowed(state: &AppState, request: &Request) -> Result<(), GatewayError> {
    if state.login.as_ref().is_some_and(|login|login.signed_out()) {
        return Err(GatewayError::new(401,"请先登录 UM","um_login_required"));
    }
    if !state.require_local_api_key {
        return Ok(());
    }
    let authorization = request.headers.get("Authorization").unwrap_or_default();
    let mut supplied = if authorization.to_ascii_lowercase().starts_with("bearer ") {
        authorization[7..].trim()
    } else {
        ""
    };
    if supplied.is_empty() {
        supplied = request.headers.get("X-Api-Key").unwrap_or_default().trim();
    }
    if state.local_api_key.is_empty()
        || !constant_time_eq(supplied.as_bytes(), state.local_api_key.as_bytes())
    {
        return Err(GatewayError::local_auth_error());
    }
    Ok(())
}

pub(crate) fn control_allowed(state: &AppState, request: &Request) -> Result<(), GatewayError> {
    if !is_local_control_request(
        request.peer_ip,
        request.headers.get("Host").unwrap_or_default(),
        request.headers.get("Origin"),
    ) {
        return Err(GatewayError::control_denied_endpoint());
    }
    let expected = state.control_token.as_deref().unwrap_or_default();
    let supplied = request.headers.get("X-Admin-Control").unwrap_or_default();
    if expected.is_empty() || !constant_time_eq(supplied.as_bytes(), expected.as_bytes()) {
        return Err(GatewayError::control_denied_token());
    }
    Ok(())
}

/// Python `is_local_control_request`: loopback peer, no Origin, loopback Host.
pub fn is_local_control_request(peer_ip: IpAddr, host: &str, origin: Option<&str>) -> bool {
    if !peer_ip.is_loopback() {
        return false;
    }
    if origin.is_some() {
        return false;
    }
    let host = host.trim();
    let hostname = if let Some(rest) = host.strip_prefix('[') {
        rest.split(']').next().unwrap_or_default()
    } else {
        host.split(':').next().unwrap_or_default()
    };
    matches!(
        hostname.to_ascii_lowercase().as_str(),
        "127.0.0.1" | "localhost" | "::1"
    )
}

/// A bounded query that does not match the SDK shape.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InvalidQuery;

/// Accept only Harness's bounded catalog query.
pub fn model_catalog_limit(raw_target: &str) -> Result<Option<u32>, InvalidQuery> {
    if raw_target == "/v1/models" {
        return Ok(None);
    }
    let Some(query) = raw_target.strip_prefix("/v1/models?") else {
        return Err(InvalidQuery);
    };
    if query.is_empty() {
        return Err(InvalidQuery);
    }
    let mut limit = None;
    let mut seen = std::collections::BTreeSet::new();
    for part in query.split('&') {
        let (name, value) = part.split_once('=').ok_or(InvalidQuery)?;
        if name.is_empty() || !seen.insert(name) {
            return Err(InvalidQuery);
        }
        if name == "beta" && value == "true" {
            continue;
        }
        if name != "limit" {
            return Err(InvalidQuery);
        }
        if !value.is_ascii() || !value.chars().all(|character| character.is_ascii_digit()) {
            return Err(InvalidQuery);
        }
        if !(1..=4).contains(&value.len()) {
            return Err(InvalidQuery);
        }
        let parsed = value.parse::<u32>().map_err(|_| InvalidQuery)?;
        if !(1..=1000).contains(&parsed) || parsed.to_string() != value {
            return Err(InvalidQuery);
        }
        limit = Some(parsed);
    }
    Ok(limit)
}

/// Accept the SDK's beta query on Messages, never an arbitrary one.
pub fn messages_query(raw_target: &str) -> Result<(), InvalidQuery> {
    if raw_target == "/v1/messages" || raw_target == "/v1/messages?beta=true" {
        Ok(())
    } else {
        Err(InvalidQuery)
    }
}

/// Shape-only admission for one shared Chat Completions body.
pub fn valid_chat_request(body: &serde_json::Map<String, Value>) -> bool {
    let allowed = [
        "model",
        "messages",
        "stream",
        "stream_options",
        "temperature",
        "top_p",
        "max_tokens",
        "max_completion_tokens",
        "stop",
        "seed",
        "presence_penalty",
        "frequency_penalty",
        "tools",
        "tool_choice",
        "parallel_tool_calls",
        "response_format",
        "reasoning_effort",
        "store",
    ];
    if body.keys().any(|key| !allowed.contains(&key.as_str())) {
        return false;
    }
    if !body
        .get("model")
        .and_then(Value::as_str)
        .is_some_and(|value| !value.is_empty())
    {
        return false;
    }
    if !body
        .get("messages")
        .and_then(Value::as_array)
        .is_some_and(|value| !value.is_empty())
    {
        return false;
    }
    if !matches!(body.get("stream"), None | Some(Value::Bool(_))) {
        return false;
    }
    !body.contains_key("store") || body.get("store") == Some(&Value::Bool(false))
}

/// Test seam: the body policy used for a route group.
pub fn body_policy_for(state: &AppState, share: bool) -> BodyPolicy {
    if share {
        BodyPolicy::Share {
            max_request_bytes: state.config.share_max_request_bytes,
        }
    } else {
        BodyPolicy::Share {
            max_request_bytes: state.config.max_request_bytes,
        }
    }
}

/// Test seam: the parsed body state of one request.
pub fn body_bytes(request: &Request) -> Option<&[u8]> {
    match &request.body {
        BodyRead::Complete(bytes) => Some(bytes),
        _ => None,
    }
}

/// Test seam: the share-config auth mode.
pub fn auth_mode(config: &GatewayConfig) -> AuthMode {
    config.auth_mode
}

#[cfg(test)]
mod tests {
    #[test]
    fn fresh_login_replaces_only_older_missing_credential_probe() {
        let mut health = json!({"state":"unknown","reason":"no_local_credential","checked_epoch":10});
        let mut status = json!({"state":"valid","evidence":{"verdict":"valid","checked_epoch":9,"upstream_status":200}});
        reconcile_login_reachability(&mut health, &status);
        assert_eq!(health["state"], "unknown");
        status["evidence"]["checked_epoch"] = json!(11);
        reconcile_login_reachability(&mut health, &status);
        assert_eq!(health["state"], "ok");
        assert_eq!(health["upstream_status"], 200);
        health = json!({"state":"unreachable","reason":"timeout","checked_epoch":10});
        reconcile_login_reachability(&mut health, &status);
        assert_eq!(health["state"], "unreachable");
    }

    use super::*;
    use std::io::{Read, Write};
    use std::net::{Ipv4Addr, Shutdown};

    fn test_state_with_token(
        config: GatewayConfig,
        control_token: Option<&str>,
    ) -> Arc<AppState> {
        let proxy = Arc::new(ProxyState::new(&config).expect("proxy state"));
        let capture = config.capture_dir.as_ref().map(|path| {
            Arc::new(
                CaptureStore::new(path.clone(), config.capture_retention_hours)
                    .expect("capture store"),
            )
        });
        Arc::new(AppState {
            config: config.clone(),
            ledger: Arc::clone(&proxy.ledger),
            event_log: Arc::clone(&proxy.event_log),
            proxy,
            gate: None,
            control_token: control_token.map(str::to_string),
            local_api_key: config.local_api_key.clone(),
            require_local_api_key: false,
            reauth: Arc::new(ReauthenticationService::new(
                Arc::new(MissingLoginProvider),
                ReauthLimits::from_config(&config),
            )),
            login: None,
            watch: Arc::new(WatchStatus::new()),
            shutdown_request: Arc::new(AtomicBool::new(false)),
            capture,
            desktop_drain: None,
        })
    }

    fn test_state_with(config: GatewayConfig) -> Arc<AppState> {
        test_state_with_token(config, None)
    }

    fn test_state() -> Arc<AppState> {
        let mut config = GatewayConfig::default();
        config.upstream_base_url = "http://127.0.0.1:9".to_string();
        test_state_with(config)
    }

    fn loopback_pair() -> (TcpStream, TcpStream) {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).expect("listener");
        let addr = listener.local_addr().expect("listener address");
        let peer = thread::spawn(move || TcpStream::connect(addr).expect("client stream"));
        let (stream, _) = listener.accept().expect("gateway stream");
        (stream, peer.join().expect("client thread"))
    }

    fn request() -> Request {
        Request {
            method: "POST".to_string(),
            target: "/v1/chat/completions".to_string(),
            headers: Headers::default(),
            body: BodyRead::Complete(b"{}".to_vec()),
            peer_ip: IpAddr::V4(Ipv4Addr::LOCALHOST),
            request_id: "retry-authorization".to_string(),
        }
    }

    fn chat_request(stream: bool) -> Request {
        let mut request = request();
        request.body = BodyRead::Complete(
            serde_json::to_vec(&json!({
                "model": "fixture-model",
                "messages": [{"role": "user", "content": "hi"}],
                "stream": stream,
            }))
            .expect("chat request JSON"),
        );
        request
    }

    fn capture_state(
        capture_dir: &std::path::Path,
        owner: &str,
        configure: impl FnOnce(&mut GatewayConfig),
    ) -> (Arc<AppState>, Arc<CaptureStore>) {
        let mut config = GatewayConfig::default();
        config.upstream_base_url = "http://127.0.0.1:9".to_string();
        config.capture_dir = Some(capture_dir.to_path_buf());
        configure(&mut config);
        let state = test_state_with(config);
        let store = Arc::clone(state.capture.as_ref().expect("capture store"));
        store
            .start_at(owner, 5, crate::capture::now_ms())
            .expect("capture session");
        (state, store)
    }

    fn recovery_trial(state: &AppState) {
        let recovery = state.proxy.recovery.as_ref().expect("recovery");
        recovery.observe_failure(true);
        let generation = recovery.take_probe(Instant::now()).expect("probe");
        recovery.finish_probe(
            generation,
            crate::upstream_recovery::ProbeEvidence::Valid,
        );
    }

    fn raw_sse_upstream(body: &[u8]) -> Vec<u8> {
        let mut raw = b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream; charset=utf-8\r\n\
                      Connection: close\r\n\r\n"
            .to_vec();
        raw.extend_from_slice(body);
        raw
    }

    fn start_raw_upstream(response: Vec<u8>) -> (String, thread::JoinHandle<Vec<u8>>) {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).expect("upstream listener");
        let addr = listener.local_addr().expect("upstream address");
        let handle = thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept upstream");
            stream
                .set_read_timeout(Some(Duration::from_secs(2)))
                .expect("upstream read timeout");
            let mut request = Vec::new();
            let mut buffer = [0u8; 4096];
            let header_end = loop {
                let read = stream.read(&mut buffer).expect("read upstream request");
                assert!(read > 0, "upstream request ended before headers");
                request.extend_from_slice(&buffer[..read]);
                if let Some(position) = request
                    .windows(4)
                    .position(|window| window == b"\r\n\r\n")
                {
                    break position + 4;
                }
            };
            let head = String::from_utf8_lossy(&request[..header_end]);
            let content_length = head
                .lines()
                .find_map(|line| {
                    let (name, value) = line.split_once(':')?;
                    name.eq_ignore_ascii_case("content-length")
                        .then(|| value.trim().parse::<usize>().ok())
                        .flatten()
                })
                .unwrap_or(0);
            while request.len() < header_end + content_length {
                let read = stream.read(&mut buffer).expect("read upstream body");
                assert!(read > 0, "upstream request body ended early");
                request.extend_from_slice(&buffer[..read]);
            }
            stream
                .write_all(&response)
                .expect("write upstream response");
            stream.flush().expect("flush upstream response");
            request
        });
        (format!("http://{addr}"), handle)
    }

    fn recovery_capture_state(
        capture_dir: &std::path::Path,
        ledger: &std::path::Path,
        upstream_url: &str,
        owner: &str,
    ) -> (Arc<AppState>, Arc<CaptureStore>) {
        let mut config = GatewayConfig::default();
        config.upstream_base_url = upstream_url.to_string();
        config.upstream_token = "stub-token".to_string();
        config.role = Role::Local;
        config.run_mode = RunMode::Worker;
        config.capture_dir = Some(capture_dir.to_path_buf());
        config.usage_log = Some(ledger.to_path_buf());
        config.first_byte_timeout = Duration::from_secs(2);
        config.socket_silence_timeout = Duration::from_secs(2);
        config.request_total = Duration::from_secs(5);
        config.max_fast_retries = 0;
        config.max_slow_retries = 0;
        config.retry_delay_base = Duration::ZERO;
        let state = test_state_with(config);
        let store = Arc::clone(state.capture.as_ref().expect("capture store"));
        store
            .start_at(owner, 5, crate::capture::now_ms())
            .expect("capture session");
        recovery_trial(&state);
        (state, store)
    }

    fn stream_error_response_from_chat(
        state: &AppState,
        request: &Request,
        stream: &mut TcpStream,
        dispatch: &ModelDispatch<'_>,
    ) -> Response {
        match crate::chat::handle_chat_with_dispatch(state, request, stream, None, dispatch) {
            ChatResult::Response(response) => response,
            _ => panic!("chat stream error must return an HTTP response"),
        }
    }

    fn read_ledger_rows(path: &std::path::Path) -> Vec<Value> {
        std::fs::read_to_string(path)
            .unwrap_or_default()
            .lines()
            .filter_map(|line| serde_json::from_str::<Value>(line).ok())
            .collect()
    }

    fn assert_peer_open(peer: &mut TcpStream) {
        peer.set_nonblocking(true).expect("nonblocking peer");
        let mut buffer = [0u8; 256];
        match peer.read(&mut buffer) {
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {}
            Ok(0) => panic!("peer reached EOF before the connection closed"),
            Ok(read) => panic!(
                "unexpected peer bytes: {}",
                String::from_utf8_lossy(&buffer[..read])
            ),
            Err(error) => panic!("unexpected peer read error: {error}"),
        }
        peer.set_nonblocking(false).expect("blocking peer");
    }

    fn read_peer_eof(peer: &mut TcpStream) -> Vec<u8> {
        peer.set_read_timeout(Some(Duration::from_secs(2)))
            .expect("bound peer read timeout");
        let mut raw = Vec::new();
        peer.read_to_end(&mut raw).expect("read peer EOF");
        raw
    }

    fn capture_record(
        store: &CaptureStore,
        owner: &str,
        request_id: &str,
    ) -> crate::capture::CaptureRecord {
        store
            .read(owner, request_id, crate::capture::now_ms())
            .expect("capture record")
    }

    #[test]
    fn retry_send_authorization_checks_cancellation_before_fast_paths() {
        let state = test_state();
        let (stream, peer) = loopback_pair();
        let request = request();
        let dispatch = ModelDispatch::new(&state, &request, &stream);
        dispatch.begin_attempt();
        dispatch.begin_attempt();
        dispatch.sent.set(true);
        peer.shutdown(Shutdown::Both).expect("close client");
        drop(peer);

        assert!(matches!(
            dispatch.authorize_send(),
            Err(ChatResult::ClientDisconnected)
        ));
    }

    #[test]
    fn retry_send_authorization_allows_a_connected_client() {
        let state = test_state();
        let (stream, _peer) = loopback_pair();
        let request = request();
        let dispatch = ModelDispatch::new(&state, &request, &stream);
        dispatch.begin_attempt();
        dispatch.begin_attempt();
        dispatch.sent.set(true);
        assert!(
            !dispatch.sent_any(),
            "an attempt count or permit is not an upstream send"
        );

        assert!(matches!(dispatch.authorize_send(), Ok(true)));
    }

    #[test]
    fn client_cancellation_detects_unread_bytes_followed_by_half_close() {
        let state = test_state();
        let (stream, mut peer) = loopback_pair();
        let request = request();
        let dispatch = ModelDispatch::new(&state, &request, &stream);
        peer.write_all(b"extra request bytes")
            .expect("write unread bytes");
        peer.shutdown(Shutdown::Write).expect("half-close client");

        let deadline = Instant::now() + Duration::from_secs(1);
        while !dispatch.client_cancelled() {
            assert!(
                Instant::now() < deadline,
                "unread bytes followed by FIN must confirm cancellation"
            );
            thread::yield_now();
        }
    }

    #[test]
    fn delivery_failure_is_recorded_without_capture() {
        let state = test_state();
        let (mut stream, _peer) = loopback_pair();
        let request = request();
        let dispatch = ModelDispatch::new(&state, &request, &stream);
        assert!(dispatch.capture.is_none());
        assert!(!dispatch.delivery_failed());
        stream.shutdown(Shutdown::Write).expect("shut write half");

        let result = crate::chat::write_failed_stream_error_for_test(
            &mut stream,
            "request-id",
            || dispatch.mark_delivery_failed(),
        );
        assert!(matches!(
            result,
            ChatResult::Written {
                close: true,
                failed: true
            }
        ));
        assert_eq!(
            result.final_failure_status().as_deref(),
            Some("stream_error"),
            "transport failure must not overwrite the business failure"
        );
        assert!(dispatch.delivery_failed());

        let (write_ok, shutdown_chat_write) = dispatch.settle_written(true, true);
        assert!(!write_ok, "failed delivery must not report write_ok");
        assert!(!shutdown_chat_write, "failed delivery must not half-close chat");
        dispatch.complete(write_ok);
        assert!(dispatch.capture.is_none());
    }

    #[test]
    fn delivered_business_failure_keeps_server_settlement_and_chat_half_close() {
        let state = test_state();
        let (mut stream, mut peer) = loopback_pair();
        let request = request();
        let dispatch = ModelDispatch::new(&state, &request, &stream);
        assert!(dispatch.capture.is_none());

        let result = crate::chat::write_failed_stream_error_for_test(
            &mut stream,
            "request-id",
            || dispatch.mark_delivery_failed(),
        );
        assert!(matches!(
            result,
            ChatResult::Written {
                close: true,
                failed: true
            }
        ));
        assert_eq!(
            result.final_failure_status().as_deref(),
            Some("stream_error")
        );
        assert!(
            !dispatch.delivery_failed(),
            "delivered error frame is not a write failure"
        );

        let (write_ok, shutdown_chat_write) = dispatch.settle_written(true, true);
        assert!(write_ok, "delivered error frame keeps write_ok");
        assert!(shutdown_chat_write, "chat failure half-closes after settlement");
        dispatch.complete(write_ok);
        stream
            .shutdown(Shutdown::Write)
            .expect("half-close after settlement");
        peer.set_read_timeout(Some(Duration::from_secs(2)))
            .expect("bound peer read timeout");
        let mut raw = Vec::new();
        let mut chunk = [0u8; 1024];
        loop {
            match peer.read(&mut chunk) {
                Ok(0) => break,
                Ok(read) => raw.extend_from_slice(&chunk[..read]),
                Err(error) => panic!("read delivered error frame: {error}"),
            }
        }
        assert!(
            raw.windows(b"upstream_eof_without_done".len())
                .any(|window| window == b"upstream_eof_without_done"),
            "peer must receive the delivered business error event"
        );
    }

    #[test]
    fn written_delivery_failure_interrupts_capture_and_keeps_trial_undelivered() {
        static SEQUENCE: std::sync::atomic::AtomicUsize =
            std::sync::atomic::AtomicUsize::new(0);
        let sequence = SEQUENCE.fetch_add(1, Ordering::SeqCst);
        let capture_dir = std::env::temp_dir().join(format!(
            "um-gateway-written-settlement-{}-{sequence}",
            std::process::id()
        ));
        let mut config = GatewayConfig::default();
        config.upstream_base_url = "http://127.0.0.1:9".to_string();
        config.role = Role::Local;
        config.run_mode = RunMode::Worker;
        config.capture_dir = Some(capture_dir.clone());
        let state = test_state_with(config);
        let store = Arc::clone(state.capture.as_ref().expect("capture store"));
        let owner = "0123456789abcdef0123456789abcdef";
        store
            .start_at(owner, 5, crate::capture::now_ms())
            .expect("capture session");
        let recovery = state.proxy.recovery.as_ref().expect("recovery");
        recovery.observe_failure(true);
        let generation = recovery.take_probe(Instant::now()).expect("probe");
        recovery.finish_probe(
            generation,
            crate::upstream_recovery::ProbeEvidence::Valid,
        );

        let (mut stream, _peer) = loopback_pair();
        let mut request = request();
        request.request_id = owner.to_string();
        let dispatch = ModelDispatch::new(&state, &request, &stream);
        assert!(dispatch.capture.is_some());
        assert!(
            dispatch
                .wait(Instant::now() + Duration::from_secs(1))
                .is_ok(),
            "trial permit"
        );
        assert!(dispatch.permit.borrow().is_some());
        recovery.business_succeeded(&request.request_id);
        stream.shutdown(Shutdown::Write).expect("shut write half");

        let result = crate::chat::write_failed_stream_error_for_test(
            &mut stream,
            &request.request_id,
            || dispatch.mark_delivery_failed(),
        );
        assert!(matches!(
            result,
            ChatResult::Written {
                close: true,
                failed: true
            }
        ));
        assert!(dispatch.delivery_failed());

        let (write_ok, shutdown_chat_write) = dispatch.settle_written(true, true);
        assert!(!write_ok);
        assert!(!shutdown_chat_write);
        dispatch.complete(write_ok);
        assert!(dispatch.permit.borrow().is_none(), "permit released");
        assert!(
            !recovery.can_send(None),
            "failed delivery must not complete the recovery trial"
        );
        let record = store
            .read(owner, &request.request_id, crate::capture::now_ms())
            .expect("capture record");
        assert_eq!(record.state, "interrupted");
        assert!(record.response_truncated);
        let _ = std::fs::remove_dir_all(&capture_dir);
    }

    #[test]
    fn observed_disconnect_survives_wait_and_blocks_the_send_permit() {
        let state = test_state();
        let (stream, peer) = loopback_pair();
        let request = request();
        let dispatch = ModelDispatch::new(&state, &request, &stream);
        dispatch.begin_attempt();
        dispatch.begin_attempt();
        dispatch.first_sent.set(Some(Instant::now()));
        assert_eq!(
            dispatch.wait_retry(Duration::ZERO, Instant::now() + Duration::from_secs(1)),
            crate::retry::WaitOutcome::Elapsed
        );
        peer.shutdown(Shutdown::Both).expect("close client");
        drop(peer);

        assert!(dispatch.sent_any());
        assert_eq!(dispatch.attempts.get(), 2);
        assert!(matches!(
            dispatch.authorize_send(),
            Err(ChatResult::ClientDisconnected)
        ));
    }

    #[test]
    fn closing_chat_response_half_closes_after_settlement() {
        let state = test_state();
        let (mut stream, mut peer) = loopback_pair();
        let request = request();
        let dispatch = ModelDispatch::new(&state, &request, &stream);
        let response = GatewayError::new(502, "upstream failed", "upstream_stream_error")
            .response_for(ErrorProtocol::OpenAi);
        assert!(response.close, "fixture must require connection close");

        let (close, write_ok) = settle_route(
            &state,
            request.path(),
            &mut stream,
            &dispatch,
            RouteOutcome::Response(response),
            None,
        );
        assert!(close);
        assert!(write_ok);
        peer.set_read_timeout(Some(Duration::from_secs(2)))
            .expect("bound peer read timeout");
        let mut raw = Vec::new();
        peer.read_to_end(&mut raw)
            .expect("closing chat response must half-close the write side");
        assert!(raw
            .windows(b"HTTP/1.1 502 Bad Gateway".len())
            .any(|window| window == b"HTTP/1.1 502 Bad Gateway"));
    }

    #[test]
    fn closing_non_chat_response_does_not_half_close_chat_write() {
        let state = test_state();
        let (mut stream, mut peer) = loopback_pair();
        let request = request();
        let dispatch = ModelDispatch::new(&state, &request, &stream);
        let response = GatewayError::new(404, "not found", "unknown_path")
            .response_for(ErrorProtocol::Anthropic);
        assert!(response.close, "fixture must require connection close");

        let (close, write_ok) = settle_route(
            &state,
            "/v1/messages",
            &mut stream,
            &dispatch,
            RouteOutcome::Response(response),
            None,
        );
        assert!(close);
        assert!(write_ok);
        peer.set_nonblocking(true).expect("nonblocking peer");
        let mut raw = Vec::new();
        let mut buffer = [0u8; 2048];
        loop {
            match peer.read(&mut buffer) {
                Ok(0) => panic!("non-chat response unexpectedly half-closed the write side"),
                Ok(read) => raw.extend_from_slice(&buffer[..read]),
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => break,
                Err(error) => panic!("read non-chat response: {error}"),
            }
        }
        assert!(raw
            .windows(b"HTTP/1.1 404 Not Found".len())
            .any(|window| window == b"HTTP/1.1 404 Not Found"));
    }

    #[test]
    fn written_chat_outcome_still_half_closes_after_settlement() {
        let state = test_state();
        let (mut stream, mut peer) = loopback_pair();
        let request = request();
        let dispatch = ModelDispatch::new(&state, &request, &stream);

        let (close, write_ok) = settle_route(
            &state,
            request.path(),
            &mut stream,
            &dispatch,
            RouteOutcome::Written { close: true },
            None,
        );
        assert!(close);
        assert!(write_ok);
        peer.set_read_timeout(Some(Duration::from_secs(2)))
            .expect("bound peer read timeout");
        let mut raw = Vec::new();
        peer.read_to_end(&mut raw)
            .expect("written chat outcome must half-close the write side");
        assert!(raw.is_empty());
    }

    #[test]
    fn cancelled_trial_is_released_without_completing_recovery() {
        static SEQUENCE: std::sync::atomic::AtomicUsize =
            std::sync::atomic::AtomicUsize::new(0);
        let sequence = SEQUENCE.fetch_add(1, Ordering::SeqCst);
        let capture_dir = std::env::temp_dir().join(format!(
            "um-gateway-cancelled-settlement-{}-{sequence}",
            std::process::id()
        ));
        let mut config = GatewayConfig::default();
        config.upstream_base_url = "http://127.0.0.1:9".to_string();
        config.role = Role::Local;
        config.run_mode = RunMode::Worker;
        config.capture_dir = Some(capture_dir.clone());
        let state = test_state_with(config);
        let store = Arc::clone(state.capture.as_ref().expect("capture store"));
        let owner = "0123456789abcdef0123456789abcdef";
        store
            .start_at(owner, 5, crate::capture::now_ms())
            .expect("capture session");
        let recovery = state.proxy.recovery.as_ref().expect("recovery");
        recovery.observe_failure(true);
        let generation = recovery.take_probe(Instant::now()).expect("probe");
        recovery.finish_probe(
            generation,
            crate::upstream_recovery::ProbeEvidence::Valid,
        );

        let (mut stream, _peer) = loopback_pair();
        let mut request = request();
        request.request_id = owner.to_string();
        let dispatch = ModelDispatch::new(&state, &request, &stream);
        assert!(dispatch.capture.is_some());
        assert!(
            dispatch
                .wait(Instant::now() + Duration::from_secs(1))
                .is_ok(),
            "trial permit"
        );
        assert!(dispatch.permit.borrow().is_some());
        recovery.business_succeeded(&request.request_id);

        let (close, write_ok) = settle_route(
            &state,
            request.path(),
            &mut stream,
            &dispatch,
            RouteOutcome::ClientDisconnected,
            None,
        );
        assert!(close);
        assert!(!write_ok);
        assert!(dispatch.permit.borrow().is_none(), "permit released");
        assert!(
            !recovery.can_send(None),
            "cancelled trial must not complete recovery"
        );
        let record = store
            .read(owner, &request.request_id, crate::capture::now_ms())
            .expect("capture record");
        assert_eq!(record.state, "interrupted");
        let _ = std::fs::remove_dir_all(&capture_dir);
    }

    #[test]
    fn shutdown_while_waiting_for_recovery_returns_unwritten_chat_result() {
        static SEQUENCE: std::sync::atomic::AtomicUsize =
            std::sync::atomic::AtomicUsize::new(0);
        let sequence = SEQUENCE.fetch_add(1, Ordering::SeqCst);
        let capture_dir = std::env::temp_dir().join(format!(
            "um-gateway-unwritten-wait-{}-{sequence}",
            std::process::id()
        ));
        let owner = "0123456789abcdef0123456789abcdef";
        let (state, store) = capture_state(&capture_dir, owner, |config| {
            config.role = Role::Local;
            config.run_mode = RunMode::Worker;
        });
        recovery_trial(&state);
        let (mut stream, mut peer) = loopback_pair();
        let mut request = chat_request(true);
        request.request_id = owner.to_string();
        let dispatch = ModelDispatch::new(&state, &request, &stream);
        assert!(dispatch.capture.is_some());

        state.shutdown_request.store(true, Ordering::SeqCst);
        let result = crate::chat::handle_chat_with_dispatch(
            &state,
            &request,
            &mut stream,
            None,
            &dispatch,
        );
        assert!(matches!(
            result,
            ChatResult::Written {
                close: true,
                failed: false
            }
        ));
        assert_eq!(result.final_failure_status(), None);
        assert!(!dispatch.delivery_failed());

        let outcome = match result {
            ChatResult::Written { close, .. } => RouteOutcome::Written { close },
            _ => unreachable!("handle_chat_with_dispatch must return a written shutdown result"),
        };
        let (close, write_ok) = settle_route(
            &state,
            request.path(),
            &mut stream,
            &dispatch,
            outcome,
            None,
        );
        assert!(close, "unwritten shutdown must end the connection");
        assert!(!write_ok, "unwritten shutdown must not report a written response");
        assert_peer_open(&mut peer);
        drop(dispatch);
        drop(stream);
        assert!(
            read_peer_eof(&mut peer).is_empty(),
            "unwritten shutdown must write zero bytes"
        );

        let record = capture_record(&store, owner, &request.request_id);
        assert_eq!(record.state, "interrupted");
        assert!(record.response_truncated);
        let _ = std::fs::remove_dir_all(&capture_dir);
    }

    #[test]
    fn shutdown_before_recovery_trial_send_keeps_trial_undelivered() {
        static SEQUENCE: std::sync::atomic::AtomicUsize =
            std::sync::atomic::AtomicUsize::new(0);
        let sequence = SEQUENCE.fetch_add(1, Ordering::SeqCst);
        let capture_dir = std::env::temp_dir().join(format!(
            "um-gateway-unwritten-trial-{}-{sequence}",
            std::process::id()
        ));
        let owner = "0123456789abcdef0123456789abcdef";
        let (state, store) = capture_state(&capture_dir, owner, |config| {
            config.role = Role::Local;
            config.run_mode = RunMode::Worker;
        });
        recovery_trial(&state);
        let (mut stream, mut peer) = loopback_pair();
        let mut request = chat_request(true);
        request.request_id = owner.to_string();
        let dispatch = ModelDispatch::new(&state, &request, &stream);
        assert!(dispatch.capture.is_some());
        assert!(
            dispatch
                .wait(Instant::now() + Duration::from_secs(1))
                .is_ok(),
            "trial permit"
        );
        assert!(dispatch.permit.borrow().is_some());
        let recovery = state.proxy.recovery.as_ref().expect("recovery");
        recovery.business_succeeded(&request.request_id);
        state.shutdown_request.store(true, Ordering::SeqCst);

        let result = dispatch.authorize_send();
        assert!(matches!(
            result,
            Err(ChatResult::Written {
                close: true,
                failed: false
            })
        ));
        assert!(!dispatch.delivery_failed());

        let (close, write_ok) = settle_route(
            &state,
            request.path(),
            &mut stream,
            &dispatch,
            RouteOutcome::Written { close: true },
            None,
        );
        assert!(close);
        assert!(!write_ok, "unwritten shutdown must not complete the trial");
        assert!(dispatch.permit.borrow().is_none(), "permit released");
        assert!(
            !recovery.can_send(None),
            "unwritten shutdown must not complete recovery"
        );
        assert_peer_open(&mut peer);
        drop(dispatch);
        drop(stream);
        assert!(read_peer_eof(&mut peer).is_empty());

        let record = capture_record(&store, owner, &request.request_id);
        assert_eq!(record.state, "interrupted");
        assert!(record.response_truncated);
        let _ = std::fs::remove_dir_all(&capture_dir);
    }

    #[test]
    fn shutdown_before_desktop_send_and_retry_are_unwritten_while_non_chat_is_unchanged() {
        static SEQUENCE: std::sync::atomic::AtomicUsize =
            std::sync::atomic::AtomicUsize::new(0);
        let sequence = SEQUENCE.fetch_add(1, Ordering::SeqCst);
        let capture_dir = std::env::temp_dir().join(format!(
            "um-gateway-unwritten-desktop-{}-{sequence}",
            std::process::id()
        ));
        let owner = "0123456789abcdef0123456789abcdef";
        let (state, store) = capture_state(&capture_dir, owner, |config| {
            config.role = Role::Local;
            config.desktop_instance = true;
        });

        let (mut stream, mut peer) = loopback_pair();
        let mut first_request = chat_request(true);
        first_request.request_id = owner.to_string();
        let dispatch = ModelDispatch::new(&state, &first_request, &stream);
        assert!(dispatch.capture.is_some());
        state.shutdown_request.store(true, Ordering::SeqCst);
        assert!(matches!(
            dispatch.authorize_send(),
            Err(ChatResult::Written {
                close: true,
                failed: false
            })
        ));
        let (close, write_ok) = settle_route(
            &state,
            first_request.path(),
            &mut stream,
            &dispatch,
            RouteOutcome::Written { close: true },
            None,
        );
        assert!(close);
        assert!(!write_ok);
        assert_peer_open(&mut peer);
        drop(dispatch);
        drop(stream);
        assert!(read_peer_eof(&mut peer).is_empty());
        let record = capture_record(&store, owner, &first_request.request_id);
        assert_eq!(record.state, "interrupted");
        assert!(record.response_truncated);

        let (mut stream, mut peer) = loopback_pair();
        let mut retry_request = chat_request(true);
        retry_request.request_id = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb".to_string();
        let dispatch = ModelDispatch::new(&state, &retry_request, &stream);
        dispatch.begin_attempt();
        dispatch.begin_attempt();
        assert!(matches!(
            dispatch.authorize_send(),
            Err(ChatResult::Written {
                close: true,
                failed: false
            })
        ));
        let (close, write_ok) = settle_route(
            &state,
            retry_request.path(),
            &mut stream,
            &dispatch,
            RouteOutcome::Written { close: true },
            None,
        );
        assert!(close);
        assert!(!write_ok);
        assert_peer_open(&mut peer);
        drop(dispatch);
        drop(stream);
        assert!(read_peer_eof(&mut peer).is_empty());
        let record = capture_record(&store, owner, &retry_request.request_id);
        assert_eq!(record.state, "interrupted");
        assert!(record.response_truncated);

        let (mut stream, mut peer) = loopback_pair();
        let mut non_chat = request();
        non_chat.target = "/v1/messages".to_string();
        non_chat.request_id = "cccccccccccccccccccccccccccccccc".to_string();
        let dispatch = ModelDispatch::new(&state, &non_chat, &stream);
        assert!(dispatch.capture.is_some());
        assert!(matches!(
            dispatch.authorize_send(),
            Err(ChatResult::Written {
                close: true,
                failed: false
            })
        ));
        let (close, write_ok) = settle_route(
            &state,
            non_chat.path(),
            &mut stream,
            &dispatch,
            RouteOutcome::Written { close: true },
            None,
        );
        assert!(close);
        assert!(
            write_ok,
            "non-chat written outcome must keep its existing settlement"
        );
        assert_peer_open(&mut peer);
        drop(dispatch);
        drop(stream);
        assert!(read_peer_eof(&mut peer).is_empty());
        let record = capture_record(&store, owner, &non_chat.request_id);
        assert_eq!(record.state, "complete");
        let _ = std::fs::remove_dir_all(&capture_dir);
    }

    #[test]
    fn shutdown_before_non_desktop_chat_first_send_is_unwritten_while_non_chat_is_unchanged() {
        let state = test_state();
        assert!(!state.config.desktop_instance);
        assert!(state.proxy.recovery.is_none());
        let (mut stream, mut peer) = loopback_pair();
        let chat = chat_request(true);
        let dispatch = ModelDispatch::new(&state, &chat, &stream);
        assert!(dispatch.trace.is_none());
        state.shutdown_request.store(true, Ordering::SeqCst);

        assert!(matches!(
            dispatch.authorize_send(),
            Err(ChatResult::Written {
                close: true,
                failed: false
            })
        ));
        let (close, write_ok) = settle_route(
            &state,
            chat.path(),
            &mut stream,
            &dispatch,
            RouteOutcome::Written { close: true },
            None,
        );
        assert!(close);
        assert!(!write_ok, "unwritten Chat shutdown must not count as written");
        assert_peer_open(&mut peer);
        drop(dispatch);
        drop(stream);
        assert!(read_peer_eof(&mut peer).is_empty());

        let (stream, _peer) = loopback_pair();
        let mut non_chat = request();
        non_chat.target = "/v1/messages".to_string();
        let dispatch = ModelDispatch::new(&state, &non_chat, &stream);
        assert!(
            matches!(dispatch.authorize_send(), Ok(true)),
            "non-chat first send must keep its existing behavior"
        );
    }

    #[test]
    fn wait_retry_observes_shutdown_without_client_and_at_deadline() {
        let state = test_state();
        let (stream, _peer) = loopback_pair();
        let mut chat = request();
        chat.method = "GET".to_string();
        let dispatch = ModelDispatch::new(&state, &chat, &stream);
        assert!(dispatch.client.is_none());
        state.shutdown_request.store(true, Ordering::SeqCst);

        let started = Instant::now();
        assert_eq!(
            dispatch.wait_retry(
                Duration::from_secs(1),
                Instant::now() + Duration::from_secs(2)
            ),
            crate::retry::WaitOutcome::Shutdown
        );
        assert!(started.elapsed() < Duration::from_millis(500));
        assert_eq!(
            dispatch.wait_retry(
                Duration::ZERO,
                Instant::now() - Duration::from_millis(1)
            ),
            crate::retry::WaitOutcome::Shutdown
        );
        assert!(dispatch.chat_shutdown_unwritten.get());

        for path in ["/v1/messages", "/v1/responses", "/v1/embeddings"] {
            let mut non_chat = request();
            non_chat.target = path.to_string();
            let dispatch = ModelDispatch::new(&state, &non_chat, &stream);
            assert_eq!(
                dispatch.wait_retry(
                    Duration::ZERO,
                    Instant::now() - Duration::from_millis(1)
                ),
                crate::retry::WaitOutcome::Deadline,
                "{path} must keep its deadline terminal state"
            );
            assert!(
                !dispatch.chat_shutdown_unwritten.get(),
                "{path} must not be marked as an unwritten Chat shutdown"
            );
        }
    }

    #[test]
    fn delivered_error_frame_still_completes_written_settlement_and_trial() {
        static SEQUENCE: std::sync::atomic::AtomicUsize =
            std::sync::atomic::AtomicUsize::new(0);
        let sequence = SEQUENCE.fetch_add(1, Ordering::SeqCst);
        let capture_dir = std::env::temp_dir().join(format!(
            "um-gateway-delivered-error-{}-{sequence}",
            std::process::id()
        ));
        let owner = "0123456789abcdef0123456789abcdef";
        let (state, store) = capture_state(&capture_dir, owner, |config| {
            config.role = Role::Local;
            config.run_mode = RunMode::Worker;
        });
        recovery_trial(&state);
        let (mut stream, mut peer) = loopback_pair();
        let mut request = chat_request(true);
        request.request_id = owner.to_string();
        let dispatch = ModelDispatch::new(&state, &request, &stream);
        assert!(dispatch.capture.is_some());
        assert!(
            dispatch
                .wait(Instant::now() + Duration::from_secs(1))
                .is_ok(),
            "trial permit"
        );
        let recovery = state.proxy.recovery.as_ref().expect("recovery");
        recovery.business_succeeded(&request.request_id);

        let result = crate::chat::write_failed_stream_error_for_test(
            &mut stream,
            &request.request_id,
            || dispatch.mark_delivery_failed(),
        );
        assert!(matches!(
            result,
            ChatResult::Written {
                close: true,
                failed: true
            }
        ));
        assert!(
            !dispatch.delivery_failed(),
            "a delivered error frame is a write success"
        );

        let (close, write_ok) = settle_route(
            &state,
            request.path(),
            &mut stream,
            &dispatch,
            RouteOutcome::Written { close: true },
            None,
        );
        assert!(close);
        assert!(
            write_ok,
            "a delivered error frame must count as written"
        );
        assert!(dispatch.permit.borrow().is_none(), "permit released");
        assert!(
            recovery.can_send(None),
            "a delivered error frame must complete the recovery trial"
        );
        let raw = read_peer_eof(&mut peer);
        assert!(raw
            .windows(b"upstream_eof_without_done".len())
            .any(|window| window == b"upstream_eof_without_done"));
        let record = capture_record(&store, owner, &request.request_id);
        assert_eq!(record.state, "complete");
        let _ = std::fs::remove_dir_all(&capture_dir);
    }

    #[test]
    fn observed_explicit_stream_error_is_written_after_shutdown_with_trial_permit() {
        static SEQUENCE: std::sync::atomic::AtomicUsize =
            std::sync::atomic::AtomicUsize::new(0);
        let sequence = SEQUENCE.fetch_add(1, Ordering::SeqCst);
        let root = std::env::temp_dir().join(format!(
            "um-gateway-explicit-stream-error-{}-{sequence}",
            std::process::id()
        ));
        let capture_dir = root.join("capture");
        let ledger = root.join("usage.jsonl");
        let owner = "0123456789abcdef0123456789abcdef";
        let (upstream_url, upstream) = start_raw_upstream(raw_sse_upstream(
            b"data: {\"error\":{\"message\":\"upstream boom\"}}\n\n",
        ));
        let (state, store) =
            recovery_capture_state(&capture_dir, &ledger, &upstream_url, owner);
        let (mut stream, mut peer) = loopback_pair();
        let mut request = chat_request(true);
        request.request_id = owner.to_string();
        let dispatch = ModelDispatch::new(&state, &request, &stream);
        assert!(dispatch.capture.is_some());

        let response =
            stream_error_response_from_chat(&state, &request, &mut stream, &dispatch);
        assert!(
            dispatch.permit.borrow().is_some(),
            "trial permit must remain held until settle_route"
        );
        let upstream_request = upstream.join().expect("upstream thread");
        assert!(String::from_utf8_lossy(&upstream_request).contains("\"stream\":true"));

        state.shutdown_request.store(true, Ordering::SeqCst);
        let (close, write_ok) = settle_route(
            &state,
            request.path(),
            &mut stream,
            &dispatch,
            RouteOutcome::Response(response),
            None,
        );
        assert!(close);
        assert!(
            write_ok,
            "an observed explicit SSE error must survive shutdown"
        );
        assert!(dispatch.permit.borrow().is_none(), "permit released");
        let recovery = state.proxy.recovery.as_ref().expect("recovery");
        assert!(
            !recovery.can_send(None),
            "an explicit error response must not complete the recovery trial"
        );
        let record = capture_record(&store, owner, &request.request_id);
        assert_eq!(record.state, "error");
        assert_eq!(record.response_status, Some(502));
        assert!(!record.response_truncated);
        let rows = read_ledger_rows(&ledger);
        assert_eq!(rows.len(), 1, "exactly one settlement");
        assert_eq!(rows[0]["status"], json!("upstream_stream_error"));
        assert!(!rows[0].to_string().contains("cancelled"));
        drop(dispatch);
        drop(stream);
        let raw = read_peer_eof(&mut peer);
        let text = String::from_utf8_lossy(&raw);
        assert!(
            text.starts_with("HTTP/1.1 502 Bad Gateway"),
            "unexpected response: {text}"
        );
        assert!(
            text.contains("upstream_stream_error"),
            "unexpected response: {text}"
        );
        assert!(
            text.contains("upstream boom"),
            "unexpected response: {text}"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn shutdown_still_suppresses_ordinary_stream_error_with_trial_permit() {
        static SEQUENCE: std::sync::atomic::AtomicUsize =
            std::sync::atomic::AtomicUsize::new(0);
        let sequence = SEQUENCE.fetch_add(1, Ordering::SeqCst);
        let root = std::env::temp_dir().join(format!(
            "um-gateway-ordinary-stream-error-{}-{sequence}",
            std::process::id()
        ));
        let capture_dir = root.join("capture");
        let ledger = root.join("usage.jsonl");
        let owner = "0123456789abcdef0123456789abcdef";
        let (upstream_url, upstream) = start_raw_upstream(raw_sse_upstream(b""));
        let (state, store) =
            recovery_capture_state(&capture_dir, &ledger, &upstream_url, owner);
        let (mut stream, mut peer) = loopback_pair();
        let mut request = chat_request(true);
        request.request_id = owner.to_string();
        let dispatch = ModelDispatch::new(&state, &request, &stream);
        assert!(dispatch.capture.is_some());

        let response =
            stream_error_response_from_chat(&state, &request, &mut stream, &dispatch);
        assert_eq!(response.status, 502);
        assert!(
            dispatch.permit.borrow().is_some(),
            "trial permit must remain held until settle_route"
        );
        upstream.join().expect("upstream thread");

        state.shutdown_request.store(true, Ordering::SeqCst);
        let (close, write_ok) = settle_route(
            &state,
            request.path(),
            &mut stream,
            &dispatch,
            RouteOutcome::Response(response),
            None,
        );
        assert!(close);
        assert!(
            !write_ok,
            "ordinary unwritten response must not become written after shutdown"
        );
        assert!(dispatch.permit.borrow().is_none(), "permit released");
        let recovery = state.proxy.recovery.as_ref().expect("recovery");
        assert!(
            !recovery.can_send(None),
            "unwritten response must not complete the recovery trial"
        );
        let record = capture_record(&store, owner, &request.request_id);
        assert_eq!(record.state, "interrupted");
        assert!(record.response_truncated);
        let rows = read_ledger_rows(&ledger);
        assert_eq!(rows.len(), 1, "exactly one settlement");
        assert_eq!(rows[0]["status"], json!("upstream_eof_without_done"));
        drop(dispatch);
        drop(stream);
        let raw = read_peer_eof(&mut peer);
        assert!(
            raw.is_empty(),
            "ordinary unwritten response must still close with zero bytes"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn client_disconnect_still_blocks_observed_stream_error_with_trial_permit() {
        static SEQUENCE: std::sync::atomic::AtomicUsize =
            std::sync::atomic::AtomicUsize::new(0);
        let sequence = SEQUENCE.fetch_add(1, Ordering::SeqCst);
        let root = std::env::temp_dir().join(format!(
            "um-gateway-disconnected-stream-error-{}-{sequence}",
            std::process::id()
        ));
        let capture_dir = root.join("capture");
        let ledger = root.join("usage.jsonl");
        let owner = "0123456789abcdef0123456789abcdef";
        let (upstream_url, upstream) = start_raw_upstream(raw_sse_upstream(
            b"data: {\"error\":{\"message\":\"upstream boom\"}}\n\n",
        ));
        let (state, store) =
            recovery_capture_state(&capture_dir, &ledger, &upstream_url, owner);
        let (mut stream, mut peer) = loopback_pair();
        let mut request = chat_request(true);
        request.request_id = owner.to_string();
        let dispatch = ModelDispatch::new(&state, &request, &stream);
        assert!(dispatch.capture.is_some());

        let response =
            stream_error_response_from_chat(&state, &request, &mut stream, &dispatch);
        assert!(
            dispatch.permit.borrow().is_some(),
            "trial permit must remain held until settle_route"
        );
        upstream.join().expect("upstream thread");

        state.shutdown_request.store(true, Ordering::SeqCst);
        peer.shutdown(Shutdown::Write).expect("half-close client");
        let deadline = Instant::now() + Duration::from_secs(1);
        while !dispatch.client_cancelled() {
            assert!(
                Instant::now() < deadline,
                "client half-close was not observed"
            );
            thread::yield_now();
        }
        let (close, write_ok) = settle_route(
            &state,
            request.path(),
            &mut stream,
            &dispatch,
            RouteOutcome::Response(response),
            None,
        );
        assert!(close);
        assert!(
            !write_ok,
            "real client disconnect must still block response write"
        );
        assert!(dispatch.permit.borrow().is_none(), "permit released");
        let recovery = state.proxy.recovery.as_ref().expect("recovery");
        assert!(
            !recovery.can_send(None),
            "disconnected response must not complete the recovery trial"
        );
        let record = capture_record(&store, owner, &request.request_id);
        assert_eq!(record.state, "interrupted");
        assert!(record.response_truncated);
        drop(dispatch);
        drop(stream);
        let raw = read_peer_eof(&mut peer);
        assert!(
            raw.is_empty(),
            "disconnected client must receive zero bytes"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    fn desktop_health_response(
        peer_ip: IpAddr,
        host: &str,
        origin: Option<&str>,
        challenge: &str,
        role: Role,
        desktop_instance: bool,
        control_token: Option<&str>,
    ) -> Response {
        let mut config = GatewayConfig::default();
        config.upstream_base_url = "http://127.0.0.1:9".to_string();
        config.role = role;
        config.desktop_instance = desktop_instance;
        let state = test_state_with_token(config, control_token);
        let mut headers = Headers::default();
        headers.push("Host", host);
        if let Some(origin) = origin {
            headers.push("Origin", origin);
        }
        headers.push(crate::desktop_identity::CHALLENGE_HEADER, challenge);
        let request = Request {
            method: "GET".to_string(),
            target: "/health".to_string(),
            headers,
            body: BodyRead::Complete(Vec::new()),
            peer_ip,
            request_id: "desktop-health-proof".to_string(),
        };
        handle_get(&state, &request)
    }

    #[test]
    fn desktop_health_proof_requires_loopback_local_desktop_and_token() {
        let challenge = "a".repeat(64);
        let token = "synthetic-control-token";
        let proof_header = crate::desktop_identity::PROOF_HEADER;
        let expected = crate::desktop_identity::answer(token, &challenge).expect("proof");

        let response = desktop_health_response(
            IpAddr::V4(Ipv4Addr::LOCALHOST),
            "127.0.0.1:7999",
            None,
            &challenge,
            Role::Local,
            true,
            Some(token),
        );
        assert_eq!(response.header(proof_header), Some(expected.as_str()));
        assert_eq!(
            desktop_health_response(
                IpAddr::V4(Ipv4Addr::new(192, 0, 2, 10)),
                "127.0.0.1:7999",
                None,
                &challenge,
                Role::Local,
                true,
                Some(token),
            )
            .header(proof_header),
            None
        );
        assert_eq!(
            desktop_health_response(
                IpAddr::V4(Ipv4Addr::LOCALHOST),
                "127.0.0.1:7999",
                None,
                &challenge,
                Role::Cloud,
                true,
                Some(token),
            )
            .header(proof_header),
            None
        );
        assert_eq!(
            desktop_health_response(
                IpAddr::V4(Ipv4Addr::LOCALHOST),
                "127.0.0.1:7999",
                None,
                &challenge,
                Role::Local,
                false,
                Some(token),
            )
            .header(proof_header),
            None
        );
        assert_eq!(
            desktop_health_response(
                IpAddr::V4(Ipv4Addr::LOCALHOST),
                "127.0.0.1:7999",
                None,
                &challenge,
                Role::Local,
                true,
                None,
            )
            .header(proof_header),
            None
        );
        assert_eq!(
            desktop_health_response(
                IpAddr::V4(Ipv4Addr::LOCALHOST),
                "example.com",
                None,
                &challenge,
                Role::Local,
                true,
                Some(token),
            )
            .header(proof_header),
            None
        );
        assert_eq!(
            desktop_health_response(
                IpAddr::V4(Ipv4Addr::LOCALHOST),
                "127.0.0.1:7999",
                Some("https://allowed.example"),
                &challenge,
                Role::Local,
                true,
                Some(token),
            )
            .header(proof_header),
            None
        );
        assert_eq!(
            desktop_health_response(
                IpAddr::V4(Ipv4Addr::LOCALHOST),
                "localhost:7999",
                None,
                &challenge,
                Role::Local,
                true,
                Some(token),
            )
            .header(proof_header),
            Some(expected.as_str())
        );
    }
}
