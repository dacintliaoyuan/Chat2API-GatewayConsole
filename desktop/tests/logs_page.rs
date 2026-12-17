//! Window-level tests for the run-log page (#172).
//!
//! The page owns three sub-tabs: the live tail, the gateway history read and the
//! read-only UM login rounds. The live tab polls a temporary service log; the other
//! two read through injected fake clients so a test never needs a live gateway.

mod common;

use std::collections::{HashSet, VecDeque};
use std::fs;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use gpui_kit::base::Root;
use gpui_kit::test::{TestQueryExt as _, TestWindowExt as _};
use gpui_kit::{
    px, size, AnyWindowHandle, AppContext, Entity, TestAppContext, VisualTestContext, Window,
};
use serde_json::{json, Value};

use um_desktop::account::LoadOutcome;
use um_desktop::app::pages::logs::{LogSources, LogsPage, LogsTab};
use um_desktop::app::services::Services;
use um_desktop::config::{self, DesktopConfig};
use um_desktop::gateway::{ControlToken, GatewayState, GatewayStatus, InstancePaths};
use um_desktop::log_history::{HistoryClient, HistoryQuery};
use um_desktop::login_rounds::{LoginRoundsApi, LoginRoundsQuery, LoginRoundsView};

use common::TempDir;

fn services(dir: &TempDir) -> Arc<Services> {
    let paths = InstancePaths::under(dir.path());
    paths.ensure_dirs().expect("instance dirs");
    fs::write(&paths.control_token, format!("{}\n", "a".repeat(64))).expect("control token");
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

fn open_logs_window(
    cx: &mut TestAppContext,
    services: Arc<Services>,
    sources: LogSources,
) -> (VisualTestContext, Entity<LogsPage>) {
    let mut content = None;
    let build = |window: &mut Window, cx: &mut gpui_kit::Context<Root>| {
        let page = cx.new(|cx| LogsPage::new_with_sources(cx, services.clone(), sources.clone()));
        content = Some(page.clone());
        Root::new(page, window, cx)
    };
    let window = cx.open_window(size(px(1060.), px(720.)), build);
    let handle: AnyWindowHandle = window.into();
    (
        VisualTestContext::from_window(handle, cx),
        content.expect("the page builder ran"),
    )
}

fn with_page<R>(
    cx: &mut TestAppContext,
    page: &Entity<LogsPage>,
    f: impl FnOnce(&LogsPage) -> R,
) -> R {
    cx.update(|app| f(page.read(app)))
}

fn append(path: &Path, text: &str) {
    use std::io::Write;
    let mut file = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .expect("open log for append");
    file.write_all(text.as_bytes()).expect("append log");
}

struct FakeHistory {
    responses: Mutex<VecDeque<Result<Value, String>>>,
    calls: Mutex<Vec<HistoryQuery>>,
}

impl FakeHistory {
    fn new(responses: Vec<Result<Value, String>>) -> Self {
        Self {
            responses: Mutex::new(responses.into()),
            calls: Mutex::new(Vec::new()),
        }
    }

    fn calls(&self) -> Vec<HistoryQuery> {
        self.calls.lock().unwrap().clone()
    }
}

impl HistoryClient for FakeHistory {
    fn read_history(
        &self,
        _base_url: &str,
        _token: &ControlToken,
        query: &HistoryQuery,
    ) -> Result<Value, String> {
        self.calls.lock().unwrap().push(query.clone());
        self.responses
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or_else(|| Err("fake history exhausted".to_string()))
    }
}

struct FakeRounds {
    responses: Mutex<VecDeque<Result<Value, String>>>,
    urls: Mutex<Vec<String>>,
}

impl FakeRounds {
    fn new(responses: Vec<Result<Value, String>>) -> Self {
        Self {
            responses: Mutex::new(responses.into()),
            urls: Mutex::new(Vec::new()),
        }
    }
}

impl LoginRoundsApi for FakeRounds {
    fn get_json(&self, url: &str, _token: &str) -> Result<Value, String> {
        self.urls.lock().unwrap().push(url.to_string());
        self.responses
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or_else(|| Err("fake rounds exhausted".to_string()))
    }
}

fn history_line(key: &str, level: &str, text: &str) -> Value {
    json!({
        "key": key,
        "at": 1_765_000_000_000i64,
        "level": level,
        "source": "chat2api",
        "text": text,
    })
}

fn history_page(lines: Vec<Value>, earlier: Value) -> Value {
    json!({
        "status": "ok",
        "lines": lines,
        "sources": ["chat2api", "gateway"],
        "earlier": earlier,
    })
}

fn round(key: &str, round: u64) -> Value {
    json!({
        "key": key,
        "runId": key,
        "round": round,
        "state": "completed",
        "triggerSource": "auth_watch",
        "driver": "native",
        "visible": false,
        "startedAt": 1_765_000_000_000i64,
        "endedAt": 1_765_000_060_000i64,
        "submitCount": 1,
        "outcome": "restored",
        "reason": "duo_approved",
        "detail": "openwebui_login_button",
        "upstreamStatus": 200,
        "evidenceVerdict": "valid",
        "rejectedBeforeExpiryStatus": null,
    })
}

fn rounds_payload(rounds: Vec<Value>) -> Value {
    json!({
        "status": "ok",
        "rounds": rounds,
        "truncated": false,
        "scope": "本机实例 UM 登录轮次历史（最近 7 天 / 4 MiB）· 只读，不触发探测或登录",
    })
}

fn sources(history: Arc<FakeHistory>, rounds: Arc<FakeRounds>) -> LogSources {
    LogSources {
        history,
        login_rounds: rounds,
    }
}

fn assert_accessible_ui_does_not_contain(window: &mut VisualTestContext, markers: &[&str]) {
    window.update(|window, _| {
        let elements = window.elements();
        let accessible: Vec<_> = elements
            .iter()
            .flat_map(|element| {
                [
                    element.label(),
                    element.description(),
                    element.value(),
                    element.placeholder(),
                ]
            })
            .flatten()
            .map(str::to_string)
            .collect();
        for marker in markers {
            assert!(
                accessible.iter().all(|text| !text.contains(marker)),
                "无障碍文本泄漏 {marker}: {accessible:?}"
            );
        }
    });
}

#[gpui_kit::test]
fn small_window_keeps_each_log_list_reachable_below_wrapped_filters(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = TempDir::new("logs-small");
    let services = services(&dir);
    let sources = sources(
        Arc::new(FakeHistory::new(Vec::new())),
        Arc::new(FakeRounds::new(Vec::new())),
    );
    let handle: AnyWindowHandle = cx
        .open_window(
            size(px(484.), px(296.)),
            move |window, cx: &mut gpui_kit::Context<Root>| {
                let page =
                    cx.new(|cx| LogsPage::new_with_sources(cx, services.clone(), sources.clone()));
                Root::new(page, window, cx)
            },
        )
        .into();
    let mut window = VisualTestContext::from_window(handle, cx);
    window.update(|w, cx| {
        w.render_frame(cx);
        for tab in ["live", "history", "rounds"] {
            w.click(format!("logs-tab-{tab}"), cx);
            w.render_frame(cx);
            let list = w.find(format!("logs-{tab}-scroll")).bounds();
            let status = w.find(format!("logs-{tab}-status")).bounds();
            assert!(
                list.size.height >= px(176.),
                "{tab} 只剩 {:?}",
                list.size.height
            );
            assert!(list.top() >= status.bottom());
            assert!(list.right() <= w.find("page-logs").bounds().right());
        }
    });
}

#[gpui_kit::test]
fn zoomed_log_actions_do_not_overlap_the_next_entry(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = TempDir::new("logs-large");
    let services = services(&dir);
    let id = "1234567890abcdef1234567890abcdef";
    let first = format!(
        "{}\n",
        json!({"time":"2026-12-10T12:00:00+08:00","event":"request_summary","request_id":id,"final":"failed"})
    );
    fs::write(&services.paths.service_log, format!("{first}next line\n")).unwrap();
    let (mut w, page) = open_logs_window(
        cx,
        services,
        sources(
            Arc::new(FakeHistory::new(Vec::new())),
            Arc::new(FakeRounds::new(Vec::new())),
        ),
    );
    page.update(cx, |p, cx| p.refresh_now(cx));
    w.update(|w, cx| {
        w.render_frame(cx);
        let link = w.find(format!("log-request-{id}"));
        assert_eq!(link.label(), Some("查看请求"));
        assert!(
            link.bounds().size.width <= px(40.),
            "宽窗也应为日志保留空间"
        );
        let mut cfg = DesktopConfig::default();
        cfg.settings.zoom = config::Zoom::new(150).unwrap();
        um_desktop::app::theme::apply_metrics(&cfg, w, cx);
        w.render_frame(cx);
        w.render_frame(cx);
        let link = w.find(format!("log-request-{id}")).bounds();
        let next = w.find(format!("logs-live-row-{}", first.len())).bounds();
        assert!(
            link.bottom() <= next.top(),
            "跳转按钮 {:?} 与下一条 {:?} 重叠",
            link,
            next
        );
    });
}

#[gpui_kit::test]
fn live_stream_backfills_incrementally_without_duplicates(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = TempDir::new("logs-live-incremental");
    let services = services(&dir);
    let log = services.paths.service_log.clone();
    fs::create_dir_all(log.parent().unwrap()).expect("log dir");
    fs::write(&log, "line-1\nline-2\n").expect("seed log");
    let (mut window, page) = open_logs_window(
        cx,
        services.clone(),
        sources(
            Arc::new(FakeHistory::new(Vec::new())),
            Arc::new(FakeRounds::new(Vec::new())),
        ),
    );
    window.update(|window, cx| window.render_frame(cx));

    page.update(cx, |page, cx| page.refresh_now(cx));
    assert_eq!(with_page(cx, &page, |page| page.live_rows().len()), 2);
    assert!(with_page(cx, &page, |page| page.follow()));

    page.update(cx, |page, cx| page.refresh_now(cx));
    assert_eq!(
        with_page(cx, &page, |page| page.live_rows().len()),
        2,
        "a poll without new bytes must not duplicate rows"
    );

    append(&log, "line-3\n");
    page.update(cx, |page, cx| page.refresh_now(cx));
    let rows = with_page(cx, &page, |page| page.live_rows().to_vec());
    assert_eq!(rows.len(), 3);
    let ids: Vec<_> = rows.iter().map(|line| line.id).collect();
    let unique: HashSet<_> = ids.iter().copied().collect();
    assert_eq!(ids.len(), unique.len(), "line ids must stay unique");

    services.set_paused(true);
    append(&log, "line-4\n");
    page.update(cx, |page, cx| page.refresh_now(cx));
    assert_eq!(
        with_page(cx, &page, |page| page.live_rows().len()),
        3,
        "a hidden window must pause live polling"
    );

    services.set_paused(false);
    page.update(cx, |page, cx| page.refresh_now(cx));
    assert_eq!(
        with_page(cx, &page, |page| page.live_rows().len()),
        4,
        "restoring the window must backfill from the last offset"
    );
}

#[gpui_kit::test]
fn scrolling_up_pauses_follow_and_the_new_log_button_resumes_it(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = TempDir::new("logs-live-follow");
    let services = services(&dir);
    let log = services.paths.service_log.clone();
    fs::create_dir_all(log.parent().unwrap()).expect("log dir");
    let mut text = String::new();
    for index in 0..60 {
        text.push_str(&format!("line-{index}\n"));
    }
    fs::write(&log, text).expect("seed log");
    let (mut window, page) = open_logs_window(
        cx,
        services,
        sources(
            Arc::new(FakeHistory::new(Vec::new())),
            Arc::new(FakeRounds::new(Vec::new())),
        ),
    );
    window.update(|window, cx| window.render_frame(cx));
    page.update(cx, |page, cx| page.refresh_now(cx));
    window.update(|window, cx| window.render_frame(cx));
    assert!(with_page(cx, &page, |page| page.follow()));

    page.update(cx, |page, cx| page.pause_follow(cx));
    assert!(
        !with_page(cx, &page, |page| page.follow()),
        "scrolling up must pause following the tail"
    );

    append(&log, "new-1\nnew-2\n");
    page.update(cx, |page, cx| page.refresh_now(cx));
    window.update(|window, cx| window.render_frame(cx));
    assert_eq!(with_page(cx, &page, |page| page.new_count()), 2);

    let (visible, label) = window.update(|window, _cx| {
        let follow = window.find("logs-live-follow");
        (
            follow.visible(),
            follow.label().unwrap_or_default().to_string(),
        )
    });
    assert!(visible);
    assert!(
        label.contains("有新日志"),
        "the floating button must name the new lines"
    );
    window.update(|window, cx| window.click("logs-live-follow-button", cx));
    assert!(with_page(cx, &page, |page| page.follow()));
    assert_eq!(with_page(cx, &page, |page| page.new_count()), 0);
}

#[gpui_kit::test]
fn history_filters_pages_and_retries_without_losing_rows(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = TempDir::new("logs-history");
    let services = services(&dir);
    let history = Arc::new(FakeHistory::new(vec![
        Ok(history_page(
            vec![
                history_line("1", "error", "upstream timeout one"),
                history_line("2", "info", "request ok"),
            ],
            json!("10"),
        )),
        Ok(history_page(
            vec![history_line("1", "error", "upstream timeout one")],
            json!("5"),
        )),
        Ok(history_page(
            vec![history_line("3", "warn", "slow response three")],
            Value::Null,
        )),
        Err("连接被拒绝".to_string()),
        Ok(history_page(
            vec![
                history_line("1", "error", "upstream timeout one"),
                history_line("2", "info", "request ok"),
            ],
            Value::Null,
        )),
    ]));
    let (mut window, page) = open_logs_window(
        cx,
        services,
        sources(history.clone(), Arc::new(FakeRounds::new(Vec::new()))),
    );
    window.update(|window, cx| window.render_frame(cx));
    window.update(|window, cx| window.click("logs-tab-history", cx));
    window.cx.run_until_parked();
    assert_eq!(with_page(cx, &page, |page| page.history_rows().len()), 2);
    window.update(|window, _cx| {
        assert!(window.find("logs-history-earlier").visible());
    });

    window.update(|window, cx| {
        window.click("logs-filter", cx);
        window.click("logs-history-level-error", cx);
        assert_eq!(window.find("logs-export").disabled(), Some(true));
    });
    window.cx.run_until_parked();
    assert_eq!(with_page(cx, &page, |page| page.history_rows().len()), 1);

    window.update(|window, cx| window.click("logs-history-earlier", cx));
    window.cx.run_until_parked();
    assert_eq!(
        with_page(cx, &page, |page| page.history_rows().len()),
        2,
        "an older page appends without duplicating rows"
    );

    window.update(|window, cx| {
        window.click("logs-history-refresh", cx);
        assert_eq!(
            window.find("logs-history-refresh").label(),
            Some("正在刷新历史日志")
        );
        assert_eq!(window.find("logs-export").disabled(), Some(true));
    });
    window.cx.run_until_parked();
    let view = with_page(cx, &page, |page| page.history_view().cloned()).expect("history view");
    assert!(view.status.contains("读取失败"), "{}", view.status);
    assert_eq!(
        with_page(cx, &page, |page| page.history_rows().len()),
        2,
        "a failed read keeps the previous rows"
    );

    window.update(|window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("logs-export").disabled(), Some(true));
        assert_eq!(
            window.find("logs-history-refresh").label(),
            Some("刷新历史日志")
        );
        window.click("logs-history-retry", cx);
    });
    window.cx.run_until_parked();
    assert_eq!(with_page(cx, &page, |page| page.history_rows().len()), 2);

    window.update(|window, cx| window.click("logs-history-keyword", cx));
    window.update(|window, cx| window.input("timeout", cx));
    assert_eq!(
        with_page(cx, &page, |page| page.history_rows().len()),
        1,
        "the keyword filters the page rows on the client"
    );

    let calls = history.calls();
    assert_eq!(calls.len(), 5);
    assert!(calls[0].cursor.is_none());
    assert_eq!(calls[1].levels.mask(), config::LogLevels::ERROR);
    assert_eq!(calls[2].cursor.as_deref(), Some("5"));
    assert!(calls[3].cursor.is_none());
}

