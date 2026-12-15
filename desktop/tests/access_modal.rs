//! Tests for the client access modal (#174).
//!
//! The pure snippet builder is asserted directly; the window tests mount the modal
//! on a real GPUI window and inject a fake [`ConnectivityProbe`] so the success,
//! authentication and transport-failure branches never touch a live gateway. The
//! overview entry is exercised through the header button, not through internals.

mod common;

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use common::TempDir;
use gpui_kit::base::Root;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{
    div, px, size, AnyWindowHandle, AppContext, Context, Entity, IntoElement, Render, Styled,
    TestAppContext, VisualTestContext, Window,
};
use serde_json::{json, Value};

use um_desktop::account::{AuthAdmin, AuthStatus, LoadOutcome, VerifyReport};
use um_desktop::app::components::access_modal::{
    key_required_from_connection, report_for_status, snippets, AccessModal, ConnectivityProbe,
    ProbeReport,
};
use um_desktop::app::pages::overview::{OverviewPage, OverviewSources};
use um_desktop::app::services::Services;
use um_desktop::config::DesktopConfig;
use um_desktop::gateway::{ControlToken, GatewayState, GatewayStatus, InstancePaths};
use um_desktop::overview::Probe;
use um_desktop::recent_issues::LoginRoundsReader;

const BASE_7999: &str = "http://127.0.0.1:7999";
const BASE_8001: &str = "http://127.0.0.1:8001";
const KEY_PLACEHOLDER: &str = "<你的调用密钥>";
const NO_KEY_NOTE: &str = "# 本机回环当前不要求调用密钥";

fn titles(items: &[um_desktop::app::components::access_modal::Snippet]) -> Vec<&'static str> {
    items.iter().map(|snippet| snippet.title).collect()
}

#[test]
fn snippets_cover_four_clients_with_the_current_port() {
    for port in [7999u16, 8001] {
        let items = snippets(port, true);
        assert_eq!(
            titles(&items),
            [
                "通用 OpenAI 兼容",
                "Claude Code",
                "Codex / OpenAI SDK",
                "curl 自测"
            ]
        );

        let base = format!("http://127.0.0.1:{port}");
        let v1 = format!("{base}/v1");
        for snippet in &items {
            assert!(
                snippet.body.contains(&base),
                "{} 的片段必须包含当前地址 {base}：{}",
                snippet.title,
                snippet.body
            );
        }
        assert!(items[0].body.contains(&format!("OPENAI_BASE_URL={v1}")));
        assert!(items[1]
            .body
            .contains(&format!("ANTHROPIC_BASE_URL={base}")));
        assert!(items[1]
            .body
            .contains(&format!("ANTHROPIC_API_KEY={KEY_PLACEHOLDER}")));
        assert!(items[2].body.contains(&format!("base_url=\"{v1}\"")));
        assert!(items[3].body.contains(&format!("curl -s {v1}/models")));
    }
}

#[test]
fn snippets_update_when_the_port_changes() {
    let before = snippets(7999, true);
    let after = snippets(8001, true);

    assert!(before.iter().all(|snippet| snippet.body.contains(":7999")));
    assert!(after.iter().all(|snippet| snippet.body.contains(":8001")));
    assert!(after.iter().all(|snippet| !snippet.body.contains(":7999")));
}

#[test]
fn snippets_replace_every_key_line_when_loopback_does_not_require_one() {
    let required = snippets(7999, true);
    let optional = snippets(7999, false);

    assert!(required
        .iter()
        .all(|snippet| snippet.body.contains(KEY_PLACEHOLDER)));
    assert!(optional
        .iter()
        .all(|snippet| !snippet.body.contains(KEY_PLACEHOLDER)));
    assert!(optional
        .iter()
        .all(|snippet| snippet.body.contains(NO_KEY_NOTE)));
    assert!(optional[3]
        .body
        .contains("curl -s http://127.0.0.1:7999/v1/models"));
    assert!(!optional[3].body.contains("Authorization"));
}

#[test]
fn snippets_never_reference_external_client_configuration() {
    for key_required in [true, false] {
        for snippet in snippets(7999, key_required) {
            for needle in [
                "AppData",
                "USERPROFILE",
                "home/",
                ".claude",
                ".codex",
                "settings.json",
                "config.toml",
            ] {
                assert!(
                    !snippet.body.contains(needle),
                    "{} 的片段不能包含外部客户端配置路径 {needle}：{}",
                    snippet.title,
                    snippet.body
                );
            }
        }
    }
}

