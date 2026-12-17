//! Window-level tests for the settings page (#175).
//!
//! The page is mounted on a real GPUI window. The auth, access-info, port-switch,
//! port-probe and startup-launch edges are fakes, so the tests never start a
//! gateway, bind a production port or write the user's Run key. The ledger and
//! config files live under a temp directory.

mod common;
#[path = "common/retention_panel.rs"]
mod retention_panel;

use std::collections::HashSet;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use common::TempDir;
use gpui_kit::base::Root;
use gpui_kit::component::Theme;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{
    px, size, AnyWindowHandle, AppContext, Context, Entity, InputEvent, Modifiers, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, TestAppContext, VisualTestContext, Window,
};
use serde_json::{json, Value};

use um_desktop::access_info::AccessInfoReader;
use um_desktop::account::{
    self, AuthAdmin, AuthRead, AuthState, AuthStatus, Credentials, LoadOutcome, VerifyReport,
    VerifyVerdict,
};
use um_desktop::app::components::access_modal::{ConnectivityProbe, ProbeReport};
use um_desktop::app::pages::settings::{
    progress_message, switch_message, GatewayPublication, PortSwitchBackend, PortSwitchCompletion,
    SettingsPage, SettingsSources,
};
use um_desktop::app::services::Services;
use um_desktop::app::theme;
use um_desktop::config::{
    self, load_from as load_config, AccentMode, AutoRefresh, DesktopConfig,
    LoadOutcome as ConfigLoadOutcome, Settings, SidebarMode, ThemeMode, TimeRange,
};
use um_desktop::gateway::{
    ChildProcess, ControlToken, DrainAction, GatewayHttp, GatewayProgram, GatewayState,
    GatewayStatus, GatewaySupervisor, InstancePaths, PortSwitch, PortSwitchProgress, ProcessExit,
    ProcessLauncher, Sleeper,
};
use um_desktop::launch_at_login::LoginLaunch;
use um_desktop::overview::Tone;
use um_desktop::port_audit::{audit_rows, PortProbe, PortState};
use um_desktop::usage::Range;

const ACCOUNT: &str = "someone@um.edu.mo";
const PASSWORD: &str = "secret";

struct FakeAuth {
    status: Mutex<Result<AuthStatus, String>>,
    verify: Mutex<Result<VerifyReport, String>>,
    services: Option<Arc<Services>>,
    read_calls: AtomicUsize,
    visible_calls: AtomicUsize,
    verify_calls: AtomicUsize,
}

impl FakeAuth {
    fn new(status: Result<AuthStatus, String>, verify: Result<VerifyReport, String>) -> Self {
        Self {
            status: Mutex::new(status),
            verify: Mutex::new(verify),
            services: None,
            read_calls: AtomicUsize::new(0),
            visible_calls: AtomicUsize::new(0),
            verify_calls: AtomicUsize::new(0),
        }
    }

    fn checking_locks(mut self, services: Arc<Services>) -> Self {
        self.services = Some(services);
        self
    }

    fn set_status(&self, status: Result<AuthStatus, String>) {
        *self.status.lock().unwrap() = status;
    }
}

impl AuthAdmin for FakeAuth {
    fn read_status(&self, _base_url: &str, _token: &ControlToken) -> Result<AuthStatus, String> {
        if let Some(services) = &self.services {
            assert!(
                services.gateway.try_lock().is_ok(),
                "读取认证状态时不得持有网关状态锁"
            );
            assert!(
                services.supervisor.try_lock().is_ok(),
                "读取认证状态时不得持有网关监督锁"
            );
        }
        self.read_calls.fetch_add(1, Ordering::SeqCst);
        self.status.lock().unwrap().clone()
    }

    fn verify(&self, _base_url: &str, _token: &ControlToken) -> Result<VerifyReport, String> {
        self.verify_calls.fetch_add(1, Ordering::SeqCst);
        self.verify.lock().unwrap().clone()
    }

    fn start_visible_login(
        &self,
        _base_url: &str,
        _token: &ControlToken,
    ) -> Result<AuthStatus, String> {
        self.visible_calls.fetch_add(1, Ordering::SeqCst);
        self.status.lock().unwrap().clone()
    }
}

struct FakeAccess {
    payload: Result<Value, String>,
}

impl AccessInfoReader for FakeAccess {
    fn read_connection(&self, _base_url: &str, _token: &ControlToken) -> Result<Value, String> {
        self.payload.clone()
    }
}

struct CountingAccess {
    payload: Result<Value, String>,
    read_calls: AtomicUsize,
}

impl AccessInfoReader for CountingAccess {
    fn read_connection(&self, _base_url: &str, _token: &ControlToken) -> Result<Value, String> {
        self.read_calls.fetch_add(1, Ordering::SeqCst);
        self.payload.clone()
    }
}

struct EchoAccess;

fn echo_connection(base_url: &str, token: &ControlToken) -> Result<Value, String> {
    assert_eq!(token.expose().len(), 64, "接入信息读取必须携带控制令牌");
    let port = base_url
        .rsplit(':')
        .next()
        .and_then(|value| value.parse::<u16>().ok())
        .ok_or_else(|| format!("fixture: 无法解析端口 {base_url}"))?;
    Ok(json!({
        "base_url": format!("{base_url}/v1"),
        "port": port,
        "protocol": "openai-compatible",
        "protocol_path": "/v1",
        "hints": [],
    }))
}

impl AccessInfoReader for EchoAccess {
    fn read_connection(&self, base_url: &str, token: &ControlToken) -> Result<Value, String> {
        echo_connection(base_url, token)
    }
}

struct CountingEchoAccess {
    read_calls: AtomicUsize,
}

impl AccessInfoReader for CountingEchoAccess {
    fn read_connection(&self, base_url: &str, token: &ControlToken) -> Result<Value, String> {
        self.read_calls.fetch_add(1, Ordering::SeqCst);
        echo_connection(base_url, token)
    }
}

struct SwitchableEchoAccess {
    fail: AtomicBool,
    read_calls: AtomicUsize,
}

impl SwitchableEchoAccess {
    fn new() -> Self {
        Self {
            fail: AtomicBool::new(false),
            read_calls: AtomicUsize::new(0),
        }
    }

    fn fail(&self) {
        self.fail.store(true, Ordering::SeqCst);
    }
}

impl AccessInfoReader for SwitchableEchoAccess {
    fn read_connection(&self, base_url: &str, token: &ControlToken) -> Result<Value, String> {
        self.read_calls.fetch_add(1, Ordering::SeqCst);
        if self.fail.load(Ordering::SeqCst) {
            Err("fixture: 旧回调后的重读失败".to_string())
        } else {
            echo_connection(base_url, token)
        }
    }
}

struct FakePortProbe {
    occupied: HashSet<u16>,
}

impl PortProbe for FakePortProbe {
    fn check(&self, port: u16) -> Result<(), String> {
        if self.occupied.contains(&port) {
            Err(format!("127.0.0.1:{port} 已被占用"))
        } else {
            Ok(())
        }
    }
}

struct FakePortSwitch {
    outcome: Mutex<Option<PortSwitch>>,
    calls: AtomicUsize,
    on_switch: Mutex<Option<Box<dyn FnOnce() + Send>>>,
    services: Mutex<Option<Arc<Services>>>,
}

impl FakePortSwitch {
    fn new(outcome: PortSwitch) -> Self {
        Self {
            outcome: Mutex::new(Some(outcome)),
            calls: AtomicUsize::new(0),
            on_switch: Mutex::new(None),
            services: Mutex::new(None),
        }
    }

    fn with_services(self, services: Arc<Services>) -> Self {
        *self.services.lock().unwrap() = Some(services);
        self
    }

    fn with_on_switch(mut self, hook: impl FnOnce() + Send + 'static) -> Self {
        self.on_switch = Mutex::new(Some(Box::new(hook)));
        self
    }

    fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }
}

impl PortSwitchBackend for FakePortSwitch {
    fn switch_port(&self, port: u16, progress: &mut dyn FnMut(PortSwitchProgress)) -> PortSwitch {
        self.switch_port_observed(None, port, progress).outcome
    }

    fn switch_port_observed(
        &self,
        _source: Option<um_desktop::app::services::GatewayInstanceBinding>,
        _port: u16,
        progress: &mut dyn FnMut(PortSwitchProgress),
    ) -> PortSwitchCompletion {
        self.calls.fetch_add(1, Ordering::SeqCst);
        progress(PortSwitchProgress::Waiting { in_flight: 2 });
        progress(PortSwitchProgress::Switching);
        if let Some(hook) = self.on_switch.lock().unwrap().take() {
            hook();
        }
        let outcome = self
            .outcome
            .lock()
            .unwrap()
            .take()
            .expect("the fake port switch answers once");
        let publication = self.services.lock().unwrap().as_ref().map(|services| {
            let binding = services.gateway_instance_binding();
            GatewayPublication {
                generation: binding.generation,
                port: binding.port,
            }
        });
        PortSwitchCompletion {
            outcome,
            publication,
        }
    }
}

struct PostSwitchRestart {
    inner: Arc<dyn PortSwitchBackend>,
    services: Arc<Services>,
}

impl PortSwitchBackend for PostSwitchRestart {
    fn switch_port(&self, port: u16, progress: &mut dyn FnMut(PortSwitchProgress)) -> PortSwitch {
        let outcome = self.inner.switch_port(port, progress);
        if let PortSwitch::Switched { to, .. } = &outcome {
            self.services
                .publish_gateway_status(running_status(&self.services, *to));
        }
        outcome
    }

    fn switch_port_observed(
        &self,
        source: Option<um_desktop::app::services::GatewayInstanceBinding>,
        port: u16,
        progress: &mut dyn FnMut(PortSwitchProgress),
    ) -> PortSwitchCompletion {
        let completion = self.inner.switch_port_observed(source, port, progress);
        if let PortSwitch::Switched { to, .. } = &completion.outcome {
            self.services
                .publish_gateway_status(running_status(&self.services, *to));
        }
        completion
    }
}

struct FakeLoginLaunch {
    enabled: Mutex<bool>,
    set_calls: Mutex<Vec<(bool, PathBuf)>>,
}

impl FakeLoginLaunch {
    fn new(enabled: bool) -> Self {
        Self {
            enabled: Mutex::new(enabled),
            set_calls: Mutex::new(Vec::new()),
        }
    }

    fn enabled(&self) -> bool {
        *self.enabled.lock().unwrap()
    }

    fn set_calls(&self) -> Vec<(bool, PathBuf)> {
        self.set_calls.lock().unwrap().clone()
    }
}

impl LoginLaunch for FakeLoginLaunch {
    fn is_enabled(&self) -> Result<bool, String> {
        Ok(*self.enabled.lock().unwrap())
    }

    fn set(&self, enabled: bool, exe: &Path) -> Result<(), String> {
        *self.enabled.lock().unwrap() = enabled;
        self.set_calls
            .lock()
            .unwrap()
            .push((enabled, exe.to_path_buf()));
        Ok(())
    }
}

struct FakeConnectivity;

impl ConnectivityProbe for FakeConnectivity {
    fn check(&self, _base_url: &str) -> Result<ProbeReport, String> {
        Ok(ProbeReport {
            ok: true,
            status: Some(200),
            elapsed_ms: 1,
            detail: "fixture".to_string(),
        })
    }
}

fn auth_status(reason: &str, phase: Option<&str>) -> AuthStatus {
    AuthStatus {
        round: None,
        state: if reason == "duo_prompt_waiting" {
            AuthState::LoggingIn
        } else {
            AuthState::NeedsLogin
        },
        label: "需要登录".to_string(),
        error: None,
        manual_reason: Some(reason.to_string()),
        phase: phase.map(str::to_string),
        detail: None,
    }
}

fn plain_status() -> AuthStatus {
    AuthStatus {
        round: None,
        state: AuthState::NeedsLogin,
        label: "需要登录".to_string(),
        error: None,
        manual_reason: None,
        phase: None,
        detail: None,
    }
}

fn valid_status() -> AuthStatus {
    AuthStatus {
        round: None,
        state: AuthState::Valid,
        label: "认证有效".to_string(),
        error: None,
        manual_reason: None,
        phase: None,
        detail: None,
    }
}

fn valid_report() -> VerifyReport {
    VerifyReport {
        verdict: VerifyVerdict::Valid,
        reason: None,
        upstream_status: Some(200),
        checked_epoch: 1_700_000_000,
        note: None,
    }
}

fn sources(
    auth: Arc<dyn AuthAdmin>,
    access: Arc<dyn AccessInfoReader>,
    port_switch: Arc<dyn PortSwitchBackend>,
    port_probe: Arc<dyn PortProbe>,
    login: Arc<dyn LoginLaunch>,
) -> SettingsSources {
    SettingsSources {
        auth,
        access_info: access,
        port_switch,
        port_probe,
        login_launch: login,
        connectivity: Arc::new(FakeConnectivity),
    }
}

fn services(
    dir: &TempDir,
    config_path: Option<PathBuf>,
    config: DesktopConfig,
    credentials: LoadOutcome,
) -> Arc<Services> {
    let paths = InstancePaths::under(dir.path());
    let status = GatewayStatus {
        state: GatewayState::Stopped,
        port: config.model_api_port,
        base_url: paths.base_url(config.model_api_port),
        supervision_log: paths.supervision_log.clone(),
    };
    Arc::new(Services::new(
        paths,
        config_path,
        config,
        credentials,
        Arc::new(Mutex::new(status)),
        Arc::new(Mutex::new(None)),
    ))
}

fn running_status(services: &Services, port: u16) -> GatewayStatus {
    GatewayStatus {
        state: GatewayState::Running {
            ownership: um_desktop::gateway::Ownership::Managed,
        },
        port,
        base_url: services.paths.base_url(port),
        supervision_log: services.paths.supervision_log.clone(),
    }
}

fn write_credentials(dir: &TempDir, account: &str, password: &str) {
    account::save_to(
        &account::credentials_path(dir.path()),
        &Credentials {
            account: account.to_string(),
            password: password.to_string(),
        },
    )
    .expect("write fixture credentials");
}

fn write_control_token(dir: &TempDir) {
    let path = dir.path().join("instance").join("admin-control-token");
    std::fs::create_dir_all(path.parent().unwrap()).expect("create instance dir");
    std::fs::write(path, format!("{}\n", "a".repeat(64))).expect("write token");
}

fn port_of(base_url: &str) -> u16 {
    base_url
        .rsplit(':')
        .next()
        .and_then(|value| value.trim_end_matches('/').parse().ok())
        .unwrap_or(0)
}

#[derive(Default)]
struct FakeChildState {
    exit: Option<ProcessExit>,
}

struct FakeChildProcess {
    state: Arc<Mutex<FakeChildState>>,
}

impl ChildProcess for FakeChildProcess {
    fn id(&self) -> u32 {
        1
    }

    fn try_wait(&mut self) -> Result<Option<ProcessExit>, String> {
        Ok(self.state.lock().unwrap().exit)
    }

    fn kill(&mut self) -> Result<(), String> {
        self.state.lock().unwrap().exit = Some(ProcessExit { code: Some(-1) });
        Ok(())
    }
}

#[derive(Default)]
struct FakeGatewayState {
    healthy_ports: Mutex<HashSet<u16>>,
    fail_ports: Mutex<HashSet<u16>>,
    sabotage_on_health: Mutex<Option<PathBuf>>,
    sabotage_observed: Mutex<Option<(u16, String)>>,
    shutdown_calls: Mutex<Vec<u16>>,
    children: Mutex<Vec<Arc<Mutex<FakeChildState>>>>,
    spawns: Mutex<Vec<(u16, Vec<(String, String)>)>>,
}

impl FakeGatewayState {
    fn fail_port(&self, port: u16) {
        self.fail_ports.lock().unwrap().insert(port);
    }

    fn sabotage_config_when_health_checks(&self, path: PathBuf) {
        *self.sabotage_on_health.lock().unwrap() = Some(path);
    }
}

struct FakeGatewayHttp {
    state: Arc<FakeGatewayState>,
}

impl GatewayHttp for FakeGatewayHttp {
    fn health(&self, base_url: &str) -> Result<(), String> {
        let port = port_of(base_url);
        if self.state.fail_ports.lock().unwrap().contains(&port) {
            if let Some(path) = self.state.sabotage_on_health.lock().unwrap().take() {
                let persisted: Value =
                    serde_json::from_slice(&std::fs::read(&path).expect("read persisted config"))
                        .expect("persisted config JSON");
                *self.state.sabotage_observed.lock().unwrap() = Some((
                    persisted["model_api_port"].as_u64().unwrap_or_default() as u16,
                    persisted["theme"].as_str().unwrap_or_default().to_string(),
                ));
                std::fs::remove_file(&path).expect("remove persisted config");
                std::fs::create_dir(&path).expect("replace persisted config with directory");
            }
            return Err(format!("127.0.0.1:{port}: fixture start failure"));
        }
        if self.state.healthy_ports.lock().unwrap().contains(&port) {
            Ok(())
        } else {
            Err(format!("127.0.0.1:{port}: fixture stopped"))
        }
    }

    fn shutdown(&self, base_url: &str, token: &ControlToken) -> Result<(), String> {
        assert_eq!(token.expose().len(), 64);
        let port = port_of(base_url);
        self.state.shutdown_calls.lock().unwrap().push(port);
        self.state.healthy_ports.lock().unwrap().remove(&port);
        for child in self.state.children.lock().unwrap().iter() {
            child.lock().unwrap().exit = Some(ProcessExit { code: Some(0) });
        }
        Ok(())
    }

    fn port_switch_drain(
        &self,
        base_url: &str,
        token: &ControlToken,
        lease: &str,
        action: DrainAction,
    ) -> Result<usize, String> {
        assert_eq!(lease.len(), 32);
        match action {
            DrainAction::Commit => self.shutdown(base_url, token).map(|()| 0),
            DrainAction::Wait | DrainAction::Cancel => Ok(0),
        }
    }

    fn listener_down(&self, base_url: &str) -> bool {
        !self
            .state
            .healthy_ports
            .lock()
            .unwrap()
            .contains(&port_of(base_url))
    }
}

struct FakeGatewayLauncher {
    state: Arc<FakeGatewayState>,
}

impl ProcessLauncher for FakeGatewayLauncher {
    fn spawn(
        &self,
        _program: &GatewayProgram,
        args: &[OsString],
        envs: &[(OsString, OsString)],
        _stderr_log: &Path,
    ) -> Result<Box<dyn ChildProcess>, String> {
        let rendered: Vec<String> = args
            .iter()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect();
        let port = rendered
            .windows(2)
            .find(|pair| pair[0] == "--port")
            .and_then(|pair| pair[1].parse::<u16>().ok())
            .unwrap_or(0);
        let envs: Vec<(String, String)> = envs
            .iter()
            .map(|(key, value)| {
                (
                    key.to_string_lossy().into_owned(),
                    value.to_string_lossy().into_owned(),
                )
            })
            .collect();
        self.state.spawns.lock().unwrap().push((port, envs));
        let exit = self
            .state
            .fail_ports
            .lock()
            .unwrap()
            .contains(&port)
            .then_some(ProcessExit { code: Some(1) });
        if exit.is_none() {
            self.state.healthy_ports.lock().unwrap().insert(port);
        }
        let child = Arc::new(Mutex::new(FakeChildState { exit }));
        self.state.children.lock().unwrap().push(Arc::clone(&child));
        Ok(Box::new(FakeChildProcess { state: child }))
    }
}

struct NoSleep;

impl Sleeper for NoSleep {
    fn sleep(&self, _duration: Duration) {}
}

fn supervised_services(
    dir: &TempDir,
    config: DesktopConfig,
    config_path: Option<PathBuf>,
) -> (Arc<Services>, Arc<FakeGatewayState>) {
    let paths = InstancePaths::under(dir.path());
    paths.ensure_dirs().expect("create fixture instance dirs");
    let port = config.model_api_port;
    let state = Arc::new(FakeGatewayState::default());
    let http: Arc<dyn GatewayHttp> = Arc::new(FakeGatewayHttp {
        state: Arc::clone(&state),
    });
    let mut supervisor = GatewaySupervisor::new(
        port,
        paths.clone(),
        Ok(GatewayProgram::plain("fake-gateway.exe")),
        http,
        Box::new(FakeGatewayLauncher {
            state: Arc::clone(&state),
        }),
        Box::new(NoSleep),
    );
    let status = supervisor.start_or_attach();
    assert!(matches!(status.state, GatewayState::Running { .. }));
    let services = Arc::new(Services::new(
        paths,
        config_path,
        config,
        LoadOutcome::Missing,
        Arc::new(Mutex::new(status)),
        Arc::new(Mutex::new(Some(supervisor))),
    ));
    (services, state)
}

fn open_page(
    cx: &mut TestAppContext,
    services: Arc<Services>,
    sources: SettingsSources,
) -> (VisualTestContext, Entity<SettingsPage>) {
    open_sized_page(cx, services, sources, 1060., 720.)
}

fn open_sized_page(
    cx: &mut TestAppContext,
    services: Arc<Services>,
    sources: SettingsSources,
    width: f32,
    height: f32,
) -> (VisualTestContext, Entity<SettingsPage>) {
    let mut page = None;
    let build = |window: &mut Window, cx: &mut Context<Root>| {
        let entity = cx.new(|cx| SettingsPage::new_with_sources(cx, services.clone(), sources));
        page = Some(entity.clone());
        Root::new(entity, window, cx)
    };
    let window = cx.open_window(size(px(width), px(height)), build);
    let handle: AnyWindowHandle = window.into();
    let window = VisualTestContext::from_window(handle, cx);
    let page = page.expect("the window ran its page builder");
    page.update(cx, |page, cx| page.start(cx));
    window.cx.run_until_parked();
    (window, page)
}

fn render(window: &mut VisualTestContext) {
    window.update(|window, cx| window.render_frame(cx));
}

fn click(window: &mut VisualTestContext, id: &'static str) {
    window.update(|window, cx| window.click(id, cx));
}

fn click_without_render(window: &mut VisualTestContext, id: &'static str) {
    window.update(|window, cx| {
        let position = window.find(id).bounds().center();
        let modifiers = Modifiers::default();
        window.dispatch_event(
            MouseMoveEvent {
                position,
                pressed_button: None,
                modifiers,
            }
            .to_platform_input(),
            cx,
        );
        window.dispatch_event(
            MouseDownEvent {
                button: MouseButton::Left,
                position,
                modifiers,
                click_count: 1,
                first_mouse: false,
            }
            .to_platform_input(),
            cx,
        );
        window.dispatch_event(
            MouseUpEvent {
                button: MouseButton::Left,
                position,
                modifiers,
                click_count: 1,
            }
            .to_platform_input(),
            cx,
        );
    });
}

fn visible(window: &mut VisualTestContext, id: &'static str) -> bool {
    window.update(|window, _| window.find(id).visible())
}

fn shown(window: &mut VisualTestContext, id: &'static str) -> bool {
    window.update(|window, _| window.try_find(id).is_some_and(|node| node.visible()))
}

fn label(window: &mut VisualTestContext, id: &'static str) -> Option<String> {
    window.update(|window, _| window.find(id).label().map(str::to_string))
}

fn port_status(window: &mut VisualTestContext, page: &Entity<SettingsPage>) -> String {
    window.cx.update(|cx| {
        page.read(cx)
            .port_status()
            .map(|(message, _)| message.clone())
            .unwrap_or_default()
    })
}

fn reserved_for_gateway_tests(port: u16) -> bool {
    (7996..=8003).contains(&port)
}

