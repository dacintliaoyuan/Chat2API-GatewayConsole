//! Request-page 加载更早: append older rows under the current filters, keep the
//! displayed rows and scroll position, and let the disabled 加载更早 name the end
//! of history instead of a second hint beside it.
//!
//! The tests drive the same public seam the window uses: `read_requests` reads one
//! page from the ledger and `RequestNav` owns the page anchor and the separate
//! 加载更早 cursor. The page-level 较新/较早 navigation stays independent.

mod common;

use std::collections::HashSet;

use chrono::DateTime;
use std::path::Path;

use serde_json::{json, Value};
use um_desktop::usage::{
    read_requests, Coverage, Range, ReadingView, RequestChart, RequestFilters, RequestNav,
    RequestPage, RequestReadOutcome, RequestRow, RequestSummary,
};

fn time(text: &str) -> i64 {
    DateTime::parse_from_rfc3339(text)
        .unwrap()
        .timestamp_millis()
}

fn write_rows(path: &Path, rows: &[Value]) {
    let lines = rows
        .iter()
        .map(|row| format!("{row}\n"))
        .collect::<String>();
    std::fs::write(path, lines).unwrap();
}

fn ledger_row(at: &str, request_id: &str) -> Value {
    json!({
        "time": at,
        "service": "chat2api",
        "model": "fixture-model",
        "stream": false,
        "status": "ok",
        "input_tokens": 10,
        "output_tokens": 2,
        "cached_input_tokens": 0,
        "cache_report_status": "reported",
        "reasoning_tokens": 0,
        "total_tokens": 12,
        "estimated": false,
        "duration_ms": 900,
        "usage_source": "upstream",
        "protocol": "chat",
        "key_id": null,
        "request_id": request_id,
        "attribution": "absent",
    })
}

fn usage_row(key: &str, at: &str) -> RequestRow {
    RequestRow {
        source: "来源未知".into(),
        speed_raw: None,
        tokens_raw: None,
        timeline: Vec::new(),
        stream: None,
        at_ms: None,
        first_ms: None,
        duration_ms: None,
        key: key.into(),
        request_id: None,
        at: at.into(),
        model: "fixture-model".into(),
        result: "成功".into(),
        input: ReadingView {
            value: Some("10".into()),
            note: None,
        },
        output: ReadingView {
            value: Some("2".into()),
            note: None,
        },
        duration: "900 ms".into(),
        first_token: "100 ms".into(),
        detail: String::new(),
        http_status: Some("200".into()),
        error_code: None,
        error_message: None,
        cache_read: Default::default(),
        reasoning: Default::default(),
        first_token_note: None,
        speed: Default::default(),
        speed_basis: "整次平均，含等待".into(),
        retries: Some(Vec::new()),
    }
}

fn page(rows: Vec<RequestRow>, earlier: Option<String>, coverage: Coverage) -> RequestPage {
    RequestPage {
        rows,
        earlier,
        coverage,
        message: String::new(),
        summary: RequestSummary::default(),
        model_speeds: Vec::new(),
        chart: RequestChart::default(),
        models: Vec::new(),
    }
}

fn first_page_and_older(ledger: &Path, now: i64) -> (RequestPage, RequestPage) {
    let first = read_requests(ledger, Range::Today, None, 0, "", None, now);
    let cursor = first.earlier.clone().expect("65 rows need a second page");
    let older = read_requests(
        ledger,
        Range::Today,
        None,
        0,
        "",
        Some(cursor.as_str()),
        now,
    );
    (first, older)
}

fn filters(needle: &str) -> RequestFilters {
    RequestFilters {
        source: Default::default(),
        range: Range::Today,
        model: String::new(),
        result: 0,
        keyword: needle.into(),
    }
}

fn load_page(nav: &mut RequestNav, page: RequestPage) {
    let first = nav.query(filters(""), 1000);
    assert_eq!(first.snapshot().cursor, None);
    nav.finish(&first, page).expect("first response accepted");
}

