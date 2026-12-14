mod common;

use std::path::Path;
use std::sync::{Arc, Mutex};

use chrono::{FixedOffset, TimeZone};
use common::TempDir;
use gpui_kit::base::Root;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{
    px, size, AnyWindowHandle, AppContext as _, Context, Entity, SystemNotificationResponse,
    TestAppContext, VisualTestContext, Window,
};
use serde_json::{json, Value};

use um_desktop::account::LoadOutcome;
use um_desktop::app::pages::Page;
use um_desktop::app::services::Services;
use um_desktop::app::ConsoleApp;
use um_desktop::config::{
    self, AccentMode, AutoRefresh, DesktopConfig, LogRange, MotionPreference, RequestResult, Settings,
    SidebarMode, ThemeMode, TimeRange,
};
use um_desktop::gateway::{GatewayState, GatewayStatus, InstancePaths};

#[test]
fn the_acceptance_matrix_covers_all_41_stories_once() {
    let matrix: Value =
        serde_json::from_str(include_str!("../acceptance/178-matrix.json")).expect("验收矩阵 JSON");
    assert_eq!(matrix["ticket"], 200);
    assert_eq!(matrix["parent"], 178);
    assert_eq!(
        matrix["source"],
        "https://github.com/dacintliaoyuan/Chat2API-GatewayConsole/issues/178"
    );
    let report = matrix["report"].as_str().expect("验收记录");
    assert!(Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join(report)
        .is_file());
    let stories = matrix["stories"].as_array().expect("stories 数组");
    let ids = stories
        .iter()
        .map(|story| story["id"].as_u64().expect("story id") as u8)
        .collect::<Vec<_>>();

    assert_eq!(ids, (1..=41).collect::<Vec<_>>());
    for story in stories {
        assert!(
            !story["automation"]
                .as_array()
                .expect("automation 数组")
                .is_empty(),
            "{} 缺少自动化入口",
            story["id"]
        );
        for case in story["automation"].as_array().unwrap() {
            let (suite, test) = case
                .as_str()
                .unwrap()
                .split_once("::")
                .expect("需要测试入口和用例");
            assert!(!test.is_empty());
            let source = if suite == "lib" {
                "src/lib.rs".to_string()
            } else {
                format!("tests/{suite}.rs")
            };
            assert!(
                Path::new(env!("CARGO_MANIFEST_DIR")).join(source).is_file(),
                "{case}"
            );
        }
        assert!(
            !story["windows"]
                .as_array()
                .expect("windows 数组")
                .is_empty(),
            "{} 缺少 Windows 实测项",
            story["id"]
        );
    }
}

const REQUEST_A: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const REQUEST_B: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

fn noon_ms() -> i64 {
    FixedOffset::east_opt(8 * 3600)
        .expect("北京时间偏移")
        .with_ymd_and_hms(2026, 12, 10, 12, 0, 0)
        .single()
        .expect("固定北京时间")
        .timestamp_millis()
}

fn beijing(now: i64, minutes_ago: i64) -> String {
    FixedOffset::east_opt(8 * 3600)
        .expect("北京时间偏移")
        .timestamp_millis_opt(now - minutes_ago * 60_000)
        .single()
        .expect("固定时间")
        .to_rfc3339()
}

fn ledger_row(at: &str, status: &str, model: &str, request_id: &str) -> Value {
    json!({
        "time": at,
        "service": "chat2api",
        "model": model,
        "stream": true,
        "status": status,
        "input_tokens": 10,
        "output_tokens": 5,
        "cached_input_tokens": 0,
        "cache_report_status": "reported",
        "reasoning_tokens": 0,
        "total_tokens": 15,
        "estimated": false,
        "duration_ms": 1000,
        "first_token_ms": 120,
        "usage_source": "upstream",
        "protocol": "chat",
        "key_id": null,
        "request_id": request_id,
        "attribution": "absent"
    })
}

fn write_rows(path: &Path, rows: &[Value]) {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).expect("创建合成数据目录");
    }
    let body = rows
        .iter()
        .map(|row| format!("{row}\n"))
        .collect::<String>();
    std::fs::write(path, body).expect("写入合成数据");
}

fn services(dir: &TempDir, config: DesktopConfig) -> Arc<Services> {
    let paths = InstancePaths::under(dir.path());
    let status = GatewayStatus {
        state: GatewayState::Stopped,
        port: config.model_api_port,
        base_url: paths.base_url(config.model_api_port),
        supervision_log: paths.supervision_log.clone(),
    };
    let services = Arc::new(Services::new(
        paths,
        Some(dir.path().join("desktop.json")),
        config,
        LoadOutcome::Missing,
        Arc::new(Mutex::new(status)),
        Arc::new(Mutex::new(None)),
    ));
    services.set_port(0);
    services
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
    let window = cx.open_window(size(px(1060.), px(1200.)), build);
    let handle: AnyWindowHandle = window.into();
    (
        VisualTestContext::from_window(handle, cx),
        app.expect("窗口构建 ConsoleApp"),
    )
}

