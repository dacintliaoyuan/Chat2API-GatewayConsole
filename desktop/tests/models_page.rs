//! Window-level tests for the model catalog page (#173).
//!
//! The page is exercised through the visible GPUI elements: the catalog refresh,
//! the per-row model-id copy, the batch probe progress/stop and the collapsible
//! history. The fake readers count every call so a refresh that silently started a
//! probe fails the test.

mod common;

#[path = "common/desktop_identity.rs"]
mod desktop_identity;

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use common::TempDir;
use gpui_kit::base::Root;
use gpui_kit::test::{ElementSnapshot, TestWindowExt as _};
use gpui_kit::{
    px, size, AnyWindowHandle, AppContext, Context, Entity, TestAppContext, VisualTestContext,
    Window,
};
use serde_json::{json, Value};

use um_desktop::account::LoadOutcome;
use um_desktop::app::pages::models::{ModelSources, ModelsPage};
use um_desktop::app::services::Services;
use um_desktop::config::DesktopConfig;
use um_desktop::gateway::{ControlToken, GatewayState, GatewayStatus, InstancePaths, Ownership};
use um_desktop::models::{CatalogReader, ProbeClient};

fn catalog_payload() -> Value {
    json!({
        "models": [
            {
                "id": "fixture-model-a",
                "name": "Fixture A",
                "context": 128000,
                "efforts": ["low", "high"],
                "default_effort": "high",
                "last_test": null,
            },
            {
                "id": "fixture-model-b",
                "name": "Fixture B",
                "context": 64000,
                "efforts": [],
                "default_effort": null,
                "last_test": null,
            },
        ],
    })
}

fn history_probe_snapshot() -> Value {
    json!({
        "running": false,
        "stop_requested": false,
        "queue": [],
        "records": [{
            "model_id": "fixture-model-a",
            "status": "verified",
            "observed_floor": 256000,
            "history": [{
                "status": "verified",
                "observed_floor": 256000,
                "last_run": "2026-12-10T10:00:00Z",
            }],
        }],
        "budget": {"max_requests": 20, "max_tokens": 64},
    })
}

fn empty_probe_snapshot() -> Value {
    json!({
        "running": false,
        "stop_requested": false,
        "queue": [],
        "records": [],
        "budget": {"max_requests": 20, "max_tokens": 64},
    })
}

struct FakeCatalog {
    payload: Mutex<Result<Value, String>>,
    reads: AtomicUsize,
}

impl FakeCatalog {
    fn new(payload: Value) -> Self {
        Self {
            payload: Mutex::new(Ok(payload)),
            reads: AtomicUsize::new(0),
        }
    }

    fn reads(&self) -> usize {
        self.reads.load(Ordering::SeqCst)
    }
}

impl CatalogReader for FakeCatalog {
    fn read_catalog(
        &self,
        _base_url: &str,
        _token: &ControlToken,
        _fresh: bool,
    ) -> Result<Value, String> {
        self.reads.fetch_add(1, Ordering::SeqCst);
        self.payload
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }
}

struct FakeProbe {
    snapshot: Mutex<Value>,
    fail_next_read: AtomicBool,
    starts: AtomicUsize,
    stops: AtomicUsize,
    reads: AtomicUsize,
    batch: Mutex<Vec<String>>,
}

impl FakeProbe {
    fn new(snapshot: Value) -> Self {
        Self {
            snapshot: Mutex::new(snapshot),
            fail_next_read: AtomicBool::new(false),
            starts: AtomicUsize::new(0),
            stops: AtomicUsize::new(0),
            reads: AtomicUsize::new(0),
            batch: Mutex::new(Vec::new()),
        }
    }

    fn fail_next_read(&self) {
        self.fail_next_read.store(true, Ordering::SeqCst);
    }

    fn starts(&self) -> usize {
        self.starts.load(Ordering::SeqCst)
    }

    fn stops(&self) -> usize {
        self.stops.load(Ordering::SeqCst)
    }

    fn batch(&self) -> Vec<String> {
        self.batch
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }
}

impl ProbeClient for FakeProbe {
    fn read_probes(&self, _base_url: &str, _token: &ControlToken) -> Result<Value, String> {
        self.reads.fetch_add(1, Ordering::SeqCst);
        if self.fail_next_read.swap(false, Ordering::SeqCst) {
            return Err("connection refused，本机网关未运行，暂时无法读取当前上下文探测状态，请检查网关后重试".to_string());
        }
        Ok(self
            .snapshot
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone())
    }

