mod common;

use std::path::Path;

use chrono::DateTime;
use serde_json::{json, Value};
use um_desktop::tail::read_tail;
use um_desktop::usage::{
    export_request_rows_with_cancel, export_requests_csv, export_requests_csv_with_cancel,
    export_usage_csv, keep_previous_on_failure, read_request_logs, read_requests,
    read_scoped_requests, read_usage, request_detail, scoped_usage, write_export_with_cancel,
    Coverage, ExportCancel, ExportError, ModelUsage, Range, RequestFilters, RequestLogs,
    RequestLogsState, RequestNav, RequestReadOutcome, RequestRow, RequestSource, RequestSummary,
};

const REQUEST: &str = "f314e7d8c7526367baec95ac155b6406";
const OTHER_REQUEST: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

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

fn row(at: &str, status: &str, input: u64, output: u64) -> Value {
    json!({
        "time": at,
        "service": "chat2api",
        "model": "fixture-model",
        "status": status,
        "input_tokens": input,
        "output_tokens": output,
        "usage_source": "upstream",
        "duration_ms": 1200,
        "request_id": REQUEST,
    })
}

fn ledger_row(
    at: &str,
    status: &str,
    model: &str,
    stream: bool,
    protocol: &str,
    input: u64,
    output: u64,
    request_id: &str,
) -> Value {
    json!({
        "time": at,
        "service": "chat2api",
        "model": model,
        "stream": stream,
        "status": status,
        "input_tokens": input,
        "output_tokens": output,
        "cached_input_tokens": 0,
        "cache_report_status": "reported",
        "reasoning_tokens": 0,
        "total_tokens": input + output,
        "estimated": false,
        "duration_ms": 900,
        "usage_source": "upstream",
        "protocol": protocol,
        "key_id": null,
        "request_id": request_id,
        "attribution": "absent",
    })
}

fn failed_row(at: &str, model: &str, request_id: &str) -> Value {
    json!({
        "time": at,
        "service": "chat2api",
        "model": model,
        "stream": false,
        "status": "upstream_unavailable",
        "input_tokens": 0,
        "output_tokens": 0,
        "cached_input_tokens": 0,
        "cache_report_status": "unreported",
        "reasoning_tokens": 0,
        "total_tokens": 0,
        "estimated": false,
        "duration_ms": 900,
        "usage_source": "none",
        "protocol": "chat",
        "key_id": null,
        "request_id": request_id,
        "attribution": "absent",
    })
}

#[test]
fn known_retry_cost_agrees_across_overview_diagnostics_and_model_series() {
    let tmp = common::TempDir::new("usage-retry-totals");
    let ledger = tmp.path().join("usage.jsonl");
    write_rows(
        &ledger,
        &[
            row(
                "2026-11-20T10:00:00+08:00",
                "upstream_transient_retried",
                5,
                0,
            ),
            row("2026-11-20T10:00:05+08:00", "ok", 100, 20),
        ],
    );
    let now = time("2026-11-20T19:00:00+08:00");
    let overview = read_usage(&ledger, Range::Today, now);
    let page = read_requests(&ledger, Range::Today, None, 0, "", None, now);
    let hour = &page.chart.points[10];
    assert_eq!(overview.token_total, "125");
    assert_eq!(overview.request_total, "1");
    assert_eq!(page.rows.len(), 1);
    assert_eq!(page.rows[0].tokens_raw, Some(125));
    assert_eq!(page.summary.token_total, "125");
    assert_eq!(page.summary.request_total, "1");
    assert_eq!(page.summary.duration_samples, 1);
    assert_eq!(hour.token_count, Some(125));
    assert_eq!(hour.request_count, Some(1));
    assert_eq!(hour.models.len(), 1);
    assert_eq!(hour.models[0].tokens, Some(125));
    assert_eq!(hour.models[0].requests, Some(1));
}

#[test]
fn a_retry_before_the_hour_boundary_keeps_its_cost_but_adds_no_request() {
    let tmp = common::TempDir::new("usage-retry-hours");
    let ledger = tmp.path().join("usage.jsonl");
    write_rows(
        &ledger,
        &[
            row("2026-11-20T10:00:01+08:00", "ok", 100, 20),
            row(
                "2026-11-20T09:59:59+08:00",
                "upstream_transient_retried",
                5,
                0,
            ),
        ],
    );
    let now = time("2026-11-20T19:00:00+08:00");
    let overview = read_usage(&ledger, Range::Today, now);
    let page = read_requests(&ledger, Range::Today, None, 0, "", None, now);
    for (hour, tokens, requests) in [(9, 5, 0), (10, 120, 1)] {
        let point = &page.chart.points[hour];
        assert_eq!(overview.buckets[hour].token_count, Some(tokens));
        assert_eq!(point.token_count, Some(tokens));
        assert_eq!(point.request_count, Some(requests));
        assert_eq!(point.models[0].tokens, Some(tokens));
        assert_eq!(point.models[0].requests, Some(requests));
    }
    assert_eq!(page.chart.points[9].speed_count, None);
    assert_eq!(page.summary.token_total_exact, Some(125));
}

#[test]
fn one_real_ledger_supplies_calendar_buckets_and_logical_request_counts() {
    let tmp = common::TempDir::new("usage");
    let ledger = tmp.path().join("usage.jsonl");
    write_rows(
        &ledger,
        &[
            row("2026-11-19T23:59:59+08:00", "ok", 500, 4),
            row(
                "2026-11-20T00:01:00+08:00",
                "upstream_transient_retried",
                3,
                0,
            ),
            row("2026-11-20T00:02:00+08:00", "ok", 4_300_000_000, 6),
        ],
    );
    let now = time("2026-11-20T19:00:00+08:00");
    let today = read_usage(&ledger, Range::Today, now);
    assert_eq!(today.coverage, Coverage::Complete);
    assert_eq!(today.buckets.len(), 24);
    assert_eq!(today.buckets[0].label, "00:00");
    assert_eq!(today.buckets[0].tokens, "43 亿");
    assert_eq!(today.buckets[0].requests, "1");
    assert_eq!(today.buckets[0].token_count, Some(4_300_000_009));
    assert_eq!(today.buckets[0].request_count, Some(1));
    assert_eq!(today.token_total, "43 亿");
    assert_eq!(today.request_total, "1");
    let week = read_usage(&ledger, Range::Week, now);
    assert_eq!(week.buckets.len(), 7);
    assert_eq!(week.buckets.last().unwrap().label, "2026-11-20");
    assert_eq!(week.token_total, "43 亿");
    assert_eq!(week.request_total, "2");
    assert_eq!(read_usage(&ledger, Range::Month, now).buckets.len(), 30);
}

#[test]
fn usage_by_model_is_sparse_per_bucket_and_keeps_retry_tokens_without_extra_requests() {
    let tmp = common::TempDir::new("usage-by-model");
    let ledger = tmp.path().join("usage.jsonl");
    let mut legacy = row("2026-11-20T10:00:00+08:00", "ok", 30, 0);
    legacy["model"] = json!("beta");
    legacy.as_object_mut().unwrap().remove("output_tokens");
    let mut missing = failed_row("2026-11-20T10:05:00+08:00", "gamma", OTHER_REQUEST);
    missing["model"] = json!("gamma");
    write_rows(
        &ledger,
        &[
            row("2026-11-20T09:00:00+08:00", "ok", 100, 20),
            row(
                "2026-11-20T09:05:00+08:00",
                "upstream_transient_retried",
                5,
                0,
            ),
            legacy,
            missing,
        ],
    );
    let now = time("2026-11-20T19:00:00+08:00");
    let today = read_usage(&ledger, Range::Today, now);

    assert_eq!(today.coverage, Coverage::Complete);
    assert_eq!(today.buckets.len(), 24);
    assert_eq!(today.by_model.len(), today.buckets.len());
    assert!(today.by_model[0].is_empty());
    assert_eq!(today.by_model[9].len(), 1);
    assert_eq!(today.by_model[9][0].model, "fixture-model");
    assert_eq!(today.by_model[9][0].tokens, "125");
    assert_eq!(today.by_model[9][0].token_count, Some(125));
    assert_eq!(today.by_model[9][0].requests, "1");
    assert_eq!(today.by_model[9][0].request_count, Some(1));
    assert_eq!(today.by_model[10].len(), 2);
    assert_eq!(today.by_model[10][0].model, "beta");
    assert_eq!(today.by_model[10][0].tokens, "≥ 30");
    assert_eq!(
        today.by_model[10][0].token_kind,
        um_desktop::usage::AmountKind::AtLeast
    );
    assert_eq!(
        today.by_model[10][0].request_kind,
        um_desktop::usage::AmountKind::Reported
    );
    assert_eq!(today.by_model[10][0].token_count, Some(30));
    assert_eq!(today.by_model[10][0].requests, "1");
    assert_eq!(today.by_model[10][0].request_count, Some(1));
    assert_eq!(today.by_model[10][1].model, "gamma");
    assert_eq!(today.by_model[10][1].tokens, "—");
    assert_eq!(today.by_model[10][1].token_count, None);
    assert_eq!(today.by_model[10][1].requests, "1");
    assert_eq!(today.by_model[10][1].request_count, Some(1));
    assert!(today.by_model[11].is_empty());
    assert_eq!(today.by_model.iter().map(Vec::len).sum::<usize>(), 3);
    assert!(today.by_model.iter().all(|models| {
        let mut names = models
            .iter()
            .map(|model| model.model.as_str())
            .collect::<Vec<_>>();
        names.sort();
        let len = names.len();
        names.dedup();
        names.len() == len
    }));
    for index in [9, 10] {
        let bucket = &today.buckets[index];
        let models = &today.by_model[index];
        assert_eq!(
            models
                .iter()
                .filter_map(|model| model.token_count)
                .sum::<i64>(),
            bucket.token_count.unwrap()
        );
        assert_eq!(
            models
                .iter()
                .filter_map(|model| model.request_count)
                .sum::<i64>(),
            bucket.request_count.unwrap()
        );
    }
    assert_eq!(today.token_total, "≥ 155");
    assert_eq!(today.request_total, "3");
}

#[test]
fn usage_by_model_groups_unknown_models_and_preserves_estimated_readings() {
    let tmp = common::TempDir::new("usage-by-model-unknown");
    let ledger = tmp.path().join("usage.jsonl");
    let mut estimated = ledger_row(
        "2026-11-20T12:00:00+08:00",
        "ok",
        "alpha",
        false,
        "chat",
        3,
        7,
        REQUEST,
    );
    estimated["estimated"] = json!(true);
    let mut missing_model = ledger_row(
        "2026-11-20T12:05:00+08:00",
        "ok",
        "",
        false,
        "chat",
        4,
        6,
        OTHER_REQUEST,
    );
    missing_model.as_object_mut().unwrap().remove("model");
    let mut empty_model = ledger_row(
        "2026-11-20T12:10:00+08:00",
        "ok",
        "",
        false,
        "chat",
        1,
        1,
        "33333333333333333333333333333333",
    );
    empty_model["model"] = json!("");
    write_rows(&ledger, &[estimated, missing_model, empty_model]);

    let today = read_usage(&ledger, Range::Today, time("2026-11-20T19:00:00+08:00"));

    assert_eq!(today.by_model.len(), today.buckets.len());
    assert!(today.by_model[0].is_empty());
    assert_eq!(today.by_model[12].len(), 2);
    let alpha = &today.by_model[12][0];
    let unknown = &today.by_model[12][1];
    let _: &ModelUsage = alpha;
    assert_eq!(alpha.model, "alpha");
    assert_eq!(alpha.tokens, "约 10");
    assert_eq!(alpha.token_count, Some(10));
    assert_eq!(alpha.requests, "1");
    assert_eq!(alpha.request_count, Some(1));
    assert_eq!(unknown.model, "unknown");
    assert_eq!(unknown.tokens, "12");
    assert_eq!(unknown.token_count, Some(12));
    assert_eq!(unknown.requests, "2");
    assert_eq!(unknown.request_count, Some(2));
    assert_eq!(today.buckets[12].tokens, "约 22");
    assert_eq!(today.buckets[12].request_count, Some(3));
}

#[test]
fn usage_by_model_marks_partial_ledger_readings_as_lower_bounds() {
    let tmp = common::TempDir::new("usage-by-model-partial");
    let ledger = tmp.path().join("usage.jsonl");
    let rows = [
        ledger_row(
            "2026-11-20T09:00:00+08:00",
            "ok",
            "alpha",
            false,
            "chat",
            100,
            20,
            REQUEST,
        ),
        ledger_row(
            "2026-11-20T09:10:00+08:00",
            "ok",
            "beta",
            false,
            "chat",
            30,
            5,
            OTHER_REQUEST,
        ),
    ];
    let mut content = rows
        .iter()
        .map(|row| format!("{row}\n"))
        .collect::<String>();
    content.push_str("{bad JSON\n");
    std::fs::write(&ledger, content).unwrap();

    let today = read_usage(&ledger, Range::Today, time("2026-11-20T19:00:00+08:00"));

    assert_eq!(today.coverage, Coverage::Partial);
    assert_eq!(today.by_model.len(), today.buckets.len());
    assert!(today.by_model[0].is_empty());
    assert_eq!(today.by_model[9].len(), 2);
    assert_eq!(today.by_model[9][0].model, "alpha");
    assert_eq!(today.by_model[9][0].tokens, "≥ 120");
    assert_eq!(today.by_model[9][0].token_count, Some(120));
    assert_eq!(today.by_model[9][0].requests, "≥ 1");
    assert_eq!(today.by_model[9][0].request_count, Some(1));
    assert_eq!(today.by_model[9][1].model, "beta");
    assert_eq!(today.by_model[9][1].tokens, "≥ 35");
    assert_eq!(today.by_model[9][1].token_count, Some(35));
    assert_eq!(today.by_model[9][1].requests, "≥ 1");
    assert_eq!(today.by_model[9][1].request_count, Some(1));
    assert!(today.by_model[10].is_empty());
    assert_eq!(today.buckets[9].tokens, "≥ 155");
    assert_eq!(today.buckets[9].request_count, Some(2));
    assert_eq!(today.token_total, "≥ 155");
    assert_eq!(today.request_total, "≥ 2");
}