#[gpui_kit::test]
fn login_rounds_load_empty_and_retry_with_reasons(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = TempDir::new("logs-rounds");
    let services = services(&dir);
    let rounds = Arc::new(FakeRounds::new(vec![
        Ok(rounds_payload(vec![
            round("run-1:1", 1),
            round("run-2:2", 2),
        ])),
        Ok(rounds_payload(Vec::new())),
        Ok(json!({
            "status": "unconfigured",
            "error": "login_history_unconfigured",
        })),
        Err("连接被拒绝".to_string()),
        Ok(rounds_payload(vec![round("run-1:1", 1)])),
    ]));
    let (mut window, page) = open_logs_window(
        cx,
        services,
        sources(Arc::new(FakeHistory::new(Vec::new())), rounds.clone()),
    );
    window.update(|window, cx| window.render_frame(cx));
    window.update(|window, cx| window.click("logs-tab-rounds", cx));
    window.cx.run_until_parked();
    assert_eq!(with_page(cx, &page, |page| page.rounds_rows().len()), 2);

    page.update(cx, |page, cx| {
        page.set_rounds_query(
            LoginRoundsQuery {
                round: "9".to_string(),
                q: String::new(),
            },
            cx,
        );
    });
    window.cx.run_until_parked();
    assert!(with_page(cx, &page, |page| page.rounds_rows().is_empty()));
    with_page(cx, &page, |page| match page.rounds_view() {
        Some(LoginRoundsView::Loaded(loaded)) => {
            assert_eq!(loaded.empty_text, "没有符合条件的登录轮次");
        }
        other => panic!("an empty page must stay loaded, got {other:?}"),
    });

    page.update(cx, |page, cx| {
        page.set_rounds_query(LoginRoundsQuery::default(), cx);
    });
    window.cx.run_until_parked();
    with_page(cx, &page, |page| match page.rounds_view() {
        Some(LoginRoundsView::Unavailable { reason }) => {
            assert!(reason.contains("未配置登录历史路径"), "{reason}");
        }
        other => panic!("an unconfigured history must stay unavailable, got {other:?}"),
    });

    page.update(cx, |page, cx| page.retry_rounds(cx));
    window.cx.run_until_parked();
    with_page(cx, &page, |page| match page.rounds_view() {
        Some(LoginRoundsView::Failed(reason)) => {
            assert!(reason.contains("连接被拒绝"), "{reason}");
        }
        other => panic!("a read error must stay failed, got {other:?}"),
    });

    window.update(|window, cx| window.click("logs-rounds-retry", cx));
    window.cx.run_until_parked();
    assert_eq!(with_page(cx, &page, |page| page.rounds_rows().len()), 1);
}