    fn start_probes(
        &self,
        _base_url: &str,
        _token: &ControlToken,
        models: &[String],
    ) -> Result<Value, String> {
        self.starts.fetch_add(1, Ordering::SeqCst);
        *self
            .batch
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = models.to_vec();
        let queue: Vec<Value> = models
            .iter()
            .map(|id| json!({"model_id": id, "status": "pending"}))
            .collect();
        *self
            .snapshot
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = json!({
            "running": true,
            "stop_requested": false,
            "queue": queue,
            "records": [],
            "budget": {"max_requests": 20, "max_tokens": 64},
        });
        Ok(json!({"status": "started", "queued": models.len()}))
    }

    fn stop_probes(&self, _base_url: &str, _token: &ControlToken) -> Result<Value, String> {
        self.stops.fetch_add(1, Ordering::SeqCst);
        *self
            .snapshot
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = json!({
            "running": false,
            "stop_requested": true,
            "queue": [],
            "records": [],
            "budget": {"max_requests": 20, "max_tokens": 64},
        });
        Ok(json!({"status": "stopping", "stopped": true}))
    }
}

fn find(window: &mut VisualTestContext, id: &str) -> ElementSnapshot {
    let id = id.to_string();
    window.update(move |window, _| window.find(id))
}

fn try_find(window: &mut VisualTestContext, id: &str) -> Option<ElementSnapshot> {
    let id = id.to_string();
    window.update(move |window, _| window.try_find(id))
}

fn click(window: &mut VisualTestContext, id: &str) {
    let id = id.to_string();
    window.update(move |window, cx| window.click(id, cx));
}

fn services(dir: &TempDir) -> Arc<Services> {
    let paths = InstancePaths::under(dir.path());
    paths.ensure_dirs().expect("instance dirs");
    std::fs::write(&paths.control_token, format!("{}\n", "ab".repeat(32))).expect("control token");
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
        DesktopConfig::default(),
        LoadOutcome::Missing,
        Arc::new(Mutex::new(status)),
        Arc::new(Mutex::new(None)),
    ))
}

fn open_page(
    cx: &mut TestAppContext,
    services: Arc<Services>,
    sources: ModelSources,
) -> (VisualTestContext, Entity<ModelsPage>, AnyWindowHandle) {
    let mut content = None;
    let build = |window: &mut Window, cx: &mut Context<Root>| {
        let page = cx.new(|_| ModelsPage::with_clock(services.clone(), sources, || 1797062400000));
        content = Some(page.clone());
        Root::new(page, window, cx)
    };
    let window = cx.open_window(size(px(1060.), px(900.)), build);
    let handle = window.into();
    let page = content.expect("the window ran its builder");
    cx.update(|cx| page.update(cx, |page, cx| page.start(cx)));
    let mut window = VisualTestContext::from_window(handle, cx);
    window.update(|window, cx| window.render_frame(cx));
    window.cx.run_until_parked();
    window.update(|window, cx| window.render_frame(cx));
    (window, page, handle)
}

#[gpui_kit::test]
fn refreshing_the_catalog_never_starts_a_probe(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = TempDir::new("models-refresh");
    let catalog = Arc::new(FakeCatalog::new(catalog_payload()));
    let probe = Arc::new(FakeProbe::new(empty_probe_snapshot()));
    let sources = ModelSources {
        catalog: catalog.clone(),
        probe: probe.clone(),
    };
    let (mut window, _page, _) = open_page(cx, services(&dir), sources);

    assert!(find(&mut window, "model-row-fixture-model-a").visible());
    assert_eq!(catalog.reads(), 1, "页面启动读取一次目录");
    assert_eq!(probe.starts(), 0, "读取目录不是探测");

    click(&mut window, "models-refresh");
    window.cx.run_until_parked();
    window.update(|window, cx| window.render_frame(cx));

    assert!(catalog.reads() >= 2, "刷新按钮必须重新读取目录");
    assert_eq!(probe.starts(), 0, "刷新目录绝不能自动探测");
    let status = find(&mut window, "models-catalog-status");
    assert!(
        status
            .label()
            .unwrap_or_default()
            .contains("已从 UM 取到最新目录"),
        "{:?}",
        status.label()
    );
}

