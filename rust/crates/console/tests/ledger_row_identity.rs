use std::collections::BTreeMap;
use std::fs;

use chrono::DateTime;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use um_console::local_um::{desktop_requests, um_requests};
use um_test_harness::TempDataDir;

#[derive(Clone)]
struct Row {
    time: &'static str,
    time_ms: f64,
    model: &'static str,
    status: Value,
    input_tokens: Option<i64>,
    output_tokens: Option<i64>,
    cache_tokens: Option<i64>,
    cache_report_status: Option<&'static str>,
    reasoning_tokens: Option<i64>,
    duration_ms: Option<i64>,
    request_id: Option<&'static str>,
    usage_source: Option<&'static str>,
    estimated: bool,
}

impl Row {
    fn ledger_value(&self) -> Value {
        json!({
            "time": self.time,
            "model": self.model,
            "status": self.status,
            "input_tokens": self.input_tokens,
            "output_tokens": self.output_tokens,
            "cached_input_tokens": self.cache_tokens,
            "cache_report_status": self.cache_report_status,
            "reasoning_tokens": self.reasoning_tokens,
            "duration_ms": self.duration_ms,
            "request_id": self.request_id,
            "usage_source": self.usage_source,
            "estimated": self.estimated,
        })
    }

    fn legacy_payload(&self) -> Value {
        json!({
            "time": self.time_ms,
            "model": self.model,
            "status": self.status,
            "input": self.input_tokens,
            "output": self.output_tokens,
            "cache": self.cache_tokens,
            "cache_report_status": self.cache_report_status,
            "reasoning": self.reasoning_tokens,
            "duration": self.duration_ms,
            "request_id": self.request_id,
            "usage_source": self.usage_source,
            "estimated": self.estimated,
        })
    }

    fn legacy_json(&self) -> String {
        legacy_python_json(&self.legacy_payload())
    }

    fn digest(&self) -> String {
        let mut hasher = Sha256::new();
        hasher.update(self.legacy_json().as_bytes());
        format!("{:x}", hasher.finalize())[..16].to_string()
    }
}

fn legacy_python_json(value: &Value) -> String {
    match value {
        Value::Null => "null".to_string(),
        Value::Bool(value) => value.to_string(),
        Value::Number(number) => number.to_string(),
        Value::String(text) => serde_json::to_string(text).expect("serialize reference string"),
        Value::Array(items) => format!(
            "[{}]",
            items
                .iter()
                .map(legacy_python_json)
                .collect::<Vec<_>>()
                .join(", ")
        ),
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            format!(
                "{{{}}}",
                keys.iter()
                    .map(|key| format!(
                        "{}: {}",
                        serde_json::to_string(key).expect("serialize reference key"),
                        legacy_python_json(&map[*key])
                    ))
                    .collect::<Vec<_>>()
                    .join(", ")
            )
        }
    }
}

fn time_ms(text: &str) -> f64 {
    DateTime::parse_from_rfc3339(text)
        .expect("timestamp")
        .timestamp_millis() as f64
}

fn now() -> f64 {
    time_ms("2026-11-17T12:00:00+08:00")
}

fn fixture_rows() -> Vec<Row> {
    let same_ms = "2026-11-17T10:00:00.123+08:00";
    let same_time = time_ms(same_ms);
    let complex = Row {
        time: same_ms,
        time_ms: same_time,
        model: "模型 \"引号\"\\反斜杠\n换行\t制表",
        status: json!({
            "z": [null, true, "é\n", 2.5],
            "a": {"β": 1, "A": "雪\"\\\n"},
        }),
        input_tokens: Some(17),
        output_tokens: None,
        cache_tokens: Some(0),
        cache_report_status: Some("reported"),
        reasoning_tokens: None,
        duration_ms: Some(1250),
        request_id: Some("req-\"雪\"\\\n"),
        usage_source: Some("partial"),
        estimated: true,
    };
    let multilingual = Row {
        time: same_ms,
        time_ms: same_time,
        model: "m1 多语言",
        status: json!("ok"),
        input_tokens: Some(2),
        output_tokens: Some(3),
        cache_tokens: None,
        cache_report_status: Some("unreported"),
        reasoning_tokens: Some(4),
        duration_ms: None,
        request_id: Some("bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"),
        usage_source: Some("estimated"),
        estimated: false,
    };
    let array_status = Row {
        time: same_ms,
        time_ms: same_time,
        model: "m2",
        status: json!([1.25, {"雪": "\\\n"}, null]),
        input_tokens: Some(0),
        output_tokens: Some(0),
        cache_tokens: Some(1),
        cache_report_status: None,
        reasoning_tokens: Some(0),
        duration_ms: Some(100),
        request_id: None,
        usage_source: None,
        estimated: false,
    };
    let null_status = Row {
        time: same_ms,
        time_ms: same_time,
        model: "m2",
        status: Value::Null,
        input_tokens: None,
        output_tokens: None,
        cache_tokens: None,
        cache_report_status: Some("reported"),
        reasoning_tokens: None,
        duration_ms: None,
        request_id: Some("cccccccccccccccccccccccccccccccc"),
        usage_source: Some("none"),
        estimated: true,
    };
    let older = Row {
        time: "2026-11-17T09:00:00+08:00",
        time_ms: time_ms("2026-11-17T09:00:00+08:00"),
        model: "m1",
        status: json!("failed"),
        input_tokens: Some(5),
        output_tokens: Some(6),
        cache_tokens: Some(7),
        cache_report_status: Some("reported"),
        reasoning_tokens: Some(8),
        duration_ms: Some(2000),
        request_id: Some("dddddddddddddddddddddddddddddddd"),
        usage_source: Some("upstream"),
        estimated: false,
    };

    vec![
        complex.clone(),
        multilingual,
        complex,
        array_status,
        null_status,
        older,
    ]
}