fn render(window: &mut VisualTestContext) {
    window.cx.run_until_parked();
    window.update(|window, cx| window.render_frame(cx));
}

fn click(window: &mut VisualTestContext, id: &'static str) {
    window.update(|window, cx| window.click(id, cx));
    render(window);
}

fn visible(window: &mut VisualTestContext, id: &'static str) -> bool {
    window.update(|window, _| window.find(id).visible())
}

fn label(window: &mut VisualTestContext, id: &'static str) -> Option<String> {
    window.update(|window, _| window.find(id).label().map(str::to_string))
}

#[gpui_kit::test]
fn filtered_export_and_related_logs_preserve_the_request_context(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = TempDir::new("acceptance-filtered-export");
    let config = DesktopConfig {
        intro_dismissed: true,
        settings: Settings {
            request_range: TimeRange::All,
            ..Settings::default()
        },
        ..DesktopConfig::default()
    };
    let services = services(&dir, config);
    let now = noon_ms();
    write_rows(
        &services.paths.usage_log,
        &[
            ledger_row(
                &beijing(now, 1),
                "upstream_unavailable",
                "fixture-failed",
                REQUEST_A,
            ),
            ledger_row(&beijing(now, 2), "ok", "fixture-ok", REQUEST_B),
        ],
    );
    write_rows(
        &services.paths.service_log,
        &[json!({
            "time": beijing(now, 1),
            "request_id": REQUEST_A,
            "event": "fixture-related-log",
            "protocol": "chat",
            "final": "upstream_unavailable",
            "tries": 1
        })],
    );
    let (mut window, app) = open_console(cx, services);

    window.update(|window, cx| {
        app.update(cx, |app, cx| app.navigate(Page::Requests, window, cx))
    });
    render(&mut window);
    click(&mut window, "requests-result-menu");
    click(&mut window, "requests-result-failed");
    assert_eq!(
        label(&mut window, "requests-status").as_deref(),
        Some("本页 1 条")
    );

    click(&mut window, "requests-export");
    render(&mut window);
    let export = dir.path().join("instance/exports/requests.csv");
    let csv = std::fs::read_to_string(&export).expect("读取筛选导出");
    assert!(csv.contains(REQUEST_A), "{csv}");
    assert!(csv.contains("fixture-failed"), "{csv}");
    assert!(!csv.contains(REQUEST_B), "导出混入未筛选请求：{csv}");
    assert!(!csv.contains("fixture-ok"), "导出混入成功请求：{csv}");
    assert!(label(&mut window, "requests-notice")
        .unwrap_or_default()
        .contains("已导出当前筛选 1 条请求"));

    click(&mut window, "requests-row-0");
    render(&mut window);
    assert!(visible(&mut window, "requests-drawer"));
    click(&mut window, "request-related-logs");
    render(&mut window);
    assert_eq!(window.update(|_, cx| app.read(cx).page()), Page::Logs);
    assert!(visible(&mut window, "page-logs-history"));

    window.update(|window, cx| window.press("alt-left", cx));
    render(&mut window);
    assert_eq!(window.update(|_, cx| app.read(cx).page()), Page::Requests);
    assert!(visible(&mut window, "requests-drawer"));
}