#[gpui_kit::test]
fn manual_refresh_shows_a_busy_action_then_the_failure_and_keeps_rows(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = TempDir::new("models-manual-refresh");
    let catalog = Arc::new(FakeCatalog::new(catalog_payload()));
    let (mut window, _, _) = open_page(
        cx,
        services(&dir),
        ModelSources {
            catalog: catalog.clone(),
            probe: Arc::new(FakeProbe::new(empty_probe_snapshot())),
        },
    );
    *catalog.payload.lock().unwrap() = Err("目录服务不可用".into());
    window.update(|w, cx| {
        w.click("models-refresh", cx);
        w.render_frame(cx);
        assert_eq!(w.find("models-refresh").label(), Some("正在刷新模型目录"));
    });
    render(&mut window);
    assert_eq!(
        find(&mut window, "models-refresh").label(),
        Some("刷新模型目录")
    );
    assert!(find(&mut window, "models-catalog-warning")
        .label()
        .unwrap()
        .contains("目录服务不可用"));
    assert!(find(&mut window, "model-row-fixture-model-a").visible());
    *catalog.payload.lock().unwrap() = Ok(catalog_payload());
    window.update(|w, cx| {
        cx.set_reduce_motion(true);
        let icon_width = w.find("models-refresh").bounds().size.width;
        w.click("models-refresh", cx);
        w.render_frame(cx);
        let pending = w.find("models-refresh");
        assert_eq!(pending.label(), Some("正在刷新模型目录"));
        assert_eq!(pending.disabled(), Some(true));
        assert!(
            pending.bounds().size.width > icon_width,
            "静态进度要留出文字空间"
        );
    });
    render(&mut window);
    assert_ne!(find(&mut window, "models-refresh").disabled(), Some(true));
    assert!(try_find(&mut window, "models-catalog-warning").is_none());
}

#[gpui_kit::test]
fn catalog_uses_the_remaining_height_and_reflows_with_history(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    cx.update(|cx| cx.set_reduce_motion(true));
    let dir = TempDir::new("catalog-available-height");
    let mut catalog = catalog_payload();
    let items = catalog["models"].as_array_mut().unwrap();
    for suffix in ['c', 'd', 'e', 'f', 'g', 'h'] {
        let mut item = items[0].clone();
        item["id"] = json!(format!("fixture-model-{suffix}"));
        item["name"] = json!(format!("Fixture {suffix}"));
        items.push(item);
    }
    let sources = ModelSources {
        catalog: Arc::new(FakeCatalog::new(catalog)),
        probe: Arc::new(FakeProbe::new(history_probe_snapshot())),
    };
    let (mut window, _, handle) = open_page(cx, services(&dir), sources);
    let remaining_height = |win: &mut VisualTestContext| {
        win.update(|w, _| {
            let area = w.find("page-models-scroll").bounds();
            let table = w.find("models-table").bounds();
            assert_eq!(
                w.find("models-catalog-status").bounds().bottom(),
                table.bottom(),
                "列放得下时不用留滚动条间隙"
            );
            let gap = area.bottom() - table.bottom();
            assert!(
                gap >= px(0.) && gap <= px(24.),
                "表体需填满可用高度，底部空隙 {gap:?}"
            );
            table.size.height
        })
    };
    window
        .cx
        .simulate_window_resize(handle, size(px(1060.), px(860.)));
    render(&mut window);
    let tall = remaining_height(&mut window);
    assert!(tall > px(400.));
    window.update(|w, _| {
        let table = w.find("models-table").bounds();
        let last = w.find("model-row-fixture-model-h");
        assert!(last.visible() && last.bounds().bottom() <= table.bottom());
    });
    click(&mut window, "models-history-toggle");
    render(&mut window);
    assert!(find(&mut window, "models-history-row-0").visible());
    assert!(remaining_height(&mut window) < tall);
    click(&mut window, "models-history-toggle");
    render(&mut window);
    assert_eq!(remaining_height(&mut window), tall);
    window
        .cx
        .simulate_window_resize(handle, size(px(1060.), px(610.)));
    render(&mut window);
    let shorter = remaining_height(&mut window);
    assert_eq!(tall - shorter, px(250.));
    window
        .cx
        .simulate_window_resize(handle, size(px(540.), px(420.)));
    render(&mut window);
    window.update(|w, _| {
        let table = w.find("models-table").bounds();
        let area = w.find("models-catalog-status").bounds();
        assert!(table.size.height >= px(120.));
        let rail = area.bottom() - table.bottom();
        assert!(
            rail >= px(12.) && rail <= px(16.),
            "横向滚动条不能压住模型行，预留高度 {rail:?}"
        );
    });
    assert!(find(&mut window, "models-refresh").visible());
}

