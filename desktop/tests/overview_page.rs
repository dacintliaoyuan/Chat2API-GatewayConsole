//! Window-level tests for the overview page (#170).
//!
//! The page is mounted on a real GPUI window. The fake probe answers `/health`
//! and the instance ledger is a temp file, so the cards, pulse strip and chart
//! are exercised without a live gateway. The 3-second restart confirmation uses
//! the test scheduler's clock, not a real sleep.

mod common;

use std::collections::VecDeque;
use std::ffi::OsString;
use std::future::Future;
use std::net::TcpListener;
use std::path::Path;
use std::pin::Pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use common::TempDir;
use gpui_kit::base::Root;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{
    px, size, AnyWindowHandle, AppContext, Context, Entity, TestAppContext, VisualTestContext,
    Window,
};
use serde_json::{json, Value};

use um_desktop::account::{AuthAdmin, AuthStatus, Credentials, LoadOutcome, VerifyReport};
use um_desktop::app::pages::overview::{MaintenanceRecordsReader, OverviewPage, OverviewSources};
use um_desktop::app::pages::Page;
use um_desktop::app::services::Services;
use um_desktop::app::{ConsoleApp, RequestPreset};
use um_desktop::config::{AutoRefresh, DesktopConfig, RequestResult, TimeRange};
use um_desktop::gateway::{
    ensure_control_token, resolve_gateway_binary, BinaryError, ChildProcess, ControlToken,
    DrainAction, GatewayHttp, GatewayProgram, GatewaySetupFailure, GatewayState, GatewayStatus,
    GatewaySupervisor, InstancePaths, Ownership, ProcessExit, ProcessLauncher, ThreadSleeper,
};
use um_desktop::maintenance::{self, RecordsView};
use um_desktop::overview::Probe;
use um_desktop::recent_issues::LoginRoundsReader;

struct FakeProbe {
    health: Result<Value, String>,
}

struct CountingProbe {
    health: Result<Value, String>,
    calls: Arc<AtomicUsize>,
}

impl Probe for FakeProbe {
    fn get_json(&self, _url: &str) -> Result<Value, String> {
        self.health.clone()
    }
}

struct StateChangingProbe {
    services: Arc<Services>,
    calls: AtomicUsize,
}

struct SameStateProbe {
    services: Arc<Services>,
    calls: AtomicUsize,
}

struct RecoveringPublicationProbe {
    services: Arc<Services>,
    flapping_calls: usize,
    calls: AtomicUsize,
}

struct PortChangingProbe {
    services: Arc<Services>,
    calls: AtomicUsize,
}

impl Probe for PortChangingProbe {
    fn get_json(&self, _url: &str) -> Result<Value, String> {
        if self.calls.fetch_add(1, Ordering::SeqCst) == 0 {
            self.services.set_port(7996);
            let mut gateway = self
                .services
                .gateway
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            gateway.port = 7996;
            gateway.base_url = self.services.base_url();
            drop(gateway);
            self.services.status_revision.advance();
            Ok(health(
                json!({"state": "valid"}),
                json!({"state": "idle"}),
                json!({"rounds": 0}),
            ))
        } else {
            Err("连接被拒绝".into())
        }
    }
}

struct SequenceProbe {
    replies: Mutex<VecDeque<Result<Value, String>>>,
}

impl Probe for SequenceProbe {
    fn get_json(&self, _url: &str) -> Result<Value, String> {
        self.replies
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .pop_front()
            .expect("a probe reply")
    }
}

impl Probe for StateChangingProbe {
    fn get_json(&self, _url: &str) -> Result<Value, String> {
        if self.calls.fetch_add(1, Ordering::SeqCst) == 0 {
            self.services
                .gateway
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .state = GatewayState::SetupFailed {
                reason: r"创建实例目录失败（C:\Users\alice\AppData\Local\Chat2API\instance\profile）：同名文件占用"
                    .to_string(),
                kind: GatewaySetupFailure::ProfilePathOccupied,
            };
            self.services.status_revision.advance();
            Err("连接被拒绝".into())
        } else {
            Ok(health(
                json!({"state": "valid"}),
                json!({"state": "idle"}),
                json!({"rounds": 0}),
            ))
        }
    }
}

impl Probe for SameStateProbe {
    fn get_json(&self, _url: &str) -> Result<Value, String> {
        let call = self.calls.fetch_add(1, Ordering::SeqCst);
        if call == 0 {
            let mut gateway = self
                .services
                .gateway
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            *gateway = GatewayStatus {
                state: GatewayState::Running {
                    ownership: Ownership::Managed,
                },
                port: 7999,
                base_url: "http://127.0.0.1:7999".to_string(),
                supervision_log: gateway.supervision_log.clone(),
            };
            drop(gateway);
            self.services.status_revision.advance();
        }
        Ok(health(
            json!({"state": "valid"}),
            json!({"state": "idle"}),
            json!({"rounds": 0}),
        ))
    }
}

impl Probe for RecoveringPublicationProbe {
    fn get_json(&self, _url: &str) -> Result<Value, String> {
        let call = self.calls.fetch_add(1, Ordering::SeqCst);
        if call < self.flapping_calls {
            let mut gateway = self
                .services
                .gateway
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            gateway.state = GatewayState::Running {
                ownership: Ownership::Managed,
            };
            drop(gateway);
            self.services.status_revision.advance();
            return Err("连接被拒绝".into());
        }
        Ok(health(
            json!({"state": "valid"}),
            json!({"state": "idle"}),
            json!({"rounds": 0}),
        ))
    }
}

impl Probe for CountingProbe {
    fn get_json(&self, _url: &str) -> Result<Value, String> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.health.clone()
    }
}

struct FakeAuth;

struct CountingAuth {
    calls: Arc<AtomicUsize>,
}

struct RecoverableLauncher {
    spawned: Arc<AtomicUsize>,
}

struct RecoverableChild;

struct RecoverableGatewayHttp {
    spawned: Arc<AtomicUsize>,
}

impl ProcessLauncher for RecoverableLauncher {
    fn spawn(
        &self,
        _program: &GatewayProgram,
        _args: &[OsString],
        _envs: &[(OsString, OsString)],
        _stderr_log: &Path,
    ) -> Result<Box<dyn ChildProcess>, String> {
        self.spawned.fetch_add(1, Ordering::SeqCst);
        Ok(Box::new(RecoverableChild))
    }
}

impl ChildProcess for RecoverableChild {
    fn id(&self) -> u32 {
        1
    }

    fn try_wait(&mut self) -> Result<Option<ProcessExit>, String> {
        Ok(None)
    }

    fn kill(&mut self) -> Result<(), String> {
        Ok(())
    }
}

impl GatewayHttp for RecoverableGatewayHttp {
    fn instance_health(&self, base_url: &str, _token: &ControlToken) -> Result<(), String> {
        self.health(base_url)
    }

    fn health(&self, _base_url: &str) -> Result<(), String> {
        if self.spawned.load(Ordering::SeqCst) > 0 {
            Ok(())
        } else {
            Err("fixture: no listener".to_string())
        }
    }

    fn shutdown(&self, _base_url: &str, _token: &ControlToken) -> Result<(), String> {
        Ok(())
    }

    fn port_switch_drain(
        &self,
        _base_url: &str,
        _token: &ControlToken,
        _lease: &str,
        _action: DrainAction,
    ) -> Result<usize, String> {
        Err("fixture: no listener".to_string())
    }

    fn listener_down(&self, _base_url: &str) -> bool {
        true
    }
}

impl AuthAdmin for FakeAuth {
    fn read_status(&self, _base_url: &str, _token: &ControlToken) -> Result<AuthStatus, String> {
        Err("fixture: 认证状态不参与本测试".to_string())
    }

    fn verify(&self, _base_url: &str, _token: &ControlToken) -> Result<VerifyReport, String> {
        Err("fixture: 核验不参与本测试".to_string())
    }

    fn start_visible_login(
        &self,
        _base_url: &str,
        _token: &ControlToken,
    ) -> Result<AuthStatus, String> {
        Err("fixture: 登录不参与本测试".to_string())
    }
}

impl AuthAdmin for CountingAuth {
    fn read_status(&self, _base_url: &str, _token: &ControlToken) -> Result<AuthStatus, String> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Err("fixture: 未确认运行不得读取认证状态".to_string())
    }

    fn verify(&self, _base_url: &str, _token: &ControlToken) -> Result<VerifyReport, String> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Err("fixture: 未确认运行不得核验".to_string())
    }

    fn start_visible_login(
        &self,
        _base_url: &str,
        _token: &ControlToken,
    ) -> Result<AuthStatus, String> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Err("fixture: 未确认运行不得登录".to_string())
    }
}

struct FakeLoginRounds;

struct CountingLoginRounds {
    calls: Arc<AtomicUsize>,
}

struct ScriptedRecordsReader {
    responses: Mutex<VecDeque<async_channel::Receiver<RecordsView>>>,
    calls: AtomicUsize,
    requests: Mutex<Vec<(String, String)>>,
}

impl ScriptedRecordsReader {
    fn new(responses: Vec<async_channel::Receiver<RecordsView>>) -> Self {
        Self {
            responses: Mutex::new(responses.into()),
            calls: AtomicUsize::new(0),
            requests: Mutex::new(Vec::new()),
        }
    }

    fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }

    fn requests(&self) -> Vec<(String, String)> {
        self.requests
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }
}

impl MaintenanceRecordsReader for ScriptedRecordsReader {
    fn read(
        &self,
        base_url: String,
        token: String,
    ) -> Pin<Box<dyn Future<Output = RecordsView> + Send>> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.requests
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .push((base_url, token));
        let response = self
            .responses
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .pop_front();
        Box::pin(async move {
            match response {
                Some(receiver) => receiver
                    .recv()
                    .await
                    .unwrap_or_else(|_| RecordsView::failure("fixture 读取通道关闭")),
                None => RecordsView::failure("fixture 未预期读取维护记录"),
            }
        })
    }
}

impl LoginRoundsReader for FakeLoginRounds {
    fn read_rounds(&self, _base_url: &str, _token: &str) -> Result<Value, String> {
        Ok(json!({"status": "ok", "rounds": []}))
    }
}

impl LoginRoundsReader for CountingLoginRounds {
    fn read_rounds(&self, _base_url: &str, _token: &str) -> Result<Value, String> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Ok(json!({"status": "ok", "rounds": []}))
    }
}

fn sources(health: Result<Value, String>) -> OverviewSources {
    sources_with_probe(Arc::new(FakeProbe { health }))
}

fn sources_with_probe(probe: Arc<dyn Probe + Send + Sync>) -> OverviewSources {
    OverviewSources {
        probe,
        auth: Arc::new(FakeAuth),
        login_rounds: Arc::new(FakeLoginRounds),
    }
}

fn counted_sources(
    health: Result<Value, String>,
) -> (OverviewSources, Arc<AtomicUsize>, Arc<AtomicUsize>) {
    let probe_calls = Arc::new(AtomicUsize::new(0));
    let login_calls = Arc::new(AtomicUsize::new(0));
    (
        OverviewSources {
            probe: Arc::new(CountingProbe {
                health,
                calls: Arc::clone(&probe_calls),
            }),
            auth: Arc::new(FakeAuth),
            login_rounds: Arc::new(CountingLoginRounds {
                calls: Arc::clone(&login_calls),
            }),
        },
        probe_calls,
        login_calls,
    )
}

fn services(dir: &TempDir, credentials: LoadOutcome) -> Arc<Services> {
    let paths = InstancePaths::under(dir.path());
    let status = GatewayStatus {
        state: GatewayState::Running {
            ownership: Ownership::Managed,
        },
        port: 7999,
        base_url: paths.base_url(7999),
        supervision_log: paths.supervision_log.clone(),
    };
    Arc::new(Services::new(
        paths,
        None,
        DesktopConfig {
            intro_dismissed: true,
            ..Default::default()
        },
        credentials,
        Arc::new(Mutex::new(status)),
        Arc::new(Mutex::new(None)),
    ))
}

fn services_with_missing_binary_supervisor(dir: &TempDir) -> Arc<Services> {
    let paths = InstancePaths::under(dir.path());
    let app_dir = dir.path().join("app");
    std::fs::create_dir_all(&app_dir).expect("app directory");
    let program = resolve_gateway_binary(None, &app_dir);
    assert!(matches!(&program, Err(BinaryError::NotFound { .. })));
    let status = GatewayStatus {
        state: GatewayState::SetupFailed {
            reason: "网关资料目录被同名文件占用".to_string(),
            kind: GatewaySetupFailure::ProfilePathOccupied,
        },
        port: 7996,
        base_url: paths.base_url(7996),
        supervision_log: paths.supervision_log.clone(),
    };
    let spawned = Arc::new(AtomicUsize::new(0));
    let mut supervisor = GatewaySupervisor::new(
        7996,
        paths.clone(),
        program,
        Arc::new(RecoverableGatewayHttp {
            spawned: Arc::clone(&spawned),
        }),
        Box::new(RecoverableLauncher { spawned }),
        Box::new(ThreadSleeper),
    );
    let resolver_dir = app_dir.clone();
    supervisor.set_program_resolver(move || resolve_gateway_binary(None, &resolver_dir));
    Arc::new(Services::new(
        paths,
        None,
        DesktopConfig {
            intro_dismissed: true,
            model_api_port: 7996,
            ..Default::default()
        },
        LoadOutcome::Missing,
        Arc::new(Mutex::new(status)),
        Arc::new(Mutex::new(Some(supervisor))),
    ))
}

struct InstantExitChild;

impl ChildProcess for InstantExitChild {
    fn id(&self) -> u32 {
        1
    }

    fn try_wait(&mut self) -> Result<Option<ProcessExit>, String> {
        Ok(Some(ProcessExit { code: Some(0) }))
    }

    fn kill(&mut self) -> Result<(), String> {
        Ok(())
    }
}

struct InstantExitLauncher {
    alive: Arc<AtomicUsize>,
    spawned: Arc<AtomicUsize>,
}

impl ProcessLauncher for InstantExitLauncher {
    fn spawn(
        &self,
        _program: &GatewayProgram,
        _args: &[OsString],
        _envs: &[(OsString, OsString)],
        _stderr_log: &Path,
    ) -> Result<Box<dyn ChildProcess>, String> {
        self.spawned.fetch_add(1, Ordering::SeqCst);
        self.alive.store(1, Ordering::SeqCst);
        Ok(Box::new(InstantExitChild))
    }
}

struct InstantGatewayHttp {
    alive: Arc<AtomicUsize>,
    drain: usize,
}

impl GatewayHttp for InstantGatewayHttp {
    fn instance_health(&self, base_url: &str, _token: &ControlToken) -> Result<(), String> {
        self.health(base_url)
    }

    fn health(&self, _base_url: &str) -> Result<(), String> {
        if self.alive.load(Ordering::SeqCst) > 0 {
            Ok(())
        } else {
            Err("fixture: no listener".into())
        }
    }

    fn shutdown(&self, _base_url: &str, _token: &ControlToken) -> Result<(), String> {
        self.alive.store(0, Ordering::SeqCst);
        Ok(())
    }

    fn port_switch_drain(
        &self,
        _base_url: &str,
        _token: &ControlToken,
        _lease: &str,
        action: DrainAction,
    ) -> Result<usize, String> {
        if action == DrainAction::Commit {
            self.alive.store(0, Ordering::SeqCst);
        }
        Ok(self.drain)
    }

    fn listener_down(&self, _base_url: &str) -> bool {
        true
    }
}

fn free_port() -> u16 {
    let listener = TcpListener::bind(("127.0.0.1", 0)).expect("ephemeral fixture port");
    listener.local_addr().expect("fixture address").port()
}

fn services_with_instant_supervisor(
    dir: &TempDir,
    drain: usize,
) -> (Arc<Services>, Arc<AtomicUsize>) {
    let paths = InstancePaths::under(dir.path());
    let app_dir = dir.path().join("app");
    std::fs::create_dir_all(&app_dir).expect("app directory");
    let alive = Arc::new(AtomicUsize::new(0));
    let spawned = Arc::new(AtomicUsize::new(0));
    let port = free_port();
    let mut supervisor = GatewaySupervisor::new(
        port,
        paths.clone(),
        Ok::<GatewayProgram, BinaryError>(GatewayProgram::plain(
            app_dir.join("fixture-gateway.exe"),
        )),
        Arc::new(InstantGatewayHttp {
            alive: Arc::clone(&alive),
            drain,
        }),
        Box::new(InstantExitLauncher {
            alive,
            spawned: Arc::clone(&spawned),
        }),
        Box::new(ThreadSleeper),
    );
    let status = supervisor.start_or_attach();
    assert!(matches!(status.state, GatewayState::Running { .. }));
    let services = Arc::new(Services::new(
        paths,
        None,
        DesktopConfig {
            intro_dismissed: true,
            model_api_port: port,
            ..Default::default()
        },
        LoadOutcome::Missing,
        Arc::new(Mutex::new(status.clone())),
        Arc::new(Mutex::new(Some(supervisor))),
    ));
    services.publish_gateway_status(status);
    (services, spawned)
}

fn open_page(
    cx: &mut TestAppContext,
    services: Arc<Services>,
    sources: OverviewSources,
) -> (VisualTestContext, Entity<OverviewPage>) {
    open_page_at_height(cx, services, sources, 1600.)
}

fn open_page_at_height(
    cx: &mut TestAppContext,
    services: Arc<Services>,
    sources: OverviewSources,
    height: f32,
) -> (VisualTestContext, Entity<OverviewPage>) {
    open_page_with(
        cx,
        services,
        move |cx, services, sources| OverviewPage::new_with_sources(cx, services, sources),
        sources,
        height,
    )
}