fn free_port() -> u16 {
    loop {
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).expect("free port");
        let port = listener.local_addr().expect("local addr").port();
        if !reserved_for_gateway_tests(port) {
            return port;
        }
    }
}

fn occupied_port() -> (u16, std::net::TcpListener) {
    loop {
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).expect("bind fixture");
        let port = listener.local_addr().expect("local addr").port();
        if !reserved_for_gateway_tests(port) {
            return (port, listener);
        }
    }
}

#[test]
fn accent_launch_and_export_choices_round_trip_through_desktop_json() {
    let dir = TempDir::new("settings-config-roundtrip");
    let path = dir.path().join("Chat2API").join("desktop.json");
    let mut config = DesktopConfig::default();

    config::apply_accent(Some(&path), &mut config, AccentMode::System).expect("accent");
    config::apply_launch_at_login(Some(&path), &mut config, true).expect("launch");
    let export_dir = dir.path().join("exports-custom");
    config::apply_export_dir(Some(&path), &mut config, Some(export_dir.clone()))
        .expect("export dir");

    let loaded = match load_config(&path) {
        ConfigLoadOutcome::Loaded(loaded) => loaded,
        other => panic!("saved settings must load, got {other:?}"),
    };
    assert_eq!(loaded.settings.accent, AccentMode::System);
    assert!(loaded.settings.launch_at_login);
    assert_eq!(loaded.settings.export_dir, Some(export_dir.clone()));
    assert_eq!(
        config::usage_export_path(&loaded, dir.path()),
        export_dir.join("usage.csv")
    );
}

#[test]
fn older_config_keeps_the_new_defaults_and_bad_values_become_warnings() {
    let (older, warnings) =
        config::parse_config_with_warnings(r#"{"version":1,"model_api_port":7999}"#)
            .expect("older config");
    assert!(warnings.is_empty(), "{warnings:?}");
    assert_eq!(older.settings.accent, AccentMode::Unified);
    assert!(!older.settings.launch_at_login);
    assert_eq!(older.settings.export_dir, None);
    assert_eq!(
        config::usage_export_path(&older, Path::new("instance")),
        Path::new("instance").join("exports").join("usage.csv")
    );

    let (invalid, warnings) = config::parse_config_with_warnings(
        r#"{
            "version":2,
            "model_api_port":7999,
            "accent":"sepia",
            "launch_at_login":"yes",
            "export_dir":42
        }"#,
    )
    .expect("invalid values are warnings");
    for field in ["accent", "launch_at_login", "export_dir"] {
        assert!(
            warnings.iter().any(|warning| warning.contains(field)),
            "{field} 非法时必须说明原因：{warnings:?}"
        );
    }
    assert_eq!(invalid.settings.accent, AccentMode::Unified);
    assert!(!invalid.settings.launch_at_login);
    assert_eq!(invalid.settings.export_dir, None);
}

#[test]
fn port_audit_marks_the_own_port_and_probes_the_others() {
    let probe = FakePortProbe {
        occupied: HashSet::from([8000, 5173]),
    };
    let rows = audit_rows(7999, &probe);
    assert_eq!(rows.len(), 10);
    let row = |port| {
        rows.iter()
            .find(|row| row.port == port)
            .expect("known port")
    };
    assert_eq!(row(7999).state, PortState::SelfInstance);
    assert_eq!(row(8000).state, PortState::Occupied);
    assert_eq!(row(8000).note, "127.0.0.1:8000 已被占用");
    assert_eq!(row(8001).state, PortState::Free);
    assert_eq!(row(5173).state, PortState::Occupied);
    assert_eq!(row(7998).label, "测试实例");
    assert_eq!(row(7999).label, "本实例默认");
}

#[test]
fn every_switch_progress_and_result_has_visible_copy() {
    assert!(progress_message(PortSwitchProgress::Waiting { in_flight: 3 }).contains("3"));
    assert!(progress_message(PortSwitchProgress::Switching).contains("切换"));
    assert!(progress_message(PortSwitchProgress::Restoring).contains("恢复"));

    assert_eq!(
        switch_message(&PortSwitch::Unchanged { port: 7999 }).1,
        Tone::Neutral
    );
    assert_eq!(
        switch_message(&PortSwitch::Switched {
            from: 7999,
            to: 8001
        })
        .1,
        Tone::Good
    );
    assert_eq!(
        switch_message(&PortSwitch::Rejected {
            from: 7999,
            to: 8001,
            reason: "occupied".into()
        })
        .1,
        Tone::Bad
    );
    assert_eq!(
        switch_message(&PortSwitch::Restored {
            from: 7999,
            to: 8001,
            reason: "start failed".into()
        })
        .1,
        Tone::Warn
    );
    assert_eq!(
        switch_message(&PortSwitch::RestoreFailed {
            from: 7999,
            to: 8001,
            reason: "start failed".into(),
            restore_error: "bind failed".into()
        })
        .1,
        Tone::Bad
    );
}

#[gpui_kit::test]
fn saved_account_clears_with_confirmation(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    cx.update(|cx| cx.set_reduce_motion(true));
    let dir = TempDir::new("settings-account-save");
    write_credentials(&dir, ACCOUNT, PASSWORD);
    let config_path = dir.path().join("desktop.json");
    let services = services(
        &dir,
        Some(config_path.clone()),
        DesktopConfig::default(),
        LoadOutcome::Missing,
    );
    let auth = Arc::new(FakeAuth::new(
        Err("fixture: 认证状态不参与本测试".into()),
        Err("fixture: 核验不参与本测试".into()),
    ));
    let launch = Arc::new(FakeLoginLaunch::new(false));
    let (mut window, page) = open_page(
        cx,
        services.clone(),
        sources(
            auth,
            Arc::new(FakeAccess {
                payload: Err("fixture: 接入信息不参与本测试".into()),
            }),
            Arc::new(FakePortSwitch::new(PortSwitch::Unchanged { port: 7999 })),
            Arc::new(FakePortProbe {
                occupied: HashSet::new(),
            }),
            launch.clone(),
        ),
    );
    render(&mut window);
    click(&mut window, "settings-nav-login");
    render(&mut window);

    let credentials_path = account::credentials_path(dir.path());
    assert_eq!(
        account::load_from(&credentials_path),
        LoadOutcome::Loaded(Credentials {
            account: ACCOUNT.to_string(),
            password: PASSWORD.to_string(),
        })
    );
    assert!(
        window.cx.update(|cx| page.read(cx).saved().clone())
            == LoadOutcome::Loaded(Credentials {
                account: ACCOUNT.to_string(),
                password: PASSWORD.to_string(),
            })
    );

    click(&mut window, "settings-account-clear");
    render(&mut window);
    assert!(
        window.update(|window, _| window.try_find("settings-account-clear-confirm").is_some()),
        "清除必须先进入二次确认"
    );
    assert!(credentials_path.exists(), "确认前不能删除凭据");
    click(&mut window, "settings-account-clear-cancel-button");
    render(&mut window);
    assert!(
        window.update(|window, _| window.try_find("settings-account-clear-confirm").is_none()),
        "取消后恢复原按钮"
    );
    assert!(credentials_path.exists());

    click(&mut window, "settings-account-clear");
    render(&mut window);
    click(&mut window, "settings-account-clear-confirm-button");
    window.cx.run_until_parked();
    render(&mut window);
    assert!(!credentials_path.exists(), "确认清除必须删除凭据");
    assert_eq!(
        window.cx.update(|cx| page.read(cx).saved().clone()),
        LoadOutcome::Missing
    );
}

#[gpui_kit::test]
fn a_corrupt_credentials_file_is_explained_without_overwriting_it(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    cx.update(|cx| cx.set_reduce_motion(true));
    let dir = TempDir::new("settings-account-corrupt");
    let credentials_path = account::credentials_path(dir.path());
    std::fs::write(&credentials_path, "{not json").expect("write corrupt credentials");
    let services = services(
        &dir,
        None,
        DesktopConfig::default(),
        LoadOutcome::Unusable("凭据不是有效 JSON".into()),
    );
    let launch = Arc::new(FakeLoginLaunch::new(false));
    let (mut window, page) = open_page(
        cx,
        services,
        sources(
            Arc::new(FakeAuth::new(
                Err("fixture: 认证状态不参与本测试".into()),
                Err("fixture: 核验不参与本测试".into()),
            )),
            Arc::new(FakeAccess {
                payload: Err("fixture: 接入信息不参与本测试".into()),
            }),
            Arc::new(FakePortSwitch::new(PortSwitch::Unchanged { port: 7999 })),
            Arc::new(FakePortProbe {
                occupied: HashSet::new(),
            }),
            launch,
        ),
    );
    render(&mut window);
    click(&mut window, "settings-nav-login");
    render(&mut window);

    let unavailable = label(&mut window, "settings-credential-unavailable").unwrap_or_default();
    assert!(unavailable.contains("凭据不可用"), "{unavailable}");
    assert!(unavailable.contains("JSON"), "{unavailable}");

    assert!(window.update(|window, _| window.try_find("settings-account-input").is_none()));
    assert!(matches!(
        window.cx.update(|cx| page.read(cx).saved().clone()),
        LoadOutcome::Unusable(_)
    ));
}

#[gpui_kit::test]
fn duo_wait_is_calm_and_has_no_manual_takeover(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    cx.update(|cx| cx.set_reduce_motion(true));
    let dir = TempDir::new("settings-duo");
    write_control_token(&dir);
    let services = services(
        &dir,
        None,
        DesktopConfig::default(),
        LoadOutcome::Loaded(Credentials {
            account: ACCOUNT.to_string(),
            password: PASSWORD.to_string(),
        }),
    );
    services.publish_gateway_status(running_status(&services, 7999));
    let (mut window, page) = open_page(
        cx,
        services,
        sources(
            Arc::new(FakeAuth::new(
                Ok(auth_status("duo_prompt_waiting", Some("awaiting_duo"))),
                Ok(valid_report()),
            )),
            Arc::new(FakeAccess {
                payload: Err("fixture: 接入信息不参与本测试".into()),
            }),
            Arc::new(FakePortSwitch::new(PortSwitch::Unchanged { port: 7999 })),
            Arc::new(FakePortProbe {
                occupied: HashSet::new(),
            }),
            Arc::new(FakeLoginLaunch::new(false)),
        ),
    );
    render(&mut window);
    click(&mut window, "settings-nav-login");
    render(&mut window);

    assert_eq!(
        label(&mut window, "settings-account-state-label").as_deref(),
        Some("正在完成 Duo 验证")
    );
    assert!(visible(&mut window, "settings-account-duo-wait"));
    assert!(
        window.update(|window, _| window.try_find("settings-account-manual").is_none()),
        "Duo 等待不是人工接管"
    );
    assert!(!window
        .cx
        .update(|cx| page.read(cx).auth().is_some_and(|read| match read {
            AuthRead::Status(status) => um_desktop::account::manual_takeover_status(status),
            AuthRead::Unavailable(_) => false,
        })));
}

#[gpui_kit::test]
fn manual_takeover_opens_the_visible_window(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    cx.update(|cx| cx.set_reduce_motion(true));
    let dir = TempDir::new("settings-takeover");
    write_credentials(&dir, ACCOUNT, PASSWORD);
    write_control_token(&dir);
    let services = services(
        &dir,
        None,
        DesktopConfig::default(),
        LoadOutcome::Loaded(Credentials {
            account: ACCOUNT.to_string(),
            password: PASSWORD.to_string(),
        }),
    );
    services.publish_gateway_status(running_status(&services, 7999));
    let auth = Arc::new(FakeAuth::new(
        Ok(auth_status("umpass_prefill_missing", None)),
        Ok(valid_report()),
    ));
    let (mut window, _page) = open_page(
        cx,
        services,
        sources(
            auth.clone(),
            Arc::new(FakeAccess {
                payload: Err("fixture: 接入信息不参与本测试".into()),
            }),
            Arc::new(FakePortSwitch::new(PortSwitch::Unchanged { port: 7999 })),
            Arc::new(FakePortProbe {
                occupied: HashSet::new(),
            }),
            Arc::new(FakeLoginLaunch::new(false)),
        ),
    );
    render(&mut window);
    click(&mut window, "settings-nav-login");
    render(&mut window);

    assert!(visible(&mut window, "settings-account-manual"));
    click(&mut window, "settings-account-manual");
    window.cx.run_until_parked();
    render(&mut window);
    assert_eq!(auth.visible_calls.load(Ordering::SeqCst), 1);
    assert!(label(&mut window, "settings-account-message")
        .unwrap_or_default()
        .contains("已打开可见登录窗口"));
    assert!(window.update(|window, _| window.try_find("settings-password-input").is_none()));
}

#[gpui_kit::test]
fn on_demand_login_verifies_before_opening_the_visible_window(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    cx.update(|cx| cx.set_reduce_motion(true));
    let dir = TempDir::new("settings-on-demand");
    write_credentials(&dir, ACCOUNT, PASSWORD);
    write_control_token(&dir);
    let services = services(
        &dir,
        None,
        DesktopConfig::default(),
        LoadOutcome::Loaded(Credentials {
            account: ACCOUNT.to_string(),
            password: PASSWORD.to_string(),
        }),
    );
    services.publish_gateway_status(running_status(&services, 7999));
    let auth = Arc::new(FakeAuth::new(Ok(plain_status()), Ok(valid_report())));
    let (mut window, _page) = open_page(
        cx,
        services,
        sources(
            auth.clone(),
            Arc::new(FakeAccess {
                payload: Err("fixture: 接入信息不参与本测试".into()),
            }),
            Arc::new(FakePortSwitch::new(PortSwitch::Unchanged { port: 7999 })),
            Arc::new(FakePortProbe {
                occupied: HashSet::new(),
            }),
            Arc::new(FakeLoginLaunch::new(false)),
        ),
    );
    render(&mut window);
    click(&mut window, "settings-nav-login");
    render(&mut window);

    assert!(visible(&mut window, "settings-account-on-demand"));
    assert!(window.update(|window, _| window.try_find("settings-account-manual").is_none()));
    click(&mut window, "settings-account-on-demand");
    window.cx.run_until_parked();
    render(&mut window);
    assert_eq!(auth.verify_calls.load(Ordering::SeqCst), 1);
    assert_eq!(auth.visible_calls.load(Ordering::SeqCst), 0);
    assert!(label(&mut window, "settings-account-message")
        .unwrap_or_default()
        .contains("核验通过"));
    assert!(window.update(|window, _| window.try_find("settings-password-input").is_none()));
}

#[gpui_kit::test]
fn on_demand_login_does_not_reuse_an_old_instance_manual_takeover(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    cx.update(|cx| cx.set_reduce_motion(true));
    let dir = TempDir::new("settings-old-manual-takeover");
    write_credentials(&dir, ACCOUNT, PASSWORD);
    write_control_token(&dir);
    let services = services(
        &dir,
        None,
        DesktopConfig::default(),
        LoadOutcome::Loaded(Credentials {
            account: ACCOUNT.to_string(),
            password: PASSWORD.to_string(),
        }),
    );
    services.publish_gateway_status(running_status(&services, 7999));
    let auth = Arc::new(FakeAuth::new(Ok(plain_status()), Ok(valid_report())));
    let (mut window, page) = open_page(
        cx,
        services.clone(),
        sources(
            auth.clone(),
            Arc::new(EchoAccess),
            Arc::new(FakePortSwitch::new(PortSwitch::Unchanged { port: 7999 })),
            Arc::new(FakePortProbe {
                occupied: HashSet::new(),
            }),
            Arc::new(FakeLoginLaunch::new(false)),
        ),
    );
    render(&mut window);
    click(&mut window, "settings-nav-login");
    render(&mut window);
    assert!(visible(&mut window, "settings-account-on-demand"));

    auth.set_status(Ok(auth_status("umpass_prefill_missing", None)));
    window
        .cx
        .update(|cx| page.update(cx, |page, cx| page.refresh_now(cx)));
    window.cx.run_until_parked();
    assert!(matches!(
        window.cx.update(|cx| page.read(cx).auth().cloned()),
        Some(AuthRead::Status(status)) if um_desktop::account::manual_takeover_status(&status)
    ));

    services.publish_gateway_status(running_status(&services, 7999));
    click_without_render(&mut window, "settings-account-on-demand");
    window.cx.run_until_parked();
    render(&mut window);

    assert_eq!(auth.verify_calls.load(Ordering::SeqCst), 1);
    assert_eq!(auth.visible_calls.load(Ordering::SeqCst), 0);
    assert!(label(&mut window, "settings-account-message")
        .unwrap_or_default()
        .contains("核验通过"));
}

#[gpui_kit::test]
fn the_model_api_address_has_a_visible_copy_button(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    cx.update(|cx| cx.set_reduce_motion(true));
    let dir = TempDir::new("settings-copy");
    let services = services(&dir, None, DesktopConfig::default(), LoadOutcome::Missing);
    let (mut window, _page) = open_page(
        cx,
        services,
        sources(
            Arc::new(FakeAuth::new(
                Err("fixture: 认证状态不参与本测试".into()),
                Err("fixture: 核验不参与本测试".into()),
            )),
            Arc::new(FakeAccess {
                payload: Err("fixture: 接入信息不参与本测试".into()),
            }),
            Arc::new(FakePortSwitch::new(PortSwitch::Unchanged { port: 7999 })),
            Arc::new(FakePortProbe {
                occupied: HashSet::new(),
            }),
            Arc::new(FakeLoginLaunch::new(false)),
        ),
    );
    render(&mut window);
    click(&mut window, "settings-nav-gateway");
    render(&mut window);

    assert_eq!(
        label(&mut window, "settings-gateway-address").as_deref(),
        Some("http://127.0.0.1:7999")
    );
    assert_eq!(
        label(&mut window, "settings-gateway-copy").as_deref(),
        Some("复制模型 API 地址")
    );
    click(&mut window, "settings-gateway-copy");
    render(&mut window);
    assert_eq!(
        label(&mut window, "settings-gateway-copy").as_deref(),
        Some("已复制")
    );
    assert_eq!(
        window.update(|_, cx| cx.read_from_clipboard().and_then(|v| v.text())),
        label(&mut window, "settings-gateway-address")
    );
    window
        .cx
        .executor()
        .advance_clock(std::time::Duration::from_millis(1600));
    window.cx.run_until_parked();
    render(&mut window);
    assert_eq!(
        label(&mut window, "settings-gateway-copy").as_deref(),
        Some("复制模型 API 地址")
    );
}

#[gpui_kit::test]
fn manual_takeover_drops_the_previous_instance_before_ui_writeback(cx: &mut TestAppContext) {
    check_account_action_after_restart(cx, true);
}

#[gpui_kit::test]
fn on_demand_login_drops_the_previous_instance_before_ui_writeback(cx: &mut TestAppContext) {
    check_account_action_after_restart(cx, false);
}

fn check_account_action_after_restart(cx: &mut TestAppContext, manual: bool) {
    cx.update(gpui_kit::init);
    cx.update(|cx| cx.set_reduce_motion(true));
    let dir = TempDir::new("settings-delayed-login");
    write_credentials(&dir, ACCOUNT, PASSWORD);
    write_control_token(&dir);
    let services = services(
        &dir,
        None,
        DesktopConfig::default(),
        LoadOutcome::Loaded(Credentials {
            account: ACCOUNT.to_string(),
            password: PASSWORD.to_string(),
        }),
    );
    services.publish_gateway_status(running_status(&services, 7999));
    let initial = if manual {
        auth_status("umpass_prefill_missing", None)
    } else {
        plain_status()
    };
    let auth = Arc::new(FakeAuth::new(Ok(initial), Ok(valid_report())));
    let (mut window, page) = open_page(
        cx,
        services.clone(),
        sources(
            auth.clone(),
            Arc::new(EchoAccess),
            Arc::new(FakePortSwitch::new(PortSwitch::Unchanged { port: 7999 })),
            Arc::new(FakePortProbe {
                occupied: HashSet::new(),
            }),
            Arc::new(FakeLoginLaunch::new(false)),
        ),
    );
    render(&mut window);
    click(&mut window, "settings-nav-login");
    render(&mut window);
    let (button, calls) = if manual {
        ("settings-account-manual", &auth.visible_calls)
    } else {
        ("settings-account-on-demand", &auth.verify_calls)
    };
    assert!(visible(&mut window, button));
    click(&mut window, button);
    for _ in 0..96 {
        if calls.load(Ordering::SeqCst) > 0 {
            break;
        }
        assert!(window.cx.executor().tick());
    }
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    // Same port and URL, but the next supervisor publication is a different instance.
    services.publish_gateway_status(running_status(&services, 7999));
    auth.set_status(Err("新实例认证暂不可用".to_string()));
    window.cx.run_until_parked();
    render(&mut window);
    assert!(label(&mut window, "settings-account-message")
        .unwrap_or_default()
        .contains("实例已变化"));
    assert!(matches!(
        window.cx.update(|cx| page.read(cx).auth().cloned()),
        Some(AuthRead::Unavailable(reason)) if reason.contains("新实例认证暂不可用")
    ));
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}

#[gpui_kit::test]
fn a_running_gateway_with_unknown_access_never_copies_a_guessed_address(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = TempDir::new("settings-unavailable");
    write_control_token(&dir);
    let svc = services(&dir, None, DesktopConfig::default(), LoadOutcome::Missing);
    svc.gateway.lock().unwrap().state = GatewayState::Running {
        ownership: um_desktop::gateway::Ownership::Managed,
    };
    let (mut w, _) = open_page(cx, svc, isolated_sources());
    render(&mut w);
    click(&mut w, "settings-nav-gateway");
    render(&mut w);
    assert!(label(&mut w, "settings-access-status")
        .unwrap()
        .contains("读取接入信息失败"));
    assert!(label(&mut w, "settings-access-status")
        .unwrap()
        .contains("离线"));
    assert_eq!(
        label(&mut w, "settings-gateway-address").as_deref(),
        Some("地址不可用")
    );
    assert_eq!(
        w.update(|win, _| win.find("settings-gateway-copy-button").disabled()),
        Some(true)
    );
}

#[gpui_kit::test]
fn a_stopped_gateway_never_calls_admin_reads(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    cx.update(|cx| cx.set_reduce_motion(true));
    let dir = TempDir::new("settings-stopped-admin-read");
    write_control_token(&dir);
    let services = services(&dir, None, DesktopConfig::default(), LoadOutcome::Missing);
    let auth = Arc::new(FakeAuth::new(Ok(plain_status()), Ok(valid_report())));
    let access = Arc::new(CountingAccess {
        payload: Ok(json!({
            "base_url": "http://127.0.0.1:7999/v1",
            "port": 7999,
            "protocol": "openai-compatible",
            "protocol_path": "/v1",
            "hints": [],
        })),
        read_calls: AtomicUsize::new(0),
    });
    let (mut window, page) = open_page(
        cx,
        services,
        sources(
            auth.clone(),
            access.clone(),
            Arc::new(FakePortSwitch::new(PortSwitch::Unchanged { port: 7999 })),
            Arc::new(FakePortProbe {
                occupied: HashSet::new(),
            }),
            Arc::new(FakeLoginLaunch::new(false)),
        ),
    );
    render(&mut window);
    click(&mut window, "settings-nav-login");
    window.cx.run_until_parked();
    render(&mut window);

    assert_eq!(
        auth.read_calls.load(Ordering::SeqCst),
        0,
        "停止的网关不得调用认证管理接口"
    );
    assert_eq!(
        access.read_calls.load(Ordering::SeqCst),
        0,
        "停止的网关不得调用接入管理接口"
    );
    assert!(window
        .cx
        .update(|cx| page.read(cx).auth().cloned())
        .is_some_and(|read| match read {
            AuthRead::Unavailable(reason) => reason.contains("已停止"),
            AuthRead::Status(_) => false,
        }));

    click(&mut window, "settings-nav-gateway");
    render(&mut window);
    assert!(label(&mut window, "settings-access-status")
        .unwrap_or_default()
        .contains("网关未运行"));
}