#[gpui_kit::test]
fn vertical_wheel_over_the_catalog_does_not_hide_the_model_ids(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = TempDir::new("catalog-scroll-axis");
    let sources = ModelSources {
        catalog: Arc::new(FakeCatalog::new(catalog_payload())),
        probe: Arc::new(FakeProbe::new(empty_probe_snapshot())),
    };
    let (mut window, _, handle) = open_page(cx, services(&dir), sources);
    window
        .cx
        .simulate_window_resize(handle, size(px(484.), px(1100.)));
    render(&mut window);
    let id_left = |win: &mut VisualTestContext| {
        win.update(|w, _| w.find("model-id-fixture-model-a").bounds().left())
    };
    let original = id_left(&mut window);
    let scroll = |win: &mut VisualTestContext, dx, dy| {
        win.update(|w, cx| {
            w.scroll(
                "models-sort-name",
                gpui_kit::ScrollDelta::Pixels(gpui_kit::point(px(dx), px(dy))),
                cx,
            );
        });
        render(win);
    };
    scroll(&mut window, 0., -96.);
    assert_eq!(id_left(&mut window), original);
    scroll(&mut window, -96., 0.);
    assert!(id_left(&mut window) < original, "横向滚动仍应显示后续列");
}

#[gpui_kit::test]
fn idle_catalog_prioritizes_models_and_actions_in_a_small_window(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = TempDir::new("models-idle");
    let (mut window, _, handle) = open_page(
        cx,
        services(&dir),
        ModelSources {
            catalog: Arc::new(FakeCatalog::new(catalog_payload())),
            probe: Arc::new(FakeProbe::new(empty_probe_snapshot())),
        },
    );
    window
        .cx
        .simulate_window_resize(handle, size(px(484.), px(356.)));
    window.update(|w, cx| {
        let mut cfg = DesktopConfig::default();
        cfg.settings.zoom = um_desktop::config::Zoom::new(150).unwrap();
        um_desktop::app::theme::apply_metrics(&cfg, w, cx);
        w.render_frame(cx);
        w.render_frame(cx);
        for id in [
            "models-progress",
            "models-budget",
            "models-probe-status",
            "models-clear-selection",
            "models-selection-count",
            "models-catalog-warning",
        ] {
            assert!(w.try_find(id).is_none(), "空闲时隐藏 {id}");
        }
        for id in [
            "models-refresh",
            "models-speed-mode-menu",
            "models-history-toggle",
            "models-select-all",
            "models-start-speed",
            "models-start-probe",
            "model-copy-fixture-model-a",
        ] {
            let bounds = w.find(id).bounds();
            assert!(
                bounds.right() <= px(484.) && bounds.bottom() <= px(356.),
                "{id} {bounds:?}"
            );
        }
        assert_eq!(w.find("models-refresh").label(), Some("刷新模型目录"));
        assert!(
            w.find("model-row-fixture-model-a").bounds().bottom() <= px(356.),
            "首屏至少完整显示一个模型"
        );
    });
}

#[gpui_kit::test]
fn identical_names_use_one_line_without_losing_missing_readings(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = TempDir::new("models-single-line");
    let sources = ModelSources {
        catalog: Arc::new(FakeCatalog::new(json!({"models":[
            {"id":"atlas","name":"atlas","efforts":[]},
            {"id":"lotus","name":"lotus","efforts":[]}
        ]}))),
        probe: Arc::new(FakeProbe::new(empty_probe_snapshot())),
    };
    let (mut window, _, _) = open_page(cx, services(&dir), sources);
    for (key, name) in [
        ("context", "声明 未知"),
        ("probe-summary", "实测 未测"),
        ("first", "首字 未知"),
        ("rate", "整次 未知"),
    ] {
        assert_eq!(
            find(&mut window, &format!("model-{key}-atlas")).label(),
            Some(name)
        );
    }
    window.update(|w, _| {
        let first = w.find("model-row-atlas").bounds();
        let next = w.find("model-row-lotus").bounds();
        let copy = w.find("model-copy-atlas").bounds();
        let id = w.find("model-id-atlas").bounds();
        let sort = w.find("models-sort-name").bounds();
        assert!(next.top() - first.top() <= px(46.), "单行模型应紧凑");
        assert!(copy.right() <= id.left() + px(180.), "复制应靠近短 ID");
        assert!(sort.left() <= id.left() + px(12.) && sort.right() < copy.right() + px(72.));
    });
}

