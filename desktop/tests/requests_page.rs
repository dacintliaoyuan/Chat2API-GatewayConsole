//! Window-level tests for the request diagnostics page (#171).
//!
//! The page owns the `RequestNav` state machine; these tests drive it through
//! the same public seam the window uses: `new_with_sources` plus `refresh_now`
//! over a temp ledger, and then assert what the rendered page shows.

mod common;

use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use chrono::{FixedOffset, TimeZone};
use common::TempDir;
use gpui_kit::base::Root;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{
    px, size, AnyWindowHandle, AppContext as _, Context, Entity, TestAppContext, VisualTestContext,
    Window,
};
use serde_json::{json, Value};

use um_desktop::account::LoadOutcome;
use um_desktop::app::pages::requests::{RequestSources, RequestsPage};
use um_desktop::app::services::Services;
use um_desktop::config::{AutoRefresh, DesktopConfig};
use um_desktop::gateway::{GatewayState, GatewayStatus, InstancePaths};
use um_desktop::usage::{Range, RequestNav};

const REQUEST_A: &str = "f314e7d8c7526367baec95ac155b6406";
const REQUEST_B: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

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

fn sources(dir: &TempDir) -> RequestSources {
    RequestSources {
        ledger: dir.path().join("instance/usage.jsonl"),
        history_log: dir.path().join("instance/gateway.log"),
        nav: RequestNav::default(),
    }
}

fn open_page(
    cx: &mut TestAppContext,
    services: Arc<Services>,
    sources: RequestSources,
) -> (VisualTestContext, Entity<RequestsPage>, AnyWindowHandle) {
    let page = cx.new(|cx| RequestsPage::new_with_sources(cx, services, sources));
    let content = page.clone();
    let build =
        move |window: &mut Window, cx: &mut Context<Root>| Root::new(content.clone(), window, cx);
    let handle = cx.open_window(size(px(1060.), px(1800.)), build);
    let handle: AnyWindowHandle = handle.into();
    (VisualTestContext::from_window(handle, cx), page, handle)
}

fn render(window: &mut VisualTestContext) {
    window.update(|window, cx| window.render_frame(cx));
    window.cx.run_until_parked();
    window.update(|window, cx| window.render_frame(cx));
}

fn beijing(now: i64, minutes_ago: i64) -> String {
    let offset = FixedOffset::east_opt(8 * 3600).expect("Beijing offset");
    offset
        .timestamp_millis_opt(now - minutes_ago * 60_000)
        .single()
        .expect("valid time")
        .to_rfc3339()
}

fn ledger_row(at: &str, model: &str, status: &str, request_id: &str) -> Value {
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
        "attribution": "absent",
    })
}

fn write_rows(path: &Path, rows: &[Value]) {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    let lines = rows
        .iter()
        .map(|row| format!("{row}\n"))
        .collect::<String>();
    std::fs::write(path, lines).unwrap();
}

fn write_log(path: &Path, rows: &[Value]) {
    write_rows(path, rows);
}

fn log_row(at: &str, request_id: &str, event: &str) -> Value {
    json!({
        "time": at,
        "request_id": request_id,
        "event": event,
        "protocol": "chat",
        "final": "ok",
        "tries": 1,
    })
}

fn noon_ms() -> i64 {
    FixedOffset::east_opt(8 * 3600)
        .expect("Beijing offset")
        .with_ymd_and_hms(2026, 12, 10, 12, 0, 0)
        .single()
        .expect("valid noon")
        .timestamp_millis()
}

fn refresh(window: &mut VisualTestContext, page: &Entity<RequestsPage>) {
    let noon = noon_ms();
    window.update(|_, cx| {
        page.update(cx, |page, cx| page.refresh_at(noon, cx));
    });
    render(window);
}

fn click(window: &mut VisualTestContext, id: &'static str) {
    window.update(|window, cx| window.click(id, cx));
    window.update(|window, cx| window.render_frame(cx));
}