#[gpui_kit::test]
fn returning_from_a_request_preserves_the_narrow_log_viewport(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = TempDir::new("acceptance-log-position");
    let services = services(
        &dir,
        DesktopConfig {
            intro_dismissed: true,
            ..DesktopConfig::default()
        },
    );
    let at = beijing(noon_ms(), 1);
    write_rows(
        &services.paths.usage_log,
        &[ledger_row(&at, "upstream_unavailable", "fixture", REQUEST_A)],
    );
    write_rows(
        &services.paths.service_log,
        &[json!({
            "time": at,
            "request_id": REQUEST_A,
            "event": "request_summary",
            "protocol": "chat",
            "final": "upstream_unavailable",
            "tries": 1
        })],
    );
    let (mut window, app) = open_console(cx, services);
    let handle = window.update(|w, cx| {
        app.update(cx, |app, cx| app.navigate(Page::Logs, w, cx));
        w.window_handle()
    });
    window
        .cx
        .simulate_window_resize(handle, size(px(540.), px(420.)));
    render(&mut window);
    render(&mut window);
    let top = |win: &mut VisualTestContext| {
        win.update(|w, _| w.find("logs-live-status").bounds().top())
    };
    let initial = top(&mut window);
    window.update(|w, cx| {
        w.scroll(
            "page-logs",
            gpui_kit::ScrollDelta::Pixels(gpui_kit::point(px(0.), px(-700.))),
            cx,
        );
    });
    render(&mut window);
    let reading = top(&mut window);
    assert!(reading < initial, "未能滚到实时日志");
    click(&mut window, "log-request-aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa");
    assert_eq!(window.update(|_, cx| app.read(cx).page()), Page::Requests);
    render(&mut window);
    let id_top = |win: &mut VisualTestContext| {
        win.update(|w, _| w.find("requests-drawer-request-id").bounds().top())
    };
    let start = id_top(&mut window);
    window.update(|w, cx| {
        w.scroll(
            "requests-drawer",
            gpui_kit::ScrollDelta::Pixels(gpui_kit::point(px(0.), px(-48.))),
            cx,
        );
    });
    render(&mut window);
    let detail = id_top(&mut window);
    assert!(detail < start, "详情必须可滚动");
    window
        .cx
        .simulate_system_notification_response(SystemNotificationResponse {
            tag: format!("request_failed:{REQUEST_B}").into(),
            action_id: None,
        });
    render(&mut window);
    assert!(label(&mut window, "requests-notice")
        .unwrap_or_default()
        .contains("未找到"));
    window.update(|w, cx| w.press("alt-left", cx));
    render(&mut window);
    assert_eq!(id_top(&mut window), detail, "返回时保留详情阅读位置");
    click(&mut window, "evidence-back");
    render(&mut window);
    assert_eq!(window.update(|_, cx| app.read(cx).page()), Page::Logs);
    assert_eq!(top(&mut window), reading);
}

#[gpui_kit::test]
fn a_cleaned_request_notification_returns_to_logs_without_an_unrelated_drawer(
    cx: &mut TestAppContext,
) {
    cx.update(gpui_kit::init);
    let dir = TempDir::new("acceptance-cleaned-notification");
    let config = DesktopConfig {
        intro_dismissed: true,
        settings: Settings {
            request_range: TimeRange::All,
            ..Settings::default()
        },
        ..DesktopConfig::default()
    };
    let services = services(&dir, config);
    let now = noon_ms();
    write_rows(
        &services.paths.usage_log,
        &[
            ledger_row(
                &beijing(now, 10),
                "upstream_unavailable",
                "fixture-cleaned",
                REQUEST_A,
            ),
            ledger_row(&beijing(now, 1), "ok", "fixture-unrelated", REQUEST_B),
        ],
    );
    write_rows(
        &services.paths.service_log,
        &[json!({
            "time": beijing(now, 1),
            "request_id": REQUEST_A,
            "event": "fixture-cleaned-request",
            "protocol": "chat",
            "final": "upstream_unavailable",
            "tries": 1
        })],
    );
    let (mut window, app) = open_console(cx, services.clone());
    window.update(|window, cx| app.update(cx, |app, cx| app.navigate(Page::Logs, window, cx)));
    render(&mut window);
    assert!(visible(&mut window, "page-logs-live"));

    use um_desktop::retention::RetentionCategory::{RequestMetadata, UsageLedger};
    let cutoff = now - 5 * 60_000;
    let report = services
        .clear_retention_at(cutoff, &[RequestMetadata], false)
        .unwrap()
        .report;
    assert!(report.completed(RequestMetadata).is_some());
    let inventory = services.retention_inventory_at(now).unwrap();
    let count = |category| {
        inventory
            .categories
            .iter()
            .find(|item| item.category == category)
            .unwrap()
            .records
    };
    assert_eq!(count(RequestMetadata), 1, "保留确认时间之后的请求");
    assert_eq!(count(UsageLedger), 2, "不能误删用量");
    window
        .cx
        .simulate_system_notification_response(SystemNotificationResponse {
            tag: format!("request_failed:{REQUEST_A}").into(),
            action_id: None,
        });
    render(&mut window);
    assert_eq!(window.update(|_, cx| app.read(cx).page()), Page::Requests);
    assert!(label(&mut window, "requests-notice")
        .unwrap_or_default()
        .contains("未找到"));
    window.update(|window, _| {
        assert!(
            window
                .try_find("requests-drawer")
                .is_none_or(|drawer| !drawer.visible()),
            "清理后的请求不能打开无关详情抽屉"
        )
    });

    window.update(|window, cx| window.press("alt-left", cx));
    render(&mut window);
    assert_eq!(window.update(|_, cx| app.read(cx).page()), Page::Logs);
    assert!(visible(&mut window, "page-logs-live"));
}