#[gpui_kit::test]
fn zoomed_catalog_keeps_model_identity_inside_its_row(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = TempDir::new("models-zoom");
    let sources = ModelSources {
        catalog: Arc::new(FakeCatalog::new(catalog_payload())),
        probe: Arc::new(FakeProbe::new(empty_probe_snapshot())),
    };
    let (mut window, _, handle) = open_page(cx, services(&dir), sources);
    window
        .cx
        .simulate_window_resize(handle, size(px(484.), px(720.)));
    window.update(|w, cx| {
        let mut cfg = um_desktop::config::DesktopConfig::default();
        cfg.settings.zoom = um_desktop::config::Zoom::new(150).unwrap();
        um_desktop::app::theme::apply_metrics(&cfg, w, cx);
        w.render_frame(cx);
        w.render_frame(cx);
        let first = w.find("model-row-fixture-model-a").bounds();
        let id = w.find("model-id-fixture-model-a").bounds();
        let next = w.find("model-row-fixture-model-b").bounds();
        assert!(id.bottom() <= first.bottom() && first.bottom() <= next.top());
        assert!(
            id.size.width >= px(144.),
            "模型 ID 可见宽度 {:?}",
            id.size.width
        );
        assert!(w.find("model-copy-fixture-model-a").bounds().right() <= px(484.));
    });
}

#[gpui_kit::test]
fn copying_a_model_id_shows_the_copied_feedback(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = TempDir::new("models-copy");
    let catalog = Arc::new(FakeCatalog::new(catalog_payload()));
    let probe = Arc::new(FakeProbe::new(empty_probe_snapshot()));
    let sources = ModelSources {
        catalog: catalog.clone(),
        probe: probe.clone(),
    };
    let (mut window, _page, _) = open_page(cx, services(&dir), sources);

    click(&mut window, "model-copy-fixture-model-a");
    window.cx.run_until_parked();
    window.update(|window, cx| window.render_frame(cx));

    let copied = find(&mut window, "model-copy-fixture-model-a");
    assert!(copied.visible());
    assert_eq!(copied.label(), Some("已复制模型 ID"));
    window
        .cx
        .executor()
        .advance_clock(Duration::from_millis(1600));
    render(&mut window);

    assert_eq!(
        find(&mut window, "model-copy-fixture-model-a").label(),
        Some("复制模型 ID · fixture-model-a")
    );
}

#[gpui_kit::test]
fn selecting_all_never_tests_a_removed_model_from_history(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = TempDir::new("models-removed");
    let mut snapshot = history_probe_snapshot();
    snapshot["records"][0]["model_id"] = json!("removed-model");
    let probe = Arc::new(FakeProbe::new(snapshot));
    let (mut w, _, _) = open_page(
        cx,
        services(&dir),
        ModelSources {
            catalog: Arc::new(FakeCatalog::new(catalog_payload())),
            probe: probe.clone(),
        },
    );
    click(&mut w, "models-select-all");
    render(&mut w);
    assert_eq!(
        find(&mut w, "models-selection-count").label(),
        Some("已选 2 个模型")
    );
    click(&mut w, "models-start-probe");
    render(&mut w);
    assert_eq!(probe.batch(), ["fixture-model-a", "fixture-model-b"]);
}