#[gpui_kit::test]
fn the_three_sub_tabs_switch_and_the_title_has_no_address_chip(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    cx.update(|cx| cx.set_reduce_motion(true));
    let dir = TempDir::new("logs-tabs");
    let services = services(&dir);
    let (mut window, page) = open_logs_window(
        cx,
        services,
        sources(
            Arc::new(FakeHistory::new(vec![Ok(history_page(
                Vec::new(),
                Value::Null,
            ))])),
            Arc::new(FakeRounds::new(vec![Ok(rounds_payload(Vec::new()))])),
        ),
    );
    window.update(|window, cx| window.render_frame(cx));
    assert_eq!(with_page(cx, &page, |page| page.tab()), LogsTab::Live);
    window.update(|window, _cx| {
        assert!(window.find("page-logs-live").visible());
        let center = window
            .find("logs-tab-live-control")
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
        assert!(
            window.try_find("logs-address").is_none(),
            "the run-log page must not show the overview address chip"
        );
    });

    window.update(|window, cx| window.click("logs-tab-history", cx));
    window.cx.run_until_parked();
    assert_eq!(with_page(cx, &page, |page| page.tab()), LogsTab::History);
    window.update(|window, _cx| {
        assert!(window.find("page-logs-history").visible());
        assert!(window.find("logs-history-keyword").visible());
    });

    window.update(|window, cx| window.click("logs-tab-rounds", cx));
    window.cx.run_until_parked();
    assert_eq!(
        with_page(cx, &page, |page| page.tab()),
        LogsTab::LoginRounds
    );
    window.update(|window, _cx| {
        assert!(window.find("page-logs-rounds").visible());
    });

    window.update(|window, cx| window.click("logs-tab-live", cx));
    assert_eq!(with_page(cx, &page, |page| page.tab()), LogsTab::Live);
    window.update(|window, _cx| {
        assert!(window.find("page-logs-live").visible());
    });
}