#[gpui_kit::test]
fn a_mismatched_gateway_snapshot_never_calls_admin_reads(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    cx.update(|cx| cx.set_reduce_motion(true));
    let dir = TempDir::new("settings-mismatched-admin-read");
    write_control_token(&dir);
    let services = services(&dir, None, DesktopConfig::default(), LoadOutcome::Missing);
    services.publish_gateway_status(running_status(&services, 8000));
    services.set_port(7999);
    let auth = Arc::new(FakeAuth::new(Ok(plain_status()), Ok(valid_report())));
    let access = Arc::new(CountingAccess {
        payload: Ok(json!({
            "base_url": "http://127.0.0.1:8000/v1",
            "port": 8000,
            "protocol": "openai-compatible",
            "protocol_path": "/v1",
            "hints": [],
        })),
        read_calls: AtomicUsize::new(0),
    });
    let (mut window, page) = open_page(
        cx,
        services.clone(),
        sources(
            auth.clone(),
            access.clone(),
            Arc::new(FakePortSwitch::new(PortSwitch::Unchanged { port: 7999 })),
            Arc::new(FakePortProbe {
                occupied: HashSet::new(),
            }),
            Arc::new(FakeLoginLaunch::new(false)),
        ),
    );
    render(&mut window);
    click(&mut window, "settings-nav-login");
    window.cx.run_until_parked();
    render(&mut window);

    assert_eq!(auth.read_calls.load(Ordering::SeqCst), 0);
    assert_eq!(access.read_calls.load(Ordering::SeqCst), 0);
    assert!(window
        .cx
        .update(|cx| page.read(cx).auth().cloned())
        .is_some_and(|read| match read {
            AuthRead::Unavailable(reason) => reason.contains("端口或地址不一致"),
            AuthRead::Status(_) => false,
        }));

    services.publish_gateway_status(running_status(&services, 7999));
    window
        .cx
        .update(|cx| page.update(cx, |page, cx| page.refresh_now(cx)));
    window.cx.run_until_parked();
    render(&mut window);
    assert_eq!(auth.read_calls.load(Ordering::SeqCst), 1);
    assert_eq!(access.read_calls.load(Ordering::SeqCst), 1);
    assert!(matches!(
        window.cx.update(|cx| page.read(cx).auth().cloned()),
        Some(AuthRead::Status(_))
    ));
}

#[gpui_kit::test]
fn a_missing_control_token_is_distinct_and_retryable(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    cx.update(|cx| cx.set_reduce_motion(true));
    let dir = TempDir::new("settings-missing-control-token");
    let services = services(&dir, None, DesktopConfig::default(), LoadOutcome::Missing);
    services.publish_gateway_status(running_status(&services, 7999));
    let auth = Arc::new(FakeAuth::new(Ok(plain_status()), Ok(valid_report())));
    let access = Arc::new(CountingAccess {
        payload: Ok(json!({
            "base_url": "http://127.0.0.1:7999/v1",
            "port": 7999,
            "protocol": "openai-compatible",
            "protocol_path": "/v1",
            "hints": [],
        })),
        read_calls: AtomicUsize::new(0),
    });
    let (mut window, page) = open_page(
        cx,
        services,
        sources(
            auth.clone(),
            access.clone(),
            Arc::new(FakePortSwitch::new(PortSwitch::Unchanged { port: 7999 })),
            Arc::new(FakePortProbe {
                occupied: HashSet::new(),
            }),
            Arc::new(FakeLoginLaunch::new(false)),
        ),
    );
    render(&mut window);
    click(&mut window, "settings-nav-login");
    window.cx.run_until_parked();
    render(&mut window);

    assert_eq!(auth.read_calls.load(Ordering::SeqCst), 0);
    assert_eq!(access.read_calls.load(Ordering::SeqCst), 0);
    assert!(window
        .cx
        .update(|cx| page.read(cx).auth().cloned())
        .is_some_and(|read| match read {
            AuthRead::Unavailable(reason) => reason.contains("控制令牌尚未就绪"),
            AuthRead::Status(_) => false,
        }));
    assert!(window
        .cx
        .update(|cx| page.read(cx).access().cloned())
        .is_some_and(|view| {
            view.status.contains("控制令牌尚未就绪")
                && view.interface_type.contains("控制令牌尚未就绪")
                && !view.status.contains("读取接入信息失败")
                && !view.address_available
                && !view.connected
        }));

    let token = InstancePaths::under(dir.path()).control_token;
    std::fs::create_dir_all(token.parent().unwrap()).unwrap();
    std::fs::write(token, "broken-test-value").unwrap();
    window
        .cx
        .update(|cx| page.update(cx, |page, cx| page.refresh_now(cx)));
    window.cx.run_until_parked();
    render(&mut window);
    assert_eq!(auth.read_calls.load(Ordering::SeqCst), 0);
    assert_eq!(access.read_calls.load(Ordering::SeqCst), 0);
    assert!(window
        .cx
        .update(|cx| page.read(cx).access().cloned())
        .is_some_and(|view| {
            view.interface_type.contains("控制令牌不可用")
                && view.status.contains("控制令牌格式无效")
                && !view.status.contains("读取接入信息失败")
                && !view.status.contains("broken-test-value")
                && !view.address_available
                && !view.connected
        }));

    write_control_token(&dir);
    window
        .cx
        .update(|cx| page.update(cx, |page, cx| page.refresh_now(cx)));
    window.cx.run_until_parked();
    render(&mut window);
    assert_eq!(auth.read_calls.load(Ordering::SeqCst), 1);
    assert_eq!(access.read_calls.load(Ordering::SeqCst), 1);
    assert!(matches!(
        window.cx.update(|cx| page.read(cx).auth().cloned()),
        Some(AuthRead::Status(_))
    ));
}

#[gpui_kit::test]
fn token_missing_read_failure_and_port_in_use_stay_distinct(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    cx.update(|cx| cx.set_reduce_motion(true));
    let dir = TempDir::new("settings-token-vs-read-failure");
    let services = services(&dir, None, DesktopConfig::default(), LoadOutcome::Missing);
    services.publish_gateway_status(running_status(&services, 7999));
    let auth = Arc::new(FakeAuth::new(Ok(plain_status()), Ok(valid_report())));
    let access = Arc::new(CountingAccess {
        payload: Err("HTTP 500 接入读取失败".to_string()),
        read_calls: AtomicUsize::new(0),
    });
    let (mut window, page) = open_page(
        cx,
        services.clone(),
        sources(
            auth.clone(),
            access.clone(),
            Arc::new(FakePortSwitch::new(PortSwitch::Unchanged { port: 7999 })),
            Arc::new(FakePortProbe {
                occupied: HashSet::new(),
            }),
            Arc::new(FakeLoginLaunch::new(false)),
        ),
    );
    render(&mut window);
    click(&mut window, "settings-nav-login");
    window.cx.run_until_parked();
    render(&mut window);

    assert_eq!(auth.read_calls.load(Ordering::SeqCst), 0);
    assert_eq!(access.read_calls.load(Ordering::SeqCst), 0);
    assert!(window
        .cx
        .update(|cx| page.read(cx).auth().cloned())
        .is_some_and(|read| match read {
            AuthRead::Unavailable(reason) =>
                reason.contains("控制令牌尚未就绪") && !reason.contains("HTTP 500"),
            AuthRead::Status(_) => false,
        }));
    assert!(window
        .cx
        .update(|cx| page.read(cx).access().cloned())
        .is_some_and(|view| view.status.contains("控制令牌尚未就绪")));

    write_control_token(&dir);
    auth.set_status(Err("HTTP 500 认证读取失败".to_string()));
    window
        .cx
        .update(|cx| page.update(cx, |page, cx| page.refresh_now(cx)));
    window.cx.run_until_parked();
    render(&mut window);

    assert_eq!(auth.read_calls.load(Ordering::SeqCst), 1);
    assert_eq!(access.read_calls.load(Ordering::SeqCst), 1);
    assert!(window
        .cx
        .update(|cx| page.read(cx).auth().cloned())
        .is_some_and(|read| match read {
            AuthRead::Unavailable(reason) =>
                reason.contains("HTTP 500 认证读取失败") && !reason.contains("控制令牌"),
            AuthRead::Status(_) => false,
        }));
    assert!(window
        .cx
        .update(|cx| page.read(cx).access().cloned())
        .is_some_and(|view| {
            !view.address_available
                && view.status.contains("读取接入信息失败")
                && view.status.contains("HTTP 500 接入读取失败")
        }));

    services.publish_gateway_status(GatewayStatus {
        state: GatewayState::PortInUse {
            port: 7999,
            reason: "端口被占用".to_string(),
        },
        port: 7999,
        base_url: services.paths.base_url(7999),
        supervision_log: services.paths.supervision_log.clone(),
    });
    window
        .cx
        .update(|cx| page.update(cx, |page, cx| page.refresh_now(cx)));
    window.cx.run_until_parked();
    render(&mut window);

    assert_eq!(auth.read_calls.load(Ordering::SeqCst), 1);
    assert_eq!(access.read_calls.load(Ordering::SeqCst), 1);
    assert!(window
        .cx
        .update(|cx| page.read(cx).auth().cloned())
        .is_some_and(|read| match read {
            AuthRead::Unavailable(reason) => reason.contains("端口被占用"),
            AuthRead::Status(_) => false,
        }));
    assert!(window
        .cx
        .update(|cx| page.read(cx).access().cloned())
        .is_some_and(|view| {
            view.address_available
                && view.address == "http://127.0.0.1:7999"
                && view.address_note.contains("端口被占用")
        }));
}

#[gpui_kit::test]
fn ordinary_refresh_coalesces_and_reads_without_holding_gateway_locks(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    cx.update(|cx| cx.set_reduce_motion(true));
    let dir = TempDir::new("settings-refresh-coalesce");
    write_control_token(&dir);
    let services = services(&dir, None, DesktopConfig::default(), LoadOutcome::Missing);
    services.publish_gateway_status(running_status(&services, 7999));
    let auth = Arc::new(
        FakeAuth::new(Ok(plain_status()), Ok(valid_report())).checking_locks(services.clone()),
    );
    let (mut window, page) = open_page(
        cx,
        services.clone(),
        sources(
            auth.clone(),
            Arc::new(EchoAccess),
            Arc::new(FakePortSwitch::new(PortSwitch::Unchanged { port: 7999 })),
            Arc::new(FakePortProbe {
                occupied: HashSet::new(),
            }),
            Arc::new(FakeLoginLaunch::new(false)),
        ),
    );
    render(&mut window);
    assert_eq!(auth.read_calls.load(Ordering::SeqCst), 1);

    window.cx.update(|cx| {
        page.update(cx, |page, cx| {
            page.refresh_now(cx);
            services.bump_refresh();
            services.bump_refresh();
            page.refresh_now(cx);
        });
    });
    window.cx.run_until_parked();
    render(&mut window);

    assert_eq!(
        auth.read_calls.load(Ordering::SeqCst),
        2,
        "同实例连续 bump_refresh 与普通刷新应合并，不能饿死正在进行的慢读"
    );
    assert!(matches!(
        window.cx.update(|cx| page.read(cx).auth().cloned()),
        Some(AuthRead::Status(_))
    ));
    assert!(window
        .cx
        .update(|cx| page.read(cx).access().cloned())
        .is_some_and(|view| view.address == "http://127.0.0.1:7999"));
}

#[gpui_kit::test]
fn read_writeback_rechecks_the_instance_after_background_returns(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    cx.update(|cx| cx.set_reduce_motion(true));
    let dir = TempDir::new("settings-read-writeback");
    write_control_token(&dir);
    let services = services(&dir, None, DesktopConfig::default(), LoadOutcome::Missing);
    services.publish_gateway_status(running_status(&services, 7999));
    let auth = Arc::new(
        FakeAuth::new(Ok(valid_status()), Ok(valid_report())).checking_locks(services.clone()),
    );
    let access = Arc::new(CountingEchoAccess {
        read_calls: AtomicUsize::new(0),
    });
    let (mut window, page) = open_page(
        cx,
        services.clone(),
        sources(
            auth.clone(),
            access.clone(),
            Arc::new(FakePortSwitch::new(PortSwitch::Unchanged { port: 7999 })),
            Arc::new(FakePortProbe {
                occupied: HashSet::new(),
            }),
            Arc::new(FakeLoginLaunch::new(false)),
        ),
    );
    render(&mut window);
    assert_eq!(auth.read_calls.load(Ordering::SeqCst), 1);
    assert_eq!(access.read_calls.load(Ordering::SeqCst), 1);

    auth.set_status(Ok(plain_status()));
    window
        .cx
        .update(|cx| page.update(cx, |page, cx| page.refresh_now(cx)));
    let mut ticks = 0;
    while auth.read_calls.load(Ordering::SeqCst) < 2
        && access.read_calls.load(Ordering::SeqCst) < 2
        && ticks < 32
    {
        assert!(window.cx.executor().tick());
        ticks += 1;
    }
    assert!(
        auth.read_calls.load(Ordering::SeqCst) >= 2
            || access.read_calls.load(Ordering::SeqCst) >= 2
    );

    services.publish_gateway_status(running_status(&services, 7999));
    window.cx.run_until_parked();
    render(&mut window);

    assert!(window
        .cx
        .update(|cx| page.read(cx).auth().cloned())
        .is_some_and(|read| match read {
            AuthRead::Unavailable(reason) => reason.contains("实例已变化"),
            AuthRead::Status(_) => false,
        }));
    assert!(window
        .cx
        .update(|cx| page.read(cx).access().cloned())
        .is_some_and(|view| !view.address_available && view.address.is_empty()));
}

#[gpui_kit::test]
fn stale_reads_across_restart_and_account_switch_do_not_win(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    cx.update(|cx| cx.set_reduce_motion(true));
    let dir = TempDir::new("settings-stale-reads");
    write_control_token(&dir);
    let services = services(&dir, None, DesktopConfig::default(), LoadOutcome::Missing);
    services.publish_gateway_status(running_status(&services, 7999));
    let auth = Arc::new(
        FakeAuth::new(Ok(plain_status()), Ok(valid_report())).checking_locks(services.clone()),
    );
    let (mut window, page) = open_page(
        cx,
        services.clone(),
        sources(
            auth.clone(),
            Arc::new(EchoAccess),
            Arc::new(FakePortSwitch::new(PortSwitch::Unchanged { port: 7999 })),
            Arc::new(FakePortProbe {
                occupied: HashSet::new(),
            }),
            Arc::new(FakeLoginLaunch::new(false)),
        ),
    );
    render(&mut window);
    assert_eq!(auth.read_calls.load(Ordering::SeqCst), 1);

    auth.set_status(Ok(valid_status()));
    window
        .cx
        .update(|cx| page.update(cx, |page, cx| page.refresh_now(cx)));
    services.publish_gateway_status(running_status(&services, 7999));
    auth.set_status(Ok(plain_status()));
    window
        .cx
        .update(|cx| page.update(cx, |page, cx| page.refresh_now(cx)));
    window.cx.run_until_parked();
    render(&mut window);

    assert_eq!(
        auth.read_calls.load(Ordering::SeqCst),
        2,
        "同端口重启后的旧读必须被丢弃，且不得挡住新读"
    );
    assert!(window
        .cx
        .update(|cx| page.read(cx).auth().cloned())
        .is_some_and(|read| match read {
            AuthRead::Status(status) => status.state == AuthState::NeedsLogin,
            AuthRead::Unavailable(_) => false,
        }));

    auth.set_status(Ok(valid_status()));
    window
        .cx
        .update(|cx| page.update(cx, |page, cx| page.refresh_now(cx)));
    services.set_credentials(LoadOutcome::Loaded(Credentials {
        account: ACCOUNT.to_string(),
        password: PASSWORD.to_string(),
    }));
    auth.set_status(Ok(plain_status()));
    window
        .cx
        .update(|cx| page.update(cx, |page, cx| page.refresh_now(cx)));
    window.cx.run_until_parked();
    render(&mut window);

    assert_eq!(
        auth.read_calls.load(Ordering::SeqCst),
        3,
        "同端口换账号后的旧读必须被丢弃，且不得挡住新读"
    );
    assert!(window
        .cx
        .update(|cx| page.read(cx).auth().cloned())
        .is_some_and(|read| match read {
            AuthRead::Status(status) => status.state == AuthState::NeedsLogin,
            AuthRead::Unavailable(_) => false,
        }));
}

#[gpui_kit::test]
fn restored_and_restore_failed_follow_the_published_actual_port(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    cx.update(|cx| cx.set_reduce_motion(true));
    let dir = TempDir::new("settings-port-restored");
    let free = free_port();
    write_control_token(&dir);
    let restored = services(&dir, None, DesktopConfig::default(), LoadOutcome::Missing);
    restored.publish_gateway_status(running_status(&restored, 7999));
    let switch_services = Arc::clone(&restored);
    let switch = Arc::new(
        FakePortSwitch::new(PortSwitch::Restored {
            from: 7999,
            to: free,
            reason: "fixture: 新端口不可用".to_string(),
        })
        .with_services(Arc::clone(&switch_services))
        .with_on_switch(move || {
            switch_services.publish_gateway_status(running_status(&switch_services, 7999));
        }),
    );
    let (mut window, page) = open_page(
        cx,
        restored.clone(),
        sources(
            Arc::new(FakeAuth::new(Ok(plain_status()), Ok(valid_report()))),
            Arc::new(EchoAccess),
            switch.clone(),
            Arc::new(FakePortProbe {
                occupied: HashSet::new(),
            }),
            Arc::new(FakeLoginLaunch::new(false)),
        ),
    );
    render(&mut window);
    click(&mut window, "settings-nav-gateway");
    render(&mut window);
    click(&mut window, "settings-port-input");
    window.update(|window, cx| window.press("ctrl-a", cx));
    window.update(|window, cx| window.input(&free.to_string(), cx));
    let before_epoch = restored.refresh_epoch();
    click(&mut window, "settings-port-switch");
    window.cx.run_until_parked();
    render(&mut window);

    assert_eq!(switch.calls(), 1);
    assert_eq!(restored.port.load(Ordering::SeqCst), 7999);
    assert!(restored.gateway_running());
    assert!(restored.refresh_epoch() > before_epoch);
    assert_eq!(
        window
            .cx
            .update(|cx| page.read(cx).port_input().to_string()),
        "7999"
    );
    assert!(port_status(&mut window, &page).contains("已恢复 7999"));
    assert!(matches!(
        window.cx.update(|cx| page.read(cx).auth().cloned()),
        Some(AuthRead::Status(_))
    ));
    assert_eq!(
        window
            .cx
            .update(|cx| page.read(cx).access().cloned())
            .map(|view| view.address),
        Some("http://127.0.0.1:7999".to_string())
    );

    let dir = TempDir::new("settings-port-restore-failed");
    let free = free_port();
    write_control_token(&dir);
    let services = services(&dir, None, DesktopConfig::default(), LoadOutcome::Missing);
    let switch_services = Arc::clone(&services);
    let switch = Arc::new(
        FakePortSwitch::new(PortSwitch::RestoreFailed {
            from: 7999,
            to: free,
            reason: "fixture: 新端口启动失败".to_string(),
            restore_error: "fixture: 旧网关停止失败".to_string(),
        })
        .with_services(Arc::clone(&switch_services))
        .with_on_switch(move || {
            switch_services.publish_gateway_status(GatewayStatus {
                state: GatewayState::StopFailed {
                    reason: "fixture: 旧网关停止失败".to_string(),
                },
                port: free,
                base_url: switch_services.paths.base_url(free),
                supervision_log: switch_services.paths.supervision_log.clone(),
            });
        }),
    );
    let (mut window, page) = open_page(
        cx,
        services.clone(),
        sources(
            Arc::new(FakeAuth::new(Ok(plain_status()), Ok(valid_report()))),
            Arc::new(EchoAccess),
            switch.clone(),
            Arc::new(FakePortProbe {
                occupied: HashSet::new(),
            }),
            Arc::new(FakeLoginLaunch::new(false)),
        ),
    );
    render(&mut window);
    click(&mut window, "settings-nav-gateway");
    render(&mut window);
    click(&mut window, "settings-port-input");
    window.update(|window, cx| window.press("ctrl-a", cx));
    window.update(|window, cx| window.input(&free.to_string(), cx));
    let before_epoch = services.refresh_epoch();
    click(&mut window, "settings-port-switch");
    window.cx.run_until_parked();
    render(&mut window);

    assert_eq!(switch.calls(), 1);
    assert_eq!(services.port.load(Ordering::SeqCst), free);
    assert_eq!(services.gateway_status().port, free);
    assert!(!services.gateway_running());
    assert!(services.refresh_epoch() > before_epoch);
    assert_eq!(
        window
            .cx
            .update(|cx| page.read(cx).port_input().to_string()),
        free.to_string()
    );
    assert!(port_status(&mut window, &page).contains("恢复 7999 失败"));
    assert!(
        window
            .cx
            .update(|cx| page.read(cx).access().cloned())
            .is_some_and(|view| {
                view.address_available
                    && view.address == format!("http://127.0.0.1:{free}")
                    && view.address_note.contains("旧网关停止失败")
            }),
        "{:?}",
        window.cx.update(|cx| page.read(cx).access().cloned())
    );
    click(&mut window, "settings-gateway-copy");
    render(&mut window);
    assert_eq!(
        window.update(|_, cx| cx.read_from_clipboard().and_then(|v| v.text())),
        Some(format!("http://127.0.0.1:{free}"))
    );
}

#[gpui_kit::test]
fn unchanged_and_rejected_never_fake_a_running_instance(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    cx.update(|cx| cx.set_reduce_motion(true));
    for (dir_name, outcome) in [
        (
            "settings-port-rejected",
            PortSwitch::Rejected {
                from: 7999,
                to: free_port(),
                reason: "fixture: 端口冲突".to_string(),
            },
        ),
        (
            "settings-port-unchanged",
            PortSwitch::Unchanged { port: 7999 },
        ),
    ] {
        let dir = TempDir::new(dir_name);
        write_control_token(&dir);
        let services = services(&dir, None, DesktopConfig::default(), LoadOutcome::Missing);
        let switch = Arc::new(FakePortSwitch::new(outcome));
        let (mut window, page) = open_page(
            cx,
            services.clone(),
            sources(
                Arc::new(FakeAuth::new(Ok(plain_status()), Ok(valid_report()))),
                Arc::new(EchoAccess),
                switch.clone(),
                Arc::new(FakePortProbe {
                    occupied: HashSet::new(),
                }),
                Arc::new(FakeLoginLaunch::new(false)),
            ),
        );
        render(&mut window);
        click(&mut window, "settings-nav-gateway");
        render(&mut window);
        let attempted = free_port();
        click(&mut window, "settings-port-input");
        window.update(|window, cx| window.press("ctrl-a", cx));
        window.update(|window, cx| window.input(&attempted.to_string(), cx));
        let before_epoch = services.refresh_epoch();
        click(&mut window, "settings-port-switch");
        window.cx.run_until_parked();
        render(&mut window);

        assert_eq!(switch.calls(), 1, "{dir_name}");
        assert_eq!(services.port.load(Ordering::SeqCst), 7999, "{dir_name}");
        assert!(!services.gateway_running(), "{dir_name}");
        assert_eq!(services.refresh_epoch(), before_epoch, "{dir_name}");
        assert_eq!(
            window
                .cx
                .update(|cx| page.read(cx).access().cloned())
                .map(|view| view.address),
            Some("http://127.0.0.1:7999".to_string()),
            "{dir_name}"
        );
    }
}