#[test]
fn usage_by_model_respects_request_source_and_retention_filters() {
    let tmp = common::TempDir::new("usage-by-model-source");
    let ledger = tmp.path().join("usage.jsonl");
    let mut daily = ledger_row(
        "2026-11-20T09:00:00+08:00",
        "ok",
        "daily-model",
        false,
        "chat",
        10,
        5,
        "10000000000000000000000000000001",
    );
    daily["request_source"] = json!("daily");
    let mut speed = ledger_row(
        "2026-11-20T09:05:00+08:00",
        "ok",
        "speed-model",
        false,
        "chat",
        20,
        5,
        "10000000000000000000000000000002",
    );
    speed["request_source"] = json!("speed_test");
    let mut probe = ledger_row(
        "2026-11-20T09:10:00+08:00",
        "ok",
        "probe-model",
        false,
        "chat",
        30,
        5,
        "10000000000000000000000000000003",
    );
    probe["request_source"] = json!("context_probe");
    let legacy = ledger_row(
        "2026-11-20T09:15:00+08:00",
        "ok",
        "legacy-model",
        false,
        "chat",
        40,
        5,
        "10000000000000000000000000000004",
    );
    let mut hidden = ledger_row(
        "2026-11-20T09:20:00+08:00",
        "ok",
        "hidden-model",
        false,
        "chat",
        50,
        5,
        "10000000000000000000000000000005",
    );
    hidden["request_source"] = json!("daily");
    hidden["desktop_retained"] = json!("requests");
    let mut visible = ledger_row(
        "2026-11-20T09:25:00+08:00",
        "ok",
        "visible-model",
        false,
        "chat",
        60,
        5,
        "10000000000000000000000000000006",
    );
    visible["request_source"] = json!("daily");
    visible["desktop_retained"] = json!("usage");
    write_rows(&ledger, &[daily, speed, probe, legacy, hidden, visible]);

    let now = time("2026-11-20T19:00:00+08:00");
    let all = scoped_usage(&ledger, Range::Today, now, RequestSource::All);
    assert_eq!(all.coverage, Coverage::Complete);
    assert_eq!(all.scanned, 5);
    assert_eq!(all.by_model[9].len(), 5);
    assert_eq!(
        all.by_model[9]
            .iter()
            .map(|model| (model.model.as_str(), model.token_count, model.request_count))
            .collect::<Vec<_>>(),
        vec![
            ("daily-model", Some(15), Some(1)),
            ("legacy-model", Some(45), Some(1)),
            ("probe-model", Some(35), Some(1)),
            ("speed-model", Some(25), Some(1)),
            ("visible-model", Some(65), Some(1)),
        ]
    );
    assert_eq!(all.token_total, "185");
    assert_eq!(all.request_total, "5");

    let daily = scoped_usage(&ledger, Range::Today, now, RequestSource::Daily);
    assert_eq!(daily.scanned, 2);
    assert_eq!(daily.by_model[9].len(), 2);
    assert_eq!(
        daily.by_model[9]
            .iter()
            .map(|model| (model.model.as_str(), model.token_count, model.request_count))
            .collect::<Vec<_>>(),
        vec![
            ("daily-model", Some(15), Some(1)),
            ("visible-model", Some(65), Some(1))
        ]
    );
    assert_eq!(daily.token_total, "80");
    assert_eq!(daily.request_total, "2");

    let test = scoped_usage(&ledger, Range::Today, now, RequestSource::Test);
    assert_eq!(test.scanned, 2);
    assert_eq!(test.by_model[9].len(), 2);
    assert_eq!(
        test.by_model[9]
            .iter()
            .map(|model| (model.model.as_str(), model.token_count, model.request_count))
            .collect::<Vec<_>>(),
        vec![
            ("probe-model", Some(35), Some(1)),
            ("speed-model", Some(25), Some(1))
        ]
    );
    assert_eq!(test.token_total, "60");
    assert_eq!(test.request_total, "2");
}

#[test]
fn usage_by_model_follows_beijing_calendar_and_rolling_windows() {
    let tmp = common::TempDir::new("usage-by-model-windows");
    let ledger = tmp.path().join("usage.jsonl");
    write_rows(
        &ledger,
        &[
            ledger_row(
                "2026-11-16T15:59:59.999Z",
                "ok",
                "before",
                false,
                "chat",
                20,
                3,
                "10000000000000000000000000000001",
            ),
            ledger_row(
                "2026-11-16T16:00:00Z",
                "ok",
                "midnight",
                false,
                "chat",
                10,
                2,
                "10000000000000000000000000000002",
            ),
            ledger_row(
                "2026-11-17T10:00:00+08:00",
                "ok",
                "morning",
                false,
                "chat",
                30,
                4,
                "10000000000000000000000000000003",
            ),
        ],
    );
    let now = time("2026-11-17T12:00:00+08:00");

    let today = read_usage(&ledger, Range::Today, now);
    assert_eq!(today.by_model.len(), today.buckets.len());
    assert_eq!(today.buckets.len(), 24);
    assert_eq!(today.buckets[0].label, "00:00");
    assert_eq!(today.by_model[0].len(), 1);
    assert_eq!(today.by_model[0][0].model, "midnight");
    assert_eq!(today.by_model[0][0].token_count, Some(12));
    assert_eq!(today.by_model[0][0].request_count, Some(1));
    assert!(today.by_model[9].is_empty());
    assert_eq!(today.by_model[10].len(), 1);
    assert_eq!(today.by_model[10][0].model, "morning");
    assert_eq!(today.by_model[10][0].token_count, Some(34));
    assert!(today.by_model[23].is_empty());
    assert_eq!(today.token_total, "46");
    assert_eq!(today.request_total, "2");

    let yesterday = read_usage(&ledger, Range::Yesterday, now);
    assert_eq!(yesterday.by_model.len(), yesterday.buckets.len());
    assert_eq!(yesterday.buckets.len(), 24);
    assert!(yesterday.by_model[0].is_empty());
    assert_eq!(yesterday.by_model[23].len(), 1);
    assert_eq!(yesterday.by_model[23][0].model, "before");
    assert_eq!(yesterday.by_model[23][0].token_count, Some(23));
    assert_eq!(yesterday.by_model[23][0].request_count, Some(1));
    assert_eq!(yesterday.token_total, "23");
    assert_eq!(yesterday.request_total, "1");

    let rolling = read_usage(&ledger, Range::Day, now);
    assert_eq!(rolling.by_model.len(), rolling.buckets.len());
    assert_eq!(rolling.buckets.len(), 24);
    assert_eq!(rolling.buckets[11].label, "23:00");
    assert_eq!(rolling.by_model[11][0].model, "before");
    assert_eq!(rolling.by_model[11][0].token_count, Some(23));
    assert_eq!(rolling.by_model[12][0].model, "midnight");
    assert_eq!(rolling.by_model[12][0].token_count, Some(12));
    assert_eq!(rolling.by_model[22][0].model, "morning");
    assert_eq!(rolling.by_model[22][0].token_count, Some(34));
    assert!(rolling.by_model[0].is_empty());
    assert_eq!(rolling.token_total, "69");
    assert_eq!(rolling.request_total, "3");

    let week = read_usage(&ledger, Range::Week, now);
    assert_eq!(week.by_model.len(), week.buckets.len());
    assert_eq!(week.buckets.len(), 7);
    assert_eq!(week.buckets[5].label, "2026-11-16");
    assert_eq!(week.by_model[5].len(), 1);
    assert_eq!(week.by_model[5][0].model, "before");
    assert_eq!(week.by_model[5][0].token_count, Some(23));
    assert_eq!(week.by_model[6].len(), 2);
    assert_eq!(week.by_model[6][0].model, "midnight");
    assert_eq!(week.by_model[6][1].model, "morning");
    assert!(week.by_model[0].is_empty());
    assert_eq!(week.token_total, "69");
    assert_eq!(week.request_total, "3");

    let all = read_usage(&ledger, Range::All, now);
    assert_eq!(all.by_model.len(), all.buckets.len());
    assert_eq!(all.buckets.len(), 2);
    assert_eq!(all.buckets[0].label, "2026-11-16");
    assert_eq!(all.by_model[0].len(), 1);
    assert_eq!(all.by_model[0][0].model, "before");
    assert_eq!(all.by_model[0][0].token_count, Some(23));
    assert_eq!(all.buckets[1].label, "2026-11-17");
    assert_eq!(all.by_model[1].len(), 2);
    assert_eq!(all.by_model[1][0].model, "midnight");
    assert_eq!(all.by_model[1][1].model, "morning");
    assert_eq!(all.token_total, "69");
    assert_eq!(all.request_total, "3");
}

#[test]
fn usage_failure_keeps_previous_by_model_and_export_stays_unchanged() {
    let tmp = common::TempDir::new("usage-by-model-failure-export");
    let ledger = tmp.path().join("usage.jsonl");
    write_rows(
        &ledger,
        &[
            ledger_row(
                "2026-11-20T09:00:00+08:00",
                "ok",
                "alpha",
                false,
                "chat",
                100,
                20,
                REQUEST,
            ),
            ledger_row(
                "2026-11-20T10:00:00+08:00",
                "ok",
                "beta",
                false,
                "chat",
                30,
                5,
                OTHER_REQUEST,
            ),
        ],
    );
    let now = time("2026-11-20T19:00:00+08:00");
    let previous = read_usage(&ledger, Range::Today, now);
    assert_eq!(previous.coverage, Coverage::Complete);
    assert_eq!(previous.by_model[9].len(), 1);
    assert_eq!(previous.by_model[9][0].model, "alpha");
    assert_eq!(previous.by_model[10].len(), 1);
    assert_eq!(previous.by_model[10][0].model, "beta");

    let failed = read_usage(tmp.path(), Range::Today, now);
    assert_eq!(failed.coverage, Coverage::Unavailable);
    assert_eq!(failed.buckets.len(), 24);
    assert_eq!(failed.by_model.len(), failed.buckets.len());
    assert!(failed.by_model.iter().all(Vec::is_empty));
    assert_eq!(failed.token_total, "—");
    let kept = keep_previous_on_failure(&previous, failed);
    assert_eq!(kept.buckets, previous.buckets);
    assert_eq!(kept.by_model, previous.by_model);
    assert_eq!(kept.by_model.len(), kept.buckets.len());
    assert_eq!(kept.token_total, previous.token_total);
    assert_eq!(kept.request_total, previous.request_total);
    assert_eq!(kept.coverage, Coverage::Unavailable);
    assert!(kept.message.starts_with("刷新失败："), "{}", kept.message);

    let missing = read_usage(&tmp.path().join("missing.jsonl"), Range::Today, now);
    assert_eq!(missing.coverage, Coverage::Empty);
    assert_eq!(missing.by_model.len(), missing.buckets.len());
    assert!(missing.by_model.iter().all(Vec::is_empty));
    assert_eq!(missing.token_total, "—");

    let empty_ledger = tmp.path().join("empty.jsonl");
    std::fs::write(&empty_ledger, "").unwrap();
    let empty = read_usage(&empty_ledger, Range::Today, now);
    assert_eq!(empty.coverage, Coverage::Empty);
    assert_eq!(empty.by_model.len(), empty.buckets.len());
    assert!(empty.by_model.iter().all(Vec::is_empty));
    assert_eq!(empty.token_total, "0");
    assert_ne!(empty.message, missing.message);

    let out = tmp.path().join("usage.csv");
    let message = export_usage_csv(&ledger, Range::Today, now, &out).expect("export usage");
    assert!(message.contains("已导出今天的"), "{message}");
    let csv = std::fs::read_to_string(&out).unwrap();
    assert!(csv.starts_with("时间,Token,请求数\n"), "{csv}");
    assert_eq!(csv.lines().count(), 25, "{csv}");
    assert!(csv.lines().any(|line| line == "09:00,120,1"), "{csv}");
    assert!(csv.lines().any(|line| line == "10:00,35,1"), "{csv}");
    assert!(!csv.contains("alpha"), "{csv}");
    assert!(!csv.contains("beta"), "{csv}");
}

#[test]
fn missing_empty_partial_and_unreadable_ledgers_are_distinct() {
    let tmp = common::TempDir::new("usage-states");
    let ledger = tmp.path().join("usage.jsonl");
    let now = time("2026-11-20T19:00:00+08:00");
    let missing = read_usage(&ledger, Range::Today, now);
    assert_eq!(missing.coverage, Coverage::Empty);
    assert_eq!(missing.token_total, "—");
    std::fs::write(&ledger, "").unwrap();
    let empty = read_usage(&ledger, Range::Today, now);
    assert_eq!(empty.coverage, Coverage::Empty);
    assert_eq!(empty.token_total, "0");
    assert_ne!(empty.message, missing.message);
    let ok = row("2026-11-20T00:02:00+08:00", "ok", 12, 3);
    std::fs::write(&ledger, format!("{ok}\n{{bad JSON\n")).unwrap();
    let partial = read_usage(&ledger, Range::Today, now);
    assert_eq!(partial.coverage, Coverage::Partial);
    assert_eq!(partial.token_total, "≥ 15");
    assert_eq!(
        read_usage(tmp.path(), Range::Today, now).coverage,
        Coverage::Unavailable
    );
}