#[gpui_kit::test]
fn auto_refresh_off_stops_polling_and_re_enabling_resumes(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = TempDir::new("logs-refresh-off");
    let services = services(&dir);
    let log = services.paths.service_log.clone();
    fs::create_dir_all(log.parent().unwrap()).expect("log dir");
    fs::write(&log, "line-1\n").expect("seed log");
    let (mut window, page) = open_logs_window(
        cx,
        services.clone(),
        sources(
            Arc::new(FakeHistory::new(Vec::new())),
            Arc::new(FakeRounds::new(Vec::new())),
        ),
    );
    window.update(|window, cx| window.render_frame(cx));
    page.update(cx, |page, cx| page.start(cx));

    window.cx.executor().advance_clock(Duration::from_secs(5));
    window.cx.run_until_parked();
    assert_eq!(with_page(cx, &page, |page| page.live_rows().len()), 1);

    let mut config = services.config_snapshot();
    config.settings.auto_refresh = config::AutoRefresh::Off;
    services.store_config(&config);
    append(&log, "line-2\n");
    window.cx.executor().advance_clock(Duration::from_secs(5));
    window.cx.run_until_parked();
    assert_eq!(
        with_page(cx, &page, |page| page.live_rows().len()),
        1,
        "Off must not poll the live log"
    );

    config.settings.auto_refresh = config::AutoRefresh::Five;
    services.store_config(&config);
    window.cx.executor().advance_clock(Duration::from_secs(5));
    window.cx.run_until_parked();
    assert_eq!(
        with_page(cx, &page, |page| page.live_rows().len()),
        2,
        "re-enabling 5 seconds must resume polling"
    );
}

#[gpui_kit::test]
fn keyword_reaches_older_pages_without_manual_loading(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = TempDir::new("logs-search");
    let history = Arc::new(FakeHistory::new(vec![
        Ok(history_page(
            vec![history_line("1", "info", "recent")],
            json!("10"),
        )),
        Ok(history_page(
            vec![history_line("2", "warn", "middle")],
            json!("5"),
        )),
        Ok(history_page(
            vec![history_line("3", "error", "needle")],
            Value::Null,
        )),
    ]));
    let (mut window, page) = open_logs_window(
        cx,
        services(&dir),
        sources(history.clone(), Arc::new(FakeRounds::new(Vec::new()))),
    );
    window.update(|w, cx| {
        w.render_frame(cx);
        w.click("logs-tab-history", cx);
    });
    window.cx.run_until_parked();
    page.update(cx, |page, cx| page.set_history_keyword("needle".into(), cx));
    window.cx.run_until_parked();
    assert_eq!(history.calls().len(), 3);
    assert_eq!(with_page(cx, &page, |p| p.history_rows().len()), 1);
    page.update(cx, |page, cx| page.set_history_keyword(String::new(), cx));
    assert_eq!(with_page(cx, &page, |p| p.history_rows().len()), 3);
}

#[gpui_kit::test]
fn clearing_live_display_keeps_disk_and_only_shows_new_lines(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = TempDir::new("logs-clear");
    let svc = services(&dir);
    let log = svc.paths.service_log.clone();
    fs::create_dir_all(log.parent().unwrap()).unwrap();
    fs::write(&log, "before\n").unwrap();
    let (mut w, page) = open_logs_window(
        cx,
        svc,
        sources(
            Arc::new(FakeHistory::new(Vec::new())),
            Arc::new(FakeRounds::new(Vec::new())),
        ),
    );
    page.update(cx, |p, cx| p.refresh_now(cx));
    w.update(|w, cx| {
        w.render_frame(cx);
        w.click("logs-pause", cx);
        w.click("logs-clear", cx);
    });
    assert_eq!(fs::read_to_string(&log).unwrap(), "before\n");
    assert!(!with_page(cx, &page, |p| p.follow()));
    fs::write(&log, "before\nafter\n").unwrap();
    page.update(cx, |p, cx| p.refresh_now(cx));
    assert_eq!(with_page(cx, &page, |p| p.live_rows().len()), 1);
    assert_eq!(
        with_page(cx, &page, |p| p.live_rows()[0].entry.text.clone()),
        "after"
    );
}

