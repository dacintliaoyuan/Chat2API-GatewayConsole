mod support;

use std::collections::BTreeMap;
use std::fs;
use std::io::Write;

use chrono::DateTime;
use serde_json::{json, Value};
use um_console::local_um::{
    desktop_requests, scoped_requests, um_requests, visit_request_export_rows,
    RequestExportCoverage, RequestExportError, RequestSource,
};

use support::*;

fn beijing_ms(text: &str) -> f64 {
    DateTime::parse_from_rfc3339(text)
        .expect("timestamp")
        .timestamp_millis() as f64
}

fn now() -> f64 {
    beijing_ms("2026-11-17T12:00:00+08:00")
}

fn write_ledger_rows(temp: &um_test_harness::TempDataDir, rows: &[Value]) -> std::path::PathBuf {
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

fn logical_row(
    time: &str,
    model: &str,
    request_id: &str,
    input_tokens: i64,
    output_tokens: i64,
) -> Value {
    json!({
        "time": time,
        "model": model,
        "input_tokens": input_tokens,
        "output_tokens": output_tokens,
        "duration_ms": 1000,
        "request_id": request_id,
        "usage_source": "upstream",
        "status": "ok",
    })
}

fn row_keys(payload: &Value) -> Vec<String> {
    payload["page"]["rows"]
        .as_array()
        .expect("rows")
        .iter()
        .map(|row| row["key"].as_str().expect("row key").to_string())
        .collect()
}

fn cursor(payload: &Value) -> Option<String> {
    payload["page"]["earlier"].as_str().map(str::to_string)
}

fn fixture_time(offset_ms: i64) -> String {
    let ms = 10 * 3_600_000 + offset_ms;
    let hour = ms / 3_600_000;
    let minute = (ms / 60_000) % 60;
    let second = (ms / 1_000) % 60;
    let millis = ms % 1_000;
    format!("2026-11-17T{hour:02}:{minute:02}:{second:02}.{millis:03}+08:00")
}

fn export_fixture_rows() -> Vec<Value> {
    let mut rows = Vec::new();
    for index in 0..125i64 {
        let effective = if index < 3 { 0 } else { index };
        let offset_ms = if index < 4 {
            123
        } else {
            123 + (index - 3) * 1_000
        };
        let time = fixture_time(offset_ms);
        let request_id = format!("{:032x}", effective + 1);
        let mut row = json!({
            "time": time,
            "model": if effective % 3 == 0 { "alpha" } else { "beta" },
            "input_tokens": if effective % 5 == 0 { 0 } else { (effective % 7) + 1 },
            "output_tokens": if effective % 5 == 0 { 0 } else { (effective % 4) + 1 },
            "duration_ms": if effective % 9 == 0 { 0 } else { 900 + effective },
            "first_token_ms": if effective % 8 == 0 { -1 } else { 80 + effective },
            "request_id": request_id,
            "usage_source": if effective % 5 == 0 { "none" } else { "upstream" },
            "status": if effective % 6 == 0 { "upstream_unavailable" } else { "ok" },
            "request_source": match effective % 3 {
                0 => "daily",
                1 => "speed_test",
                _ => "context_probe",
            },
        });
        if index == 11 {
            row["desktop_trace"] = json!([
                {"at": beijing_ms(&time) as i64 + 5, "event": "retry"}
            ]);
        }
        if index == 12 {
            row["desktop_retained"] = json!("usage");
        }
        if index == 13 {
            row["time"] = json!("2026-11-16T21:00:00.123-05:00");
        }
        rows.push(row);
        if index == 10 {
            let mut retry = logical_row(
                &fixture_time(offset_ms + 5),
                "alpha",
                &format!("{:032x}", index + 1),
                0,
                0,
            );
            retry["status"] = json!("upstream_transient_retried");
            retry["usage_source"] = json!("none");
            rows.push(retry);
        }
    }
    rows
}

fn all_scoped_rows(
    ledger: &std::path::Path,
    window: &str,
    model: Option<&str>,
    result: &str,
    search: &str,
    now_ms: f64,
    source: RequestSource,
) -> Vec<Value> {
    let mut rows = Vec::new();
    let mut cursor: Option<String> = None;
    let mut pages = 0;
    loop {
        let payload = scoped_requests(
            ledger,
            window,
            model,
            result,
            search,
            cursor.as_deref(),
            7,
            now_ms,
            source,
        )
        .expect("scoped request page");
        rows.extend(
            payload["page"]["rows"]
                .as_array()
                .expect("page rows")
                .iter()
                .cloned(),
        );
        pages += 1;
        assert!(pages < 100, "pagination did not terminate");
        match payload["page"]["earlier"].as_str() {
            Some(next) => cursor = Some(next.to_string()),
            None => return rows,
        }
    }
}

#[test]
fn export_traversal_uses_one_startup_snapshot_when_the_ledger_changes() {
    let temp = temp();
    let ledger = write_ledger_rows(&temp, &export_fixture_rows());
    let filters = [
        (None, "all", "", RequestSource::All),
        (Some("alpha"), "all", "", RequestSource::All),
        (None, "failed", "", RequestSource::All),
        (None, "retried", "", RequestSource::All),
        (None, "all", "alpha", RequestSource::All),
        (None, "all", "", RequestSource::Daily),
        (None, "all", "", RequestSource::Test),
    ];
    let expected: Vec<Vec<Value>> = filters
        .iter()
        .map(|(model, result, search, source)| {
            all_scoped_rows(
                &ledger,
                "today",
                *model,
                result,
                search,
                now(),
                *source,
            )
        })
        .collect();
    for ((model, result, search, source), expected_rows) in filters.into_iter().zip(expected) {
        write_ledger_rows(&temp, &export_fixture_rows());
        let mut visited = Vec::new();
        let mut changed = false;
        let appended_id = "ffffffffffffffffffffffffffffffff";
        let outcome = visit_request_export_rows(
            &ledger,
            "today",
            model,
            result,
            search,
            now(),
            source,
            |row| {
                if !changed {
                    changed = true;
                    let appended = logical_row(
                        "2026-11-17T11:00:00+08:00",
                        "appended",
                        appended_id,
                        99,
                        99,
                    );
                    let mut file = fs::OpenOptions::new()
                        .append(true)
                        .open(&ledger)
                        .expect("append ledger");
                    writeln!(file, "{appended}").expect("append row");
                    fs::remove_file(&ledger).expect("remove ledger");
                }
                visited.push(row);
                Ok::<(), ()>(())
            },
        )
        .expect("export traversal");
        assert_eq!(outcome, RequestExportCoverage::Complete);
        assert!(changed, "the callback must receive at least one row");
        assert_eq!(visited, expected_rows);
        assert!(
            visited.iter().all(|row| row["requestId"] != json!(appended_id)),
            "rows appended after startup must not enter the snapshot"
        );
        assert!(!ledger.exists());
    }
}

#[test]
fn export_traversal_stops_immediately_when_the_callback_cancels() {
    let temp = temp();
    let ledger = write_ledger_rows(&temp, &export_fixture_rows());
    let mut visited = 0usize;
    let error = visit_request_export_rows(
        &ledger,
        "today",
        None,
        "all",
        "",
        now(),
        RequestSource::All,
        |_row| {
            visited += 1;
            if visited == 5 {
                Err("cancelled")
            } else {
                Ok(())
            }
        },
    )
    .expect_err("callback cancellation must stop the export");
    assert!(matches!(error, RequestExportError::Visit("cancelled")));
    assert_eq!(visited, 5);
}

#[test]
fn cursor_pages_keep_duplicate_digests_and_same_millisecond_order() {
    let temp = temp();
    let time = "2026-11-17T10:00:00+08:00";
    let first = logical_row(time, "m1", "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", 10, 2);
    let second = logical_row(time, "m2", "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb", 20, 4);
    let ledger = write_ledger_rows(
        &temp,
        &[
            first.clone(),
            second.clone(),
            first.clone(),
            second.clone(),
            first.clone(),
            second.clone(),
        ],
    );

    let full =
        um_requests(&ledger, "today", None, "all", "", None, 50, now()).expect("full request page");
    let expected_keys = row_keys(&full);
    assert_eq!(expected_keys.len(), 6);
    assert!(full["page"]["rows"]
        .as_array()
        .expect("full rows")
        .iter()
        .all(|row| row["at"] == json!(beijing_ms(time) as i64)));
    let mut sorted_keys = expected_keys.clone();
    sorted_keys.sort();
    assert_eq!(expected_keys, sorted_keys);

    let mut suffixes: BTreeMap<String, Vec<usize>> = BTreeMap::new();
    for key in &expected_keys {
        let (prefix, suffix) = key.rsplit_once(':').expect("occurrence suffix");
        suffixes
            .entry(prefix.to_string())
            .or_default()
            .push(suffix.parse::<usize>().expect("numeric suffix"));
    }
    assert_eq!(suffixes.len(), 2);
    assert!(suffixes.values().all(|values| values == &vec![0, 1, 2]));

    let first_page =
        um_requests(&ledger, "today", None, "all", "", None, 2, now()).expect("first page");
    let first_cursor = cursor(&first_page).expect("first page cursor");
    let second_page = um_requests(
        &ledger,
        "today",
        None,
        "all",
        "",
        Some(&first_cursor),
        2,
        now(),
    )
    .expect("second page");
    let repeated_second_page = um_requests(
        &ledger,
        "today",
        None,
        "all",
        "",
        Some(&first_cursor),
        2,
        now(),
    )
    .expect("repeated second page");
    assert_eq!(second_page["page"], repeated_second_page["page"]);

    let mut paginated_keys = row_keys(&first_page);
    let mut next_cursor = cursor(&second_page);
    paginated_keys.extend(row_keys(&second_page));
    let mut pages = 2;
    while let Some(value) = next_cursor {
        assert!(pages < 10, "pagination did not terminate");
        let page = um_requests(&ledger, "today", None, "all", "", Some(&value), 2, now())
            .expect("next page");
        paginated_keys.extend(row_keys(&page));
        next_cursor = cursor(&page);
        pages += 1;
    }
    assert_eq!(pages, 3);
    assert_eq!(paginated_keys, expected_keys);
}

#[test]
fn occurrence_suffix_is_assigned_before_the_retry_filter() {
    let temp = temp();
    let time = "2026-11-17T10:00:00+08:00";
    let mut first = logical_row(time, "m1", "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", 10, 2);
    first["desktop_trace"] = json!([
        {"at": beijing_ms(time) as i64 + 500, "event": "complete"}
    ]);
    let mut second = first.clone();
    second["desktop_trace"] = json!([
        {"at": beijing_ms(time) as i64 + 500, "event": "retry"}
    ]);
    let ledger = write_ledger_rows(&temp, &[first, second]);

    let all =
        um_requests(&ledger, "today", None, "all", "", None, 50, now()).expect("all request rows");
    let all_keys = row_keys(&all);
    assert_eq!(all_keys.len(), 2);
    assert!(all_keys[0].ends_with(":0"));
    assert!(all_keys[1].ends_with(":1"));

    let retried = desktop_requests(&ledger, "today", None, "retried", "", None, 50, now())
        .expect("retried request rows");
    let retried_keys = row_keys(&retried);
    assert_eq!(retried_keys.len(), 1);
    assert!(
        retried_keys[0].ends_with(":1"),
        "occurrence changed after filtering: {retried_keys:?}"
    );
}

#[test]
fn page_rows_keep_unknown_usage_and_attached_retries() {
    let temp = temp();
    let request_id = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    let mut logical = logical_row("2026-11-17T11:00:00+08:00", "m1", request_id, 0, 0);
    logical["usage_source"] = json!("none");
    let mut retry = logical_row("2026-11-17T11:00:05+08:00", "m1", request_id, 0, 0);
    retry["usage_source"] = json!("none");
    retry["status"] = json!("upstream_transient_retried");
    let older = logical_row(
        "2026-11-17T10:00:00+08:00",
        "m2",
        "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
        10,
        2,
    );
    let ledger = write_ledger_rows(&temp, &[logical, retry, older]);

    let payload = desktop_requests(&ledger, "today", None, "all", "", None, 1, now())
        .expect("desktop request page");
    let rows = payload["page"]["rows"].as_array().expect("rows");
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["input"]["kind"], json!("unknown"));
    assert_eq!(rows[0]["output"]["kind"], json!("unknown"));
    assert_eq!(rows[0]["retries"].as_array().map(Vec::len), Some(1));
    assert_eq!(
        rows[0]["retries"][0]["note"],
        json!("物理重试记录：upstream_transient_retried；本次记录是估算下界")
    );
    assert_eq!(
        payload["summary"]["requests"]["recorded"],
        json!({"kind": "exact", "value": 2})
    );
}