#[test]
fn interrupted_without_usage_is_not_a_zero_speed_sample() {
    let dir = common::TempDir::new("interrupted-no-speed");
    let path = dir.path().join("usage.jsonl");
    let at = "2026-12-15T10:20:00+08:00";
    let now = time("2026-12-15T12:00:00+08:00");
    let mut interrupted = failed_row(at, "lotus-chat", REQUEST);
    interrupted["status"] = json!("cancelled");
    interrupted["stream"] = json!(true);
    interrupted["request_source"] = json!("daily");
    interrupted["estimated"] = json!(true);
    interrupted["duration_ms"] = json!(17_066);
    write_rows(&path, &[interrupted.clone()]);
    let read = || read_requests(&path, Range::Today, None, 0, "", None, now);
    let page = read();
    assert_eq!(page.summary.request_total, "1");
    assert_eq!(page.rows[0].result, "已取消");
    assert_eq!(page.rows[0].duration_ms, Some(17_066));
    assert_eq!(page.summary.cards()[4].value, "—");
    assert_eq!(page.model_speeds[0].speed, "—");
    assert_eq!(page.chart.points[10].speed_count, None);
    assert_eq!(page.rows[0].speed_raw, None);
    assert!(request_detail(&page.rows[0], None)
        .body
        .contains("速度  不可用"));

    // 合计仅使用有输出读数的样本，取消行仍属于所选范围。
    let mut valid = ledger_row(at, "ok", "lotus-chat", true, "chat", 80, 18, OTHER_REQUEST);
    valid["duration_ms"] = json!(1000);
    write_rows(&path, &[interrupted, valid.clone()]);
    let mixed = read();
    assert_eq!(mixed.summary.request_total, "2");
    assert_eq!(mixed.summary.speed, "约 18.0");
    assert_eq!(mixed.model_speeds[0].speed, "约 18.0");
    assert_eq!(mixed.chart.points[10].speed_count, Some(18.0));

    // 明确报告输出零个 Token 时，零速是真实读数。
    valid["output_tokens"] = json!(0);
    valid["total_tokens"] = json!(80);
    write_rows(&path, &[valid]);
    let zero = read();
    assert_eq!(zero.summary.speed, "0.0");
    assert_eq!(zero.rows[0].speed_raw, Some(0));
    assert_eq!(zero.model_speeds[0].speed, "0.0");
    assert_eq!(zero.chart.points[10].speed_count, Some(0.0));
}

#[test]
fn fractional_first_token_averages_remain_visible_in_totals_and_per_model() {
    let tmp = common::TempDir::new("fractional-first-token");
    let path = tmp.path().join("usage.jsonl");
    let now = "2026-11-20T12:00:00+08:00";
    let mut a = ledger_row(now, "ok", "alpha", true, "chat", 3, 7, REQUEST);
    let mut b = ledger_row(now, "ok", "alpha", true, "chat", 3, 7, OTHER_REQUEST);
    a["first_token_ms"] = json!(130);
    b["first_token_ms"] = json!(131);
    write_rows(&path, &[a, b]);
    let page = read_requests(&path, Range::Today, None, 0, "", None, time(now));
    assert_eq!(page.summary.first_token, "130.5 ms");
    assert_eq!(page.model_speeds[0].first_token, "130.5 ms");
}

#[test]
fn request_page_keeps_summary_model_speeds_chart_and_first_token_across_the_page() {
    let tmp = common::TempDir::new("usage-analytics");
    let ledger = tmp.path().join("usage.jsonl");
    let rows = (0..70)
        .map(|index| {
            let model = if index % 2 == 0 { "alpha" } else { "beta" };
            json!({
                "time": format!(
                    "2026-11-20T{:02}:{:02}:00+08:00",
                    10 + index / 60,
                    index % 60
                ),
                "service": "chat2api",
                "model": model,
                "stream": true,
                "status": "ok",
                "input_tokens": 10,
                "output_tokens": 10,
                "cached_input_tokens": 2,
                "cache_report_status": "reported",
                "reasoning_tokens": 0,
                "total_tokens": 20,
                "estimated": false,
                "duration_ms": 1000,
                "first_token_ms": 100,
                "usage_source": "upstream",
                "protocol": "chat",
                "key_id": null,
                "request_id": format!("{index:032x}"),
                "attribution": "absent",
            })
        })
        .collect::<Vec<_>>();
    write_rows(&ledger, &rows);
    let now = time("2026-11-20T19:00:00+08:00");
    let page = read_requests(&ledger, Range::Today, None, 0, "", None, now);
    assert_eq!(page.rows.len(), 60, "the page still holds 60 rows");
    assert_eq!(page.summary.token_total, "1,400");
    assert_eq!(page.summary.request_total, "70");
    assert_eq!(page.summary.token_total_exact, Some(1_400));
    assert_eq!(page.summary.request_total_exact, Some(70));
    assert_eq!(page.summary.cache_hit_rate, "20.0%");
    assert_eq!(page.summary.speed, "10.0");
    assert_eq!(page.summary.first_token, "100 ms");
    assert_eq!(page.model_speeds.len(), 2);
    assert_eq!(page.model_speeds[0].model, "alpha");
    assert_eq!(page.model_speeds[0].requests, "35");
    assert_eq!(page.model_speeds[0].output, "350");
    assert_eq!(page.model_speeds[0].speed, "10.0");
    assert_eq!(page.model_speeds[0].first_token, "100 ms");
    assert_eq!(page.model_speeds[1].model, "beta");
    assert_eq!(page.chart.models, ["alpha", "beta"]);
    assert_eq!(page.chart.points.len(), 24);
    let ten = &page.chart.points[10];
    assert_eq!(ten.label, "10:00");
    assert_eq!(ten.token_count, Some(1200));
    assert_eq!(ten.request_count, Some(60));
    assert_eq!(ten.speed_count, Some(10.0));
    assert_eq!(ten.models.len(), 2);
    assert_eq!(page.rows[0].first_token, "100 ms");
}

fn request_filters(range: Range) -> RequestFilters {
    RequestFilters {
        source: Default::default(),
        range,
        model: String::new(),
        result: 0,
        keyword: String::new(),
    }
}

fn request_page_with_cursor(cursor: Option<&str>) -> um_desktop::usage::RequestPage {
    um_desktop::usage::RequestPage {
        rows: Vec::new(),
        earlier: cursor.map(str::to_owned),
        coverage: Coverage::Complete,
        message: String::new(),
        summary: RequestSummary::default(),
        model_speeds: Vec::new(),
        chart: Default::default(),
        models: Vec::new(),
    }
}

#[test]
fn only_a_successfully_applied_filter_can_be_exported() {
    let mut nav = RequestNav::default();
    let first = nav.query(request_filters(Range::Today), 1000);
    nav.finish(&first, request_page_with_cursor(Some("more")))
        .unwrap();
    assert_eq!(
        nav.export_snapshot(),
        Some((request_filters(Range::Today), 1000))
    );
    let append = nav.append().unwrap();
    nav.defer_query();
    assert!(
        nav.export_snapshot().is_none(),
        "输入暂未提交时不能导出旧列表"
    );
    let next = nav.query(request_filters(Range::Week), 2000);
    assert!(nav
        .finish(&append, request_page_with_cursor(None))
        .is_none());
    assert!(nav.export_snapshot().is_none(), "旧追加返回不应开启导出");
    let mut failed = request_page_with_cursor(None);
    failed.coverage = Coverage::Unavailable;
    nav.finish(&next, failed).unwrap();
    assert!(
        nav.export_snapshot().is_none(),
        "新筛选读取失败时保留旧表但不能导出"
    );
    let retry = nav.retry().unwrap();
    assert!(nav.export_snapshot().is_none());
    nav.finish(&retry, request_page_with_cursor(None)).unwrap();
    assert_eq!(
        nav.export_snapshot(),
        Some((request_filters(Range::Week), 2000))
    );
}

#[test]
fn refreshing_the_first_request_page_still_issues_a_request() {
    let mut nav = RequestNav::default();
    assert!(
        nav.refresh(1000).is_none(),
        "no page has been loaded, so there is nothing to refresh"
    );
    let first = nav.query(request_filters(Range::Day), 1000);
    nav.finish(&first, request_page_with_cursor(None)).unwrap();
    let refresh = nav.refresh(2000).unwrap();
    assert_eq!(refresh.snapshot().cursor, None);
    assert_eq!(refresh.snapshot().now, 2000);
    assert_eq!(refresh.snapshot().filters, first.snapshot().filters);
    nav.finish(&refresh, request_page_with_cursor(None))
        .unwrap();
    assert!(nav.page(-1).is_none());
}

#[test]
fn paging_and_refresh_keep_the_page_stack_at_a_fresh_snapshot_time() {
    let mut nav = RequestNav::default();
    let query = nav.query(request_filters(Range::All), 1000);
    nav.finish(&query, request_page_with_cursor(Some("cursor-1")))
        .unwrap();
    let next = nav.page(1).unwrap();
    assert_eq!(next.snapshot().cursor.as_deref(), Some("cursor-1"));
    nav.finish(&next, request_page_with_cursor(Some("cursor-2")))
        .unwrap();
    let next = nav.page(1).unwrap();
    assert_eq!(next.snapshot().cursor.as_deref(), Some("cursor-2"));
    nav.finish(&next, request_page_with_cursor(None)).unwrap();

    let refresh = nav.refresh(2000).unwrap();
    assert_eq!(refresh.snapshot().cursor.as_deref(), Some("cursor-2"));
    assert_eq!(refresh.snapshot().now, 2000);
    nav.finish(&refresh, request_page_with_cursor(None))
        .unwrap();
    let previous = nav.page(-1).unwrap();
    assert_eq!(previous.snapshot().cursor.as_deref(), Some("cursor-1"));
    assert_eq!(previous.snapshot().now, 2000);
    nav.finish(&previous, request_page_with_cursor(Some("cursor-2")))
        .unwrap();
    let previous = nav.page(-1).unwrap();
    assert_eq!(
        previous.snapshot().cursor,
        None,
        "the first page has no cursor"
    );
    nav.finish(&previous, request_page_with_cursor(Some("cursor-1")))
        .unwrap();
    assert!(nav.page(-1).is_none(), "the first page has no newer page");
}

#[test]
fn refresh_today_across_beijing_midnight_uses_the_new_day() {
    let mut nav = RequestNav::default();
    let query = nav.query(
        request_filters(Range::Today),
        time("2026-11-17T23:59:59+08:00"),
    );
    nav.finish(&query, request_page_with_cursor(Some("previous-day")))
        .unwrap();
    let next = nav.page(1).unwrap();
    nav.finish(&next, request_page_with_cursor(None)).unwrap();

    let midnight = time("2026-11-18T00:00:00+08:00");
    let refresh = nav.refresh(midnight).unwrap();
    assert_eq!(refresh.snapshot().cursor, None);
    assert_eq!(refresh.snapshot().now, midnight);
    nav.finish(&refresh, request_page_with_cursor(None))
        .unwrap();
    assert!(nav.page(-1).is_none());
}

#[test]
fn request_metric_cards_include_first_token_and_keep_missing_as_a_dash() {
    let summary = RequestSummary {
        first_token: "120 ms".into(),
        ..RequestSummary::default()
    };
    let cards = summary.cards();
    assert_eq!(cards.len(), 5);
    assert_eq!(cards[4].label, "首字耗时");
    assert_eq!(cards[4].value, "120 ms");
    assert_eq!(cards[4].detail, "请求开始到首个输出");

    let missing = RequestSummary::default().cards();
    assert_eq!(missing[4].value, "—");
}

#[test]
fn partial_ledger_failed_lower_bound_zero_stays_muted() {
    let tmp = common::TempDir::new("usage-partial-failed-lower-bound");
    let ledger = tmp.path().join("usage.jsonl");
    let mut unknown_status = row("2026-11-20T10:00:00+08:00", "ok", 10, 2);
    unknown_status["status"] = Value::Null;
    std::fs::write(&ledger, format!("{unknown_status}\n{{broken\n")).unwrap();

    let now = time("2026-11-20T19:00:00+08:00");
    let page = read_requests(&ledger, Range::Today, None, 0, "", None, now);
    assert_eq!(page.coverage, Coverage::Partial);
    assert_eq!(page.summary.request_failed, "≥ 0");

    let cards = page.summary.cards();
    assert_eq!(cards[1].value, "1");
    assert_eq!(cards[1].detail, "失败 ≥ 0 · 共 1");
    assert_eq!(
        cards[1].detail_tone, 0,
        "a zero lower bound is not a real failure"
    );

    let diagnostics = page.summary.diagnostics();
    assert_eq!(diagnostics[1].value, "≥ 0");
    assert_eq!(
        diagnostics[1].detail_tone, 0,
        "diagnostics must keep the same raw-value tone"
    );
}