#[gpui_kit::test]
fn filtering_resets_the_copy_selection(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = TempDir::new("live-selection");
    let svc = services(&dir);
    let log = svc.paths.service_log.clone();
    fs::create_dir_all(log.parent().unwrap()).unwrap();
    fs::write(&log, "before\nafter\n").unwrap();
    let (mut w, page) = open_logs_window(
        cx,
        svc,
        sources(
            Arc::new(FakeHistory::new(Vec::new())),
            Arc::new(FakeRounds::new(Vec::new())),
        ),
    );
    page.update(cx, |p, cx| p.refresh_now(cx));
    w.update(|w, cx| {
        w.render_frame(cx);
        assert!(w.try_find("logs-live-copy").is_none());
        w.click("logs-select-0", cx);
        w.click("logs-select-7", cx);
        assert_eq!(w.find("logs-live-copy").label(), Some("复制所选 (2)"));
        w.click("logs-live-keyword", cx);
        w.input("after", cx);
    });
    w.cx.run_until_parked();
    w.update(|w, cx| {
        w.render_frame(cx);
        assert_eq!(
            w.find("logs-live-status").label(),
            Some("匹配 1 / 2 条 · 跟随中")
        );
        assert!(w.try_find("logs-live-copy").is_none());
        w.click("logs-live-keyword-clear", cx);
    });
    w.cx.run_until_parked();
    w.update(|w, cx| {
        w.render_frame(cx);
        assert_eq!(w.find("logs-live-status").label(), Some("2 条 · 跟随中"));
    });
}

#[gpui_kit::test]
fn history_export_reads_unloaded_pages_and_does_not_overwrite(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = TempDir::new("logs-export");
    let svc = services(&dir);
    let out = dir.path().join("custom");
    let mut config = svc.config_snapshot();
    config.settings.export_dir = Some(out.clone());
    svc.store_config(&config);
    let history = Arc::new(FakeHistory::new(vec![
        Ok(history_page(
            vec![history_line("1", "info", "first")],
            json!("20"),
        )),
        Ok(history_page(
            vec![history_line("1", "info", "first")],
            json!("20"),
        )),
        Ok(history_page(
            vec![history_line("2", "error", "second")],
            Value::Null,
        )),
    ]));
    let (mut window, _) = open_logs_window(
        cx,
        svc,
        sources(history, Arc::new(FakeRounds::new(Vec::new()))),
    );
    window.update(|w, cx| {
        w.render_frame(cx);
        w.click("logs-tab-history", cx);
    });
    window.cx.run_until_parked();
    window.update(|w, cx| {
        w.render_frame(cx);
        w.click("logs-export", cx);
    });
    window.cx.run_until_parked();
    let text = fs::read_to_string(out.join("logs.txt")).unwrap();
    assert!(text.contains("first") && text.contains("second"), "{text}");
}

#[test]
fn exports_preserve_existing_files_and_exclude_sensitive_fields() {
    let dir = TempDir::new("export-collision");
    let original = dir.path().join("logs.txt");
    fs::write(&original, "existing").unwrap();
    let output = um_desktop::usage::write_export(&original, b"new").unwrap();
    assert_ne!(output, original);
    assert_eq!(fs::read_to_string(original).unwrap(), "existing");
    assert_eq!(fs::read_to_string(output).unwrap(), "new");
    for key in [
        "account",
        "email",
        "password",
        "authorization",
        "api_key",
        "token",
        "messages",
        "content",
        "body",
        "arguments",
        "cookie",
    ] {
        let line = format!(r#"{{"{key}":"private-fixture"}}"#);
        assert!(
            !um_desktop::logs::diagnostic_text(&line).contains("private-fixture"),
            "{key}"
        );
    }
}

#[gpui_kit::test]
fn live_toolbar_combines_counts_and_only_shows_relevant_actions(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = TempDir::new("logs-live-counts");
    let svc = services(&dir);
    let log = svc.paths.service_log.clone();
    fs::create_dir_all(log.parent().unwrap()).unwrap();
    let rows = (0..120)
        .map(|index| format!("{} {index}\n", if index < 4 { "needle" } else { "other" }))
        .collect::<String>();
    fs::write(&log, rows).unwrap();
    let (mut window, page) = open_logs_window(
        cx,
        svc,
        sources(
            Arc::new(FakeHistory::new(Vec::new())),
            Arc::new(FakeRounds::new(Vec::new())),
        ),
    );
    page.update(cx, |p, cx| p.refresh_now(cx));
    window.update(|w, cx| {
        w.render_frame(cx);
        assert_eq!(w.find("logs-live-status").label(), Some("120 条 · 跟随中"));
        assert!(w.try_find("logs-match-count").is_none());
        assert!(w.try_find("logs-live-copy").is_none());
        assert!(w.try_find("logs-live-source-menu").is_none());
        assert_eq!(
            w.find("logs-export").label(),
            Some("导出实时列表的全部匹配日志为 TXT")
        );
        w.click("logs-live-keyword", cx);
        w.input("needle", cx);
    });
    window.cx.run_until_parked();
    window.update(|w, cx| {
        w.render_frame(cx);
        assert_eq!(
            w.find("logs-live-status").label(),
            Some("匹配 4 / 120 条 · 跟随中")
        );
        assert_eq!(w.find("logs-filter").label(), Some("筛选日志，已应用 1 项"));
        assert_eq!(w.find("logs-pause").label(), Some("暂停跟随"));
        w.click("logs-pause", cx);
        assert_eq!(w.find("logs-pause").label(), Some("恢复跟随"));
        assert_eq!(
            w.find("logs-live-status").label(),
            Some("匹配 4 / 120 条 · 已暂停跟随")
        );
        w.click("logs-filter", cx);
        w.click("logs-live-level-menu", cx);
        w.click("logs-live-level-error", cx);
        assert_eq!(
            w.find("logs-live-status").label(),
            Some("匹配 0 / 120 条 · 已暂停跟随")
        );
        assert_eq!(w.find("logs-filter").label(), Some("筛选日志，已应用 2 项"));
        w.click("logs-filter", cx);
        assert!(w.try_find("logs-live-source-menu").is_none());
        w.click("logs-live-remove-level", cx);
        assert_eq!(
            w.find("logs-live-status").label(),
            Some("匹配 4 / 120 条 · 已暂停跟随")
        );
        w.click("logs-clear-filters", cx);
    });
    window.cx.run_until_parked();
    window.update(|w, cx| {
        w.render_frame(cx);
        assert_eq!(
            w.find("logs-live-status").label(),
            Some("120 条 · 已暂停跟随")
        );
        assert!(w.try_find("logs-clear-filters").is_none());
        w.click("logs-pause", cx);
        assert_eq!(w.find("logs-live-status").label(), Some("120 条 · 跟随中"));
        assert_eq!(w.find("logs-clear").label(), Some("清空显示"));
    });
}

#[gpui_kit::test]
fn failed_filter_before_the_reader_starts_rejects_a_late_page(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = TempDir::new("logs-history-superseded");
    let svc = services(&dir);
    let simulated_control_file = svc.paths.control_token.clone();
    let history = Arc::new(FakeHistory::new(vec![
        Ok(history_page(
            vec![history_line("1", "info", "prior")],
            Value::Null,
        )),
        Ok(history_page(
            vec![history_line("2", "error", "new")],
            Value::Null,
        )),
    ]));
    let (mut window, page) = open_logs_window(
        cx,
        svc,
        sources(history.clone(), Arc::new(FakeRounds::new(Vec::new()))),
    );
    window.update(|w, cx| {
        w.render_frame(cx);
        w.click("logs-tab-history", cx);
        fs::remove_file(&simulated_control_file).unwrap();
        w.click("logs-filter", cx);
        w.click("logs-history-level-error", cx);
    });
    window.cx.run_until_parked();
    window.update(|w, cx| {
        w.render_frame(cx);
        assert!(page.read(cx).history_rows().is_empty());
        assert!(w.try_find("logs-history-retry").is_some());
        assert_eq!(w.find("logs-export").disabled(), Some(true));
        fs::write(&simulated_control_file, format!("{}\n", "a".repeat(64))).unwrap();
        w.click("logs-history-retry", cx);
    });
    window.cx.run_until_parked();
    window.update(|w, cx| {
        w.render_frame(cx);
        let rows = page.read(cx).history_rows();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].text, "new");
        assert_eq!(w.find("logs-filter").label(), Some("筛选日志，已应用 1 项"));
        assert_ne!(w.find("logs-export").disabled(), Some(true));
    });
}