fn open_page_with_records(
    cx: &mut TestAppContext,
    services: Arc<Services>,
    sources: OverviewSources,
    records_reader: Arc<dyn MaintenanceRecordsReader>,
) -> (VisualTestContext, Entity<OverviewPage>) {
    open_page_with(
        cx,
        services,
        move |cx, services, sources| {
            OverviewPage::new_with_sources_and_records(cx, services, sources, records_reader)
        },
        sources,
        1600.,
    )
}

fn open_page_with(
    cx: &mut TestAppContext,
    services: Arc<Services>,
    build_page: impl FnOnce(&mut Context<OverviewPage>, Arc<Services>, OverviewSources) -> OverviewPage,
    sources: OverviewSources,
    height: f32,
) -> (VisualTestContext, Entity<OverviewPage>) {
    let page = Arc::new(Mutex::new(None));
    let page_slot = Arc::clone(&page);
    let mut build_page = Some(build_page);
    let build = move |window: &mut Window, cx: &mut Context<Root>| {
        let build_page = build_page.take().expect("page builder runs once");
        let entity = cx.new(|cx| build_page(cx, services.clone(), sources));
        *page_slot
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(entity.clone());
        Root::new(entity, window, cx)
    };
    let window = cx.open_window(size(px(1060.), px(height)), build);
    let handle: AnyWindowHandle = window.into();
    let page = page
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .take()
        .expect("the window ran its page builder");
    (VisualTestContext::from_window(handle, cx), page)
}

fn open_console(
    cx: &mut TestAppContext,
    services: Arc<Services>,
) -> (VisualTestContext, Entity<ConsoleApp>) {
    let mut app = None;
    let build = |window: &mut Window, cx: &mut Context<Root>| {
        let entity = cx.new(|cx| ConsoleApp::new(window, cx, services.clone()));
        app = Some(entity.clone());
        Root::new(entity, window, cx)
    };
    let window = cx.open_window(size(px(1060.), px(1600.)), build);
    let handle: AnyWindowHandle = window.into();
    (
        VisualTestContext::from_window(handle, cx),
        app.expect("the window ran the console builder"),
    )
}

fn noon_ms() -> i64 {
    use chrono::TimeZone;
    chrono::FixedOffset::east_opt(8 * 3600)
        .expect("valid Beijing offset")
        .with_ymd_and_hms(2026, 12, 10, 12, 0, 0)
        .single()
        .expect("fixed Beijing noon")
        .timestamp_millis()
}

fn beijing(now: i64) -> String {
    use chrono::TimeZone;
    chrono::FixedOffset::east_opt(8 * 3600)
        .expect("valid Beijing offset")
        .timestamp_millis_opt(now)
        .single()
        .expect("fixed Beijing noon")
        .to_rfc3339()
}

fn read(cx: &mut TestAppContext, page: &Entity<OverviewPage>) {
    page.update(cx, |page, cx| page.refresh_at(noon_ms(), cx));
    cx.run_until_parked();
}

fn render(window: &mut VisualTestContext) {
    window.update(|window, cx| window.render_frame(cx));
}

fn label(window: &mut VisualTestContext, id: &'static str) -> Option<String> {
    window.update(|window, _| window.find(id).label().map(str::to_string))
}

fn visible(window: &mut VisualTestContext, id: &'static str) -> bool {
    window.update(|window, _| window.find(id).visible())
}

fn click(window: &mut VisualTestContext, id: &'static str) {
    window.update(|window, cx| window.click(id, cx));
}

fn press(window: &mut VisualTestContext, key: &str) {
    window.update(|window, cx| window.press(key, cx));
}

fn health(authentication: Value, recovery: Value, watch: Value) -> Value {
    json!({
        "status": "ok",
        "models": 3,
        "authentication": authentication,
        "upstream": {"name": "UM"},
        "upstream_reachability": {"state": "ok", "upstream_status": 200},
        "recovery": recovery,
        "watch": watch,
    })
}

fn records_success_view() -> RecordsView {
    maintenance::records_from(&json!({
        "scope": "最近 1 条维护操作记录",
        "rows": [{
            "key": "record-1",
            "at": 1_765_000_000_000i64,
            "action": "account.um_verify",
            "state": "succeeded",
            "result": "核验通过",
            "steps": []
        }]
    }))
}

fn records_empty_view() -> RecordsView {
    maintenance::records_from(&json!({"rows": []}))
}

fn records_channel(view: RecordsView) -> async_channel::Receiver<RecordsView> {
    let (sender, receiver) = async_channel::bounded(1);
    sender.try_send(view).expect("queue records response");
    receiver
}

fn open_records_panel(window: &mut VisualTestContext) {
    click(window, "overview-maintenance-toggle-button");
    render(window);
    click(window, "overview-maintenance-records-button");
    window.cx.run_until_parked();
    render(window);
}

fn reopen_records_panel(window: &mut VisualTestContext) {
    click(window, "overview-maintenance-records-button");
    render(window);
    click(window, "overview-maintenance-records-button");
    window.cx.run_until_parked();
    render(window);
}

fn records_status(window: &mut VisualTestContext) -> String {
    label(window, "overview-maintenance-records-panel").unwrap_or_default()
}

fn ledger_row(at: &str, status: &str, model: &str, request_id: &str) -> Value {
    json!({
        "time": at,
        "service": "chat2api",
        "model": model,
        "stream": true,
        "status": status,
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
        "request_id": request_id,
        "attribution": "absent",
    })
}

fn write_ledger(dir: &TempDir, rows: &[Value]) -> std::path::PathBuf {
    let ledger = dir.path().join("instance").join("usage.jsonl");
    std::fs::create_dir_all(ledger.parent().expect("ledger parent")).expect("create instance");
    let lines = rows
        .iter()
        .map(|row| format!("{row}\n"))
        .collect::<String>();
    std::fs::write(&ledger, lines).expect("write ledger");
    ledger
}

#[gpui_kit::test]
fn auth_card_only_offers_login_when_needed_and_keeps_saved_errors_private(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = TempDir::new("overview-auth-card");
    for (saved, auth, expected, detail, action) in [
        (
            LoadOutcome::Unusable("TEST-PRIVATE-PATH".into()),
            json!({"state": "missing"}),
            "需要重新登录",
            "保存的登录信息不可用，请重新登录",
            true,
        ),
        (
            LoadOutcome::Unusable("TEST-PRIVATE-PATH".into()),
            json!({"state": "unconfigured"}),
            "需要重新登录",
            "保存的登录信息不可用，请重新登录",
            true,
        ),
        (
            LoadOutcome::Unusable("TEST-PRIVATE-PATH".into()),
            json!({"state": "needs_login"}),
            "需要登录",
            "保存的登录信息不可用，请重新登录",
            true,
        ),
        (
            LoadOutcome::Missing,
            json!({"state": "needs_login"}),
            "需要登录",
            "UM 账号",
            true,
        ),
        (
            LoadOutcome::Missing,
            json!({"state": "logging_in"}),
            "登录中",
            "等待",
            false,
        ),
        (
            LoadOutcome::Missing,
            json!({"state": "cancelled"}),
            "已取消登录",
            "UM 账号",
            true,
        ),
        (
            LoadOutcome::Missing,
            json!({"state": "TEST-UNKNOWN"}),
            "未知",
            "暂时无法确认",
            false,
        ),
        (LoadOutcome::Missing, json!({}), "未知", "未返回", false),
        (
            LoadOutcome::Unusable("TEST-PRIVATE-PATH".into()),
            json!({"state": "valid", "label": "UM 会话有效"}),
            "已登录",
            "UM 会话有效",
            false,
        ),
    ] {
        let response = health(auth, json!({"state": "idle"}), json!({"rounds": 0}));
        let (mut window, page) = open_page(cx, services(&dir, saved), sources(Ok(response)));
        read(cx, &page);
        render(&mut window);
        assert_eq!(
            label(&mut window, "overview-status-auth-value").as_deref(),
            Some(expected)
        );
        if expected == "已登录" {
            assert!(
                window.update(|window, _| window.try_find("overview-status-auth-detail").is_none())
            );
        } else {
            let message = label(&mut window, "overview-status-auth-detail").unwrap();
            assert!(message.contains(detail), "{message}");
            assert!(!message.contains("TEST-"));
        }
        assert_eq!(
            window.update(|window, _| window
                .try_find("overview-configure-account")
                .is_some_and(|button| button.visible())),
            action
        );
        if expected == "需要登录" {
            let button = if detail.contains("不可用") {
                "重新登录"
            } else {
                "登录 UM 账号"
            };
            assert_eq!(
                label(&mut window, "overview-configure-account").as_deref(),
                Some(button)
            );
        }
    }
}

#[gpui_kit::test]
fn three_status_cards_show_success_failure_and_not_logged_in(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = TempDir::new("overview-cards");
    let services = services(&dir, LoadOutcome::Missing);
    services
        .gateway
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .state = GatewayState::Running {
        ownership: Ownership::Managed,
    };
    let success = health(
        json!({"state": "valid", "label": "someone@um.edu.mo"}),
        json!({"state": "idle"}),
        json!({"rounds": 2}),
    );
    let (mut window, page) = open_page(cx, services.clone(), sources(Ok(success)));
    read(cx, &page);
    render(&mut window);

    assert_eq!(
        label(&mut window, "overview-status-gateway-value").as_deref(),
        Some("运行中")
    );
    assert_eq!(
        label(&mut window, "overview-status-auth-value").as_deref(),
        Some("已登录")
    );
    assert_eq!(
        label(&mut window, "overview-status-upstream-value").as_deref(),
        Some("可达")
    );
    assert_eq!(
        label(&mut window, "overview-address-base").as_deref(),
        Some("http://127.0.0.1:7999")
    );
    assert_eq!(
        label(&mut window, "overview-address-v1").as_deref(),
        Some("http://127.0.0.1:7999/v1")
    );

    let (mut window, page) = open_page(cx, services.clone(), sources(Err("连接被拒绝".into())));
    read(cx, &page);
    render(&mut window);
    assert_eq!(
        label(&mut window, "overview-status-gateway-value").as_deref(),
        Some("健康接口失败")
    );
    assert_eq!(
        label(&mut window, "overview-status-auth-value").as_deref(),
        Some("未知")
    );
    assert!(window.update(|window, _| window.try_find("overview-configure-account").is_none()));
    assert_eq!(
        label(&mut window, "overview-status-upstream-value").as_deref(),
        Some("未知")
    );
    assert!(
        label(&mut window, "overview-status-gateway-detail")
            .unwrap_or_default()
            .contains("健康接口不可用"),
        "网关失败原因必须留在卡片上"
    );
    assert!(visible(&mut window, "overview-restart-gateway"));

    let missing = health(
        json!({"state": "missing"}),
        json!({"state": "idle"}),
        json!({"rounds": 0}),
    );
    let (mut window, page) = open_page(cx, services, sources(Ok(missing)));
    read(cx, &page);
    render(&mut window);
    assert_eq!(
        label(&mut window, "overview-status-auth-value").as_deref(),
        Some("尚未登录")
    );
    assert_eq!(
        label(&mut window, "overview-login-dot").as_deref(),
        Some("尚未登录")
    );
    assert!(visible(&mut window, "overview-configure-account"));
}

#[gpui_kit::test]
fn toolbar_uses_space_available_to_the_page_without_subtracting_an_absent_sidebar(
    cx: &mut TestAppContext,
) {
    cx.update(gpui_kit::init);
    let dir = TempDir::new("toolbar-width");
    let (mut w, _) = open_page(
        cx,
        services(&dir, LoadOutcome::Missing),
        sources(Ok(health(json!({"state":"valid"}), json!({}), json!({})))),
    );
    let handle = w.update(|window, _| window.window_handle());
    for (width, compact) in [(704., false), (650., true), (704., false)] {
        w.cx.simulate_window_resize(handle, size(px(width), px(700.)));
        render(&mut w);
        w.update(|window, _| {
            assert_eq!(
                window.try_find("overview-more").is_some(),
                compact,
                "{width}"
            );
            for id in [
                "overview-address-base-copy-button",
                "overview-address-v1-copy-button",
            ] {
                assert!(window.find(id).visible());
                assert!(window.find(id).bounds().right() <= px(width));
            }
        });
    }
}

#[gpui_kit::test]
fn non_running_gateway_never_reads_an_unconfirmed_listener(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = TempDir::new("overview-non-running-no-network");
    let services = services(&dir, LoadOutcome::Missing);
    services.paths.ensure_dirs().expect("instance directories");
    ensure_control_token(&services.paths.control_token).expect("control token");
    services
        .gateway
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .state = GatewayState::PortInUse {
        port: 7999,
        reason: "fixture occupied".to_string(),
    };
    let health = health(
        json!({"state": "valid"}),
        json!({"state": "ok", "upstream_status": 200}),
        json!({"rounds": 9}),
    );
    let (sources, probe_calls, login_calls) = counted_sources(Ok(health));
    let (mut window, page) = open_page(cx, services, sources);
    read(cx, &page);
    render(&mut window);

    assert_eq!(
        label(&mut window, "overview-status-gateway-value").as_deref(),
        Some("端口被占用")
    );
    assert_eq!(
        label(&mut window, "overview-status-auth-value").as_deref(),
        Some("未知")
    );
    assert_eq!(
        label(&mut window, "overview-status-upstream-value").as_deref(),
        Some("未知")
    );
    assert_eq!(
        label(&mut window, "overview-pulse-inflight").as_deref(),
        Some("未知")
    );
    let auth_detail = label(&mut window, "overview-status-auth-detail").unwrap_or_default();
    assert!(auth_detail.contains("未读取认证状态"), "{auth_detail}");
    let issues = label(&mut window, "overview-issues-status").unwrap_or_default();
    assert!(issues.contains("未读取：登录轮次"), "{issues}");
    assert!(!issues.contains("登录轮次读取失败"), "{issues}");
    assert_eq!(probe_calls.load(Ordering::SeqCst), 0);
    assert_eq!(login_calls.load(Ordering::SeqCst), 0);
}

#[gpui_kit::test]
fn port_zero_running_status_never_reads_health_or_login(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = TempDir::new("overview-port-zero-no-network");
    let services = services(&dir, LoadOutcome::Missing);
    services.paths.ensure_dirs().expect("instance directories");
    ensure_control_token(&services.paths.control_token).expect("control token");
    services.set_port(0);
    {
        let mut gateway = services
            .gateway
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        gateway.port = 0;
        gateway.base_url = services.base_url();
    }
    let (sources, probe_calls, login_calls) = counted_sources(Ok(health(
        json!({"state": "valid"}),
        json!({"state": "ok", "upstream_status": 200}),
        json!({"rounds": 9}),
    )));
    let (mut window, page) = open_page(cx, services, sources);
    read(cx, &page);
    render(&mut window);

    assert_eq!(
        label(&mut window, "overview-status-auth-value").as_deref(),
        Some("未知")
    );
    assert_eq!(
        label(&mut window, "overview-status-upstream-value").as_deref(),
        Some("未知")
    );
    assert_eq!(probe_calls.load(Ordering::SeqCst), 0);
    assert_eq!(login_calls.load(Ordering::SeqCst), 0);
}

#[gpui_kit::test]
fn stopped_gateway_keeps_health_and_management_reads_unknown(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = TempDir::new("overview-stopped-no-network");
    let services = services(&dir, LoadOutcome::Missing);
    services
        .gateway
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .state = GatewayState::Stopped;
    let (sources, probe_calls, login_calls) = counted_sources(Ok(health(
        json!({"state": "valid"}),
        json!({"state": "ok", "upstream_status": 200}),
        json!({"rounds": 2}),
    )));
    let (mut window, page) = open_page(cx, services, sources);
    read(cx, &page);
    render(&mut window);

    assert_eq!(
        label(&mut window, "overview-status-gateway-value").as_deref(),
        Some("已停止")
    );
    assert_eq!(
        label(&mut window, "overview-status-auth-value").as_deref(),
        Some("未知")
    );
    assert_eq!(
        label(&mut window, "overview-status-upstream-value").as_deref(),
        Some("未知")
    );
    assert_eq!(probe_calls.load(Ordering::SeqCst), 0);
    assert_eq!(login_calls.load(Ordering::SeqCst), 0);
}

#[gpui_kit::test]
fn mismatched_running_status_never_shows_running_for_the_current_address(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    for (name, status_port, status_base, services_port) in [
        ("port", 7998u16, None::<&str>, 7999u16),
        ("address", 7999u16, Some("http://192.0.2.1:7999"), 7999u16),
    ] {
        let dir = TempDir::new(&format!("overview-mismatch-{name}"));
        let services = services(&dir, LoadOutcome::Missing);
        services.paths.ensure_dirs().expect("instance directories");
        ensure_control_token(&services.paths.control_token).expect("control token");
        services.set_port(services_port);
        {
            let mut gateway = services
                .gateway
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            gateway.port = status_port;
            gateway.base_url = status_base
                .map(str::to_string)
                .unwrap_or_else(|| services.paths.base_url(status_port));
        }
        let (sources, probe_calls, login_calls) = counted_sources(Ok(health(
            json!({"state": "valid"}),
            json!({"state": "ok", "upstream_status": 200}),
            json!({"rounds": 2}),
        )));
        let (mut window, page) = open_page(cx, services, sources);
        read(cx, &page);
        render(&mut window);

        assert_eq!(
            label(&mut window, "overview-status-gateway-value").as_deref(),
            Some("未知"),
            "{name}"
        );
        assert_ne!(
            label(&mut window, "overview-status-gateway-value").as_deref(),
            Some("运行中"),
            "{name}"
        );
        let detail = label(&mut window, "overview-status-gateway-detail").unwrap_or_default();
        assert!(detail.contains("不一致"), "{name}: {detail}");
        assert_eq!(
            label(&mut window, "overview-status-auth-value").as_deref(),
            Some("未知"),
            "{name}"
        );
        assert_eq!(
            label(&mut window, "overview-status-upstream-value").as_deref(),
            Some("未知"),
            "{name}"
        );
        assert_eq!(
            label(&mut window, "overview-address-base").as_deref(),
            Some("http://127.0.0.1:7999"),
            "{name}"
        );
        assert_eq!(probe_calls.load(Ordering::SeqCst), 0, "{name}");
        assert_eq!(login_calls.load(Ordering::SeqCst), 0, "{name}");
    }
}