#[test]
fn connection_key_state_maps_to_the_snippet_branch() {
    assert_eq!(
        key_required_from_connection(&json!({"key_state": "not_required"})),
        Some(false)
    );
    assert_eq!(
        key_required_from_connection(&json!({"key_state": "required"})),
        Some(true)
    );
    assert_eq!(
        key_required_from_connection(&json!({"key_state": "unknown"})),
        None
    );
    assert_eq!(key_required_from_connection(&json!({})), None);
}

#[test]
fn probe_status_maps_success_authentication_and_other_failures() {
    let success = report_for_status(200, 12);
    assert!(success.ok);
    assert_eq!(success.status, Some(200));
    assert_eq!(success.elapsed_ms, 12);

    let authentication = report_for_status(401, 4);
    assert!(!authentication.ok);
    assert_eq!(authentication.status, Some(401));
    assert!(authentication.detail.contains("认证未就绪"));

    let other = report_for_status(500, 7);
    assert!(!other.ok);
    assert_eq!(other.status, Some(500));
    assert!(other.detail.contains("HTTP 500"));
}

struct FakeProbe {
    result: Mutex<Result<ProbeReport, String>>,
    calls: AtomicUsize,
    urls: Mutex<Vec<String>>,
}

impl FakeProbe {
    fn new(result: Result<ProbeReport, String>) -> Self {
        Self {
            result: Mutex::new(result),
            calls: AtomicUsize::new(0),
            urls: Mutex::new(Vec::new()),
        }
    }

    fn set(&self, result: Result<ProbeReport, String>) {
        *self
            .result
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = result;
    }

    fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }

    fn last_url(&self) -> Option<String> {
        self.urls
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .last()
            .cloned()
    }
}

impl ConnectivityProbe for FakeProbe {
    fn check(&self, base_url: &str) -> Result<ProbeReport, String> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.urls
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .push(base_url.to_string());
        self.result
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }
}

struct FakeHealth(Value);

impl Probe for FakeHealth {
    fn get_json(&self, _url: &str) -> Result<Value, String> {
        Ok(self.0.clone())
    }
}

struct FakeAuth;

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

struct FakeLoginRounds;

impl LoginRoundsReader for FakeLoginRounds {
    fn read_rounds(&self, _base_url: &str, _token: &str) -> Result<Value, String> {
        Ok(json!({"status": "ok", "rounds": []}))
    }
}

fn overview_sources() -> OverviewSources {
    OverviewSources {
        probe: Arc::new(FakeHealth(json!({
            "status": "ok",
            "models": 0,
            "authentication": {"state": "ready"},
            "upstream": {"name": "UM"},
            "upstream_reachability": {"state": "ok", "upstream_status": 200},
            "recovery": {"state": "idle"},
            "watch": {"state": "idle"},
        }))),
        auth: Arc::new(FakeAuth),
        login_rounds: Arc::new(FakeLoginRounds),
    }
}

fn services(dir: &TempDir) -> Arc<Services> {
    let paths = InstancePaths::under(dir.path());
    let status = GatewayStatus {
        state: GatewayState::Stopped,
        port: 7999,
        base_url: paths.base_url(7999),
        supervision_log: paths.supervision_log.clone(),
    };
    Arc::new(Services::new(
        paths,
        None,
        DesktopConfig::default(),
        LoadOutcome::Missing,
        Arc::new(Mutex::new(status)),
        Arc::new(Mutex::new(None)),
    ))
}

fn find(window: &mut VisualTestContext, id: &str) -> gpui_kit::test::ElementSnapshot {
    let id = id.to_string();
    window.update(move |window, _| window.find(id))
}

fn visible(window: &mut VisualTestContext, id: &str) -> bool {
    let id = id.to_string();
    window.update(move |window, _| {
        window
            .find_all(id)
            .iter()
            .any(gpui_kit::test::ElementSnapshot::visible)
    })
}

fn label(window: &mut VisualTestContext, id: &str) -> Option<String> {
    find(window, id).label().map(str::to_string)
}

fn click(window: &mut VisualTestContext, id: &str) {
    let id = id.to_string();
    window.update(move |window, cx| window.click(id, cx));
}

fn frame(window: &mut VisualTestContext) {
    window.update(|window, cx| window.render_frame(cx));
}