#[gpui_kit::test]
fn clear_account_same_port_restart_publishes_status_and_refreshes(cx: &mut TestAppContext) {
    check_account_clear(cx, false);
}

#[gpui_kit::test]
fn clear_account_drops_an_old_on_demand_login_completion(cx: &mut TestAppContext) {
    check_clear_account_drops_old_login(cx, false);
}

#[gpui_kit::test]
fn clear_account_drops_an_old_manual_takeover_completion(cx: &mut TestAppContext) {
    check_clear_account_drops_old_login(cx, true);
}

fn check_clear_account_drops_old_login(cx: &mut TestAppContext, manual: bool) {
    let (_dir, mut window, _page, _services, _state, auth, _port) =
        account_race_fixture(cx, "settings-clear-old-login", manual);
    let (button, calls) = if manual {
        ("settings-account-manual", &auth.visible_calls)
    } else {
        ("settings-account-on-demand", &auth.verify_calls)
    };
    assert!(visible(&mut window, button));
    click(&mut window, button);
    for _ in 0..96 {
        if calls.load(Ordering::SeqCst) > 0 {
            break;
        }
        assert!(window.cx.executor().tick());
    }
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    // The login callback is now queued. Clear before it writes back.
    click(&mut window, "settings-account-clear");
    render(&mut window);
    assert!(visible(&mut window, "settings-account-clear-confirm"));
    click(&mut window, "settings-account-clear-confirm-button");
    // The old login callback is ahead of the clear restart callback.
    assert!(window.cx.dispatcher.tick(false));
    render(&mut window);
    let message = label(&mut window, "settings-account-message").unwrap_or_default();
    assert!(message.contains("已清除已保存的账号密码"), "{message}");
    window.cx.run_until_parked();
    render(&mut window);
    let message = label(&mut window, "settings-account-message").unwrap_or_default();
    assert!(message.contains("已清除已保存的账号密码"), "{message}");
    assert!(
        !message.contains("核验通过") && !message.contains("已打开可见登录窗口"),
        "{message}"
    );
}

#[gpui_kit::test]
fn clear_account_completion_does_not_overwrite_takeover_started_after_restart(
    cx: &mut TestAppContext,
) {
    check_clear_account_takeover_after_restart(cx);
}

fn check_clear_account_takeover_after_restart(cx: &mut TestAppContext) {
    let (_dir, mut window, _page, services, state, _auth, _port) =
        account_race_fixture(cx, "settings-clear-restart-race", true);
    click(&mut window, "settings-account-clear");
    render(&mut window);
    assert!(visible(&mut window, "settings-account-clear-confirm"));
    let before_spawns = state.spawns.lock().unwrap().len();
    let before_generation = services.gateway_instance_generation();
    click_without_render(&mut window, "settings-account-clear-confirm-button");
    for _ in 0..96 {
        if state.spawns.lock().unwrap().len() > before_spawns {
            break;
        }
        assert!(window.cx.executor().tick());
    }
    assert_eq!(state.spawns.lock().unwrap().len(), before_spawns + 1);
    assert!(services.gateway_instance_generation() > before_generation);
    assert!(services.gateway_running());
    // The clear restart is published, but its UI callback is still queued.
    let button = "settings-account-manual";
    let busy = "正在打开可见登录窗口…";
    assert!(visible(&mut window, button));
    click_without_render(&mut window, button);
    render(&mut window);
    let message = label(&mut window, "settings-account-message").unwrap_or_default();
    assert!(message.contains(busy), "{message}");
    // The clear callback is ahead of the new login worker.
    assert!(window.cx.dispatcher.tick(false));
    render(&mut window);
    let message = label(&mut window, "settings-account-message").unwrap_or_default();
    assert!(message.contains(busy), "{message}");
    window.cx.run_until_parked();
    render(&mut window);
    let message = label(&mut window, "settings-account-message").unwrap_or_default();
    assert!(!message.contains("已清除已保存的账号密码"), "{message}");
}

fn account_race_fixture(
    cx: &mut TestAppContext,
    label: &str,
    manual: bool,
) -> (
    TempDir,
    VisualTestContext,
    Entity<SettingsPage>,
    Arc<Services>,
    Arc<FakeGatewayState>,
    Arc<FakeAuth>,
    u16,
) {
    cx.update(gpui_kit::init);
    cx.update(|cx| cx.set_reduce_motion(true));
    let dir = TempDir::new(label);
    write_credentials(&dir, ACCOUNT, PASSWORD);
    write_control_token(&dir);
    let port = free_port();
    let config = DesktopConfig {
        model_api_port: port,
        ..Default::default()
    };
    let config_path = dir.path().join("desktop.json");
    config::save_to(&config_path, &config).expect("seed config");
    let (services, state) = supervised_services(&dir, config, Some(config_path));
    let initial = if manual {
        auth_status("umpass_prefill_missing", None)
    } else {
        plain_status()
    };
    let auth = Arc::new(FakeAuth::new(Ok(initial), Ok(valid_report())));
    let (mut window, page) = open_page(
        cx,
        services.clone(),
        sources(
            auth.clone(),
            Arc::new(EchoAccess),
            Arc::new(FakePortSwitch::new(PortSwitch::Unchanged { port })),
            Arc::new(FakePortProbe {
                occupied: HashSet::new(),
            }),
            Arc::new(FakeLoginLaunch::new(false)),
        ),
    );
    render(&mut window);
    click(&mut window, "settings-nav-login");
    window.cx.run_until_parked();
    render(&mut window);
    assert!(matches!(
        window.cx.update(|cx| page.read(cx).auth().cloned()),
        Some(AuthRead::Status(_))
    ));
    (dir, window, page, services, state, auth, port)
}

#[gpui_kit::test]
fn clear_account_callback_cannot_revive_a_gateway_stopped_after_restart(cx: &mut TestAppContext) {
    check_account_clear(cx, true);
}

fn check_account_clear(cx: &mut TestAppContext, stop_before_callback: bool) {
    cx.update(gpui_kit::init);
    cx.update(|cx| cx.set_reduce_motion(true));
    let dir = TempDir::new("settings-clear-restart");
    write_credentials(&dir, ACCOUNT, PASSWORD);
    write_control_token(&dir);
    let port = free_port();
    let config = DesktopConfig {
        model_api_port: port,
        theme: ThemeMode::Dark,
        ..Default::default()
    };
    let config_path = dir.path().join("desktop.json");
    config::save_to(&config_path, &config).expect("seed config");
    let (services, state) = supervised_services(&dir, config, Some(config_path));
    let (mut window, page) = open_page(
        cx,
        services.clone(),
        sources(
            Arc::new(FakeAuth::new(Ok(plain_status()), Ok(valid_report()))),
            Arc::new(EchoAccess),
            Arc::new(FakePortSwitch::new(PortSwitch::Unchanged { port })),
            Arc::new(FakePortProbe {
                occupied: HashSet::new(),
            }),
            Arc::new(FakeLoginLaunch::new(false)),
        ),
    );
    render(&mut window);
    click(&mut window, "settings-nav-login");
    window.cx.run_until_parked();
    render(&mut window);
    assert!(matches!(
        window.cx.update(|cx| page.read(cx).auth().cloned()),
        Some(AuthRead::Status(_))
    ));

    click(&mut window, "settings-account-clear");
    render(&mut window);
    assert!(visible(&mut window, "settings-account-clear-confirm"));
    assert!(account::credentials_path(dir.path()).exists());

    let before_epoch = services.refresh_epoch();
    let before_spawns = state.spawns.lock().unwrap().len();
    click(&mut window, "settings-account-clear-confirm-button");
    if stop_before_callback {
        for _ in 0..96 {
            if state.spawns.lock().unwrap().len() > before_spawns {
                break;
            }
            assert!(window.cx.executor().tick());
        }
        assert_eq!(state.spawns.lock().unwrap().len(), before_spawns + 1);
        assert!(services.supervisor.try_lock().is_ok());
        let stopped = GatewayStatus {
            state: GatewayState::Stopped,
            ..running_status(&services, port)
        };
        let generation = services.publish_gateway_status(stopped.clone());
        window.cx.run_until_parked();
        render(&mut window);
        assert_eq!(services.gateway_status(), stopped);
        assert_eq!(services.gateway_instance_generation(), generation);
        assert!(!services.gateway_running());
        assert!(!account::credentials_path(dir.path()).exists());
        return;
    }
    window.cx.run_until_parked();
    render(&mut window);

    assert!(!account::credentials_path(dir.path()).exists());
    assert_eq!(
        window.cx.update(|cx| page.read(cx).saved().clone()),
        LoadOutcome::Missing
    );
    assert_eq!(services.port.load(Ordering::SeqCst), port);
    assert!(services.gateway_running());
    assert!(services.refresh_epoch() > before_epoch);
    assert!(matches!(
        window.cx.update(|cx| page.read(cx).auth().cloned()),
        Some(AuthRead::Status(_))
    ));
    assert_eq!(
        window
            .cx
            .update(|cx| page.read(cx).access().cloned())
            .map(|view| view.address),
        Some(format!("http://127.0.0.1:{port}"))
    );
    let spawns = state.spawns.lock().unwrap();
    let (_, envs) = spawns
        .last()
        .expect("restart must spawn the cleaned gateway");
    assert!(!envs
        .iter()
        .any(|(key, _)| key == "CHAT2API_UM_ACCOUNT" || key == "CHAT2API_UM_PASSWORD"));
}

#[gpui_kit::test]
fn supervisor_port_switch_keeps_memory_port_and_preferences_on_failures(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = TempDir::new("supervisor-port-switch-ok");
    let old = free_port();
    let new = free_port();
    let config_path = dir.path().join("desktop.json");
    let config = DesktopConfig {
        model_api_port: old,
        theme: ThemeMode::Dark,
        ..Default::default()
    };
    config::save_to(&config_path, &config).expect("seed config");
    let (services, _) = supervised_services(&dir, config.clone(), Some(config_path.clone()));
    let backend = SettingsSources::production(services.clone()).port_switch;
    let before_epoch = services.refresh_epoch();
    let outcome = backend.switch_port(new, &mut |_| {});
    assert!(matches!(
        outcome,
        PortSwitch::Switched { from, to } if from == old && to == new
    ));
    assert_eq!(services.port.load(Ordering::SeqCst), new);
    assert!(services.gateway_running());
    assert_eq!(services.gateway_status().port, new);
    assert!(services.refresh_epoch() > before_epoch);
    let saved = services.config_snapshot();
    assert_eq!(saved.model_api_port, new);
    assert_eq!(saved.theme, ThemeMode::Dark);
    match config::load_from(&config_path) {
        ConfigLoadOutcome::Loaded(saved) => {
            assert_eq!(saved.model_api_port, new);
            assert_eq!(saved.theme, ThemeMode::Dark);
        }
        other => panic!("switched config must load, got {other:?}"),
    }
    let before_epoch = services.refresh_epoch();
    let outcome = backend.switch_port(new, &mut |_| {});
    assert!(matches!(outcome, PortSwitch::Unchanged { port } if port == new));
    assert_eq!(services.port.load(Ordering::SeqCst), new);
    assert!(services.gateway_running());
    assert_eq!(services.refresh_epoch(), before_epoch);
    let (occupied, _listener) = occupied_port();
    let outcome = backend.switch_port(occupied, &mut |_| {});
    assert!(matches!(
        outcome,
        PortSwitch::Rejected { from, to, .. } if from == new && to == occupied
    ));
    assert_eq!(services.port.load(Ordering::SeqCst), new);
    assert!(services.gateway_running());
    assert_eq!(services.refresh_epoch(), before_epoch);

    let dir = TempDir::new("supervisor-port-switch-write-failed");
    let old = free_port();
    let new = free_port();
    let invalid_path = dir.path().join("desktop.json");
    std::fs::create_dir(&invalid_path).expect("directory blocks config save");
    let config = DesktopConfig {
        model_api_port: old,
        theme: ThemeMode::Dark,
        ..Default::default()
    };
    let (services, _) = supervised_services(&dir, config, Some(invalid_path));
    let backend = SettingsSources::production(services.clone()).port_switch;
    let before_epoch = services.refresh_epoch();
    let outcome = backend.switch_port(new, &mut |_| {});
    assert!(matches!(
        outcome,
        PortSwitch::Restored { from, to, .. } if from == old && to == new
    ));
    assert_eq!(services.port.load(Ordering::SeqCst), old);
    assert!(services.gateway_running());
    assert_eq!(services.gateway_status().port, old);
    assert!(services.refresh_epoch() > before_epoch);
    let saved = services.config_snapshot();
    assert_eq!(saved.model_api_port, old);
    assert_eq!(saved.theme, ThemeMode::Dark);

    let dir = TempDir::new("supervisor-port-switch-rollback-failed");
    let old = free_port();
    let new = free_port();
    let config_path = dir.path().join("desktop.json");
    let config = DesktopConfig {
        model_api_port: old,
        theme: ThemeMode::Dark,
        ..Default::default()
    };
    config::save_to(&config_path, &config).expect("seed config");
    let (services, state) = supervised_services(&dir, config, Some(config_path.clone()));
    state.fail_port(new);
    state.sabotage_config_when_health_checks(config_path.clone());
    let backend = SettingsSources::production(services.clone()).port_switch;
    let before_epoch = services.refresh_epoch();
    let outcome = backend.switch_port(new, &mut |_| {});
    assert!(matches!(
        outcome,
        PortSwitch::RestoreFailed { from, to, .. } if from == old && to == new
    ));
    assert_eq!(services.port.load(Ordering::SeqCst), old);
    assert_eq!(services.gateway_status().port, old);
    assert!(services.gateway_running());
    assert!(services.refresh_epoch() > before_epoch);
    let saved = services.config_snapshot();
    assert_eq!(saved.model_api_port, new);
    assert_eq!(saved.theme, ThemeMode::Dark);
    assert_eq!(
        *state.sabotage_observed.lock().unwrap(),
        Some((new, "dark".to_string())),
        "新端口必须先落盘，再执行回滚"
    );
}

#[gpui_kit::test]
fn an_invalid_port_is_explained_before_the_switch(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    cx.update(|cx| cx.set_reduce_motion(true));
    let dir = TempDir::new("settings-port-invalid");
    let switch = Arc::new(FakePortSwitch::new(PortSwitch::Unchanged { port: 7999 }));
    let services = services(&dir, None, DesktopConfig::default(), LoadOutcome::Missing);
    let (mut window, page) = open_page(
        cx,
        services,
        sources(
            Arc::new(FakeAuth::new(
                Err("fixture: 认证状态不参与本测试".into()),
                Err("fixture: 核验不参与本测试".into()),
            )),
            Arc::new(FakeAccess {
                payload: Err("fixture: 接入信息不参与本测试".into()),
            }),
            switch.clone(),
            Arc::new(FakePortProbe {
                occupied: HashSet::new(),
            }),
            Arc::new(FakeLoginLaunch::new(false)),
        ),
    );
    render(&mut window);
    click(&mut window, "settings-nav-gateway");
    render(&mut window);

    click(&mut window, "settings-port-input");
    window.update(|window, cx| window.press("ctrl-a", cx));
    window.update(|window, cx| window.input("0", cx));
    click(&mut window, "settings-port-switch");
    render(&mut window);

    assert_eq!(switch.calls(), 0);
    assert!(port_status(&mut window, &page).contains("1-65535"));
}

#[gpui_kit::test]
fn switching_a_port_updates_the_address_and_keeps_a_conflict_on_the_old_port(
    cx: &mut TestAppContext,
) {
    check_port_switch(cx, false);
}

#[gpui_kit::test]
fn port_switch_callback_cannot_overwrite_a_newer_port(cx: &mut TestAppContext) {
    check_port_switch(cx, true);
}

#[gpui_kit::test]
fn port_switch_keeps_the_published_generation_when_a_same_port_restart_follows(
    cx: &mut TestAppContext,
) {
    cx.update(gpui_kit::init);
    cx.update(|cx| cx.set_reduce_motion(true));
    let dir = TempDir::new("settings-port-switch-generation");
    let free = free_port();
    write_control_token(&dir);
    let services = services(
        &dir,
        Some(dir.path().join("desktop.json")),
        DesktopConfig::default(),
        LoadOutcome::Missing,
    );
    services.publish_gateway_status(running_status(&services, 7999));
    let switch_services = Arc::clone(&services);
    let inner = Arc::new(
        FakePortSwitch::new(PortSwitch::Switched {
            from: 7999,
            to: free,
        })
        .with_services(Arc::clone(&switch_services))
        .with_on_switch(move || {
            switch_services.publish_gateway_status(running_status(&switch_services, free));
        }),
    );
    let switch = Arc::new(PostSwitchRestart {
        inner,
        services: Arc::clone(&services),
    });
    let (mut window, page) = open_page(
        cx,
        services.clone(),
        sources(
            Arc::new(FakeAuth::new(Ok(plain_status()), Ok(valid_report()))),
            Arc::new(EchoAccess),
            switch,
            Arc::new(FakePortProbe {
                occupied: HashSet::new(),
            }),
            Arc::new(FakeLoginLaunch::new(false)),
        ),
    );
    render(&mut window);
    click(&mut window, "settings-nav-gateway");
    render(&mut window);
    click(&mut window, "settings-port-input");
    window.update(|window, cx| window.press("ctrl-a", cx));
    window.update(|window, cx| window.input(&free.to_string(), cx));
    click(&mut window, "settings-port-switch");
    window.cx.run_until_parked();
    render(&mut window);

    assert_eq!(services.port.load(Ordering::SeqCst), free);
    assert_eq!(services.gateway_instance_generation(), 3);
    assert!(port_status(&mut window, &page).contains("网关状态已变化"));
    assert!(!port_status(&mut window, &page).contains("已从 7999 切换到"));
}

#[gpui_kit::test]
fn superseded_port_switch_callback_preserves_refreshed_access_and_copy(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    cx.update(|cx| cx.set_reduce_motion(true));
    let dir = TempDir::new("settings-superseded-port-access");
    write_control_token(&dir);
    let services = services(
        &dir,
        Some(dir.path().join("desktop.json")),
        DesktopConfig::default(),
        LoadOutcome::Missing,
    );
    services.publish_gateway_status(running_status(&services, 7999));
    let newer = free_port();
    let attempted = loop {
        let port = free_port();
        if port != newer {
            break port;
        }
    };
    let access = Arc::new(SwitchableEchoAccess::new());
    let switch = Arc::new(FakePortSwitch::new(PortSwitch::Switched {
        from: 7999,
        to: attempted,
    }));
    let (mut window, page) = open_page(
        cx,
        services.clone(),
        sources(
            Arc::new(FakeAuth::new(Ok(plain_status()), Ok(valid_report()))),
            access.clone(),
            switch,
            Arc::new(FakePortProbe {
                occupied: HashSet::new(),
            }),
            Arc::new(FakeLoginLaunch::new(false)),
        ),
    );
    render(&mut window);
    click(&mut window, "settings-nav-gateway");
    render(&mut window);
    assert_eq!(
        label(&mut window, "settings-gateway-address").as_deref(),
        Some("http://127.0.0.1:7999")
    );

    services.publish_gateway_status(running_status(&services, newer));
    window
        .cx
        .update(|cx| page.update(cx, |page, cx| page.refresh_now(cx)));
    window.cx.run_until_parked();
    render(&mut window);
    let newer_address = format!("http://127.0.0.1:{newer}");
    assert_eq!(
        label(&mut window, "settings-gateway-address").as_deref(),
        Some(newer_address.as_str())
    );
    assert_eq!(
        window.update(|window, _| window.find("settings-gateway-copy-button").disabled()),
        None
    );

    access.fail();
    click(&mut window, "settings-port-input");
    window.update(|window, cx| window.press("ctrl-a", cx));
    window.update(|window, cx| window.input(&attempted.to_string(), cx));
    click(&mut window, "settings-port-switch");
    for _ in 0..128 {
        if !window.cx.update(|cx| page.read(cx).switching_port()) {
            break;
        }
        assert!(window.cx.executor().tick());
    }
    assert!(!window.cx.update(|cx| page.read(cx).switching_port()));
    render(&mut window);
    assert_eq!(
        label(&mut window, "settings-gateway-address").as_deref(),
        Some(newer_address.as_str())
    );
    assert_eq!(
        window.update(|window, _| window.find("settings-gateway-copy-button").disabled()),
        None
    );
    assert!(port_status(&mut window, &page).contains(&format!("当前端口为 {newer}")));

    window.cx.run_until_parked();
    render(&mut window);
    assert_eq!(
        label(&mut window, "settings-gateway-address").as_deref(),
        Some(newer_address.as_str())
    );
    click(&mut window, "settings-gateway-copy");
    render(&mut window);
    assert_eq!(
        label(&mut window, "settings-gateway-copy").as_deref(),
        Some("已复制")
    );
    assert_eq!(
        window.update(|_, cx| cx.read_from_clipboard().and_then(|value| value.text())),
        Some(newer_address)
    );
}

