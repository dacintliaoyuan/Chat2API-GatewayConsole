//! Window-level tests for the settings page (#175).
//!
//! The page is mounted on a real GPUI window. The auth, access-info, port-switch,
//! port-probe and startup-launch edges are fakes, so the tests never start a
//! gateway, bind a production port or write the user's Run key. The ledger and
//! config files live under a temp directory.

mod common;
#[path = "common/gateway_ports.rs"]
mod gateway_ports;
#[path = "common/retention_panel.rs"]
mod retention_panel;

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use common::TempDir;
use gateway_ports::{free_port, occupied_port};
use gpui_kit::base::Root;
use gpui_kit::component::Theme;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{
    px, size, AnyWindowHandle, AppContext, Context, Entity, TestAppContext, VisualTestContext,
    Window,
};
use serde_json::{json, Value};

use um_desktop::access_info::AccessInfoReader;
use um_desktop::account::{
    self, AuthAdmin, AuthRead, AuthState, AuthStatus, Credentials, LoadOutcome, VerifyReport,
    VerifyVerdict,
};
use um_desktop::app::components::access_modal::{ConnectivityProbe, ProbeReport};
use um_desktop::app::pages::settings::{
    progress_message, switch_message, PortSwitchBackend, SettingsPage, SettingsSources,
};
use um_desktop::app::services::Services;
use um_desktop::app::theme;
use um_desktop::config::{
    self, load_from as load_config, AccentMode, AutoRefresh, DesktopConfig,
    LoadOutcome as ConfigLoadOutcome, Settings, SidebarMode, ThemeMode, TimeRange,
};
use um_desktop::gateway::{
    ControlToken, GatewayState, GatewayStatus, InstancePaths, PortSwitch, PortSwitchProgress,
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
    visible_calls: AtomicUsize,
    verify_calls: AtomicUsize,
}

impl FakeAuth {
    fn new(status: Result<AuthStatus, String>, verify: Result<VerifyReport, String>) -> Self {
        Self {
            status: Mutex::new(status),
            verify: Mutex::new(verify),
            visible_calls: AtomicUsize::new(0),
            verify_calls: AtomicUsize::new(0),
        }
    }
}

impl AuthAdmin for FakeAuth {
    fn read_status(&self, _base_url: &str, _token: &ControlToken) -> Result<AuthStatus, String> {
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
}

impl FakePortSwitch {
    fn new(outcome: PortSwitch) -> Self {
        Self {
            outcome: Mutex::new(Some(outcome)),
            calls: AtomicUsize::new(0),
        }
    }

    fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }
}