#[gpui_kit::test]
fn paused_filtered_tail_only_counts_new_matching_lines(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = TempDir::new("logs-filtered-paused");
    let svc = services(&dir);
    let log = svc.paths.service_log.clone();
    fs::create_dir_all(log.parent().unwrap()).unwrap();
    fs::write(&log, "target\n").unwrap();
    let (mut window, page) = open_logs_window(
        cx,
        svc,
        sources(
            Arc::new(FakeHistory::new(vec![])),
            Arc::new(FakeRounds::new(vec![])),
        ),
    );
    page.update(cx, |p, cx| p.refresh_now(cx));
    window.update(|w, cx| {
        w.render_frame(cx);
        w.click("logs-live-keyword", cx);
        w.input("target", cx);
    });
    window.cx.run_until_parked();
    window.update(|w, cx| w.click("logs-pause", cx));
    append(&log, "another\ntarget two\n");
    page.update(cx, |p, cx| p.refresh_now(cx));
    window.update(|w, cx| {
        w.render_frame(cx);
        assert_eq!(
            w.find("logs-live-status").label(),
            Some("匹配 2 / 3 条 · 已暂停跟随")
        );
        assert_eq!(page.read(cx).new_count(), 1);
    });
}

#[gpui_kit::test]
fn live_source_picker_sanitizes_display_and_preserves_raw_source_filters(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = TempDir::new("logs-live-source-sanitized");
    let svc = services(&dir);
    let log = svc.paths.service_log.clone();
    let noon = chrono::DateTime::parse_from_rfc3339("2026-12-10T12:00:00+08:00")
        .unwrap()
        .with_timezone(&chrono::Local);
    fs::create_dir_all(log.parent().unwrap()).unwrap();
    let first = r#"{"time":"2026-12-10T12:00:00+08:00","source":"api_key\u003dfixture-live-one","text":"first"}"#.to_string() + "\n";
    let second = r#"{"time":"2026-12-10T12:00:00+08:00","source":"api_key\u003dfixture-live-two","text":"second"}"#.to_string() + "\n";
    let third = r#"{"time":"2026-12-10T12:00:00+08:00","source":"chat2api","text":"third"}"#
        .to_string()
        + "\n";
    fs::write(&log, format!("{first}{second}{third}")).unwrap();
    let (mut window, page) = open_logs_window(
        cx,
        svc,
        sources(
            Arc::new(FakeHistory::new(Vec::new())),
            Arc::new(FakeRounds::new(Vec::new())),
        ),
    );
    page.update(cx, |page, cx| page.refresh_at(noon, cx));
    let second_offset = first.len();
    let third_offset = first.len() + second.len();

    window.update(|window, cx| {
        window.render_frame(cx);
        window.click("logs-filter", cx);
        window.render_frame(cx);
        window.click("logs-live-source-menu", cx);
        window.render_frame(cx);
        let first_option = window.find("logs-live-source-0");
        let second_option = window.find("logs-live-source-1");
        let normal_option = window.find("logs-live-source-2");
        assert_eq!(first_option.label(), Some("1 · api_key=[redacted]"));
        assert_eq!(first_option.description(), Some("1 · api_key=[redacted]"));
        assert_eq!(second_option.label(), Some("2 · api_key=[redacted]"));
        assert_eq!(second_option.description(), Some("2 · api_key=[redacted]"));
        assert_eq!(normal_option.label(), Some("chat2api"));
        assert_eq!(normal_option.description(), Some("chat2api"));
        window.click("logs-live-source-1", cx);
        window.render_frame(cx);
        assert_eq!(
            window.find("logs-live-source-menu").label(),
            Some("来源，2 · api_key=[redacted]")
        );
    });

    assert_eq!(
        with_page(cx, &page, |page| page.live_status()),
        "匹配 1 / 3 条 · 跟随中"
    );
    assert!(window.update(|window, _| window.try_find("logs-live-row-0").is_none()));
    assert!(window.update(|window, _| {
        window
            .try_find(format!("logs-live-row-{second_offset}"))
            .is_some()
    }));
    assert!(window.update(|window, _| {
        window
            .try_find(format!("logs-live-row-{third_offset}"))
            .is_none()
    }));

    window.update(|window, cx| {
        window.click("logs-filter", cx);
        window.render_frame(cx);
        let chip = window.find("logs-live-remove-source");
        assert_eq!(chip.label(), Some("移除筛选 2 · api_key=[redacted]"));
        assert_eq!(chip.description(), Some("移除筛选 2 · api_key=[redacted]"));
    });
    assert_accessible_ui_does_not_contain(
        &mut window,
        &["api_key=fixture-live-one", "api_key=fixture-live-two"],
    );
}