fn check_port_switch(cx: &mut TestAppContext, switch_again_before_callback: bool) {
    cx.update(gpui_kit::init);
    cx.update(|cx| cx.set_reduce_motion(true));
    let dir = TempDir::new("settings-port-switch");
    let free = free_port();
    write_control_token(&dir);
    let auth = Arc::new(FakeAuth::new(Ok(plain_status()), Ok(valid_report())));
    let services = services(
        &dir,
        Some(dir.path().join("desktop.json")),
        DesktopConfig::default(),
        LoadOutcome::Missing,
    );
    let switch_services = Arc::clone(&services);
    let switch = Arc::new(
        FakePortSwitch::new(PortSwitch::Switched {
            from: 7999,
            to: free,
        })
        .with_services(Arc::clone(&switch_services))
        .with_on_switch(move || {
            switch_services.publish_gateway_status(running_status(&switch_services, free));
        }),
    );
    let (mut window, page) = open_page(
        cx,
        services.clone(),
        sources(
            auth.clone(),
            Arc::new(EchoAccess),
            switch.clone(),
            Arc::new(FakePortProbe {
                occupied: HashSet::new(),
            }),
            Arc::new(FakeLoginLaunch::new(false)),
        ),
    );
    render(&mut window);
    click(&mut window, "settings-nav-gateway");
    render(&mut window);

    click(&mut window, "settings-port-input");
    window.update(|window, cx| window.press("ctrl-a", cx));
    window.update(|window, cx| window.input(&free.to_string(), cx));
    let before_epoch = services.refresh_epoch();
    click(&mut window, "settings-port-switch");
    if switch_again_before_callback {
        for _ in 0..96 {
            if switch.calls() > 0 {
                break;
            }
            assert!(window.cx.executor().tick());
        }
        assert_eq!(switch.calls(), 1);
        assert_eq!(services.gateway_status().port, free);
        let newer = if free == 41921 { 41922 } else { 41921 };
        let generation = services.publish_gateway_status(running_status(&services, newer));
        window.cx.run_until_parked();
        render(&mut window);
        assert_eq!(services.gateway_instance_generation(), generation);
        assert_eq!(services.gateway_status().port, newer);
        assert_eq!(services.port.load(Ordering::SeqCst), newer);
        assert_eq!(
            window
                .cx
                .update(|cx| page.read(cx).port_input().to_string()),
            newer.to_string()
        );
        assert!(!port_status(&mut window, &page).contains("已从 7999 切换到"));
        return;
    }
    for _ in 0..128 {
        if !window.cx.update(|cx| page.read(cx).switching_port()) {
            break;
        }
        assert!(window.cx.dispatcher.tick(false));
    }
    assert!(!window.cx.update(|cx| page.read(cx).switching_port()));
    assert!(
        window.cx.update(|cx| page.read(cx).access().is_none()),
        "未同步的新快照不能保留旧地址"
    );
    assert_eq!(
        window.update(|window, _| window.find("settings-gateway-copy-button").disabled()),
        Some(true)
    );
    window.cx.run_until_parked();
    render(&mut window);

    assert_eq!(switch.calls(), 1);
    assert_eq!(services.port.load(Ordering::SeqCst), free);
    assert!(services.gateway_running());
    assert!(services.refresh_epoch() > before_epoch);
    assert_eq!(
        window
            .cx
            .update(|cx| page.read(cx).port_input().to_string()),
        free.to_string()
    );
    assert!(port_status(&mut window, &page).contains("已从 7999 切换到"));
    assert!(matches!(
        window.cx.update(|cx| page.read(cx).auth().cloned()),
        Some(AuthRead::Status(_))
    ));
    assert_eq!(
        window
            .cx
            .update(|cx| page.read(cx).access().cloned())
            .and_then(|view| view.address_available.then_some(view.address)),
        Some(format!("http://127.0.0.1:{free}"))
    );
    click(&mut window, "settings-gateway-copy");
    render(&mut window);
    assert_eq!(
        window.update(|_, cx| cx.read_from_clipboard().and_then(|v| v.text())),
        Some(format!("http://127.0.0.1:{free}"))
    );

    services.publish_gateway_status(running_status(&services, free));
    let another = free_port();
    let rejected = Arc::new(FakePortSwitch::new(PortSwitch::Rejected {
        from: free,
        to: another,
        reason: "fixture: 端口冲突".to_string(),
    }));
    let (mut window, page) = open_page(
        cx,
        services.clone(),
        sources(
            auth,
            Arc::new(EchoAccess),
            rejected.clone(),
            Arc::new(FakePortProbe {
                occupied: HashSet::new(),
            }),
            Arc::new(FakeLoginLaunch::new(false)),
        ),
    );
    render(&mut window);
    click(&mut window, "settings-nav-gateway");
    render(&mut window);
    click(&mut window, "settings-port-input");
    window.update(|window, cx| window.press("ctrl-a", cx));
    window.update(|window, cx| window.input(&another.to_string(), cx));
    click(&mut window, "settings-port-switch");
    window.cx.run_until_parked();
    render(&mut window);

    assert_eq!(rejected.calls(), 1);
    assert_eq!(
        services.port.load(Ordering::SeqCst),
        free,
        "冲突时必须保留原端口"
    );
    assert!(services.gateway_running());
    assert!(port_status(&mut window, &page).contains("端口冲突"));
}

#[gpui_kit::test]
fn importing_a_port_disables_copy_until_the_original_instance_is_confirmed(
    cx: &mut TestAppContext,
) {
    cx.update(gpui_kit::init);
    cx.update(|cx| cx.set_reduce_motion(true));
    let dir = TempDir::new("settings-import-copy");
    write_control_token(&dir);
    let path = dir.path().join("desktop.json");
    let original = DesktopConfig::default();
    um_desktop::config::save_to(&path, &original).unwrap();
    let svc = services(&dir, Some(path), original.clone(), LoadOutcome::Missing);
    svc.publish_gateway_status(running_status(&svc, original.model_api_port));
    let next = DesktopConfig {
        model_api_port: free_port(),
        ..original.clone()
    };
    let switch = Arc::new(FakePortSwitch::new(PortSwitch::Rejected {
        from: original.model_api_port,
        to: next.model_api_port,
        reason: "fixture: 端口冲突".into(),
    }));
    let (mut window, page) = open_page(
        cx,
        svc.clone(),
        sources(
            Arc::new(FakeAuth::new(Ok(plain_status()), Ok(valid_report()))),
            Arc::new(EchoAccess),
            switch.clone(),
            Arc::new(FakePortProbe {
                occupied: HashSet::new(),
            }),
            Arc::new(FakeLoginLaunch::new(false)),
        ),
    );
    render(&mut window);
    click(&mut window, "settings-nav-advanced");
    window.cx.run_until_parked();
    render(&mut window);
    let file = dir.path().join("new.json");
    um_desktop::config_migration::export_to(&file, &next).unwrap();
    click(&mut window, "migration-file");
    window.update(|w, cx| w.input(&file.display().to_string(), cx));
    window.cx.run_until_parked();
    render(&mut window);
    click(&mut window, "migration-preview");
    window.cx.run_until_parked();
    render(&mut window);
    click(&mut window, "migration-apply");
    click(&mut window, "settings-nav-gateway");
    render(&mut window);
    assert!(window.cx.update(|cx| page.read(cx).switching_port()));
    assert_eq!(
        label(&mut window, "settings-gateway-address").as_deref(),
        Some("切换中…")
    );
    assert_eq!(
        window.update(|w, _| w.find("settings-gateway-copy-button").disabled()),
        Some(true)
    );
    click_without_render(&mut window, "settings-gateway-copy");
    assert_eq!(
        window.update(|_, cx| cx.read_from_clipboard().and_then(|c| c.text())),
        None
    );
    window.cx.run_until_parked();
    render(&mut window);
    assert_eq!(switch.calls(), 1);
    assert!(!window.cx.update(|cx| page.read(cx).switching_port()));
    assert_eq!(svc.config_snapshot(), original);
    let old = format!("http://127.0.0.1:{}", original.model_api_port);
    assert_eq!(
        label(&mut window, "settings-gateway-address").as_deref(),
        Some(old.as_str())
    );
    click(&mut window, "settings-gateway-copy");
    assert_eq!(
        window.update(|_, cx| cx.read_from_clipboard().and_then(|c| c.text())),
        Some(old)
    );
}

#[gpui_kit::test]
fn migration_port_switch_rejects_a_same_port_replacement_before_switching(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    cx.update(|cx| cx.set_reduce_motion(true));
    let dir = TempDir::new("settings-import-same-port-replacement");
    write_control_token(&dir);
    let (original_port, next_port) = distinct_free_ports();
    let path = dir.path().join("desktop.json");
    let original = DesktopConfig {
        model_api_port: original_port,
        ..Default::default()
    };
    config::save_to(&path, &original).unwrap();
    let (svc, state) = supervised_services(&dir, original.clone(), Some(path.clone()));
    svc.publish_gateway_status(running_status(&svc, original_port));
    let port_switch = SettingsSources::production(Arc::clone(&svc)).port_switch;
    let next = DesktopConfig {
        model_api_port: next_port,
        ..original.clone()
    };
    let auth = Arc::new(FakeAuth::new(Ok(plain_status()), Ok(valid_report())));
    let access = Arc::new(CountingEchoAccess {
        read_calls: AtomicUsize::new(0),
    });
    let (mut window, _page) = open_page(
        cx,
        svc.clone(),
        sources(
            auth,
            access,
            port_switch,
            Arc::new(FakePortProbe {
                occupied: HashSet::new(),
            }),
            Arc::new(FakeLoginLaunch::new(false)),
        ),
    );
    render(&mut window);
    preview_imported_port_config(&mut window, &dir, &next);

    svc.publish_gateway_status(running_status(&svc, original_port));
    let spawns_before = state.spawns.lock().unwrap().len();
    click(&mut window, "migration-apply");
    window.cx.run_until_parked();
    render(&mut window);

    assert_eq!(state.spawns.lock().unwrap().len(), spawns_before);
    assert_eq!(svc.config_snapshot(), original);
    assert_eq!(
        load_config(&path),
        ConfigLoadOutcome::Loaded(original.clone())
    );
    let status = label(&mut window, "migration-status").expect("migration status");
    assert!(status.contains("请重新预览"), "{status}");
    assert!(!status.contains("设置已导入"), "{status}");

    click(&mut window, "migration-preview");
    window.cx.run_until_parked();
    render(&mut window);
    let status = label(&mut window, "migration-status").expect("migration status");
    assert!(status.contains("将更改"), "{status}");
}

#[derive(Clone, Copy)]
enum ImportedPortResult {
    Restored,
    RestoreFailed,
    Switched,
}

fn distinct_free_ports() -> (u16, u16) {
    let (first, held) = occupied_port();
    let second = free_port();
    drop(held);
    (first, second)
}

fn preview_imported_port_config(
    window: &mut VisualTestContext,
    dir: &TempDir,
    next: &DesktopConfig,
) {
    click(window, "settings-nav-advanced");
    window.cx.run_until_parked();
    render(window);
    let file = dir.path().join("new.json");
    um_desktop::config_migration::export_to(&file, next).unwrap();
    click(window, "migration-file");
    window.update(|w, cx| w.input(&file.display().to_string(), cx));
    window.cx.run_until_parked();
    render(window);
    click(window, "migration-preview");
    window.cx.run_until_parked();
    render(window);
}

fn check_imported_port_result(cx: &mut TestAppContext, expected: ImportedPortResult) {
    cx.update(gpui_kit::init);
    cx.update(|cx| cx.set_reduce_motion(true));
    let dir = TempDir::new("settings-import-port-result");
    write_control_token(&dir);
    let (original_port, next_port) = distinct_free_ports();
    let path = dir.path().join("desktop.json");
    let original = DesktopConfig {
        model_api_port: original_port,
        ..Default::default()
    };
    config::save_to(&path, &original).unwrap();
    let svc = services(
        &dir,
        Some(path.clone()),
        original.clone(),
        LoadOutcome::Missing,
    );
    svc.publish_gateway_status(running_status(&svc, original_port));
    let next = DesktopConfig {
        model_api_port: next_port,
        ..original.clone()
    };
    let (
        outcome,
        actual_status,
        expected_port,
        expected_address,
        expected_reads,
        auth_available,
        expected_note,
        required_status,
        forbidden_status,
    ): (
        PortSwitch,
        GatewayStatus,
        u16,
        String,
        usize,
        bool,
        Option<&str>,
        &[&str],
        &[&str],
    ) = match expected {
        ImportedPortResult::Restored => (
            PortSwitch::Restored {
                from: original_port,
                to: next_port,
                reason: "fixture: 新端口不可用".into(),
            },
            running_status(&svc, original_port),
            original_port,
            format!("http://127.0.0.1:{original_port}"),
            2,
            true,
            None,
            &["导入失败", "已恢复"],
            &["设置已导入"],
        ),
        ImportedPortResult::RestoreFailed => (
            PortSwitch::RestoreFailed {
                from: original_port,
                to: next_port,
                reason: "fixture: 新端口启动失败".into(),
                restore_error: "fixture: 旧网关停止失败".into(),
            },
            GatewayStatus {
                state: GatewayState::StopFailed {
                    reason: "fixture: 旧网关停止失败".into(),
                },
                port: next_port,
                base_url: svc.paths.base_url(next_port),
                supervision_log: svc.paths.supervision_log.clone(),
            },
            next_port,
            format!("http://127.0.0.1:{next_port}"),
            1,
            false,
            Some("旧网关停止失败"),
            &["导入失败", "恢复", "失败"],
            &["设置已导入"],
        ),
        ImportedPortResult::Switched => (
            PortSwitch::Switched {
                from: original_port,
                to: next_port,
            },
            running_status(&svc, next_port),
            next_port,
            format!("http://127.0.0.1:{next_port}"),
            2,
            true,
            None,
            &["设置已导入"],
            &["导入失败"],
        ),
    };
    let switch_services = Arc::clone(&svc);
    let hook_status = actual_status;
    let switch = Arc::new(
        FakePortSwitch::new(outcome)
            .with_services(Arc::clone(&switch_services))
            .with_on_switch(move || {
                switch_services.publish_gateway_status(hook_status);
            }),
    );
    let auth = Arc::new(FakeAuth::new(Ok(plain_status()), Ok(valid_report())));
    let access = Arc::new(CountingEchoAccess {
        read_calls: AtomicUsize::new(0),
    });
    let (mut window, page) = open_page(
        cx,
        svc.clone(),
        sources(
            auth.clone(),
            access.clone(),
            switch.clone(),
            Arc::new(FakePortProbe {
                occupied: HashSet::new(),
            }),
            Arc::new(FakeLoginLaunch::new(false)),
        ),
    );
    render(&mut window);
    assert_eq!(auth.read_calls.load(Ordering::SeqCst), 1);
    assert_eq!(access.read_calls.load(Ordering::SeqCst), 1);
    preview_imported_port_config(&mut window, &dir, &next);
    click(&mut window, "migration-apply");
    click(&mut window, "settings-nav-gateway");
    render(&mut window);
    assert!(window.cx.update(|cx| page.read(cx).switching_port()));
    assert_eq!(
        label(&mut window, "settings-gateway-address").as_deref(),
        Some("切换中…")
    );
    assert_eq!(
        window.update(|w, _| w.find("settings-gateway-copy-button").disabled()),
        Some(true)
    );
    click_without_render(&mut window, "settings-gateway-copy");
    assert_eq!(
        window.update(|_, cx| cx.read_from_clipboard().and_then(|c| c.text())),
        None
    );
    window.cx.run_until_parked();
    render(&mut window);
    assert_eq!(switch.calls(), 1);
    assert!(!window.cx.update(|cx| page.read(cx).switching_port()));
    assert_eq!(auth.read_calls.load(Ordering::SeqCst), expected_reads);
    assert_eq!(access.read_calls.load(Ordering::SeqCst), expected_reads);
    assert_eq!(
        label(&mut window, "settings-gateway-address").as_deref(),
        Some(expected_address.as_str())
    );
    assert_eq!(
        window
            .cx
            .update(|cx| page.read(cx).port_input().to_string()),
        expected_port.to_string()
    );
    assert_eq!(
        window.update(|w, _| w.find("settings-gateway-copy-button").disabled()),
        None
    );
    let access_view = window
        .cx
        .update(|cx| page.read(cx).access().cloned())
        .expect("actual access view");
    assert!(access_view.address_available);
    assert_eq!(access_view.address, expected_address);
    if let Some(note) = expected_note {
        assert!(
            access_view.address_note.contains(note),
            "{}",
            access_view.address_note
        );
    } else {
        assert!(
            access_view.address_note.is_empty(),
            "{}",
            access_view.address_note
        );
    }
    let auth_view = window
        .cx
        .update(|cx| page.read(cx).auth().cloned())
        .expect("actual auth view");
    if auth_available {
        assert!(matches!(auth_view, AuthRead::Status(_)));
    } else {
        assert!(matches!(auth_view, AuthRead::Unavailable(_)));
    }
    if matches!(expected, ImportedPortResult::Switched) {
        assert_eq!(svc.config_snapshot(), next);
        assert_eq!(load_config(&path), ConfigLoadOutcome::Loaded(next));
    } else {
        assert_eq!(svc.config_snapshot(), original);
        assert_eq!(load_config(&path), ConfigLoadOutcome::Loaded(original));
    }
    click(&mut window, "settings-gateway-copy");
    render(&mut window);
    assert_eq!(
        window.update(|_, cx| cx.read_from_clipboard().and_then(|c| c.text())),
        Some(expected_address)
    );
    click(&mut window, "settings-nav-advanced");
    render(&mut window);
    let status = label(&mut window, "migration-status").expect("migration status");
    for needle in required_status {
        assert!(status.contains(needle), "{status}");
    }
    for needle in forbidden_status {
        assert!(!status.contains(needle), "{status}");
    }
}

#[gpui_kit::test]
fn importing_a_port_after_restart_refreshes_reads_and_copy(cx: &mut TestAppContext) {
    check_imported_port_result(cx, ImportedPortResult::Restored);
}

#[gpui_kit::test]
fn importing_a_port_when_restore_fails_refreshes_actual_instance(cx: &mut TestAppContext) {
    check_imported_port_result(cx, ImportedPortResult::RestoreFailed);
}

#[gpui_kit::test]
fn importing_a_switched_port_refreshes_reads_and_copy(cx: &mut TestAppContext) {
    check_imported_port_result(cx, ImportedPortResult::Switched);
}

fn check_same_generation_import_reads(
    cx: &mut TestAppContext,
    unchanged: bool,
    refresh_during_switch: bool,
) {
    let dir = TempDir::new("settings-import-same-generation");
    write_control_token(&dir);
    let (original_port, next_port) = distinct_free_ports();
    let path = dir.path().join("desktop.json");
    let original = DesktopConfig {
        model_api_port: original_port,
        ..Default::default()
    };
    config::save_to(&path, &original).unwrap();
    let svc = services(&dir, Some(path), original.clone(), LoadOutcome::Missing);
    svc.publish_gateway_status(running_status(&svc, original_port));
    let next = DesktopConfig {
        model_api_port: next_port,
        ..original.clone()
    };
    let outcome = if unchanged {
        PortSwitch::Unchanged {
            port: original_port,
        }
    } else {
        PortSwitch::Rejected {
            from: original_port,
            to: next_port,
            reason: "fixture: 端口冲突".into(),
        }
    };
    let switch = Arc::new(FakePortSwitch::new(outcome));
    let auth = Arc::new(FakeAuth::new(Ok(plain_status()), Ok(valid_report())));
    let access = Arc::new(CountingEchoAccess {
        read_calls: AtomicUsize::new(0),
    });
    let (mut window, page) = open_page(
        cx,
        svc.clone(),
        sources(
            auth.clone(),
            access.clone(),
            switch.clone(),
            Arc::new(FakePortProbe {
                occupied: HashSet::new(),
            }),
            Arc::new(FakeLoginLaunch::new(false)),
        ),
    );
    render(&mut window);
    assert_eq!(auth.read_calls.load(Ordering::SeqCst), 1);
    assert_eq!(access.read_calls.load(Ordering::SeqCst), 1);
    preview_imported_port_config(&mut window, &dir, &next);
    click(&mut window, "migration-apply");
    click(&mut window, "settings-nav-gateway");
    render(&mut window);
    assert!(window.cx.update(|cx| page.read(cx).switching_port()));
    assert_eq!(
        label(&mut window, "settings-gateway-address").as_deref(),
        Some("切换中…")
    );
    assert_eq!(
        window.update(|w, _| w.find("settings-gateway-copy-button").disabled()),
        Some(true)
    );
    if refresh_during_switch {
        window
            .cx
            .update(|cx| page.update(cx, |page, cx| page.refresh_now(cx)));
    }
    window.cx.run_until_parked();
    render(&mut window);
    assert_eq!(switch.calls(), 1);
    assert!(!window.cx.update(|cx| page.read(cx).switching_port()));
    let expected_reads = 1 + usize::from(refresh_during_switch);
    assert_eq!(
        auth.read_calls.load(Ordering::SeqCst),
        expected_reads,
        "同代端口切换不得替换已完成或在途的认证读取"
    );
    assert_eq!(
        access.read_calls.load(Ordering::SeqCst),
        expected_reads,
        "同代端口切换不得替换已完成或在途的接入读取"
    );
    let old = format!("http://127.0.0.1:{original_port}");
    assert_eq!(
        label(&mut window, "settings-gateway-address").as_deref(),
        Some(old.as_str())
    );
    assert_eq!(
        window.update(|w, _| w.find("settings-gateway-copy-button").disabled()),
        None
    );
    assert_eq!(svc.config_snapshot(), original);
    click(&mut window, "settings-gateway-copy");
    render(&mut window);
    assert_eq!(
        window.update(|_, cx| cx.read_from_clipboard().and_then(|c| c.text())),
        Some(old)
    );
    click(&mut window, "settings-nav-advanced");
    render(&mut window);
    assert!(label(&mut window, "migration-status")
        .expect("migration status")
        .contains("导入失败"));
}

#[gpui_kit::test]
fn importing_a_same_generation_port_keeps_completed_and_in_flight_reads(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    cx.update(|cx| cx.set_reduce_motion(true));
    for unchanged in [false, true] {
        for refresh_during_switch in [false, true] {
            check_same_generation_import_reads(cx, unchanged, refresh_during_switch);
        }
    }
}

#[gpui_kit::test]
fn port_switch_click_disables_copy_before_and_after_publish(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    cx.update(|cx| cx.set_reduce_motion(true));
    let dir = TempDir::new("settings-port-switch-copy");
    let free = free_port();
    write_control_token(&dir);
    let services = services(
        &dir,
        Some(dir.path().join("desktop.json")),
        DesktopConfig::default(),
        LoadOutcome::Missing,
    );
    services.publish_gateway_status(running_status(&services, 7999));
    let switch_services = Arc::clone(&services);
    let switch = Arc::new(
        FakePortSwitch::new(PortSwitch::Switched {
            from: 7999,
            to: free,
        })
        .with_services(Arc::clone(&switch_services))
        .with_on_switch(move || {
            switch_services.publish_gateway_status(running_status(&switch_services, free));
        }),
    );
    let (mut window, page) = open_page(
        cx,
        services.clone(),
        sources(
            Arc::new(FakeAuth::new(Ok(plain_status()), Ok(valid_report()))),
            Arc::new(EchoAccess),
            switch.clone(),
            Arc::new(FakePortProbe {
                occupied: HashSet::new(),
            }),
            Arc::new(FakeLoginLaunch::new(false)),
        ),
    );
    render(&mut window);
    click(&mut window, "settings-nav-gateway");
    render(&mut window);
    let old_address = "http://127.0.0.1:7999";
    assert_eq!(
        label(&mut window, "settings-gateway-address").as_deref(),
        Some(old_address)
    );
    assert_eq!(
        window.update(|window, _| window.find("settings-gateway-copy-button").disabled()),
        None
    );

    click(&mut window, "settings-port-input");
    window.update(|window, cx| window.press("ctrl-a", cx));
    window.update(|window, cx| window.input(&free.to_string(), cx));
    click(&mut window, "settings-port-switch");
    render(&mut window);
    assert!(window.cx.update(|cx| page.read(cx).switching_port()));
    assert_eq!(
        label(&mut window, "settings-gateway-address").as_deref(),
        Some("切换中…")
    );
    assert_eq!(
        window.update(|window, _| window.find("settings-gateway-copy-button").disabled()),
        Some(true)
    );
    click_without_render(&mut window, "settings-gateway-copy");
    render(&mut window);
    assert_eq!(
        window.update(|_, cx| cx.read_from_clipboard().and_then(|value| value.text())),
        None,
        "切换中点击复制不得写入旧地址"
    );

    for _ in 0..128 {
        if switch.calls() > 0 && services.gateway_status().port == free {
            break;
        }
        assert!(window.cx.executor().tick());
    }
    assert_eq!(switch.calls(), 1);
    assert_eq!(services.gateway_status().port, free);
    render(&mut window);
    assert!(window.cx.update(|cx| page.read(cx).switching_port()));
    assert_eq!(
        label(&mut window, "settings-gateway-address").as_deref(),
        Some("切换中…")
    );
    assert_eq!(
        window.update(|window, _| window.find("settings-gateway-copy-button").disabled()),
        Some(true)
    );
    click_without_render(&mut window, "settings-gateway-copy");
    render(&mut window);
    assert_eq!(
        window.update(|_, cx| cx.read_from_clipboard().and_then(|value| value.text())),
        None,
        "新实例已发布但完成回调未处理时不得复制旧地址"
    );

    window.cx.run_until_parked();
    render(&mut window);
    let new_address = format!("http://127.0.0.1:{free}");
    assert!(!window.cx.update(|cx| page.read(cx).switching_port()));
    assert_eq!(
        label(&mut window, "settings-gateway-address").as_deref(),
        Some(new_address.as_str())
    );
    assert_eq!(
        window.update(|window, _| window.find("settings-gateway-copy-button").disabled()),
        None
    );
    click(&mut window, "settings-gateway-copy");
    render(&mut window);
    assert_eq!(
        window.update(|_, cx| cx.read_from_clipboard().and_then(|value| value.text())),
        Some(new_address)
    );
}