struct ModalHost;

impl Render for ModalHost {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div().size_full()
    }
}

fn open_modal(
    cx: &mut TestAppContext,
    services: Arc<Services>,
    probe: Arc<dyn ConnectivityProbe>,
) -> (VisualTestContext, Entity<AccessModal>) {
    cx.update(gpui_kit::init);
    cx.update(|cx| cx.set_reduce_motion(true));
    let mut modal = None;
    let build = |window: &mut Window, cx: &mut Context<Root>| {
        let entity = cx.new(|cx| AccessModal::new(cx, services.clone(), probe.clone()));
        modal = Some(entity.clone());
        let host = cx.new(|_| ModalHost);
        Root::new(host, window, cx)
    };
    let window = cx.open_window(size(px(900.), px(900.)), build);
    let handle: AnyWindowHandle = window.into();
    let mut window = VisualTestContext::from_window(handle, cx);
    frame(&mut window);
    let entity = modal.expect("the window ran its builder");
    window.update(|window, cx| {
        entity.update(cx, |modal, cx| modal.open(window, cx));
    });
    window.cx.run_until_parked();
    frame(&mut window);
    frame(&mut window);
    (window, entity)
}

fn success_report() -> ProbeReport {
    ProbeReport {
        ok: true,
        status: Some(200),
        elapsed_ms: 12,
        detail: "连接成功（HTTP 200）".to_string(),
    }
}

#[gpui_kit::test]
fn opening_shows_four_snippets_and_escape_closes_the_modal(cx: &mut TestAppContext) {
    let dir = TempDir::new("access-modal-open");
    let probe = Arc::new(FakeProbe::new(Ok(success_report())));
    let (mut window, _) = open_modal(cx, services(&dir), probe);

    assert!(visible(&mut window, "access-modal"));
    assert!(!visible(&mut window, "access-address-info-text"));
    click(&mut window, "access-address-info");
    frame(&mut window);
    assert!(label(&mut window, "access-address-info-text")
        .unwrap()
        .contains("不会读取或修改"));
    window.update(|w, cx| w.press("escape", cx));
    frame(&mut window);
    assert!(!visible(&mut window, "access-address-info-text"));
    assert!(visible(&mut window, "access-modal"));
    assert_eq!(
        label(&mut window, "access-modal-snippet-0").as_deref(),
        Some("通用 OpenAI 兼容")
    );
    assert_eq!(
        label(&mut window, "access-modal-snippet-1").as_deref(),
        Some("Claude Code")
    );
    assert_eq!(
        label(&mut window, "access-modal-snippet-2").as_deref(),
        Some("Codex / OpenAI SDK")
    );
    assert_eq!(
        label(&mut window, "access-modal-snippet-3").as_deref(),
        Some("curl 自测")
    );
    assert!(label(&mut window, "access-modal-address")
        .unwrap_or_default()
        .contains(BASE_7999));

    window.update(|window, cx| window.press("escape", cx));
    frame(&mut window);
    assert!(!visible(&mut window, "access-modal"), "Esc 必须关闭弹窗");
}

#[gpui_kit::test]
fn the_close_button_closes_the_modal(cx: &mut TestAppContext) {
    let dir = TempDir::new("access-modal-close");
    let probe = Arc::new(FakeProbe::new(Ok(success_report())));
    let (mut window, _) = open_modal(cx, services(&dir), probe);

    click(&mut window, "access-modal-close");
    window.cx.run_until_parked();
    frame(&mut window);
    assert!(!visible(&mut window, "access-modal"));
}

#[gpui_kit::test]
fn copying_a_snippet_shows_the_copied_feedback(cx: &mut TestAppContext) {
    let dir = TempDir::new("access-modal-copy");
    let probe = Arc::new(FakeProbe::new(Ok(success_report())));
    let (mut window, _) = open_modal(cx, services(&dir), probe);

    assert!(label(&mut window, "access-modal-copy-0")
        .unwrap()
        .starts_with("复制 "));
    click(&mut window, "access-modal-copy-0");
    window.cx.run_until_parked();
    frame(&mut window);

    assert_eq!(
        label(&mut window, "access-modal-copy-0").as_deref(),
        Some("已复制")
    );
}

