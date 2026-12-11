//! Request-page filters: model options from the ledger window, the six result
//! kinds, search over request ID/model/error and the reason an empty page shows.

mod common;

use std::path::Path;

use chrono::DateTime;
use serde_json::{json, Value};
use um_desktop::usage::{read_requests, Range};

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

fn ledger_row(at: &str, status: &str, model: &str, request_id: &str) -> Value {
    json!({
        "time": at,
        "service": "chat2api",
        "model": model,
        "stream": false,
        "status": status,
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

#[test]
fn model_options_come_from_the_current_ledger_window_sorted_and_deduped() {
    let tmp = common::TempDir::new("requests-models");
    let ledger = tmp.path().join("usage.jsonl");
    write_rows(
        &ledger,
        &[
            ledger_row("2026-11-20T00:01:00+08:00", "ok", "zeta", REQUEST),
            ledger_row("2026-11-20T00:02:00+08:00", "ok", "alpha", OTHER_REQUEST),
            ledger_row(
                "2026-11-20T00:03:00+08:00",
                "ok",
                "zeta",
                "22222222222222222222222222222222",
            ),
            ledger_row(
                "2026-11-19T23:59:00+08:00",
                "ok",
                "old-model",
                "33333333333333333333333333333333",
            ),
        ],
    );
    let now = time("2026-11-20T19:00:00+08:00");

    let today = read_requests(&ledger, Range::Today, None, 0, "", None, now);
    assert_eq!(today.models, vec!["alpha", "zeta"]);

    let all = read_requests(&ledger, Range::All, None, 0, "", None, now);
    assert_eq!(all.models, vec!["alpha", "old-model", "zeta"]);

    let filtered = read_requests(&ledger, Range::Today, Some("zeta"), 0, "", None, now);
    assert_eq!(filtered.rows.len(), 2);
    assert!(filtered.rows.iter().all(|row| row.model == "zeta"));
    assert_eq!(filtered.models, vec!["alpha", "zeta"]);
}

#[test]
fn six_result_filters_follow_the_ledger_status_and_unknown_is_not_folded() {
    let tmp = common::TempDir::new("requests-results");
    let ledger = tmp.path().join("usage.jsonl");
    write_rows(
        &ledger,
        &[
            ledger_row("2026-11-20T00:01:00+08:00", "ok", "alpha", REQUEST),
            ledger_row(
                "2026-11-20T00:02:00+08:00",
                "upstream_unavailable",
                "alpha",
                OTHER_REQUEST,
            ),
            ledger_row(
                "2026-11-20T00:03:00+08:00",
                "upstream_missing_finish_reason",
                "beta",
                "22222222222222222222222222222222",
            ),
            ledger_row(
                "2026-11-20T00:04:00+08:00",
                "client_disconnected",
                "beta",
                "33333333333333333333333333333333",
            ),
            ledger_row(
                "2026-11-20T00:05:00+08:00",
                "cancelled",
                "gamma",
                "44444444444444444444444444444444",
            ),
            ledger_row(
                "2026-11-20T00:06:00+08:00",
                "mystery_status",
                "gamma",
                "55555555555555555555555555555555",
            ),
            ledger_row(
                "2026-11-20T00:07:00+08:00",
                "",
                "delta",
                "66666666666666666666666666666666",
            ),
        ],
    );
    let now = time("2026-11-20T19:00:00+08:00");

    let cases = [
        (1, "成功", 1),
        (2, "失败", 1),
        (3, "截断", 1),
        (4, "客户端断开", 1),
        (5, "已取消", 1),
        (6, "未知", 2),
    ];
    for (index, label, count) in cases {
        let page = read_requests(&ledger, Range::Today, None, index, "", None, now);
        assert_eq!(page.rows.len(), count, "{label}");
        assert!(
            page.rows.iter().all(|row| row.result == label),
            "{label}: {:?}",
            page.rows.iter().map(|row| &row.result).collect::<Vec<_>>()
        );
    }

    let failed = read_requests(&ledger, Range::Today, None, 2, "", None, now);
    assert!(failed
        .rows
        .iter()
        .all(|row| row.model != "gamma" && row.model != "delta"));
    let unknown = read_requests(&ledger, Range::Today, None, 6, "", None, now);
    assert!(unknown.rows.iter().any(|row| row.model == "gamma"));
    assert!(unknown.rows.iter().any(|row| row.model == "delta"));
}
