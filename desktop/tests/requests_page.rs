//! Window-level tests for the request diagnostics page (#171).
//!
//! The page owns the `RequestNav` state machine; these tests drive it through
//! the same public seam the window uses: `new_with_sources` plus `refresh_now`
//! over a temp ledger, and then assert what the rendered page shows.

mod common;

#[path = "common/desktop_identity.rs"]
mod desktop_identity;

use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use chrono::{FixedOffset, TimeZone};
use common::TempDir;
use gpui_kit::base::Root;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{
    point, px, size, AnyWindowHandle, AppContext as _, Bounds, Context, Entity, InputEvent as _,
    Pixels, Point, ScrollDelta, ScrollEvent, TestAppContext, VisualTestContext, Window,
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

fn notice_span(
    window: &mut Window,
    bounds: Bounds<Pixels>,
    text: &str,
    start: usize,
    end: usize,
) -> (Point<Pixels>, Point<Pixels>, usize) {
    let mut style = window.text_style();
    style.font_size = gpui_kit::rems(0.75).into();
    let font_size = style.font_size.to_pixels(window.rem_size());
    let runs = vec![style.to_run(text.len())];
    let wrapped = window
        .text_system()
        .shape_text(
            text.to_owned().into(),
            font_size,
            &runs,
            Some(bounds.size.width),
            None,
        )
        .expect("shape export notice");
    let rows = wrapped[0].wrap_boundaries().len() + 1;
    let line_height = bounds.size.height / rows as f32;
    let start = wrapped[0]
        .position_for_index(start, line_height)
        .expect("notice start");
    let end = wrapped[0]
        .position_for_index(end, line_height)
        .expect("notice end");
    (
        point(
            bounds.left() + start.x + px(0.5),
            bounds.top() + start.y + line_height / 2.,
        ),
        point(
            bounds.left() + end.x - px(0.5),
            bounds.top() + end.y + line_height / 2.,
        ),
        rows,
    )
}

fn scroll_at(window: &mut VisualTestContext, position: Point<Pixels>, delta: ScrollDelta) {
    window.update(|window, cx| {
        window.dispatch_event(
            ScrollEvent {
                position,
                delta,
                ..Default::default()
            }
            .to_platform_input(),
            cx,
        );
        window.render_frame(cx);
    });
}

fn write_many_requests(ledger: &Path, count: usize) {
    let now = noon_ms();
    let rows = (0..count)
        .map(|index| {
            ledger_row(
                &beijing(now, index as i64 + 1),
                "fixture-model",
                "ok",
                &format!("{:032x}", index + 1),
            )
        })
        .collect::<Vec<_>>();
    write_rows(ledger, &rows);
}

fn table_top(window: &mut VisualTestContext) -> Pixels {
    window.update(|window, _| window.find("requests-table").bounds().top())
}

fn table_body_center(window: &mut VisualTestContext) -> Point<Pixels> {
    let bounds = window.update(|window, _| window.find("requests-table").bounds());
    point(bounds.center().x, bounds.top() + px(160.))
}

fn row_offset_in_table(window: &mut VisualTestContext, row: usize) -> Pixels {
    window.update(|window, _| window.find(format!("requests-row-{row}")).bounds().top())
        - table_top(window)
}

fn cell_left_in_table(window: &mut VisualTestContext, row: usize, col: usize) -> Pixels {
    window.update(|window, _| {
        window
            .find(format!("requests-cell-{row}-{col}"))
            .bounds()
            .left()
    }) - window.update(|window, _| window.find("requests-table").bounds().left())
}

fn open_table_page(
    cx: &mut TestAppContext,
    dir: &TempDir,
    height: f32,
    rows: usize,
) -> (VisualTestContext, Entity<RequestsPage>) {
    let services = services(dir);
    let data = sources(dir);
    write_many_requests(&data.ledger, rows);
    let (mut window, page, handle) = open_page(cx, services, data);
    window
        .cx
        .simulate_window_resize(handle, size(px(1060.), px(height)));
    refresh(&mut window, &page);
    render(&mut window);
    (window, page)
}

#[gpui_kit::test]
fn request_table_hands_vertical_wheel_to_the_page_at_its_bottom_edge(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = TempDir::new("requests-table-wheel-bottom");
    let (mut window, _page) = open_table_page(cx, &dir, 900., 60);

    let initial_top = table_top(&mut window);
    let center = table_body_center(&mut window);
    scroll_at(
        &mut window,
        center,
        ScrollDelta::Pixels(point(px(0.), px(-120.))),
    );
    scroll_at(
        &mut window,
        center,
        ScrollDelta::Pixels(point(px(0.), px(-5000.))),
    );
    assert_eq!(
        table_top(&mut window),
        initial_top,
        "内层滚动到边界前不应带动外层"
    );
    assert!(
        window.update(|window, _| window.find("requests-row-55").visible()),
        "超大步后内层应到达底部"
    );

    let row_before = row_offset_in_table(&mut window, 55);
    let center = table_body_center(&mut window);
    scroll_at(
        &mut window,
        center,
        ScrollDelta::Pixels(point(px(0.), px(-60.))),
    );
    let after_top = table_top(&mut window);
    assert_eq!(
        after_top,
        initial_top - px(60.),
        "内层已到底时，竖向滚轮应转给外层页面"
    );
    assert_eq!(
        row_offset_in_table(&mut window, 55),
        row_before,
        "同一事件不应同时滚动内层与外层"
    );
}

#[gpui_kit::test]
fn request_table_hands_vertical_wheel_to_the_page_at_its_top_edge(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = TempDir::new("requests-table-wheel-top");
    let (mut window, _page) = open_table_page(cx, &dir, 900., 60);

    let initial_top = table_top(&mut window);
    let center = table_body_center(&mut window);
    scroll_at(
        &mut window,
        center,
        ScrollDelta::Pixels(point(px(0.), px(-5000.))),
    );
    scroll_at(
        &mut window,
        center,
        ScrollDelta::Pixels(point(px(0.), px(-60.))),
    );
    assert_eq!(table_top(&mut window), initial_top - px(60.));

    let center = table_body_center(&mut window);
    scroll_at(
        &mut window,
        center,
        ScrollDelta::Pixels(point(px(0.), px(5000.))),
    );
    assert_eq!(
        table_top(&mut window),
        initial_top - px(60.),
        "内层还能向上滚动时不应带动外层"
    );
    assert!(window.update(|window, _| window.find("requests-row-0").visible()));
    let row_before = row_offset_in_table(&mut window, 0);

    let line_height = window.update(|window, _| window.line_height());
    let lines = (px(60.) / line_height).ceil();
    let center = table_body_center(&mut window);
    scroll_at(&mut window, center, ScrollDelta::Lines(point(0., lines)));
    assert_eq!(
        table_top(&mut window),
        initial_top,
        "内层已在顶部时，竖向滚轮应转给外层页面"
    );
    assert_eq!(
        row_offset_in_table(&mut window, 0),
        row_before,
        "同一事件不应同时滚动内层与外层"
    );

    let center = table_body_center(&mut window);
    scroll_at(&mut window, center, ScrollDelta::Lines(point(0., lines)));
    assert_eq!(
        table_top(&mut window),
        initial_top,
        "外层已在顶部时不得过界"
    );
    assert_eq!(row_offset_in_table(&mut window, 0), row_before);
}

#[gpui_kit::test]
fn request_table_keeps_a_large_wheel_step_inside_until_it_reaches_the_edge(
    cx: &mut TestAppContext,
) {
    cx.update(gpui_kit::init);
    let dir = TempDir::new("requests-table-wheel-large");
    let (mut window, _page) = open_table_page(cx, &dir, 900., 60);

    let initial_top = table_top(&mut window);
    let summary = window.update(|window, _| window.find("requests-summary").bounds().center());
    scroll_at(
        &mut window,
        summary,
        ScrollDelta::Pixels(point(px(0.), px(-60.))),
    );
    let outer_top = table_top(&mut window);
    assert_eq!(outer_top, initial_top - px(60.));

    let center = table_body_center(&mut window);
    scroll_at(
        &mut window,
        center,
        ScrollDelta::Pixels(point(px(0.), px(-5000.))),
    );
    assert_eq!(
        table_top(&mut window),
        outer_top,
        "大步到达内层边界时只让内层滚"
    );
    assert!(window.update(|window, _| window.find("requests-row-55").visible()));

    let center = table_body_center(&mut window);
    scroll_at(
        &mut window,
        center,
        ScrollDelta::Pixels(point(px(0.), px(5000.))),
    );
    assert_eq!(
        table_top(&mut window),
        outer_top,
        "大步回到内层顶部时只让内层滚"
    );
    assert!(window.update(|window, _| window.find("requests-row-0").visible()));
}

#[gpui_kit::test]
fn request_table_keeps_horizontal_and_zero_vertical_wheel_out_of_the_page(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = TempDir::new("requests-table-wheel-horizontal");
    let (mut window, _page) = open_table_page(cx, &dir, 900., 60);

    let table_bounds = window.update(|window, _| window.find("requests-table").bounds());
    let header = point(table_bounds.center().x, table_bounds.top() + px(16.));
    scroll_at(
        &mut window,
        header,
        ScrollDelta::Pixels(point(px(0.), px(-60.))),
    );
    let center = table_body_center(&mut window);
    scroll_at(
        &mut window,
        center,
        ScrollDelta::Pixels(point(px(0.), px(-5000.))),
    );
    let outer_top = table_top(&mut window);
    let row_offset = row_offset_in_table(&mut window, 55);
    let cell_left = cell_left_in_table(&mut window, 55, 7);

    let center = table_body_center(&mut window);
    scroll_at(
        &mut window,
        center,
        ScrollDelta::Pixels(point(px(-40.), px(-10.))),
    );
    assert_eq!(
        table_top(&mut window),
        outer_top,
        "横向为主的滚轮不得转给外层"
    );
    assert_eq!(
        row_offset_in_table(&mut window, 55),
        row_offset,
        "横向为主的滚轮不得改动内层纵向偏移"
    );
    assert_eq!(
        cell_left_in_table(&mut window, 55, 7),
        cell_left - px(40.),
        "横向滚动偏移不得丢失"
    );

    let center = table_body_center(&mut window);
    scroll_at(
        &mut window,
        center,
        ScrollDelta::Pixels(point(px(-20.), px(0.))),
    );
    assert_eq!(table_top(&mut window), outer_top, "无竖量时不得转给外层");
    assert_eq!(row_offset_in_table(&mut window, 55), row_offset);
    assert_eq!(
        cell_left_in_table(&mut window, 55, 7),
        cell_left - px(60.),
        "纯水平滚动偏移不得丢失"
    );

    let center = table_body_center(&mut window);
    scroll_at(
        &mut window,
        center,
        ScrollDelta::Pixels(point(px(0.), px(0.))),
    );
    assert_eq!(table_top(&mut window), outer_top);
    assert_eq!(row_offset_in_table(&mut window, 55), row_offset);
    assert_eq!(cell_left_in_table(&mut window, 55, 7), cell_left - px(60.));
}

#[gpui_kit::test]
fn request_table_does_not_hand_off_when_the_page_cannot_move(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = TempDir::new("requests-table-wheel-immobile");
    let (mut window, _page) = open_table_page(cx, &dir, 900., 60);

    let initial_top = table_top(&mut window);
    let center = table_body_center(&mut window);
    scroll_at(
        &mut window,
        center,
        ScrollDelta::Pixels(point(px(0.), px(60.))),
    );
    assert_eq!(
        table_top(&mut window),
        initial_top,
        "内层和外层都在顶部时不得过界"
    );
    assert_eq!(row_offset_in_table(&mut window, 0), px(32.));

    let center = table_body_center(&mut window);
    scroll_at(
        &mut window,
        center,
        ScrollDelta::Pixels(point(px(0.), px(-5000.))),
    );
    let table_bounds = window.update(|window, _| window.find("requests-table").bounds());
    let header = point(table_bounds.center().x, table_bounds.top() + px(16.));
    scroll_at(
        &mut window,
        header,
        ScrollDelta::Pixels(point(px(0.), px(-5000.))),
    );
    let outer_top = table_top(&mut window);
    let row_offset = row_offset_in_table(&mut window, 55);

    let center = table_body_center(&mut window);
    scroll_at(
        &mut window,
        center,
        ScrollDelta::Pixels(point(px(0.), px(-60.))),
    );
    assert_eq!(table_top(&mut window), outer_top, "外层已到底时不得过界");
    assert_eq!(
        row_offset_in_table(&mut window, 55),
        row_offset,
        "外层已到底时内层不得被带动"
    );
}

#[gpui_kit::test]
fn request_table_does_not_hijack_wheel_over_the_header_or_outside_it(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = TempDir::new("requests-table-wheel-outside");
    let (mut window, _page) = open_table_page(cx, &dir, 900., 60);

    let center = table_body_center(&mut window);
    scroll_at(
        &mut window,
        center,
        ScrollDelta::Pixels(point(px(0.), px(-5000.))),
    );
    let initial_top = table_top(&mut window);
    let row_offset = row_offset_in_table(&mut window, 55);

    let table_bounds = window.update(|window, _| window.find("requests-table").bounds());
    let header = point(table_bounds.center().x, table_bounds.top() + px(16.));
    scroll_at(
        &mut window,
        header,
        ScrollDelta::Pixels(point(px(0.), px(-40.))),
    );
    assert_eq!(
        table_top(&mut window),
        initial_top - px(40.),
        "表头不在可滚动主体内，应由外层正常滚动"
    );
    assert_eq!(row_offset_in_table(&mut window, 55), row_offset);

    let summary = window.update(|window, _| window.find("requests-summary").bounds().center());
    scroll_at(
        &mut window,
        summary,
        ScrollDelta::Pixels(point(px(0.), px(-40.))),
    );
    assert_eq!(
        table_top(&mut window),
        initial_top - px(80.),
        "表格外部区域应由外层正常滚动"
    );
    assert_eq!(row_offset_in_table(&mut window, 55), row_offset);
}

#[gpui_kit::test]
fn request_table_does_not_hijack_wheel_under_the_detail_drawer(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = TempDir::new("requests-table-wheel-drawer");
    let (mut window, _page) = open_table_page(cx, &dir, 900., 60);

    let table_bounds = window.update(|window, _| window.find("requests-table").bounds());
    let header = point(table_bounds.center().x, table_bounds.top() + px(16.));
    scroll_at(
        &mut window,
        header,
        ScrollDelta::Pixels(point(px(0.), px(-40.))),
    );
    let center = table_body_center(&mut window);
    scroll_at(
        &mut window,
        center,
        ScrollDelta::Pixels(point(px(0.), px(-5000.))),
    );
    click(&mut window, "requests-row-55");
    render(&mut window);
    assert!(window.update(|window, _| window.find("requests-drawer").visible()));

    let drawer_id = window.update(|window, _| {
        window
            .find("requests-drawer-request-id")
            .bounds()
            .center()
            .x
    });
    let drawer_bounds = window.update(|window, _| window.find("requests-drawer").bounds());
    let table_bounds = window.update(|window, _| window.find("requests-table").bounds());
    let overlap = point(drawer_id, table_bounds.top() + px(160.));
    assert!(drawer_bounds.contains(&overlap), "测试点必须在抽屉内");
    assert!(table_bounds.contains(&overlap), "测试点必须与表格主体重叠");
    let outer_top = table_top(&mut window);
    let row_offset = row_offset_in_table(&mut window, 55);
    scroll_at(
        &mut window,
        overlap,
        ScrollDelta::Pixels(point(px(0.), px(-40.))),
    );
    assert_eq!(
        table_top(&mut window),
        outer_top,
        "抽屉遮盖表格时不得把滚轮转给外层"
    );
    assert_eq!(row_offset_in_table(&mut window, 55), row_offset);

    let shade = point(table_bounds.left() + px(40.), overlap.y);
    assert!(table_bounds.contains(&shade) && drawer_bounds.contains(&shade));
    assert!(shade.x < drawer_bounds.right() - px(430.));
    scroll_at(
        &mut window,
        shade,
        ScrollDelta::Pixels(point(px(0.), px(-40.))),
    );
    assert_eq!(table_top(&mut window), outer_top, "遮罩下不能滚动页面");
    assert_eq!(row_offset_in_table(&mut window, 55), row_offset);

    click(&mut window, "requests-drawer-close");
    render(&mut window);
    assert!(window.update(|w, _| w.find("requests-drawer-leaving").visible()));
    scroll_at(
        &mut window,
        shade,
        ScrollDelta::Pixels(point(px(0.), px(-40.))),
    );
    assert_eq!(
        table_top(&mut window),
        outer_top,
        "抽屉退场时遮罩仍可见，不能把滚轮转给外层"
    );
    assert_eq!(row_offset_in_table(&mut window, 55), row_offset);

    // Test the reverse direction on its own exit frame. Finish the first
    // animation before reopening the row, even on a slow test machine.
    window.cx.update(|cx| cx.set_reduce_motion(true));
    render(&mut window);
    assert!(window.update(|w, _| w.try_find("requests-drawer-leaving").is_none()));
    click(&mut window, "requests-row-55");
    render(&mut window);
    assert!(window.update(|w, _| w.find("requests-drawer").visible()));
    window.cx.update(|cx| cx.set_reduce_motion(false));
    click(&mut window, "requests-drawer-close");
    render(&mut window);
    assert!(window.update(|w, _| w.find("requests-drawer-leaving").visible()));
    scroll_at(
        &mut window,
        shade,
        ScrollDelta::Pixels(point(px(0.), px(40.))),
    );
    assert_eq!(row_offset_in_table(&mut window, 55), row_offset);
    assert_eq!(table_top(&mut window), outer_top);

    window.cx.update(|cx| cx.set_reduce_motion(true));
    render(&mut window);
    assert!(window.update(|w, _| w.try_find("requests-drawer-leaving").is_none()));
    scroll_at(
        &mut window,
        shade,
        ScrollDelta::Pixels(point(px(0.), px(-40.))),
    );
    assert!(table_top(&mut window) < outer_top, "退场结束应立即恢复转交");
}

#[gpui_kit::test]
fn drawer_keeps_its_own_wheel_while_leaving_without_scrolling_the_background(
    cx: &mut TestAppContext,
) {
    cx.update(gpui_kit::init);
    let dir = TempDir::new("requests-wheel-exit");
    let data = sources(&dir);
    write_many_requests(&data.ledger, 3);
    let (mut window, page, handle) = open_page(cx, services(&dir), data);
    window
        .cx
        .simulate_window_resize(handle, size(px(1060.), px(900.)));
    refresh(&mut window, &page);
    render(&mut window);
    click(&mut window, "requests-row-1");
    window
        .cx
        .simulate_window_resize(handle, size(px(1060.), px(410.)));
    render(&mut window);
    let id_top = |window: &mut VisualTestContext| {
        window.update(|w, _| w.find("requests-drawer-request-id").bounds().top())
    };
    let over_detail = window.update(|w, _| {
        let bounds = w.find("requests-drawer").bounds();
        point(bounds.right() - px(170.), bounds.center().y)
    });
    let delta = || ScrollDelta::Pixels(point(px(0.), px(-28.)));
    let initial = id_top(&mut window);
    let outer = table_top(&mut window);
    scroll_at(&mut window, over_detail, delta());
    assert!(id_top(&mut window) < initial, "面板在展开时须可滚动");
    assert_eq!(table_top(&mut window), outer);

    click(&mut window, "requests-drawer-close");
    render(&mut window);
    let leaving = id_top(&mut window);
    window
        .cx
        .executor()
        .advance_clock(Duration::from_millis(100));
    let background = table_top(&mut window);
    scroll_at(&mut window, over_detail, delta());
    assert!(window.update(|w, _| w.find("requests-drawer-leaving").visible()));
    assert_eq!(table_top(&mut window), background);
    assert!(id_top(&mut window) < leaving, "退场期间仍可滚动可见面板");
}

#[gpui_kit::test]
fn short_table_stays_in_place_below_the_drawer_and_its_exit(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = TempDir::new("requests-short-table-drawer");
    let (mut window, _) = open_table_page(cx, &dir, 900., 3);
    let table = window.update(|w, _| w.find("requests-table").bounds());
    let header = point(table.center().x, table.top() + px(16.));
    scroll_at(
        &mut window,
        header,
        ScrollDelta::Pixels(point(px(0.), px(-40.))),
    );
    click(&mut window, "requests-row-1");
    render(&mut window);
    let bounds = window.update(|w, _| w.find("requests-table").bounds());
    let drawer = window.update(|w, _| w.find("requests-drawer").bounds());
    let shade = point(bounds.left() + px(40.), bounds.top() + px(81.));
    assert!(bounds.contains(&shade) && drawer.contains(&shade));
    assert!(shade.x < drawer.right() - px(430.));
    let before = table_top(&mut window);
    let delta = || ScrollDelta::Pixels(point(px(0.), px(-35.)));
    scroll_at(&mut window, shade, delta());
    assert_eq!(before, table_top(&mut window), "短表打开抽屉后不可滚动背景");
    click(&mut window, "requests-drawer-close");
    render(&mut window);
    assert!(window.update(|w, _| w.find("requests-drawer-leaving").visible()));
    scroll_at(&mut window, shade, delta());
    assert_eq!(before, table_top(&mut window), "短表抽屉退场中不可滚动背景");
    window
        .cx
        .executor()
        .advance_clock(Duration::from_millis(100));
    render(&mut window);
    assert!(window.update(|w, _| w.find("requests-drawer-leaving").visible()));
    window
        .cx
        .executor()
        .advance_clock(Duration::from_millis(100));
    render(&mut window);
    assert!(window.update(|w, _| w.try_find("requests-drawer-leaving").is_none()));
    scroll_at(&mut window, shade, delta());
    assert!(
        table_top(&mut window) < before,
        "短表抽屉退场后应能滚动背景"
    );
}

#[gpui_kit::test]
fn the_request_rows_and_the_virtual_list_use_the_same_pitch(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = TempDir::new("requests-table-row-height");
    let (mut window, _) = open_table_page(cx, &dir, 900., 60);
    window.update(|w, _| {
        let a = w.find("requests-row-0").bounds();
        let b = w.find("requests-row-1").bounds();
        assert_eq!(a.size.height, px(34.));
        assert_eq!(b.top() - a.top(), a.size.height);
    });
}

#[gpui_kit::test]
fn request_table_empty_state_leaves_the_page_scrolling(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = TempDir::new("requests-table-wheel-empty");
    let (mut window, _page) = open_table_page(cx, &dir, 600., 0);
    assert!(
        window.update(|window, _| window.try_find("requests-table").is_none()),
        "空表不渲染表格主体"
    );
    let summary_top = |window: &mut VisualTestContext| {
        window.update(|window, _| window.find("requests-summary").bounds().top())
    };
    let before = summary_top(&mut window);
    scroll_at(
        &mut window,
        point(px(530.), px(320.)),
        ScrollDelta::Pixels(point(px(0.), px(-40.))),
    );
    assert_eq!(
        summary_top(&mut window),
        before - px(40.),
        "空表时外层页面应正常滚动"
    );
}

#[gpui_kit::test]
fn request_table_without_inner_overflow_still_scrolls_the_page(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = TempDir::new("requests-table-wheel-short");
    let (mut window, _page) = open_table_page(cx, &dir, 900., 3);
    assert!(window.update(|window, _| window.find("requests-table").visible()));

    let initial_top = table_top(&mut window);
    let row_before = row_offset_in_table(&mut window, 0);
    let center = table_body_center(&mut window);
    scroll_at(
        &mut window,
        center,
        ScrollDelta::Pixels(point(px(0.), px(-60.))),
    );
    assert_eq!(
        table_top(&mut window),
        initial_top - px(60.),
        "内层没有可滚动内容时，竖向滚轮应转给外层页面"
    );
    assert_eq!(row_offset_in_table(&mut window, 0), row_before);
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
    click(&mut window, "requests-result-menu");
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
        assert_eq!(window.find("requests-export").disabled(), Some(true));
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
    click(&mut window, "requests-range-menu");
    click(&mut window, "requests-range-7d");
    window.cx.run_until_parked();
    window.update(|window, cx| window.render_frame(cx));
    window.update(|window, _cx| {
        assert_eq!(
            window.find("requests-state").label(),
            Some("仍显示上次结果")
        );
        assert!(window.find("requests-retry").visible());
        assert_eq!(window.find("requests-export").disabled(), Some(true));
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
    window.update(|w, _| assert_eq!(w.find("requests-export").disabled(), Some(true)));
    window.cx.run_until_parked();
    window.update(|window, cx| window.render_frame(cx));
    window.update(|window, _cx| {
        assert_eq!(window.find("requests-state").label(), Some("空闲"));
        assert_eq!(window.find("requests-status").label(), Some("本页 2 条"));
        assert_ne!(window.find("requests-export").disabled(), Some(true));
    });
    click(&mut window, "requests-export");
    render(&mut window);
    let csv = std::fs::read_to_string(dir.path().join("instance/exports/requests.csv")).unwrap();
    assert!(csv.contains(REQUEST_A) && csv.contains(REQUEST_B));
    window.update(|w, _| {
        assert!(w
            .find("requests-notice")
            .label()
            .unwrap()
            .contains("2 条请求"))
    });
}

#[gpui_kit::test]
fn drawer_scrim_consumes_the_full_click_before_the_next_row_can_open(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = TempDir::new("requests-page-scrim");
    let sources = sources(&dir);
    write_rows(
        &sources.ledger,
        &[
            ledger_row(&beijing(noon_ms(), 1), "alpha", "ok", REQUEST_A),
            ledger_row(&beijing(noon_ms(), 2), "beta", "ok", REQUEST_B),
        ],
    );
    let (mut window, page, _) = open_page(cx, services(&dir), sources);
    refresh(&mut window, &page);
    let (a, b, filters) = window.update(|w, cx| {
        (
            w.find("requests-cell-0-0").bounds().center(),
            w.find("requests-cell-1-0").bounds().center(),
            page.read(cx).filters().clone(),
        )
    });
    window.simulate_click(a, Default::default());
    render(&mut window);
    let inside = window.update(|w, cx| {
        assert_eq!(page.read(cx).detail_request_id(), Some(REQUEST_A));
        w.find("requests-drawer-request-id").bounds().center()
    });
    window.simulate_click(inside, Default::default());
    render(&mut window);
    window.update(|_, cx| assert_eq!(page.read(cx).detail_request_id(), Some(REQUEST_A)));

    // Use the row's coordinates so both phases hit the real overlapping layers.
    // Dispatching directly to the overlay would bypass hit testing.
    window.simulate_mouse_down(b, gpui_kit::MouseButton::Left, Default::default());
    render(&mut window);
    window.update(|_, cx| assert_eq!(page.read(cx).detail_request_id(), Some(REQUEST_A)));
    window.simulate_mouse_up(b, gpui_kit::MouseButton::Left, Default::default());
    render(&mut window);
    window.update(|w, cx| {
        assert_eq!(page.read(cx).detail_request_id(), None);
        assert!(w.try_find("requests-drawer").is_none());
        assert_eq!(page.read(cx).filters(), &filters);
        assert_eq!(w.find("requests-cell-1-0").bounds().center(), b);
    });
    window.simulate_click(b, Default::default());
    render(&mut window);
    window.update(|_, cx| assert_eq!(page.read(cx).detail_request_id(), Some(REQUEST_B)));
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
    window.update(|window, cx| {
        assert_eq!(
            window.find("requests-detail-logs-reload").label(),
            Some("读取中…")
        );
        assert_eq!(
            window.find("requests-detail-logs-reload").disabled(),
            Some(true)
        );
        assert!(page.read(cx).detail_logs_loading());
        assert!(page.read(cx).detail_log_text().is_none());
    });
    window.cx.run_until_parked();
    window.update(|window, cx| window.render_frame(cx));

    window.update(|window, cx| {
        assert!(window.find("requests-drawer").visible());
        assert_eq!(
            window.find("copy-request-diagnostic").label(),
            Some("复制诊断信息")
        );
        assert_eq!(
            window.find("requests-detail-copy").label(),
            Some("复制请求 ID")
        );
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
        assert!(!page.read(cx).detail_logs_loading());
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
fn a_missing_log_can_be_read_again_in_the_same_detail(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = TempDir::new("requests-page-reread-missing-log");
    let services = services(&dir);
    let sources = sources(&dir);
    let ledger = sources.ledger.clone();
    let log = sources.history_log.clone();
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

    click(&mut window, "requests-row-0");
    window.cx.run_until_parked();
    window.update(|window, cx| window.render_frame(cx));
    window.update(|window, _cx| {
        assert!(
            window.find("requests-drawer-logs").visible(),
            "the detail keeps its log section visible"
        );
        assert!(
            window.try_find("request-related-logs").is_some(),
            "a valid request keeps the log jump"
        );
        assert!(
            window.try_find("requests-detail-logs-reload").is_some(),
            "a missing log offers an in-place reread"
        );
    });

    write_log(
        &log,
        &[log_row(&beijing(now, 1), REQUEST_A, "recovered-event")],
    );
    click(&mut window, "requests-detail-logs-reload");
    window.cx.run_until_parked();
    window.update(|window, cx| window.render_frame(cx));
    window.update(|_window, cx| {
        let logs = page
            .read(cx)
            .detail_log_text()
            .expect("the same detail read the newly generated log");
        assert!(logs.contains("recovered-event"), "{logs}");
    });
}

#[gpui_kit::test]
fn request_details_without_an_id_do_not_offer_a_reread(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = TempDir::new("requests-page-unlinkable-log");
    let services = services(&dir);
    let sources = sources(&dir);
    let ledger = sources.ledger.clone();
    let now = noon_ms();
    let mut missing_id = ledger_row(&beijing(now, 1), "fixture-model", "ok", REQUEST_A);
    missing_id["request_id"] = Value::Null;
    missing_id["requestId"] = Value::Null;
    write_rows(&ledger, &[missing_id]);
    let (mut window, page, _) = open_page(cx, services, sources);
    refresh(&mut window, &page);

    click(&mut window, "requests-row-0");
    window.cx.run_until_parked();
    window.update(|window, cx| window.render_frame(cx));
    window.update(|window, cx| {
        let message = window
            .find("requests-drawer-logs-message")
            .label()
            .unwrap()
            .to_owned();
        assert!(
            message.contains("没有可关联"),
            "request id {:?}, message {message:?}",
            page.read(cx).detail_request_id()
        );
        assert!(window.try_find("request-related-logs").is_none());
        assert!(window.try_find("requests-detail-logs-reload").is_none());
        assert!(!page.read(cx).detail_logs_loading());
        let diagnostic = page.read(cx).detail_diagnostic_text(cx).unwrap();
        assert!(diagnostic.contains(&message), "{diagnostic}");
    });
}

#[gpui_kit::test]
fn malformed_request_ids_do_not_offer_or_start_linked_logs(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = TempDir::new("requests-page-invalid-log-id");
    let services = services(&dir);
    let mut sources = sources(&dir);
    let now = noon_ms();
    write_rows(
        &sources.ledger,
        &[ledger_row(
            &beijing(now, 1),
            "fixture-model",
            "ok",
            REQUEST_A,
        )],
    );
    let mut nav = RequestNav::default();
    let read = nav.query(
        um_desktop::usage::RequestFilters {
            source: Default::default(),
            range: Range::Today,
            model: String::new(),
            result: 0,
            keyword: String::new(),
        },
        now,
    );
    let mut page = read.load(&sources.ledger);
    page.rows[0].request_id = Some("not-a-request-id".into());
    assert!(nav.finish(&read, page).is_some());
    sources.nav = nav;

    let (mut window, page, _) = open_page(cx, services, sources);
    render(&mut window);
    click(&mut window, "requests-row-0");
    window.cx.run_until_parked();
    render(&mut window);
    window.update(|window, cx| {
        let message = window
            .find("requests-drawer-logs-message")
            .label()
            .unwrap()
            .to_owned();
        assert!(message.contains("格式无效"), "{message}");
        assert_eq!(page.read(cx).detail_log_message(), Some(message.as_str()));
        let diagnostic = page.read(cx).detail_diagnostic_text(cx).unwrap();
        assert!(diagnostic.contains(&message), "{diagnostic}");
        assert!(!diagnostic.contains("正在读取"), "{diagnostic}");
        assert!(window.try_find("request-related-logs").is_none());
        assert!(window.try_find("requests-detail-logs-reload").is_none());
        assert!(!page.read(cx).detail_logs_loading());
    });
}

#[gpui_kit::test]
fn reopening_the_same_request_starts_a_fresh_log_read(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = TempDir::new("requests-page-same-request-reread");
    let services = services(&dir);
    let sources = sources(&dir);
    let ledger = sources.ledger.clone();
    let log = sources.history_log.clone();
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
    write_log(&log, &[log_row(&beijing(now, 1), REQUEST_A, "first-event")]);
    let (mut window, page, _) = open_page(cx, services, sources);
    refresh(&mut window, &page);
    click(&mut window, "requests-row-0");
    window.cx.run_until_parked();
    render(&mut window);
    window.update(|_, cx| {
        assert!(page
            .read(cx)
            .detail_log_text()
            .unwrap()
            .contains("first-event"));
    });

    click(&mut window, "requests-drawer-close");
    write_log(
        &log,
        &[log_row(&beijing(now, 1), REQUEST_A, "second-event")],
    );
    click(&mut window, "requests-row-0");
    window.update(|window, cx| {
        assert_eq!(
            window.find("requests-detail-logs-reload").label(),
            Some("读取中…")
        );
        assert_eq!(
            window.find("requests-detail-logs-reload").disabled(),
            Some(true)
        );
        assert!(page.read(cx).detail_logs_loading());
        assert!(page.read(cx).detail_log_text().is_none());
        assert!(page.read(cx).detail_log_message().is_none());
    });
    window.cx.run_until_parked();
    render(&mut window);
    window.update(|window, cx| {
        assert!(!page.read(cx).detail_logs_loading());
        let logs = page.read(cx).detail_log_text().unwrap();
        assert!(logs.contains("second-event"), "{logs}");
        assert!(!logs.contains("first-event"), "{logs}");
        let message = window
            .find("requests-drawer-logs-message")
            .label()
            .unwrap()
            .to_owned();
        assert!(message.contains("读取到 1 条匹配记录"), "{message}");
        assert_eq!(page.read(cx).detail_log_message(), Some(message.as_str()));
        let diagnostic = page.read(cx).detail_diagnostic_text(cx).unwrap();
        assert!(diagnostic.contains(&message), "{diagnostic}");
        assert!(diagnostic.contains("second-event"), "{diagnostic}");
        assert!(!diagnostic.contains("first-event"), "{diagnostic}");
    });
}

#[gpui_kit::test]
fn reread_keeps_previous_rows_marked_stale_and_recovers_after_failure(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = TempDir::new("requests-page-reread-failure");
    let services = services(&dir);
    let sources = sources(&dir);
    let ledger = sources.ledger.clone();
    let log = sources.history_log.clone();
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
    std::fs::write(
        &log,
        format!(
            "{}\n{{\"broken\":\n",
            log_row(&beijing(now, 1), REQUEST_A, "first-event")
        ),
    )
    .unwrap();
    let (mut window, page, _) = open_page(cx, services, sources);
    refresh(&mut window, &page);
    click(&mut window, "requests-row-0");
    window.cx.run_until_parked();
    window.update(|window, cx| window.render_frame(cx));
    window.update(|window, cx| {
        assert!(window
            .find("requests-drawer-logs-message")
            .label()
            .unwrap()
            .contains("读取到 1 条可确认的匹配记录"));
        assert!(window
            .find("requests-drawer-logs-message")
            .label()
            .unwrap()
            .contains("1 条完整记录无法解析"));
        assert!(page
            .read(cx)
            .detail_log_text()
            .unwrap()
            .contains("first-event"));
        assert!(page
            .read(cx)
            .detail_diagnostic_text(cx)
            .unwrap()
            .contains("first-event"));
    });
    let rows_before = window.update(|_, cx| page.read(cx).rows().to_vec());

    std::fs::remove_file(&log).unwrap();
    std::fs::create_dir(&log).unwrap();
    click(&mut window, "requests-detail-logs-reload");
    window.update(|window, cx| {
        assert_eq!(
            window.find("requests-detail-logs-reload").label(),
            Some("读取中…")
        );
        assert_eq!(
            window.find("requests-detail-logs-reload").disabled(),
            Some(true)
        );
        let logs = page
            .read(cx)
            .detail_log_text()
            .expect("the previous rows stay visible");
        assert!(logs.contains("first-event"), "{logs}");
        assert!(page
            .read(cx)
            .detail_log_message()
            .unwrap()
            .contains("上次数据"));
        let diagnostic = page.read(cx).detail_diagnostic_text(cx).unwrap();
        assert!(diagnostic.contains("正在重新读取"), "{diagnostic}");
        assert!(diagnostic.contains("first-event"), "{diagnostic}");
        assert_eq!(page.read(cx).rows(), rows_before.as_slice());
        assert!(page.read(cx).detail_logs_loading());
    });

    window.cx.run_until_parked();
    window.update(|window, cx| window.render_frame(cx));
    window.update(|window, cx| {
        assert!(window
            .find("requests-drawer-logs-message")
            .label()
            .unwrap()
            .contains("上次数据"));
        assert!(page
            .read(cx)
            .detail_log_message()
            .unwrap()
            .contains("本次重新读取失败"));
        assert!(page
            .read(cx)
            .detail_log_message()
            .unwrap()
            .contains("不是文件"));
        assert!(page
            .read(cx)
            .detail_log_message()
            .unwrap()
            .contains("上次数据"));
        assert!(page
            .read(cx)
            .detail_log_message()
            .unwrap()
            .contains("部分损坏"));
        let message = page.read(cx).detail_log_message().unwrap().to_owned();
        let diagnostic = page.read(cx).detail_diagnostic_text(cx).unwrap();
        assert!(diagnostic.contains(&message), "{diagnostic}");
        assert!(diagnostic.contains("本次重新读取失败"), "{diagnostic}");
        assert!(diagnostic.contains("部分损坏"), "{diagnostic}");
        assert!(diagnostic.contains("first-event"), "{diagnostic}");
        assert!(
            !diagnostic.contains(&dir.path().display().to_string()),
            "the diagnostic copy must not include the instance path: {diagnostic}"
        );
        assert_eq!(page.read(cx).rows(), rows_before.as_slice());
    });

    // A second failure must preserve the original Partial state from the last
    // successful read instead of treating its own Failed state as the last data.
    click(&mut window, "requests-detail-logs-reload");
    window.cx.run_until_parked();
    window.update(|window, cx| window.render_frame(cx));
    window.update(|window, cx| {
        let message = window
            .find("requests-drawer-logs-message")
            .label()
            .unwrap()
            .to_owned();
        assert_eq!(message.matches("本次重新读取失败").count(), 1, "{message}");
        assert_eq!(message.matches("上次数据").count(), 1, "{message}");
        assert_eq!(message.matches("部分损坏").count(), 1, "{message}");
        assert_eq!(message.matches("1 条完整记录").count(), 1, "{message}");
        assert_eq!(page.read(cx).detail_log_message(), Some(message.as_str()));

        let diagnostic = page.read(cx).detail_diagnostic_text(cx).unwrap();
        assert_eq!(
            diagnostic.matches("本次重新读取失败").count(),
            1,
            "{diagnostic}"
        );
        assert_eq!(diagnostic.matches("上次数据").count(), 1, "{diagnostic}");
        assert_eq!(diagnostic.matches("部分损坏").count(), 1, "{diagnostic}");
        assert_eq!(
            diagnostic.matches("1 条完整记录").count(),
            1,
            "{diagnostic}"
        );
        assert!(diagnostic.contains("first-event"), "{diagnostic}");
        assert!(
            !diagnostic.contains(&dir.path().display().to_string()),
            "the diagnostic copy must not include the instance path: {diagnostic}"
        );
        assert_eq!(page.read(cx).rows(), rows_before.as_slice());
    });

    std::fs::remove_dir(&log).unwrap();
    write_log(
        &log,
        &[log_row(&beijing(now, 1), REQUEST_A, "second-event")],
    );
    click(&mut window, "requests-detail-logs-reload");
    window.cx.run_until_parked();
    window.update(|window, cx| window.render_frame(cx));
    window.update(|window, cx| {
        assert!(window
            .find("requests-drawer-logs-message")
            .label()
            .unwrap()
            .contains("读取到 1 条匹配记录"));
        let logs = page.read(cx).detail_log_text().unwrap();
        assert!(logs.contains("second-event"), "{logs}");
        assert!(!logs.contains("first-event"), "{logs}");
        let diagnostic = page.read(cx).detail_diagnostic_text(cx).unwrap();
        assert!(diagnostic.contains("second-event"), "{diagnostic}");
        assert!(!diagnostic.contains("first-event"), "{diagnostic}");
        assert!(!diagnostic.contains("上次数据"), "{diagnostic}");
        assert!(!diagnostic.contains("部分损坏"), "{diagnostic}");
        let message = window
            .find("requests-drawer-logs-message")
            .label()
            .unwrap()
            .to_owned();
        assert!(!message.contains("上次数据"), "{message}");
        assert!(!message.contains("部分损坏"), "{message}");
        assert!(diagnostic.contains(&message), "{diagnostic}");
        assert_eq!(
            window.find("requests-drawer-logs-label").label(),
            Some("原始日志（1 条）")
        );
        assert_eq!(page.read(cx).rows(), rows_before.as_slice());
    });
}

#[gpui_kit::test]
fn rereading_empty_logs_keeps_the_empty_outcome_without_claiming_old_rows(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = TempDir::new("requests-page-reread-empty-log");
    let services = services(&dir);
    let sources = sources(&dir);
    let ledger = sources.ledger.clone();
    let log = sources.history_log.clone();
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
    std::fs::write(&log, "").unwrap();
    let (mut window, page, _) = open_page(cx, services, sources);
    refresh(&mut window, &page);
    click(&mut window, "requests-row-0");
    window.cx.run_until_parked();
    window.update(|window, cx| window.render_frame(cx));
    window.update(|window, cx| {
        let message = window
            .find("requests-drawer-logs-message")
            .label()
            .unwrap()
            .to_owned();
        assert!(message.contains("还没有完整记录"), "{message}");
        assert_eq!(
            window.find("requests-drawer-logs-label").label(),
            Some("原始日志（0 条）")
        );
        assert_eq!(page.read(cx).detail_log_text().as_deref(), Some(""));
    });

    std::fs::remove_file(&log).unwrap();
    std::fs::create_dir(&log).unwrap();
    click(&mut window, "requests-detail-logs-reload");
    window.update(|window, cx| {
        assert_eq!(
            window.find("requests-detail-logs-reload").label(),
            Some("读取中…")
        );
        assert!(page.read(cx).detail_logs_loading());
        let message = page.read(cx).detail_log_message().unwrap().to_owned();
        assert!(message.contains("正在重新读取"), "{message}");
        assert!(message.contains("空文件"), "{message}");
        assert!(message.contains("没有可显示的旧行"), "{message}");
        assert!(
            !message.contains("上次数据") && !message.contains("仍显示"),
            "{message}"
        );
        let diagnostic = page.read(cx).detail_diagnostic_text(cx).unwrap();
        assert!(diagnostic.contains(&message), "{diagnostic}");
        assert!(!diagnostic.contains("上次数据"), "{diagnostic}");
    });

    window.cx.run_until_parked();
    window.update(|window, cx| window.render_frame(cx));
    window.update(|window, cx| {
        let message = page.read(cx).detail_log_message().unwrap().to_owned();
        assert!(message.contains("本次重新读取失败"), "{message}");
        assert!(message.contains("不是文件"), "{message}");
        assert!(message.contains("空文件"), "{message}");
        assert!(message.contains("没有可显示的旧行"), "{message}");
        assert!(
            !message.contains("上次数据") && !message.contains("仍显示"),
            "{message}"
        );
        assert_eq!(
            window.find("requests-drawer-logs-label").label(),
            Some("原始日志")
        );
        let diagnostic = page.read(cx).detail_diagnostic_text(cx).unwrap();
        assert!(diagnostic.contains(&message), "{diagnostic}");
        assert!(!diagnostic.contains("上次数据"), "{diagnostic}");
        assert!(
            !diagnostic.contains(&dir.path().display().to_string()),
            "the diagnostic copy must not include the instance path: {diagnostic}"
        );
    });

    click(&mut window, "requests-detail-logs-reload");
    window.cx.run_until_parked();
    window.update(|window, cx| window.render_frame(cx));
    window.update(|_, cx| {
        let message = page.read(cx).detail_log_message().unwrap().to_owned();
        assert_eq!(message.matches("本次重新读取失败").count(), 1, "{message}");
        assert_eq!(message.matches("不是文件").count(), 1, "{message}");
        assert_eq!(message.matches("空文件").count(), 1, "{message}");
        assert_eq!(message.matches("没有可显示的旧行").count(), 1, "{message}");
        assert!(!message.contains("上次数据"), "{message}");
    });

    std::fs::remove_dir(&log).unwrap();
    write_log(
        &log,
        &[log_row(&beijing(now, 1), REQUEST_A, "recovered-event")],
    );
    click(&mut window, "requests-detail-logs-reload");
    window.cx.run_until_parked();
    window.update(|window, cx| window.render_frame(cx));
    window.update(|_, cx| {
        let message = page.read(cx).detail_log_message().unwrap().to_owned();
        assert!(message.contains("读取到 1 条匹配记录"), "{message}");
        assert!(!message.contains("上次数据"), "{message}");
        assert!(!message.contains("本次重新读取失败"), "{message}");
        let logs = page.read(cx).detail_log_text().unwrap();
        assert!(logs.contains("recovered-event"), "{logs}");
        let diagnostic = page.read(cx).detail_diagnostic_text(cx).unwrap();
        assert!(diagnostic.contains("recovered-event"), "{diagnostic}");
        assert!(!diagnostic.contains("上次数据"), "{diagnostic}");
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
        assert_eq!(
            window.find("requests-empty-refresh").label(),
            Some("刷新请求列表")
        );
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

    click(&mut window, "requests-search");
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
        assert_eq!(cards[0].label, "请求总数");
        assert_eq!(cards[1].label, "失败请求");
        assert_eq!(cards[1].detail, "失败 1 · 共 2");
        assert_eq!(
            cards[1].detail_tone, 2,
            "a real failure count uses the error tone"
        );
        assert_ne!(
            cards[0].detail_tone, 2,
            "only the failure count uses the error tone"
        );
        assert_eq!(
            window.find("requests-kpi-requests").label(),
            Some("请求总数")
        );
        assert_eq!(
            window.find("requests-kpi-failed").description(),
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
fn partial_ledger_failed_lower_bound_keeps_kpi_muted(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = TempDir::new("requests-page-partial-failed");
    let data = sources(&dir);
    let now = noon_ms();
    let mut unknown_status = ledger_row(&beijing(now, 1), "alpha", "ok", REQUEST_A);
    unknown_status["status"] = Value::Null;
    std::fs::create_dir_all(data.ledger.parent().unwrap()).unwrap();
    std::fs::write(&data.ledger, format!("{unknown_status}\n{{broken\n")).unwrap();

    let (mut window, page, _) = open_page(cx, services(&dir), data);
    refresh(&mut window, &page);
    window.update(|window, cx| {
        let cards = page.read(cx).kpi_cards();
        assert_eq!(cards[1].label, "失败请求");
        assert_eq!(cards[1].value, "≥ 0");
        assert_eq!(cards[1].detail, "失败 ≥ 0 · 共 1");
        assert_eq!(
            cards[1].detail_tone, 0,
            "a zero lower bound must keep the neutral card tone"
        );
        assert_eq!(
            window.find("requests-kpi-failed").description(),
            Some("失败 ≥ 0 · 共 1")
        );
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
fn cancelling_request_export_before_work_preserves_previous_export(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = TempDir::new("cancel-requests-export");
    let sources = sources(&dir);
    write_rows(
        &sources.ledger,
        &[ledger_row(&beijing(noon_ms(), 1), "alpha", "ok", REQUEST_A)],
    );
    let out = dir.path().join("instance/exports");
    std::fs::create_dir_all(&out).unwrap();
    let original = out.join("requests.csv");
    std::fs::write(&original, "previous").unwrap();
    let (mut window, page, _) = open_page(cx, services(&dir), sources);
    refresh(&mut window, &page);
    // 同一轮用户操作，后台任务尚未获调度。第二次点击应明确取消。
    window.update(|w, cx| {
        w.click("requests-export", cx);
        w.render_frame(cx);
        assert_eq!(w.find("requests-export").label(), Some("取消导出"));
        assert_eq!(
            w.find("requests-export-progress").label(),
            Some("正在导出…")
        );
        w.click("requests-export", cx);
    });
    render(&mut window);
    window.update(|w, _| {
        assert!(w
            .find("requests-notice")
            .label()
            .unwrap()
            .contains("已取消"))
    });
    assert_eq!(std::fs::read_to_string(original).unwrap(), "previous");
    assert_eq!(std::fs::read_dir(out).unwrap().count(), 1);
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

#[gpui_kit::test]
fn request_export_notice_path_can_be_selected_and_copied_with_ctrl_c(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = TempDir::new("requests-notice-copy");
    let export_dir = dir.path().join("导出 目录 [诊断](1)").join(
        "很长的目录名称 用于验证长路径软换行 和 精确复制文件路径 包含中文 空格 方括号 圆括号",
    );
    std::fs::create_dir_all(&export_dir).unwrap();
    let services = services(&dir);
    let mut config = services.config_snapshot();
    config.settings.export_dir = Some(export_dir.clone());
    services.store_config(&config);
    let sources = sources(&dir);
    let rows = (0..78)
        .map(|index| {
            ledger_row(
                &beijing(noon_ms(), index + 1),
                "fixture-model",
                "ok",
                &format!("{:032x}", index + 1),
            )
        })
        .collect::<Vec<_>>();
    write_rows(&sources.ledger, &rows);
    // Force wrapping even with short temporary roots and narrow fallback fonts.
    let (mut window, page, handle) = open_page(cx, services, sources);
    window
        .cx
        .simulate_window_resize(handle, size(px(540.), px(1800.)));
    refresh(&mut window, &page);

    click(&mut window, "requests-export");
    window.cx.run_until_parked();
    render(&mut window);

    let exported = export_dir.join("requests.csv");
    let expected_path = exported.display().to_string();
    let expected_notice = format!("已导出当前筛选 78 条请求到 {expected_path}");
    let (notice_bounds, label) = window.update(|window, _| {
        let notice = window.find("requests-notice");
        (notice.bounds(), notice.label().map(str::to_owned))
    });
    assert_eq!(label.as_deref(), Some(expected_notice.as_str()));
    assert_eq!(
        window.update(|_, cx| { cx.read_from_clipboard().and_then(|item| item.text()) }),
        None,
        "导出成功提示不能自动复制"
    );
    #[cfg(windows)]
    assert!(expected_path.contains('\\'), "{expected_path}");

    let path_start = expected_notice
        .find(&expected_path)
        .expect("notice contains the exported path");
    let path_end = path_start + expected_path.len();
    let (start, end, rows) = window.update(|window, _| {
        notice_span(
            window,
            notice_bounds,
            &expected_notice,
            path_start,
            path_end,
        )
    });
    assert!(rows > 1, "长路径应在提示中软换行");

    window.update(|window, cx| window.drag(start, end, cx));
    let selected =
        window.update(|window, cx| gpui_kit::base::TextSelection::selected_text(window, cx));
    assert_eq!(selected, expected_path);

    let (selected, copied) = window.update(|window, cx| {
        window.press("ctrl-c", cx);
        (
            gpui_kit::base::TextSelection::selected_text(window, cx),
            cx.read_from_clipboard().and_then(|item| item.text()),
        )
    });
    assert_eq!(selected, expected_path);
    assert_eq!(copied, Some(expected_path.clone()));
    window.update(|window, _| {
        let notice = window.find("requests-notice");
        assert!(notice.value().is_none(), "提示不能变成输入框");
    });
    window.update(|window, cx| window.input("不可编辑", cx));
    render(&mut window);
    window.update(|window, _| {
        assert_eq!(
            window.find("requests-notice").label(),
            Some(expected_notice.as_str())
        );
    });
    assert_eq!(
        window.update(|_, cx| { cx.read_from_clipboard().and_then(|item| item.text()) }),
        Some(expected_path)
    );
}

#[gpui_kit::test]
fn updated_request_notice_does_not_copy_the_previous_selection(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = TempDir::new("requests-notice-update");
    let export_dir = dir.path().join("旧导出 目录 [一](1)");
    std::fs::create_dir_all(&export_dir).unwrap();
    let services = services(&dir);
    let mut config = services.config_snapshot();
    config.settings.export_dir = Some(export_dir.clone());
    services.store_config(&config);
    let sources = sources(&dir);
    write_rows(
        &sources.ledger,
        &[ledger_row(&beijing(noon_ms(), 1), "alpha", "ok", REQUEST_A)],
    );
    let (mut window, page, _) = open_page(cx, services, sources);
    refresh(&mut window, &page);

    click(&mut window, "requests-export");
    window.cx.run_until_parked();
    render(&mut window);

    let old_path = export_dir.join("requests.csv").display().to_string();
    let (notice_bounds, notice_label) = window.update(|window, _| {
        let notice = window.find("requests-notice");
        (notice.bounds(), notice.label().map(str::to_owned))
    });
    let old_notice = notice_label.expect("request export notice");
    let old_start = old_notice.find(&old_path).expect("old path in notice");
    let old_end = old_start + old_path.len();
    let (start, end, _) = window
        .update(|window, _| notice_span(window, notice_bounds, &old_notice, old_start, old_end));
    window.update(|window, cx| window.drag(start, end, cx));
    assert_eq!(
        window.update(|window, cx| { gpui_kit::base::TextSelection::selected_text(window, cx) }),
        old_path
    );

    page.update(cx, |page, cx| page.toggle_chart(cx));
    render(&mut window);

    let updated =
        window.update(|window, _| window.find("requests-notice").label().map(str::to_owned));
    assert_eq!(
        updated.as_deref(),
        Some("图表已切换，本次选择未保存。无法定位配置文件")
    );
    assert!(!updated.unwrap().contains(&old_path));
    assert_eq!(
        window.update(|window, cx| { gpui_kit::base::TextSelection::selected_text(window, cx) }),
        "",
        "更新提示后不应保留旧选区"
    );

    window.update(|_, cx| {
        um_desktop::clipboard::write_in_app("sentinel", cx).unwrap();
    });
    window.update(|window, cx| window.press("ctrl-c", cx));
    assert_eq!(
        window.update(|_, cx| { cx.read_from_clipboard().and_then(|item| item.text()) }),
        Some("sentinel".to_string()),
        "更新提示后不能复制上一次选区"
    );
}

#[gpui_kit::test]
fn diagnostics_yesterday_is_the_previous_beijing_day(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = TempDir::new("requests-yesterday");
    let data = sources(&dir);
    let rows = [0, 720, 721, 1440, 1441, 2160, 2161].map(|minute| {
        ledger_row(
            &beijing(noon_ms(), minute),
            "alpha",
            "ok",
            &format!("{minute:032x}"),
        )
    });
    write_rows(&data.ledger, &rows);
    let (mut window, page, _) = open_page(cx, services(&dir), data);
    refresh(&mut window, &page);
    click(&mut window, "requests-range-menu");
    click(&mut window, "requests-range-yesterday");
    render(&mut window);
    window.update(|window, _| {
        assert_eq!(window.find("requests-status").label(), Some("本页 4 条"));
        assert_eq!(
            window.find("requests-cell-0-0").label(),
            Some("12-09 23:59:00")
        );
        assert_eq!(
            window.find("requests-cell-3-0").label(),
            Some("12-09 00:00:00")
        );
    });
    click(&mut window, "requests-range-menu");
    click(&mut window, "requests-range-24h");
    render(&mut window);
    window.update(|window, _| {
        assert_eq!(
            window.find("requests-cell-0-0").label(),
            Some("12-10 12:00:00")
        )
    });
}

#[gpui_kit::test]
fn diagnostics_retry_filter_includes_successful_retries_across_pages(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = TempDir::new("requests-retried");
    let data = sources(&dir);
    let now = noon_ms();
    let mut rows: Vec<_> = (0..61)
        .map(|i| ledger_row(&beijing(now, i), "normal", "ok", &format!("{i:032x}")))
        .collect();
    let mut recovered = ledger_row(&beijing(now, 61), "recovered", "ok", REQUEST_A);
    recovered["desktop_trace"] = json!([
        {"event":"sent","at":now-3_661_000},
        {"event":"retry","at":now-3_660_500},
        {"event":"sent","at":now-3_660_400}
    ]);
    rows.push(recovered);
    rows.push(ledger_row(
        &beijing(now, 62),
        "legacy",
        "upstream_eof_without_done",
        REQUEST_B,
    ));
    rows.push(ledger_row(
        &beijing(now, 63),
        "legacy",
        "upstream_transient_retried",
        REQUEST_B,
    ));
    write_rows(&data.ledger, &rows);
    let (mut window, page, _) = open_page(cx, services(&dir), data);
    refresh(&mut window, &page);
    click(&mut window, "requests-result-menu");
    click(&mut window, "requests-result-retried");
    render(&mut window);
    window.update(|window, cx| {
        assert_eq!(window.find("requests-status").label(), Some("本页 2 条"));
        assert_eq!(page.read(cx).rows()[0].model, "recovered");
        assert_eq!(page.read(cx).rows()[1].result, "截断");
    });
    click(&mut window, "requests-result-menu");
    click(&mut window, "requests-result-truncated");
    render(&mut window);
    window.update(|window, cx| {
        assert_eq!(window.find("requests-status").label(), Some("本页 1 条"));
        assert_eq!(
            page.read(cx).rows()[0].request_id.as_deref(),
            Some(REQUEST_B)
        );
    });
}

#[gpui_kit::test]
fn request_trend_uses_whole_counts_from_zero_for_sparse_and_busy_hours(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = TempDir::new("requests-whole-counts");
    let data = sources(&dir);
    let ledger = data.ledger.clone();
    let (mut window, page, _) = open_page(cx, services(&dir), data);
    for (count, expected) in [
        (1, "请求数，0 到 1，每格 1 次"),
        (3, "请求数，0 到 3，每格 1 次"),
        (9, "请求数，0 到 12，每格 3 次"),
        (16, "请求数，0 到 16，每格 4 次"),
    ] {
        let rows: Vec<_> = (0..count)
            .map(|i| ledger_row(&beijing(noon_ms(), 1), "alpha", "ok", &format!("{i:032x}")))
            .collect();
        write_rows(&ledger, &rows);
        refresh(&mut window, &page);
        window.update(|w, _| {
            assert_eq!(w.find("requests-chart-chart").label(), Some(expected));
        });
    }
}

#[gpui_kit::test]
fn narrow_diagnostics_keep_per_model_readings_under_their_own_label(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = TempDir::new("requests-narrow-analysis");
    let data = sources(&dir);
    write_rows(
        &data.ledger,
        &[ledger_row(
            &beijing(noon_ms(), 1),
            "model-a",
            "ok",
            REQUEST_A,
        )],
    );
    let (mut window, page, handle) = open_page(cx, services(&dir), data);
    window
        .cx
        .simulate_window_resize(handle, size(px(540.), px(1600.)));
    refresh(&mut window, &page);
    window.update(|w, _| {
        let total = w.find("requests-kpi-requests").bounds();
        let latency = w.find("requests-kpi-duration").bounds();
        let speed = w.find("requests-kpi-speed").bounds();
        assert_eq!(total.top(), latency.top(), "窄窗第一行三个指标");
        assert!(speed.top() >= total.bottom());
        assert!(speed.bottom() < px(420.), "窄窗首屏应看见五个指标");
        let row = w.find("requests-model-speed-0");
        let values = w.find("requests-model-readings-0");
        assert!(values.bounds().top() > row.bounds().top());
        assert!(values.bounds().right() <= row.bounds().right());
        let label = values.label().unwrap();
        assert!(label.contains("请求 1") && label.contains("输出 5 Token"));
        assert!(label.contains("首字耗时") && label.contains("整次平均"));
    });
}

#[gpui_kit::test]
fn filtering_requests_updates_readings_without_flashing_the_card_background(
    cx: &mut TestAppContext,
) {
    use gpui_kit::component::ActiveTheme as _;
    use um_desktop::{app::theme, config::ThemeMode, overview::Tone};

    cx.update(gpui_kit::init);
    let dir = TempDir::new("request-metric-refresh");
    let data = sources(&dir);
    let mut failed = ledger_row(
        &beijing(noon_ms(), 3),
        "alpha",
        "upstream_unavailable",
        REQUEST_B,
    );
    failed["duration_ms"] = json!(7100);
    write_rows(
        &data.ledger,
        &[
            ledger_row(&beijing(noon_ms(), 1), "alpha", "ok", REQUEST_A),
            ledger_row(
                &beijing(noon_ms(), 2),
                "alpha",
                "ok",
                "cccccccccccccccccccccccccccccccc",
            ),
            failed,
        ],
    );
    let (mut window, page, _) = open_page(cx, services(&dir), data);
    refresh(&mut window, &page);
    for mode in [ThemeMode::Dark, ThemeMode::Light] {
        window.update(|w, cx| theme::apply_theme_mode(mode, Some(w), cx));
        render(&mut window);
        for (result, total, failures, duration) in [
            ("requests-result-failed", "1", "1", "7100 ms"),
            ("requests-result-success", "2", "0", "1000 ms"),
        ] {
            click(&mut window, "requests-result-menu");
            click(&mut window, result);
            render(&mut window);
            window.update(|w, cx| {
                let cards = page.read(cx).kpi_cards();
                assert_eq!(cards[0].value, total);
                assert_eq!(cards[1].value, failures);
                assert_eq!(cards[2].value, duration);
                let quads = w.painted_quads();
                for key in ["requests", "failed", "duration", "first-token", "speed"] {
                    let bounds = w
                        .find(format!("requests-kpi-{key}"))
                        .bounds()
                        .scale(w.scale_factor());
                    let color = quads
                        .iter()
                        .find(|quad| quad.bounds == bounds)
                        .and_then(|quad| quad.background.as_solid());
                    let expected = if key == "failed" && failures != "0" {
                        theme::heat_tint(Tone::Bad, cx.theme())
                    } else {
                        cx.theme().background.opacity(0.45)
                    };
                    assert_eq!(color, Some(expected), "{mode:?} / {result} / {key}");
                }
            });
        }
    }
}

#[gpui_kit::test]
fn diagnostics_metrics_cover_the_whole_filter_and_ignore_missing_durations(
    cx: &mut TestAppContext,
) {
    cx.update(gpui_kit::init);
    let dir = TempDir::new("requests-metrics");
    let data = sources(&dir);
    let mut rows: Vec<_> = (0..62)
        .map(|i| ledger_row(&beijing(noon_ms(), i), "alpha", "ok", &format!("{i:032x}")))
        .collect();
    rows[60]["duration_ms"] = json!(null);
    rows[61]["duration_ms"] = json!(7100);
    rows[61]["status"] = json!("upstream_unavailable");
    write_rows(&data.ledger, &rows);
    let (mut window, page, _) = open_page(cx, services(&dir), data);
    refresh(&mut window, &page);
    window.update(|window, cx| {
        assert_eq!(window.find("requests-status").label(), Some("本页 60 条"));
        let cards = page.read(cx).kpi_cards();
        assert_eq!(
            cards
                .iter()
                .map(|card| card.label.as_str())
                .collect::<Vec<_>>(),
            ["请求总数", "失败请求", "平均耗时", "首字耗时", "输出速度"]
        );
        assert_eq!(cards[0].value, "62");
        assert_eq!(cards[1].value, "1");
        assert_eq!(cards[2].value, "1100 ms");
        assert!(cards[2].detail.contains("61"));
        assert_eq!(
            window.find("requests-kpi-duration").label(),
            Some("平均耗时")
        );
        assert!(window.find("requests-model-speeds").visible());
        assert_eq!(
            window.find("requests-trend-title").label(),
            Some("请求趋势")
        );
    });
    click(&mut window, "requests-result-menu");
    click(&mut window, "requests-result-failed");
    render(&mut window);
    window.update(|_, cx| assert_eq!(page.read(cx).kpi_cards()[2].value, "7100 ms"));
}

#[gpui_kit::test]
fn sorted_request_opens_its_own_recorded_timeline(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = TempDir::new("request-timeline");
    let data = sources(&dir);
    let now = noon_ms();
    let mut earlier = ledger_row(&beijing(now, 2), "alpha", "ok", REQUEST_B);
    earlier["desktop_trace"] = json!([{"at":now-120500,"event":"sent"},{"at":now-120800,"event":"received"},{"at":now-120000,"event":"finished"}]);
    earlier["stream"] = json!(true);
    write_rows(
        &data.ledger,
        &[
            ledger_row(&beijing(now, 1), "beta", "ok", REQUEST_A),
            earlier,
        ],
    );
    let (mut window, page, _) = open_page(cx, services(&dir), data);
    refresh(&mut window, &page);
    click(&mut window, "requests-sort-1");
    render(&mut window);
    click(&mut window, "requests-row-0");
    render(&mut window);
    window.update(|window, cx| {
        assert_eq!(page.read(cx).detail_request_id(), Some(REQUEST_B));
        let detail = window.find("requests-drawer-metrics");
        let text = detail.label().unwrap();
        assert!(
            text.contains("流式") && text.contains("请求时间线"),
            "{text}"
        );
        assert!(text.find("收到请求").unwrap() < text.find("发往上游").unwrap());
        assert!(text.contains("请求结束") && !text.contains("排队等待"));
    });
}

#[gpui_kit::test]
fn request_source_distinguishes_unmarked_rows_from_daily_and_tests(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = TempDir::new("request-source");
    let data = sources(&dir);
    let mut rows = Vec::new();
    for (i, source) in ["daily", "speed_test", "context_probe", "legacy"]
        .iter()
        .enumerate()
    {
        let mut row = ledger_row(
            &beijing(noon_ms(), i as i64),
            source,
            "ok",
            &format!("{i:032x}"),
        );
        if i < 3 {
            row["request_source"] = json!(source);
        }
        row["usage_source"] = json!("upstream");
        rows.push(row);
    }
    write_rows(&data.ledger, &rows);
    let (mut window, page, _) = open_page(cx, services(&dir), data);
    refresh(&mut window, &page);
    for (name, count) in [
        ("requests-source-test", 2),
        ("requests-source-daily", 1),
        ("requests-source-all", 4),
    ] {
        click(&mut window, "requests-source-menu");
        window.update(|w, cx| w.click(name, cx));
        window.cx.run_until_parked();
        render(&mut window);
        assert_eq!(window.update(|_, cx| page.read(cx).rows().len()), count);
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CaptureLogInterleave {
    None,
    ShowBody,
    ConfirmDelete,
}

fn click_capture_action(
    w: &mut VisualTestContext,
    page: &Entity<RequestsPage>,
    action: &'static str,
    interleave: CaptureLogInterleave,
    target: CaptureLogInterleave,
) {
    w.update(|window, cx| {
        window.click(action, cx);
        if interleave == target {
            page.update(cx, |page, cx| page.reread_detail_logs(cx));
        }
    });
    render(w);
}

fn temporary_body_privacy(cx: &mut TestAppContext, interleave: CaptureLogInterleave) {
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;
    use std::sync::atomic::{AtomicUsize, Ordering};
    cx.update(gpui_kit::init);
    cx.update(|cx| cx.set_reduce_motion(true));
    let dir = TempDir::new("requests-body-privacy");
    let services = services(&dir);
    let sources = sources(&dir);
    let now = noon_ms();
    write_rows(
        &sources.ledger,
        &[ledger_row(&beijing(now, 1), "alpha", "ok", REQUEST_A)],
    );
    let control = um_desktop::gateway::ensure_control_token(&services.paths.control_token).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    services.set_port(listener.local_addr().unwrap().port());
    let calls = Arc::new(AtomicUsize::new(0));
    let count = calls.clone();
    let worker = std::thread::spawn(move || {
        for (index, method) in ["GET", "DELETE", "GET", "GET"].into_iter().enumerate() {
            desktop_identity::prove(&listener, control.expose());
            let mut stream = desktop_identity::accept(&listener);
            stream
                .set_read_timeout(Some(Duration::from_secs(4)))
                .unwrap();
            let mut lines = BufReader::new(&stream).lines().map(Result::unwrap);
            assert_eq!(
                lines.next().unwrap(),
                format!("{method} /admin/desktop/capture/requests/{REQUEST_A} HTTP/1.1")
            );
            for line in lines {
                if line.is_empty() {
                    break;
                }
            }
            let body = if index == 2 {
                json!({"error":{"code":"capture_not_found","message":"Capture record not found"}})
            } else if index == 3 {
                json!({"error":{"code":"unavailable","message":"synthetic-private-error"}})
            } else if method == "GET" {
                json!({
                    "version":1,"id":REQUEST_A,"created_at_ms":now-60000,"finished_at_ms":now,
                    "path":"/v1/chat/completions","protocol":"chat","model":"alpha",
                    "request_format":"json","response_format":"sse","response_status":200,
                    "request_body":"合成问题","response_body":"合成片段","state":"truncated",
                    "request_truncated":false,"response_truncated":true
                })
            } else {
                json!({"id":REQUEST_A,"deleted":true})
            }
            .to_string();
            count.fetch_add(1, Ordering::SeqCst);
            let status = match index {
                2 => "404 Not Found",
                3 => "500 Internal Server Error",
                _ => "200 OK",
            };
            write!(stream,"HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len()).unwrap();
        }
    });
    let (mut w, page, _) = open_page(cx, services, sources);
    refresh(&mut w, &page);
    click(&mut w, "requests-row-0");
    render(&mut w);
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    click_capture_action(
        &mut w,
        &page,
        "request-show-body",
        interleave,
        CaptureLogInterleave::ShowBody,
    );
    w.update(|w, _| {
        let text = w.find("request-body-text").label().unwrap().to_owned();
        assert!(text.contains("合成问题") && text.contains("合成片段"));
        assert!(w
            .find("request-body-state")
            .label()
            .unwrap()
            .contains("截断"));
    });
    click(&mut w, "request-delete-body");
    click(&mut w, "request-cancel-delete");
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    click(&mut w, "request-delete-body");
    click_capture_action(
        &mut w,
        &page,
        "request-confirm-delete",
        interleave,
        CaptureLogInterleave::ConfirmDelete,
    );
    w.update(|w, _| {
        assert!(w.try_find("request-body-text").is_none());
        assert!(w
            .find("request-body-message")
            .label()
            .unwrap()
            .contains("已删除"));
    });
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    for label in ["本条请求没有可用的临时正文", "读取临时正文失败"] {
        click(&mut w, "request-show-body");
        render(&mut w);
        w.update(|w, _| {
            let shown = w.find("request-body-message").label().unwrap().to_owned();
            assert!(shown.contains(label), "{shown}");
            assert!(!shown.contains("synthetic-private-error"));
            assert!(w.try_find("request-body-text").is_none());
        });
    }
    assert_eq!(calls.load(Ordering::SeqCst), 4);
    worker.join().unwrap();
}

#[gpui_kit::test]
fn temporary_body_is_explicit_and_deletion_needs_confirmation(cx: &mut TestAppContext) {
    temporary_body_privacy(cx, CaptureLogInterleave::None);
}

#[gpui_kit::test]
fn body_read_survives_a_log_reread_in_the_same_frame(cx: &mut TestAppContext) {
    temporary_body_privacy(cx, CaptureLogInterleave::ShowBody);
}

#[gpui_kit::test]
fn body_deletion_survives_a_log_reread_in_the_same_frame(cx: &mut TestAppContext) {
    temporary_body_privacy(cx, CaptureLogInterleave::ConfirmDelete);
}

#[gpui_kit::test]
fn active_filters_survive_collapsing_and_can_be_removed_one_at_a_time(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = TempDir::new("request-filter-actions");
    let data = sources(&dir);
    write_rows(
        &data.ledger,
        &[
            ledger_row(
                &beijing(noon_ms(), 1),
                "alpha",
                "upstream_unavailable",
                REQUEST_A,
            ),
            ledger_row(&beijing(noon_ms(), 2), "beta", "ok", REQUEST_B),
        ],
    );
    let (mut window, page, _) = open_page(cx, services(&dir), data);
    refresh(&mut window, &page);
    window.update(|w, _| {
        assert!(w.try_find("requests-result-failed").is_none());
        assert!(w.try_find("requests-keyword").is_none());
        assert!(w.try_find("requests-model-menu").is_none());
        assert_eq!(w.find("requests-filter").label(), Some("筛选请求"));
        assert_eq!(
            w.find("requests-export").label(),
            Some("导出全部筛选结果为 CSV")
        );
        assert_eq!(w.find("requests-refresh").label(), Some("刷新请求列表"));
    });
    click(&mut window, "requests-result-menu");
    click(&mut window, "requests-result-failed");
    render(&mut window);
    click(&mut window, "requests-filter");
    click(&mut window, "requests-model-menu");
    click(&mut window, "requests-model-0");
    render(&mut window);
    click(&mut window, "requests-filter");
    window.update(|w, cx| {
        assert_eq!(page.read(cx).filters().model, "alpha");
        assert!(w.try_find("requests-model-menu").is_none());
        assert_eq!(
            w.find("requests-filter").label(),
            Some("筛选请求，已应用 2 项")
        );
        assert_eq!(
            w.find("requests-remove-model").label(),
            Some("移除模型筛选 alpha")
        );
    });
    click(&mut window, "requests-remove-model");
    render(&mut window);
    window.update(|w, _| {
        assert_eq!(
            w.find("requests-filter").label(),
            Some("筛选请求，已应用 1 项")
        )
    });
    click(&mut window, "requests-search");
    window.update(|w, cx| w.input("alpha", cx));
    render(&mut window);
    click(&mut window, "requests-search");
    window.update(|w, _| {
        assert!(w.try_find("requests-keyword").is_none());
        assert_eq!(
            w.find("requests-remove-keyword").label(),
            Some("移除搜索条件 alpha")
        );
    });
    click(&mut window, "requests-clear-filters");
    render(&mut window);
    window.update(|w, cx| {
        assert_eq!(page.read(cx).rows().len(), 2);
        assert_eq!(w.find("requests-filter").label(), Some("筛选请求"));
        assert!(w.try_find("requests-clear-filters").is_none());
    });
    click(&mut window, "requests-search");
    window.update(|w, cx| w.input("beta", cx));
    render(&mut window);
    window.update(|w, cx| {
        assert_eq!(page.read(cx).filters().keyword, "beta");
        assert!(w.try_find("requests-search-clear").is_some());
    });
    click(&mut window, "requests-search-clear");
    render(&mut window);
    window.update(|w, cx| {
        assert_eq!(page.read(cx).rows().len(), 2);
        assert!(w.try_find("requests-search-clear").is_none());
        w.click("requests-refresh", cx);
        assert_eq!(w.find("requests-refresh").label(), Some("正在刷新请求列表"));
        assert_eq!(w.find("requests-export").disabled(), Some(true));
    });
    render(&mut window);
    window.update(|w, _| assert_eq!(w.find("requests-refresh").label(), Some("刷新请求列表")));
}