#[gpui_kit::test]
fn non_running_to_running_only_reads_after_the_new_publication(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = TempDir::new("overview-non-running-to-running");
    let services = services(&dir, LoadOutcome::Missing);
    services.paths.ensure_dirs().expect("instance directories");
    ensure_control_token(&services.paths.control_token).expect("control token");
    services
        .gateway
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .state = GatewayState::PortInUse {
        port: 7999,
        reason: "fixture occupied".to_string(),
    };
    let health = health(
        json!({"state": "valid"}),
        json!({"state": "ok", "upstream_status": 200}),
        json!({"rounds": 2}),
    );
    let (sources, probe_calls, login_calls) = counted_sources(Ok(health));
    let (mut window, page) = open_page(cx, services.clone(), sources);
    read(cx, &page);
    render(&mut window);
    assert_eq!(probe_calls.load(Ordering::SeqCst), 0);
    assert_eq!(login_calls.load(Ordering::SeqCst), 0);

    services
        .gateway
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .state = GatewayState::Running {
        ownership: Ownership::Managed,
    };
    services.status_revision.advance();
    services.bump_refresh();
    read(cx, &page);
    render(&mut window);

    assert_eq!(probe_calls.load(Ordering::SeqCst), 1);
    assert_eq!(login_calls.load(Ordering::SeqCst), 1);
    assert_eq!(
        label(&mut window, "overview-status-auth-value").as_deref(),
        Some("已登录")
    );
}

#[gpui_kit::test]
fn same_state_running_republication_discards_the_old_probe(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = TempDir::new("overview-same-state-republication");
    let services = services(&dir, LoadOutcome::Missing);
    services
        .gateway
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .state = GatewayState::Running {
        ownership: Ownership::Managed,
    };
    let probe = Arc::new(SameStateProbe {
        services: Arc::clone(&services),
        calls: AtomicUsize::new(0),
    });
    let (mut window, page) = open_page(cx, services, sources_with_probe(probe.clone()));
    read(cx, &page);
    render(&mut window);

    assert_eq!(probe.calls.load(Ordering::SeqCst), 2);
    assert_eq!(
        label(&mut window, "overview-status-gateway-value").as_deref(),
        Some("运行中")
    );
}

#[gpui_kit::test]
fn unstable_publication_recovers_after_the_bounded_retries(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = TempDir::new("overview-publication-recovers");
    let services = services(&dir, LoadOutcome::Missing);
    services.paths.ensure_dirs().expect("instance directories");
    ensure_control_token(&services.paths.control_token).expect("control token");
    let probe = Arc::new(RecoveringPublicationProbe {
        services: Arc::clone(&services),
        flapping_calls: 4,
        calls: AtomicUsize::new(0),
    });
    let (mut window, page) = open_page(cx, services.clone(), sources_with_probe(probe.clone()));
    page.update(cx, |page, cx| page.start(cx));
    window.cx.run_until_parked();
    window
        .cx
        .executor()
        .advance_clock(Duration::from_millis(200));
    window.cx.run_until_parked();
    render(&mut window);

    assert_eq!(probe.calls.load(Ordering::SeqCst), 5);
    assert_eq!(
        label(&mut window, "overview-status-gateway-value").as_deref(),
        Some("运行中")
    );
    assert_eq!(
        label(&mut window, "overview-status-auth-value").as_deref(),
        Some("已登录")
    );
}

#[gpui_kit::test]
fn auto_refresh_off_still_observes_status_publication_revision(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = TempDir::new("overview-status-revision-auto-off");
    let services = services(&dir, LoadOutcome::Missing);
    services
        .gateway
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .state = GatewayState::Stopped;
    services.paths.ensure_dirs().expect("instance directories");
    ensure_control_token(&services.paths.control_token).expect("control token");
    let mut config = services.config_snapshot();
    config.settings.auto_refresh = AutoRefresh::Off;
    services.store_config(&config);
    let (sources, probe_calls, _) = counted_sources(Ok(health(
        json!({"state": "valid"}),
        json!({"state": "idle"}),
        json!({"rounds": 0}),
    )));
    let (window, page) = open_page(cx, services.clone(), sources);
    page.update(cx, |page, cx| page.start(cx));
    window.cx.run_until_parked();
    window
        .cx
        .executor()
        .advance_clock(Duration::from_millis(200));
    window.cx.run_until_parked();
    assert_eq!(probe_calls.load(Ordering::SeqCst), 0);

    services
        .gateway
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .state = GatewayState::Running {
        ownership: Ownership::Managed,
    };
    window
        .cx
        .executor()
        .advance_clock(Duration::from_millis(200));
    window.cx.run_until_parked();
    assert_eq!(probe_calls.load(Ordering::SeqCst), 0);

    services.status_revision.advance();
    window
        .cx
        .executor()
        .advance_clock(Duration::from_millis(200));
    window.cx.run_until_parked();

    assert_eq!(probe_calls.load(Ordering::SeqCst), 1);
}

#[gpui_kit::test]
fn start_action_publishes_safe_failure_and_refreshes_with_auto_refresh_off(
    cx: &mut TestAppContext,
) {
    cx.update(gpui_kit::init);
    let dir = TempDir::new("overview-start-publishes-failure");
    let services = services_with_missing_binary_supervisor(&dir);
    let mut config = services.config_snapshot();
    config.settings.auto_refresh = AutoRefresh::Off;
    services.store_config(&config);
    let (sources, probe_calls, login_calls) = counted_sources(Ok(health(
        json!({"state": "valid"}),
        json!({"state": "idle"}),
        json!({"rounds": 0}),
    )));
    let (mut window, page) = open_page(cx, services.clone(), sources);
    read(cx, &page);
    render(&mut window);
    let epoch_before = services.refresh_epoch();
    let revision_before = services.status_revision.current();
    let generation_before = services.gateway_instance_generation();

    click(&mut window, "overview-maintenance-toggle-button");
    render(&mut window);
    click(&mut window, "overview-maintenance-action-2-button");
    window.cx.run_until_parked();
    render(&mut window);

    assert_eq!(services.refresh_epoch(), epoch_before + 1);
    assert!(services.status_revision.current() > revision_before);
    assert!(services.gateway_instance_generation() > generation_before);
    assert_eq!(
        label(&mut window, "overview-status-gateway-value").as_deref(),
        Some("缺少网关程序")
    );
    let result = label(&mut window, "overview-maintenance-result").unwrap_or_default();
    assert!(result.contains("未找到网关程序"), "{result}");
    assert!(!result.contains("alice"), "{result}");
    assert!(!result.contains(r"C:\"), "{result}");
    assert_eq!(probe_calls.load(Ordering::SeqCst), 0);
    assert_eq!(login_calls.load(Ordering::SeqCst), 0);

    let binary = dir.path().join("app").join("um-gateway.exe");
    std::fs::write(&binary, b"fixture gateway").expect("install fixture binary");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&binary, std::fs::Permissions::from_mode(0o755))
            .expect("executable fixture");
    }
    click(&mut window, "overview-maintenance-action-2-button");
    window.cx.run_until_parked();
    render(&mut window);

    assert_eq!(
        label(&mut window, "overview-status-gateway-value").as_deref(),
        Some("运行中")
    );
    let result = label(&mut window, "overview-maintenance-result").unwrap_or_default();
    assert_eq!(result, "启动已完成：运行中");
    assert_eq!(probe_calls.load(Ordering::SeqCst), 1);
    assert_eq!(login_calls.load(Ordering::SeqCst), 1);
}

#[gpui_kit::test]
fn protection_restart_publishes_once_and_check_only_keeps_the_instance(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = TempDir::new("overview-protection-restart");
    let (services, spawned) = services_with_instant_supervisor(&dir, 0);
    let (mut window, page) = open_page(
        cx,
        services.clone(),
        sources(Ok(health(
            json!({"state": "valid"}),
            json!({"state": "idle"}),
            json!({"rounds": 0}),
        ))),
    );
    read(cx, &page);
    render(&mut window);
    let generation_before = services.gateway_instance_generation();
    let epoch_before = services.refresh_epoch();

    click(&mut window, "overview-maintenance-toggle-button");
    render(&mut window);
    click(&mut window, "overview-maintenance-action-4-button");
    render(&mut window);
    assert!(visible(&mut window, "overview-maintenance-confirm-4"));
    click(&mut window, "overview-maintenance-confirm-4-button");
    window.cx.run_until_parked();
    render(&mut window);

    assert_eq!(spawned.load(Ordering::SeqCst), 2);
    assert!(services.gateway_running());
    assert!(services.gateway_instance_generation() > generation_before);
    assert_eq!(services.refresh_epoch(), epoch_before + 1);
    assert!(label(&mut window, "overview-status-gateway-value")
        .as_deref()
        .is_some_and(|value| value == "运行中"));

    let (draining, _) = services_with_instant_supervisor(&dir, 1);
    let (mut window, page) = open_page(
        cx,
        draining.clone(),
        sources(Ok(health(
            json!({"state": "valid"}),
            json!({"state": "idle"}),
            json!({"rounds": 0}),
        ))),
    );
    read(cx, &page);
    render(&mut window);
    let generation_before = draining.gateway_instance_generation();
    let epoch_before = draining.refresh_epoch();

    click(&mut window, "overview-maintenance-toggle-button");
    render(&mut window);
    click(&mut window, "overview-maintenance-action-3-button");
    render(&mut window);
    click(&mut window, "overview-maintenance-confirm-3-button");
    window.cx.run_until_parked();
    render(&mut window);

    assert!(visible(&mut window, "maintenance-choice"));
    assert_eq!(draining.gateway_instance_generation(), generation_before);
    assert_eq!(draining.refresh_epoch(), epoch_before);
    assert!(draining.gateway_running());
}