#[test]
fn failed_count_tone_uses_raw_numeric_value_and_preserves_display() {
    let cases = [
        (None, "—", 0),
        (Some(0), "0", 0),
        (Some(0), "约 0", 0),
        (Some(0), "≥ 0", 0),
        (Some(1), "1", 2),
        (Some(3), "约 3", 2),
        (Some(1), "≥ 1", 2),
        (Some(12_000), "1.2 万", 2),
        (Some(120_000_000), "1.2 亿", 2),
    ];
    for (raw, display, expected_tone) in cases {
        let summary = RequestSummary {
            request_failed: display.into(),
            request_failed_count: raw,
            ..RequestSummary::default()
        };
        let cards = summary.cards();
        assert_eq!(cards[1].detail, format!("失败 {display}"));
        assert_eq!(
            cards[1].detail_tone, expected_tone,
            "cards: {display} / {raw:?}"
        );

        let diagnostics = summary.diagnostics();
        assert_eq!(diagnostics[1].value, display);
        assert_eq!(
            diagnostics[1].detail_tone, expected_tone,
            "diagnostics: {display} / {raw:?}"
        );
    }

    let large = RequestSummary {
        request_total: "123 万".into(),
        request_total_exact: Some(1_234_567),
        request_failed: "1.2 万".into(),
        request_failed_count: Some(12_000),
        ..RequestSummary::default()
    };
    let cards = large.cards();
    assert_eq!(cards[1].value, "123 万");
    assert_eq!(cards[1].detail, "失败 1.2 万 · 共 1,234,567");
    assert_eq!(cards[1].detail_tone, 2);
    let diagnostics = large.diagnostics();
    assert_eq!(diagnostics[1].value, "1.2 万");
    assert_eq!(diagnostics[1].detail, "失败 1.2 万 · 共 1,234,567");
    assert_eq!(diagnostics[1].detail_tone, 2);
}

#[test]
fn the_output_speed_card_keeps_the_unit_out_of_its_detail_line() {
    let summary = RequestSummary {
        speed: "38.6".into(),
        speed_note: "Token/秒 · 整次平均".into(),
        ..RequestSummary::default()
    };
    let card = &summary.cards()[3];
    assert_eq!(card.value, "38.6 Token/秒");
    assert!(
        !card.detail.contains("Token/秒"),
        "the value already carries the unit: {}",
        card.detail
    );

    let fallback = RequestSummary {
        speed: "38.6".into(),
        speed_note: String::new(),
        ..RequestSummary::default()
    };
    let card = &fallback.cards()[3];
    assert!(!card.detail.contains("Token/秒"), "{}", card.detail);
}

#[test]
fn request_detail_shows_first_token_or_a_dash_for_legacy_rows() {
    let tmp = common::TempDir::new("usage-first-token");
    let ledger = tmp.path().join("usage.jsonl");
    write_rows(&ledger, &[row("2026-11-20T00:01:00+08:00", "ok", 8, 2)]);
    let now = time("2026-11-20T19:00:00+08:00");
    let page = read_requests(&ledger, Range::Today, None, 0, "", None, now);
    let request = &page.rows[0];
    assert_eq!(request.first_token, "—");
    let detail = request_detail(request, None).body;
    assert!(
        detail.contains("首字耗时  不可用（账本没有记录首字耗时，不推算）"),
        "{detail}"
    );
    assert_eq!(page.summary.first_token, "—");
}

#[test]
fn diagnostics_search_page_and_link_only_matches_for_this_request() {
    let tmp = common::TempDir::new("usage-requests");
    let ledger = tmp.path().join("usage.jsonl");
    let log = tmp.path().join("gateway.log");
    let mut records = (0..61)
        .map(|minute| {
            row(
                &format!("2026-11-20T{:02}:{:02}:00+08:00", minute / 60, minute % 60),
                "ok",
                8,
                2,
            )
        })
        .collect::<Vec<_>>();
    records.push(row(
        "2026-11-20T00:00:01+08:00",
        "upstream_transient_retried",
        2,
        0,
    ));
    write_rows(&ledger, &records);
    write_rows(
        &log,
        &[
            json!({"time": "2026-11-20T00:01:00+08:00", "request_id": REQUEST, "event": "request_summary", "status": "ok", "authorization": "secret-must-not-escape"}),
            json!({"time": "2026-11-20T00:01:00+08:00", "request_id": "f1111111111111111111111111111111", "event": "other"}),
        ],
    );
    let now = time("2026-11-20T19:00:00+08:00");
    let first = read_requests(&ledger, Range::Today, None, 1, "FIXTURE-MODEL", None, now);
    assert_eq!(first.rows.len(), 60);
    let next = read_requests(
        &ledger,
        Range::Today,
        None,
        1,
        "FIXTURE-MODEL",
        first.earlier.as_deref(),
        now,
    );
    assert_eq!(next.rows.len(), 1);
    assert!(next.earlier.is_none());
    // These 61 rows reuse an ID. The single physical retry still cost only 2 tokens.
    for page in [&first, &next] {
        assert_eq!(page.summary.request_total_exact, Some(61));
        assert_eq!(page.summary.token_total_exact, Some(612));
        assert_eq!(page.chart.points[0].token_count, Some(602));
        assert_eq!(page.chart.points[1].token_count, Some(10));
    }
    let request = &next.rows[0];
    assert_eq!(request.at, "11-20 00:00:00");
    assert_eq!(request.request_id.as_deref(), Some(REQUEST));
    assert_eq!(request.duration, "1200 ms");
    assert!(request.detail.contains("物理重试 1 次"));
    let related = read_request_logs(&log, request.request_id.as_deref(), now);
    assert_eq!(related.lines.len(), 1);
    assert!(!related.lines[0].contains("secret-must-not-escape"));
    assert_eq!(
        read_requests(&ledger, Range::Today, None, 2, "", None, now).coverage,
        Coverage::Empty
    );
}

#[test]
fn success_failure_stream_and_embeddings_rows_are_counted_from_the_ledger() {
    let tmp = common::TempDir::new("usage-shapes");
    let ledger = tmp.path().join("usage.jsonl");
    write_rows(
        &ledger,
        &[
            ledger_row(
                "2026-11-20T00:01:00+08:00",
                "ok",
                "um-chat",
                false,
                "chat",
                100,
                20,
                REQUEST,
            ),
            failed_row("2026-11-20T00:02:00+08:00", "um-chat", OTHER_REQUEST),
            ledger_row(
                "2026-11-20T00:03:00+08:00",
                "ok",
                "um-chat",
                true,
                "chat",
                40,
                10,
                "22222222222222222222222222222222",
            ),
            ledger_row(
                "2026-11-20T00:04:00+08:00",
                "ok",
                "text-embedding-3-small",
                false,
                "embeddings",
                7,
                0,
                "33333333333333333333333333333333",
            ),
        ],
    );
    let now = time("2026-11-20T19:00:00+08:00");
    let today = read_usage(&ledger, Range::Today, now);
    assert_eq!(today.coverage, Coverage::Complete);
    assert_eq!(today.buckets[0].label, "00:00");
    assert_eq!(today.buckets[0].tokens, "≥ 177");
    assert_eq!(today.buckets[0].requests, "4");
    assert_eq!(today.token_total, "≥ 177");
    assert_eq!(today.request_total, "4");
    assert_eq!(today.buckets[0].token_count, Some(177));
    assert_eq!(today.buckets[0].request_count, Some(4));

    let page = read_requests(&ledger, Range::Today, None, 0, "", None, now);
    assert_eq!(page.rows.len(), 4);
    assert_eq!(
        page.rows.iter().filter(|row| row.result == "成功").count(),
        3
    );
    assert_eq!(
        page.rows.iter().filter(|row| row.result == "失败").count(),
        1
    );
    assert!(page
        .rows
        .iter()
        .any(|row| row.model == "text-embedding-3-small"));
}

#[test]
fn range_switches_keep_ledger_bucket_counts_labels_and_totals() {
    let tmp = common::TempDir::new("usage-ranges");
    let ledger = tmp.path().join("usage.jsonl");
    write_rows(
        &ledger,
        &[
            ledger_row(
                "2026-11-20T00:01:00+08:00",
                "ok",
                "um-chat",
                false,
                "chat",
                10,
                2,
                REQUEST,
            ),
            ledger_row(
                "2026-11-19T23:59:00+08:00",
                "ok",
                "um-chat",
                false,
                "chat",
                20,
                4,
                OTHER_REQUEST,
            ),
            ledger_row(
                "2026-11-15T12:00:00+08:00",
                "ok",
                "um-chat",
                false,
                "chat",
                30,
                6,
                "22222222222222222222222222222222",
            ),
            ledger_row(
                "2026-11-10T12:00:00+08:00",
                "ok",
                "um-chat",
                false,
                "chat",
                40,
                8,
                "33333333333333333333333333333333",
            ),
            ledger_row(
                "2026-10-20T12:00:00+08:00",
                "ok",
                "um-chat",
                false,
                "chat",
                50,
                10,
                "44444444444444444444444444444444",
            ),
        ],
    );
    let now = time("2026-11-20T19:00:00+08:00");
    let today = read_usage(&ledger, Range::Today, now);
    assert_eq!(today.buckets.len(), 24);
    assert_eq!(today.buckets[0].label, "00:00");
    assert_eq!(today.token_total, "12");
    assert_eq!(today.request_total, "1");

    let day = read_usage(&ledger, Range::Day, now);
    assert_eq!(day.buckets.len(), 24);
    assert_eq!(day.buckets.first().unwrap().label, "19:00");
    assert_eq!(day.buckets.last().unwrap().label, "18:00");
    assert_eq!(day.token_total, "36");
    assert_eq!(day.request_total, "2");

    let week = read_usage(&ledger, Range::Week, now);
    assert_eq!(week.buckets.len(), 7);
    assert_eq!(week.buckets.first().unwrap().label, "2026-11-14");
    assert_eq!(week.buckets.last().unwrap().label, "2026-11-20");
    assert_eq!(week.buckets.last().unwrap().tokens, today.token_total);
    assert_eq!(week.buckets.last().unwrap().requests, today.request_total);
    assert_eq!(week.token_total, "72");
    assert_eq!(week.request_total, "3");

    let month = read_usage(&ledger, Range::Month, now);
    assert_eq!(month.buckets.len(), 30);
    assert_eq!(month.buckets.first().unwrap().label, "2026-10-22");
    assert_eq!(month.buckets.last().unwrap().label, "2026-11-20");
    assert_eq!(month.buckets.last().unwrap().tokens, today.token_total);
    assert_eq!(month.token_total, "120");
    assert_eq!(month.request_total, "4");

    let all = read_usage(&ledger, Range::All, now);
    assert_eq!(all.buckets.len(), 32);
    assert_eq!(all.buckets.first().unwrap().label, "2026-10-20");
    assert_eq!(all.buckets.last().unwrap().label, "2026-11-20");
    assert_eq!(all.token_total, "180");
    assert_eq!(all.request_total, "5");
}

#[test]
fn range_indices_match_the_segmented_control_order() {
    assert_eq!(Range::from_index(0), Range::Today);
    assert_eq!(Range::from_index(1), Range::Day);
    assert_eq!(Range::from_index(2), Range::Week);
    assert_eq!(Range::from_index(3), Range::Month);
    assert_eq!(Range::from_index(4), Range::All);
    assert_eq!(Range::from_index(5), Range::Yesterday);
    assert_eq!(Range::from_index(6), Range::Today);
}

#[test]
fn empty_missing_partial_and_unreadable_each_keep_their_own_reason() {
    let tmp = common::TempDir::new("usage-reasons");
    let ledger = tmp.path().join("usage.jsonl");
    let now = time("2026-11-20T19:00:00+08:00");
    let missing = read_usage(&ledger, Range::Today, now);
    assert_eq!(missing.coverage, Coverage::Empty);
    assert_eq!(missing.token_total, "—");
    assert_eq!(missing.request_total, "—");
    assert!(missing.message.contains("尚未生成"));

    std::fs::write(&ledger, "").unwrap();
    let empty = read_usage(&ledger, Range::Today, now);
    assert_eq!(empty.coverage, Coverage::Empty);
    assert_eq!(empty.token_total, "0");
    assert_eq!(empty.request_total, "0");
    assert!(empty.message.contains("没有已记录"));

    let ok = row("2026-11-20T00:02:00+08:00", "ok", 12, 3);
    std::fs::write(&ledger, format!("{ok}\n{{bad JSON\n")).unwrap();
    let partial = read_usage(&ledger, Range::Today, now);
    assert_eq!(partial.coverage, Coverage::Partial);
    assert_eq!(partial.token_total, "≥ 15");
    assert!(partial.message.contains("坏行"));

    let unreadable = read_usage(tmp.path(), Range::Today, now);
    assert_eq!(unreadable.coverage, Coverage::Unavailable);
    assert_eq!(unreadable.token_total, "—");
    assert_eq!(unreadable.request_total, "—");
    assert!(unreadable.message.contains("读取失败"));

    let messages = vec![
        missing.message,
        empty.message,
        partial.message,
        unreadable.message,
    ];
    let mut unique = messages.clone();
    unique.sort();
    unique.dedup();
    assert_eq!(
        unique.len(),
        messages.len(),
        "each state needs its own reason"
    );
}