impl PortSwitchBackend for FakePortSwitch {
    fn switch_port(&self, _port: u16, progress: &mut dyn FnMut(PortSwitchProgress)) -> PortSwitch {
        self.calls.fetch_add(1, Ordering::SeqCst);
        progress(PortSwitchProgress::Waiting { in_flight: 2 });
        progress(PortSwitchProgress::Switching);
        self.outcome
            .lock()
            .unwrap()
            .take()
            .expect("the fake port switch answers once")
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
        retry_at: None,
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
        retry_at: None,
        state: AuthState::NeedsLogin,
        label: "需要登录".to_string(),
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
    services_with_paths(
        InstancePaths::under(dir.path()),
        config_path,
        config,
        credentials,
    )
}

fn services_with_paths(
    paths: InstancePaths,
    config_path: Option<PathBuf>,
    config: DesktopConfig,
    credentials: LoadOutcome,
) -> Arc<Services> {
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

fn visible(window: &mut VisualTestContext, id: &'static str) -> bool {
    window.update(|window, _| window.find(id).visible())
}

fn shown(window: &mut VisualTestContext, id: &'static str) -> bool {
    window.update(|window, _| window.try_find(id).is_some_and(|node| node.visible()))
}

fn label(window: &mut VisualTestContext, id: &'static str) -> Option<String> {
    window.update(|window, _| window.find(id).label().map(str::to_string))
}

fn select_and_copy(window: &mut VisualTestContext, id: &'static str) -> (String, Option<String>) {
    let bounds = window.update(|window, _| window.find(id).bounds());
    window.update(|window, cx| {
        let start = gpui_kit::point(bounds.left() + px(1.), bounds.top() + px(4.));
        let end = gpui_kit::point(bounds.right() - px(1.), bounds.bottom() - px(4.));
        window.drag(start, end, cx);
        let selected = gpui_kit::base::TextSelection::selected_text(window, cx);
        window.press("ctrl-c", cx);
        let copied = cx.read_from_clipboard().and_then(|item| item.text());
        (selected, copied)
    })
}

fn port_status(window: &mut VisualTestContext, page: &Entity<SettingsPage>) -> String {
    window.cx.update(|cx| {
        page.read(cx)
            .port_status()
            .map(|(message, _)| message.clone())
            .unwrap_or_default()
    })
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
fn a_running_gateway_with_unknown_access_never_copies_a_guessed_address(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = TempDir::new("settings-unavailable");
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
    cx.update(gpui_kit::init);
    cx.update(|cx| cx.set_reduce_motion(true));
    let dir = TempDir::new("settings-port-switch");
    let free = free_port();
    let switch = Arc::new(FakePortSwitch::new(PortSwitch::Switched {
        from: 7999,
        to: free,
    }));
    let services = services(
        &dir,
        Some(dir.path().join("desktop.json")),
        DesktopConfig::default(),
        LoadOutcome::Missing,
    );
    let (mut window, page) = open_page(
        cx,
        services.clone(),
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
    click(&mut window, "settings-port-switch");
    window.cx.run_until_parked();
    render(&mut window);

    assert_eq!(switch.calls(), 1);
    assert_eq!(services.port.load(Ordering::SeqCst), free);
    assert_eq!(
        window
            .cx
            .update(|cx| page.read(cx).port_input().to_string()),
        free.to_string()
    );
    assert!(port_status(&mut window, &page).contains("已从 7999 切换到"));

    let rejected = Arc::new(FakePortSwitch::new(PortSwitch::Rejected {
        from: free,
        to: 8001,
        reason: "fixture: 端口冲突".to_string(),
    }));
    let (mut window, page) = open_page(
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
    let another = free_port();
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
    assert!(port_status(&mut window, &page).contains("端口冲突"));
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
    let services = services(&dir, None, DesktopConfig::default(), LoadOutcome::Missing);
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
            Arc::new(FakePortSwitch::new(PortSwitch::Switched {
                from: 7999,
                to: free,
            })),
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
        retry_at: None,
        state: AuthState::Valid,
        label: "认证有效".to_string(),
        error: None,
        manual_reason: None,
        phase: None,
        detail: None,
    };
    let logging_in = AuthStatus {
        round: None,
        retry_at: None,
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
    let indicator = |window: &mut VisualTestContext, selected: &'static str| {
        window.update(|w, _| {
            let slot = w.find("settings-nav-indicator").bounds();
            let row = w.find(selected).bounds();
            assert_eq!(slot.size, gpui_kit::size(px(3.), px(16.)));
            assert_eq!(slot.center().y, row.center().y);
            assert!(slot.origin.x > row.origin.x);
            let content = w.find(format!("{selected}-content")).bounds();
            assert!(slot.right() <= content.origin.x);
            slot
        })
    };
    let start = indicator(&mut window, "settings-nav-general");
    let about = window.update(|w, _| w.find("settings-nav-about").bounds().center());
    window.simulate_mouse_move(about, None, Default::default());
    render(&mut window);
    assert_eq!(indicator(&mut window, "settings-nav-general"), start);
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
        indicator(&mut window, category);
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
        assert!(w.try_find("settings-nav-indicator").is_none());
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
fn advanced_paths_are_selectable_and_copy_with_ctrl_c(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    cx.update(|cx| cx.set_reduce_motion(true));
    let dir = TempDir::new("settings-paths-copy");
    let base = dir
        .path()
        .join("实例 数据 [一](1)")
        .join("很长的实例目录名称用于验证软换行 和 精确复制包含中文 空格 方括号 圆括号");
    let config_path = dir
        .path()
        .join("配置 路径 [二](2)")
        .join("很长的配置文件名称用于验证软换行 和 精确复制包含中文 空格 方括号 圆括号")
        .join("desktop.json");
    let paths = InstancePaths::under(&base);
    let instance_dir = paths.instance_dir.display().to_string();
    let config_path_text = config_path.display().to_string();
    let svc = services_with_paths(
        paths,
        Some(config_path),
        DesktopConfig::default(),
        LoadOutcome::Missing,
    );
    let (mut window, _) = open_page(cx, svc, isolated_sources());
    render(&mut window);
    click(&mut window, "settings-nav-advanced");
    render(&mut window);

    assert_eq!(
        window.update(|_, cx| cx.read_from_clipboard().and_then(|item| item.text())),
        None,
        "路径不能自动复制"
    );
    for (id, expected) in [
        ("settings-data-instance-dir", instance_dir.as_str()),
        ("settings-data-config-path", config_path_text.as_str()),
    ] {
        window.update(|window, _| {
            let node = window.find(id);
            assert!(node.visible(), "{id}");
            assert_eq!(node.label(), Some(expected), "{id}");
            assert!(node.value().is_none(), "{id} 不能变成输入框");
            assert!(
                node.bounds().size.height > px(28.),
                "{id} 长路径应保持软换行"
            );
        });
        let (selected, copied) = select_and_copy(&mut window, id);
        assert_eq!(selected, expected, "{id}");
        assert_eq!(copied.as_deref(), Some(expected), "{id}");
    }

    window.update(|window, cx| window.input("不可编辑", cx));
    render(&mut window);
    assert_eq!(
        label(&mut window, "settings-data-config-path").as_deref(),
        Some(config_path_text.as_str())
    );
    assert_eq!(
        window.update(|_, cx| cx.read_from_clipboard().and_then(|item| item.text())),
        Some(config_path_text)
    );
}

#[gpui_kit::test]
fn advanced_paths_keep_empty_state_and_wrap_at_narrow_150_percent_zoom(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    cx.update(|cx| cx.set_reduce_motion(true));
    let dir = TempDir::new("settings-paths-empty-zoom");
    let base = dir.path().join("实例目录").join(
        "很长的实例目录名称用于验证窄屏缩放 和 精确复制包含中文 空格 方括号 圆括号".repeat(2),
    );
    let paths = InstancePaths::under(&base);
    let instance_dir = paths.instance_dir.display().to_string();
    let mut config = DesktopConfig::default();
    config.settings.zoom = config::Zoom::new(150).unwrap();
    let svc = services_with_paths(paths, None, config.clone(), LoadOutcome::Missing);
    let (mut window, _) = open_sized_page(cx, svc, isolated_sources(), 540., 1600.);
    let normal_rem = window.update(|window, _| window.rem_size());
    window.update(|window, cx| theme::apply_metrics(&config, window, cx));
    render(&mut window);
    assert!(window.update(|window, _| window.rem_size()) > normal_rem);
    click(&mut window, "settings-nav-advanced");
    render(&mut window);

    window.update(|window, _| {
        let area = window.find("settings-data-paths-row").bounds();
        let instance = window.find("settings-data-instance-dir");
        let empty = window.find("settings-data-config-path");
        assert_eq!(instance.label(), Some(instance_dir.as_str()));
        assert_eq!(empty.label(), Some("不可用（无法定位配置文件）"));
        assert!(instance.value().is_none());
        assert!(empty.value().is_none());
        for node in [&instance, &empty] {
            assert!(node.bounds().left() >= area.left());
            assert!(node.bounds().right() <= area.right());
        }
        assert!(
            instance.bounds().size.height > px(28.),
            "150% 缩放下长路径仍应软换行"
        );
    });
    let (selected, copied) = select_and_copy(&mut window, "settings-data-instance-dir");
    assert_eq!(selected, instance_dir);
    assert_eq!(copied.as_deref(), Some(instance_dir.as_str()));
}

#[gpui_kit::test]
fn settings_export_success_notice_is_selectable_and_copyable(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    cx.update(|cx| cx.set_reduce_motion(true));
    let dir = TempDir::new("settings-export-notice-copy");
    let base = dir
        .path()
        .join("设置 导出 [一](1)")
        .join("很长的设置导出目录名称用于验证软换行 和 精确复制包含中文 空格 方括号 圆括号");
    let paths = InstancePaths::under(&base);
    let config_path = dir.path().join("desktop.json");
    let config = DesktopConfig {
        intro_dismissed: true,
        ..Default::default()
    };
    config::save_to(&config_path, &config).unwrap();
    let svc = services_with_paths(paths, Some(config_path), config, LoadOutcome::Missing);
    let (mut window, _) = open_sized_page(cx, svc.clone(), isolated_sources(), 540., 1600.);
    render(&mut window);
    click(&mut window, "settings-nav-advanced");
    render(&mut window);
    click(&mut window, "migration-export");
    window.cx.run_until_parked();
    render(&mut window);

    let expected_path = svc
        .paths
        .instance_dir
        .join("exports")
        .join("desktop-settings.json")
        .display()
        .to_string();
    let expected = format!("已导出 1 份普通设置至 {expected_path}");
    assert_eq!(
        label(&mut window, "migration-status").as_deref(),
        Some(expected.as_str())
    );
    assert_eq!(
        window.update(|_, cx| cx.read_from_clipboard().and_then(|item| item.text())),
        None,
        "导出成功提示不能自动复制"
    );
    window.update(|window, _| {
        let node = window.find("migration-status");
        assert!(node.value().is_none(), "提示不能变成输入框");
        assert!(node.bounds().size.height > px(28.), "长路径应软换行");
    });
    let (selected, copied) = select_and_copy(&mut window, "migration-status");
    assert_eq!(selected, expected);
    assert_eq!(copied, Some(expected));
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
    let (_, upstream) = occupied_port();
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