#[test]
fn loading_earlier_appends_older_rows_after_the_displayed_ones() {
    let tmp = common::TempDir::new("load-earlier-append");
    let ledger = tmp.path().join("usage.jsonl");
    let rows = (0..65)
        .map(|minute| {
            ledger_row(
                &format!("2026-11-20T{:02}:{:02}:00+08:00", minute / 60, minute % 60),
                &format!("{minute:032x}"),
            )
        })
        .collect::<Vec<_>>();
    write_rows(&ledger, &rows);
    let now = time("2026-11-20T19:00:00+08:00");
    let (first, mut older) = first_page_and_older(&ledger, now);
    assert_eq!(first.rows.len(), 60);
    assert_eq!(older.rows.len(), 5);

    let mut nav = RequestNav::default();
    let initial = nav.query(filters(""), now);
    nav.finish(&initial, first.clone()).unwrap();
    let append = nav.append().unwrap();
    assert_eq!(append.snapshot().now, initial.snapshot().now);
    assert_eq!(append.snapshot().filters, initial.snapshot().filters);
    assert_eq!(append.snapshot().cursor, first.earlier);
    assert!(
        nav.append().is_none(),
        "a duplicate click must not start a new read"
    );
    // A moved ledger can return a row that is already on screen.
    older.rows.insert(0, first.rows.last().unwrap().clone());

    assert_eq!(
        nav.finish(&append, older),
        Some(RequestReadOutcome::Appended { added: 5 }),
    );
    assert_eq!(nav.rows().len(), 65);
    let keys = nav
        .rows()
        .iter()
        .map(|row| &row.key)
        .collect::<HashSet<_>>();
    assert_eq!(keys.len(), 65, "the appended rows must not repeat");
    assert!(nav.rows().windows(2).all(|pair| pair[0].at >= pair[1].at));
    assert!(nav.append().is_none(), "the history ended");
    assert_eq!(nav.page(1).unwrap().snapshot().cursor, first.earlier);
}

#[test]
fn an_empty_older_page_keeps_the_rows_and_reports_no_more() {
    let mut nav = RequestNav::default();
    let rows = vec![
        usage_row("key-a", "11-20 00:02:00"),
        usage_row("key-b", "11-20 00:01:00"),
    ];
    load_page(
        &mut nav,
        page(rows.clone(), Some("page-cursor".into()), Coverage::Complete),
    );
    let append = nav.append().unwrap();

    assert_eq!(
        nav.finish(&append, page(Vec::new(), None, Coverage::Empty)),
        Some(RequestReadOutcome::HistoryEnd),
    );
    assert_eq!(nav.rows(), rows);
    assert!(nav.append().is_none(), "the history ended");
    assert_eq!(
        nav.page(1).unwrap().snapshot().cursor.as_deref(),
        Some("page-cursor"),
        "较早 keeps its own cursor"
    );
}

#[test]
fn a_new_filter_invalidates_late_append_and_holds_previous_results_until_retry_succeeds() {
    let mut nav = RequestNav::default();
    let mut before = page(
        vec![usage_row("key-a", "11-20 00:01:00")],
        Some("old-cursor".into()),
        Coverage::Complete,
    );
    before.summary.request_failed = "6".into();
    before.summary.request_failed_count = Some(6);
    before.chart.models.push("old-model".into());
    load_page(&mut nav, before.clone());
    let append = nav.append().unwrap();
    let selected = nav.open_detail("key-a").unwrap();

    let mut changed_filters = filters("new");
    changed_filters.range = Range::Week;
    changed_filters.result = 2;
    changed_filters.model = "beta".into();
    nav.defer_query();
    assert_eq!(
        nav.finish(
            &append,
            page(
                vec![usage_row("late", "11-19 00:01:00")],
                Some("late-cursor".into()),
                Coverage::Complete,
            )
        ),
        None,
        "a history response finishing during the debounce must be ignored"
    );
    let query = nav.query(changed_filters.clone(), 2000);
    assert_eq!(query.snapshot().cursor, None);
    assert_eq!(nav.current_page(), Some(&before));
    assert_eq!(nav.selected_request(), Some("key-a"));
    assert!(nav.page(1).is_none());
    assert!(nav.append().is_none());

    let mut failure = page(Vec::new(), None, Coverage::Unavailable);
    failure.message = "账本暂时无法读取".into();
    assert_eq!(
        nav.finish(&query, failure),
        Some(RequestReadOutcome::Failed("账本暂时无法读取".into())),
    );
    assert_eq!(nav.current_page(), Some(&before));
    assert!(nav.accepts_detail(&selected));
    assert_eq!(nav.navigation(), (false, false, false));
    assert!(nav.page(1).is_none());
    assert!(nav.append().is_none());
    assert!(
        nav.refresh(3000).is_none(),
        "auto refresh must leave retry available"
    );

    let retry = nav.retry().unwrap();
    assert_eq!(retry.snapshot(), query.snapshot());
    assert_eq!(
        nav.finish(&query, before),
        None,
        "only the newer read may commit"
    );
    let mut replacement = page(
        vec![
            usage_row("key-a", "11-20 00:01:00"),
            usage_row("new", "11-19 00:01:00"),
        ],
        Some("new-cursor".into()),
        Coverage::Complete,
    );
    replacement.summary.request_failed = "2".into();
    replacement.summary.request_failed_count = Some(2);
    replacement.chart.models.push("beta".into());
    assert_eq!(
        nav.finish(&retry, replacement.clone()),
        Some(RequestReadOutcome::Replaced {
            reset_scroll: false
        }),
    );
    assert_eq!(nav.current_page(), Some(&replacement));
    assert!(nav.accepts_detail(&selected));
    assert_eq!(nav.navigation(), (false, true, true));
    let append = nav.append().unwrap();
    assert_eq!(append.snapshot().filters, changed_filters);
    assert_eq!(append.snapshot().now, 2000);
    assert_eq!(append.snapshot().cursor.as_deref(), Some("new-cursor"));
}