#[gpui_kit::test]
fn an_interleaved_filter_keeps_the_old_list_and_pauses_paging(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = TempDir::new("requests-page-interleave");
    let services = services(&dir);
    let sources = sources(&dir);
    let ledger = sources.ledger.clone();
    let now = noon_ms();
    let rows = (0..65)
        .map(|index| {
            ledger_row(
                &beijing(now, index + 1),
                "fixture-model",
                if index % 10 == 0 {
                    "upstream_unavailable"
                } else {
                    "ok"
                },
                &format!("{:032x}", index + 1),
            )
        })
        .collect::<Vec<_>>();
    write_rows(&ledger, &rows);
    let (mut window, page, _) = open_page(cx, services, sources);

    refresh(&mut window, &page);
    window.update(|window, _cx| {
        assert_eq!(window.find("requests-status").label(), Some("本页 60 条"));
        assert!(window.find("requests-pagination").visible());
    });

    // Start loading older rows, then change the range before the append
    // returns. The new filter must supersede the append read.
    click(&mut window, "requests-append");
    click(&mut window, "requests-result-failed");
    window.update(|window, cx| window.render_frame(cx));
    window.update(|window, _cx| {
        assert_eq!(window.find("requests-state").label(), Some("查询中…"));
        assert_eq!(
            window.find("requests-status").label(),
            Some("本页 60 条"),
            "the old page stays visible while the new filter is pending"
        );
        assert_eq!(window.find("requests-append").disabled(), Some(true));
        assert_eq!(window.find("requests-page-older").disabled(), Some(true));
    });

    window.cx.run_until_parked();
    window.update(|window, cx| {
        assert_eq!(window.find("requests-state").label(), Some("空闲"));
        assert_eq!(window.find("requests-status").label(), Some("本页 7 条"));
        assert_eq!(page.read(cx).filters().result, 2);
        assert!(window.find("requests-pagination").visible());
    });
}

#[gpui_kit::test]
fn a_failed_read_keeps_the_last_result_and_retry_recovers(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = TempDir::new("requests-page-retry");
    let services = services(&dir);
    let sources = sources(&dir);
    let ledger = sources.ledger.clone();
    let now = noon_ms();
    write_rows(
        &ledger,
        &[ledger_row(
            &beijing(now, 1),
            "fixture-model",
            "ok",
            REQUEST_A,
        )],
    );
    let (mut window, page, _) = open_page(cx, services, sources);

    refresh(&mut window, &page);
    window.update(|window, cx| {
        assert_eq!(window.find("requests-status").label(), Some("本页 1 条"));
        assert!(page.read(cx).filters().range == Range::Today);
    });

    // A directory where the ledger file should be makes the read fail.
    std::fs::remove_file(&ledger).unwrap();
    std::fs::create_dir(&ledger).unwrap();
    click(&mut window, "requests-range-7d");
    window.cx.run_until_parked();
    window.update(|window, cx| window.render_frame(cx));
    window.update(|window, _cx| {
        assert_eq!(
            window.find("requests-state").label(),
            Some("仍显示上次结果")
        );
        assert!(window.find("requests-retry").visible());
        assert_eq!(
            window.find("requests-status").label(),
            Some("本页 1 条"),
            "the last accepted page stays visible after a failure"
        );
    });

    std::fs::remove_dir(&ledger).unwrap();
    write_rows(
        &ledger,
        &[
            ledger_row(&beijing(now, 1), "fixture-model", "ok", REQUEST_A),
            ledger_row(&beijing(now, 2), "fixture-model", "ok", REQUEST_B),
        ],
    );
    click(&mut window, "requests-retry");
    window.cx.run_until_parked();
    window.update(|window, cx| window.render_frame(cx));
    window.update(|window, _cx| {
        assert_eq!(window.find("requests-state").label(), Some("空闲"));
        assert_eq!(window.find("requests-status").label(), Some("本页 2 条"));
    });
}

#[gpui_kit::test]
fn reopening_details_drops_late_logs_for_an_earlier_request(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = TempDir::new("requests-page-detail");
    let services = services(&dir);
    let sources = sources(&dir);
    let ledger = sources.ledger.clone();
    let log = sources.history_log.clone();
    let now = noon_ms();
    write_rows(
        &ledger,
        &[
            ledger_row(&beijing(now, 1), "alpha", "ok", REQUEST_A),
            ledger_row(&beijing(now, 2), "beta", "ok", REQUEST_B),
        ],
    );
    write_log(
        &log,
        &[
            log_row(&beijing(now, 1), REQUEST_A, "alpha-event"),
            log_row(&beijing(now, 2), REQUEST_B, "beta-event"),
        ],
    );
    let (mut window, page, _) = open_page(cx, services, sources);
    refresh(&mut window, &page);

    // Open A, close it, reopen A, close it and open B before any detail
    // read returns. Only B's logs may reach the drawer.
    click(&mut window, "requests-row-0");
    click(&mut window, "requests-drawer-close");
    click(&mut window, "requests-row-0");
    click(&mut window, "requests-drawer-close");
    click(&mut window, "requests-row-1");
    window.cx.run_until_parked();
    window.update(|window, cx| window.render_frame(cx));

    window.update(|window, cx| {
        assert!(window.find("requests-drawer").visible());
        assert_eq!(page.read(cx).detail_request_id(), Some(REQUEST_B));
        let logs = page
            .read(cx)
            .detail_log_text()
            .expect("B's logs were applied");
        assert!(logs.contains("beta-event"), "{logs}");
        assert!(
            !logs.contains("alpha-event"),
            "an earlier request's late logs reached the drawer: {logs}"
        );
    });

    click(&mut window, "requests-drawer-close");
    window.update(|window, cx| {
        assert!(window
            .try_find("requests-drawer")
            .map_or(true, |drawer| !drawer.visible()));
        assert_eq!(page.read(cx).filters().range, Range::Today);
    });
}

