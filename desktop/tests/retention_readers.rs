use std::path::Path;

use chrono::{FixedOffset, TimeZone};
use serde_json::{json, Value};
use tempfile::TempDir;
use um_console::local_um::{
    desktop_requests, scoped_requests, scoped_trend, um_requests, um_today, RequestSource,
};

fn noon_ms() -> f64 {
    FixedOffset::east_opt(8 * 3600)
        .expect("Beijing offset")
        .with_ymd_and_hms(2026, 12, 15, 12, 0, 0)
        .single()
        .expect("fixed Beijing noon")
        .timestamp_millis() as f64
}

fn ledger_row(
    model: &str,
    request_id: Option<&str>,
    retained: Option<&str>,
    request_source: &str,
) -> Value {
    let mut row = json!({
        "time": "2026-12-15T10:00:00+08:00",
        "service": "chat2api",
        "model": model,
        "request_source": request_source,
        "attribution": "absent",
    });
    if let Some(request_id) = request_id {
        row["request_id"] = json!(request_id);
        row["protocol"] = json!("chat");
        row["stream"] = json!(true);
        row["key_id"] = Value::Null;
    }
    if let Some(retained) = retained {
        row["desktop_retained"] = json!(retained);
    }
    row
}

fn write_rows(path: &Path, rows: &[Value]) {
    std::fs::create_dir_all(path.parent().expect("ledger parent")).expect("ledger dir");
    std::fs::write(
        path,
        rows.iter()
            .map(Value::to_string)
            .collect::<Vec<_>>()
            .join("\n")
            + "\n",
    )
    .expect("write ledger");
}

fn seed_ledger(dir: &TempDir) -> std::path::PathBuf {
    let path = dir.path().join("usage-chat2api.jsonl");
    let mut legacy = ledger_row(
        "legacy",
        Some("11111111111111111111111111111111"),
        None,
        "daily",
    );
    legacy["status"] = json!("ok");
    legacy["input_tokens"] = json!(10);
    legacy["output_tokens"] = json!(5);
    legacy["duration_ms"] = json!(1000);
    legacy["first_token_ms"] = json!(100);
    legacy["cached_input_tokens"] = json!(0);
    legacy["cache_report_status"] = json!("reported");
    legacy["reasoning_tokens"] = json!(0);
    legacy["usage_source"] = json!("upstream");
    legacy["estimated"] = json!(false);

    let mut usage = ledger_row("usage-only", None, Some("usage"), "speed_test");
    usage["status"] = json!("ok");
    usage["input_tokens"] = json!(100);
    usage["output_tokens"] = json!(20);
    usage["duration_ms"] = json!(2000);
    usage["first_token_ms"] = json!(200);
    usage["cached_input_tokens"] = json!(0);
    usage["cache_report_status"] = json!("reported");
    usage["reasoning_tokens"] = json!(0);
    usage["usage_source"] = json!("upstream");
    usage["estimated"] = json!(false);

    let requests = ledger_row(
        "requests-only",
        Some("33333333333333333333333333333333"),
        Some("requests"),
        "context_probe",
    );

    write_rows(&path, &[legacy, usage, requests]);
    path
}

#[test]
fn usage_readers_exclude_request_only_rows_and_keep_legacy_and_source_groups() {
    let dir = TempDir::new().expect("temp dir");
    let ledger = seed_ledger(&dir);
    let now = noon_ms();

    let trend = scoped_trend(&ledger, "today", now, RequestSource::All).expect("usage trend");
    assert_eq!(trend["coverage"]["scanned"], json!(2));
    assert_eq!(trend["total"]["tokens"]["value"], json!(135));
    assert_eq!(trend["total"]["requests"]["value"], json!(2));

    let daily = scoped_trend(&ledger, "today", now, RequestSource::Daily).expect("daily usage");
    assert_eq!(daily["coverage"]["scanned"], json!(1));
    assert_eq!(daily["total"]["tokens"]["value"], json!(15));
    let test = scoped_trend(&ledger, "today", now, RequestSource::Test).expect("test usage");
    assert_eq!(test["coverage"]["scanned"], json!(1));
    assert_eq!(test["total"]["tokens"]["value"], json!(120));

    let today = um_today(&ledger, now);
    assert_eq!(today["today"]["tokens"]["total"]["value"], json!(135));
    assert_eq!(today["today"]["requests"]["recorded"]["value"], json!(2));
    assert_eq!(today["coverage"]["events"], json!(2));
}

#[test]
fn request_readers_exclude_usage_only_rows_and_keep_real_missing_readings() {
    let dir = TempDir::new().expect("temp dir");
    let ledger = seed_ledger(&dir);
    let now = noon_ms();

    let all = scoped_requests(
        &ledger,
        "today",
        None,
        "all",
        "",
        None,
        100,
        now,
        RequestSource::All,
    )
    .expect("request page");
    let rows = all["page"]["rows"].as_array().expect("request rows");
    assert_eq!(rows.len(), 2);
    assert_eq!(all["models"], json!(["legacy", "requests-only"]));
    assert_eq!(all["summary"]["requests"]["recorded"]["value"], json!(2));
    let requests_only = rows
        .iter()
        .find(|row| row["model"] == json!("requests-only"))
        .expect("request-only row");
    assert_eq!(requests_only["input"]["kind"], json!("unknown"));
    assert_eq!(requests_only["output"]["kind"], json!("unknown"));
    assert_eq!(requests_only["durationMs"]["kind"], json!("unknown"));
    assert_eq!(requests_only["speed"]["kind"], json!("missing"));

    let daily = scoped_requests(
        &ledger,
        "today",
        None,
        "all",
        "",
        None,
        100,
        now,
        RequestSource::Daily,
    )
    .expect("daily requests");
    assert_eq!(daily["page"]["rows"].as_array().map(Vec::len), Some(1));
    assert_eq!(daily["models"], json!(["legacy"]));

    let test = scoped_requests(
        &ledger,
        "today",
        None,
        "all",
        "",
        None,
        100,
        now,
        RequestSource::Test,
    )
    .expect("test requests");
    assert_eq!(test["page"]["rows"].as_array().map(Vec::len), Some(1));
    assert_eq!(test["models"], json!(["requests-only"]));

    let desktop = desktop_requests(&ledger, "today", None, "all", "", None, 100, now)
        .expect("desktop request page");
    assert_eq!(desktop["page"]["rows"].as_array().map(Vec::len), Some(2));
    assert_eq!(
        desktop["summary"]["requests"]["recorded"]["value"],
        json!(2)
    );

    let plain =
        um_requests(&ledger, "today", None, "all", "", None, 100, now).expect("plain request page");
    assert_eq!(plain["models"], json!(["legacy", "requests-only"]));
}