#[gpui_kit::test]
fn same_generation_rejected_keeps_completed_reads_and_copy(cx: &mut TestAppContext) {
    check_preserved_reads(cx, false, false);
}

#[gpui_kit::test]
fn rejected_same_instance_preserves_in_flight_reads(cx: &mut TestAppContext) {
    check_preserved_reads(cx, false, true);
}

#[gpui_kit::test]
fn unchanged_switch_restores_copy_without_rereading(cx: &mut TestAppContext) {
    check_preserved_reads(cx, true, false);
}

fn check_preserved_reads(cx: &mut TestAppContext, unchanged: bool, refresh: bool) {
    cx.update(gpui_kit::init);
    cx.update(|cx| cx.set_reduce_motion(true));
    let dir = TempDir::new("settings-same-instance-switch");
    write_control_token(&dir);
    let services = services(
        &dir,
        Some(dir.path().join("desktop.json")),
        DesktopConfig::default(),
        LoadOutcome::Missing,
    );
    services.publish_gateway_status(running_status(&services, 7999));
    let auth = Arc::new(FakeAuth::new(Ok(plain_status()), Ok(valid_report())));
    let access = Arc::new(CountingEchoAccess {
        read_calls: AtomicUsize::new(0),
    });
    let attempted = free_port();
    let (outcome, message) = if unchanged {
        (PortSwitch::Unchanged { port: 7999 }, "端口未变化")
    } else {
        (
            PortSwitch::Rejected {
                from: 7999,
                to: attempted,
                reason: "端口冲突".into(),
            },
            "端口冲突",
        )
    };
    let switch = Arc::new(FakePortSwitch::new(outcome));
    let (mut window, page) = open_page(
        cx,
        services.clone(),
        sources(
            auth.clone(),
            access.clone(),
            switch.clone(),
            Arc::new(FakePortProbe {
                occupied: HashSet::new(),
            }),
            Arc::new(FakeLoginLaunch::new(false)),
        ),
    );
    render(&mut window);
    click(&mut window, "settings-nav-gateway");
    render(&mut window);
    assert_eq!(auth.read_calls.load(Ordering::SeqCst), 1);
    assert_eq!(access.read_calls.load(Ordering::SeqCst), 1);
    let address = "http://127.0.0.1:7999";
    assert_eq!(
        label(&mut window, "settings-gateway-address").as_deref(),
        Some(address)
    );
    assert_eq!(
        window.update(|window, _| window.find("settings-gateway-copy-button").disabled()),
        None
    );

    click(&mut window, "settings-port-input");
    window.update(|window, cx| window.press("ctrl-a", cx));
    window.update(|window, cx| window.input(&attempted.to_string(), cx));
    click(&mut window, "settings-port-switch");
    render(&mut window);
    assert!(window.cx.update(|cx| page.read(cx).switching_port()));
    assert_eq!(
        label(&mut window, "settings-gateway-address").as_deref(),
        Some("切换中…")
    );
    assert_eq!(
        window.update(|window, _| window.find("settings-gateway-copy-button").disabled()),
        Some(true)
    );

    // A manual refresh can be queued before the supervisor callback. The
    // ongoing reads must finish and publish once, without replacement.
    if refresh {
        window
            .cx
            .update(|cx| page.update(cx, |p, cx| p.refresh_now(cx)));
    }
    window.cx.run_until_parked();
    render(&mut window);
    assert_eq!(switch.calls(), 1);
    let expected = 1 + usize::from(refresh);
    assert_eq!(auth.read_calls.load(Ordering::SeqCst), expected);
    assert_eq!(access.read_calls.load(Ordering::SeqCst), expected);
    assert!(!window.cx.update(|cx| page.read(cx).switching_port()));
    assert!(window.cx.update(|cx| page.read(cx).auth().is_some()));
    assert_eq!(
        window
            .cx
            .update(|cx| page.read(cx).access().map(|v| v.address.clone())),
        Some(address.to_string())
    );
    assert_eq!(
        label(&mut window, "settings-gateway-address").as_deref(),
        Some(address)
    );
    assert_eq!(
        window.update(|window, _| window.find("settings-gateway-copy-button").disabled()),
        None
    );
    assert!(port_status(&mut window, &page).contains(message));
    click(&mut window, "settings-gateway-copy");
    render(&mut window);
    assert_eq!(
        window.update(|_, cx| cx.read_from_clipboard().and_then(|value| value.text())),
        Some(address.to_string())
    );
}

#[gpui_kit::test]
fn an_occupied_port_is_rejected_before_the_switch_starts(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    cx.update(|cx| cx.set_reduce_motion(true));
    let dir = TempDir::new("settings-port-occupied");
    let (port, _listener) = occupied_port();
    let switch = Arc::new(FakePortSwitch::new(PortSwitch::Unchanged { port: 7999 }));
    let services = services(&dir, None, DesktopConfig::default(), LoadOutcome::Missing);
    let (mut window, page) = open_page(
        cx,
        services,
        sources(
            Arc::new(FakeAuth::new(
                Err("fixture: 认证状态不参与本测试".into()),
                Err("fixture: 核验不参与本测试".into()),
            )),
            Arc::new(FakeAccess {
                payload: Err("fixture: 接入信息不参与本测试".into()),
            }),
            switch.clone(),
            Arc::new(FakePortProbe {
                occupied: HashSet::new(),
            }),
            Arc::new(FakeLoginLaunch::new(false)),
        ),
    );
    render(&mut window);
    click(&mut window, "settings-nav-gateway");
    render(&mut window);

    click(&mut window, "settings-port-input");
    window.update(|window, cx| window.press("ctrl-a", cx));
    window.update(|window, cx| window.input(&port.to_string(), cx));
    click(&mut window, "settings-port-switch");
    window.cx.run_until_parked();
    render(&mut window);

    assert_eq!(switch.calls(), 0, "占用端口不能进入 supervisor");
    assert!(port_status(&mut window, &page).contains("已被占用"));
    assert_eq!(
        window
            .cx
            .update(|cx| page.read(cx).port_input().to_string()),
        port.to_string()
    );
}

#[gpui_kit::test]
fn the_access_config_entry_reuses_the_client_access_modal(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    cx.update(|cx| cx.set_reduce_motion(true));
    let dir = TempDir::new("settings-access-modal");
    let services = services(&dir, None, DesktopConfig::default(), LoadOutcome::Missing);
    let (mut window, _page) = open_page(
        cx,
        services,
        sources(
            Arc::new(FakeAuth::new(
                Err("fixture: 认证状态不参与本测试".into()),
                Err("fixture: 核验不参与本测试".into()),
            )),
            Arc::new(FakeAccess {
                payload: Ok(json!({
                    "base_url": "http://127.0.0.1:7999/v1",
                    "port": 7999,
                    "protocol": "openai-compatible",
                    "protocol_path": "/v1",
                    "hints": [],
                })),
            }),
            Arc::new(FakePortSwitch::new(PortSwitch::Unchanged { port: 7999 })),
            Arc::new(FakePortProbe {
                occupied: HashSet::new(),
            }),
            Arc::new(FakeLoginLaunch::new(false)),
        ),
    );
    render(&mut window);
    click(&mut window, "settings-nav-gateway");
    render(&mut window);

    click(&mut window, "settings-access-config");
    render(&mut window);
    assert!(visible(&mut window, "settings-access-modal-overlay"));
    assert!(visible(&mut window, "access-modal"));
    click(&mut window, "settings-access-modal-close");
    render(&mut window);
    assert!(window.update(|window, _| window.try_find("settings-access-modal-overlay").is_none()));
}

#[test]
fn the_system_accent_conversion_drops_alpha_and_keeps_the_hue() {
    let red = theme::accent_color_from_argb(0xFFFF0000);
    let blue = theme::accent_color_from_argb(0xFF0078D4);
    assert_eq!(red.a, 1.0);
    assert_eq!(blue.a, 1.0);
    assert!(red.h < 0.05 || red.h > 0.95, "{red:?}");
    assert!((0.5..0.65).contains(&blue.h), "{blue:?}");
}

#[gpui_kit::test]
fn the_inline_access_modal_follows_a_switched_port(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    cx.update(|cx| cx.set_reduce_motion(true));
    let dir = TempDir::new("settings-access-port");
    let free = free_port();
    write_control_token(&dir);
    let services = services(&dir, None, DesktopConfig::default(), LoadOutcome::Missing);
    let switch_services = Arc::clone(&services);
    let switch = Arc::new(
        FakePortSwitch::new(PortSwitch::Switched {
            from: 7999,
            to: free,
        })
        .with_services(Arc::clone(&switch_services))
        .with_on_switch(move || {
            switch_services.publish_gateway_status(running_status(&switch_services, free));
        }),
    );
    let (mut window, _page) = open_page(
        cx,
        services.clone(),
        sources(
            Arc::new(FakeAuth::new(Ok(plain_status()), Ok(valid_report()))),
            Arc::new(EchoAccess),
            switch,
            Arc::new(FakePortProbe {
                occupied: HashSet::new(),
            }),
            Arc::new(FakeLoginLaunch::new(false)),
        ),
    );
    render(&mut window);
    click(&mut window, "settings-nav-gateway");
    render(&mut window);

    click(&mut window, "settings-access-config");
    render(&mut window);
    assert_eq!(
        label(&mut window, "access-modal-address").as_deref(),
        Some("http://127.0.0.1:7999")
    );
    click(&mut window, "settings-access-modal-close");
    render(&mut window);

    click(&mut window, "settings-port-input");
    window.update(|window, cx| window.press("ctrl-a", cx));
    window.update(|window, cx| window.input(&free.to_string(), cx));
    click(&mut window, "settings-port-switch");
    window.cx.run_until_parked();
    render(&mut window);

    click(&mut window, "settings-access-config");
    render(&mut window);
    assert_eq!(
        label(&mut window, "access-modal-address").as_deref(),
        Some(format!("http://127.0.0.1:{free}").as_str())
    );
}

#[gpui_kit::test]
fn the_port_audit_dialog_is_opened_on_demand(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    cx.update(|cx| cx.set_reduce_motion(true));
    let dir = TempDir::new("settings-port-audit");
    let services = services(&dir, None, DesktopConfig::default(), LoadOutcome::Missing);
    let (mut window, page) = open_page(
        cx,
        services,
        sources(
            Arc::new(FakeAuth::new(
                Err("fixture: 认证状态不参与本测试".into()),
                Err("fixture: 核验不参与本测试".into()),
            )),
            Arc::new(FakeAccess {
                payload: Err("fixture: 接入信息不参与本测试".into()),
            }),
            Arc::new(FakePortSwitch::new(PortSwitch::Unchanged { port: 7999 })),
            Arc::new(FakePortProbe {
                occupied: HashSet::from([8000]),
            }),
            Arc::new(FakeLoginLaunch::new(false)),
        ),
    );
    render(&mut window);
    click(&mut window, "settings-nav-gateway");
    render(&mut window);

    assert!(
        window.update(|window, _| window.try_find("settings-port-audit-row-7999").is_none()),
        "端口审计不能常驻设置页"
    );
    click(&mut window, "settings-port-audit");
    window.cx.run_until_parked();
    render(&mut window);
    render(&mut window);

    assert!(
        window
            .cx
            .update(|cx| page.read(cx).port_audit_rows().is_some()),
        "点击端口审计必须读取读数"
    );
    assert!(visible(&mut window, "settings-port-audit-overlay"));
    let own = label(&mut window, "settings-port-audit-row-7999").unwrap_or_default();
    assert!(own.contains("本实例"), "{own}");
    let occupied = label(&mut window, "settings-port-audit-row-8000").unwrap_or_default();
    assert!(occupied.contains("已占用"), "{occupied}");

    click(&mut window, "settings-port-audit-close");
    render(&mut window);
    render(&mut window);
    assert!(
        window.update(|window, _| window.try_find("settings-port-audit-row-7999").is_none()),
        "关闭后端口审计必须消失"
    );
}

#[gpui_kit::test]
fn launch_at_login_switch_persists_the_choice(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    cx.update(|cx| cx.set_reduce_motion(true));
    let dir = TempDir::new("settings-launch");
    let config_path = dir.path().join("desktop.json");
    let services = services(
        &dir,
        Some(config_path.clone()),
        DesktopConfig::default(),
        LoadOutcome::Missing,
    );
    let launch = Arc::new(FakeLoginLaunch::new(false));
    let (mut window, page) = open_page(
        cx,
        services,
        sources(
            Arc::new(FakeAuth::new(
                Err("fixture: 认证状态不参与本测试".into()),
                Err("fixture: 核验不参与本测试".into()),
            )),
            Arc::new(FakeAccess {
                payload: Err("fixture: 接入信息不参与本测试".into()),
            }),
            Arc::new(FakePortSwitch::new(PortSwitch::Unchanged { port: 7999 })),
            Arc::new(FakePortProbe {
                occupied: HashSet::new(),
            }),
            launch.clone(),
        ),
    );
    render(&mut window);
    assert_eq!(
        window.cx.update(|cx| page.read(cx).launch_enabled()),
        Some(false)
    );

    click(&mut window, "settings-launch-at-login");
    window.cx.run_until_parked();
    render(&mut window);

    assert!(launch.enabled());
    assert_eq!(launch.set_calls().len(), 1);
    assert!(launch.set_calls()[0].0);
    assert!(!launch.set_calls()[0].1.as_os_str().is_empty());
    match load_config(&config_path) {
        ConfigLoadOutcome::Loaded(config) => assert!(config.settings.launch_at_login),
        other => panic!("saved config must load, got {other:?}"),
    }
}

#[gpui_kit::test]
fn appearance_controls_apply_immediately_and_persist(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    cx.update(|cx| cx.set_reduce_motion(true));
    let dir = TempDir::new("settings-appearance");
    let config_path = dir.path().join("desktop.json");
    let services = services(
        &dir,
        Some(config_path.clone()),
        DesktopConfig::default(),
        LoadOutcome::Missing,
    );
    let (mut window, _page) = open_page(
        cx,
        services,
        sources(
            Arc::new(FakeAuth::new(
                Err("fixture: 认证状态不参与本测试".into()),
                Err("fixture: 核验不参与本测试".into()),
            )),
            Arc::new(FakeAccess {
                payload: Err("fixture: 接入信息不参与本测试".into()),
            }),
            Arc::new(FakePortSwitch::new(PortSwitch::Unchanged { port: 7999 })),
            Arc::new(FakePortProbe {
                occupied: HashSet::new(),
            }),
            Arc::new(FakeLoginLaunch::new(false)),
        ),
    );
    render(&mut window);
    click(&mut window, "settings-nav-appearance");
    render(&mut window);

    click(&mut window, "settings-theme-dark-button");
    render(&mut window);
    assert!(window.cx.update(|cx| Theme::global(cx).is_dark()));

    click(&mut window, "settings-accent-system-button");
    click(&mut window, "settings-reduce-transparency");
    click(&mut window, "settings-sidebar-icons-button");
    click(&mut window, "settings-nav-general");
    render(&mut window);
    click(&mut window, "settings-auto-refresh-15-button");
    window.cx.run_until_parked();
    render(&mut window);

    let loaded = match load_config(&config_path) {
        ConfigLoadOutcome::Loaded(config) => config,
        other => panic!("saved config must load, got {other:?}"),
    };
    assert_eq!(loaded.theme, ThemeMode::Dark);
    assert_eq!(loaded.settings.accent, AccentMode::System);
    assert!(loaded.settings.reduce_transparency);
    assert_eq!(loaded.settings.sidebar, SidebarMode::IconsOnly);
    assert_eq!(loaded.settings.auto_refresh, AutoRefresh::Fifteen);
}

#[gpui_kit::test]
fn exporting_usage_writes_the_default_csv(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    cx.update(|cx| cx.set_reduce_motion(true));
    let dir = TempDir::new("settings-export");
    let ledger = dir.path().join("instance").join("usage.jsonl");
    std::fs::create_dir_all(ledger.parent().unwrap()).expect("create instance");
    std::fs::write(
        &ledger,
        format!(
            "{}\n",
            json!({
                "time": "2026-12-10T12:00:00+08:00",
                "service": "chat2api",
                "model": "fixture-model",
                "stream": true,
                "status": "ok",
                "input_tokens": 10,
                "output_tokens": 2,
                "cached_input_tokens": 0,
                "cache_report_status": "reported",
                "reasoning_tokens": 0,
                "total_tokens": 12,
                "estimated": false,
                "duration_ms": 1200,
                "first_token_ms": 100,
                "usage_source": "upstream",
                "protocol": "chat",
                "key_id": null,
                "request_id": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
                "attribution": "absent",
            })
        ),
    )
    .expect("write ledger");
    let config = DesktopConfig {
        settings: Settings {
            usage_range: TimeRange::All,
            ..Settings::default()
        },
        ..DesktopConfig::default()
    };
    let services = services(&dir, None, config, LoadOutcome::Missing);
    let (mut window, _page) = open_page(
        cx,
        services,
        sources(
            Arc::new(FakeAuth::new(
                Err("fixture: 认证状态不参与本测试".into()),
                Err("fixture: 核验不参与本测试".into()),
            )),
            Arc::new(FakeAccess {
                payload: Err("fixture: 接入信息不参与本测试".into()),
            }),
            Arc::new(FakePortSwitch::new(PortSwitch::Unchanged { port: 7999 })),
            Arc::new(FakePortProbe {
                occupied: HashSet::new(),
            }),
            Arc::new(FakeLoginLaunch::new(false)),
        ),
    );
    render(&mut window);
    click(&mut window, "settings-nav-data");
    render(&mut window);

    assert_eq!(
        label(&mut window, "settings-export-menu").as_deref(),
        Some("选择要导出的数据")
    );
    window.update(|w, _| {
        let path = w.find("settings-export-path").bounds();
        let menu = w.find("settings-export-menu").bounds();
        assert!(
            path.center().y >= menu.top() && path.center().y <= menu.bottom(),
            "查看目录应和导出菜单同一行"
        );
    });
    assert!(window.update(|w, _| w.try_find("settings-export-usage").is_none()));
    click(&mut window, "settings-export-menu");
    render(&mut window);
    assert_eq!(
        label(&mut window, "inventory-export").as_deref(),
        Some("导出本实例全部脱敏记录为 JSON")
    );
    press(&mut window, "escape");
    assert!(!dir.path().join("instance/exports/usage.csv").exists());
    assert!(!dir.path().join("instance/exports/records.json").exists());
    click(&mut window, "settings-export-menu");
    render(&mut window);
    assert_eq!(
        label(&mut window, "settings-export-usage").as_deref(),
        Some("导出全部用量为 CSV")
    );
    window.update(|w, cx| {
        w.click("settings-export-usage", cx);
        w.render_frame(cx);
        assert!(w.find("settings-export-usage-progress").visible());
        assert_eq!(w.find("settings-export-usage").label(), Some("取消导出"));
        w.click("settings-export-usage", cx);
    });
    window.cx.run_until_parked();
    render(&mut window);
    assert!(label(&mut window, "settings-export-status")
        .unwrap()
        .contains("已取消"));
    assert!(!dir.path().join("instance/exports/usage.csv").exists());
    click(&mut window, "settings-export-menu");
    render(&mut window);
    click(&mut window, "settings-export-usage");
    window.cx.run_until_parked();
    render(&mut window);

    let path = dir
        .path()
        .join("instance")
        .join("exports")
        .join("usage.csv");
    assert!(path.exists(), "默认导出路径必须写入 exports/usage.csv");
    let text = std::fs::read_to_string(&path).expect("read csv");
    assert!(text.starts_with("时间,Token,请求数"), "{text}");
    assert!(label(&mut window, "settings-export-status")
        .unwrap_or_default()
        .contains("已导出"));
}

#[gpui_kit::test]
fn the_export_dir_input_persists_and_the_export_button_uses_it(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    cx.update(|cx| cx.set_reduce_motion(true));
    let dir = TempDir::new("settings-export-dir");
    let config_path = dir.path().join("Chat2API").join("desktop.json");
    let ledger = dir.path().join("instance").join("usage.jsonl");
    std::fs::create_dir_all(ledger.parent().unwrap()).expect("create instance");
    std::fs::write(
        &ledger,
        format!(
            "{}\n",
            json!({
                "time": "2026-12-10T12:00:00+08:00",
                "service": "chat2api",
                "model": "fixture-model",
                "stream": true,
                "status": "ok",
                "input_tokens": 10,
                "output_tokens": 2,
                "cached_input_tokens": 0,
                "cache_report_status": "reported",
                "reasoning_tokens": 0,
                "total_tokens": 12,
                "estimated": false,
                "duration_ms": 1200,
                "first_token_ms": 100,
                "usage_source": "upstream",
                "protocol": "chat",
                "key_id": null,
                "request_id": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
                "attribution": "absent",
            })
        ),
    )
    .expect("write ledger");
    let config = DesktopConfig {
        settings: Settings {
            usage_range: TimeRange::All,
            ..Settings::default()
        },
        ..DesktopConfig::default()
    };
    let services = services(
        &dir,
        Some(config_path.clone()),
        config,
        LoadOutcome::Missing,
    );
    let (mut window, _page) = open_page(
        cx,
        services.clone(),
        sources(
            Arc::new(FakeAuth::new(
                Err("fixture: 认证状态不参与本测试".into()),
                Err("fixture: 核验不参与本测试".into()),
            )),
            Arc::new(FakeAccess {
                payload: Err("fixture: 接入信息不参与本测试".into()),
            }),
            Arc::new(FakePortSwitch::new(PortSwitch::Unchanged { port: 7999 })),
            Arc::new(FakePortProbe {
                occupied: HashSet::new(),
            }),
            Arc::new(FakeLoginLaunch::new(false)),
        ),
    );
    render(&mut window);
    click(&mut window, "settings-nav-data");
    render(&mut window);

    let custom = dir.path().join("custom-exports");
    click(&mut window, "settings-export-dir-input");
    window.update(|window, cx| window.input(&custom.display().to_string(), cx));
    click(&mut window, "settings-export-dir-save");
    window.cx.run_until_parked();
    render(&mut window);

    let loaded = match load_config(&config_path) {
        ConfigLoadOutcome::Loaded(config) => config,
        other => panic!("the saved export dir must load, got {other:?}"),
    };
    assert_eq!(loaded.settings.export_dir, Some(custom.clone()));
    assert_eq!(
        config::usage_export_path(&loaded, &services.paths.instance_dir),
        custom.join("usage.csv")
    );
    assert!(label(&mut window, "settings-export-status")
        .unwrap_or_default()
        .contains("导出目录已设为"));

    click(&mut window, "settings-export-menu");
    render(&mut window);
    click(&mut window, "settings-export-usage");
    window.cx.run_until_parked();
    render(&mut window);
    assert!(
        custom.join("usage.csv").exists(),
        "the export button must follow the saved export directory"
    );
}