#[gpui_kit::test]
fn confirmed_profile_path_failure_outranks_the_derived_health_error(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = TempDir::new("overview-profile-path-failure");
    let services = services(&dir, LoadOutcome::Missing);
    services
        .gateway
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .state = GatewayState::SetupFailed {
        reason: r"创建实例目录失败（C:\Users\alice\AppData\Local\Chat2API\instance\profile）：同名文件占用"
            .to_string(),
        kind: GatewaySetupFailure::ProfilePathOccupied,
    };
    let (mut window, page) = open_page(cx, services, sources(Err("连接被拒绝".into())));
    read(cx, &page);
    render(&mut window);

    assert_eq!(
        label(&mut window, "overview-status-gateway-value").as_deref(),
        Some("资料目录不可用")
    );
    let detail = label(&mut window, "overview-status-gateway-detail").unwrap_or_default();
    assert!(detail.contains("同名文件占用"), "{detail}");
    assert!(detail.contains("改名"), "{detail}");
    assert!(!detail.contains("alice"), "{detail}");
    assert!(!detail.contains(r"C:\"), "{detail}");
    assert!(!detail.contains("连接被拒绝"), "{detail}");

    // Only the on-screen diagnosis remains. A failure must neither expose
    // the private path nor bring back the removed diagnostic copy action.
    window.update(|w, _| assert!(w.try_find("copy-service-diagnostic-button").is_none()));
    let title = label(&mut window, "overview-status-gateway-value").expect("gateway diagnosis");
    let diagnostic = format!("{title} {detail}");
    assert!(diagnostic.contains("资料目录不可用"), "{diagnostic}");
    assert!(!diagnostic.contains("alice"), "{diagnostic}");
    assert!(!diagnostic.contains(r"C:\"), "{diagnostic}");
}

#[gpui_kit::test]
fn confirmed_control_path_directory_outranks_the_derived_health_error(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = TempDir::new("overview-control-path-failure");
    let services = services(&dir, LoadOutcome::Missing);
    services
        .gateway
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .state = GatewayState::SetupFailed {
        reason: r"读取控制令牌失败（C:\Users\alice\AppData\Local\Chat2API\instance\admin-control-token）：拒绝访问"
            .to_string(),
        kind: GatewaySetupFailure::ControlPathOccupied,
    };
    let (mut window, page) = open_page(cx, services, sources(Err("连接被拒绝".into())));
    read(cx, &page);
    render(&mut window);

    assert_eq!(
        label(&mut window, "overview-status-gateway-value").as_deref(),
        Some("控制文件路径不可用")
    );
    let detail = label(&mut window, "overview-status-gateway-detail").unwrap_or_default();
    assert!(detail.contains("目录占用"), "{detail}");
    assert!(detail.contains("改名"), "{detail}");
    assert!(!detail.contains("alice"), "{detail}");
    assert!(!detail.contains(r"C:\"), "{detail}");
    assert!(!detail.contains("连接被拒绝"), "{detail}");
}

#[gpui_kit::test]
fn missing_gateway_binary_has_a_distinct_install_action(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = TempDir::new("overview-missing-gateway");
    let services = services(&dir, LoadOutcome::Missing);
    services
        .gateway
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .state = GatewayState::SetupFailed {
        reason: r"未找到网关二进制；已尝试：C:\Users\alice\AppData\Local\Chat2API\um-gateway.exe"
            .to_string(),
        kind: GatewaySetupFailure::MissingBinary,
    };
    let (mut window, page) = open_page(cx, services, sources(Err("连接被拒绝".into())));
    read(cx, &page);
    render(&mut window);

    assert_eq!(
        label(&mut window, "overview-status-gateway-value").as_deref(),
        Some("缺少网关程序")
    );
    let detail = label(&mut window, "overview-status-gateway-detail").unwrap_or_default();
    assert!(detail.contains("安装目录"), "{detail}");
    assert!(detail.contains("重新安装"), "{detail}");
    assert!(!detail.contains("alice"), "{detail}");
    assert!(!detail.contains(r"C:\"), "{detail}");
    assert!(!detail.contains("连接被拒绝"), "{detail}");
}

#[gpui_kit::test]
fn running_gateway_with_a_failed_health_probe_is_not_reported_as_stopped(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = TempDir::new("overview-running-health-failure");
    let services = services(&dir, LoadOutcome::Missing);
    services
        .gateway
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .state = GatewayState::Running {
        ownership: Ownership::Managed,
    };
    let (mut window, page) = open_page(cx, services, sources(Err("连接被拒绝".into())));
    read(cx, &page);
    render(&mut window);

    assert_eq!(
        label(&mut window, "overview-status-gateway-value").as_deref(),
        Some("健康接口失败")
    );
    let detail = label(&mut window, "overview-status-gateway-detail").unwrap_or_default();
    assert!(detail.contains("监督器"), "{detail}");
    assert!(detail.contains("仍在运行"), "{detail}");
    assert!(detail.contains("稍后刷新"), "{detail}");
    assert!(!detail.contains("端口被占用"), "{detail}");
    assert!(!detail.contains("缺少网关"), "{detail}");
}

#[gpui_kit::test]
fn running_gateway_with_an_unhealthy_health_body_keeps_the_supervision_detail(
    cx: &mut TestAppContext,
) {
    cx.update(gpui_kit::init);
    let dir = TempDir::new("overview-running-unhealthy-body");
    let services = services(&dir, LoadOutcome::Missing);
    services
        .gateway
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .state = GatewayState::Running {
        ownership: Ownership::Managed,
    };
    let mut unhealthy = health(
        json!({"state": "valid"}),
        json!({"state": "idle"}),
        json!({"rounds": 0}),
    );
    unhealthy["status"] = json!("degraded");
    let (mut window, page) = open_page(cx, services, sources(Ok(unhealthy)));
    read(cx, &page);
    render(&mut window);

    assert_eq!(
        label(&mut window, "overview-status-gateway-value").as_deref(),
        Some("健康接口失败")
    );
    let detail = label(&mut window, "overview-status-gateway-detail").unwrap_or_default();
    assert!(detail.contains("监督器"), "{detail}");
    assert!(detail.contains("接口读数"), "{detail}");
    assert!(detail.contains("degraded"), "{detail}");
    assert!(detail.contains("稍后刷新"), "{detail}");
}

#[gpui_kit::test]
fn a_late_probe_cannot_overwrite_a_confirmed_startup_failure(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = TempDir::new("overview-late-startup-failure");
    let services = services(&dir, LoadOutcome::Missing);
    services
        .gateway
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .state = GatewayState::Running {
        ownership: Ownership::Managed,
    };
    let probe = Arc::new(StateChangingProbe {
        services: Arc::clone(&services),
        calls: AtomicUsize::new(0),
    });
    let login_calls = Arc::new(AtomicUsize::new(0));
    let (mut window, page) = open_page(
        cx,
        services.clone(),
        OverviewSources {
            probe: probe.clone(),
            auth: Arc::new(FakeAuth),
            login_rounds: Arc::new(CountingLoginRounds {
                calls: Arc::clone(&login_calls),
            }),
        },
    );
    read(cx, &page);
    render(&mut window);

    assert_eq!(
        label(&mut window, "overview-status-gateway-value").as_deref(),
        Some("资料目录不可用")
    );
    let detail = label(&mut window, "overview-status-gateway-detail").unwrap_or_default();
    assert!(detail.contains("改名"), "{detail}");
    assert!(!detail.contains("连接被拒绝"), "{detail}");
    assert!(!detail.contains("alice"), "{detail}");
    assert_eq!(probe.calls.load(Ordering::SeqCst), 1);
    assert_eq!(login_calls.load(Ordering::SeqCst), 0);
}

#[gpui_kit::test]
fn a_late_probe_from_the_old_address_is_not_counted_for_the_new_address(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = TempDir::new("overview-late-old-address");
    let services = services(&dir, LoadOutcome::Missing);
    services
        .gateway
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .state = GatewayState::Running {
        ownership: Ownership::Managed,
    };
    let probe = Arc::new(PortChangingProbe {
        services: Arc::clone(&services),
        calls: AtomicUsize::new(0),
    });
    let (mut window, page) = open_page(cx, services, sources_with_probe(probe));
    read(cx, &page);
    render(&mut window);

    assert_eq!(
        label(&mut window, "overview-address-base").as_deref(),
        Some("http://127.0.0.1:7996")
    );
    assert_eq!(
        label(&mut window, "overview-status-gateway-value").as_deref(),
        Some("健康接口失败")
    );
}

#[gpui_kit::test]
fn recovery_clears_the_previous_startup_failure(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = TempDir::new("overview-startup-recovered");
    let services = services(&dir, LoadOutcome::Missing);
    services
        .gateway
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .state = GatewayState::SetupFailed {
        reason: "网关资料目录被同名文件占用".to_string(),
        kind: GatewaySetupFailure::ProfilePathOccupied,
    };
    let probe = Arc::new(SequenceProbe {
        replies: Mutex::new(VecDeque::from([Ok(health(
            json!({"state": "valid"}),
            json!({"state": "idle"}),
            json!({"rounds": 0}),
        ))])),
    });
    let (mut window, page) = open_page(cx, services.clone(), sources_with_probe(probe));
    read(cx, &page);
    render(&mut window);
    assert_eq!(
        label(&mut window, "overview-status-gateway-value").as_deref(),
        Some("资料目录不可用")
    );

    services
        .gateway
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .state = GatewayState::Running {
        ownership: Ownership::Managed,
    };
    read(cx, &page);
    render(&mut window);

    assert_eq!(
        label(&mut window, "overview-status-gateway-value").as_deref(),
        Some("运行中")
    );
    assert!(window.update(|window, _| window.try_find("overview-status-gateway-detail").is_none()));
}

#[gpui_kit::test]
fn overview_toolbar_keeps_direct_actions_and_moves_secondary_ones_in_and_out(
    cx: &mut TestAppContext,
) {
    cx.update(gpui_kit::init);
    let dir = TempDir::new("overview-more");
    let (mut w, page) = open_page(
        cx,
        services(&dir, LoadOutcome::Missing),
        sources(Ok(health(json!({"state":"valid"}), json!({}), json!({})))),
    );
    render(&mut w);
    let handle = w.update(|win, _| {
        assert!(win.try_find("overview-more").is_none());
        assert!(win.find("overview-maintenance-toggle-button").visible());
        assert!(win.find("overview-access-config-button").visible());
        assert!(win.try_find("copy-service-diagnostic-button").is_none());
        win.window_handle()
    });
    read(cx, &page);
    render(&mut w);
    w.cx.simulate_window_resize(handle, size(px(484.), px(430.)));
    render(&mut w);
    w.update(|win, _| {
        for id in [
            "overview-address-base-copy-button",
            "overview-address-v1-copy-button",
            "overview-refresh-button",
            "overview-more",
        ] {
            let b = win.find(id).bounds();
            assert!(
                b.right() <= px(484.) && b.bottom() <= px(210.),
                "{id} {b:?}"
            );
        }
        assert!(win.try_find("copy-service-diagnostic-button").is_none());
        assert_eq!(win.find("overview-more").label(), Some("更多操作"));
        assert_eq!(
            win.find("overview-refresh-button").label(),
            Some("刷新总览")
        );
        assert!(win.try_find("overview-maintenance-toggle-button").is_none());
        assert!(win.try_find("overview-access-config-button").is_none());
    });
    click(&mut w, "overview-more");
    render(&mut w);
    assert!(visible(&mut w, "overview-access-config-button"));
    click(&mut w, "overview-maintenance-toggle-button");
    w.cx.run_until_parked();
    render(&mut w);
    assert!(visible(&mut w, "overview-maintenance-menu"));
    press(&mut w, "escape");
    w.cx.run_until_parked();
    render(&mut w);
    click(&mut w, "overview-more");
    render(&mut w);
    click(&mut w, "overview-access-config-button");
    w.cx.run_until_parked();
    render(&mut w);
    assert!(visible(&mut w, "access-modal"));
    click(&mut w, "access-modal-close-button");
    w.cx.run_until_parked();
    w.cx.simulate_window_resize(handle, size(px(1200.), px(900.)));
    render(&mut w);
    w.update(|win, _| {
        assert!(win.try_find("overview-more").is_none());
        assert!(win.find("overview-access-config-button").visible());
        assert!(win.find("overview-maintenance-toggle-button").visible());
    });
}

#[gpui_kit::test]
fn keyboard_hints_reach_the_more_menu_and_enter_opens_it(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = TempDir::new("overview-more-keys");
    let (mut w, page) = open_page(
        cx,
        services(&dir, LoadOutcome::Missing),
        sources(Ok(health(json!({"state":"valid"}), json!({}), json!({})))),
    );
    read(cx, &page);
    let handle = w.update(|win, _| win.window_handle());
    w.cx.simulate_window_resize(handle, size(px(540.), px(650.)));
    w.update(|win, cx| {
        win.activate_window();
        win.render_frame(cx);
        win.render_frame(cx);
    });
    for id in [
        "overview-address-base-copy-button-hint",
        "overview-address-v1-copy-button-hint",
        "overview-refresh-button-hint",
        "overview-more-hint",
    ] {
        press(&mut w, "tab");
        w.cx.run_until_parked();
        render(&mut w);
        assert!(
            w.update(|win, _| win.try_find(id).is_some()),
            "焦点缺少 {id}"
        );
    }
    press(&mut w, "enter");
    w.cx.run_until_parked();
    render(&mut w);
    assert!(visible(&mut w, "overview-access-config-button"));
    press(&mut w, "escape");
    w.cx.run_until_parked();
    render(&mut w);
    assert!(w.update(|win, _| win.try_find("overview-access-config-button").is_none()));
}

#[gpui_kit::test]
fn overview_copies_both_complete_addresses_without_service_diagnostics(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = TempDir::new("overview-copy");
    let (mut w, page) = open_page(
        cx,
        services(&dir, LoadOutcome::Missing),
        sources(Ok(health(json!({"state":"valid"}), json!({}), json!({})))),
    );
    read(cx, &page);
    render(&mut w);
    w.update(|win, cx| {
        let v1 = win.find("overview-address-v1");
        assert_eq!(v1.label(), Some("http://127.0.0.1:7999/v1"));
        assert!(v1.bounds().size.width < win.find("overview-address-base").bounds().size.width);
        assert!(cx.is_test());
        win.click("overview-address-v1-copy-button", cx);
    });
    render(&mut w);
    assert_eq!(
        w.update(|_, cx| cx.read_from_clipboard().and_then(|v| v.text()))
            .as_deref(),
        Some("http://127.0.0.1:7999/v1")
    );
    assert_eq!(
        label(&mut w, "overview-address-v1-copy").as_deref(),
        Some("已复制")
    );
    click(&mut w, "overview-address-base-copy-button");
    render(&mut w);
    assert_eq!(
        w.update(|_, cx| cx.read_from_clipboard().and_then(|v| v.text()))
            .as_deref(),
        Some("http://127.0.0.1:7999")
    );
    assert_eq!(
        label(&mut w, "overview-address-base-copy").as_deref(),
        Some("已复制")
    );
    w.update(|win, _| {
        assert!(win.try_find("copy-service-diagnostic").is_none());
        assert!(win.try_find("copy-service-diagnostic-button").is_none());
    });
    w.update(|win, cx| {
        win.click("overview-refresh-button", cx);
        win.render_frame(cx);
        assert_eq!(
            win.find("overview-refresh-button").label(),
            Some("正在刷新总览")
        );
    });
    w.cx.run_until_parked();
    render(&mut w);
    assert_eq!(
        label(&mut w, "overview-refresh-button").as_deref(),
        Some("刷新总览")
    );
    w.update(|win, _| assert!(win.try_find("copy-service-diagnostic-button").is_none()));
}

#[gpui_kit::test]
fn the_maintenance_menu_confirms_destructive_actions_and_opens_records(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = TempDir::new("overview-maintenance");
    let services = services(&dir, LoadOutcome::Missing);
    services.paths.ensure_dirs().expect("instance directories");
    ensure_control_token(&services.paths.control_token).expect("control token");
    services
        .gateway
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .state = GatewayState::Running {
        ownership: Ownership::Managed,
    };
    let health = health(
        json!({"state": "valid"}),
        json!({"state": "idle"}),
        json!({"rounds": 0}),
    );
    let reader = Arc::new(ScriptedRecordsReader::new(vec![records_channel(
        maintenance::records_from(&json!({
            "status": "unavailable",
            "reason": "fixture 本机实例没有维护记录来源"
        })),
    )]));
    let (mut window, page) =
        open_page_with_records(cx, services, sources(Ok(health)), reader.clone());
    read(cx, &page);
    render(&mut window);

    click(&mut window, "overview-maintenance-toggle-button");
    render(&mut window);
    assert!(visible(&mut window, "overview-maintenance-menu"));
    click(&mut window, "overview-maintenance-action-4-button");
    render(&mut window);
    assert!(
        window.update(|window, _| window.try_find("overview-maintenance-confirm-4").is_some()),
        "破坏性动作必须先进入确认态"
    );
    click(&mut window, "overview-maintenance-cancel-4-button");
    render(&mut window);
    assert!(
        window.update(|window, _| window.try_find("overview-maintenance-confirm-4").is_none()),
        "取消确认必须恢复原菜单"
    );

    click(&mut window, "overview-maintenance-records-button");
    window.cx.run_until_parked();
    render(&mut window);
    assert!(
        window.update(|window, _| window
            .try_find("overview-maintenance-records-panel")
            .is_some()),
        "维护记录面板必须能打开"
    );
    assert_eq!(reader.calls(), 1);
    assert_eq!(
        records_status(&mut window),
        maintenance::RECORDS_NOT_APPLICABLE
    );
}

#[gpui_kit::test]
fn maintenance_records_never_contact_an_unconfirmed_gateway(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let listener = TcpListener::bind(("127.0.0.1", 0)).expect("fixture listener");
    let port = listener.local_addr().expect("fixture address").port();
    listener
        .set_nonblocking(true)
        .expect("nonblocking listener");

    let dir = TempDir::new("overview-maintenance-records-unconfirmed");
    let services = services(&dir, LoadOutcome::Missing);
    services.paths.ensure_dirs().expect("instance directories");
    ensure_control_token(&services.paths.control_token).expect("control token");
    services.set_port(port);
    {
        let mut status = services.gateway.lock().unwrap();
        status.state = GatewayState::Stopped;
        status.port = port;
        status.base_url = services.paths.base_url(port);
    }
    assert_eq!(services.base_url(), services.paths.base_url(port));
    let (mut window, page) = open_page(
        cx,
        services,
        sources(Ok(health(
            json!({"state": "valid"}),
            json!({"state": "idle"}),
            json!({"rounds": 0}),
        ))),
    );
    read(cx, &page);
    render(&mut window);

    click(&mut window, "overview-maintenance-toggle-button");
    render(&mut window);
    click(&mut window, "overview-maintenance-records-button");
    window.cx.run_until_parked();
    render(&mut window);

    let status = label(&mut window, "overview-maintenance-records-panel").unwrap_or_default();
    assert!(
        matches!(listener.accept(), Err(e) if e.kind() == std::io::ErrorKind::WouldBlock),
        "未确认运行的本机网关不得收到维护记录请求"
    );
    assert!(status.contains("未确认运行"), "{status}");
    assert!(!status.contains("读取失败"), "{status}");
    assert!(!status.contains("没有维护操作记录"), "{status}");
}

#[gpui_kit::test]
fn maintenance_records_require_confirmed_running_at_exact_address_and_port(
    cx: &mut TestAppContext,
) {
    cx.update(gpui_kit::init);
    let cases: Vec<(&str, GatewayState, u16, Option<&str>, u16)> = vec![
        ("stopped", GatewayState::Stopped, 7999, None, 7999),
        (
            "port-in-use",
            GatewayState::PortInUse {
                port: 7999,
                reason: "fixture occupied".to_string(),
            },
            7999,
            None,
            7999,
        ),
        (
            "status-port-mismatch",
            GatewayState::Running {
                ownership: Ownership::Managed,
            },
            7998,
            None,
            7999,
        ),
        (
            "status-address-mismatch",
            GatewayState::Running {
                ownership: Ownership::Managed,
            },
            7999,
            Some("http://192.0.2.1:7999"),
            7999,
        ),
        (
            "services-port-mismatch",
            GatewayState::Running {
                ownership: Ownership::Managed,
            },
            7999,
            None,
            7998,
        ),
        (
            "port-zero",
            GatewayState::Running {
                ownership: Ownership::Managed,
            },
            0,
            None,
            7999,
        ),
    ];
    for (name, state, status_port, status_base, services_port) in cases {
        let dir = TempDir::new(&format!("overview-records-unconfirmed-{name}"));
        let services = services(&dir, LoadOutcome::Missing);
        services.paths.ensure_dirs().expect("instance directories");
        ensure_control_token(&services.paths.control_token).expect("control token");
        services.set_port(services_port);
        {
            let mut gateway = services
                .gateway
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            gateway.state = state;
            gateway.port = status_port;
            gateway.base_url = status_base
                .map(str::to_string)
                .unwrap_or_else(|| services.paths.base_url(status_port));
        }
        let reader = Arc::new(ScriptedRecordsReader::new(Vec::new()));
        let (mut window, page) = open_page_with_records(
            cx,
            services,
            sources(Ok(health(
                json!({"state": "valid"}),
                json!({"state": "idle"}),
                json!({"rounds": 0}),
            ))),
            reader.clone(),
        );
        read(cx, &page);
        render(&mut window);
        open_records_panel(&mut window);

        let status = records_status(&mut window);
        assert_eq!(reader.calls(), 0, "{name}");
        assert!(status.contains("未确认运行"), "{name}: {status}");
        assert!(!status.contains("读取失败"), "{name}: {status}");
        assert!(!status.contains("没有维护操作记录"), "{name}: {status}");
        assert!(!status.contains("不适用"), "{name}: {status}");
    }
}

#[gpui_kit::test]
fn maintenance_records_distinguish_empty_failure_and_success(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = TempDir::new("overview-records-results");
    let services = services(&dir, LoadOutcome::Missing);
    services.paths.ensure_dirs().expect("instance directories");
    ensure_control_token(&services.paths.control_token).expect("control token");
    let (empty_tx, empty_rx) = async_channel::bounded(1);
    let (failure_tx, failure_rx) = async_channel::bounded(1);
    let (success_tx, success_rx) = async_channel::bounded(1);
    let reader = Arc::new(ScriptedRecordsReader::new(vec![
        empty_rx, failure_rx, success_rx,
    ]));
    let (mut window, page) = open_page_with_records(
        cx,
        services.clone(),
        sources(Ok(health(
            json!({"state": "valid"}),
            json!({"state": "idle"}),
            json!({"rounds": 0}),
        ))),
        reader.clone(),
    );
    read(cx, &page);
    render(&mut window);

    open_records_panel(&mut window);
    assert_eq!(reader.calls(), 1);
    assert_eq!(records_status(&mut window), "正在读取维护记录…");
    let requests = reader.requests();
    assert_eq!(requests[0].0, "http://127.0.0.1:7999");
    let expected_token = services.control_token().expect("control token");
    assert_eq!(requests[0].1, expected_token.expose());

    empty_tx
        .try_send(records_empty_view())
        .expect("empty records");
    window.cx.run_until_parked();
    render(&mut window);
    let empty_status = records_status(&mut window);
    assert_eq!(empty_status, "读取范围内没有维护操作记录。");
    assert!(!empty_status.contains("读取失败"));
    assert!(!empty_status.contains("未确认运行"));

    reopen_records_panel(&mut window);
    assert_eq!(reader.calls(), 2);
    assert_eq!(records_status(&mut window), "正在读取维护记录…");
    failure_tx
        .try_send(RecordsView::failure("fixture 连接被拒绝"))
        .expect("failure records");
    window.cx.run_until_parked();
    render(&mut window);
    let failure_status = records_status(&mut window);
    assert_eq!(failure_status, "维护记录读取失败：fixture 连接被拒绝");
    assert!(!failure_status.contains("没有维护操作记录"));
    assert!(!failure_status.contains("未确认运行"));

    reopen_records_panel(&mut window);
    assert_eq!(reader.calls(), 3);
    assert_eq!(records_status(&mut window), "正在读取维护记录…");
    success_tx
        .try_send(records_success_view())
        .expect("success records");
    window.cx.run_until_parked();
    render(&mut window);
    assert_eq!(records_status(&mut window), "最近 1 条维护操作记录");
    assert_eq!(
        window.update(|window, _| window
            .find("overview-maintenance-record-0")
            .label()
            .map(str::to_string)),
        Some("核验登录".to_string())
    );
}

#[gpui_kit::test]
fn maintenance_records_stale_completion_keeps_newer_busy_success_and_failure(
    cx: &mut TestAppContext,
) {
    cx.update(gpui_kit::init);
    let dir = TempDir::new("overview-records-reread-race");
    let services = services(&dir, LoadOutcome::Missing);
    services.paths.ensure_dirs().expect("instance directories");
    ensure_control_token(&services.paths.control_token).expect("control token");
    let mut senders = Vec::new();
    let mut receivers = Vec::new();
    for _ in 0..6 {
        let (sender, receiver) = async_channel::bounded(1);
        senders.push(sender);
        receivers.push(receiver);
    }
    let reader = Arc::new(ScriptedRecordsReader::new(receivers));
    let (mut window, page) = open_page_with_records(
        cx,
        services,
        sources(Ok(health(
            json!({"state": "valid"}),
            json!({"state": "idle"}),
            json!({"rounds": 0}),
        ))),
        reader.clone(),
    );
    read(cx, &page);
    render(&mut window);

    open_records_panel(&mut window);
    assert_eq!(reader.calls(), 1);
    reopen_records_panel(&mut window);
    assert_eq!(reader.calls(), 2);
    assert_eq!(records_status(&mut window), "正在读取维护记录…");
    senders[0]
        .try_send(records_success_view())
        .expect("old success");
    window.cx.run_until_parked();
    render(&mut window);
    assert_eq!(
        records_status(&mut window),
        "正在读取维护记录…",
        "旧任务完成不得清掉新任务的忙态"
    );
    senders[1]
        .try_send(records_success_view())
        .expect("new success");
    window.cx.run_until_parked();
    render(&mut window);
    assert_eq!(records_status(&mut window), "最近 1 条维护操作记录");

    reopen_records_panel(&mut window);
    reopen_records_panel(&mut window);
    assert_eq!(reader.calls(), 4);
    senders[3]
        .try_send(records_success_view())
        .expect("newer success");
    window.cx.run_until_parked();
    render(&mut window);
    senders[2]
        .try_send(RecordsView::failure("fixture 旧失败"))
        .expect("old failure");
    window.cx.run_until_parked();
    render(&mut window);
    assert_eq!(
        records_status(&mut window),
        "最近 1 条维护操作记录",
        "旧失败不得覆盖新成功"
    );

    reopen_records_panel(&mut window);
    reopen_records_panel(&mut window);
    assert_eq!(reader.calls(), 6);
    senders[5]
        .try_send(RecordsView::failure("fixture 新失败"))
        .expect("newer failure");
    window.cx.run_until_parked();
    render(&mut window);
    assert_eq!(
        records_status(&mut window),
        "维护记录读取失败：fixture 新失败"
    );
    senders[4]
        .try_send(records_success_view())
        .expect("old success");
    window.cx.run_until_parked();
    render(&mut window);
    assert_eq!(
        records_status(&mut window),
        "维护记录读取失败：fixture 新失败",
        "旧成功不得覆盖新失败"
    );
}

#[gpui_kit::test]
fn maintenance_records_from_the_old_port_cannot_overwrite_a_new_port_read(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = TempDir::new("overview-records-port-switch");
    let services = services(&dir, LoadOutcome::Missing);
    services.paths.ensure_dirs().expect("instance directories");
    ensure_control_token(&services.paths.control_token).expect("control token");
    let (old_tx, old_rx) = async_channel::bounded(1);
    let (new_tx, new_rx) = async_channel::bounded(1);
    let reader = Arc::new(ScriptedRecordsReader::new(vec![old_rx, new_rx]));
    let (mut window, page) = open_page_with_records(
        cx,
        services.clone(),
        sources(Ok(health(
            json!({"state": "valid"}),
            json!({"state": "idle"}),
            json!({"rounds": 0}),
        ))),
        reader.clone(),
    );
    read(cx, &page);
    render(&mut window);
    open_records_panel(&mut window);
    assert_eq!(reader.calls(), 1);

    services.set_port(7998);
    {
        let mut gateway = services
            .gateway
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        gateway.port = 7998;
        gateway.base_url = services.base_url();
    }
    services.status_revision.advance();
    reopen_records_panel(&mut window);
    assert_eq!(reader.calls(), 2);
    let requests = reader.requests();
    assert_eq!(requests[0].0, "http://127.0.0.1:7999");
    assert_eq!(requests[1].0, "http://127.0.0.1:7998");

    new_tx
        .try_send(records_success_view())
        .expect("new port success");
    window.cx.run_until_parked();
    render(&mut window);
    assert_eq!(records_status(&mut window), "最近 1 条维护操作记录");
    old_tx
        .try_send(records_empty_view())
        .expect("old port empty");
    window.cx.run_until_parked();
    render(&mut window);
    assert_eq!(
        records_status(&mut window),
        "最近 1 条维护操作记录",
        "旧端口回包不得覆盖新端口结果"
    );
}

#[gpui_kit::test]
fn same_address_other_instance_does_not_invalidate_a_pending_read(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let first_dir = TempDir::new("overview-independent-first");
    let second_dir = TempDir::new("overview-independent-second");
    let first = services(&first_dir, LoadOutcome::Missing);
    let second = services(&second_dir, LoadOutcome::Missing);
    assert_eq!(first.base_url(), second.base_url());
    first.paths.ensure_dirs().unwrap();
    ensure_control_token(&first.paths.control_token).unwrap();
    let (tx, rx) = async_channel::bounded(1);
    let reader = Arc::new(ScriptedRecordsReader::new(vec![rx]));
    let (mut window, page) = open_page_with_records(
        cx,
        first,
        sources(Ok(health(
            json!({"state": "valid"}),
            json!({"state": "idle"}),
            json!({"rounds": 0}),
        ))),
        reader.clone(),
    );
    read(cx, &page);
    render(&mut window);
    open_records_panel(&mut window);
    assert_eq!(reader.calls(), 1);
    second.publish_gateway_status(second.gateway_status());
    tx.try_send(records_empty_view()).unwrap();
    window.cx.run_until_parked();
    render(&mut window);
    assert_eq!(records_status(&mut window), "读取范围内没有维护操作记录。");
}

#[gpui_kit::test]
fn maintenance_records_from_before_a_same_port_restart_keep_the_newer_state(
    cx: &mut TestAppContext,
) {
    cx.update(gpui_kit::init);
    let dir = TempDir::new("overview-records-same-port-restart");
    let services = services(&dir, LoadOutcome::Missing);
    services.paths.ensure_dirs().expect("instance directories");
    ensure_control_token(&services.paths.control_token).expect("control token");
    let (old_tx, old_rx) = async_channel::bounded(1);
    let (new_tx, new_rx) = async_channel::bounded(1);
    let reader = Arc::new(ScriptedRecordsReader::new(vec![old_rx, new_rx]));
    let (mut window, page) = open_page_with_records(
        cx,
        services.clone(),
        sources(Ok(health(
            json!({"state": "valid"}),
            json!({"state": "idle"}),
            json!({"rounds": 0}),
        ))),
        reader.clone(),
    );
    read(cx, &page);
    render(&mut window);
    open_records_panel(&mut window);
    assert_eq!(reader.calls(), 1);

    services
        .gateway
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .state = GatewayState::Stopped;
    services.status_revision.advance();
    services
        .gateway
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .state = GatewayState::Running {
        ownership: Ownership::Managed,
    };
    services.status_revision.advance();

    reopen_records_panel(&mut window);
    assert_eq!(reader.calls(), 2);
    assert_eq!(records_status(&mut window), "正在读取维护记录…");
    old_tx
        .try_send(records_success_view())
        .expect("pre-restart success");
    window.cx.run_until_parked();
    render(&mut window);
    assert_eq!(
        records_status(&mut window),
        "正在读取维护记录…",
        "同端口重启前的回包不得清掉新任务忙态"
    );
    new_tx
        .try_send(records_empty_view())
        .expect("post-restart empty");
    window.cx.run_until_parked();
    render(&mut window);
    assert_eq!(records_status(&mut window), "读取范围内没有维护操作记录。");
    let requests = reader.requests();
    assert_eq!(requests[0].0, "http://127.0.0.1:7999");
    assert_eq!(requests[1].0, "http://127.0.0.1:7999");
}

#[derive(Clone, Copy, PartialEq)]
enum Replacement {
    SwitchPort,
    RestartDuringVerify,
    RestartDuringLogin,
}

struct ReplacedDuringVerification {
    services: Arc<Services>,
    replacement: Replacement,
    login_attempts: AtomicUsize,
}

impl AuthAdmin for ReplacedDuringVerification {
    fn read_status(&self, _: &str, _: &ControlToken) -> Result<AuthStatus, String> {
        Err("模拟状态不可用".into())
    }

    fn verify(&self, _base: &str, _: &ControlToken) -> Result<VerifyReport, String> {
        if self.replacement == Replacement::RestartDuringVerify {
            self.services.status_revision.advance();
        } else if self.replacement == Replacement::SwitchPort {
            let mut gateway = self.services.gateway.lock().expect("gateway");
            gateway.port = 7998;
            gateway.base_url = self.services.paths.base_url(7998);
        }
        VerifyReport::parse(&json!({"verify": "needs_login", "checked_epoch": 1}))
    }

    fn start_visible_login(&self, _base: &str, _: &ControlToken) -> Result<AuthStatus, String> {
        self.login_attempts.fetch_add(1, Ordering::SeqCst);
        if self.replacement == Replacement::RestartDuringLogin {
            self.services.status_revision.advance();
        }
        Err("原实例登录未完成".into())
    }
}

fn maintenance_while_restarting(cx: &mut TestAppContext, action: &'static str) {
    cx.update(gpui_kit::init);
    let dir = TempDir::new("overview-maintenance-during-restart");
    let services = services(&dir, LoadOutcome::Missing);
    services.paths.ensure_dirs().expect("instance directories");
    ensure_control_token(&services.paths.control_token).expect("control token");
    let calls = Arc::new(AtomicUsize::new(0));
    let mut sources = sources(Ok(health(
        json!({"state": "valid"}),
        json!({"state": "idle"}),
        json!({"rounds": 0}),
    )));
    sources.auth = Arc::new(CountingAuth {
        calls: Arc::clone(&calls),
    });
    let (mut window, page) = open_page_with_records(
        cx,
        Arc::clone(&services),
        sources,
        Arc::new(ScriptedRecordsReader::new(Vec::new())),
    );
    read(cx, &page);
    render(&mut window);
    click(&mut window, "overview-maintenance-toggle-button");
    render(&mut window);

    // start_or_attach has advanced the revision, but the previous Running
    // status is still visible until the same-port replacement is ready.
    let replacing = services.supervisor.lock().expect("supervisor");
    let previous = services.gateway.lock().expect("running").clone();
    services.status_revision.advance();
    click(&mut window, action);
    *services.gateway.lock().expect("replacement") = previous;
    drop(replacing);
    window.cx.run_until_parked();
    render(&mut window);
    let status = label(&mut window, "overview-maintenance-result").unwrap_or_default();
    assert_eq!(calls.load(Ordering::SeqCst), 0, "{status}");
    assert!(status.contains("未确认运行"), "{status}");

    // A new, explicit action after publication may use the replacement.
    click(&mut window, action);
    window.cx.run_until_parked();
    render(&mut window);
    assert!(calls.load(Ordering::SeqCst) > 0);
}

#[gpui_kit::test]
fn maintenance_while_restarting_cannot_verify_an_unpublished_instance(cx: &mut TestAppContext) {
    maintenance_while_restarting(cx, "overview-maintenance-action-0-button");
}

#[gpui_kit::test]
fn maintenance_while_restarting_cannot_use_old_status_to_log_in(cx: &mut TestAppContext) {
    maintenance_while_restarting(cx, "overview-maintenance-action-1-button");
}

fn maintenance_across_replacement(
    cx: &mut TestAppContext,
    replacement: Replacement,
    action: &'static str,
) {
    cx.update(gpui_kit::init);
    let dir = TempDir::new("overview-verification-replacement");
    let services = services(&dir, LoadOutcome::Missing);
    services.paths.ensure_dirs().expect("instance directories");
    ensure_control_token(&services.paths.control_token).expect("control token");
    let auth = Arc::new(ReplacedDuringVerification {
        services: Arc::clone(&services),
        replacement,
        login_attempts: AtomicUsize::new(0),
    });
    let mut sources = sources(Ok(health(
        json!({"state": "valid"}),
        json!({"state": "idle"}),
        json!({"rounds": 0}),
    )));
    sources.auth = auth.clone();
    let (mut window, page) = open_page_with_records(
        cx,
        services,
        sources,
        Arc::new(ScriptedRecordsReader::new(Vec::new())),
    );
    read(cx, &page);
    render(&mut window);
    click(&mut window, "overview-maintenance-toggle-button");
    render(&mut window);
    click(&mut window, action);
    window.cx.run_until_parked();
    render(&mut window);
    assert_eq!(
        auth.login_attempts.load(Ordering::SeqCst),
        usize::from(replacement == Replacement::RestartDuringLogin)
    );
    let status = label(&mut window, "overview-maintenance-result").unwrap_or_default();
    assert!(
        status.contains("网关") && status.contains("已变化"),
        "{status}"
    );
    assert!(
        !status.contains("已完成") && !status.contains("正在执行"),
        "{status}"
    );
}

#[gpui_kit::test]
fn maintenance_verify_drops_result_after_port_change(cx: &mut TestAppContext) {
    maintenance_across_replacement(
        cx,
        Replacement::SwitchPort,
        "overview-maintenance-action-0-button",
    );
}

#[gpui_kit::test]
fn maintenance_login_never_acts_on_verification_from_replaced_instance(cx: &mut TestAppContext) {
    maintenance_across_replacement(
        cx,
        Replacement::RestartDuringVerify,
        "overview-maintenance-action-1-button",
    );
}

#[gpui_kit::test]
fn maintenance_login_discards_result_from_replaced_instance(cx: &mut TestAppContext) {
    maintenance_across_replacement(
        cx,
        Replacement::RestartDuringLogin,
        "overview-maintenance-action-1-button",
    );
}

#[gpui_kit::test]
fn mismatched_running_status_never_reads_login_rounds_or_runs_maintenance_login(
    cx: &mut TestAppContext,
) {
    cx.update(gpui_kit::init);
    let dir = TempDir::new("overview-mismatch-login");
    let services = services(&dir, LoadOutcome::Missing);
    services.paths.ensure_dirs().expect("instance directories");
    ensure_control_token(&services.paths.control_token).expect("control token");
    {
        let mut gateway = services
            .gateway
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        gateway.port = 7998;
        gateway.base_url = services.paths.base_url(7998);
    }
    let probe_calls = Arc::new(AtomicUsize::new(0));
    let login_calls = Arc::new(AtomicUsize::new(0));
    let auth_calls = Arc::new(AtomicUsize::new(0));
    let sources = OverviewSources {
        probe: Arc::new(CountingProbe {
            health: Ok(health(
                json!({"state": "valid"}),
                json!({"state": "ok", "upstream_status": 200}),
                json!({"rounds": 2}),
            )),
            calls: Arc::clone(&probe_calls),
        }),
        auth: Arc::new(CountingAuth {
            calls: Arc::clone(&auth_calls),
        }),
        login_rounds: Arc::new(CountingLoginRounds {
            calls: Arc::clone(&login_calls),
        }),
    };
    let reader = Arc::new(ScriptedRecordsReader::new(Vec::new()));
    let (mut window, page) = open_page_with_records(cx, services, sources, reader.clone());
    read(cx, &page);
    render(&mut window);
    assert_eq!(probe_calls.load(Ordering::SeqCst), 0);
    assert_eq!(login_calls.load(Ordering::SeqCst), 0);

    click(&mut window, "overview-maintenance-toggle-button");
    render(&mut window);
    click(&mut window, "overview-maintenance-action-0-button");
    window.cx.run_until_parked();
    render(&mut window);
    let verify_result = label(&mut window, "overview-maintenance-result").unwrap_or_default();
    assert!(verify_result.contains("未确认运行"), "{verify_result}");
    assert_eq!(auth_calls.load(Ordering::SeqCst), 0);

    click(&mut window, "overview-maintenance-action-1-button");
    window.cx.run_until_parked();
    render(&mut window);
    let login_result = label(&mut window, "overview-maintenance-result").unwrap_or_default();
    assert!(login_result.contains("未确认运行"), "{login_result}");
    assert_eq!(auth_calls.load(Ordering::SeqCst), 0);

    click(&mut window, "overview-maintenance-records-button");
    window.cx.run_until_parked();
    render(&mut window);
    assert_eq!(reader.calls(), 0);
    assert!(records_status(&mut window).contains("未确认运行"));
}

#[gpui_kit::test]
fn address_chips_follow_the_current_gateway_port(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = TempDir::new("overview-address");
    let services = services(&dir, LoadOutcome::Missing);
    let health = health(
        json!({"state": "valid"}),
        json!({"state": "idle"}),
        json!({"rounds": 0}),
    );
    let (mut window, page) = open_page(cx, services.clone(), sources(Ok(health)));
    read(cx, &page);
    render(&mut window);
    assert_eq!(
        label(&mut window, "overview-address-base").as_deref(),
        Some("http://127.0.0.1:7999")
    );

    services.set_port(8123);
    page.update(cx, |page, cx| page.refresh_at(noon_ms(), cx));
    cx.run_until_parked();
    render(&mut window);
    assert_eq!(
        label(&mut window, "overview-address-base").as_deref(),
        Some("http://127.0.0.1:8123")
    );
    assert_eq!(
        label(&mut window, "overview-address-v1").as_deref(),
        Some("http://127.0.0.1:8123/v1")
    );
}

#[gpui_kit::test]
fn gateway_restart_needs_a_second_click_and_cancels_after_three_seconds(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = TempDir::new("overview-restart");
    let services = services(&dir, LoadOutcome::Missing);
    services
        .gateway
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .state = GatewayState::Running {
        ownership: Ownership::Managed,
    };
    let (mut window, page) = open_page(cx, services, sources(Err("连接被拒绝".into())));
    read(cx, &page);
    render(&mut window);

    click(&mut window, "overview-restart-gateway-button");
    render(&mut window);
    assert!(visible(&mut window, "overview-restart-confirm-button"));
    assert!(visible(&mut window, "overview-restart-cancel-button"));
    assert_eq!(
        label(&mut window, "overview-restart-countdown").as_deref(),
        Some("3 秒内再次点击确认")
    );

    window.cx.executor().advance_clock(Duration::from_secs(1));
    window.cx.run_until_parked();
    render(&mut window);
    assert_eq!(
        label(&mut window, "overview-restart-countdown").as_deref(),
        Some("2 秒内再次点击确认")
    );

    window.cx.executor().advance_clock(Duration::from_secs(2));
    window.cx.run_until_parked();
    render(&mut window);
    assert!(
        window.update(|window, _| window.try_find("overview-restart-confirm-button").is_none()),
        "三秒后确认态必须自动取消"
    );
    assert!(visible(&mut window, "overview-restart-gateway"));

    click(&mut window, "overview-restart-gateway-button");
    render(&mut window);
    click(&mut window, "overview-restart-cancel-button");
    render(&mut window);
    assert!(
        window.update(|window, _| window.try_find("overview-restart-confirm-button").is_none()),
        "取消后恢复原按钮"
    );

    click(&mut window, "overview-restart-gateway-button");
    render(&mut window);
    click(&mut window, "overview-restart-confirm-button");
    render(&mut window);
    assert_eq!(
        label(&mut window, "overview-restart-status").as_deref(),
        Some("正在重启…")
    );
    window.cx.run_until_parked();
    render(&mut window);
    assert!(
        label(&mut window, "overview-restart-failed")
            .unwrap_or_default()
            .contains("网关监督不可用"),
        "没有监督对象时必须显示失败原因"
    );
}

#[gpui_kit::test]
fn the_pulse_strip_never_invents_a_zero_for_missing_readings(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = TempDir::new("overview-pulse");
    let services = services(
        &dir,
        LoadOutcome::Loaded(Credentials {
            account: "someone@um.edu.mo".to_string(),
            password: "secret".to_string(),
        }),
    );
    let health = health(
        json!({"state": "valid", "label": "someone@um.edu.mo"}),
        json!({"state": "waiting", "next_attempt_epoch": 1700000000.0}),
        json!({"rounds": 3, "thread_alive": true}),
    );
    let (mut window, page) = open_page(cx, services, sources(Ok(health)));
    read(cx, &page);
    render(&mut window);

    assert_eq!(
        label(&mut window, "overview-pulse-inflight").as_deref(),
        Some("未知")
    );
    assert_eq!(
        label(&mut window, "overview-pulse-first-token").as_deref(),
        Some("暂无")
    );
    assert_eq!(
        label(&mut window, "overview-pulse-speed").as_deref(),
        Some("暂无")
    );
    assert_eq!(
        label(&mut window, "overview-pulse-recovery").as_deref(),
        Some("等待自动重登")
    );
    assert!(label(&mut window, "overview-pulse-watch")
        .unwrap_or_default()
        .contains("3 轮"));
    assert_eq!(
        label(&mut window, "overview-pulse-queue").as_deref(),
        Some("暂无")
    );
}

#[gpui_kit::test]
fn pinned_usage_keeps_the_exact_count_and_compares_a_different_hour(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = TempDir::new("overview-precise-reading");
    let mut row = ledger_row(
        &beijing(noon_ms()),
        "ok",
        "fixture-model",
        "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
    );
    row["input_tokens"] = json!(13_828);
    row["total_tokens"] = json!(13_830);
    write_ledger(&dir, &[row]);
    let (mut window, page) = open_page(
        cx,
        services(&dir, LoadOutcome::Missing),
        sources(Ok(health(
            json!({"state":"valid"}),
            json!({"state":"idle"}),
            json!({"rounds":1}),
        ))),
    );
    read(cx, &page);
    render(&mut window);
    let peak = "overview-chart-line-point-12";
    window.update(|w, cx| w.hover(peak, cx));
    render(&mut window);
    let value = label(&mut window, "overview-chart-readout").unwrap();
    assert!(value.contains("13,830"), "{value}");
    window.update(|w, _| {
        let tip = w.find("usage-tooltip").bounds();
        let viewport = w.viewport_size();
        assert!(tip.size.height > px(0.) && tip.left() >= px(0.) && tip.right() <= viewport.width);
        assert!(tip.top() >= px(0.) && tip.bottom() <= viewport.height);
    });
    click(&mut window, peak);
    render(&mut window);
    let pinned = label(&mut window, "overview-chart-pinned").unwrap();
    assert!(pinned.contains("13,830"));
    let position = |window: &mut VisualTestContext| {
        window.update(|w, _| w.find("overview-chart-pinned").bounds().origin)
    };
    let fixed = position(&mut window);
    window.update(|w, _| {
        assert!(
            w.try_find("overview-chart-readout").is_none(),
            "固定值只显示一次"
        );
    });
    window.update(|w, cx| w.hover("overview-chart-line-point-13", cx));
    render(&mut window);
    assert_eq!(position(&mut window), fixed, "悬停其他时段不能挪动固定读数");
    let compare = label(&mut window, "overview-chart-readout").unwrap();
    assert!(
        compare.contains("13:00") && compare.contains("Token 0"),
        "{compare}"
    );
    assert_eq!(
        label(&mut window, "overview-chart-pinned"),
        Some(pinned.clone())
    );
    window.update(|w, cx| w.hover("overview-chart-line-point-11", cx));
    render(&mut window);
    assert!(label(&mut window, "overview-chart-readout")
        .unwrap()
        .contains("11:00"));
    click(&mut window, "overview-chart-mode-bar-button");
    render(&mut window);
    window.update(|w, cx| w.hover("overview-chart-bucket-13", cx));
    render(&mut window);
    assert_eq!(label(&mut window, "overview-chart-readout"), Some(compare));
    assert_eq!(label(&mut window, "overview-chart-pinned"), Some(pinned));
}

#[gpui_kit::test]
fn the_usage_chart_switches_metric_and_mode_and_pins_a_bucket(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = TempDir::new("overview-chart");
    let services = services(&dir, LoadOutcome::Missing);
    let ledger = write_ledger(
        &dir,
        &[ledger_row(
            &beijing(noon_ms()),
            "ok",
            "fixture-model",
            "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        )],
    );
    assert!(ledger.exists());
    let health = health(
        json!({"state": "valid"}),
        json!({"state": "idle"}),
        json!({"rounds": 1}),
    );
    let (mut window, page) = open_page(cx, services, sources(Ok(health)));
    read(cx, &page);
    render(&mut window);

    assert!(visible(&mut window, "overview-chart-line-point-0"));
    window.update(|w, _| {
        assert!(
            w.find("usage-performance").bounds().bottom()
                <= w.find("overview-chart").bounds().top(),
            "宽窗先显示用量分析，再显示用量趋势"
        );
        let chart = w.find("overview-chart").bounds();
        let first = w.find("overview-chart-line-point-0").bounds();
        let last = w.find("overview-chart-line-point-23").bounds();
        assert!((first.center().x - chart.left()).abs() <= px(1.));
        assert!((last.center().x - chart.right()).abs() <= px(1.));
        for (tick, label) in [(0, "00:00"), (23, "23:00")] {
            let id = format!("overview-chart-tick-{tick}");
            let node = w.find(id);
            assert_eq!(node.label(), Some(label));
            let rect = node.bounds();
            assert!(rect.size.width >= px(39.), "{label} 的刻度空间过小");
            assert!(rect.left() >= chart.left() - px(1.) && rect.right() <= chart.right() + px(1.));
        }
    });
    click(&mut window, "overview-chart-mode-bar-button");
    render(&mut window);
    assert!(visible(&mut window, "overview-chart-bucket-0"));
    assert!(label(&mut window, "overview-chart-readout")
        .unwrap_or_default()
        .contains("Token"));

    click(&mut window, "overview-chart-metric-requests-button");
    render(&mut window);
    assert!(label(&mut window, "overview-chart-readout")
        .unwrap_or_default()
        .contains("请求"));

    assert_eq!(
        label(&mut window, "overview-chart-scale").as_deref(),
        Some("请求，刻度 0、1")
    );
    click(&mut window, "overview-chart-bucket-0");
    render(&mut window);
    assert!(visible(&mut window, "overview-chart-pinned"));
    assert!(label(&mut window, "overview-chart-pinned")
        .unwrap_or_default()
        .starts_with("已固定"));

    click(&mut window, "overview-chart-mode-line-button");
    render(&mut window);
    assert!(visible(&mut window, "overview-chart-line-point-0"));

    click(&mut window, "overview-chart");
    render(&mut window);
    let before = label(&mut window, "overview-chart-pinned").unwrap_or_default();
    press(&mut window, "right");
    render(&mut window);
    let after = label(&mut window, "overview-chart-pinned").unwrap_or_default();
    assert_ne!(before, after, "左右方向键必须切换固定时段");
}

#[gpui_kit::test]
fn the_recent_issue_evidence_opens_requests_with_the_preset(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = TempDir::new("overview-evidence");
    write_ledger(
        &dir,
        &[ledger_row(
            &beijing(noon_ms()),
            "upstream_unavailable",
            "fixture-model",
            "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
        )],
    );
    let services = services(&dir, LoadOutcome::Missing);
    services.set_port(0);
    let (mut window, app) = open_console(cx, services);
    window.cx.run_until_parked();
    window.update(|_, cx| app.update(cx, |app, cx| app.refresh_overview_at(noon_ms(), cx)));
    window.cx.run_until_parked();
    render(&mut window);

    assert!(visible(&mut window, "overview-issue-evidence-0"));
    click(&mut window, "overview-issue-evidence-0");
    render(&mut window);

    assert_eq!(window.update(|_, cx| app.read(cx).page()), Page::Requests);
    assert_eq!(
        window.update(|_, cx| app.read(cx).requests_preset(cx)),
        Some(RequestPreset {
            result: RequestResult::Failed,
            range: TimeRange::Today,
        })
    );
    window.cx.run_until_parked();
    render(&mut window);
    assert!(visible(&mut window, "requests-drawer"));
    click(&mut window, "request-related-logs");
    window.cx.run_until_parked();
    render(&mut window);
    assert_eq!(window.update(|_, cx| app.read(cx).page()), Page::Logs);
    window.update(|w, cx| w.press("alt-left", cx));
    render(&mut window);
    assert!(visible(&mut window, "requests-drawer"));
    click(&mut window, "evidence-back");
    render(&mut window);
    assert_eq!(window.update(|_, cx| app.read(cx).page()), Page::Overview);
}

#[gpui_kit::test]
fn the_upstream_fault_rows_open_requests_with_the_failed_preset(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = TempDir::new("overview-fault-diagnose");
    let services = services(&dir, LoadOutcome::Missing);
    let faults = services.paths.upstream_faults.clone();
    std::fs::create_dir_all(faults.parent().expect("fault parent")).expect("fault dir");
    std::fs::write(
        &faults,
        json!({
            "active": {
                "classification": "timeout",
                "failures": 1,
                "started_epoch": 1765000000.0,
                "last_epoch": 1765000100.0,
                "source": "business_request"
            },
            "history": [{
                "classification": "upstream_5xx",
                "failures": 2,
                "started_epoch": 1764990000.0,
                "last_epoch": 1764990100.0,
                "recovered_epoch": 1764990200.0,
                "recovery_source": "background_probe",
                "source": "business_request",
                "upstream_status": 502
            }]
        })
        .to_string(),
    )
    .expect("write fault record");
    services.set_port(0);
    let (mut window, app) = open_console(cx, services);
    window.cx.run_until_parked();
    window.update(|_, cx| app.update(cx, |app, cx| app.refresh_overview_at(noon_ms(), cx)));
    window.cx.run_until_parked();
    render(&mut window);
    window.update(|window, cx| {
        window.scroll(
            "page-overview-scroll",
            gpui_kit::ScrollDelta::Pixels(gpui_kit::point(px(0.), px(-1600.))),
            cx,
        );
    });
    render(&mut window);

    assert!(visible(&mut window, "overview-fault-active-diagnose"));
    assert!(visible(&mut window, "overview-fault-diagnose-0"));
    let original = window.update(|w, _| w.find("overview-fault-diagnose-0").bounds().top());
    click(&mut window, "overview-fault-diagnose-0");
    render(&mut window);

    assert_eq!(window.update(|_, cx| app.read(cx).page()), Page::Requests);
    assert_eq!(
        window.update(|_, cx| app.read(cx).requests_preset(cx)),
        Some(RequestPreset {
            result: RequestResult::Failed,
            range: TimeRange::Today,
        })
    );
    window.update(|w, cx| w.press("alt-left", cx));
    render(&mut window);
    assert_eq!(window.update(|_, cx| app.read(cx).page()), Page::Overview);
    assert_eq!(
        window.update(|w, _| w.find("overview-fault-diagnose-0").bounds().top()),
        original
    );
}

#[gpui_kit::test]
fn the_first_read_shows_skeletons_instead_of_a_full_page_spinner(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = TempDir::new("overview-skeleton");
    let services = services(&dir, LoadOutcome::Missing);
    let health = health(
        json!({"state": "valid"}),
        json!({"state": "idle"}),
        json!({"rounds": 0}),
    );
    let (mut window, page) = open_page(cx, services, sources(Ok(health)));
    render(&mut window);

    assert!(visible(&mut window, "overview-status-gateway-skeleton"));
    assert_eq!(
        label(&mut window, "overview-status-gateway-skeleton").as_deref(),
        Some("正在读取…")
    );
    assert_eq!(
        label(&mut window, "overview-status-auth-value").as_deref(),
        Some("未知")
    );
    assert_eq!(
        label(&mut window, "overview-login-dot").as_deref(),
        Some("未知")
    );
    assert_ne!(
        label(&mut window, "overview-status-auth-value").as_deref(),
        Some("尚未登录")
    );
    assert!(
        window.update(|window, _| window.try_find("page-overview-spinner").is_none()),
        "首次加载不应整页转圈"
    );

    read(cx, &page);
    render(&mut window);
    assert!(window.update(|window, _| window
        .try_find("overview-status-gateway-skeleton")
        .is_none()));
    assert_eq!(
        label(&mut window, "overview-status-auth-value").as_deref(),
        Some("已登录")
    );
    assert_eq!(
        label(&mut window, "overview-login-dot").as_deref(),
        Some("已登录")
    );
}

#[gpui_kit::test]
fn usage_metrics_stack_without_success_in_a_narrow_window(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = TempDir::new("overview-metric-pairs");
    let (mut window, page) = open_page(
        cx,
        services(&dir, LoadOutcome::Missing),
        sources(Ok(health(
            json!({"state":"valid"}),
            json!({"state":"idle"}),
            json!({"rounds":1}),
        ))),
    );
    read(cx, &page);
    render(&mut window);
    let handle = window.update(|w, _| {
        assert_eq!(
            w.find("usage-requests").bounds().top(),
            w.find("usage-output").bounds().top()
        );
        w.window_handle()
    });
    window
        .cx
        .simulate_window_resize(handle, size(px(436.), px(1900.)));
    render(&mut window);
    window.update(|w, _| {
        let requests = w.find("usage-requests").bounds();
        assert!(w.try_find("usage-success").is_none());
        let input = w.find("usage-input").bounds();
        let output = w.find("usage-output").bounds();
        assert!(input.top() >= requests.bottom());
        assert!(output.top() >= input.bottom());
        assert!(
            w.find("usage-performance").bounds().bottom()
                <= w.find("overview-chart").bounds().top(),
            "窄窗的用量分析也应完整排在用量趋势之前"
        );
    });
}

#[gpui_kit::test]
fn zoomed_trend_readout_precedes_the_ring_and_five_model_rows_fit(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = TempDir::new("zoomed-legend");
    let rows: Vec<_> = (1..=5)
        .map(|i| {
            ledger_row(
                &beijing(noon_ms()),
                "ok",
                &format!("model-{i}"),
                &format!("{i:032x}"),
            )
        })
        .collect();
    write_ledger(&dir, &rows);
    let (mut window, page) = open_page(
        cx,
        services(&dir, LoadOutcome::Missing),
        sources(Ok(health(
            json!({"state":"valid"}),
            json!({"state":"idle"}),
            json!({"rounds":1}),
        ))),
    );
    let handle = window.update(|w, cx| {
        let mut config = DesktopConfig::default();
        config.settings.zoom = um_desktop::config::Zoom::new(150).unwrap();
        config.settings.compact = true;
        um_desktop::app::theme::apply_metrics(&config, w, cx);
        w.window_handle()
    });
    window
        .cx
        .simulate_window_resize(handle, size(px(456.), px(2600.)));
    read(cx, &page);
    render(&mut window);
    window.update(|w, _| {
        let plot = w.find("overview-chart").bounds();
        let label = w.find("overview-chart-readout").bounds();
        let first = w.find("usage-share-0").bounds();
        assert!(
            label.top() >= plot.bottom() && label.bottom() < first.top(),
            "窄窗读数应紧随趋势图，不能隔着模型图例：{plot:?} {label:?} {first:?}"
        );
        let legend = w.find("usage-models").bounds();
        let last = w.find("usage-share-4").bounds();
        assert!(
            last.bottom() <= legend.bottom() + px(1.),
            "第五个模型被截断：{last:?} {legend:?}"
        );
    });
}

#[gpui_kit::test]
fn usage_scope_tracks_yesterday_and_excludes_cancelled(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = TempDir::new("usage-scope");
    let svc = services(&dir, LoadOutcome::Missing);
    let now = noon_ms();
    write_ledger(
        &dir,
        &[
            ledger_row(&beijing(now), "ok", "today", &format!("{:032x}", 1)),
            ledger_row(
                &beijing(now),
                "upstream_unavailable",
                "today",
                &format!("{:032x}", 2),
            ),
            ledger_row(&beijing(now), "cancelled", "today", &format!("{:032x}", 3)),
            ledger_row(
                &beijing(now - 86400000),
                "ok",
                "older",
                &format!("{:032x}", 4),
            ),
        ],
    );
    let (mut window, page) = open_page(
        cx,
        svc.clone(),
        sources(Ok(health(
            json!({"state":"valid"}),
            json!({"state":"idle"}),
            json!({"rounds":1}),
        ))),
    );
    read(cx, &page);
    render(&mut window);
    window.update(|w, _| assert!(w.try_find("usage-success").is_none()));
    assert_eq!(label(&mut window, "usage-requests").as_deref(), Some("3"));
    let detail = label(&mut window, "usage-performance").unwrap();
    assert!(detail.contains("平均首字") && !detail.contains("结果未知"));
    click(&mut window, "usage-range-yesterday");
    window.cx.run_until_parked();
    render(&mut window);
    window.update(|w, _| assert!(w.try_find("usage-success").is_none()));
    assert_eq!(label(&mut window, "usage-requests").as_deref(), Some("1"));
    assert!(label(&mut window, "usage-share-0")
        .unwrap()
        .contains("older"));
    assert_eq!(
        svc.config_snapshot().settings.usage_range.key(),
        "yesterday"
    );
    write_ledger(
        &dir,
        &[ledger_row(
            &beijing(now),
            "unknown",
            "today",
            &format!("{:032x}", 5),
        )],
    );
    click(&mut window, "usage-range-today");
    window.cx.run_until_parked();
    render(&mut window);
    assert!(label(&mut window, "usage-performance")
        .unwrap()
        .contains("结果未知 1 条"));
}

#[gpui_kit::test]
fn test_usage_filters_summary_and_model_legend(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = TempDir::new("model-share");
    let svc = services(&dir, LoadOutcome::Missing);
    let mut rows = Vec::new();
    for (i, source) in ["daily", "speed_test", "context_probe", "unknown"]
        .iter()
        .enumerate()
    {
        let mut row = ledger_row(&beijing(noon_ms()), "ok", source, &format!("{i:032x}"));
        if i < 3 {
            row["request_source"] = json!(source);
        }
        rows.push(row);
    }
    write_ledger(&dir, &rows);
    let (mut w, page) = open_page(
        cx,
        svc.clone(),
        sources(Ok(health(
            json!({"state":"valid"}),
            json!({"state":"idle"}),
            json!({"rounds":1}),
        ))),
    );
    read(cx, &page);
    render(&mut w);
    for (button, count) in [
        ("usage-source-test", "2"),
        ("usage-source-daily", "1"),
        ("usage-source-all", "4"),
    ] {
        click(&mut w, button);
        w.cx.run_until_parked();
        render(&mut w);
        assert_eq!(label(&mut w, "usage-requests").as_deref(), Some(count));
        assert!(window_missing(&mut w, count));
    }
    fn window_missing(w: &mut VisualTestContext, count: &str) -> bool {
        w.update(|window, _| window.try_find(format!("usage-share-{count}")).is_none())
    }
}

#[gpui_kit::test]
fn overview_issues_stay_on_today_all_sources_across_range_and_source_filters(
    cx: &mut TestAppContext,
) {
    cx.update(gpui_kit::init);
    let dir = TempDir::new("overview-issues-today");
    let svc = services(&dir, LoadOutcome::Missing);
    let now = noon_ms();
    let yesterday = now - 86_400_000;
    let rows = [
        (
            yesterday,
            "upstream_unavailable",
            "yesterday-failed",
            "daily",
        ),
        (now, "ok", "today-daily", "daily"),
        (now, "upstream_unavailable", "today-daily-failed", "daily"),
        (
            now,
            "upstream_unavailable",
            "today-test-failed",
            "speed_test",
        ),
        (
            now,
            "upstream_missing_finish_reason",
            "today-test-truncated",
            "speed_test",
        ),
    ]
    .into_iter()
    .enumerate()
    .map(|(index, (at, status, model, source))| {
        let mut row = ledger_row(&beijing(at), status, model, &format!("{:032x}", index + 1));
        row["request_source"] = json!(source);
        row
    })
    .collect::<Vec<_>>();
    write_ledger(&dir, &rows);

    let (mut window, page) = open_page(
        cx,
        svc,
        sources(Ok(health(
            json!({"state":"valid"}),
            json!({"state":"idle"}),
            json!({"rounds":0}),
        ))),
    );
    read(cx, &page);
    for (filter, expected_requests) in [
        (None, "4"),
        (Some("usage-range-yesterday"), "1"),
        (Some("usage-source-test"), "0"),
        (Some("usage-range-today"), "2"),
    ] {
        if let Some(filter) = filter {
            click(&mut window, filter);
            window.cx.run_until_parked();
        }
        render(&mut window);
        assert_eq!(
            label(&mut window, "usage-requests").as_deref(),
            Some(expected_requests)
        );
        let status = label(&mut window, "overview-issues-status").unwrap();
        assert!(status.starts_with("近期问题 3 项"), "{filter:?}: {status}");
        assert!(!status.contains("4 项"), "{filter:?}: {status}");
    }
}

#[gpui_kit::test]
fn activity_uses_current_gateway_not_daily_averages(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = TempDir::new("gateway-activity");
    let services = services(&dir, LoadOutcome::Missing);
    let mut h = health(
        json!({"state":"valid"}),
        json!({"state":"idle"}),
        json!({"rounds":3}),
    );
    h["activity"] = json!({"in_flight":4,"queued":2,"first_token_ms":123,"output_per_second":45.7});
    let (mut w, page) = open_page(cx, services, sources(Ok(h)));
    read(cx, &page);
    render(&mut w);
    for (id, value) in [
        ("overview-pulse-inflight", "4"),
        ("overview-pulse-queue", "2"),
        ("overview-pulse-first-token", "123 ms"),
        ("overview-pulse-speed", "45.7 Token/秒"),
    ] {
        assert_eq!(label(&mut w, id).as_deref(), Some(value));
    }
    assert_eq!(
        label(&mut w, "overview-pulse-card").as_deref(),
        Some("实时状态")
    );
    click(&mut w, "overview-pulse-help");
    assert!(label(&mut w, "overview-pulse-help-text")
        .unwrap()
        .contains("首字等待"));
    w.update(|w, _| assert!(w.try_find("overview-pulse-watch").is_none()));
}

#[gpui_kit::test]
fn log_link_uses_exact_request_and_returns_to_live_tab(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = TempDir::new("logs-to-request");
    let id = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    let svc = services(&dir, LoadOutcome::Missing);
    svc.set_port(0);
    write_ledger(
        &dir,
        &[ledger_row(&beijing(noon_ms()), "ok", "fixture-model", id)],
    );
    std::fs::write(
        &svc.paths.service_log,
        format!(
            "{}\n",
            json!({"request_id":id,"event":"request_summary","final":"ok"})
        ),
    )
    .unwrap();
    let (mut win, app) = open_console(cx, svc);
    win.cx.run_until_parked();
    render(&mut win);
    click(&mut win, "nav-logs");
    render(&mut win);
    click(&mut win, "log-request-aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa");
    win.cx.run_until_parked();
    render(&mut win);
    assert!(visible(&mut win, "requests-drawer"));
    click(&mut win, "evidence-back");
    render(&mut win);
    assert_eq!(win.update(|_, cx| app.read(cx).page()), Page::Logs);
    assert!(visible(&mut win, "page-logs-live"));
}

#[gpui_kit::test]
fn removed_request_never_opens_an_unrelated_drawer(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = TempDir::new("missing-request");
    let svc = services(&dir, LoadOutcome::Missing);
    svc.set_port(0);
    write_ledger(
        &dir,
        &[ledger_row(
            &beijing(noon_ms()),
            "ok",
            "other",
            "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
        )],
    );
    std::fs::write(
        &svc.paths.service_log,
        "{\"event\":\"no_id\"}\n{\"request_id\":\"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\"}\n",
    )
    .unwrap();
    let (mut win, app) = open_console(cx, svc);
    win.cx.run_until_parked();
    render(&mut win);
    click(&mut win, "nav-logs");
    render(&mut win);
    win.update(|w, _| assert!(w.try_find("log-request-").is_none()));
    click(&mut win, "log-request-aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa");
    win.cx.run_until_parked();
    render(&mut win);
    assert!(label(&mut win, "requests-notice")
        .unwrap()
        .contains("未找到"));
    win.update(|w, _| assert!(w.try_find("requests-drawer").is_none()));
    click(&mut win, "evidence-back");
    render(&mut win);
    assert_eq!(win.update(|_, cx| app.read(cx).page()), Page::Logs);
}

#[gpui_kit::test]
fn recent_issues_use_the_models_page_read_result(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = TempDir::new("overview-model-issues");
    let services = services(&dir, LoadOutcome::Missing);
    services.set_port(0);
    services.gateway.lock().unwrap().state = GatewayState::Running {
        ownership: Ownership::Managed,
    };
    let (mut window, _app) = open_console(cx, services);
    window.cx.run_until_parked();
    render(&mut window);

    // 隔离实例没有管理令牌，模型页会给出实际的读取错误。
    let status = label(&mut window, "overview-issues-status").unwrap();
    assert!(status.contains("上下文探测读取失败"), "{status}");
    assert!(!status.contains("目录/测试读取失败") && !status.contains("尚未读取"));
}

#[gpui_kit::test]
fn unpin_button_stays_stable_on_hover_and_clears_via_toggle_button_or_escape(
    cx: &mut TestAppContext,
) {
    cx.update(gpui_kit::init);
    let dir = TempDir::new("overview-unpin");
    write_ledger(
        &dir,
        &[ledger_row(
            &beijing(noon_ms()),
            "ok",
            "gpt-test",
            &format!("{:032x}", 1),
        )],
    );
    let (mut window, page) = open_page(
        cx,
        services(&dir, LoadOutcome::Missing),
        sources(Ok(health(
            json!({"state":"valid"}),
            json!({"state":"idle"}),
            json!({"rounds":1}),
        ))),
    );
    read(cx, &page);
    render(&mut window);

    let peak = "overview-chart-line-point-12";
    click(&mut window, peak);
    render(&mut window);
    let pinned_pos = window.update(|w, _| w.find("overview-chart-pinned").bounds().origin);
    let unpin_pos = window.update(|w, _| w.find("usage-unpin").bounds().origin);

    window.update(|w, cx| w.hover("overview-chart-line-point-13", cx));
    render(&mut window);
    window.update(|w, _| {
        assert_eq!(
            w.find("overview-chart-pinned").bounds().origin,
            pinned_pos,
            "悬停对比时固定读数不应位移"
        );
        assert_eq!(
            w.find("usage-unpin").bounds().origin,
            unpin_pos,
            "悬停对比时取消固定按钮不应跳动"
        );
    });

    // 再次点击同一时段取消固定
    click(&mut window, peak);
    render(&mut window);
    window.update(|w, _| {
        assert!(w.try_find("overview-chart-pinned").is_none());
        assert!(w.try_find("usage-unpin").is_none());
    });

    // 再次固定并通过按钮取消
    click(&mut window, peak);
    render(&mut window);
    assert!(visible(&mut window, "usage-unpin"));
    click(&mut window, "usage-unpin");
    render(&mut window);
    window.update(|w, _| {
        assert!(w.try_find("overview-chart-pinned").is_none());
        assert!(w.try_find("usage-unpin").is_none());
    });

    // 再次固定，将焦点移到柱状/折线切换按钮后按 Esc 仍能取消固定
    click(&mut window, peak);
    render(&mut window);
    click(&mut window, "overview-chart-mode-bar-button");
    render(&mut window);
    assert!(visible(&mut window, "overview-chart-pinned"));
    window.simulate_keystrokes("escape");
    render(&mut window);
    window.update(|w, _| {
        assert!(
            w.try_find("overview-chart-pinned").is_none(),
            "焦点移出图表后按 Esc 也应取消固定"
        );
    });
}

fn chart_with_token_samples(
    cx: &mut TestAppContext,
    dir: &TempDir,
    samples: &[(i64, Option<i64>)],
) -> VisualTestContext {
    cx.update(gpui_kit::init);
    // 指定时段分别有真实 Token 或缺失读数。其余时段没有请求，用量为有效的 0。
    let rows = samples
        .iter()
        .map(|&(hour, token_count)| {
            let mut row = ledger_row(
                &beijing(noon_ms() + (hour - 12) * 3_600_000),
                "unknown",
                "gpt-test",
                &format!("{hour:032x}"),
            );
            if let Some(tokens) = token_count {
                row["status"] = json!("ok");
                row["input_tokens"] = json!(tokens);
                row["output_tokens"] = json!(0);
                row["total_tokens"] = json!(tokens);
                row["usage_source"] = json!("upstream");
            } else {
                row["input_tokens"] = Value::Null;
                row["output_tokens"] = Value::Null;
                row["total_tokens"] = Value::Null;
                row["usage_source"] = json!("missing");
            }
            row
        })
        .collect::<Vec<_>>();
    write_ledger(dir, &rows);
    let (mut window, page) = open_page(
        cx,
        services(dir, LoadOutcome::Missing),
        sources(Ok(health(
            json!({"state":"valid"}),
            json!({"state":"idle"}),
            json!({"rounds":1}),
        ))),
    );
    read(cx, &page);
    render(&mut window);
    window
}

#[gpui_kit::test]
fn line_chart_keeps_grid_and_blocks_pinning_missing_samples(cx: &mut TestAppContext) {
    let dir = TempDir::new("overview-missing-samples");
    let mut window = chart_with_token_samples(cx, &dir, &[(12, None)]);

    assert!(
        visible(&mut window, "overview-chart-line-grid"),
        "即使存在缺失样本，折线图也应保留完整背景网格线"
    );
    let missing_interval = "overview-chart-interval-12";
    window.update(|w, cx| w.hover(missing_interval, cx));
    render(&mut window);
    assert_eq!(
        label(&mut window, "overview-chart-readout").as_deref(),
        Some("12:00 · 暂无数据")
    );
    click(&mut window, missing_interval);
    render(&mut window);
    window.update(|w, _| {
        assert!(
            w.try_find("overview-chart-pinned").is_none(),
            "缺失样本不应被固定"
        );
    });
    // 切换指标到请求数（该桶有 1 条请求），再切回 Token（该桶无 Token 样本）时不应残留隐藏固定态
    click(&mut window, "overview-chart-metric-requests-button");
    render(&mut window);
    click(&mut window, missing_interval);
    render(&mut window);
    assert!(visible(&mut window, "overview-chart-pinned"));
    click(&mut window, "overview-chart-metric-tokens-button");
    render(&mut window);
    window.update(|w, _| {
        assert!(w.try_find("overview-chart-pinned").is_none());
        assert!(w.try_find("usage-unpin").is_none());
    });
    // 无数据时固定读数会被隐藏，切回原指标才能确认固定状态确实清空。
    click(&mut window, "overview-chart-metric-requests-button");
    render(&mut window);
    window.update(|w, _| {
        assert!(w.try_find("overview-chart-pinned").is_none());
        assert!(w.try_find("usage-unpin").is_none());
    });
}

#[gpui_kit::test]
fn chart_arrows_skip_gaps_and_pin_real_zeroes(cx: &mut TestAppContext) {
    let dir = TempDir::new("overview-keyboard-gaps");
    let mut window = chart_with_token_samples(
        cx,
        &dir,
        &[
            (0, None),
            (1, None),
            (2, Some(9)),
            (3, None),
            (4, None),
            (22, None),
            (23, None),
        ],
    );
    click(&mut window, "overview-chart");
    render(&mut window);
    for (key, expected) in [
        ("escape", None),
        ("right", Some((2, 9))),
        ("right", Some((5, 0))),
        ("left", Some((2, 9))),
        ("left", Some((2, 9))),
        ("escape", None),
        ("left", Some((21, 0))),
        ("right", Some((21, 0))),
    ] {
        press(&mut window, key);
        render(&mut window);
        let pinned = window.update(|w, _| {
            w.try_find("overview-chart-pinned")
                .and_then(|node| node.label().map(str::to_string))
        });
        let expected =
            expected.map(|(hour, tokens)| format!("已固定 · {hour:02}:00 · Token {tokens}"));
        assert_eq!(
            pinned, expected,
            "按 {key} 后应跳过缺失时段，保留真实 0 和正值，不跨越边界"
        );
    }
    click(&mut window, "overview-chart-metric-requests-button");
    render(&mut window);
    press(&mut window, "left");
    render(&mut window);
    assert_eq!(
        label(&mut window, "overview-chart-pinned").as_deref(),
        Some("已固定 · 20:00 · 请求 0")
    );
}

#[gpui_kit::test]
fn chart_arrows_never_pin_a_day_without_samples(cx: &mut TestAppContext) {
    let dir = TempDir::new("overview-keyboard-all-missing");
    let samples = (0..24).map(|hour| (hour, None)).collect::<Vec<_>>();
    let mut window = chart_with_token_samples(cx, &dir, &samples);
    click(&mut window, "overview-chart");
    render(&mut window);
    for key in ["escape", "right", "left"] {
        press(&mut window, key);
        render(&mut window);
        window.update(|w, _| {
            assert!(w.try_find("overview-chart-pinned").is_none());
            assert!(w.try_find("usage-unpin").is_none());
        });
    }
    click(&mut window, "overview-chart-metric-requests-button");
    render(&mut window);
    window.update(|w, _| {
        assert!(w.try_find("overview-chart-pinned").is_none());
        assert!(w.try_find("usage-unpin").is_none());
    });
}

#[gpui_kit::test]
fn expanded_models_use_one_wheel_per_scroll_region(cx: &mut TestAppContext) {
    use gpui_kit::{point, InputEvent as _, ScrollDelta, ScrollEvent};
    cx.update(gpui_kit::init);
    cx.update(|cx| cx.set_reduce_motion(true));
    let dir = TempDir::new("overview-legend-wheel");
    let rows: Vec<_> = (0..10)
        .map(|i| {
            ledger_row(
                &beijing(noon_ms()),
                "ok",
                &format!("model-{i}"),
                &format!("{i:032x}"),
            )
        })
        .collect();
    write_ledger(&dir, &rows);
    let (mut window, page) = open_page_at_height(
        cx,
        services(&dir, LoadOutcome::Missing),
        sources(Ok(health(
            json!({"state":"valid"}),
            json!({"state":"idle"}),
            json!({"rounds":1}),
        ))),
        850.,
    );
    read(cx, &page);
    render(&mut window);
    window.update(|w, cx| {
        let target = w.find("usage-models").bounds().center().y;
        w.scroll(
            "page-overview-scroll",
            ScrollDelta::Pixels(point(px(0.), px(480.) - target)),
            cx,
        );
    });
    render(&mut window);
    click(&mut window, "usage-models-expand");
    render(&mut window);
    let top = |v: &mut VisualTestContext| v.update(|w, _| w.find("usage-models").bounds().top());
    let wheel = |v: &mut VisualTestContext, y: f32| {
        v.update(|w, cx| {
            let position = w.find("usage-models").bounds().center();
            assert!(w.find("page-overview-scroll").bounds().contains(&position));
            w.dispatch_event(
                ScrollEvent {
                    position,
                    delta: ScrollDelta::Pixels(point(px(0.), px(y))),
                    ..Default::default()
                }
                .to_platform_input(),
                cx,
            );
            w.render_frame(cx);
        });
    };
    let start = top(&mut window);
    let first = |v: &mut VisualTestContext| v.update(|w, _| w.find("usage-share-2").bounds().top());
    let row = first(&mut window);
    wheel(&mut window, -32.);
    assert_eq!(top(&mut window), start, "图例有剩余空间时页面应保持原位");
    assert_eq!(first(&mut window), row - px(32.));
    wheel(&mut window, -900.);
    assert_eq!(top(&mut window), start, "大步触底不能同时滚动页面");
    wheel(&mut window, -20.);
    let bottom = top(&mut window);
    assert!(bottom < start, "触底后下一步应交还页面");
    wheel(&mut window, 900.);
    assert_eq!(top(&mut window), bottom);
    wheel(&mut window, 20.);
    assert!(top(&mut window) > bottom, "到顶后下一步应交还页面");
}

#[gpui_kit::test]
fn model_trend_folds_five_series_and_restores_hidden_models(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = TempDir::new("overview-model-merge");
    let mut rows = Vec::new();
    let mut seq = 1u64;
    for model_idx in 1..=10 {
        // 保持排序稳定：模型 1 请求最多，模型 9/10 请求最少
        let count = 11 - model_idx;
        for _ in 0..count {
            rows.push(ledger_row(
                &beijing(noon_ms()),
                "ok",
                &format!("model-{model_idx:02}"),
                &format!("{seq:032x}"),
            ));
            seq += 1;
        }
    }
    write_ledger(&dir, &rows);
    let (mut window, page) = open_page(
        cx,
        services(&dir, LoadOutcome::Missing),
        sources(Ok(health(
            json!({"state":"valid"}),
            json!({"state":"idle"}),
            json!({"rounds":1}),
        ))),
    );
    read(cx, &page);
    render(&mut window);
    assert!(visible(&mut window, "usage-models-merged-note"));
    window.update(|w, _| assert!(w.try_find("usage-restore-models").is_none()));

    assert!(visible(&mut window, "usage-share-4"));
    assert!(label(&mut window, "usage-share-5")
        .unwrap()
        .contains("其他"));
    window.update(|w, _| assert!(w.try_find("usage-share-6").is_none()));
    click(&mut window, "usage-models-expand");
    render(&mut window);
    assert!(label(&mut window, "usage-share-5")
        .unwrap()
        .contains("model-06"));
    window.update(|w, cx| {
        w.scroll(
            "usage-models",
            gpui_kit::ScrollDelta::Pixels(gpui_kit::point(px(0.), px(-240.))),
            cx,
        );
    });
    render(&mut window);
    for id in ["usage-share-5", "usage-share-6", "usage-share-7"] {
        click(&mut window, id);
        render(&mut window);
    }
    click(&mut window, "usage-share-8");
    render(&mut window);
    click(&mut window, "usage-share-9");
    render(&mut window);
    click(&mut window, "usage-models-collapse");
    render(&mut window);
    window.update(|w, _| {
        assert!(
            w.try_find("usage-models-merged-note").is_none(),
            "其余模型全部隐藏后不应继续提示已绘制其他模型"
        );
    });
    assert!(visible(&mut window, "usage-restore-models"));

    click(&mut window, "usage-restore-models");
    render(&mut window);
    assert!(visible(&mut window, "usage-models-merged-note"));
    window.update(|w, _| assert!(w.try_find("usage-restore-models").is_none()));
}

#[gpui_kit::test]
fn model_trend_keeps_one_identity_and_exact_values_across_modes(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    cx.update(|cx| cx.set_reduce_motion(true));
    let dir = TempDir::new("overview-model-lines");
    let mut rows = vec![];
    for (n, name) in ["amber", "violet", "amber"].iter().enumerate() {
        let mut row = ledger_row(&beijing(noon_ms()), "ok", name, &format!("{:032x}", n + 1));
        row["request_source"] = json!("daily");
        rows.push(row);
    }
    write_ledger(&dir, &rows);
    let (mut window, page) = open_page(
        cx,
        services(&dir, LoadOutcome::Missing),
        sources(Ok(health(
            json!({"state":"valid"}),
            json!({"state":"idle"}),
            json!({"rounds":1}),
        ))),
    );
    read(cx, &page);
    render(&mut window);
    click(&mut window, "overview-chart-metric-requests-button");
    render(&mut window);
    assert!(label(&mut window, "usage-share-0")
        .unwrap()
        .contains("amber"));
    click(&mut window, "overview-chart-interval-12");
    render(&mut window);
    let readings = label(&mut window, "usage-pinned-models").unwrap();
    assert!(
        readings.contains("amber 2") && readings.contains("violet 1"),
        "{readings}"
    );
    // Hover is a temporary emphasis. It must never toggle a model, move
    // the axis, change a pin or steal the other series' colour on re-entry.
    let dot_alpha = |window: &mut VisualTestContext, id: &'static str| {
        window.update(|w, _| {
            let b = w.find(id).bounds().scale(w.scale_factor());
            w.painted_quads()
                .iter()
                .find_map(|q| {
                    let solid = q.background.as_solid()?;
                    (b.contains(&q.bounds.center()) && q.bounds.size == b.size && solid.s > 0.2)
                        .then_some(solid.a)
                })
                .expect("each data point has a visible model colour")
        })
    };
    let alpha = |w: &mut VisualTestContext| {
        (
            dot_alpha(w, "overview-chart-dot-12-0"),
            dot_alpha(w, "overview-chart-dot-12-1"),
        )
    };
    let base = alpha(&mut window);
    let scale = label(&mut window, "overview-chart-scale");
    window.update(|w, cx| w.hover("usage-share-0", cx));
    render(&mut window);
    let first = alpha(&mut window);
    assert!(
        first.0 == base.0 && first.1 < base.1 * 0.5,
        "{first:?} {base:?}"
    );
    // The cursor has not left the model. A fresh sample is not a hover exit.
    read(cx, &page);
    render(&mut window);
    assert_eq!(alpha(&mut window), first, "刷新后仍突出光标所在模型");
    window.update(|w, cx| w.hover("usage-share-1", cx));
    render(&mut window);
    let second = alpha(&mut window);
    assert!(
        second.1 == base.1 && second.0 < base.0 * 0.5,
        "{second:?} {base:?}"
    );
    assert_eq!(label(&mut window, "overview-chart-scale"), scale);
    assert_eq!(
        label(&mut window, "usage-pinned-models"),
        Some(readings.clone())
    );
    window.update(|w, cx| w.hover("overview-chart-mode-bar-button", cx));
    render(&mut window);
    assert_eq!(alpha(&mut window), base);
    click(&mut window, "overview-chart-mode-bar-button");
    render(&mut window);
    assert_eq!(
        label(&mut window, "usage-pinned-models"),
        Some(readings.clone())
    );
    let (a, b) = window.update(|w, _| {
        (
            w.find("overview-chart-slice-12-0").bounds(),
            w.find("overview-chart-slice-12-1").bounds(),
        )
    });
    assert_eq!(a.left(), b.left());
    assert!((a.top() - b.bottom()).abs() <= px(1.));
    assert!((a.size.height - b.size.height * 2.).abs() <= px(2.));
    let slice_alpha = |window: &mut VisualTestContext, id: &'static str| {
        window.update(|w, _| {
            let b = w.find(id).bounds().scale(w.scale_factor());
            w.painted_quads()
                .iter()
                .find_map(|q| {
                    let solid = q.background.as_solid()?;
                    (b.contains(&q.bounds.center())
                        && solid.s > 0.2
                        && q.bounds.size.width == b.size.width)
                        .then_some(solid.a)
                })
                .expect("each stack segment has its own translucent model colour")
        })
    };
    let pinned_alpha = slice_alpha(&mut window, "overview-chart-slice-12-0");
    assert!((0.78..0.90).contains(&pinned_alpha), "{pinned_alpha}");
    click(&mut window, "overview-chart-bucket-12");
    window.update(|w, cx| w.hover("overview-chart-mode-line-button", cx));
    render(&mut window);
    let resting = slice_alpha(&mut window, "overview-chart-slice-12-0");
    assert!((0.64..0.72).contains(&resting), "{resting}");
    window.update(|w, cx| w.hover("usage-share-1", cx));
    render(&mut window);
    assert!(slice_alpha(&mut window, "overview-chart-slice-12-0") < 0.25);
    assert!(slice_alpha(&mut window, "overview-chart-slice-12-1") > resting);
    click(&mut window, "overview-chart-bucket-12");
    render(&mut window);
    assert_eq!(
        label(&mut window, "usage-pinned-models"),
        Some(readings.clone())
    );
    click(&mut window, "usage-share-0");
    render(&mut window);
    window.update(|w, _| assert!(w.try_find("overview-chart-slice-12-0").is_none()));
    assert!(label(&mut window, "usage-pinned-models")
        .unwrap()
        .contains("violet 1"));
    click(&mut window, "usage-restore-models");
    render(&mut window);
    assert_eq!(label(&mut window, "usage-pinned-models"), Some(readings));
}

#[gpui_kit::test]
fn zoomed_tooltip_stays_inside_the_page_when_the_plot_is_scrolled(cx: &mut TestAppContext) {
    use gpui_kit::{point, ScrollDelta};
    cx.update(gpui_kit::init);
    cx.update(|cx| cx.set_reduce_motion(true));
    let dir = TempDir::new("overview-tooltip-zoomed");
    let rows: Vec<_> = (1..=8)
        .map(|i| {
            ledger_row(
                &beijing(noon_ms()),
                "ok",
                &format!("model-{i}"),
                &format!("{i:032x}"),
            )
        })
        .collect();
    write_ledger(&dir, &rows);
    let (mut window, page) = open_page(
        cx,
        services(&dir, LoadOutcome::Missing),
        sources(Ok(health(
            json!({"state":"valid"}),
            json!({"state":"idle"}),
            json!({"rounds":1}),
        ))),
    );
    let handle = window.update(|w, cx| {
        let mut config = DesktopConfig::default();
        config.settings.zoom = um_desktop::config::Zoom::new(150).unwrap();
        um_desktop::app::theme::apply_metrics(&config, w, cx);
        w.window_handle()
    });
    window
        .cx
        .simulate_window_resize(handle, size(px(464.), px(420.)));
    read(cx, &page);
    render(&mut window);
    for y in [312., 102.] {
        window.update(|w, cx| {
            let target = w.find("overview-chart-interval-12").bounds().center().y;
            w.scroll(
                "page-overview-scroll",
                ScrollDelta::Pixels(point(px(0.), px(y) - target)),
                cx,
            );
        });
        render(&mut window);
        window.update(|w, cx| w.hover("overview-chart-interval-12", cx));
        render(&mut window);
        render(&mut window);
        window.update(|w, _| {
            let plot = w.find("overview-chart").bounds();
            let tick = w.find("overview-chart-scale").bounds();
            let tip = w.find("usage-tooltip").bounds();
            let height = w.viewport_size().height;
            assert!(
                tip.top() >= px(38.) && tip.bottom() <= height - px(34.),
                "读数不能压到标题栏或状态栏 {tip:?} {plot:?}"
            );
            assert!(
                tip.left() >= tick.left() - px(1.) && tip.right() <= plot.right() + px(1.),
                "读数须在图表区域内 {tip:?} {plot:?} {tick:?}"
            );
        });
    }
}

#[gpui_kit::test]
fn crowded_tooltip_scrolls_every_model_without_pinning_or_moving_the_plot(cx: &mut TestAppContext) {
    use gpui_kit::{point, InputEvent as _, ScrollDelta, ScrollEvent};
    cx.update(gpui_kit::init);
    cx.update(|cx| cx.set_reduce_motion(true));
    let dir = TempDir::new("overview-tooltip-many-models");
    let rows: Vec<_> = (1..=16)
        .map(|i| {
            ledger_row(
                &beijing(noon_ms()),
                "ok",
                &format!("demo-{i:02}"),
                &format!("{i:032x}"),
            )
        })
        .collect();
    write_ledger(&dir, &rows);
    let (mut window, page) = open_page(
        cx,
        services(&dir, LoadOutcome::Missing),
        sources(Ok(health(
            json!({"state":"valid"}),
            json!({"state":"idle"}),
            json!({"rounds":1}),
        ))),
    );
    read(cx, &page);
    render(&mut window);
    click(&mut window, "usage-models-expand");
    render(&mut window);
    window.update(|w, cx| w.hover("overview-chart-interval-12", cx));
    render(&mut window);
    render(&mut window);
    let readout = label(&mut window, "overview-chart-readout");
    let axis = label(&mut window, "overview-chart-scale");
    let plot = window.update(|w, _| w.find("overview-chart").bounds());
    let value = label(&mut window, "usage-tooltip").unwrap_or_default();
    assert!(
        value.contains("demo-01") && value.contains("demo-16"),
        "悬停读数必须包含全部模型 {value}"
    );
    let wheel = |view: &mut VisualTestContext, y: f32| {
        view.update(|w, cx| {
            let position = w.find("overview-chart-interval-12").bounds().center();
            w.dispatch_event(
                ScrollEvent {
                    position,
                    delta: ScrollDelta::Pixels(point(px(0.), px(y))),
                    ..Default::default()
                }
                .to_platform_input(),
                cx,
            );
            w.render_frame(cx);
        });
    };
    let last_top = window.update(|w, _| {
        let row = w.find("usage-tooltip-model-0").bounds();
        let panel = w.find("usage-tooltip").bounds();
        assert!(panel.contains(&row.center()));
        let last = w.find("usage-tooltip-model-15").bounds();
        assert!(
            !panel.contains(&last.center()),
            "第 16 行开始时应在读数框外"
        );
        last.top()
    });
    wheel(&mut window, -1200.);
    render(&mut window);
    window.update(|w, _| {
        assert!(
            w.find("usage-tooltip-model-15").visible(),
            "最后一项要能通过滚轮看到"
        );
        let last = w.find("usage-tooltip-model-15").bounds();
        assert!(last.top() < last_top, "滚轮确实应改变列表偏移");
        assert!(w.find("usage-tooltip").bounds().contains(&last.center()));
        assert_eq!(w.find("overview-chart").bounds(), plot);
        assert!(w.try_find("overview-chart-pinned").is_none());
        assert!(w.find("usage-tooltip").bounds().bottom() <= w.viewport_size().height);
    });
    assert_eq!(label(&mut window, "overview-chart-readout"), readout);
    assert_eq!(label(&mut window, "overview-chart-scale"), axis);
    wheel(&mut window, 1200.);
    render(&mut window);
    window.update(|w, _| {
        assert!(w.find("usage-tooltip-model-0").visible());
        assert!(w
            .find("usage-tooltip")
            .bounds()
            .contains(&w.find("usage-tooltip-model-0").bounds().center()));
        assert_eq!(w.find("usage-tooltip-model-15").bounds().top(), last_top);
        assert_eq!(w.find("overview-chart").bounds(), plot);
    });
}
