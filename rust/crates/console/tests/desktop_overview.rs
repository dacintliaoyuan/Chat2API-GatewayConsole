mod support;

use std::fs;
use std::path::{Path, PathBuf};

use chrono::DateTime;
use serde_json::{json, Value};
use um_console::local_um::{
    desktop_overview, desktop_requests, scoped_requests, scoped_trend, DesktopOverview,
    RequestSource, UM_LEDGER_RECORD_LIMIT,
};
use um_test_harness::TempDataDir;

use support::temp;

const ID_B: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
const ID_C: &str = "cccccccccccccccccccccccccccccccc";
const ID_D: &str = "dddddddddddddddddddddddddddddddd";
const ID_E: &str = "eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee";
const ID_F: &str = "ffffffffffffffffffffffffffffffff";
const ID_ORPHAN: &str = "00000000000000000000000000000000";
const ID_1: &str = "11111111111111111111111111111111";
const ID_2: &str = "22222222222222222222222222222222";
const ID_3: &str = "33333333333333333333333333333333";
const ID_4: &str = "44444444444444444444444444444444";
const ID_5: &str = "55555555555555555555555555555555";
const ID_6: &str = "66666666666666666666666666666666";
const ID_7: &str = "77777777777777777777777777777777";
const ID_8: &str = "88888888888888888888888888888888";
const ID_9: &str = "99999999999999999999999999999999";

fn beijing_ms(text: &str) -> f64 {
    DateTime::parse_from_rfc3339(text)
        .expect("timestamp")
        .timestamp_millis() as f64
}

fn today_noon() -> f64 {
    beijing_ms("2026-11-17T12:00:00+08:00")
}

fn yesterday_noon() -> f64 {
    beijing_ms("2026-11-16T12:00:00+08:00")
}

fn row(
    time: &str,
    model: &str,
    input_tokens: i64,
    output_tokens: i64,
    status: &str,
    request_id: &str,
    request_source: &str,
) -> Value {
    json!({
        "time": time,
        "model": model,
        "input_tokens": input_tokens,
        "output_tokens": output_tokens,
        "duration_ms": 3000,
        "first_token_ms": 100,
        "usage_source": "upstream",
        "status": status,
        "request_id": request_id,
        "request_source": request_source,
        "cache_report_status": "reported",
        "cached_input_tokens": 0,
        "reasoning_tokens": 0,
    })
}

fn write_rows(temp: &TempDataDir, rows: &[Value]) -> PathBuf {
    let path = temp.path().join("usage-chat2api.jsonl");
    fs::write(
        &path,
        rows.iter()
            .map(Value::to_string)
            .collect::<Vec<_>>()
            .join("\n"),
    )
    .expect("write ledger");
    path
}