#[test]
fn a_page_read_restarts_loading_earlier_from_that_page() {
    let mut nav = RequestNav::default();
    load_page(
        &mut nav,
        page(
            vec![usage_row("key-a", "11-20 00:02:00")],
            Some("page-1".into()),
            Coverage::Complete,
        ),
    );
    let next = nav.page(1).unwrap();
    assert_eq!(next.snapshot().cursor.as_deref(), Some("page-1"));
    assert_eq!(nav.rows()[0].key, "key-a");
    assert_eq!(
        nav.finish(
            &next,
            page(
                vec![usage_row("key-c", "11-20 00:00:00")],
                Some("page-2".into()),
                Coverage::Complete,
            )
        ),
        Some(RequestReadOutcome::Replaced { reset_scroll: true }),
    );
    assert_eq!(nav.rows()[0].key, "key-c");
    assert_eq!(
        nav.append().unwrap().snapshot().cursor.as_deref(),
        Some("page-2")
    );
}

#[test]
fn loading_earlier_without_a_cursor_keeps_the_rows() {
    let mut nav = RequestNav::default();
    load_page(
        &mut nav,
        page(
            vec![usage_row("key-a", "11-20 00:01:00")],
            None,
            Coverage::Complete,
        ),
    );
    assert!(nav.append().is_none());
    assert_eq!(nav.rows().len(), 1);
}

#[test]
fn a_failed_earlier_read_keeps_the_rows_and_the_cursor_for_retry() {
    let mut nav = RequestNav::default();
    let rows = vec![usage_row("key-a", "11-20 00:02:00")];
    load_page(
        &mut nav,
        page(rows.clone(), Some("next-page".into()), Coverage::Complete),
    );
    let append = nav.append().unwrap();
    let mut failed = page(Vec::new(), None, Coverage::Unavailable);
    failed.message = "无法读取本实例账本".into();
    assert_eq!(
        nav.finish(&append, failed),
        Some(RequestReadOutcome::Failed("无法读取本实例账本".into())),
    );
    assert_eq!(nav.rows(), rows);
    let retry = nav.retry().unwrap();
    assert_eq!(retry.snapshot(), append.snapshot());
    assert_eq!(
        nav.finish(
            &retry,
            page(
                vec![usage_row("key-b", "11-20 00:01:00")],
                None,
                Coverage::Complete,
            )
        ),
        Some(RequestReadOutcome::Appended { added: 1 }),
    );
    assert_eq!(
        nav.rows()
            .iter()
            .map(|row| row.key.as_str())
            .collect::<Vec<_>>(),
        ["key-a", "key-b"]
    );
}

#[test]
fn a_reopened_detail_rejects_an_older_read_for_the_same_key() {
    let mut nav = RequestNav::default();
    let before = page(
        vec![usage_row("key-a", "11-20 00:01:00")],
        None,
        Coverage::Complete,
    );
    load_page(&mut nav, before);
    let original = nav.open_detail("key-a").unwrap();
    nav.close_detail();
    let reopened = nav.open_detail("key-a").unwrap();
    assert!(!nav.accepts_detail(&original));
    assert!(nav.accepts_detail(&reopened));
    let excluded = nav.query(filters("other"), 2000);
    assert!(
        nav.accepts_detail(&reopened),
        "a pending read keeps the detail"
    );
    nav.finish(&excluded, page(Vec::new(), None, Coverage::Empty))
        .unwrap();
    assert_eq!(nav.selected_request(), None);
    assert!(!nav.accepts_detail(&reopened));
    assert!(
        nav.open_detail("key-a").is_none(),
        "the accepted result no longer has the row"
    );
}