#[test]
fn mixed_rfc3339_offsets_keep_beijing_filter_order_display_and_export() {
    let tmp = common::TempDir::new("usage-time-compatibility");
    let ledger = tmp.path().join("usage.jsonl");
    write_rows(
        &ledger,
        &[
            ledger_row(
                "2026-11-17T00:00:00+08:00",
                "ok",
                "positive_offset",
                false,
                "chat",
                20,
                2,
                "10000000000000000000000000000001",
            ),
            ledger_row(
                "2026-11-16T16:00:00Z",
                "ok",
                "zulu_same_instant",
                false,
                "chat",
                21,
                2,
                "10000000000000000000000000000002",
            ),
            ledger_row(
                "2026-11-16T21:30:00+05:30",
                "ok",
                "half_hour_same_instant",
                false,
                "chat",
                22,
                2,
                "10000000000000000000000000000003",
            ),
            ledger_row(
                "2026-11-16T12:00:00-04:00",
                "ok",
                "negative_same_instant",
                false,
                "chat",
                23,
                2,
                "10000000000000000000000000000004",
            ),
            ledger_row(
                "2026-11-16T15:59:59.999Z",
                "ok",
                "before_beijing_midnight",
                false,
                "chat",
                24,
                2,
                "10000000000000000000000000000005",
            ),
            ledger_row(
                "2026-11-17T16:00:00Z",
                "ok",
                "after_beijing_midnight",
                false,
                "chat",
                25,
                2,
                "10000000000000000000000000000006",
            ),
            ledger_row(
                "2026-11-01T01:30:00-04:00",
                "ok",
                "dst_fallback_first",
                false,
                "chat",
                26,
                2,
                "10000000000000000000000000000007",
            ),
            ledger_row(
                "2026-11-01T01:30:00-05:00",
                "ok",
                "dst_fallback_second",
                false,
                "chat",
                27,
                2,
                "10000000000000000000000000000008",
            ),
        ],
    );
    let now = time("2026-11-18T12:00:00+08:00");

    let yesterday = read_requests(&ledger, Range::Yesterday, None, 0, "", None, now);
    assert_eq!(yesterday.coverage, Coverage::Complete);
    assert_eq!(yesterday.rows.len(), 4);
    assert_eq!(
        yesterday
            .rows
            .iter()
            .map(|row| row.model.as_str())
            .collect::<std::collections::BTreeSet<_>>(),
        std::collections::BTreeSet::from([
            "half_hour_same_instant",
            "negative_same_instant",
            "positive_offset",
            "zulu_same_instant",
        ])
    );
    assert!(yesterday.rows.iter().all(|row| row.at == "11-17 00:00:00"));
    assert!(yesterday
        .rows
        .iter()
        .all(|row| row.at_ms == Some(1_794_844_800_000)));
    let today = read_requests(&ledger, Range::Today, None, 0, "", None, now);
    assert_eq!(today.rows.len(), 1);
    assert_eq!(today.rows[0].model, "after_beijing_midnight");
    assert_eq!(today.rows[0].at, "11-18 00:00:00");

    let all = read_requests(&ledger, Range::All, None, 0, "", None, now);
    assert_eq!(all.coverage, Coverage::Complete);
    assert_eq!(
        all.rows.len(),
        8,
        "{:?}",
        all.rows
            .iter()
            .map(|row| row.model.as_str())
            .collect::<Vec<_>>()
    );
    let mut ordered_instants = all
        .rows
        .iter()
        .filter_map(|row| row.at_ms)
        .collect::<Vec<_>>();
    ordered_instants.dedup();
    assert_eq!(
        ordered_instants,
        vec![
            1_794_931_200_000,
            1_794_844_800_000,
            1_794_844_799_999,
            1_793_514_600_000,
            1_793_511_000_000,
        ],
        "the page sorts distinct instants newest first; equal-time ties stay unconstrained"
    );

    let rows_by_model = all
        .rows
        .iter()
        .map(|row| (row.model.as_str(), row))
        .collect::<std::collections::BTreeMap<_, _>>();
    assert_eq!(rows_by_model.len(), 8);
    for model in [
        "positive_offset",
        "zulu_same_instant",
        "half_hour_same_instant",
        "negative_same_instant",
    ] {
        assert_eq!(rows_by_model[model].at, "11-17 00:00:00");
        assert_eq!(
            rows_by_model[model].at_ms,
            Some(1_794_844_800_000),
            "{model}"
        );
    }
    assert_eq!(
        rows_by_model["before_beijing_midnight"].at,
        "11-16 23:59:59"
    );
    assert_eq!(
        rows_by_model["before_beijing_midnight"].at_ms,
        Some(1_794_844_799_999)
    );
    assert_eq!(rows_by_model["after_beijing_midnight"].at, "11-18 00:00:00");
    assert_eq!(
        rows_by_model["after_beijing_midnight"].at_ms,
        Some(1_794_931_200_000)
    );
    assert_eq!(rows_by_model["dst_fallback_first"].at, "11-01 13:30:00");
    assert_eq!(
        rows_by_model["dst_fallback_first"].at_ms,
        Some(1_793_511_000_000)
    );
    assert_eq!(rows_by_model["dst_fallback_second"].at, "11-01 14:30:00");
    assert_eq!(
        rows_by_model["dst_fallback_second"].at_ms,
        Some(1_793_514_600_000)
    );

    let filtered = read_requests(
        &ledger,
        Range::All,
        Some("dst_fallback_second"),
        0,
        "",
        None,
        now,
    );
    assert_eq!(filtered.rows.len(), 1);
    assert_eq!(filtered.rows[0].at, "11-01 14:30:00");
    assert_eq!(filtered.rows[0].at_ms, Some(1_793_514_600_000));

    let out = tmp.path().join("requests.csv");
    let message = export_requests_csv(&all.rows, &out).expect("export requests");
    assert!(message.contains("已导出当前筛选 8 条请求"), "{message}");
    let csv = std::fs::read_to_string(&out).unwrap();
    assert_eq!(csv.lines().count(), 9);
    for line in [
        "11-17 00:00:00,positive_offset,成功,—,10000000000000000000000000000001",
        "11-17 00:00:00,zulu_same_instant,成功,—,10000000000000000000000000000002",
        "11-17 00:00:00,half_hour_same_instant,成功,—,10000000000000000000000000000003",
        "11-17 00:00:00,negative_same_instant,成功,—,10000000000000000000000000000004",
        "11-16 23:59:59,before_beijing_midnight,成功,—,10000000000000000000000000000005",
        "11-18 00:00:00,after_beijing_midnight,成功,—,10000000000000000000000000000006",
        "11-01 13:30:00,dst_fallback_first,成功,—,10000000000000000000000000000007",
        "11-01 14:30:00,dst_fallback_second,成功,—,10000000000000000000000000000008",
    ] {
        assert!(
            csv.lines().any(|actual| actual == line),
            "missing CSV line {line:?}\n{csv}"
        );
    }
}

#[test]
fn diagnostics_filter_by_time_result_and_keyword() {
    let tmp = common::TempDir::new("usage-filters");
    let ledger = tmp.path().join("usage.jsonl");
    write_rows(
        &ledger,
        &[
            ledger_row(
                "2026-11-20T00:01:00+08:00",
                "ok",
                "alpha",
                false,
                "chat",
                10,
                2,
                REQUEST,
            ),
            failed_row("2026-11-20T00:02:00+08:00", "beta", OTHER_REQUEST),
            ledger_row(
                "2026-11-15T12:00:00+08:00",
                "ok",
                "alpha",
                false,
                "chat",
                20,
                4,
                "22222222222222222222222222222222",
            ),
            failed_row(
                "2026-11-10T12:00:00+08:00",
                "beta",
                "33333333333333333333333333333333",
            ),
            ledger_row(
                "2026-10-20T12:00:00+08:00",
                "ok",
                "alpha",
                false,
                "chat",
                50,
                10,
                "44444444444444444444444444444444",
            ),
        ],
    );
    let now = time("2026-11-20T19:00:00+08:00");
    assert_eq!(
        read_requests(&ledger, Range::Today, None, 0, "", None, now)
            .rows
            .len(),
        2
    );
    assert_eq!(
        read_requests(&ledger, Range::Day, None, 0, "", None, now)
            .rows
            .len(),
        2
    );
    assert_eq!(
        read_requests(&ledger, Range::Week, None, 0, "", None, now)
            .rows
            .len(),
        3
    );
    assert_eq!(
        read_requests(&ledger, Range::Month, None, 0, "", None, now)
            .rows
            .len(),
        4
    );
    assert_eq!(
        read_requests(&ledger, Range::All, None, 0, "", None, now)
            .rows
            .len(),
        5
    );

    let success = read_requests(&ledger, Range::Month, None, 1, "", None, now);
    assert_eq!(success.rows.len(), 2);
    assert!(success.rows.iter().all(|row| row.result == "成功"));
    let failed = read_requests(&ledger, Range::Month, None, 2, "", None, now);
    assert_eq!(failed.rows.len(), 2);
    assert!(failed.rows.iter().all(|row| row.result == "失败"));
    assert!(failed
        .rows
        .iter()
        .any(|row| row.detail.contains("上游不可用")));

    let by_model = read_requests(&ledger, Range::Month, None, 0, "ALPHA", None, now);
    assert_eq!(by_model.rows.len(), 2);
    let by_request_id = read_requests(
        &ledger,
        Range::Month,
        None,
        0,
        &OTHER_REQUEST[..8],
        None,
        now,
    );
    assert_eq!(by_request_id.rows.len(), 1);
    assert_eq!(
        by_request_id.rows[0].request_id.as_deref(),
        Some(OTHER_REQUEST)
    );
    let no_match = read_requests(&ledger, Range::Month, None, 0, "gamma", None, now);
    assert!(no_match.rows.is_empty());
    assert_eq!(no_match.coverage, Coverage::Empty);
    assert!(no_match.message.contains("没有符合条件"));
}

#[test]
fn refresh_failure_keeps_the_previous_usage_and_request_page() {
    let tmp = common::TempDir::new("usage-refresh-failure");
    let ledger = tmp.path().join("usage.jsonl");
    write_rows(&ledger, &[row("2026-11-20T00:01:00+08:00", "ok", 8, 2)]);
    let now = time("2026-11-20T19:00:00+08:00");
    let previous = read_usage(&ledger, Range::Today, now);
    assert_eq!(previous.coverage, Coverage::Complete);
    assert!(!previous.buckets.is_empty());

    // A directory is unreadable as a ledger, so the refresh fails instead of
    // becoming a legal empty result.
    let failed = read_usage(tmp.path(), Range::Today, now);
    assert_eq!(failed.coverage, Coverage::Unavailable);
    let kept = keep_previous_on_failure(&previous, failed);
    assert_eq!(kept.buckets, previous.buckets);
    assert_eq!(kept.token_total, previous.token_total);
    assert_eq!(kept.request_total, previous.request_total);
    assert!(kept.message.starts_with("刷新失败："), "{}", kept.message);

    let mut nav = RequestNav::default();
    let first = nav.query(request_filters(Range::Today), now);
    let previous_page = first.load(&ledger);
    assert_eq!(previous_page.rows.len(), 1);
    nav.finish(&first, previous_page.clone()).unwrap();
    let refresh = nav.refresh(now).unwrap();
    let failed_page = refresh.load(tmp.path());
    assert_eq!(failed_page.coverage, Coverage::Unavailable);
    assert!(matches!(
        nav.finish(&refresh, failed_page),
        Some(RequestReadOutcome::Failed(_))
    ));
    assert_eq!(nav.current_page(), Some(&previous_page));
}

#[test]
fn request_detail_shows_ledger_fields_and_only_sanitized_events_for_this_request() {
    let tmp = common::TempDir::new("usage-detail");
    let ledger = tmp.path().join("usage.jsonl");
    let log = tmp.path().join("gateway.log");
    write_rows(&ledger, &[row("2026-11-20T00:01:00+08:00", "ok", 8, 2)]);
    write_rows(
        &log,
        &[
            json!({
                "time": "2026-11-20T00:01:00+08:00",
                "request_id": REQUEST,
                "event": "request_summary",
                "protocol": "chat",
                "final": "ok",
                "tries": 1,
                "authorization": "secret-must-not-escape",
            }),
            json!({
                "time": "2026-11-20T00:01:01+08:00",
                "request_id": REQUEST,
                "event": "upstream_retry",
                "error": "password=hunter2 api_key=sk-secret authorization=Bearer top-secret",
            }),
            json!({
                "time": "2026-11-20T00:01:02+08:00",
                "request_id": OTHER_REQUEST,
                "event": "request_summary",
                "protocol": "chat",
                "final": "upstream_unavailable",
                "tries": 2,
            }),
        ],
    );
    let now = time("2026-11-20T19:00:00+08:00");
    let page = read_requests(&ledger, Range::Today, None, 0, "", None, now);
    let request = page.rows.first().expect("one ledger row");
    assert_eq!(request.request_id.as_deref(), Some(REQUEST));

    let pending = request_detail(request, None);
    assert!(pending.log_note.contains("正在读取关联运行日志"));
    assert!(pending.log_text.is_empty());

    let logs = read_request_logs(&log, request.request_id.as_deref(), now);
    assert_eq!(logs.lines.len(), 2);
    let detail = request_detail(request, Some(&logs));
    assert!(detail.body.contains("fixture-model"));
    assert!(
        !detail.body.contains(REQUEST),
        "the body must not repeat the panel header's request ID: {}",
        detail.body
    );
    assert!(detail.body.contains("1200 ms"));
    assert!(detail.body.contains("输入  8 Token"));
    assert!(detail.body.contains("输出  2 Token"));
    assert!(detail.log_label.contains("原始日志"));
    assert!(detail.log_text.contains("request_summary"));
    assert!(!detail.log_text.contains("secret-must-not-escape"));
    assert!(!detail.log_text.contains("hunter2"));
    assert!(!detail.log_text.contains("sk-secret"));
    assert!(!detail.log_text.contains("top-secret"));

    let no_id = um_desktop::usage::RequestRow {
        request_id: None,
        ..request.clone()
    };
    let without_id = read_request_logs(&log, None, now);
    assert!(without_id.message.contains("没有可关联的请求 ID"));
    let without_id_detail = request_detail(&no_id, Some(&without_id));
    assert!(
        !without_id_detail.body.contains("请求 ID"),
        "{}",
        without_id_detail.body
    );
    assert!(without_id_detail.log_note.contains("没有可关联的请求 ID"));

    let unreadable = read_request_logs(&tmp.path().join("missing.log"), Some(REQUEST), now);
    assert!(
        unreadable.message.contains("尚未生成"),
        "{}",
        unreadable.message
    );
    let unreadable_detail = request_detail(request, Some(&unreadable));
    assert!(
        unreadable_detail.log_note.contains("尚未生成"),
        "{}",
        unreadable_detail.log_note
    );

    let directory = tmp.path().join("log-directory");
    std::fs::create_dir(&directory).unwrap();
    let directory_error = read_request_logs(&directory, Some(REQUEST), now);
    assert!(
        directory_error.message.contains("暂不可读"),
        "{}",
        directory_error.message
    );
}