#[gpui_kit::test]
fn the_probe_reports_success_authentication_failure_and_transport_failure(cx: &mut TestAppContext) {
    let dir = TempDir::new("access-modal-probe");
    let probe = Arc::new(FakeProbe::new(Ok(success_report())));
    let (mut window, _) = open_modal(cx, services(&dir), probe.clone());

    click(&mut window, "access-modal-probe");
    window.cx.run_until_parked();
    frame(&mut window);
    let status = label(&mut window, "access-modal-probe-status").unwrap_or_default();
    assert!(status.contains("连接成功"), "{status}");
    assert!(status.contains("HTTP 200"), "{status}");
    assert!(status.contains("12 ms"), "{status}");
    assert_eq!(probe.calls(), 1);
    assert_eq!(probe.last_url().as_deref(), Some(BASE_7999));

    probe.set(Ok(report_for_status(401, 4)));
    click(&mut window, "access-modal-probe");
    window.cx.run_until_parked();
    frame(&mut window);
    let status = label(&mut window, "access-modal-probe-status").unwrap_or_default();
    assert!(status.contains("认证未就绪"), "{status}");
    assert!(status.contains("HTTP 401"), "{status}");

    probe.set(Err("本机网关未运行（连接被拒绝）".to_string()));
    click(&mut window, "access-modal-probe");
    window.cx.run_until_parked();
    frame(&mut window);
    let status = label(&mut window, "access-modal-probe-status").unwrap_or_default();
    assert!(status.contains("本机网关未运行"), "{status}");
    assert_eq!(probe.calls(), 3);
}

#[gpui_kit::test]
fn reopening_after_a_port_change_uses_the_new_port(cx: &mut TestAppContext) {
    let dir = TempDir::new("access-modal-port");
    let services = services(&dir);
    let probe = Arc::new(FakeProbe::new(Ok(success_report())));
    let (mut window, modal) = open_modal(cx, services.clone(), probe);

    assert!(label(&mut window, "access-modal-address")
        .unwrap_or_default()
        .contains(BASE_7999));
    click(&mut window, "access-modal-close");
    window.cx.run_until_parked();
    frame(&mut window);
    assert!(!visible(&mut window, "access-modal"));

    services.set_port(8001);
    window.update(|window, cx| {
        modal.update(cx, |modal, cx| modal.open(window, cx));
    });
    window.cx.run_until_parked();
    frame(&mut window);
    frame(&mut window);

    assert!(label(&mut window, "access-modal-address")
        .unwrap_or_default()
        .contains(BASE_8001));
    let body = label(&mut window, "access-modal-body-0").unwrap_or_default();
    assert!(body.contains(BASE_8001), "{body}");
    assert!(!body.contains(":7999"), "{body}");
}

#[gpui_kit::test]
fn the_overview_header_opens_the_access_modal(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    cx.update(|cx| cx.set_reduce_motion(true));
    let dir = TempDir::new("access-modal-entry");
    let services = services(&dir);
    let sources = overview_sources();
    let mut page = None;
    let build = |window: &mut Window, cx: &mut Context<Root>| {
        let entity =
            cx.new(|cx| OverviewPage::new_with_sources(cx, services.clone(), sources.clone()));
        page = Some(entity.clone());
        Root::new(entity, window, cx)
    };
    let window = cx.open_window(size(px(1200.), px(1600.)), build);
    let handle: AnyWindowHandle = window.into();
    let mut window = VisualTestContext::from_window(handle, cx);
    frame(&mut window);

    click(&mut window, "overview-access-config");
    window.cx.run_until_parked();
    frame(&mut window);
    frame(&mut window);

    assert!(visible(&mut window, "access-modal"));
    let _ = page.expect("the window ran its page builder");
}

#[test]
fn the_production_probe_uses_a_three_second_timeout() {
    assert_eq!(
        um_desktop::app::components::access_modal::HttpConnectivityProbe::new().timeout(),
        Duration::from_secs(3)
    );
}

#[test]
fn the_production_probe_reports_a_closed_port_as_not_running() {
    let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).expect("bind a loopback port");
    let port = listener
        .local_addr()
        .expect("read the loopback port")
        .port();
    drop(listener);

    let probe = um_desktop::app::components::access_modal::HttpConnectivityProbe::with_timeout(
        Duration::from_secs(1),
    );
    let error = probe
        .check(&format!("http://127.0.0.1:{port}"))
        .expect_err("a closed loopback port must fail");
    assert!(error.contains("本机网关未运行"), "{error}");
}