#[gpui_kit::test]
fn selecting_models_runs_a_batch_and_stops_it(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = TempDir::new("models-probe");
    let catalog = Arc::new(FakeCatalog::new(catalog_payload()));
    let probe = Arc::new(FakeProbe::new(empty_probe_snapshot()));
    let sources = ModelSources {
        catalog: catalog.clone(),
        probe: probe.clone(),
    };
    let (mut window, _page, _) = open_page(cx, services(&dir), sources);

    window.update(|window, cx| {
        window.click("model-select-fixture-model-a", cx);
        window.click("model-select-fixture-model-b", cx);
        window.render_frame(cx);
    });
    let selection = find(&mut window, "models-selection-count");
    assert_eq!(selection.label(), Some("已选 2 个模型"));

    click(&mut window, "models-clear-selection");
    window.cx.run_until_parked();
    window.update(|window, cx| window.render_frame(cx));
    assert!(try_find(&mut window, "models-selection-count").is_none());
    assert!(try_find(&mut window, "models-clear-selection").is_none());
    assert_eq!(
        find(&mut window, "models-start-probe").disabled(),
        Some(true)
    );
    click(&mut window, "models-select-all");
    window.cx.run_until_parked();
    window.update(|window, cx| window.render_frame(cx));
    assert_eq!(
        find(&mut window, "models-selection-count").label(),
        Some("已选 2 个模型")
    );

    click(&mut window, "models-start-probe");
    window.cx.run_until_parked();
    window.update(|window, cx| window.render_frame(cx));

    assert_eq!(probe.starts(), 1);
    assert_eq!(probe.batch(), ["fixture-model-a", "fixture-model-b"]);
    let status = find(&mut window, "models-probe-status");
    assert!(
        status.label().unwrap_or_default().contains("上下文探测"),
        "{:?}",
        status.label()
    );
    let progress = find(&mut window, "models-progress");
    assert_eq!(progress.label(), Some("已完成 0/2 · 排队 2"));
    assert!(find(&mut window, "models-stop-probe").visible());
    assert_eq!(
        find(&mut window, "model-select-fixture-model-a").disabled(),
        Some(true)
    );

    click(&mut window, "models-stop-probe");
    window.cx.run_until_parked();
    window.update(|window, cx| window.render_frame(cx));
    assert_eq!(probe.stops(), 1);
    let status = find(&mut window, "models-probe-status");
    assert!(
        status.label().unwrap_or_default().contains("已请求停止"),
        "{:?}",
        status.label()
    );

    window
        .cx
        .executor()
        .advance_clock(Duration::from_millis(600));
    window.cx.run_until_parked();
    window.update(|window, cx| window.render_frame(cx));
    let status = find(&mut window, "models-probe-status");
    assert!(
        status.label().unwrap_or_default().contains("探测已停止"),
        "{:?}",
        status.label()
    );
}

#[gpui_kit::test]
fn the_history_is_collapsed_and_expands_to_an_empty_state(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = TempDir::new("models-history-empty");
    let catalog = Arc::new(FakeCatalog::new(catalog_payload()));
    let probe = Arc::new(FakeProbe::new(empty_probe_snapshot()));
    let sources = ModelSources {
        catalog: catalog.clone(),
        probe: probe.clone(),
    };
    let (mut window, _page, _) = open_page(cx, services(&dir), sources);

    assert!(
        try_find(&mut window, "models-history-body").is_none(),
        "历史探测记录默认折叠"
    );
    click(&mut window, "models-history-toggle");
    window.update(|window, cx| window.render_frame(cx));
    assert!(find(&mut window, "models-history-body").visible());
    assert_eq!(
        find(&mut window, "models-history-empty").label(),
        Some("尚未执行上下文探测")
    );
}

#[gpui_kit::test]
fn the_history_shows_a_past_probe_result_when_expanded(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = TempDir::new("models-history-row");
    let catalog = Arc::new(FakeCatalog::new(catalog_payload()));
    let probe = Arc::new(FakeProbe::new(history_probe_snapshot()));
    let sources = ModelSources {
        catalog: catalog.clone(),
        probe: probe.clone(),
    };
    let (mut window, _page, _) = open_page(cx, services(&dir), sources);

    click(&mut window, "models-history-toggle");
    window.cx.run_until_parked();
    window.update(|window, cx| window.render_frame(cx));

    let row = find(&mut window, "models-history-row-0");
    assert!(row.visible());
    let label = row.label().unwrap_or_default();
    assert!(label.contains("fixture-model-a"), "{label}");
    assert!(label.contains("已验证"), "{label}");
}