#[gpui_kit::test]
fn the_status_line_counts_only_this_page_and_empty_hides_paging(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = TempDir::new("requests-page-empty");
    let services = services(&dir);
    let sources = sources(&dir);
    let ledger = sources.ledger.clone();
    write_rows(&ledger, &[]);
    let (mut window, page, _) = open_page(cx, services, sources);

    refresh(&mut window, &page);
    window.update(|window, _cx| {
        assert_eq!(window.find("requests-status").label(), Some("本页 0 条"));
        assert!(!window.find("requests-pagination").visible());
        assert_eq!(
            window.find("requests-pagination").bounds().size.height,
            px(0.),
            "the empty footer must take zero height, not just be invisible"
        );
        assert!(window.find("requests-empty").visible());
        assert_eq!(
            window.find("requests-empty-expand").label(),
            Some("扩大时间范围")
        );
        assert_eq!(window.find("requests-empty-refresh").label(), Some("刷新"));
    });

    click(&mut window, "requests-empty-expand");
    window.cx.run_until_parked();
    window.update(|window, cx| window.render_frame(cx));
    window.update(|window, cx| {
        assert_eq!(page.read(cx).filters().range, Range::All);
        assert!(window.find("requests-empty").visible());
        assert!(!window.find("requests-pagination").visible());
    });

    let now = noon_ms();
    write_rows(
        &ledger,
        &[ledger_row(
            &beijing(now, 1),
            "fixture-model",
            "ok",
            REQUEST_A,
        )],
    );
    click(&mut window, "requests-empty-refresh");
    window.cx.run_until_parked();
    window.update(|window, cx| window.render_frame(cx));
    window.update(|window, cx| {
        assert!(window
            .try_find("requests-empty")
            .map_or(true, |empty| !empty.visible()));
        assert!(window.find("requests-pagination").visible());
        assert_eq!(window.find("requests-status").label(), Some("本页 1 条"));
        assert_eq!(page.read(cx).filters().range, Range::All);
    });

    click(&mut window, "requests-export");
    window.cx.run_until_parked();
    let export = dir.path().join("instance/exports/requests.csv");
    let csv = std::fs::read_to_string(&export).expect("the page exported its rows");
    assert!(csv.contains("fixture-model"), "{csv}");
    assert!(csv.contains(REQUEST_A), "{csv}");
}

#[gpui_kit::test]
fn keyword_filters_the_same_page_snapshot(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = TempDir::new("requests-page-keyword");
    let services = services(&dir);
    let sources = sources(&dir);
    let ledger = sources.ledger.clone();
    let now = noon_ms();
    write_rows(
        &ledger,
        &[
            ledger_row(&beijing(now, 1), "alpha", "ok", REQUEST_A),
            ledger_row(&beijing(now, 2), "beta", "ok", REQUEST_B),
        ],
    );
    let (mut window, page, _) = open_page(cx, services, sources);
    refresh(&mut window, &page);

    click(&mut window, "requests-keyword");
    window.update(|window, cx| window.input("alpha", cx));
    window.cx.run_until_parked();
    window.update(|window, cx| window.render_frame(cx));
    window.update(|window, cx| {
        assert_eq!(page.read(cx).filters().keyword, "alpha");
        assert_eq!(window.find("requests-status").label(), Some("本页 1 条"));
        assert_eq!(page.read(cx).rows()[0].model, "alpha");
    });

    window.update(|_window, cx| {
        page.update(cx, |page, cx| page.set_model_filter(Some("beta"), cx));
    });
    window.cx.run_until_parked();
    window.update(|window, cx| window.render_frame(cx));
    window.update(|window, cx| {
        assert_eq!(page.read(cx).filters().model, "beta");
        assert_eq!(window.find("requests-status").label(), Some("本页 0 条"));
        assert!(!window.find("requests-pagination").visible());
    });
}