fn rich_rows() -> Vec<Value> {
    let mut rows = Vec::new();

    let mut daily_usage = row("2026-11-14T09:00:00+08:00", "m0", 5, 1, "ok", ID_B, "daily");
    daily_usage["desktop_retained"] = json!("usage");
    rows.push(daily_usage);

    let mut daily_request = row(
        "2026-11-13T09:00:00+08:00",
        "m-request",
        50,
        5,
        "ok",
        ID_C,
        "daily",
    );
    daily_request["desktop_retained"] = json!("requests");
    rows.push(daily_request);

    let mut test_usage = row(
        "2026-11-15T09:00:00+08:00",
        "m2",
        10,
        2,
        "ok",
        ID_D,
        "speed_test",
    );
    test_usage["desktop_retained"] = json!("usage");
    test_usage["first_token_ms"] = json!(250);
    test_usage["duration_ms"] = json!(2000);
    rows.push(test_usage);

    let mut test_request = row(
        "2026-11-14T09:00:00+08:00",
        "m-test-request",
        40,
        4,
        "ok",
        ID_E,
        "context_probe",
    );
    test_request["desktop_retained"] = json!("requests");
    rows.push(test_request);

    let mut logical = row(
        "2026-11-16T10:00:00.123+08:00",
        "m1",
        100,
        20,
        "ok",
        ID_F,
        "daily",
    );
    logical["cached_input_tokens"] = json!(10);
    logical["reasoning_tokens"] = json!(5);
    rows.push(logical);

    let mut attached_retry = row(
        "2026-11-16T10:00:05+08:00",
        "m1",
        5,
        0,
        "upstream_transient_retried",
        ID_F,
        "daily",
    );
    attached_retry["duration_ms"] = json!(1000);
    attached_retry["first_token_ms"] = Value::Null;
    rows.push(attached_retry);

    let mut orphan_retry = row(
        "2026-11-16T10:00:10+08:00",
        "m1",
        7,
        3,
        "upstream_transient_retried",
        ID_ORPHAN,
        "daily",
    );
    orphan_retry["duration_ms"] = json!(1000);
    orphan_retry["first_token_ms"] = Value::Null;
    rows.push(orphan_retry);

    let mut invalid_retry = row(
        "2026-11-16T09:00:00+08:00",
        "m1",
        9,
        1,
        "upstream_transient_retried",
        "invalid-id",
        "daily",
    );
    invalid_retry["duration_ms"] = json!(1000);
    invalid_retry["first_token_ms"] = Value::Null;
    rows.push(invalid_retry);

    let mut none_placeholder = row(
        "2026-11-16T11:00:00+08:00",
        "m-none",
        12,
        0,
        "ok",
        ID_1,
        "daily",
    );
    none_placeholder["usage_source"] = json!("none");
    none_placeholder["duration_ms"] = json!(1000);
    rows.push(none_placeholder);

    let mut request_only = row(
        "2026-11-16T07:00:00+08:00",
        "m-request",
        50,
        5,
        "ok",
        ID_2,
        "daily",
    );
    request_only["desktop_retained"] = json!("requests");
    request_only["duration_ms"] = json!(1000);
    rows.push(request_only);

    let mut usage_only = row(
        "2026-11-16T08:00:00+08:00",
        "m-usage",
        1000,
        100,
        "ok",
        ID_3,
        "daily",
    );
    usage_only["desktop_retained"] = json!("usage");
    usage_only["duration_ms"] = json!(1000);
    rows.push(usage_only);

    let mut precision = row(
        "2026-11-16T02:00:00.500Z",
        "m-precision",
        1,
        1,
        "ok",
        ID_4,
        "daily",
    );
    precision["duration_ms"] = json!(3);
    precision["first_token_ms"] = json!(0);
    rows.push(precision);

    let mut mixed_offset = row(
        "2026-11-16T15:30:00Z",
        "m2",
        30,
        6,
        "ok",
        ID_5,
        "speed_test",
    );
    mixed_offset["duration_ms"] = json!(3000);
    mixed_offset["first_token_ms"] = json!(251);
    rows.push(mixed_offset);

    let mut today_retry_old = row(
        "2026-11-17T00:05:00+08:00",
        "m1",
        3,
        0,
        "upstream_transient_retried",
        ID_F,
        "daily",
    );
    today_retry_old["duration_ms"] = json!(1000);
    today_retry_old["first_token_ms"] = Value::Null;
    rows.push(today_retry_old);

    let mut today_logical = row(
        "2026-11-17T00:15:00+08:00",
        "m1",
        60,
        10,
        "ok",
        ID_6,
        "daily",
    );
    today_logical["duration_ms"] = json!(2000);
    today_logical["first_token_ms"] = json!(200);
    rows.push(today_logical);

    let mut today_retry = row(
        "2026-11-17T00:20:00+08:00",
        "m1",
        3,
        0,
        "upstream_transient_retried",
        ID_6,
        "daily",
    );
    today_retry["duration_ms"] = json!(1000);
    today_retry["first_token_ms"] = Value::Null;
    rows.push(today_retry);

    let mut today_orphan_retry = row(
        "2026-11-17T01:00:00+08:00",
        "m1",
        11,
        0,
        "upstream_transient_retried",
        ID_ORPHAN,
        "daily",
    );
    today_orphan_retry["duration_ms"] = json!(1000);
    today_orphan_retry["first_token_ms"] = Value::Null;
    rows.push(today_orphan_retry);

    let mut today_usage_only = row(
        "2026-11-17T02:00:00+08:00",
        "m-usage",
        500,
        500,
        "ok",
        ID_7,
        "daily",
    );
    today_usage_only["desktop_retained"] = json!("usage");
    today_usage_only["duration_ms"] = json!(1000);
    rows.push(today_usage_only);

    let mut today_request_only = row(
        "2026-11-17T03:00:00+08:00",
        "m-request",
        40,
        4,
        "ok",
        ID_8,
        "speed_test",
    );
    today_request_only["desktop_retained"] = json!("requests");
    today_request_only["duration_ms"] = json!(1000);
    rows.push(today_request_only);

    let mut today_failed = row(
        "2026-11-17T04:00:00+08:00",
        "m2",
        1,
        0,
        "upstream_unavailable",
        ID_9,
        "daily",
    );
    today_failed["duration_ms"] = json!(1000);
    rows.push(today_failed);

    rows
}

