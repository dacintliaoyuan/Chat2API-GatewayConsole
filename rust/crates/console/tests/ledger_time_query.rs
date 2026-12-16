//! Fixed-clock compatibility coverage for ledger timestamps written with
//! different RFC3339 offsets.

mod support;

use std::collections::BTreeSet;

use serde_json::{Value, json};
use um_console::local_summary::{LocalSummaryPaths, build_local_summary};
use um_console::local_um::{desktop_requests, desktop_trend, um_today};

use support::temp;

const NOW_MS: f64 = 1_794_888_000_000.0;

fn row(time: &str, model: &str, input_tokens: i64, output_tokens: i64) -> Value {
    json!({
        "time": time,
        "model": model,
        "input_tokens": input_tokens,
        "output_tokens": output_tokens,
        "usage_source": "upstream",
        "status": "ok",
        "request_id": format!("{input_tokens:032x}"),
    })
}

fn write_ledger(temp: &um_test_harness::TempDataDir, rows: &[Value]) -> std::path::PathBuf {
    let path = temp.path().join("usage-chat2api.jsonl");
    std::fs::write(
        &path,
        rows.iter()
            .map(Value::to_string)
            .collect::<Vec<_>>()
            .join("\n"),
    )
    .expect("write ledger");
    path
}

fn bucket<'a>(payload: &'a Value, label: &str) -> &'a Value {
    payload["buckets"]
        .as_array()
        .expect("buckets")
        .iter()
        .find(|bucket| bucket["label"] == json!(label))
        .expect("bucket label")
}

fn exact(value: i64) -> Value {
    json!({"kind": "exact", "value": value})
}

#[test]
fn mixed_offsets_share_absolute_instant_across_beijing_boundaries_and_read_faces() {
    let temp = temp();
    let ledger = write_ledger(
        &temp,
        &[
            row("2026-11-17T16:00:00Z", "next_day", 6, 6),
            row("2026-11-17T00:00:00+08:00", "positive", 20, 2),
            row("2026-11-16T15:59:59.999Z", "before_day", 5, 5),
            row("2026-11-16T21:30:00+05:30", "half_hour", 40, 4),
            row("2026-11-16T16:00:00Z", "zulu", 10, 1),
            row("2026-11-17T15:59:59.999Z", "end_of_day", 50, 5),
            row("2026-11-16T12:00:00-04:00", "negative", 30, 3),
        ],
    );

    let today = um_today(&ledger, NOW_MS);
    assert_eq!(today["today"]["day"], json!("2026-11-17"));
    assert_eq!(today["coverage"]["events"], json!(7));
    assert_eq!(today["coverage"]["scanned"], json!(5));
    assert_eq!(
        today["today"]["boundaries"],
        json!({
            "timezone": "Asia/Shanghai",
            "start": "2026-11-17T00:00:00+08:00",
            "end": "2026-11-18T00:00:00+08:00",
            "half_open": true,
        })
    );
    assert_eq!(today["today"]["tokens"]["input"], exact(150));
    assert_eq!(today["today"]["tokens"]["output"], exact(15));
    assert_eq!(today["today"]["tokens"]["total"], exact(165));
    assert_eq!(today["today"]["requests"]["recorded"], exact(5));

    let requests =
        desktop_requests(&ledger, "today", None, "all", "", None, 100, NOW_MS).expect("requests");
    let rows = requests["page"]["rows"].as_array().expect("rows");
    assert_eq!(rows.len(), 5);
    assert_eq!(rows[0]["model"], json!("end_of_day"));
    assert_eq!(rows[0]["at"], json!(1_794_931_199_999_i64));
    assert_eq!(
        rows[1..]
            .iter()
            .map(|row| row["model"].as_str().expect("model"))
            .collect::<BTreeSet<_>>(),
        BTreeSet::from(["half_hour", "negative", "positive", "zulu"])
    );
    assert!(
        rows[1..]
            .iter()
            .all(|row| row["at"] == json!(1_794_844_800_000_i64))
    );
    assert_eq!(requests["summary"]["tokens"]["total"], exact(165));
    assert_eq!(requests["summary"]["requests"]["recorded"], exact(5));

    let filtered = desktop_requests(
        &ledger,
        "today",
        Some("negative"),
        "all",
        "",
        None,
        100,
        NOW_MS,
    )
    .expect("filtered requests");
    let filtered_rows = filtered["page"]["rows"].as_array().expect("filtered rows");
    assert_eq!(filtered_rows.len(), 1);
    assert_eq!(filtered_rows[0]["model"], json!("negative"));
    assert_eq!(filtered["summary"]["tokens"]["total"], exact(33));
    assert_eq!(filtered["summary"]["requests"]["recorded"], exact(1));

    assert_eq!(bucket(&requests, "00:00")["tokens"], exact(110));
    assert_eq!(bucket(&requests, "00:00")["requests"], exact(4));
    assert_eq!(bucket(&requests, "23:00")["tokens"], exact(55));
    assert_eq!(bucket(&requests, "23:00")["requests"], exact(1));

    let trend = desktop_trend(&ledger, "today", NOW_MS).expect("trend");
    assert_eq!(bucket(&trend, "00:00")["tokens"], exact(110));
    assert_eq!(bucket(&trend, "23:00")["tokens"], exact(55));

    let summary = build_local_summary(&LocalSummaryPaths {
        usage_log: ledger,
        dsh_snapshot: temp.path().join("missing-dsh.json"),
    });
    assert_eq!(
        summary["services"]["chat2api"]["days"],
        json!([
            {"day": "2026-11-16", "requests": 1, "input": 5, "output": 5,
             "cache": 0, "reasoning": 0},
            {"day": "2026-11-17", "requests": 5, "input": 150, "output": 15,
             "cache": 0, "reasoning": 0},
            {"day": "2026-11-18", "requests": 1, "input": 6, "output": 6,
             "cache": 0, "reasoning": 0},
        ])
    );
    assert_eq!(
        summary["services"]["chat2api"]["tokens"],
        json!({"input": 161, "output": 26, "cache": 0, "reasoning": 0})
    );
}