#[gpui_kit::test]
fn kpis_mark_failures_in_the_error_tone_and_the_chart_collapses(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = TempDir::new("requests-page-kpi");
    let services = services(&dir);
    let sources = sources(&dir);
    let ledger = sources.ledger.clone();
    let now = noon_ms();
    write_rows(
        &ledger,
        &[
            ledger_row(&beijing(now, 1), "alpha", "ok", REQUEST_A),
            ledger_row(&beijing(now, 2), "beta", "upstream_unavailable", REQUEST_B),
        ],
    );
    let (mut window, page, _) = open_page(cx, services, sources);
    refresh(&mut window, &page);

    window.update(|window, cx| {
        let cards = page.read(cx).kpi_cards();
        assert_eq!(cards.len(), 5);
        assert_eq!(cards[1].label, "请求");
        assert_eq!(cards[1].detail, "失败 1 · 共 2");
        assert_eq!(
            cards[1].detail_tone, 2,
            "a real failure count uses the error tone"
        );
        assert_ne!(
            cards[0].detail_tone, 2,
            "only the failure count uses the error tone"
        );
        assert_eq!(window.find("requests-kpi-requests").label(), Some("请求"));
        assert_eq!(
            window.find("requests-kpi-requests").description(),
            Some("失败 1 · 共 2")
        );
        assert!(window.find("requests-chart-body").visible());
        assert_eq!(window.find("requests-chart-state").label(), Some("已展开"));
    });

    click(&mut window, "requests-chart-toggle");
    window.update(|window, cx| {
        assert!(!page.read(cx).chart_open());
        assert_eq!(window.find("requests-chart-state").label(), Some("已收起"));
    });

    click(&mut window, "requests-chart-toggle");
    window.update(|_window, cx| {
        assert!(page.read(cx).chart_open());
    });
}

#[gpui_kit::test]
fn auto_refresh_off_stops_refreshing_and_re_enabling_resumes(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = TempDir::new("requests-refresh-off");
    let services = services(&dir);
    let mut config = services.config_snapshot();
    config.settings.auto_refresh = AutoRefresh::Off;
    services.store_config(&config);
    let sources = sources(&dir);
    let ledger = sources.ledger.clone();
    write_rows(&ledger, &[]);
    let (mut window, page, _) = open_page(cx, services.clone(), sources);
    page.update(cx, |page, cx| page.start(cx));
    window.cx.run_until_parked();
    render(&mut window);
    window.update(|_, cx| assert_eq!(page.read(cx).rows().len(), 0));

    write_rows(
        &ledger,
        &[ledger_row(
            &beijing(noon_ms(), 0),
            "fixture-model",
            "ok",
            REQUEST_A,
        )],
    );
    window.cx.executor().advance_clock(Duration::from_secs(5));
    window.cx.run_until_parked();
    render(&mut window);
    window.update(|_, cx| {
        assert_eq!(
            page.read(cx).rows().len(),
            0,
            "Off must not refresh the displayed page"
        );
    });

    page.update(cx, |page, cx| page.refresh_at(noon_ms(), cx));
    let mut config = services.config_snapshot();
    config.settings.auto_refresh = AutoRefresh::Five;
    services.store_config(&config);
    window.cx.executor().advance_clock(Duration::from_secs(5));
    window.cx.run_until_parked();
    render(&mut window);
    window.update(|_, cx| {
        assert_eq!(
            page.read(cx).rows().len(),
            1,
            "re-enabling 5 seconds must resume refreshing"
        );
    });
}

#[gpui_kit::test]
fn export_csv_writes_every_page_of_the_current_filter(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = TempDir::new("requests-page-export-all");
    let services = services(&dir);
    let sources = sources(&dir);
    let ledger = sources.ledger.clone();
    let now = noon_ms();
    let rows = (0..65)
        .map(|index| {
            ledger_row(
                &beijing(now, index + 1),
                "fixture-model",
                "ok",
                &format!("{:032x}", index + 1),
            )
        })
        .collect::<Vec<_>>();
    write_rows(&ledger, &rows);
    let (mut window, page, _) = open_page(cx, services, sources);
    refresh(&mut window, &page);
    window.update(|window, _| {
        assert_eq!(window.find("requests-status").label(), Some("本页 60 条"));
    });

    click(&mut window, "requests-export");
    window.cx.run_until_parked();
    render(&mut window);

    let path = dir.path().join("instance/exports/requests.csv");
    let csv = std::fs::read_to_string(&path).expect("the page exported every page");
    assert_eq!(csv.lines().count(), 66, "header + 65 rows: {csv}");
    assert!(
        csv.contains(&format!("{:032x}", 65)),
        "the export must include the last page: {csv}"
    );
    window.update(|window, _| {
        assert!(
            window
                .find("requests-notice")
                .label()
                .unwrap_or_default()
                .contains("已导出当前筛选 65 条请求"),
            "{:?}",
            window.find("requests-notice").label()
        );
    });
}