fn model_speed<'a>(payload: &'a Value, model: &str) -> &'a Value {
    payload
        .as_array()
        .expect("model speeds array")
        .iter()
        .find(|row| row["model"] == json!(model))
        .unwrap_or_else(|| panic!("missing model speed {model}"))
}

fn assert_overview_matches_legacy(
    ledger: &Path,
    range: &str,
    query_ms: f64,
    now_ms: f64,
    source: RequestSource,
) -> DesktopOverview {
    let expected_trend = scoped_trend(ledger, range, query_ms, source).expect("legacy trend");
    let expected_requests =
        scoped_requests(ledger, range, None, "all", "", None, 60, query_ms, source)
            .expect("legacy scoped requests");
    let expected_today = desktop_requests(ledger, "today", None, "all", "", None, 1, now_ms)
        .expect("legacy desktop requests");
    let overview =
        desktop_overview(ledger, range, query_ms, now_ms, source).expect("desktop overview");

    assert_eq!(overview.trend, expected_trend, "trend mismatch");
    assert_eq!(
        overview.summary, expected_requests["summary"],
        "summary mismatch"
    );
    assert_eq!(
        overview.model_speeds, expected_requests["modelSpeeds"],
        "modelSpeeds mismatch"
    );
    assert_eq!(
        overview.today_counts, expected_today["summary"]["requests"]["counts"],
        "today counts mismatch"
    );
    assert_eq!(
        overview.today_status,
        expected_today["page"]["coverage"]["status"]
            .as_str()
            .expect("today status"),
        "today status mismatch"
    );
    assert_eq!(
        overview.today_note,
        expected_today["page"]["coverage"]["note"]
            .as_str()
            .expect("today note"),
        "today note mismatch"
    );
    overview
}

fn zero_counts() -> Value {
    json!({
        "success": 0,
        "failed": 0,
        "truncated": 0,
        "client_disconnected": 0,
        "cancelled": 0,
        "unknown": 0,
    })
}

#[test]
fn overview_matches_legacy_across_sources_ranges_and_anchors() {
    let temp = temp();
    let ledger = write_rows(&temp, &rich_rows());
    let now = today_noon();
    let anchors = [yesterday_noon(), now];

    for source in [
        RequestSource::All,
        RequestSource::Daily,
        RequestSource::Test,
    ] {
        for range in ["today", "24h", "7d", "30d", "all"] {
            for query_ms in anchors {
                assert_overview_matches_legacy(&ledger, range, query_ms, now, source);
            }
        }
    }

    let anchored =
        assert_overview_matches_legacy(&ledger, "today", yesterday_noon(), now, RequestSource::All);
    assert_eq!(anchored.summary["requests"]["recorded"]["value"], json!(5));
    assert_eq!(
        anchored.today_counts,
        json!({
            "success": 2,
            "failed": 1,
            "truncated": 0,
            "client_disconnected": 0,
            "cancelled": 0,
            "unknown": 0,
        })
    );
    assert_eq!(anchored.today_status, "ok");
    assert_eq!(anchored.today_note, "");
    assert_eq!(anchored.trend["coverage"]["scanned"], json!(8));
    assert_eq!(anchored.trend["buckets"][10]["label"], json!("10:00"));
    assert_eq!(anchored.trend["buckets"][10]["tokens"]["value"], json!(137));
    assert_eq!(anchored.trend["buckets"][10]["requests"]["value"], json!(2));
    assert_eq!(anchored.trend["buckets"][23]["label"], json!("23:00"));
    assert_eq!(anchored.trend["buckets"][23]["tokens"]["value"], json!(36));

    let daily_all =
        assert_overview_matches_legacy(&ledger, "all", yesterday_noon(), now, RequestSource::Daily);
    let test_all =
        assert_overview_matches_legacy(&ledger, "all", yesterday_noon(), now, RequestSource::Test);
    let all_all =
        assert_overview_matches_legacy(&ledger, "all", yesterday_noon(), now, RequestSource::All);
    assert_eq!(daily_all.trend["buckets"][0]["label"], json!("2026-11-14"));
    assert_eq!(test_all.trend["buckets"][0]["label"], json!("2026-11-15"));
    assert_eq!(all_all.trend["buckets"][0]["label"], json!("2026-11-14"));
    assert_eq!(daily_all.summary["requests"]["recorded"]["value"], json!(5));
    assert_eq!(test_all.summary["requests"]["recorded"]["value"], json!(1));
}

