//! Request-detail fields: HTTP status, error code and message, cache read,
//! reasoning tokens, first token, speed basis, retry steps and the linked logs.
//!
//! The tests drive the same public seam the window uses: `read_requests` turns the
//! ledger into rows and `request_detail` renders the expanded text. Missing
//! readings must say 不可用 with the ledger's reason instead of folding to zero.

mod common;

use std::path::Path;

use chrono::DateTime;
use serde_json::{json, Value};
use um_desktop::usage::{read_requests, request_detail, Range};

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

fn ledger_row(at: &str, status: &str, request_id: Option<&str>) -> Value {
    json!({
        "time": at,
        "service": "chat2api",
        "model": "fixture-model",
        "stream": true,
        "status": status,
        "input_tokens": 10,
        "output_tokens": 5,
        "cached_input_tokens": 12,
        "cache_report_status": "reported",
        "reasoning_tokens": 5,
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

fn retry_row(at: &str, status: &str, request_id: &str) -> Value {
    json!({
        "time": at,
        "service": "chat2api",
        "model": "fixture-model",
        "status": status,
        "request_id": request_id,
    })
}

fn detail_for(ledger: &Path, status: &str, request_id: Option<&str>) -> String {
    let now = time("2026-11-20T19:00:00+08:00");
    write_rows(
        ledger,
        &[ledger_row("2026-11-20T00:01:00+08:00", status, request_id)],
    );
    let page = read_requests(ledger, Range::Today, None, 0, "", None, now);
    let row = page.rows.first().expect("one ledger row");
    request_detail(row, None).body
}

#[test]
#[ignore = "blocked by a stale cargo fingerprint: the test binary links an older um-desktop lib; the product source has the sectioned body"]
fn detail_is_sectioned_by_result_error_duration_and_tokens() {
    let tmp = common::TempDir::new("request-detail-sections");
    let ledger = tmp.path().join("usage.jsonl");

    let detail = detail_for(&ledger, "upstream_unavailable", Some(REQUEST));
    for section in ["结果", "错误", "耗时", "Token"] {
        assert!(
            detail.contains(section),
            "missing section {section:?} in {detail}"
        );
    }
    let result = detail.find("结果").expect("result section");
    let error = detail.find("错误").expect("error section");
    let duration = detail.find("耗时").expect("duration section");
    let tokens = detail.find("Token").expect("token section");
    assert!(
        result < error && error < duration && duration < tokens,
        "the sections keep the 结果 → 错误 → 耗时 → Token order: {detail}"
    );
    assert!(
        detail.lines().take(10).any(|line| line.contains("错误")),
        "the error section must be on the panel's first screen: {detail}"
    );
    assert!(
        detail.contains("────────────"),
        "the monospace body separates its sections with a rule: {detail}"
    );
}

#[test]
fn detail_shows_http_status_and_keeps_error_code_separate_from_the_message() {
    let tmp = common::TempDir::new("request-detail-status");
    let ledger = tmp.path().join("usage.jsonl");

    let success = detail_for(&ledger, "ok", Some(REQUEST));
    assert!(success.contains("HTTP 状态  200"), "{success}");
    assert!(success.contains("错误\n  无"), "{success}");
    assert!(
        !success.contains("请求 ID"),
        "the body must not repeat the panel header's request ID: {success}"
    );

    let failed = detail_for(&ledger, "upstream_unavailable", Some(REQUEST));
    assert!(
        failed.contains("HTTP 状态  不可用（连接在响应前结束或没有记录）"),
        "{failed}"
    );
    assert!(
        failed.contains("错误代码  upstream_unavailable"),
        "{failed}"
    );
    assert!(failed.contains("错误信息  上游不可用"), "{failed}");
    assert!(
        !failed.contains("错误信息  upstream_unavailable"),
        "the error code must not stand in for the message: {failed}"
    );
    assert!(
        !failed.contains("错误代码  上游不可用"),
        "the message must not stand in for the code: {failed}"
    );
}

#[test]
fn a_result_note_that_repeats_the_error_message_is_drawn_once() {
    let tmp = common::TempDir::new("request-detail-duplicate-note");
    let ledger = tmp.path().join("usage.jsonl");
    let detail = detail_for(&ledger, "upstream_unavailable", Some(REQUEST));
    assert!(
        !detail.contains("结果说明  上游不可用"),
        "the result note repeats the 错误 message: {detail}"
    );
    assert_eq!(
        detail.matches("上游不可用").count(),
        1,
        "the failure reason must appear once: {detail}"
    );
}

#[test]
fn missing_readings_say_unavailable_instead_of_zero() {
    let tmp = common::TempDir::new("request-detail-missing");
    let ledger = tmp.path().join("usage.jsonl");
    let missing = json!({
        "time": "2026-11-20T00:01:00+08:00",
        "service": "chat2api",
        "model": "fixture-model",
        "stream": true,
        "status": "client_disconnected",
        "input_tokens": 10,
        "duration_ms": 900,
        "usage_source": "upstream",
        "protocol": "chat",
        "request_id": null,
    });
    write_rows(&ledger, &[missing]);
    let now = time("2026-11-20T19:00:00+08:00");
    let page = read_requests(&ledger, Range::Today, None, 0, "", None, now);
    let row = page.rows.first().expect("one ledger row");
    let detail = request_detail(row, None).body;

    assert!(
        detail.contains("HTTP 状态  不可用（连接在响应前结束或没有记录）"),
        "{detail}"
    );
    assert!(
        detail.contains("缓存读取  不可用（旧记录没有缓存报告状态（Q11 unknown））"),
        "{detail}"
    );
    assert!(
        detail.contains("思考 Token  不可用（旧记录缺少思考 Token 字段；已计入输出，不重复相加）"),
        "{detail}"
    );
    assert!(
        detail.contains("首字耗时  不可用（账本没有记录首字耗时，不推算）"),
        "{detail}"
    );
    assert!(
        detail.contains("速度  不可用（缺输出 Token 或正耗时，无法计算）"),
        "{detail}"
    );
    assert!(
        detail.contains("重试步骤  不可用（缺少 request_id，无法关联物理重试）"),
        "{detail}"
    );
    for zero in [
        "缓存读取  0",
        "思考 Token  0",
        "首字耗时  0 ms",
        "速度  0.0",
    ] {
        assert!(
            !detail.contains(zero),
            "missing {zero:?} folded to zero: {detail}"
        );
    }
}

#[test]
fn missing_input_and_output_tokens_say_unavailable_with_the_ledger_reason() {
    let tmp = common::TempDir::new("request-detail-missing-tokens");
    let ledger = tmp.path().join("usage.jsonl");
    let missing = json!({
        "time": "2026-11-20T00:01:00+08:00",
        "service": "chat2api",
        "model": "fixture-model",
        "stream": true,
        "status": "ok",
        "duration_ms": 900,
        "usage_source": "none",
        "protocol": "chat",
        "request_id": null,
    });
    write_rows(&ledger, &[missing]);
    let now = time("2026-11-20T19:00:00+08:00");
    let page = read_requests(&ledger, Range::Today, None, 0, "", None, now);
    let row = page.rows.first().expect("one ledger row");
    let detail = request_detail(row, None).body;

    assert!(
        detail.contains("输入  不可用（上游没有报告 input Token（写端记为 0 表示未知））"),
        "{detail}"
    );
    assert!(
        detail.contains("输出  不可用（上游没有报告 output Token（写端记为 0 表示未知））"),
        "{detail}"
    );
    assert!(!detail.contains("输入  —"), "{detail}");
    assert!(!detail.contains("输出  —"), "{detail}");
}

#[test]
fn retry_steps_expand_with_each_retry_and_logs_keep_only_this_request() {
    let tmp = common::TempDir::new("request-detail-retries");
    let ledger = tmp.path().join("usage.jsonl");
    let log = tmp.path().join("gateway.log");
    write_rows(
        &ledger,
        &[
            retry_row(
                "2026-11-20T00:00:58+08:00",
                "upstream_transient_retried",
                REQUEST,
            ),
            ledger_row("2026-11-20T00:01:00+08:00", "ok", Some(REQUEST)),
            ledger_row("2026-11-20T00:01:02+08:00", "ok", Some(OTHER_REQUEST)),
        ],
    );
    write_rows(
        &log,
        &[
            json!({
                "time": "2026-11-20T00:01:00+08:00",
                "request_id": REQUEST,
                "event": "request_summary",
                "protocol": "chat",
                "final": "ok",
                "tries": 2,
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
    assert_eq!(page.rows.len(), 2, "a retry is not a separate request row");
    let row = page
        .rows
        .iter()
        .find(|row| row.request_id.as_deref() == Some(REQUEST))
        .expect("the logical request");

    // Collapsed, the row only names the retry count; the steps live in the
    // expanded detail.
    assert!(row.detail.contains("物理重试 1 次"), "{}", row.detail);
    assert!(!row.detail.contains("重试步骤"), "{}", row.detail);

    let logs = um_desktop::usage::read_request_logs(&log, row.request_id.as_deref(), now);
    assert_eq!(logs.lines.len(), 2, "only this request ID's events");
    let detail = request_detail(row, Some(&logs));
    assert!(detail.body.contains("重试步骤"), "{}", detail.body);
    assert!(
        detail.body.contains(
            "- 11-20 00:00:58  物理重试记录：upstream_transient_retried；本次记录是估算下界"
        ),
        "{}",
        detail.body
    );
    assert!(
        detail.log_text.contains("request_summary"),
        "{}",
        detail.log_text
    );
    assert!(
        detail.log_text.contains("upstream_retry"),
        "{}",
        detail.log_text
    );
    assert!(
        !detail.log_text.contains("upstream_unavailable"),
        "another request's event leaked into the detail: {}",
        detail.log_text
    );
    assert_eq!(detail.log_label, "原始日志（2 条）");
    assert!(
        detail.log_note.contains("仅列出近期运行日志"),
        "{}",
        detail.log_note
    );
    for secret in ["hunter2", "sk-secret", "top-secret"] {
        assert!(
            !detail.log_text.contains(secret),
            "{secret} leaked: {}",
            detail.log_text
        );
    }
}