#[gpui_kit::test]
fn an_unusable_export_dir_keeps_the_old_setting_and_shows_the_reason(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    cx.update(|cx| cx.set_reduce_motion(true));
    let dir = TempDir::new("settings-export-dir-bad");
    let config_path = dir.path().join("Chat2API").join("desktop.json");
    config::save_to(&config_path, &DesktopConfig::default()).expect("seed config");
    let blocked = dir.path().join("blocked-file");
    std::fs::write(&blocked, "not a directory").expect("write blocking file");
    let services = services(
        &dir,
        Some(config_path.clone()),
        DesktopConfig::default(),
        LoadOutcome::Missing,
    );
    let (mut window, _page) = open_page(
        cx,
        services,
        sources(
            Arc::new(FakeAuth::new(
                Err("fixture: 认证状态不参与本测试".into()),
                Err("fixture: 核验不参与本测试".into()),
            )),
            Arc::new(FakeAccess {
                payload: Err("fixture: 接入信息不参与本测试".into()),
            }),
            Arc::new(FakePortSwitch::new(PortSwitch::Unchanged { port: 7999 })),
            Arc::new(FakePortProbe {
                occupied: HashSet::new(),
            }),
            Arc::new(FakeLoginLaunch::new(false)),
        ),
    );
    render(&mut window);
    click(&mut window, "settings-nav-data");
    render(&mut window);

    let unusable = blocked.join("child");
    click(&mut window, "settings-export-dir-input");
    window.update(|window, cx| window.input(&unusable.display().to_string(), cx));
    click(&mut window, "settings-export-dir-save");
    window.cx.run_until_parked();
    render(&mut window);

    assert!(
        label(&mut window, "settings-export-status")
            .unwrap_or_default()
            .contains("无法使用导出目录"),
        "{:?}",
        label(&mut window, "settings-export-status")
    );
    let loaded = match load_config(&config_path) {
        ConfigLoadOutcome::Loaded(config) => config,
        other => panic!("the seeded config must load, got {other:?}"),
    };
    assert_eq!(
        loaded.settings.export_dir, None,
        "an unusable export directory must not be saved"
    );
}

#[test]
fn the_usage_range_maps_to_the_export_helper() {
    for (range, expected) in [
        (TimeRange::Today, Range::Today),
        (TimeRange::Day, Range::Day),
        (TimeRange::Week, Range::Week),
        (TimeRange::Month, Range::Month),
        (TimeRange::All, Range::All),
    ] {
        assert_eq!(Range::from_index(range.index()), expected);
    }
}

#[test]
fn notification_targets_only_manual_takeover_or_duo_wait() {
    let manual = auth_status("umpass_prefill_missing", None);
    let duo = auth_status("duo_prompt_waiting", Some("awaiting_duo"));
    let valid = AuthStatus {
        round: None,
        state: AuthState::Valid,
        label: "认证有效".to_string(),
        error: None,
        manual_reason: None,
        phase: None,
        detail: None,
    };
    let logging_in = AuthStatus {
        round: None,
        state: AuthState::LoggingIn,
        label: "登录中".to_string(),
        error: None,
        manual_reason: None,
        phase: None,
        detail: None,
    };

    assert!(um_desktop::app::notify::notification_for(&manual, true).is_some());
    assert!(um_desktop::app::notify::notification_for(&duo, true).is_some());
    assert!(um_desktop::app::notify::notification_for(&valid, true).is_none());
    assert!(um_desktop::app::notify::notification_for(&logging_in, true).is_none());
    assert!(
        um_desktop::app::notify::notification_for(&manual, false).is_none(),
        "窗口可见时不发系统通知"
    );
    assert!(!um_desktop::app::notify::duo_waiting(&manual));
    assert!(um_desktop::app::notify::duo_waiting(&duo));

    let mut tracker = um_desktop::app::notify::NotificationTracker::new();
    assert!(tracker.update(&manual, true).is_some());
    assert!(
        tracker.update(&manual, true).is_none(),
        "同一状态不能重复发通知"
    );
    assert!(tracker.update(&valid, true).is_none());
    assert!(
        tracker.update(&duo, true).is_some(),
        "状态变化后必须重新通知"
    );
    assert!(tracker.update(&duo, true).is_none());
    assert!(tracker.update(&manual, true).is_some());
}

#[gpui_kit::test]
fn the_console_posts_a_system_notification_once_per_state(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    cx.update(|cx| cx.set_app_identity("Chat2API.UmDesktop", "Chat2API 本机控制台"));
    let dir = TempDir::new("settings-notify");
    let services = services(&dir, None, DesktopConfig::default(), LoadOutcome::Missing);
    services.set_port(0);
    let mut app = None;
    let build = |window: &mut Window, cx: &mut Context<Root>| {
        let entity = cx.new(|cx| um_desktop::app::ConsoleApp::new(window, cx, services.clone()));
        app = Some(entity.clone());
        Root::new(entity, window, cx)
    };
    let window = cx.open_window(size(px(1060.), px(720.)), build);
    let handle: AnyWindowHandle = window.into();
    let mut window = VisualTestContext::from_window(handle, cx);
    let app = app.expect("the window ran the console builder");
    window.update(|window, cx| window.render_frame(cx));

    let manual = auth_status("umpass_prefill_missing", None);
    app.update(cx, |app, cx| {
        assert!(app.handle_auth_notification(&manual, true, cx).is_some());
        assert!(app.handle_auth_notification(&manual, true, cx).is_none());
    });
    assert_eq!(window.cx.shown_system_notifications().len(), 1);

    let duo = auth_status("duo_prompt_waiting", Some("awaiting_duo"));
    app.update(cx, |app, cx| {
        assert!(app.handle_auth_notification(&duo, true, cx).is_some());
        assert!(app.handle_auth_notification(&duo, true, cx).is_none());
    });
    assert_eq!(window.cx.shown_system_notifications().len(), 2);
}

#[test]
fn a_switch_to_the_same_port_is_unchanged() {
    let outcome = PortSwitch::Unchanged { port: 7999 };
    assert_eq!(switch_message(&outcome).0, "端口未变化（仍为 7999）");
}

#[test]
fn publishing_gateway_status_updates_legacy_revision_and_refreshes_once() {
    let dir = TempDir::new("settings-publish-status");
    let services = services(&dir, None, DesktopConfig::default(), LoadOutcome::Missing);
    let status = running_status(&services, 7999);
    let base_url = status.base_url.clone();
    let revision_before = um_desktop::gateway::status_revision(&base_url);
    let epoch_before = services.refresh_epoch();
    let generation_before = services.gateway_instance_generation();

    let generation = services.publish_gateway_status(status.clone());

    assert_eq!(generation, generation_before + 1);
    assert_eq!(services.gateway_instance_generation(), generation);
    assert_eq!(services.gateway_status(), status);
    assert_eq!(
        um_desktop::gateway::status_revision(&base_url),
        revision_before + 1
    );
    assert_eq!(services.refresh_epoch(), epoch_before + 1);

    services.bump_refresh();
    assert_eq!(services.gateway_instance_generation(), generation);
    assert_eq!(
        um_desktop::gateway::status_revision(&base_url),
        revision_before + 1
    );
}

fn isolated_sources() -> SettingsSources {
    sources(
        Arc::new(FakeAuth::new(Ok(plain_status()), Ok(valid_report()))),
        Arc::new(FakeAccess {
            payload: Err("离线".into()),
        }),
        Arc::new(FakePortSwitch::new(PortSwitch::Unchanged { port: 7999 })),
        Arc::new(FakePortProbe {
            occupied: HashSet::new(),
        }),
        Arc::new(FakeLoginLaunch::new(false)),
    )
}

#[gpui_kit::test]
fn data_inventory_refresh_has_a_target_and_sanitized_export_can_be_cancelled(
    cx: &mut TestAppContext,
) {
    cx.update(gpui_kit::init);
    cx.update(|cx| cx.set_reduce_motion(true));
    let dir = TempDir::new("settings-inventory");
    let svc = services(&dir, None, DesktopConfig::default(), LoadOutcome::Missing);
    svc.paths.ensure_dirs().expect("隔离数据目录");
    std::fs::write(&svc.paths.usage_log,format!("{}\n",json!({"time":"2026-12-10T12:00:00+08:00","input_tokens":1,"request_id":"sample","request_body":"not-in-export"}))).unwrap();
    let output = svc.paths.instance_dir.join("exports/records.json");
    let (mut w, _) = open_sized_page(cx, svc, isolated_sources(), 1060., 1650.);
    render(&mut w);
    click(&mut w, "settings-nav-data");
    w.cx.run_until_parked();
    render(&mut w);
    assert_eq!(
        label(&mut w, "inventory-refresh").as_deref(),
        Some("刷新数据占用")
    );
    w.update(|win, cx| {
        win.click("inventory-refresh", cx);
        win.render_frame(cx);
        assert_eq!(
            win.find("inventory-refresh").label(),
            Some("正在刷新数据占用")
        );
        win.click("settings-export-menu", cx);
        win.render_frame(cx);
        assert_eq!(win.find("inventory-export").disabled(), Some(true));
        assert_ne!(win.find("settings-export-usage").disabled(), Some(true));
        win.press("escape", cx);
    });
    w.cx.run_until_parked();
    render(&mut w);
    click(&mut w, "settings-export-menu");
    render(&mut w);
    assert_eq!(
        label(&mut w, "inventory-export").as_deref(),
        Some("导出本实例全部脱敏记录为 JSON")
    );
    w.update(|win, cx| {
        win.click("inventory-export", cx);
        win.render_frame(cx);
        assert!(win.find("inventory-export-progress").visible());
        win.click("inventory-export", cx);
    });
    w.cx.run_until_parked();
    render(&mut w);
    assert!(label(&mut w, "retention-feedback")
        .unwrap()
        .contains("已取消"));
    assert!(!output.exists());
    click(&mut w, "settings-export-menu");
    render(&mut w);
    click(&mut w, "inventory-export");
    w.cx.run_until_parked();
    render(&mut w);
    assert!(label(&mut w, "retention-feedback")
        .unwrap()
        .contains("已导出 1 条"));
    assert!(!std::fs::read_to_string(output)
        .unwrap()
        .contains("not-in-export"));
}

#[gpui_kit::test]
fn appearance_controls_follow_the_saved_value_without_blue_selection_blocks(
    cx: &mut TestAppContext,
) {
    cx.update(gpui_kit::init);
    cx.update(|cx| cx.set_reduce_motion(true));
    let dir = TempDir::new("settings-controls");
    let svc = services(
        &dir,
        Some(dir.path().join("desktop.json")),
        DesktopConfig::default(),
        LoadOutcome::Missing,
    );
    let (mut window, _) = open_sized_page(cx, svc.clone(), isolated_sources(), 1120., 1600.);
    render(&mut window);
    click(&mut window, "settings-nav-appearance");
    render(&mut window);

    window.update(|w, cx| theme::apply_theme_mode(ThemeMode::Dark, Some(w), cx));
    render(&mut window);
    for (id, compact) in [("density-standard", false), ("density-compact", true)] {
        if compact {
            click(&mut window, "density-compact-button");
            render(&mut window);
        }
        assert_eq!(svc.config_snapshot().settings.compact, compact);
        window.update(|w, _| {
            let button = w.find(id).bounds().scale(w.scale_factor());
            let fills: Vec<_> = w
                .painted_quads()
                .into_iter()
                .filter(|quad| quad.bounds == button)
                .filter_map(|quad| quad.background.as_solid())
                .filter(|color| color.a > 0.)
                .collect();
            assert!(
                !fills.is_empty(),
                "the selected segment has a visible background"
            );
            assert!(fills.iter().all(|color| color.s < 0.01), "{id} / {fills:?}");
        });
    }
}

#[gpui_kit::test]
fn switch_has_a_named_track_and_moves_its_thumb_without_changing_its_hit_area(
    cx: &mut TestAppContext,
) {
    cx.update(gpui_kit::init);
    cx.update(|cx| cx.set_reduce_motion(true));
    let dir = TempDir::new("settings-toggle");
    let svc = services(
        &dir,
        Some(dir.path().join("desktop.json")),
        DesktopConfig::default(),
        LoadOutcome::Missing,
    );
    let (mut window, _) = open_sized_page(cx, svc.clone(), isolated_sources(), 1120., 1600.);
    render(&mut window);
    click(&mut window, "settings-nav-appearance");
    render(&mut window);
    let bounds = |v: &mut VisualTestContext| {
        v.update(|w, _| {
            let control = w.find("settings-reduce-transparency");
            assert_eq!(control.label(), Some("降低透明"));
            let track = w.find("settings-reduce-transparency-track").bounds();
            let thumb = w.find("settings-reduce-transparency-thumb").bounds();
            assert_eq!(track.size, size(px(40.), px(20.)));
            assert!(track.contains(&thumb.center()));
            (control.bounds(), thumb)
        })
    };
    let (hit, idle) = bounds(&mut window);
    assert_eq!(idle.size, size(px(12.), px(12.)));
    window.simulate_mouse_move(hit.center(), None, Default::default());
    render(&mut window);
    assert_eq!(bounds(&mut window).1.size, size(px(14.), px(14.)));
    window.simulate_mouse_down(
        hit.center(),
        gpui_kit::MouseButton::Left,
        Default::default(),
    );
    render(&mut window);
    assert_eq!(bounds(&mut window).1.size, size(px(17.), px(14.)));
    window.simulate_mouse_up(
        hit.center(),
        gpui_kit::MouseButton::Left,
        Default::default(),
    );
    render(&mut window);
    let (same, on) = bounds(&mut window);
    assert_eq!(hit, same);
    assert!(on.center().x > idle.center().x);
    assert!(svc.config_snapshot().settings.reduce_transparency);
}

#[gpui_kit::test]
fn settings_wide_categories_show_only_selected_rows_and_version(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    cx.update(|cx| cx.set_reduce_motion(true));
    let dir = TempDir::new("settings-wide");
    let (mut window, _) = open_page(
        cx,
        services(&dir, None, DesktopConfig::default(), LoadOutcome::Missing),
        isolated_sources(),
    );
    render(&mut window);
    assert!(visible(&mut window, "settings-launch-at-login"));
    assert!(visible(&mut window, "settings-tray-guide"));
    assert!(window.update(|window, _| window.try_find("settings-port-input").is_none()));
    for (category, title, row) in [
        ("settings-nav-general", "常规", "settings-auto-refresh"),
        ("settings-nav-appearance", "外观", "settings-theme"),
        ("settings-nav-gateway", "本机网关", "settings-port-audit"),
        ("settings-nav-login", "登录与恢复", "settings-account-card"),
        (
            "settings-nav-notifications",
            "通知",
            "settings-notification-policy",
        ),
        (
            "settings-nav-data",
            "数据与隐私",
            "settings-export-dir-input",
        ),
        ("settings-nav-advanced", "高级", "settings-data-config-path"),
        ("settings-nav-about", "关于", "settings-version"),
    ] {
        assert_eq!(label(&mut window, category).as_deref(), Some(title));
        click(&mut window, category);
        render(&mut window);
        assert!(visible(&mut window, row), "{title}");
        if category == "settings-nav-login" {
            assert_eq!(
                label(&mut window, "settings-account-saved-value").as_deref(),
                Some("本机未保存账号")
            );
        }
        assert!(visible(&mut window, "settings-nav-general"));
    }
    assert_eq!(
        label(&mut window, "settings-version").as_deref(),
        Some(env!("CARGO_PKG_VERSION"))
    );
}

fn press(window: &mut VisualTestContext, key: &str) {
    window.update(|window, cx| window.press(key, cx));
    render(window);
}

#[gpui_kit::test]
fn narrow_settings_show_category_destinations_and_wrap_the_full_config_path(
    cx: &mut TestAppContext,
) {
    cx.update(gpui_kit::init);
    let dir = TempDir::new("settings-long-path");
    let path = dir
        .path()
        .join("isolated-folder-with-many-segments".repeat(4))
        .join("desktop.json");
    let (mut window, _) = open_sized_page(
        cx,
        services(
            &dir,
            Some(path.clone()),
            DesktopConfig::default(),
            LoadOutcome::Missing,
        ),
        isolated_sources(),
        540.,
        680.,
    );
    render(&mut window);
    window.update(|w, _| {
        let nav = w.find("settings-nav-advanced").bounds();
        let row = w.find("settings-nav-advanced-content").bounds();
        assert!(row.size.width > nav.size.width * 0.8);
    });
    click(&mut window, "settings-nav-advanced");
    render(&mut window);
    window.update(|w, _| {
        let area = w.find("settings-data-paths-row").bounds();
        let config = w.find("settings-data-config-path");
        assert_eq!(config.label(), Some(path.to_string_lossy().as_ref()));
        assert!(config.bounds().left() >= area.left());
        assert!(config.bounds().right() <= area.right());
        assert!(config.bounds().size.height > px(28.));
    });
}

#[gpui_kit::test]
fn settings_narrow_keyboard_and_back_preserve_gateway_draft(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    cx.update(|cx| cx.set_reduce_motion(true));
    let dir = TempDir::new("settings-narrow");
    let (mut window, _) = open_sized_page(
        cx,
        services(&dir, None, DesktopConfig::default(), LoadOutcome::Missing),
        isolated_sources(),
        540.,
        420.,
    );
    render(&mut window);
    assert!(visible(&mut window, "settings-nav-about"));
    assert!(window.update(|window, _| window.try_find("settings-launch-at-login").is_none()));
    for key in ["tab", "tab", "tab", "enter"] {
        press(&mut window, key);
    }
    assert!(visible(&mut window, "settings-back"));
    assert!(window.update(|window, _| window.try_find("settings-nav-general").is_none()));
    click(&mut window, "settings-port-input");
    press(&mut window, "ctrl-a");
    window.update(|window, cx| window.input("0", cx));
    click(&mut window, "settings-back");
    render(&mut window);
    assert!(visible(&mut window, "settings-nav-gateway"));
    press(&mut window, "enter");
    click(&mut window, "settings-port-switch");
    render(&mut window);
    assert!(label(&mut window, "settings-port-status")
        .unwrap()
        .contains("1-65535"));
    press(&mut window, "escape");
    assert!(visible(&mut window, "settings-nav-gateway"));
}

#[gpui_kit::test]
fn notification_rows_preserve_the_name_and_disabled_value_of_each_switch(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = TempDir::new("notification-rows");
    let svc = services(
        &dir,
        Some(dir.path().join("desktop.json")),
        DesktopConfig::default(),
        LoadOutcome::Missing,
    );
    let (mut w, _) = open_sized_page(cx, svc.clone(), isolated_sources(), 540., 860.);
    render(&mut w);
    click(&mut w, "settings-nav-notifications");
    render(&mut w);
    click(&mut w, "notify-enabled");
    render(&mut w);
    let at = w.update(|w, _| {
        let row = w.find("notify-row-duo").bounds();
        let switch = w.find("notify-duo");
        assert_eq!(switch.label(), Some("Duo 需要确认"));
        assert_eq!(switch.disabled(), Some(true));
        assert!(row.contains(&switch.bounds().center()));
        switch.bounds().center()
    });
    w.simulate_click(at, Default::default());
    render(&mut w);
    let notifications = svc.config_snapshot().settings.notifications;
    assert!(!notifications.0[0]);
    assert!(notifications.0[1]);
    click(&mut w, "notify-enabled");
    render(&mut w);
    click(&mut w, "notify-duo");
    assert!(!svc.config_snapshot().settings.notifications.0[1]);
}

#[gpui_kit::test]
fn notification_preferences_persist_without_changing_other_categories(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = TempDir::new("notification-preferences");
    let file = dir.path().join("desktop.json");
    let svc = services(
        &dir,
        Some(file.clone()),
        DesktopConfig::default(),
        LoadOutcome::Missing,
    );
    let (mut w, _) = open_page(cx, svc, isolated_sources());
    render(&mut w);
    click(&mut w, "settings-nav-notifications");
    render(&mut w);
    click(&mut w, "notify-duo");
    render(&mut w);
    let data: Value = serde_json::from_slice(&std::fs::read(file).unwrap()).unwrap();
    assert_eq!(data["notifications"]["duo"], false);
    assert_eq!(data["notifications"]["enabled"], true);
    assert_eq!(data["notifications"]["manual"], true);
    assert_eq!(data["notifications"]["request_failed"], false);
}

#[gpui_kit::test]
fn activated_login_notification_uses_original_round(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    cx.update(|cx| cx.set_app_identity("Chat2API.UmDesktop", "Chat2API 本机控制台"));
    let dir = TempDir::new("notification-round");
    let services = services(
        &dir,
        None,
        DesktopConfig {
            intro_dismissed: true,
            ..Default::default()
        },
        LoadOutcome::Missing,
    );
    services.set_port(0);
    let mut app = None;
    let window = cx.open_window(
        size(px(1060.), px(720.)),
        |window: &mut Window, cx: &mut Context<Root>| {
            let view = cx.new(|cx| um_desktop::app::ConsoleApp::new(window, cx, services.clone()));
            app = Some(view.clone());
            Root::new(view, window, cx)
        },
    );
    let app = app.unwrap();
    let mut w = VisualTestContext::from_window(window.into(), cx);
    let mut status = auth_status("duo_prompt_waiting", Some("awaiting_duo"));
    for round in [17, 18] {
        status.round = Some(round);
        app.update(cx, |app, cx| {
            app.handle_auth_notification(&status, true, cx);
        });
    }
    let notices = w.cx.shown_system_notifications();
    assert_eq!(notices.len(), 2);
    let tag = notices
        .iter()
        .find(|n| n.tag.ends_with(":17"))
        .unwrap()
        .tag
        .clone();
    w.cx.simulate_system_notification_response(gpui_kit::SystemNotificationResponse {
        tag,
        action_id: None,
    });
    w.cx.run_until_parked();
    render(&mut w);
    assert_eq!(
        w.update(|_, cx| app.read(cx).page()),
        um_desktop::app::pages::Page::Logs
    );
    assert!(visible(&mut w, "page-logs-rounds"));
    w.update(|w, _| {
        assert_eq!(
            w.find("page-logs-rounds").description(),
            Some("当前轮次筛选：17")
        )
    });
}

#[gpui_kit::test]
fn gateway_limits_validate_before_saving_and_restore_defaults(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    cx.update(|cx| cx.set_reduce_motion(true));
    let dir = TempDir::new("instance-limits");
    let file = dir.path().join("desktop.json");
    let svc = services(
        &dir,
        Some(file.clone()),
        DesktopConfig::default(),
        LoadOutcome::Missing,
    );
    let (mut w, _) = open_sized_page(cx, svc, isolated_sources(), 1060., 1500.);
    render(&mut w);
    click(&mut w, "settings-nav-gateway");
    render(&mut w);
    assert!(w.update(|w, _| w.try_find("limits-first").is_none()));
    click(&mut w, "limits-toggle");
    render(&mut w);
    for (id, value) in [
        ("limits-concurrency", "3"),
        ("limits-queue", "6"),
        ("limits-first", "11"),
        ("limits-silence", "30"),
        ("limits-total", "0"),
    ] {
        click(&mut w, id);
        press(&mut w, "ctrl-a");
        w.update(|w, cx| w.input(value, cx));
    }
    click(&mut w, "limits-save");
    render(&mut w);
    assert!(!file.exists());
    assert!(label(&mut w, "limits-feedback").unwrap().contains("总超时"));
    click(&mut w, "limits-total");
    press(&mut w, "ctrl-a");
    w.update(|w, cx| w.input("60", cx));
    click(&mut w, "limits-save");
    render(&mut w);
    let json: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
    assert_eq!(json["gateway_limits"]["concurrency"], 3);
    assert_eq!(json["gateway_limits"]["queue"], 6);
    assert_eq!(json["gateway_limits"]["first"], 11);
    assert_eq!(json["gateway_limits"]["silence"], 30);
    assert_eq!(json["gateway_limits"]["total"], 60);
    click(&mut w, "limits-default");
    render(&mut w);
    click(&mut w, "limits-save");
    render(&mut w);
    let json: Value = serde_json::from_slice(&std::fs::read(file).unwrap()).unwrap();
    assert_eq!(json["gateway_limits"]["total"], 540);
}