#[gpui_kit::test]
fn a_failed_probe_read_keeps_the_reason_and_retry_recovers(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = TempDir::new("models-probe-failure");
    let catalog = Arc::new(FakeCatalog::new(catalog_payload()));
    let probe = Arc::new(FakeProbe::new(empty_probe_snapshot()));
    probe.fail_next_read();
    let sources = ModelSources {
        catalog: catalog.clone(),
        probe: probe.clone(),
    };
    let (mut window, _page, handle) = open_page(cx, services(&dir), sources);
    window
        .cx
        .simulate_window_resize(handle, size(px(484.), px(420.)));
    window.update(|w, cx| w.render_frame(cx));
    let panel = find(&mut window, "models-probe-panel").bounds();
    let status = find(&mut window, "models-probe-status");
    assert!(status.bounds().right() < panel.right(), "错误说明应换行");
    assert!(status.bounds().size.height > px(27.), "长错误不能压成一行");
    assert!(find(&mut window, "models-start-probe").bounds().right() <= panel.right());
    assert!(
        status
            .label()
            .unwrap_or_default()
            .contains("读取上下文探测失败：connection refused"),
        "{:?}",
        status.label()
    );
    assert!(find(&mut window, "models-probe-retry").visible());

    click(&mut window, "models-probe-retry");
    window.cx.run_until_parked();
    window.update(|window, cx| window.render_frame(cx));

    assert!(
        try_find(&mut window, "models-probe-status").is_none(),
        "空闲时不显示未执行说明"
    );
    assert!(find(&mut window, "model-row-fixture-model-a").visible());
    assert!(
        try_find(&mut window, "models-probe-retry").is_none(),
        "恢复后不再显示重试"
    );
}

#[gpui_kit::test]
fn catalog_sorts_numeric_declarations_separately_from_verified_floors(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = TempDir::new("models-sort");
    let probe = Arc::new(FakeProbe::new(history_probe_snapshot()));
    let (mut w, _, _) = open_page(
        cx,
        services(&dir),
        ModelSources {
            catalog: Arc::new(FakeCatalog::new(catalog_payload())),
            probe: probe.clone(),
        },
    );
    assert_eq!(
        find(&mut w, "model-context-fixture-model-a").label(),
        Some("声明 128,000 Token")
    );
    assert_eq!(
        find(&mut w, "model-probe-summary-fixture-model-a").label(),
        Some("实测 ≥ 256,000 Token")
    );
    click(&mut w, "model-select-fixture-model-a");
    click(&mut w, "models-sort-context");
    w.update(|window, cx| window.render_frame(cx));
    let y = |w: &mut VisualTestContext, id| find(w, id).bounds().origin.y;
    assert!(y(&mut w, "model-row-fixture-model-b") < y(&mut w, "model-row-fixture-model-a"));
    click(&mut w, "models-sort-context");
    w.update(|window, cx| window.render_frame(cx));
    assert!(y(&mut w, "model-row-fixture-model-b") > y(&mut w, "model-row-fixture-model-a"));
    click(&mut w, "models-refresh");
    w.cx.run_until_parked();
    assert_eq!(probe.reads.load(Ordering::SeqCst), 1);
    click(&mut w, "models-start-probe");
    w.cx.run_until_parked();
    assert_eq!(probe.batch(), ["fixture-model-a"]);
}

fn speed_fixture(dir: &TempDir, replies: Vec<String>) -> (Arc<Services>, Arc<Mutex<Vec<Value>>>) {
    use std::io::{BufRead, BufReader, Read, Write};
    let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let service = services(dir);
    service
        .port
        .store(listener.local_addr().unwrap().port(), Ordering::SeqCst);
    let seen = Arc::new(Mutex::new(Vec::new()));
    let log = seen.clone();
    std::thread::spawn(move || {
        for reply in replies {
            desktop_identity::prove(&listener, &"ab".repeat(32));
            let mut stream = desktop_identity::accept(&listener);
            let mut reader = BufReader::new(&stream);
            let mut head = String::new();
            while !head.ends_with("\r\n\r\n") {
                assert!(reader.read_line(&mut head).unwrap() > 0);
            }
            let head = head.to_ascii_lowercase();
            assert!(head.starts_with("post /v1/chat/completions "));
            assert!(head.contains("x-model-test: speed"));
            assert!(head.contains(&format!("x-admin-control: {}", "ab".repeat(32))));
            let len = head
                .lines()
                .find_map(|line| line.strip_prefix("content-length: "))
                .unwrap();
            let mut bytes = vec![0; len.parse().unwrap()];
            reader.read_exact(&mut bytes).unwrap();
            log.lock()
                .unwrap()
                .push(serde_json::from_slice(&bytes).unwrap());
            write!(stream, "HTTP/1.1 {reply}").unwrap();
        }
    });
    (service, seen)
}