fn write_ledger(temp: &TempDataDir, rows: &[Row]) -> std::path::PathBuf {
    let path = temp.path().join("usage-chat2api.jsonl");
    fs::write(
        &path,
        rows.iter()
            .map(Row::ledger_value)
            .map(|row| row.to_string())
            .collect::<Vec<_>>()
            .join("\n"),
    )
    .expect("write ledger");
    path
}

fn row_keys(payload: &Value) -> Vec<String> {
    payload["page"]["rows"]
        .as_array()
        .expect("rows")
        .iter()
        .map(|row| row["key"].as_str().expect("row key").to_string())
        .collect()
}

fn expected_keys(rows: &[Row], mut include: impl FnMut(&Row) -> bool) -> Vec<String> {
    let mut occurrences: BTreeMap<String, usize> = BTreeMap::new();
    let mut entries = Vec::new();
    for row in rows {
        let digest = row.digest();
        let occurrence = *occurrences.get(&digest).unwrap_or(&0);
        occurrences.insert(digest.clone(), occurrence + 1);
        if include(row) {
            entries.push((row.time_ms, format!("chat2api:{digest}:{occurrence}")));
        }
    }
    entries.sort_by(|left, right| {
        right
            .0
            .partial_cmp(&left.0)
            .expect("finite timestamp")
            .then_with(|| left.1.cmp(&right.1))
    });
    entries.into_iter().map(|(_, key)| key).collect()
}

#[test]
fn row_keys_match_legacy_python_json_for_all_field_shapes() {
    let rows = fixture_rows();
    assert_eq!(
        rows[0].legacy_json(),
        concat!(
            r#"{"cache": 0, "cache_report_status": "reported", "duration": 1250, "#,
            r#""estimated": true, "input": 17, "#,
            r#""model": "模型 \"引号\"\\反斜杠\n换行\t制表", "output": null, "#,
            r#""reasoning": null, "request_id": "req-\"雪\"\\\n", "#,
            r#""status": {"a": {"A": "雪\"\\\n", "β": 1}, "z": [null, true, "é\n", 2.5]}, "#,
            r#""time": 1794880800123.0, "usage_source": "partial"}"#
        )
    );

    let expected = expected_keys(&rows, |_| true);
    let temp = TempDataDir::new("um-ledger-row-identity-").expect("temp dir");
    let ledger = write_ledger(&temp, &rows);

    let cloud = um_requests(&ledger, "today", None, "all", "", None, 50, now())
        .expect("cloud request rows");
    let desktop = desktop_requests(&ledger, "today", None, "all", "", None, 50, now())
        .expect("desktop request rows");
    let filtered = desktop_requests(&ledger, "today", Some("m1"), "success", "", None, 50, now())
        .expect("filtered desktop request rows");

    assert_eq!(row_keys(&cloud), expected);
    assert_eq!(row_keys(&desktop), expected);
    assert_eq!(
        row_keys(&filtered),
        expected_keys(&rows, |row| {
            row.model == "m1" && row.status == json!("ok")
        })
    );
}

#[test]
fn early_cursor_preserves_legacy_keys_for_duplicates_at_one_millisecond() {
    let rows = fixture_rows();
    let expected = expected_keys(&rows, |_| true);
    let temp = TempDataDir::new("um-ledger-row-cursor-").expect("temp dir");
    let ledger = write_ledger(&temp, &rows);

    let first =
        um_requests(&ledger, "today", None, "all", "", None, 3, now()).expect("first request page");
    assert_eq!(row_keys(&first), expected[..3]);
    let cursor = first["page"]["earlier"]
        .as_str()
        .expect("early cursor")
        .to_string();

    let second = um_requests(&ledger, "today", None, "all", "", Some(&cursor), 50, now())
        .expect("second request page");
    assert_eq!(row_keys(&second), expected[3..]);

    let duplicate_prefix = format!("chat2api:{}:", rows[0].digest());
    let duplicate_suffixes = expected
        .iter()
        .filter_map(|key| key.strip_prefix(&duplicate_prefix))
        .collect::<Vec<_>>();
    assert_eq!(duplicate_suffixes, vec!["0", "1"]);
}
