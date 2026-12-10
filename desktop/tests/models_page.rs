//! Window-level tests for the model catalog page (#173).
//!
//! The page is exercised through the visible GPUI elements: the catalog refresh,
//! the per-row model-id copy, the batch probe progress/stop and the collapsible
//! history. The fake readers count every call so a refresh that silently started a
//! probe fails the test.

mod common;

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
            return Err("connection refused".to_string());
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
        let page = cx.new(|cx| ModelsPage::new_with_sources(cx, services.clone(), sources));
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

    let copied = find(&mut window, "model-copied-fixture-model-a");
    assert!(copied.visible());
    assert_eq!(copied.label(), Some("已复制"));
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
    assert_eq!(
        find(&mut window, "models-selection-count").label(),
        Some("已选 0 个模型")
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
    let (mut window, _page, _) = open_page(cx, services(&dir), sources);

    let status = find(&mut window, "models-probe-status");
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

    let status = find(&mut window, "models-probe-status");
    assert!(
        status
            .label()
            .unwrap_or_default()
            .contains("尚未执行上下文探测"),
        "{:?}",
        status.label()
    );
    assert!(
        try_find(&mut window, "models-probe-retry").is_none(),
        "恢复后不再显示重试"
    );
}