#[test]
fn request_log_states_distinguish_missing_empty_no_match_invalid_id_and_read_errors() {
    let tmp = common::TempDir::new("request-log-states");
    let log = tmp.path().join("gateway.log");
    let now = time("2026-11-20T19:00:00+08:00");

    let missing = read_request_logs(&log, Some(REQUEST), now);
    assert_eq!(missing.state, RequestLogsState::Missing);
    assert!(missing.message.contains("尚未生成"), "{}", missing.message);

    std::fs::write(&log, "").unwrap();
    let empty = read_request_logs(&log, Some(REQUEST), now);
    assert_eq!(empty.state, RequestLogsState::Empty);
    assert!(
        empty.message.contains("还没有完整记录"),
        "{}",
        empty.message
    );
    std::fs::write(
        &log,
        format!("{{\"request_id\":\"{REQUEST}\",\"event\":\"unfinished\""),
    )
    .unwrap();
    let incomplete_only = read_request_logs(&log, Some(REQUEST), now);
    assert_eq!(incomplete_only.state, RequestLogsState::Empty);
    assert!(
        incomplete_only.message.contains("还没有完整记录"),
        "{}",
        incomplete_only.message
    );
    assert!(
        !incomplete_only.message.contains("均无法解析"),
        "{}",
        incomplete_only.message
    );

    write_rows(
        &log,
        &[json!({
            "time": "2026-11-20T00:01:00+08:00",
            "request_id": OTHER_REQUEST,
            "event": "other",
        })],
    );
    let no_match = read_request_logs(&log, Some(REQUEST), now);
    assert_eq!(no_match.state, RequestLogsState::NoMatch);
    assert!(
        no_match.message.contains("没有匹配"),
        "{}",
        no_match.message
    );

    std::fs::remove_file(&log).unwrap();
    std::fs::create_dir(&log).unwrap();
    let unreadable = read_request_logs(&log, Some(REQUEST), now);
    assert_eq!(unreadable.state, RequestLogsState::Failed);
    assert!(
        unreadable.message.contains("不是文件"),
        "{}",
        unreadable.message
    );

    let invalid = read_request_logs(&log, Some("not-a-request-id"), now);
    assert_eq!(invalid.state, RequestLogsState::InvalidRequestId);
    assert!(invalid.message.contains("格式无效"), "{}", invalid.message);
    assert!(invalid.lines.is_empty(), "{:?}", invalid.lines);
}

#[test]
fn whitespace_only_complete_lines_are_empty_not_no_match() {
    let tmp = common::TempDir::new("request-log-whitespace");
    let log = tmp.path().join("gateway.log");
    let now = time("2026-11-20T19:00:00+08:00");

    for content in [
        "\n",
        "   \n",
        "\n \n",
        "{\"event\":\"unfinished\"",
        " \n{\"request_id\":\"f314e7d8c7526367baec95ac155b6406\",\"event\":\"unfinished\"",
    ] {
        std::fs::write(&log, content).unwrap();
        let logs = read_request_logs(&log, Some(REQUEST), now);
        assert_eq!(
            logs.state,
            RequestLogsState::Empty,
            "content {content:?}: {}",
            logs.message
        );
        assert!(logs.lines.is_empty(), "{:?}", logs.lines);
        assert!(
            logs.message.contains("还没有完整记录"),
            "content {content:?}: {}",
            logs.message
        );
        let loading = logs.as_previous_loading();
        let failed = loading.as_previous_after_failure("读取失败");
        for state in [loading, failed.clone(), failed.as_previous_loading()] {
            assert!(state.message.contains("没有完整记录"), "{}", state.message);
            assert!(!state.message.contains("空文件"), "{}", state.message);
            assert!(!state.message.contains("上次数据"), "{}", state.message);
        }
    }

    write_rows(
        &log,
        &[json!({
            "time": "2026-11-20T00:01:00+08:00",
            "request_id": OTHER_REQUEST,
            "event": "other",
        })],
    );
    let no_match = read_request_logs(&log, Some(REQUEST), now);
    assert_eq!(no_match.state, RequestLogsState::NoMatch);
}

#[test]
fn request_logs_keep_confirmed_matches_and_report_damaged_complete_lines() {
    let tmp = common::TempDir::new("request-log-damage");
    let log = tmp.path().join("gateway.log");
    let now = time("2026-11-20T19:00:00+08:00");
    let matching = format!(
        "{}\n",
        json!({
            "time": "2026-11-20T00:01:00+08:00",
            "request_id": REQUEST,
            "event": "request_summary",
            "protocol": "chat",
            "final": "ok",
            "tries": 1,
        })
    );
    let bad_json = b"{\"request_id\":\"f314e7d8c7526367baec95ac155b6406\"\n";
    let invalid_utf8 =
        b"{\"request_id\":\"f314e7d8c7526367baec95ac155b6406\",\"event\":\"bad-\xff\"}\n";
    let mut mixed = matching.as_bytes().to_vec();
    mixed.extend_from_slice(bad_json);
    mixed.extend_from_slice(invalid_utf8);
    mixed.extend_from_slice(
        format!("{{\"request_id\":\"{REQUEST}\",\"event\":\"unfinished\"").as_bytes(),
    );
    std::fs::write(&log, mixed).unwrap();

    let partial = read_request_logs(&log, Some(REQUEST), now);
    assert_eq!(partial.state, RequestLogsState::Partial);
    assert_eq!(partial.lines.len(), 1, "{:?}", partial.lines);
    assert!(
        partial.message.contains("2 条") && partial.message.contains("无法解析"),
        "{}",
        partial.message
    );
    assert!(
        !partial.message.contains("未写完"),
        "the unfinished trailing line is not damage: {}",
        partial.message
    );

    write_rows(
        &log,
        &[json!({
            "time": "2026-11-20T00:01:00+08:00",
            "request_id": OTHER_REQUEST,
            "event": "other",
        })],
    );
    let mut readable_and_bad = std::fs::read(&log).unwrap();
    readable_and_bad.extend_from_slice(bad_json);
    std::fs::write(&log, readable_and_bad).unwrap();
    let no_confirmed_match = read_request_logs(&log, Some(REQUEST), now);
    assert_eq!(no_confirmed_match.state, RequestLogsState::Partial);
    assert!(
        no_confirmed_match.lines.is_empty(),
        "{:?}",
        no_confirmed_match.lines
    );
    assert!(
        no_confirmed_match.message.contains("可解析")
            && no_confirmed_match.message.contains("没有匹配")
            && no_confirmed_match.message.contains("无法解析"),
        "{}",
        no_confirmed_match.message
    );
    assert!(
        !no_confirmed_match.message.contains("均无法解析"),
        "one readable record does not mean all records are damaged: {}",
        no_confirmed_match.message
    );

    std::fs::write(
        &log,
        [bad_json.as_slice(), invalid_utf8.as_slice()].concat(),
    )
    .unwrap();
    let corrupt = read_request_logs(&log, Some(REQUEST), now);
    assert_eq!(corrupt.state, RequestLogsState::Corrupt);
    assert!(corrupt.lines.is_empty(), "{:?}", corrupt.lines);
    assert!(
        corrupt.message.contains("均无法解析") || corrupt.message.contains("全部"),
        "{}",
        corrupt.message
    );
    assert!(
        !corrupt.message.contains("没有匹配"),
        "damaged records are not a confirmed no-match result: {}",
        corrupt.message
    );
}

#[test]
fn request_log_labels_only_show_a_trusted_match_count() {
    let tmp = common::TempDir::new("request-log-labels");
    let ledger = tmp.path().join("usage.jsonl");
    let log = tmp.path().join("gateway.log");
    let now = time("2026-11-20T19:00:00+08:00");
    write_rows(&ledger, &[row("2026-11-20T00:01:00+08:00", "ok", 8, 2)]);
    let request = read_requests(&ledger, Range::Today, None, 0, "", None, now)
        .rows
        .remove(0);

    let missing = read_request_logs(&log, Some(REQUEST), now);
    assert_eq!(
        request_detail(&request, Some(&missing)).log_label,
        "原始日志"
    );

    std::fs::create_dir(&log).unwrap();
    let failed = read_request_logs(&log, Some(REQUEST), now);
    assert_eq!(
        request_detail(&request, Some(&failed)).log_label,
        "原始日志"
    );
    std::fs::remove_dir(&log).unwrap();

    std::fs::write(&log, "").unwrap();
    let empty = read_request_logs(&log, Some(REQUEST), now);
    assert_eq!(
        request_detail(&request, Some(&empty)).log_label,
        "原始日志（0 条）"
    );

    let matching = format!(
        "{}\n",
        json!({
            "time": "2026-11-20T00:01:00+08:00",
            "request_id": REQUEST,
            "event": "match",
        })
    );
    std::fs::write(&log, format!("{matching}{{bad JSON\n")).unwrap();
    let partial = read_request_logs(&log, Some(REQUEST), now);
    assert_eq!(
        request_detail(&request, Some(&partial)).log_label,
        "原始日志（1 条可确认）"
    );

    std::fs::write(&log, "{bad JSON\n").unwrap();
    let corrupt = read_request_logs(&log, Some(REQUEST), now);
    assert_eq!(
        request_detail(&request, Some(&corrupt)).log_label,
        "原始日志"
    );

    let no_id = read_request_logs(&log, None, now);
    assert_eq!(request_detail(&request, Some(&no_id)).log_label, "原始日志");
}

#[test]
fn previous_log_data_keeps_partial_damage_across_loading_and_repeated_failures() {
    let tmp = common::TempDir::new("request-log-previous");
    let ledger = tmp.path().join("usage.jsonl");
    let log = tmp.path().join("gateway.log");
    let now = time("2026-11-20T19:00:00+08:00");
    write_rows(&ledger, &[row("2026-11-20T00:01:00+08:00", "ok", 8, 2)]);
    let request = read_requests(&ledger, Range::Today, None, 0, "", None, now)
        .rows
        .remove(0);
    let matching = format!(
        "{}\n",
        json!({
            "time": "2026-11-20T00:01:00+08:00",
            "request_id": REQUEST,
            "event": "first-event",
        })
    );
    std::fs::write(&log, format!("{matching}{{bad JSON\n")).unwrap();
    let partial = read_request_logs(&log, Some(REQUEST), now);
    assert_eq!(partial.state, RequestLogsState::Partial);

    let loading = partial.as_previous_loading();
    assert_eq!(loading.lines, partial.lines);
    assert!(
        loading.message.contains("正在重新读取") && loading.message.contains("上次数据"),
        "{}",
        loading.message
    );
    assert_eq!(
        loading.message.matches("部分损坏").count(),
        1,
        "{}",
        loading.message
    );
    assert_eq!(
        request_detail(&request, Some(&loading)).log_label,
        "原始日志（1 条，上次数据）"
    );

    let failed = loading.as_previous_after_failure("本实例运行日志暂不可读，日志路径不是文件。");
    assert_eq!(failed.state, RequestLogsState::Failed);
    assert_eq!(failed.lines, partial.lines);
    assert_eq!(
        failed.message.matches("本次重新读取失败").count(),
        1,
        "{}",
        failed.message
    );
    assert_eq!(
        failed.message.matches("上次数据").count(),
        1,
        "{}",
        failed.message
    );
    assert_eq!(
        failed.message.matches("部分损坏").count(),
        1,
        "{}",
        failed.message
    );
    assert_eq!(
        failed.message.matches("1 条完整记录").count(),
        1,
        "{}",
        failed.message
    );

    let repeated = failed
        .as_previous_loading()
        .as_previous_after_failure("本实例运行日志暂不可读，日志路径不是文件。");
    assert_eq!(repeated.state, RequestLogsState::Failed);
    assert_eq!(repeated.lines, partial.lines);
    assert_eq!(
        repeated.message.matches("本次重新读取失败").count(),
        1,
        "{}",
        repeated.message
    );
    assert_eq!(
        repeated.message.matches("上次数据").count(),
        1,
        "{}",
        repeated.message
    );
    assert_eq!(
        repeated.message.matches("部分损坏").count(),
        1,
        "{}",
        repeated.message
    );
    assert_eq!(
        repeated.message.matches("1 条完整记录").count(),
        1,
        "{}",
        repeated.message
    );

    std::fs::write(&log, matching).unwrap();
    let ready = read_request_logs(&log, Some(REQUEST), now);
    assert_eq!(ready.state, RequestLogsState::Ready);
    let failed_after_ready = ready
        .as_previous_loading()
        .as_previous_after_failure("本实例运行日志暂不可读，日志路径不是文件。");
    assert_eq!(failed_after_ready.lines, ready.lines);
    assert!(failed_after_ready.message.contains("上次数据"));
    assert!(!failed_after_ready.message.contains("部分损坏"));
}