fn speed_reply(output: u64, id: usize) -> String {
    let data = format!(
        "data: {}\n\ndata: {}\n\ndata: {}\n\ndata: [DONE]\n\n",
        json!({"choices":[{"delta":{"role":"assistant"}}]}),
        json!({"choices":[{"delta":{"content":"hello"}}]}),
        json!({"choices":[],"usage":{"completion_tokens": output}})
    );
    format!("200 OK\r\nContent-Type: text/event-stream\r\nX-Request-Id: {id:032x}\r\nContent-Length: {}\r\n\r\n{data}",data.len())
}

fn speed_sources() -> ModelSources {
    ModelSources {
        catalog: Arc::new(FakeCatalog::new(catalog_payload())),
        probe: Arc::new(FakeProbe::new(empty_probe_snapshot())),
    }
}

fn render(w: &mut VisualTestContext) {
    w.cx.run_until_parked();
    w.update(|window, cx| window.render_frame(cx));
}

#[gpui_kit::test]
fn speed_quick_streams_once_per_checked_model_and_reopens_history(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = TempDir::new("speed-quick");
    let (service, seen) = speed_fixture(&dir, vec![speed_reply(9, 1), speed_reply(17, 2)]);
    let (mut w, _, _) = open_page(cx, service.clone(), speed_sources());
    click(&mut w, "models-select-all");
    render(&mut w);
    click(&mut w, "models-start-speed");
    render(&mut w);
    let requests = seen.lock().unwrap();
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[0]["model"], "fixture-model-a");
    assert_eq!(requests[1]["model"], "fixture-model-b");
    assert_eq!(requests[0]["stream"], true);
    assert_eq!(requests[0]["messages"], requests[1]["messages"]);
    assert!(
        requests[0]["messages"][0]["content"]
            .as_str()
            .unwrap()
            .len()
            > 0
    );
    drop(requests);
    assert!(
        try_find(&mut w, "models-progress").is_none(),
        "结束后隐藏队列"
    );
    let result = find(&mut w, "models-probe-status");
    assert!(
        result.label().unwrap().contains("fixture-model-b")
            && result.label().unwrap().contains("成功")
    );
    assert!(find(&mut w, "model-first-fixture-model-b")
        .label()
        .unwrap()
        .contains("ms"));
    let (mut again, _, _) = open_page(cx, service, speed_sources());
    click(&mut again, "models-history-toggle");
    render(&mut again);
    let row = find(&mut again, "models-history-row-0");
    let label = row.label().unwrap();
    for fact in [
        "快速",
        "fixture-model-b",
        "成功",
        "首字",
        "生成",
        "整次",
        "总耗时",
        "输出 17 Token",
        "00000000000000000000000000000002",
    ] {
        assert!(label.contains(fact), "{label}");
    }
}

#[gpui_kit::test]
fn standard_speed_requires_three_samples_and_records_dispersion(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = TempDir::new("standard-speed");
    let (service, seen) = speed_fixture(&dir, (1..=6).map(|i| speed_reply(13, i)).collect());
    let (mut w, _, _) = open_page(cx, service.clone(), speed_sources());
    click(&mut w, "models-select-all");
    render(&mut w);
    click(&mut w, "models-speed-mode-menu");
    render(&mut w);
    click(&mut w, "models-speed-mode-standard");
    render(&mut w);
    click(&mut w, "models-start-speed");
    render(&mut w);
    let rows = seen.lock().unwrap();
    assert_eq!(rows.len(), 6);
    assert!(rows.iter().take(3).all(|r| r["model"] == "fixture-model-a"));
    drop(rows);
    let (mut again, _, _) = open_page(cx, service, speed_sources());
    click(&mut again, "models-history-toggle");
    render(&mut again);
    let row = find(&mut again, "models-history-row-0");
    let text = row.label().unwrap();
    assert!(text.contains("中位数") && text.contains("范围"), "{text}");
}