#[gpui_kit::test]
fn history_source_picker_sanitizes_display_and_preserves_raw_source_queries(
    cx: &mut TestAppContext,
) {
    cx.update(gpui_kit::init);
    let dir = TempDir::new("logs-history-source-sanitized");
    let svc = services(&dir);
    let payload = || {
        json!({
            "status": "ok",
            "lines": [history_line("1", "info", "first")],
            "sources": [
                "chat2api",
                "api_key=fixture-history-one",
                "api_key=fixture-history-two",
            ],
            "earlier": null,
        })
    };
    let history = Arc::new(FakeHistory::new(vec![
        Ok(payload()),
        Ok(payload()),
        Ok(payload()),
    ]));
    let (mut window, page) = open_logs_window(
        cx,
        svc,
        sources(history.clone(), Arc::new(FakeRounds::new(Vec::new()))),
    );
    window.update(|window, cx| {
        window.render_frame(cx);
        window.click("logs-tab-history", cx);
    });
    window.cx.run_until_parked();
    assert_eq!(
        with_page(cx, &page, |page| {
            page.history_view().expect("history").sources.clone()
        }),
        vec![
            "chat2api",
            "api_key=fixture-history-one",
            "api_key=fixture-history-two",
        ]
    );
    page.update(cx, |page, cx| {
        page.set_history_keyword("fixture-history-keyword".into(), cx)
    });

    window.update(|window, cx| {
        window.render_frame(cx);
        window.click("logs-filter", cx);
        window.render_frame(cx);
        window.click("logs-history-source-menu", cx);
        window.render_frame(cx);
        let first_option = window.find("logs-history-source-0");
        let second_option = window.find("logs-history-source-1");
        let normal_option = window.find("logs-history-source-2");
        assert_eq!(first_option.label(), Some("1 · api_key=[redacted]"));
        assert_eq!(first_option.description(), Some("1 · api_key=[redacted]"));
        assert_eq!(second_option.label(), Some("2 · api_key=[redacted]"));
        assert_eq!(second_option.description(), Some("2 · api_key=[redacted]"));
        assert_eq!(normal_option.label(), Some("chat2api"));
        assert_eq!(normal_option.description(), Some("chat2api"));
        window.click("logs-history-source-1", cx);
    });
    window.cx.run_until_parked();
    let calls = history.calls();
    assert_eq!(calls.len(), 2);
    assert_eq!(calls[1].source, "api_key=fixture-history-two");
    assert_eq!(calls[1].keyword, "fixture-history-keyword");

    window.update(|window, cx| {
        window.render_frame(cx);
        assert_eq!(
            window.find("logs-history-source-menu").label(),
            Some("来源，2 · api_key=[redacted]")
        );
        window.click("logs-history-source-menu", cx);
        window.render_frame(cx);
        assert_eq!(
            window.find("logs-history-source-0").label(),
            Some("1 · api_key=[redacted]")
        );
        assert_eq!(
            window.find("logs-history-source-1").label(),
            Some("2 · api_key=[redacted]")
        );
        window.click("logs-history-source-menu", cx);
        window.render_frame(cx);
        window.click("logs-filter", cx);
        window.render_frame(cx);
        let chip = window.find("logs-history-remove-source");
        assert_eq!(chip.label(), Some("移除筛选 2 · api_key=[redacted]"));
        assert_eq!(chip.description(), Some("移除筛选 2 · api_key=[redacted]"));
    });
    assert_accessible_ui_does_not_contain(
        &mut window,
        &["api_key=fixture-history-one", "api_key=fixture-history-two"],
    );
    assert_eq!(
        with_page(cx, &page, |page| {
            page.history_view().expect("history").sources.clone()
        }),
        vec![
            "chat2api",
            "api_key=fixture-history-one",
            "api_key=fixture-history-two",
        ]
    );

    window.update(|window, cx| {
        window.click("logs-filter", cx);
        window.render_frame(cx);
        window.click("logs-history-source-menu", cx);
        window.render_frame(cx);
        assert_eq!(
            window.find("logs-history-source-2").label(),
            Some("chat2api")
        );
        window.click("logs-history-source-2", cx);
    });
    window.cx.run_until_parked();
    let calls = history.calls();
    assert_eq!(calls.len(), 3);
    assert_eq!(calls[2].source, "chat2api");
    assert_eq!(calls[2].keyword, "fixture-history-keyword");
    window.update(|window, cx| {
        window.render_frame(cx);
        assert_eq!(
            window.find("logs-history-source-menu").label(),
            Some("来源，chat2api")
        );
    });
}