#[test]
fn overview_preserves_requests_usage_none_retry_and_orphan_semantics() {
    let temp = temp();
    let ledger = write_rows(&temp, &rich_rows());
    let overview = assert_overview_matches_legacy(
        &ledger,
        "today",
        yesterday_noon(),
        today_noon(),
        RequestSource::All,
    );

    assert_eq!(overview.trend["total"]["tokens"]["kind"], json!("atLeast"));
    assert_eq!(overview.trend["total"]["tokens"]["value"], json!(1283));
    assert_eq!(overview.trend["total"]["requests"]["value"], json!(5));
    assert_eq!(
        overview.summary["tokens"]["total"],
        json!({
            "kind": "atLeast",
            "value": 218,
            "note": "上游没有报告 input Token（写端记为 0 表示未知）；上游没有报告 output Token（写端记为 0 表示未知）",
        })
    );
    assert_eq!(overview.summary["requests"]["recorded"]["value"], json!(5));
    assert_eq!(overview.summary["requests"]["counts"]["success"], json!(5));

    let none_speed = model_speed(&overview.model_speeds, "m-none");
    assert_eq!(
        none_speed["speed"],
        json!({"kind": "missing", "note": "没有可计时的请求"})
    );
    assert_eq!(
        overview.trend["buckets"][11]["tokens"],
        json!({
            "kind": "unknown",
            "note": "上游没有报告 input Token（写端记为 0 表示未知）；上游没有报告 output Token（写端记为 0 表示未知）",
        })
    );

    let precision_speed = model_speed(&overview.model_speeds, "m-precision");
    assert_eq!(
        precision_speed["speed"],
        json!({"kind": "exact", "value": 333.333333})
    );

    let month = assert_overview_matches_legacy(
        &ledger,
        "30d",
        yesterday_noon(),
        today_noon(),
        RequestSource::All,
    );
    let m2_speed = model_speed(&month.model_speeds, "m2");
    assert_eq!(m2_speed["output"], json!({"kind": "exact", "value": 6}));
    assert_eq!(m2_speed["speed"], json!({"kind": "exact", "value": 2.0}));
    assert_eq!(
        m2_speed["firstTokenMs"],
        json!({"kind": "exact", "value": 251})
    );
}