#[test]
fn previous_zero_row_log_results_keep_their_outcome_without_claiming_rows() {
    let tmp = common::TempDir::new("request-log-previous-zero");
    let ledger = tmp.path().join("usage.jsonl");
    let log = tmp.path().join("gateway.log");
    let now = time("2026-11-20T19:00:00+08:00");
    write_rows(&ledger, &[row("2026-11-20T00:01:00+08:00", "ok", 8, 2)]);
    let request = read_requests(&ledger, Range::Today, None, 0, "", None, now)
        .rows
        .remove(0);
    let failure = "本实例运行日志暂不可读，日志路径不是文件。";

    std::fs::write(&log, "").unwrap();
    let empty = read_request_logs(&log, Some(REQUEST), now);
    assert_eq!(empty.state, RequestLogsState::Empty);
    assert!(empty.lines.is_empty());

    std::fs::remove_file(&log).unwrap();
    write_rows(
        &log,
        &[json!({
            "time": "2026-11-20T00:01:00+08:00",
            "request_id": OTHER_REQUEST,
            "event": "other",
        })],
    );
    let no_match = read_request_logs(&log, Some(REQUEST), now);
    assert_eq!(no_match.state, RequestLogsState::NoMatch);
    assert!(no_match.lines.is_empty());

    let mut partial_bytes = std::fs::read(&log).unwrap();
    partial_bytes.extend_from_slice(b"{\"broken\":\n");
    std::fs::write(&log, partial_bytes).unwrap();
    let partial_zero = read_request_logs(&log, Some(REQUEST), now);
    assert_eq!(partial_zero.state, RequestLogsState::Partial);
    assert!(partial_zero.lines.is_empty());

    std::fs::write(&log, "{\"broken\":\n").unwrap();
    let corrupt = read_request_logs(&log, Some(REQUEST), now);
    assert_eq!(corrupt.state, RequestLogsState::Corrupt);
    assert!(corrupt.lines.is_empty());

    std::fs::remove_file(&log).unwrap();
    let missing = read_request_logs(&log, Some(REQUEST), now);
    assert_eq!(missing.state, RequestLogsState::Missing);
    assert!(missing.lines.is_empty());

    std::fs::create_dir(&log).unwrap();
    let failed = read_request_logs(&log, Some(REQUEST), now);
    assert_eq!(failed.state, RequestLogsState::Failed);
    assert!(failed.lines.is_empty());

    let check_zero_row_retry = |logs: &RequestLogs, expected: &[&str], label: &str| {
        let loading = logs.as_previous_loading();
        assert!(loading.lines.is_empty());
        assert!(
            loading.message.contains("正在重新读取"),
            "{}",
            loading.message
        );
        assert!(
            loading.message.contains("没有可显示的旧行"),
            "{}",
            loading.message
        );
        assert!(
            !loading.message.contains("上次数据") && !loading.message.contains("仍显示"),
            "{}",
            loading.message
        );
        for &needle in expected {
            assert!(
                loading.message.contains(needle),
                "missing {needle:?}: {}",
                loading.message
            );
        }
        assert_eq!(request_detail(&request, Some(&loading)).log_label, label);
        assert_eq!(
            loading.message.matches("部分损坏").count(),
            usize::from(expected.contains(&"部分损坏")),
            "{}",
            loading.message
        );

        let failed = loading.as_previous_after_failure(failure);
        assert_eq!(failed.state, RequestLogsState::Failed);
        assert!(failed.lines.is_empty());
        assert!(
            failed.message.contains("本次重新读取失败"),
            "{}",
            failed.message
        );
        assert!(failed.message.contains(failure), "{}", failed.message);
        assert!(
            failed.message.contains("没有可显示的旧行"),
            "{}",
            failed.message
        );
        assert!(
            !failed.message.contains("上次数据") && !failed.message.contains("仍显示"),
            "{}",
            failed.message
        );
        for &needle in expected {
            assert!(
                failed.message.contains(needle),
                "missing {needle:?}: {}",
                failed.message
            );
        }
        assert_eq!(
            failed.message.matches("部分损坏").count(),
            usize::from(expected.contains(&"部分损坏")),
            "{}",
            failed.message
        );

        let repeated = failed
            .as_previous_loading()
            .as_previous_after_failure(failure);
        assert_eq!(repeated.state, RequestLogsState::Failed);
        assert_eq!(
            repeated.message.matches("本次重新读取失败").count(),
            1,
            "{}",
            repeated.message
        );
        assert_eq!(
            repeated.message.matches("没有可显示的旧行").count(),
            1,
            "{}",
            repeated.message
        );
        assert_eq!(
            repeated.message.matches("部分损坏").count(),
            usize::from(expected.contains(&"部分损坏")),
            "{}",
            repeated.message
        );
        for &needle in expected {
            assert!(
                repeated.message.contains(needle),
                "missing {needle:?}: {}",
                repeated.message
            );
        }
        assert!(
            !repeated.message.contains("上次数据") && !repeated.message.contains("仍显示"),
            "{}",
            repeated.message
        );
    };

    check_zero_row_retry(&empty, &["空文件"], "原始日志（0 条）");
    check_zero_row_retry(&no_match, &["没有匹配"], "原始日志（0 条）");
    check_zero_row_retry(
        &partial_zero,
        &["没有可确认的匹配", "部分损坏", "1 条完整记录"],
        "原始日志（0 条可确认）",
    );
    check_zero_row_retry(&corrupt, &["全部损坏", "1 条完整记录"], "原始日志");

    let missing_loading = missing.as_previous_loading();
    assert!(
        missing_loading.message.contains("正在重新读取")
            && missing_loading.message.contains("尚未生成")
            && missing_loading.message.contains("没有可显示的旧行"),
        "{}",
        missing_loading.message
    );
    assert!(
        !missing_loading.message.contains("上次数据")
            && !missing_loading.message.contains("仍显示"),
        "{}",
        missing_loading.message
    );
    let failed_after_missing = missing_loading.as_previous_after_failure(failure);
    assert!(
        failed_after_missing.message.contains("本次重新读取失败")
            && failed_after_missing.message.contains(failure)
            && failed_after_missing.message.contains("没有可显示的旧行"),
        "{}",
        failed_after_missing.message
    );
    assert!(
        !failed_after_missing.message.contains("上次数据")
            && !failed_after_missing.message.contains("仍显示"),
        "{}",
        failed_after_missing.message
    );

    let failed_loading = failed.as_previous_loading();
    assert!(
        failed_loading.message.contains("正在重新读取")
            && failed_loading.message.contains("没有可显示的旧行"),
        "{}",
        failed_loading.message
    );
    assert!(
        !failed_loading.message.contains("上次数据") && !failed_loading.message.contains("仍显示"),
        "{}",
        failed_loading.message
    );
    let failed_again = failed_loading.as_previous_after_failure(failure);
    assert_eq!(failed_again.state, RequestLogsState::Failed);
    assert_eq!(
        failed_again.message.matches("本次重新读取失败").count(),
        1,
        "{}",
        failed_again.message
    );
    assert_eq!(
        failed_again.message.matches(failure).count(),
        1,
        "{}",
        failed_again.message
    );
    assert!(
        failed_again.message.contains("没有可显示的旧行")
            && !failed_again.message.contains("上次数据")
            && !failed_again.message.contains("仍显示"),
        "{}",
        failed_again.message
    );
}

#[test]
fn request_logs_explain_the_bounded_window_and_apply_line_and_match_limits() {
    let tmp = common::TempDir::new("request-log-limits");
    let log = tmp.path().join("gateway.log");
    let now = time("2026-11-20T19:00:00+08:00");

    let matches = (0..21)
        .map(|index| {
            json!({
                "time": "2026-11-20T00:01:00+08:00",
                "request_id": REQUEST,
                "event": format!("match-{index}"),
            })
        })
        .collect::<Vec<_>>();
    write_rows(&log, &matches);
    let limited_matches = read_request_logs(&log, Some(REQUEST), now);
    assert_eq!(limited_matches.lines.len(), 20);
    assert!(
        limited_matches.message.contains("20"),
        "{}",
        limited_matches.message
    );

    let mut line_limited = vec![json!({
        "time": "2026-11-20T00:01:00+08:00",
        "request_id": REQUEST,
        "event": "oldest-match",
    })];
    line_limited.extend((0..400).map(|index| {
        json!({
            "time": "2026-11-20T00:01:00+08:00",
            "request_id": OTHER_REQUEST,
            "event": format!("later-{index}"),
        })
    }));
    write_rows(&log, &line_limited);
    let lines_limited = read_request_logs(&log, Some(REQUEST), now);
    assert!(lines_limited.lines.is_empty(), "{:?}", lines_limited.lines);
    assert!(
        lines_limited.message.contains("400"),
        "{}",
        lines_limited.message
    );

    let target = json!({
        "time": "2026-11-20T00:01:00+08:00",
        "request_id": REQUEST,
        "event": "behind-blank-lines",
    });
    std::fs::write(&log, format!("{target}\n{}\n", "\n".repeat(400))).unwrap();
    let blanks_use_the_line_window = read_request_logs(&log, Some(REQUEST), now);
    assert!(
        blanks_use_the_line_window.lines.is_empty(),
        "{:?}",
        blanks_use_the_line_window.lines
    );
    assert!(
        blanks_use_the_line_window.message.contains("400"),
        "{}",
        blanks_use_the_line_window.message
    );

    let target = format!(
        "{}\n",
        json!({
            "time": "2026-11-20T00:01:00+08:00",
            "request_id": REQUEST,
            "event": "too-old",
        })
    );
    let oversized = json!({
        "time": "2026-11-20T00:02:00+08:00",
        "request_id": OTHER_REQUEST,
        "event": "padding",
        "padding": "x".repeat(270 * 1024),
    });
    std::fs::write(&log, format!("{target}{oversized}\n")).unwrap();
    let bytes_limited = read_request_logs(&log, Some(REQUEST), now);
    assert!(bytes_limited.lines.is_empty(), "{:?}", bytes_limited.lines);
    assert!(
        bytes_limited.message.contains("256 KiB"),
        "{}",
        bytes_limited.message
    );
}

#[test]
fn tail_window_keeps_the_first_complete_line_when_the_limit_starts_at_its_boundary() {
    let tmp = common::TempDir::new("tail-line-boundary");
    let log = tmp.path().join("gateway.log");
    std::fs::write(&log, b"older\nfirst\n123456789\n").unwrap();
    let tail = read_tail(&log, 16).expect("read the bounded tail");
    assert_eq!(tail, "first\n123456789\n");
}

#[test]
fn exporting_usage_writes_csv_and_refuses_empty_or_unreadable_ledgers() {
    let tmp = common::TempDir::new("usage-export");
    let ledger = tmp.path().join("usage.jsonl");
    let now = time("2026-11-23T19:00:00+08:00");
    write_rows(
        &ledger,
        &[row("2026-11-23T09:00:00+08:00", "ok", 1000, 200)],
    );
    let out = tmp.path().join("exports").join("usage.csv");
    let message = export_usage_csv(&ledger, Range::Today, now, &out).expect("export usage");
    assert!(message.contains("已导出今天的"), "{message}");
    let csv = std::fs::read_to_string(&out).unwrap();
    assert!(csv.starts_with("时间,Token,请求数\n"), "{csv}");
    assert!(csv.contains("09:00,1200,1"), "{csv}");

    let missing = tmp.path().join("missing.jsonl");
    let missing_out = tmp.path().join("missing.csv");
    let refused = export_usage_csv(&missing, Range::Today, now, &missing_out);
    assert!(
        refused.is_err(),
        "an empty range must not export an empty CSV"
    );
    assert!(
        !missing_out.exists(),
        "a refused export must not create the file"
    );

    let broken = tmp.path().join("broken.jsonl");
    std::fs::write(&broken, "{bad JSON\n").unwrap();
    let broken_out = tmp.path().join("broken.csv");
    let refused = export_usage_csv(&broken, Range::Today, now, &broken_out);
    assert!(refused.is_err(), "an unreadable ledger must not export");
    assert!(
        refused.unwrap_err().contains("没有可导出的用量"),
        "a ledger with no readable usage keeps its own reason"
    );
}

#[test]
fn usage_export_preserves_an_existing_file_and_reports_the_actual_path() {
    let tmp = common::TempDir::new("usage-export-existing");
    let ledger = tmp.path().join("usage.jsonl");
    let now = time("2026-11-23T19:00:00+08:00");
    write_rows(
        &ledger,
        &[row("2026-11-23T09:00:00+08:00", "ok", 1000, 200)],
    );
    let out = tmp.path().join("exports").join("usage.csv");
    std::fs::create_dir_all(out.parent().unwrap()).unwrap();
    std::fs::write(&out, "existing export\n").unwrap();

    let message = export_usage_csv(&ledger, Range::Today, now, &out).expect("export usage");
    let actual = tmp.path().join("exports").join("usage-1.csv");
    assert_eq!(std::fs::read_to_string(&out).unwrap(), "existing export\n");
    assert!(
        std::fs::read_to_string(&actual)
            .unwrap()
            .contains("09:00,1200,1"),
        "the new export must be written to the collision-free path"
    );
    assert!(
        message.contains(&actual.display().to_string()),
        "the success message must report the actual path: {message}"
    );
}

#[test]
fn cancelled_export_publishes_no_file_and_leaves_existing_exports_untouched() {
    let tmp = common::TempDir::new("usage-export-cancel");
    let out = tmp.path().join("logs.txt");
    std::fs::write(&out, "existing export\n").unwrap();
    let cancel = ExportCancel::new();
    cancel.cancel();

    let result = write_export_with_cancel(&out, b"new export\n", &cancel);
    assert_eq!(result, Err(ExportError::Cancelled));
    assert_eq!(std::fs::read_to_string(&out).unwrap(), "existing export\n");
    assert!(
        !tmp.path().join("logs-1.txt").exists(),
        "cancellation before commit must not publish a partial or alternate file"
    );
    assert!(
        std::fs::read_dir(tmp.path()).unwrap().all(|entry| {
            !entry
                .unwrap()
                .file_name()
                .to_string_lossy()
                .starts_with(".um-export-")
        }),
        "cancellation must clean up the private staging file"
    );
}