#[gpui_kit::test]
fn live_source_filter_keeps_raw_keys_after_trim_and_refresh(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = TempDir::new("logs-live-source-trim-refresh");
    let svc = services(&dir);
    let log = svc.paths.service_log.clone();
    let noon = chrono::DateTime::parse_from_rfc3339("2026-12-10T12:00:00+08:00")
        .unwrap()
        .with_timezone(&chrono::Local);
    fs::create_dir_all(log.parent().unwrap()).unwrap();
    let first = r#"{"time":"2026-12-10T12:00:00+08:00","source":"api_key\u003dfixture-trim-one","text":"first"}"#.to_string() + "\n";
    let second = r#"{"time":"2026-12-10T12:00:00+08:00","source":"api_key\u003dfixture-trim-two","text":"second"}"#.to_string() + "\n";
    let normal = r#"{"time":"2026-12-10T12:00:00+08:00","source":"chat2api","text":"third"}"#
        .to_string()
        + "\n";
    let mut seed = format!("{first}{second}{normal}");
    for index in 0..397 {
        seed.push_str(&format!(
            "{{\"time\":\"2026-12-10T12:00:00+08:00\",\"source\":\"filler\",\"text\":\"f-{index}\"}}\n"
        ));
    }
    fs::write(&log, &seed).unwrap();
    let (mut window, page) = open_logs_window(
        cx,
        svc,
        sources(
            Arc::new(FakeHistory::new(Vec::new())),
            Arc::new(FakeRounds::new(Vec::new())),
        ),
    );
    page.update(cx, |page, cx| page.refresh_at(noon, cx));

    window.update(|window, cx| {
        window.render_frame(cx);
        window.click("logs-filter", cx);
        window.render_frame(cx);
        window.click("logs-live-source-menu", cx);
        window.render_frame(cx);
        assert_eq!(
            window.find("logs-live-source-0").label(),
            Some("1 · api_key=[redacted]")
        );
        assert_eq!(
            window.find("logs-live-source-1").label(),
            Some("2 · api_key=[redacted]")
        );
        window.click("logs-live-source-1", cx);
        window.render_frame(cx);
        assert_eq!(
            window.find("logs-live-source-menu").label(),
            Some("来源，2 · api_key=[redacted]")
        );
    });
    assert_eq!(
        with_page(cx, &page, |page| page.live_status()),
        "匹配 1 / 400 条 · 跟随中"
    );

    let mut trimmings = String::new();
    for index in 0..400 {
        trimmings.push_str(&format!(
            "{{\"time\":\"2026-12-10T12:00:00+08:00\",\"source\":\"filler-new\",\"text\":\"n-{index}\"}}\n"
        ));
    }
    append(&log, &trimmings);
    page.update(cx, |page, cx| page.refresh_at(noon, cx));
    assert_eq!(
        with_page(cx, &page, |page| page.live_status()),
        "匹配 0 / 400 条 · 跟随中"
    );

    window.update(|window, cx| {
        window.render_frame(cx);
        window.click("logs-live-source-menu", cx);
        window.render_frame(cx);
        assert_eq!(
            window.find("logs-live-source-0").label(),
            Some("api_key=[redacted]")
        );
        assert_eq!(
            window.find("logs-live-source-1").label(),
            Some("filler-new")
        );
        window.click("logs-live-source-0", cx);
        window.render_frame(cx);
    });

    let refreshed_first =
        r#"{"time":"2026-12-10T12:00:00+08:00","source":"api_key\u003dfixture-trim-one","text":"first-refreshed"}"#.to_string() + "\n";
    let refreshed_second = r#"{"time":"2026-12-10T12:00:00+08:00","source":"api_key\u003dfixture-trim-two","text":"second-refreshed"}"#
        .to_string() + "\n";
    let refreshed_new = r#"{"time":"2026-12-10T12:00:00+08:00","source":"new-source","text":"new"}"#
        .to_string() + "\n";
    let first_refreshed_offset = seed.len() + trimmings.len();
    let second_refreshed_offset = first_refreshed_offset + refreshed_first.len();
    let new_source_offset = second_refreshed_offset + refreshed_second.len();
    append(
        &log,
        &format!("{refreshed_first}{refreshed_second}{refreshed_new}"),
    );
    page.update(cx, |page, cx| page.refresh_at(noon, cx));
    assert_eq!(
        with_page(cx, &page, |page| page.live_status()),
        "匹配 1 / 400 条 · 跟随中"
    );
    window.update(|window, cx| {
        window.render_frame(cx);
        assert!(window
            .try_find(format!("logs-live-row-{second_refreshed_offset}"))
            .is_some());
        assert!(window
            .try_find(format!("logs-live-row-{first_refreshed_offset}"))
            .is_none());
        window.click("logs-live-source-menu", cx);
        window.render_frame(cx);
        assert_eq!(
            window.find("logs-live-source-0").label(),
            Some("1 · api_key=[redacted]")
        );
        assert_eq!(
            window.find("logs-live-source-1").label(),
            Some("2 · api_key=[redacted]")
        );
        assert_eq!(
            window.find("logs-live-source-2").label(),
            Some("filler-new")
        );
        assert_eq!(
            window.find("logs-live-source-3").label(),
            Some("new-source")
        );
        window.click("logs-live-source-0", cx);
        window.render_frame(cx);
        assert_eq!(
            window.find("logs-live-source-menu").label(),
            Some("来源，1 · api_key=[redacted]")
        );
        assert!(window
            .try_find(format!("logs-live-row-{first_refreshed_offset}"))
            .is_some());
        assert!(window
            .try_find(format!("logs-live-row-{second_refreshed_offset}"))
            .is_none());
        window.click("logs-live-source-menu", cx);
        window.render_frame(cx);
        window.click("logs-live-source-3", cx);
        window.render_frame(cx);
        assert!(window
            .try_find(format!("logs-live-row-{new_source_offset}"))
            .is_some());
    });
    assert_eq!(
        with_page(cx, &page, |page| page.live_status()),
        "匹配 1 / 400 条 · 跟随中"
    );
    let debug = with_page(cx, &page, |page| format!("{:?}", page.live_rows()));
    for marker in ["fixture-trim-one", "fixture-trim-two", "fixture-trim"] {
        assert!(!debug.contains(marker), "Debug 泄漏 {marker}: {debug}");
    }
    assert_accessible_ui_does_not_contain(
        &mut window,
        &["fixture-trim-one", "fixture-trim-two", "fixture-trim"],
    );
}