#[test]
fn overview_matches_legacy_for_missing_empty_corrupt_and_unavailable_ledgers() {
    let temp = temp();

    let missing = temp.path().join("missing.jsonl");
    let missing_overview = assert_overview_matches_legacy(
        &missing,
        "today",
        yesterday_noon(),
        today_noon(),
        RequestSource::All,
    );
    assert_eq!(missing_overview.today_status, "missing");
    assert_eq!(
        missing_overview.today_note,
        "账本文件缺席：本来源不出行，不以 0 冒充无用量"
    );
    assert_eq!(missing_overview.today_counts, json!({}));
    assert_eq!(
        missing_overview.trend["coverage"]["status"],
        json!("missing")
    );
    assert_eq!(missing_overview.summary["requests"]["counts"], json!({}));

    let empty = temp.path().join("empty.jsonl");
    fs::write(&empty, b"").expect("write empty ledger");
    let empty_overview = assert_overview_matches_legacy(
        &empty,
        "today",
        yesterday_noon(),
        today_noon(),
        RequestSource::All,
    );
    assert_eq!(empty_overview.today_status, "ok");
    assert_eq!(empty_overview.today_note, "");
    assert_eq!(empty_overview.today_counts, zero_counts());
    assert_eq!(empty_overview.summary["requests"]["counts"], zero_counts());
    assert_eq!(
        empty_overview.trend["buckets"][10]["tokens"],
        json!({"kind": "exact", "value": 0})
    );

    let corrupt = temp.path().join("corrupt.jsonl");
    let corrupt_content = format!(
        "not-json\n{}\n{}",
        row(
            "2026-11-16T10:00:00+08:00",
            "m1",
            10,
            2,
            "ok",
            ID_F,
            "daily"
        ),
        row(
            "2026-11-17T10:00:00+08:00",
            "m1",
            20,
            4,
            "ok",
            ID_6,
            "daily"
        ),
    );
    fs::write(&corrupt, corrupt_content).expect("write corrupt ledger");
    let corrupt_overview = assert_overview_matches_legacy(
        &corrupt,
        "today",
        yesterday_noon(),
        today_noon(),
        RequestSource::All,
    );
    assert_eq!(corrupt_overview.today_status, "partial");
    assert_eq!(
        corrupt_overview.today_note,
        "账本有坏行/坏记录，可解析部分照常保留"
    );
    assert_eq!(corrupt_overview.today_counts["success"], json!(1));
    assert_eq!(
        corrupt_overview.trend["coverage"]["status"],
        json!("partial")
    );
    assert_eq!(
        corrupt_overview.summary["requests"]["counts"]["success"],
        json!(1)
    );

    let unavailable = temp.path().join("unavailable.jsonl");
    fs::create_dir(&unavailable).expect("create directory ledger path");
    let unavailable_overview = assert_overview_matches_legacy(
        &unavailable,
        "today",
        yesterday_noon(),
        today_noon(),
        RequestSource::All,
    );
    assert_eq!(unavailable_overview.today_status, "unavailable");
    assert_eq!(
        unavailable_overview.today_note,
        "账本读取失败或结构损坏：旧缓存不是本次读数"
    );
    assert_eq!(unavailable_overview.today_counts, json!({}));
    assert_eq!(
        unavailable_overview.trend["coverage"]["status"],
        json!("unavailable")
    );
    assert_eq!(
        unavailable_overview.summary["requests"]["counts"],
        json!({})
    );
}

#[test]
fn overview_matches_legacy_for_truncated_record_limit() {
    let temp = temp();
    let ledger = temp.path().join("truncated.jsonl");
    let line = r#"{"model":"m"}"#;
    let mut content = String::with_capacity((UM_LEDGER_RECORD_LIMIT + 1) * (line.len() + 1));
    for index in 0..=UM_LEDGER_RECORD_LIMIT {
        if index > 0 {
            content.push('\n');
        }
        content.push_str(line);
    }
    fs::write(&ledger, content).expect("write truncated ledger");

    let overview = assert_overview_matches_legacy(
        &ledger,
        "today",
        yesterday_noon(),
        today_noon(),
        RequestSource::All,
    );
    assert_eq!(overview.today_status, "partial");
    assert_eq!(
        overview.today_note,
        "账本超出有界读取上限，保留部分合计为下界"
    );
    assert_eq!(overview.today_counts, zero_counts());
    assert_eq!(overview.summary["requests"]["counts"], zero_counts());
    assert_eq!(overview.trend["coverage"]["status"], json!("partial"));
    assert_eq!(
        overview.trend["buckets"][0]["tokens"],
        json!({
            "kind": "atLeast",
            "value": 0,
            "note": "账本超出有界读取上限，保留部分合计为下界",
        })
    );
}

#[test]
fn overview_rejects_invalid_range_and_non_finite_times() {
    let temp = temp();
    let ledger = write_rows(&temp, &rich_rows());

    assert!(desktop_overview(
        &ledger,
        "90d",
        yesterday_noon(),
        today_noon(),
        RequestSource::All
    )
    .is_err());
    assert!(
        desktop_overview(&ledger, "today", f64::NAN, today_noon(), RequestSource::All).is_err()
    );
    assert!(desktop_overview(
        &ledger,
        "today",
        yesterday_noon(),
        f64::INFINITY,
        RequestSource::All
    )
    .is_err());
}