#[test]
fn ordinary_config_migration_keeps_preferences_and_omits_login_material() {
    let dir = TempDir::new("acceptance-config-migration");
    let path = dir.path().join("Chat2API/desktop.json");
    let source = json!({
        "version": 2,
        "model_api_port": 8123,
        "intro_dismissed": true,
        "theme": "dark",
        "compact": true,
        "zoom_percent": 125,
        "auto_refresh": 30,
        "usage_range": "7d",
        "request_range": "all",
        "request_result": "failed",
        "request_search": "fixture-search",
        "log_range": "30d",
        "log_level": ["error", "warn"],
        "log_keyword": "fixture-log",
        "sidebar": "icons",
        "reduced_motion": "reduced",
        "reduce_transparency": true,
        "accent": "system",
        "launch_at_login": true,
        "retention": {"runtime_log_days": 7, "content_capture_hours": 72},
        "notifications": {"enabled": true, "duo": false},
        "gateway_limits": {
            "concurrency": 3,
            "queue": 6,
            "first": 11,
            "silence": 30,
            "total": 60
        },
        "auto_recovery": false,
        "account": "fixture-account@example.invalid",
        "password": "fixture-password",
        "credentials": {"account": "fixture-account@example.invalid"},
        "token": "fixture-token",
        "profile": "fixture-profile"
    })
    .to_string();

    let config = config::parse_config(&source).expect("普通设置可迁移");
    assert_eq!(config.model_api_port, 8123);
    assert_eq!(config.theme, ThemeMode::Dark);
    assert!(config.settings.compact);
    assert_eq!(config.settings.zoom.percent(), 125);
    assert_eq!(config.settings.auto_refresh, AutoRefresh::Thirty);
    assert_eq!(config.settings.usage_range, TimeRange::Week);
    assert_eq!(config.settings.request_range, TimeRange::All);
    assert_eq!(config.settings.request_result, RequestResult::Failed);
    assert_eq!(config.settings.log_range, LogRange::Month);
    assert_eq!(config.settings.sidebar, SidebarMode::IconsOnly);
    assert_eq!(config.settings.reduced_motion, MotionPreference::Reduced);
    assert_eq!(config.settings.accent, AccentMode::System);
    assert_eq!(config.settings.gateway_limits.total, 60);

    use um_desktop::config_migration::{apply, export_to, preview_file};
    let portable = export_to(&dir.path().join("portable.json"), &config).unwrap();
    let exported = std::fs::read_to_string(&portable).unwrap();
    let json: Value = serde_json::from_str(&exported).unwrap();
    assert!(!exported.contains("fixture-"), "迁移文件混入私人内容");
    // 仅允许“密码错误时提醒”的布尔开关，不允许账号密码字段。
    assert!(json["settings"]["notifications"]["password"].is_boolean());
    for excluded in [
        "account",
        "launch_at_login",
        "capture_enabled",
        "credentials",
        "password",
        "token",
        "profile",
    ] {
        assert!(
            json.get(excluded).is_none() && json["settings"].get(excluded).is_none(),
            "不应导出 {excluded}"
        );
    }
    let current = DesktopConfig {
        model_api_port: 8123,
        ..Default::default()
    };
    let preview = preview_file(&portable, &current).expect("文件可预览");
    assert!(!path.exists(), "预览不能落盘");
    assert!(preview
        .changes
        .iter()
        .any(|c| c.field.contains("临时正文") && c.imported == "72 小时"));
    let applied = apply(
        &preview,
        &current,
        |next| config::save_to(&path, next),
        |_, _| panic!("未改端口，不发起维护"),
    )
    .expect("应用预览");
    assert_eq!(applied.current.retention, config.retention);
    assert_eq!(applied.current.theme, config.theme);
    assert_eq!(
        applied.current.settings.gateway_limits,
        config.settings.gateway_limits
    );
    assert!(!applied.current.settings.launch_at_login);
    assert_eq!(
        config::load_from(&path),
        config::LoadOutcome::Loaded(applied.current)
    );
    let saved = std::fs::read_to_string(&path).expect("读取迁移后的普通设置");
    let saved_json: Value = serde_json::from_str(&saved).expect("迁移结果 JSON");
    for key in ["account", "password", "credentials", "token", "profile"] {
        assert!(
            saved_json.get(key).is_none(),
            "普通设置迁移不得写入登录资料字段 {key}: {saved}"
        );
    }
    for secret in [
        "fixture-account@example.invalid",
        "fixture-password",
        "fixture-token",
        "fixture-profile",
    ] {
        assert!(
            !saved.contains(secret),
            "普通设置迁移泄漏登录资料 {secret}: {saved}"
        );
    }
}