#[test]
fn desktop_second_page_keeps_full_summary_and_attached_retry_usage() {
    let temp = temp();
    let first_id = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    let second_id = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
    let third_id = "cccccccccccccccccccccccccccccccc";
    let first = logical_row("2026-11-17T11:00:00+08:00", "m1", first_id, 10, 2);
    let mut retry = logical_row("2026-11-17T11:00:05+08:00", "m1", first_id, 5, 0);
    retry["status"] = json!("upstream_transient_retried");
    let second = logical_row("2026-11-17T10:00:00+08:00", "m1", second_id, 20, 4);
    let third = logical_row("2026-11-17T09:00:00+08:00", "m1", third_id, 30, 6);
    let ledger = write_ledger_rows(&temp, &[first, retry, second, third]);

    let full = desktop_requests(&ledger, "today", Some("m1"), "all", "", None, 50, now())
        .expect("full desktop page");
    let first_page =
        desktop_requests(&ledger, "today", Some("m1"), "all", "", None, 1, now())
            .expect("first desktop page");
    let first_cursor = cursor(&first_page).expect("first page cursor");
    let second_page = desktop_requests(
        &ledger,
        "today",
        Some("m1"),
        "all",
        "",
        Some(&first_cursor),
        1,
        now(),
    )
    .expect("second desktop page");

    let full_rows = full["page"]["rows"].as_array().expect("full rows");
    let first_rows = first_page["page"]["rows"].as_array().expect("first rows");
    let second_rows = second_page["page"]["rows"].as_array().expect("second rows");
    assert_eq!(full_rows.len(), 3);
    assert_eq!(first_rows.len(), 1);
    assert_eq!(second_rows.len(), 1);
    assert_eq!(first_rows[0]["requestId"], json!(first_id));
    assert_eq!(second_rows[0]["requestId"], json!(second_id));
    assert_ne!(first_rows[0]["key"], second_rows[0]["key"]);
    assert_eq!(first_rows[0]["retries"].as_array().map(Vec::len), Some(1));

    assert_eq!(first_page["summary"], full["summary"]);
    assert_eq!(second_page["summary"], full["summary"]);
    assert_eq!(
        second_page["summary"]["tokens"]["total"],
        json!({"kind": "exact", "value": 77})
    );
    assert_eq!(
        second_page["summary"]["requests"]["recorded"],
        json!({"kind": "exact", "value": 3})
    );
    assert_eq!(second_page["summary"]["requests"]["counts"]["success"], json!(3));
}