#[path = "common/migration_panel.rs"]
mod migration_panel;

#[gpui_kit::test]
fn damaged_settings_remain_visible_and_protected_when_preferences_change(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = TempDir::new("damaged-settings");
    let path = dir.path().join("desktop.json");
    let invalid = "{\"model_api_port\":7999,";
    std::fs::write(&path, invalid).unwrap();
    let svc = services(
        &dir,
        Some(path.clone()),
        DesktopConfig::default(),
        LoadOutcome::Missing,
    );
    let (mut window, _) = open_page(cx, svc, isolated_sources());
    render(&mut window);
    let initial = window.update(|w, _| {
        w.try_find("settings-config-warning")
            .and_then(|node| node.label().map(str::to_string))
    });
    click(&mut window, "settings-nav-appearance");
    render(&mut window);
    click(&mut window, "settings-theme-dark-button");
    window.cx.run_until_parked();
    render(&mut window);
    assert_eq!(std::fs::read_to_string(&path).unwrap(), invalid);
    assert!(initial.unwrap_or_default().contains("原文件"));
    assert!(label(&mut window, "settings-preference-status")
        .unwrap()
        .contains("未覆盖"));
}

#[gpui_kit::test]
fn temporary_capture_is_opt_in_and_not_part_of_saved_settings(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    cx.update(|cx| cx.set_reduce_motion(true));
    let dir = TempDir::new("capture-preferences");
    let file = dir.path().join("desktop.json");
    let svc = services(
        &dir,
        Some(file.clone()),
        DesktopConfig::default(),
        LoadOutcome::Missing,
    );
    write_control_token(&dir);
    let upstream = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let gateway = um_gateway::GatewayServer::start(um_gateway::GatewayConfig {
        candidate: true,
        desktop_instance: true,
        role: um_gateway::Role::Local,
        upstream_base_url: format!("http://{}", upstream.local_addr().unwrap()),
        control_token_file: Some(svc.paths.control_token.clone()),
        capture_dir: Some(svc.paths.instance_dir.join("capture")),
        ..Default::default()
    })
    .unwrap();
    svc.set_port(gateway.addr().port());
    svc.gateway.lock().unwrap().state = GatewayState::Running {
        ownership: um_desktop::gateway::Ownership::Managed,
    };
    let (mut w, _) = open_sized_page(cx, svc.clone(), isolated_sources(), 1060., 1500.);
    render(&mut w);
    click(&mut w, "settings-nav-data");
    render(&mut w);
    assert!(label(&mut w, "capture-state").unwrap().contains("未开启"));
    click(&mut w, "capture-toggle");
    w.cx.run_until_parked();
    render(&mut w);
    assert!(label(&mut w, "capture-state").unwrap().contains("15 分钟"));
    assert!(!file.exists());
    click(&mut w, "capture-toggle");
    w.cx.run_until_parked();
    render(&mut w);
    assert!(label(&mut w, "capture-state").unwrap().contains("未开启"));
    w.update(|window, _| {
        let center = window
            .find("capture-15")
            .bounds()
            .scale(window.scale_factor())
            .center();
        let fills = window
            .painted_quads()
            .iter()
            .filter(|q| q.bounds.contains(&center))
            .filter_map(|q| q.background.as_solid())
            .collect::<Vec<_>>();
        assert!(
            fills
                .iter()
                .any(|p| p.s < 0.001 && p.a > 0.08 && p.a < 0.14),
            "the selected segment has a neutral background: {fills:?}"
        );
    });
    click(&mut w, "capture-5");
    render(&mut w);
    click(&mut w, "capture-toggle");
    w.cx.run_until_parked();
    render(&mut w);
    assert!(label(&mut w, "capture-state").unwrap().contains("5 分钟"));
    let fresh = services(
        &dir,
        Some(file),
        DesktopConfig::default(),
        LoadOutcome::Missing,
    );
    let (mut second, _) = open_sized_page(cx, fresh, isolated_sources(), 1060., 1500.);
    render(&mut second);
    click(&mut second, "settings-nav-data");
    render(&mut second);
    assert!(label(&mut second, "capture-state")
        .unwrap()
        .contains("未开启"));
}

#[gpui_kit::test]
fn segmented_keyboard_focus_uses_the_theme_and_enter_changes_density(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    cx.update(|cx| cx.set_reduce_motion(true));
    let dir = TempDir::new("settings-segment-keys");
    let svc = services(
        &dir,
        Some(dir.path().join("desktop.json")),
        DesktopConfig::default(),
        LoadOutcome::Missing,
    );
    let (mut window, _) = open_sized_page(cx, svc.clone(), isolated_sources(), 1120., 1600.);
    render(&mut window);
    click(&mut window, "settings-nav-appearance");
    window.update(|w, cx| {
        w.activate_window();
        theme::apply_theme_mode(ThemeMode::Dark, Some(w), cx);
    });
    render(&mut window);
    let mut found = false;
    for _ in 0..36 {
        press(&mut window, "tab");
        window.cx.run_until_parked();
        render(&mut window);
        found = window.update(|w, cx| {
            let b = w.find("density-compact").bounds().scale(w.scale_factor());
            let ring = Theme::global(cx).ring;
            w.painted_quads().iter().any(|q| {
                b.contains(&q.bounds.center())
                    && (q.border_color == ring
                        || q.background.as_solid() == Some(ring.opacity(0.22)))
            })
        });
        if found {
            break;
        }
    }
    assert!(found, "Tab must reach a segment with theme focus feedback");
    assert!(!svc.config_snapshot().settings.compact);
    press(&mut window, "enter");
    window.cx.run_until_parked();
    render(&mut window);
    assert!(svc.config_snapshot().settings.compact);
}

#[gpui_kit::test]
fn appearance_can_preview_customise_and_reset_only_the_look(cx: &mut TestAppContext) {
    use um_desktop::config::{BackgroundTint, DarkStyle, Look, Material};
    cx.update(gpui_kit::init);
    cx.update(|cx| cx.set_reduce_motion(true));
    let dir = TempDir::new("appearance-scope");
    let path = dir.path().join("desktop.json");
    let mut initial = DesktopConfig::default();
    initial.settings.compact = true;
    initial.settings.sidebar = SidebarMode::IconsOnly;
    initial.settings.auto_refresh = AutoRefresh::Fifteen;
    let svc = services(&dir, Some(path.clone()), initial, LoadOutcome::Missing);
    let (mut window, _) = open_sized_page(cx, svc.clone(), isolated_sources(), 1240., 2300.);
    render(&mut window);
    click(&mut window, "settings-nav-appearance");
    render(&mut window);
    for id in [
        "settings-theme-light-button",
        "settings-theme-dark-button",
        "settings-theme-system-button",
    ] {
        window.update(|w, _| {
            assert!(
                w.find(id).bounds().size.height >= px(70.),
                "{id} needs a visible preview"
            )
        });
    }
    click(&mut window, "settings-theme-dark-button");
    render(&mut window);
    let gray = window.cx.update(|cx| Theme::global(cx).background);
    click(&mut window, "look-dark-black-button");
    render(&mut window);
    let black = window.cx.update(|cx| Theme::global(cx).background);
    assert!(black.l < gray.l);
    click(&mut window, "look-swatch-rose");
    render(&mut window);
    let pink = window.cx.update(|cx| Theme::global(cx).primary);
    assert!(pink.h > 0.8 || pink.h < 0.04);
    click(&mut window, "look-material-acrylic-button");
    render(&mut window);
    click(&mut window, "look-tint-accent-button");
    render(&mut window);
    let chosen = svc.config_snapshot().settings.look;
    assert_eq!(chosen.dark, DarkStyle::Black);
    assert!(chosen.accent_rgb.is_some());
    assert_eq!(chosen.material, Material::Acrylic);
    assert_eq!(chosen.tint, BackgroundTint::Accent);
    click(&mut window, "settings-reduce-transparency");
    render(&mut window);
    assert!(svc.config_snapshot().settings.reduce_transparency);
    assert_eq!(svc.config_snapshot().settings.look, chosen);
    match load_config(&path) {
        ConfigLoadOutcome::Loaded(saved) => assert_eq!(saved.settings.look, chosen),
        other => panic!("{other:?}"),
    }
    let changes = label(&mut window, "look-reset").unwrap();
    for field in [
        "主题",
        "深色样式",
        "强调色",
        "背景材质",
        "背景色调",
        "降低透明度",
    ] {
        assert!(changes.contains(field), "{field} / {changes}");
    }
    assert!(!changes.contains("背景图片"));
    click(&mut window, "look-reset");
    render(&mut window);
    assert_eq!(
        label(&mut window, "look-reset").as_deref(),
        Some("重置外观")
    );
    let reset = match load_config(&path) {
        ConfigLoadOutcome::Loaded(saved) => saved,
        other => panic!("{other:?}"),
    };
    assert_eq!(reset.settings.look, Look::default());
    assert_eq!(reset.theme, DesktopConfig::default().theme);
    assert_eq!(reset.settings.accent, AccentMode::Unified);
    assert!(!reset.settings.reduce_transparency);
    assert!(reset.settings.compact);
    assert_eq!(reset.settings.sidebar, SidebarMode::IconsOnly);
    assert_eq!(reset.settings.auto_refresh, AutoRefresh::Fifteen);
}

fn enter_background(window: &mut VisualTestContext, path: &std::path::Path) {
    click(window, "look-image-paste");
    render(window);
    click(window, "look-image-path");
    window.update(|w, cx| w.input(path.to_str().unwrap(), cx));
    render(window);
    click(window, "look-image-apply");
    window.cx.run_until_parked();
    render(window);
}

#[gpui_kit::test]
fn appearance_background_is_confirmed_before_replace_and_survives_reduced_transparency(
    cx: &mut TestAppContext,
) {
    cx.update(gpui_kit::init);
    let dir = TempDir::new("appearance-image");
    let path = dir.path().join("desktop.json");
    let pic = dir.path().join("本机 背景.png");
    image::RgbaImage::from_pixel(4, 2, image::Rgba([12, 40, 128, 255]))
        .save(&pic)
        .unwrap();
    let svc = services(
        &dir,
        Some(path.clone()),
        DesktopConfig::default(),
        LoadOutcome::Missing,
    );
    let (mut window, _) = open_sized_page(cx, svc.clone(), isolated_sources(), 1240., 2800.);
    render(&mut window);
    click(&mut window, "settings-nav-appearance");
    render(&mut window);
    assert!(visible(&mut window, "look-image-row"));
    enter_background(&mut window, &pic);
    assert_eq!(
        svc.config_snapshot().settings.look.image.as_ref(),
        Some(&pic)
    );
    assert!(visible(&mut window, "look-image-preview"));
    assert!(visible(&mut window, "look-image-opacity"));
    let missing = dir.path().join("private-do-not-display.jpg");
    enter_background(&mut window, &missing);
    assert_eq!(
        svc.config_snapshot().settings.look.image.as_ref(),
        Some(&pic)
    );
    assert!(visible(&mut window, "look-image-preview"));
    assert!(visible(&mut window, "look-image-error"));
    assert!(!std::fs::read_to_string(&path)
        .unwrap()
        .contains("private-do-not-display"));
    click(&mut window, "settings-reduce-transparency");
    render(&mut window);
    assert!(svc.config_snapshot().settings.reduce_transparency);
    assert_eq!(
        svc.config_snapshot().settings.look.image.as_ref(),
        Some(&pic)
    );
    assert!(visible(&mut window, "look-image-paused"));
    click(&mut window, "settings-reduce-transparency");
    render(&mut window);
    window.cx.run_until_parked();
    render(&mut window);
    assert!(visible(&mut window, "look-image-preview"));
    click(&mut window, "look-image-clear");
    render(&mut window);
    assert!(svc.config_snapshot().settings.look.image.is_none());
    assert!(!std::fs::read_to_string(&path).unwrap().contains("背景.png"));
}

#[gpui_kit::test]
fn appearance_background_unavailable_on_start_is_reported_and_can_be_cleared(
    cx: &mut TestAppContext,
) {
    cx.update(gpui_kit::init);
    let dir = TempDir::new("appearance-restore");
    let mut cfg = DesktopConfig::default();
    let missing = dir.path().join("private-unavailable.webp");
    cfg.settings.look.image = Some(missing.clone());
    let svc = services(
        &dir,
        Some(dir.path().join("desktop.json")),
        cfg,
        LoadOutcome::Missing,
    );
    let (mut window, _) = open_sized_page(cx, svc.clone(), isolated_sources(), 1220., 2700.);
    render(&mut window);
    click(&mut window, "settings-nav-appearance");
    render(&mut window);
    window.cx.run_until_parked();
    render(&mut window);
    assert!(visible(&mut window, "look-image-error"));
    assert!(visible(&mut window, "look-image-retry"));
    assert_eq!(
        svc.config_snapshot().settings.look.image.as_ref(),
        Some(&missing)
    );
    click(&mut window, "look-image-clear");
    render(&mut window);
    assert!(svc.config_snapshot().settings.look.image.is_none());
}

fn set_look_opacity(window: &mut VisualTestContext, ratio: f32) {
    let track = window.update(|w, _| w.find("slider-bar-container").bounds());
    let target = gpui_kit::point(track.left() + track.size.width * ratio, track.center().y);
    window.simulate_mouse_move(target, None, Default::default());
    render(window);
    window.simulate_mouse_down(target, gpui_kit::MouseButton::Left, Default::default());
    render(window);
    window.simulate_mouse_up(target, gpui_kit::MouseButton::Left, Default::default());
    window.cx.run_until_parked();
    render(window);
}

#[gpui_kit::test]
fn look_clear_picture_reports_save_failure_and_applies_in_memory(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    cx.update(|cx| cx.set_reduce_motion(true));
    let dir = TempDir::new("look-clear-save-failure");
    let blocker = dir.path().join("private-blocked-config-parent");
    std::fs::write(&blocker, "fixture").unwrap();
    let config_path = blocker.join("desktop.json");
    let pic = dir.path().join("本机 背景.png");
    image::RgbaImage::from_pixel(4, 2, image::Rgba([12, 40, 128, 255]))
        .save(&pic)
        .unwrap();
    let mut cfg = DesktopConfig::default();
    cfg.settings.look.image = Some(pic.clone());
    cfg.settings.look.accent_rgb = Some(0x28405a);
    let svc = services(&dir, Some(config_path.clone()), cfg, LoadOutcome::Missing);
    let (mut window, _) = open_sized_page(cx, svc.clone(), isolated_sources(), 1240., 2800.);
    render(&mut window);
    click(&mut window, "settings-nav-appearance");
    window.cx.run_until_parked();
    render(&mut window);
    assert!(shown(&mut window, "look-image-preview"));
    assert!(!shown(&mut window, "look-image-error"));

    click(&mut window, "look-image-clear");
    render(&mut window);

    assert!(svc.config_snapshot().settings.look.image.is_none());
    assert!(!shown(&mut window, "look-image-preview"));
    assert!(shown(&mut window, "look-image-error"));
    let message = label(&mut window, "look-image-error").unwrap_or_default();
    assert!(message.contains("已生效"), "{message}");
    assert!(message.contains("未能保存"), "{message}");
    assert!(
        !message.contains("private-blocked-config-parent"),
        "{message}"
    );
    assert!(!message.contains("创建配置目录失败"), "{message}");
    assert!(!config_path.exists());
    assert_eq!(std::fs::read_to_string(&blocker).unwrap(), "fixture");

    assert!(shown(&mut window, "look-image-save-retry"));
    click(&mut window, "look-image-save-retry");
    render(&mut window);
    assert!(shown(&mut window, "look-image-error"));
    assert!(!config_path.exists());

    // Reset writes the entire configuration, including the cleared image.
    std::fs::remove_file(&blocker).unwrap();
    std::fs::create_dir(&blocker).unwrap();
    click(&mut window, "look-reset");
    render(&mut window);
    let saved = match load_config(&config_path) {
        ConfigLoadOutcome::Loaded(saved) => saved,
        other => panic!("{other:?}"),
    };
    assert!(saved.settings.look.image.is_none());
    assert!(saved.settings.look.accent_rgb.is_none());
    assert!(!shown(&mut window, "look-image-error"));
    assert!(!shown(&mut window, "look-image-save-retry"));
}

#[gpui_kit::test]
fn look_picture_save_success_clears_only_the_save_error(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    cx.update(|cx| cx.set_reduce_motion(true));
    let dir = TempDir::new("look-picture-save-state");
    let blocker = dir.path().join("private-blocked-config-parent");
    std::fs::write(&blocker, "fixture").unwrap();
    let config_path = blocker.join("desktop.json");
    let pic = dir.path().join("本机 背景.png");
    image::RgbaImage::from_pixel(4, 2, image::Rgba([12, 40, 128, 255]))
        .save(&pic)
        .unwrap();
    let svc = services(
        &dir,
        Some(config_path.clone()),
        DesktopConfig::default(),
        LoadOutcome::Missing,
    );
    let (mut window, _) = open_sized_page(cx, svc.clone(), isolated_sources(), 1240., 2800.);
    render(&mut window);
    click(&mut window, "settings-nav-appearance");
    render(&mut window);

    enter_background(&mut window, &pic);
    assert_eq!(
        svc.config_snapshot().settings.look.image.as_ref(),
        Some(&pic)
    );
    assert!(shown(&mut window, "look-image-preview"));
    assert!(shown(&mut window, "look-image-error"));
    let save_error = label(&mut window, "look-image-error").unwrap_or_default();
    assert!(save_error.contains("未能保存"), "{save_error}");

    // Retry the same slider value once the configuration directory is writable.
    set_look_opacity(&mut window, 0.7);
    assert!(shown(&mut window, "look-image-error"));
    assert!(!config_path.exists());
    std::fs::remove_file(&blocker).unwrap();
    std::fs::create_dir(&blocker).unwrap();
    set_look_opacity(&mut window, 0.7);
    assert!(!shown(&mut window, "look-image-error"));
    let saved = match load_config(&config_path) {
        ConfigLoadOutcome::Loaded(saved) => saved,
        other => panic!("{other:?}"),
    };
    assert_eq!(saved.settings.look.image.as_ref(), Some(&pic));
    assert!(
        (60..=80).contains(&saved.settings.look.image_opacity),
        "{}",
        saved.settings.look.image_opacity
    );

    let missing = dir.path().join("private-do-not-display.jpg");
    enter_background(&mut window, &missing);
    assert_eq!(
        svc.config_snapshot().settings.look.image.as_ref(),
        Some(&pic)
    );
    assert!(shown(&mut window, "look-image-preview"));
    assert!(shown(&mut window, "look-image-error"));
    let read_error = label(&mut window, "look-image-error").unwrap_or_default();
    assert!(read_error.contains("找不到"), "{read_error}");
    assert!(
        !read_error.contains("private-do-not-display"),
        "{read_error}"
    );

    set_look_opacity(&mut window, 0.4);
    assert!(shown(&mut window, "look-image-error"));
    let after_save = label(&mut window, "look-image-error").unwrap_or_default();
    assert!(after_save.contains("找不到"), "{after_save}");
    assert!(!after_save.contains("未能保存"), "{after_save}");
    let saved = match load_config(&config_path) {
        ConfigLoadOutcome::Loaded(saved) => saved,
        other => panic!("{other:?}"),
    };
    assert!(
        (30..=50).contains(&saved.settings.look.image_opacity),
        "{}",
        saved.settings.look.image_opacity
    );
}

#[gpui_kit::test]
fn look_picture_slider_release_emits_one_background_change(cx: &mut TestAppContext) {
    use um_desktop::app::SettingsEvent;
    cx.update(gpui_kit::init);
    cx.update(|cx| cx.set_reduce_motion(true));
    let dir = TempDir::new("look-slider-background-event");
    let config_path = dir.path().join("desktop.json");
    let pic = dir.path().join("本机 背景.png");
    image::RgbaImage::from_pixel(4, 2, image::Rgba([12, 40, 128, 255]))
        .save(&pic)
        .unwrap();
    let mut cfg = DesktopConfig::default();
    cfg.settings.look.image = Some(pic);
    let svc = services(&dir, Some(config_path.clone()), cfg, LoadOutcome::Missing);
    let (mut window, page) = open_sized_page(cx, svc, isolated_sources(), 1240., 2800.);
    render(&mut window);
    click(&mut window, "settings-nav-appearance");
    window.cx.run_until_parked();
    render(&mut window);

    let changes = Arc::new(AtomicUsize::new(0));
    let counter = changes.clone();
    let _subscription = window.cx.update(|cx| {
        cx.subscribe(&page, move |_, event: &SettingsEvent, _| {
            if matches!(event, SettingsEvent::BackgroundChanged) {
                counter.fetch_add(1, Ordering::SeqCst);
            }
        })
    });
    let track = window.update(|w, _| w.find("slider-bar-container").bounds());
    let target = gpui_kit::point(track.left() + track.size.width * 0.7, track.center().y);
    window.simulate_mouse_move(target, None, Default::default());
    render(&mut window);
    assert_eq!(changes.load(Ordering::SeqCst), 0);
    window.simulate_mouse_down(target, gpui_kit::MouseButton::Left, Default::default());
    render(&mut window);
    assert_eq!(changes.load(Ordering::SeqCst), 1);
    changes.store(0, Ordering::SeqCst);
    window.simulate_mouse_up(target, gpui_kit::MouseButton::Left, Default::default());
    window.cx.run_until_parked();
    render(&mut window);
    assert_eq!(
        changes.load(Ordering::SeqCst),
        1,
        "强度释放只应触发一次背景刷新"
    );
    let saved = match load_config(&config_path) {
        ConfigLoadOutcome::Loaded(saved) => saved,
        other => panic!("{other:?}"),
    };
    assert_ne!(saved.settings.look.image_opacity, 18);
}

#[gpui_kit::test]
fn settings_account_separates_the_session_from_saved_credentials(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    cx.update(|cx| cx.set_reduce_motion(true));
    let dir = TempDir::new("settings-session-account");
    let (mut window, _) = open_page(
        cx,
        services(&dir, None, DesktopConfig::default(), LoadOutcome::Missing),
        isolated_sources(),
    );
    render(&mut window);
    click(&mut window, "settings-nav-login");
    render(&mut window);
    assert_eq!(
        label(&mut window, "settings-account-saved-value").as_deref(),
        Some("本机未保存账号")
    );
    window.update(|w, _| {
        let session = w.find("settings-account-session-row").bounds();
        let saved = w.find("settings-account-storage-row").bounds();
        assert!(session.bottom() <= saved.top());
        assert!(session.contains(&w.find("settings-account-state-label").bounds().center()));
        assert!(saved.contains(&w.find("settings-account-saved-value").bounds().center()));
    });
    click(&mut window, "settings-nav-advanced");
    render(&mut window);
    assert!(visible(&mut window, "migration-export"));
    assert!(visible(&mut window, "migration-choose"));
    assert!(visible(&mut window, "migration-preview"));
}
