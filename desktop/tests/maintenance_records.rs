//! Maintenance-operation records (#162): three read states plus step expansion.
//!
//! A gateway without a record source says 不适用 and draws no table; a source
//! with rows lists them and expands their steps; a failed read keeps its reason
//! instead of folding into an empty table.

use std::cell::RefCell;

use serde_json::{json, Value};
use um_desktop::maintenance;
use um_desktop::overview::Tone;

fn unavailable_payload() -> Value {
    json!({
        "status": "unavailable",
        "error": "maintenance_source_unavailable",
        "reason": "本机实例不运行 8001 控制台，没有 console-state.sqlite3 维护操作记录来源",
        "rows": [],
        "scope": "本机实例维护操作记录：不适用",
        "earlier": Value::Null,
        "coverage": {
            "status": "unavailable",
            "error": "maintenance_source_unavailable",
            "source": "console-state.sqlite3",
            "bounded": true,
            "note": "无来源不是合法空列表；不伪造空表",
        },
    })
}

fn source_payload() -> Value {
    json!({
        "rows": [
            {
                "key": "op-1",
                "action": "account.um_verify",
                "state": "succeeded",
                "at": 1_763_861_405_000i64,
                "finishedAt": 1_763_861_407_500i64,
                "steps": [
                    {"at": 1_763_861_405_500i64, "note": "开始核验"},
                    {"at": 1_763_861_406_200i64, "note": "上游确认登录有效"},
                ],
                "result": "已确认当前登录有效",
            },
            {
                "key": "op-2",
                "action": "account.login",
                "state": "mystery",
                "at": 1_763_861_400_000i64,
                "finishedAt": Value::Null,
                "steps": [],
                "result": "登录窗口打开中",
            },
        ],
        "scope": "原操作记录中的 UM 维护项；只读最近 200 条",
        "earlier": Value::Null,
        "coverage": {"status": "ok"},
    })
}

struct FakeApi {
    result: Result<Value, String>,
    calls: RefCell<Vec<(String, String)>>,
}

impl FakeApi {
    fn ok(payload: Value) -> Self {
        Self {
            result: Ok(payload),
            calls: RefCell::new(Vec::new()),
        }
    }

    fn error(reason: &str) -> Self {
        Self {
            result: Err(reason.to_string()),
            calls: RefCell::new(Vec::new()),
        }
    }
}

impl maintenance::RecordsApi for FakeApi {
    fn get_json(&self, url: &str, token: &str) -> Result<Value, String> {
        self.calls
            .borrow_mut()
            .push((url.to_string(), token.to_string()));
        self.result.clone()
    }
}

#[test]
fn a_source_with_records_lists_each_row_with_state_and_elapsed() {
    let view = maintenance::records_from(&source_payload());

    assert!(!view.not_applicable);
    assert!(view.rows.len() == 2);
    assert_eq!(view.status, "原操作记录中的 UM 维护项；只读最近 200 条");

    let first = &view.rows[0];
    assert_eq!(first.at, "11-23 09:30:05");
    assert_eq!(first.action, "核验登录");
    assert_eq!(first.state, "成功");
    assert_eq!(first.state_tone, Tone::Good);
    assert_eq!(first.result, "已确认当前登录有效");
    assert_eq!(first.took, "2.5 秒");
    assert_eq!(first.steps.len(), 2);

    let second = &view.rows[1];
    assert_eq!(second.at, "11-23 09:30:00");
    assert_eq!(second.action, "检查并按需登录");
    assert_eq!(second.state, "未知");
    assert_eq!(second.state_tone, Tone::Neutral);
    assert_eq!(second.took, "—");
}

#[test]
fn the_read_targets_the_gateway_maintenance_endpoint_with_the_control_token() {
    let api = FakeApi::ok(unavailable_payload());
    let view = maintenance::read_records(&api, "http://127.0.0.1:7999", "secret-token");

    assert_eq!(
        api.calls.borrow().as_slice(),
        [(
            "http://127.0.0.1:7999/admin/um/maintenance".to_string(),
            "secret-token".to_string()
        )]
    );
    assert!(view.not_applicable);
    assert_eq!(view.status, "不适用（本机实例无维护记录来源）");
}

#[test]
fn a_failed_read_keeps_its_reason_and_is_never_an_empty_table() {
    let api = FakeApi::error("http://127.0.0.1:7999/admin/um/maintenance: connection refused");
    let view = maintenance::read_records(&api, "http://127.0.0.1:7999", "secret-token");

    assert!(view.failed);
    assert!(!view.not_applicable);
    assert!(!view.empty);
    assert_eq!(view.tone, Tone::Bad);
    assert!(view.status.contains("读取失败"), "{}", view.status);
    assert!(
        view.status.contains("connection refused"),
        "the read's own reason stays visible: {}",
        view.status
    );
    assert!(view.rows.is_empty());
}

#[test]
fn a_malformed_payload_is_a_read_failure_not_an_empty_table() {
    let view = maintenance::records_from(&json!({"rows": "nope"}));
    assert!(view.failed);
    assert!(!view.not_applicable);
    assert!(!view.empty);
    assert_eq!(view.tone, Tone::Bad);
    assert!(view.status.contains("格式无效"), "{}", view.status);
    assert!(view.rows.is_empty());
}

#[test]
fn a_source_with_no_records_in_range_says_so_without_a_table() {
    let view = maintenance::records_from(&json!({
        "rows": [],
        "scope": "原操作记录中的 UM 维护项；只读最近 200 条",
        "earlier": Value::Null,
        "coverage": {"status": "ok"},
    }));

    assert!(!view.not_applicable);
    assert!(!view.failed);
    assert!(view.empty);
    assert_eq!(view.status, "读取范围内没有维护操作记录。");
}

#[test]
fn a_gateway_without_a_record_source_says_not_applicable_and_draws_no_table() {
    let api = FakeApi::ok(unavailable_payload());
    let view = maintenance::read_records(&api, "http://127.0.0.1:7999", "secret-token");

    assert!(view.not_applicable);
    assert_eq!(view.status, "不适用（本机实例无维护记录来源）");
    assert!(view.rows.is_empty());
    assert!(
        view.detail.contains("console-state.sqlite3"),
        "the gateway's concrete reason stays visible: {}",
        view.detail
    );
}