#[test]
fn dst_fallback_and_runtime_offset_changes_remain_distinct_instants() {
    let temp = temp();
    let ledger = write_ledger(
        &temp,
        &[
            row("2026-11-01T10:00:00Z", "runtime_utc", 50, 5),
            row("2026-11-01T01:45:00-05:00", "after_fallback", 40, 4),
            row("2026-11-01T01:30:00-04:00", "fallback_first", 10, 1),
            row("2026-11-01T10:00:00+08:00", "runtime_plus8", 30, 3),
            row("2026-11-01T01:30:00-05:00", "fallback_second", 20, 2),
        ],
    );
    let now_ms = 1_793_520_000_000.0;

    let requests =
        desktop_requests(&ledger, "today", None, "all", "", None, 100, now_ms).expect("requests");
    let rows = requests["page"]["rows"].as_array().expect("rows");
    assert_eq!(
        rows.iter()
            .map(|row| {
                (
                    row["model"].as_str().expect("model"),
                    row["at"].as_i64().expect("at"),
                )
            })
            .collect::<Vec<_>>(),
        vec![
            ("runtime_utc", 1_793_527_200_000),
            ("after_fallback", 1_793_515_500_000),
            ("fallback_second", 1_793_514_600_000),
            ("fallback_first", 1_793_511_000_000),
            ("runtime_plus8", 1_793_498_400_000),
        ]
    );
    assert_eq!(requests["summary"]["tokens"]["total"], exact(165));
    assert_eq!(requests["summary"]["requests"]["recorded"], exact(5));

    assert_eq!(bucket(&requests, "10:00")["tokens"], exact(33));
    assert_eq!(bucket(&requests, "13:00")["tokens"], exact(11));
    assert_eq!(bucket(&requests, "14:00")["tokens"], exact(66));
    assert_eq!(bucket(&requests, "18:00")["tokens"], exact(55));

    let today = um_today(&ledger, now_ms);
    assert_eq!(today["today"]["tokens"]["total"], exact(165));
    assert_eq!(today["today"]["requests"]["recorded"], exact(5));
    assert_eq!(today["coverage"]["scanned"], json!(5));
}