#[test]
fn exporting_requests_writes_the_displayed_rows_and_refuses_an_empty_list() {
    let tmp = common::TempDir::new("requests-export");
    let ledger = tmp.path().join("usage.jsonl");
    let now = time("2026-11-23T19:00:00+08:00");
    write_rows(
        &ledger,
        &[row("2026-11-23T09:00:00+08:00", "ok", 1000, 200)],
    );
    let page = read_requests(&ledger, Range::Today, None, 0, "", None, now);
    assert_eq!(page.rows.len(), 1);
    let out = tmp.path().join("requests.csv");
    let message = export_requests_csv(&page.rows, &out).expect("export requests");
    assert!(message.contains("已导出当前筛选 1 条请求"), "{message}");
    let csv = std::fs::read_to_string(&out).unwrap();
    assert!(
        csv.starts_with("时间,模型,结果,首字耗时,请求 ID\n"),
        "{csv}"
    );
    assert!(csv.contains(REQUEST), "{csv}");
    assert!(export_requests_csv(&[], &out).is_err());
}

#[test]
fn cancelled_request_export_returns_no_rows_and_preserves_existing_file() {
    let tmp = common::TempDir::new("requests-export-cancel");
    let ledger = tmp.path().join("usage.jsonl");
    let now = time("2026-11-23T19:00:00+08:00");
    write_rows(
        &ledger,
        &[row("2026-11-23T09:00:00+08:00", "ok", 1000, 200)],
    );
    let page = read_requests(&ledger, Range::Today, None, 0, "", None, now);
    let out = tmp.path().join("requests.csv");
    std::fs::write(&out, "existing requests\n").unwrap();
    let cancel = ExportCancel::new();
    cancel.cancel();

    assert_eq!(
        export_request_rows_with_cancel(&ledger, &request_filters(Range::Today), now, &cancel),
        Err(ExportError::Cancelled)
    );
    assert_eq!(
        export_requests_csv_with_cancel(&page.rows, &out, &cancel),
        Err(ExportError::Cancelled)
    );
    assert_eq!(
        std::fs::read_to_string(&out).unwrap(),
        "existing requests\n"
    );
    assert!(
        !tmp.path().join("requests-1.csv").exists(),
        "cancellation must not publish rows collected before the user stopped"
    );
}

#[test]
fn request_export_reads_every_page_of_the_current_filter() {
    let tmp = common::TempDir::new("requests-export-all-pages");
    let ledger = tmp.path().join("usage.jsonl");
    let rows = (0..65)
        .map(|index| {
            ledger_row(
                &format!(
                    "2026-11-23T{:02}:{:02}:00+08:00",
                    9 + index / 60,
                    index % 60
                ),
                "ok",
                "fixture-model",
                true,
                "chat",
                10,
                2,
                &format!("{:032x}", index + 1),
            )
        })
        .collect::<Vec<_>>();
    write_rows(&ledger, &rows);
    let now = time("2026-11-23T19:00:00+08:00");
    let mut nav = RequestNav::default();
    let read = nav.query(request_filters(Range::Today), now);
    let page = read.load(&ledger);
    assert_eq!(page.rows.len(), 60, "the first page still holds 60 rows");
    nav.finish(&read, page).unwrap();

    let progress = ExportCancel::new();
    let collected =
        export_request_rows_with_cancel(&ledger, &request_filters(Range::Today), now, &progress)
            .unwrap();
    assert_eq!(progress.processed(), 65);
    assert_eq!(collected.len(), 65);

    let (exported, failure) = nav.export_rows(&ledger);
    assert_eq!(failure, None);
    assert_eq!(
        exported.len(),
        65,
        "the export must follow every earlier cursor, not only the loaded page"
    );
    let keys = exported
        .iter()
        .map(|row| row.key.clone())
        .collect::<std::collections::HashSet<_>>();
    assert_eq!(keys.len(), 65, "exported rows must stay unique");
}

fn export_request_id(index: u64) -> String {
    format!("{:032x}", index)
}

fn export_request_fixture_rows() -> Vec<Value> {
    let mut rows = Vec::new();
    for index in 0..65u64 {
        let effective = if index < 3 { 0 } else { index };
        let at = match index {
            0..=3 => "2026-11-17T10:00:00+08:00".to_string(),
            4 => "2026-11-17T02:00:00Z".to_string(),
            5 => "2026-11-17T10:00:01+08:00".to_string(),
            6 => "2026-11-17T10:00:02+08:00".to_string(),
            7 => "2026-11-17T10:00:03+08:00".to_string(),
            8 => "2026-11-17T10:00:04+08:00".to_string(),
            9 => "2026-11-17T10:00:05+08:00".to_string(),
            10 => "2026-11-17T10:00:06+08:00".to_string(),
            11 => "2026-11-01T01:30:00-04:00".to_string(),
            12 => "2026-11-01T01:30:00-05:00".to_string(),
            _ => format!(
                "2026-11-17T10:{:02}:{:02}+08:00",
                1 + (index - 13) / 60,
                (index - 13) % 60
            ),
        };
        let model = match index {
            3 => "beta",
            4 => "zulu",
            5 => "missing",
            6 | 7 => "retried",
            8 => "traced",
            9 => "failed",
            10 => "retained",
            11 => "dst_first",
            12 => "dst_second",
            _ => {
                if effective % 3 == 0 {
                    "alpha"
                } else {
                    "beta"
                }
            }
        };
        let status = match index {
            7 => "upstream_transient_retried",
            9 => "upstream_unavailable",
            _ if index >= 13 && index % 5 == 0 => "upstream_unavailable",
            _ => "ok",
        };
        let request_id = match index {
            0..=2 => export_request_id(1),
            6 | 7 => export_request_id(6),
            _ => export_request_id(index + 1),
        };
        let mut row = if index == 9 {
            failed_row(&at, model, &request_id)
        } else {
            ledger_row(
                &at,
                status,
                model,
                false,
                "chat",
                10 + effective,
                2,
                &request_id,
            )
        };
        row["request_source"] = json!(match index % 3 {
            0 => "daily",
            1 => "speed_test",
            _ => "context_probe",
        });
        if index == 5 || (index >= 13 && index % 7 == 0) {
            row["usage_source"] = json!("none");
            row["input_tokens"] = json!(0);
            row["output_tokens"] = json!(0);
            if index == 5 {
                row["duration_ms"] = json!(0);
                row["first_token_ms"] = json!(-1);
            }
        }
        if index == 8 {
            row["desktop_trace"] = json!([
                {"at": time(&at), "event": "retry"}
            ]);
        }
        if index == 10 {
            row["desktop_retained"] = json!("usage");
        }
        rows.push(row);
    }
    rows
}

fn all_request_rows(ledger: &Path, filters: &RequestFilters, now: i64) -> Vec<RequestRow> {
    let model = (!filters.model.is_empty()).then_some(filters.model.as_str());
    let mut rows = Vec::new();
    let mut cursor: Option<String> = None;
    let mut pages = 0;
    loop {
        let page = read_scoped_requests(
            ledger,
            filters.range,
            model,
            filters.result,
            &filters.keyword,
            cursor.as_deref(),
            now,
            filters.source,
        );
        assert!(
            !matches!(page.coverage, Coverage::Unavailable | Coverage::Partial),
            "{}",
            page.message
        );
        rows.extend(page.rows);
        pages += 1;
        assert!(pages < 100, "pagination did not terminate");
        match page.earlier {
            Some(next) => cursor = Some(next),
            None => return rows,
        }
    }
}

#[test]
fn request_export_matches_every_paginated_request_row_for_each_filter() {
    let tmp = common::TempDir::new("requests-export-snapshot");
    let ledger = tmp.path().join("usage.jsonl");
    write_rows(&ledger, &export_request_fixture_rows());
    let now = time("2026-11-17T19:00:00+08:00");
    let filters = [
        request_filters(Range::Today),
        RequestFilters {
            model: "alpha".into(),
            ..request_filters(Range::Today)
        },
        RequestFilters {
            result: 2,
            ..request_filters(Range::Today)
        },
        RequestFilters {
            result: 7,
            ..request_filters(Range::Today)
        },
        RequestFilters {
            keyword: "alpha".into(),
            ..request_filters(Range::Today)
        },
        RequestFilters {
            model: "missing-model".into(),
            ..request_filters(Range::Today)
        },
        RequestFilters {
            source: RequestSource::Daily,
            ..request_filters(Range::All)
        },
        RequestFilters {
            source: RequestSource::Test,
            ..request_filters(Range::All)
        },
        request_filters(Range::All),
    ];
    let mut exported_all = Vec::new();
    for filters in &filters {
        let expected = all_request_rows(&ledger, filters, now);
        let progress = ExportCancel::new();
        let exported = export_request_rows_with_cancel(&ledger, filters, now, &progress)
            .expect("export request rows");
        assert_eq!(exported, expected);
        assert_eq!(progress.processed(), expected.len());
        if filters.range == Range::Today
            && filters.model.is_empty()
            && filters.result == 0
            && filters.keyword.is_empty()
            && filters.source == RequestSource::All
        {
            exported_all = exported;
        }
    }
    let duplicate_id = export_request_id(1);
    let retried_id = export_request_id(6);
    let duplicates = exported_all
        .iter()
        .filter(|row| row.request_id.as_deref() == Some(duplicate_id.as_str()))
        .collect::<Vec<_>>();
    assert_eq!(duplicates.len(), 3);
    assert_eq!(
        duplicates
            .iter()
            .map(|row| row.key.as_str())
            .collect::<std::collections::HashSet<_>>()
            .len(),
        3
    );
    assert!(exported_all
        .iter()
        .any(|row| row.request_id.as_deref() == Some(retried_id.as_str())
            && row.retries.as_ref().is_some_and(|steps| steps.len() == 1)));
}

#[test]
fn request_export_keeps_empty_missing_and_damaged_read_semantics() {
    let tmp = common::TempDir::new("requests-export-coverage");
    let now = time("2026-11-17T19:00:00+08:00");
    let filters = request_filters(Range::Today);

    let missing = tmp.path().join("missing.jsonl");
    assert_eq!(
        export_request_rows_with_cancel(&missing, &filters, now, &ExportCancel::new()),
        Ok(Vec::new())
    );

    let empty = tmp.path().join("empty.jsonl");
    std::fs::write(&empty, "").unwrap();
    assert_eq!(
        export_request_rows_with_cancel(&empty, &filters, now, &ExportCancel::new()),
        Ok(Vec::new())
    );

    let partial = tmp.path().join("partial.jsonl");
    let ok = row("2026-11-17T10:00:00+08:00", "ok", 10, 2);
    std::fs::write(&partial, format!("{ok}\n{{bad JSON\n")).unwrap();
    let error = export_request_rows_with_cancel(&partial, &filters, now, &ExportCancel::new())
        .expect_err("damaged ledger must not export");
    assert!(
        matches!(&error, ExportError::Read(message) if message.contains("导出未完成")),
        "{error:?}"
    );

    let unreadable = tmp.path().join("unreadable.jsonl");
    std::fs::create_dir_all(&unreadable).unwrap();
    let error = export_request_rows_with_cancel(&unreadable, &filters, now, &ExportCancel::new())
        .expect_err("unreadable ledger must not export");
    assert!(
        matches!(&error, ExportError::Read(message) if message.contains("导出未完成")),
        "{error:?}"
    );
}

#[test]
fn request_metric_cards_keep_exact_totals_in_the_detail() {
    let summary = RequestSummary {
        token_total: "43 亿".into(),
        token_input: "20 亿".into(),
        token_output: "23 亿".into(),
        token_total_exact: Some(4_300_000_000),
        request_total: "123 万".into(),
        request_failed: "3".into(),
        request_failed_count: Some(3),
        request_total_exact: Some(1_234_567),
        ..RequestSummary::default()
    };
    let cards = summary.cards();
    assert_eq!(cards[0].value, "43 亿");
    assert!(
        cards[0].detail.contains("共 4,300,000,000"),
        "the exact token total must stay in the detail: {}",
        cards[0].detail
    );
    assert_eq!(cards[1].value, "123 万");
    assert!(
        cards[1].detail.contains("共 1,234,567"),
        "the exact request total must stay in the detail: {}",
        cards[1].detail
    );

    let missing = RequestSummary::default().cards();
    assert!(
        !missing[0].detail.contains("共"),
        "a missing token total must not invent one: {}",
        missing[0].detail
    );
    assert!(
        !missing[1].detail.contains("共"),
        "a missing request total must not invent one: {}",
        missing[1].detail
    );
}

#[test]
fn usage_export_refuses_partial_buckets_instead_of_reporting_complete() {
    let tmp = common::TempDir::new("usage-export-partial");
    let ledger = tmp.path().join("usage.jsonl");
    let out = tmp.path().join("output.csv");
    let now = time("2026-11-23T19:00:00+08:00");
    let ok = row("2026-11-23T09:00:00+08:00", "ok", 1000, 200);
    std::fs::write(&ledger, format!("{ok}\n{{bad JSON\n")).unwrap();
    let error = export_usage_csv(&ledger, Range::Today, now, &out).unwrap_err();
    assert!(error.contains("不完整"), "{error}");
    assert!(!out.exists());
}
