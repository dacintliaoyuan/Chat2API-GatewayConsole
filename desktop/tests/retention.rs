//! Storage retention, cleanup and sanitized export contracts (#197).

use um_desktop::config::{self, DesktopConfig, LoadOutcome};
use um_desktop::gateway::InstancePaths;
use um_desktop::retention::{
    CleanupStatus, RetentionCategory, RetentionConfig, RetentionCoordinator, RetentionStore,
};
use um_desktop::usage::{read_requests, read_usage, Coverage, Range};
use um_gateway::ledger::{Ledger, UsageRecord};
use um_gateway::login::history::LoginHistory;
use um_gateway::retention_lock::RetentionLock;

#[test]
fn retention_defaults_round_trip_and_reject_out_of_range_values() {
    let default = DesktopConfig::default();
    assert_eq!(default.retention, RetentionConfig::default());
    assert_eq!(default.retention.usage_ledger_days, None);
    assert_eq!(default.retention.request_metadata_days, None);
    assert_eq!(default.retention.model_test_history_days, None);
    assert_eq!(default.retention.runtime_log_days, Some(30));
    assert_eq!(default.retention.login_round_days, Some(90));
    assert_eq!(default.retention.content_capture_hours, 24);

    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("desktop.json");
    let mut saved = DesktopConfig::default();
    saved.retention.runtime_log_days = Some(45);
    saved.retention.login_round_days = None;
    saved.retention.content_capture_hours = 48;
    config::save_to(&path, &saved).expect("save retention");

    let LoadOutcome::Loaded(loaded) = config::load_from(&path) else {
        panic!("saved retention config must load");
    };
    assert_eq!(loaded.retention, saved.retention);

    let (older, warnings) =
        config::parse_config_with_warnings(r#"{"version":2,"model_api_port":7999}"#)
            .expect("older config");
    assert!(warnings.is_empty(), "{warnings:?}");
    assert_eq!(older.retention, RetentionConfig::default());

    let (invalid, warnings) = config::parse_config_with_warnings(
        r#"{
            "version":2,
            "model_api_port":7999,
            "retention":{
                "usage_ledger_days":0,
                "request_metadata_days":3651,
                "model_test_history_days":"forever",
                "runtime_log_days":30,
                "login_round_days":90,
                "content_capture_hours":0
            }
        }"#,
    )
    .expect("invalid optional fields become warnings");
    for field in [
        "usage_ledger_days",
        "request_metadata_days",
        "model_test_history_days",
        "content_capture_hours",
    ] {
        assert!(
            warnings.iter().any(|warning| warning.contains(field)),
            "{field}: {warnings:?}"
        );
    }
    assert_eq!(invalid.retention, RetentionConfig::default());
}

fn time(text: &str) -> i64 {
    chrono::DateTime::parse_from_rfc3339(text)
        .expect("fixture timestamp")
        .timestamp_millis()
}

fn write(path: &std::path::Path, text: &str) {
    std::fs::create_dir_all(path.parent().expect("fixture parent")).expect("fixture dir");
    std::fs::write(path, text).expect("fixture write");
}

fn read(path: &std::path::Path) -> String {
    std::fs::read_to_string(path).expect("fixture read")
}

#[test]
fn automatic_cleanup_uses_complete_beijing_boundaries_and_keeps_unrelated_files() {
    let dir = tempfile::tempdir().expect("tempdir");
    let paths = InstancePaths::under(dir.path());
    let store = RetentionStore::new(paths.clone());
    let now = time("2026-12-15T12:00:00+08:00");
    let config = RetentionConfig {
        usage_ledger_days: Some(30),
        request_metadata_days: Some(30),
        model_test_history_days: Some(30),
        runtime_log_days: Some(30),
        login_round_days: Some(90),
        content_capture_hours: 24,
    };
    let ledger = |stamp: &str| {
        serde_json::json!({
            "time": stamp,
            "input_tokens": 3,
            "output_tokens": 2,
            "model": "fixture",
            "request_id": "request",
        })
        .to_string()
    };
    write(
        &paths.usage_log,
        &format!(
            "{}\n{}\n",
            ledger("2026-11-14T15:59:59Z"),
            ledger("2026-11-14T16:00:00Z")
        ),
    );
    write(
        &paths.service_log,
        "{\"time\":\"2026-11-14T15:59:59Z\",\"event\":\"old\"}\n\
         {\"time\":\"2026-11-14T16:00:00Z\",\"event\":\"boundary\"}\n",
    );
    write(
        &paths.login_history,
        "{\"started_epoch\":1763290000,\"run_id\":\"old\"}\n\
         {\"started_epoch\":1763360000,\"run_id\":\"boundary\"}\n",
    );
    write(
        &paths.instance_dir.join("model-speed.jsonl"),
        "{\"time\":\"2026-11-14 23:59:59\",\"model\":\"old\"}\n\
         {\"time\":\"2026-11-15 00:00:00\",\"model\":\"boundary\"}\n",
    );
    write(
        &paths.instance_dir.join("model-context-probes.json"),
        &serde_json::json!({
            "version":1,
            "records":{
                "old":{"status":"failed","last_run":"2026-11-14T15:59:59Z","history":[]},
                "boundary":{"status":"failed","last_run":"2026-11-14T16:00:00Z","history":[]}
            }
        })
        .to_string(),
    );
    let capture = paths.instance_dir.join("capture").join("records");
    let old_capture = "11111111111111111111111111111111";
    let boundary_capture = "22222222222222222222222222222222";
    let active_capture = "33333333333333333333333333333333";
    write(
        &capture.join(format!("{old_capture}.json")),
        &serde_json::json!({
            "version":1,
            "id":old_capture,
            "created_at_ms":time("2026-12-14T11:59:59+08:00"),
            "finished_at_ms":time("2026-12-14T12:00:01+08:00"),
            "request_body":"old body",
            "response_body":"old body"
        })
        .to_string(),
    );
    write(
        &capture.join(format!("{boundary_capture}.json")),
        &serde_json::json!({
            "version":1,
            "id":boundary_capture,
            "created_at_ms":time("2026-12-14T12:00:00+08:00"),
            "finished_at_ms":time("2026-12-14T12:01:00+08:00")
        })
        .to_string(),
    );
    write(
        &capture.join(format!("{active_capture}.json")),
        &serde_json::json!({
            "version":1,
            "id":active_capture,
            "created_at_ms":time("2026-12-13T00:00:00+08:00"),
            "finished_at_ms":null
        })
        .to_string(),
    );
    let foreign_capture = capture.join("not-a-record.json");
    write(
        &foreign_capture,
        &serde_json::json!({
            "created_at_ms":time("2000-01-01T00:00:00+08:00"),
            "finished_at_ms":time("2000-01-01T00:01:00+08:00")
        })
        .to_string(),
    );
    let unrelated = paths.instance_dir.join("unrelated.json");
    write(&unrelated, "keep");

    let report = store
        .cleanup_at(now, &config, &RetentionCategory::ALL, false, false)
        .expect("automatic cleanup");
    for category in [
        RetentionCategory::UsageLedger,
        RetentionCategory::RequestMetadata,
        RetentionCategory::ModelTestHistory,
        RetentionCategory::RuntimeLogs,
        RetentionCategory::LoginRounds,
        RetentionCategory::ContentCapture,
    ] {
        assert_eq!(
            report.completed(category).map(|item| item.status),
            Some(CleanupStatus::Completed),
            "{category:?}: {report:?}"
        );
    }

    let usage = read(&paths.usage_log);
    assert!(!usage.contains("2026-11-14T15:59:59Z"), "{usage}");
    assert!(usage.contains("2026-11-14T16:00:00Z"), "{usage}");
    let logs = read(&paths.service_log);
    assert!(!logs.contains("\"old\""), "{logs}");
    assert!(logs.contains("\"boundary\""), "{logs}");
    assert!(!read(&paths.instance_dir.join("model-speed.jsonl")).contains("\"old\""));
    assert!(!read(&paths.instance_dir.join("model-context-probes.json")).contains("\"old\""));
    assert!(!capture.join(format!("{old_capture}.json")).exists());
    assert!(capture.join(format!("{boundary_capture}.json")).exists());
    assert!(capture.join(format!("{active_capture}.json")).exists());
    assert!(foreign_capture.exists(), "non-record capture files stay untouched");
    assert!(unrelated.exists(), "unrelated instance file must survive");
}

#[test]
fn manual_clear_removes_existing_long_term_records_but_preserves_other_views() {
    let dir = tempfile::tempdir().expect("tempdir");
    let paths = InstancePaths::under(dir.path());
    let store = RetentionStore::new(paths.clone());
    let cutoff = time("2026-12-15T12:00:00+08:00");
    let row = |request: &str| {
        serde_json::json!({
            "time":"2026-12-15T11:00:00+08:00",
            "input_tokens":3,
            "output_tokens":2,
            "model":request,
            "request_id":request,
            "unknown":"keep"
        })
    };
    write(
        &paths.usage_log,
        &format!(
            "{}\n{}\n",
            row("before"),
            serde_json::json!({
                "time":"2026-12-15T12:00:01+08:00",
                "input_tokens":9,
                "output_tokens":1,
                "model":"after",
                "status":"ok",
                "request_source":"daily",
                "request_id":"after"
            })
        ),
    );

    store
        .clear_at(
            cutoff,
            &[RetentionCategory::UsageLedger],
            false,
            false,
        )
        .expect("clear usage view");
    let lines: Vec<serde_json::Value> = read(&paths.usage_log)
        .lines()
        .map(|line| serde_json::from_str(line).expect("ledger json"))
        .collect();
    assert!(
        lines[0].get("input_tokens").is_none(),
        "{}",
        read(&paths.usage_log)
    );
    assert_eq!(lines[0]["desktop_retained"], "requests");
    assert_eq!(lines[0]["model"], "before");
    assert_eq!(lines[0]["unknown"], "keep");
    assert_eq!(lines[1]["input_tokens"], 9, "new write survives cutoff");
    let requests = read_requests(&paths.usage_log, Range::All, None, 0, "", None, cutoff);
    assert_ne!(requests.coverage, Coverage::Unavailable);
    assert!(!requests.rows.is_empty(), "request view remains usable");

    store
        .clear_at(
            cutoff,
            &[RetentionCategory::RequestMetadata],
            false,
            false,
        )
        .expect("clear request view");
    let lines: Vec<serde_json::Value> = read(&paths.usage_log)
        .lines()
        .map(|line| serde_json::from_str(line).expect("ledger json"))
        .collect();
    assert_eq!(lines.len(), 1, "the last retained view deletes the row");
    assert_eq!(lines[0]["model"], "after");
}

#[test]
fn different_view_deadlines_cleanup_both_directions_without_fake_empty_rows() {
    let dir = tempfile::tempdir().expect("tempdir");
    let paths = InstancePaths::under(dir.path());
    let store = RetentionStore::new(paths.clone());
    let now = time("2026-12-15T12:00:00+08:00");
    let row = |request: &str| {
        serde_json::json!({
            "time":"2026-10-15T12:00:00+08:00",
            "input_tokens":4,
            "output_tokens":2,
            "model":request,
            "status":"ok",
            "request_source":"daily",
            "request_id":request
        })
        .to_string()
    };
    let usage_first = RetentionConfig {
        usage_ledger_days: Some(30),
        request_metadata_days: Some(90),
        ..RetentionConfig::default()
    };
    write(&paths.usage_log, &format!("{}\n", row("keep-request")));
    store
        .cleanup_at(
            now,
            &usage_first,
            &[
                RetentionCategory::UsageLedger,
                RetentionCategory::RequestMetadata,
            ],
            false,
            false,
        )
        .expect("usage-first cleanup");
    let value: serde_json::Value =
        serde_json::from_str(read(&paths.usage_log).trim()).expect("ledger json");
    assert!(
        value.get("input_tokens").is_none(),
        "{}",
        read(&paths.usage_log)
    );
    assert_eq!(value["desktop_retained"], "requests");
    assert_eq!(value["model"], "keep-request");
    let requests = read_requests(&paths.usage_log, Range::All, None, 0, "", None, now);
    assert_eq!(requests.rows.len(), 1);
    assert_ne!(requests.coverage, Coverage::Unavailable);

    let request_first = RetentionConfig {
        usage_ledger_days: Some(90),
        request_metadata_days: Some(30),
        ..RetentionConfig::default()
    };
    write(&paths.usage_log, &format!("{}\n", row("keep-usage")));
    store
        .cleanup_at(
            now,
            &request_first,
            &[
                RetentionCategory::UsageLedger,
                RetentionCategory::RequestMetadata,
            ],
            false,
            false,
        )
        .expect("request-first cleanup");
    let value: serde_json::Value =
        serde_json::from_str(read(&paths.usage_log).trim()).expect("ledger json");
    assert!(value.get("request_id").is_none());
    assert_eq!(value["desktop_retained"], "usage");
    assert_eq!(value["input_tokens"], 4);
    assert_eq!(value["model"], "keep-usage");
    let usage = read_usage(&paths.usage_log, Range::All, now);
    assert_ne!(usage.coverage, Coverage::Unavailable);
    assert_ne!(usage.token_total, "—");
    assert!(
        !read(&paths.usage_log)
            .lines()
            .any(|line| serde_json::from_str::<serde_json::Value>(line)
                .is_ok_and(|value| value.as_object().is_some_and(|object| {
                    object.len() <= 1 && object.contains_key("time")
                }))),
        "cleanup must not leave a fake time-only row"
    );
}

#[test]
fn request_cleanup_removes_every_request_field_and_keeps_usage_attribution() {
    let dir = tempfile::tempdir().expect("tempdir");
    let paths = InstancePaths::under(dir.path());
    let store = RetentionStore::new(paths.clone());
    let cutoff = time("2026-12-15T12:00:00+08:00");
    write(
        &paths.usage_log,
        &format!(
            "{}\n",
            serde_json::json!({
                "time":"2026-12-15T11:00:00+08:00",
                "input_tokens":8,
                "output_tokens":3,
                "cached_input_tokens":1,
                "cache_report_status":"reported",
                "reasoning_tokens":2,
                "total_tokens":11,
                "estimated":false,
                "usage_source":"upstream",
                "duration_ms":1200,
                "first_token_ms":100,
                "service":"chat2api",
                "model":"fixture-model",
                "status":"ok",
                "request_source":"daily",
                "attribution":"owner",
                "stream":true,
                "protocol":"chat",
                "request_id":"request-only",
                "key_id":"key-only",
                "desktop_trace":[{"at":1,"event":"send"}]
            })
        ),
    );

    store
        .clear_at(
            cutoff,
            &[RetentionCategory::RequestMetadata],
            false,
            false,
        )
        .expect("clear request view");
    let text = read(&paths.usage_log);
    let value: serde_json::Value = serde_json::from_str(text.trim()).expect("ledger json");
    for key in [
        "stream",
        "protocol",
        "request_id",
        "key_id",
        "desktop_trace",
    ] {
        assert!(value.get(key).is_none(), "{key}: {text}");
    }
    for key in [
        "input_tokens",
        "output_tokens",
        "cached_input_tokens",
        "cache_report_status",
        "reasoning_tokens",
        "total_tokens",
        "estimated",
        "usage_source",
        "duration_ms",
        "first_token_ms",
        "model",
        "status",
        "request_source",
        "attribution",
    ] {
        assert!(value.get(key).is_some(), "{key}: {text}");
    }
    assert_eq!(value["desktop_retained"], "usage");

    let before = read(&paths.usage_log);
    store
        .clear_at(
            cutoff,
            &[RetentionCategory::RequestMetadata],
            false,
            false,
        )
        .expect("idempotent request cleanup");
    assert_eq!(read(&paths.usage_log), before, "repeated cleanup is a no-op");

    store
        .clear_at(
            cutoff,
            &[RetentionCategory::UsageLedger],
            false,
            false,
        )
        .expect("last usage view cleanup");
    assert!(
        read(&paths.usage_log).is_empty(),
        "the last view deletes the row: {}",
        read(&paths.usage_log)
    );
}

#[test]
fn login_cleanup_uses_the_end_time_and_keeps_active_rounds() {
    let dir = tempfile::tempdir().expect("tempdir");
    let paths = InstancePaths::under(dir.path());
    let store = RetentionStore::new(paths.clone());
    let now = time("2026-12-15T12:00:00+08:00");
    write(
        &paths.login_history,
        &format!(
            "{}\n{}\n{}\n",
            serde_json::json!({
                "run_id":"active",
                "round":1,
                "state":"running",
                "started_epoch":time("2026-01-01T00:00:00+08:00") as f64 / 1000.,
                "ended_epoch":null
            }),
            serde_json::json!({
                "run_id":"long-but-recent-end",
                "round":2,
                "state":"completed",
                "started_epoch":time("2026-01-01T00:00:00+08:00") as f64 / 1000.,
                "ended_epoch":time("2026-12-10T00:00:00+08:00") as f64 / 1000.
            }),
            serde_json::json!({
                "run_id":"old-end",
                "round":3,
                "state":"completed",
                "started_epoch":time("2026-12-10T00:00:00+08:00") as f64 / 1000.,
                "ended_epoch":time("2026-01-02T00:00:00+08:00") as f64 / 1000.
            })
        ),
    );

    store
        .cleanup_at(
            now,
            &RetentionConfig::default(),
            &[RetentionCategory::LoginRounds],
            false,
            false,
        )
        .expect("login cleanup");
    let values: Vec<serde_json::Value> = read(&paths.login_history)
        .lines()
        .map(|line| serde_json::from_str(line).expect("login json"))
        .collect();
    assert_eq!(values.len(), 2);
    assert_eq!(values[0]["run_id"], "active");
    assert_eq!(values[1]["run_id"], "long-but-recent-end");
}

#[test]
fn automatic_cleanup_deletes_a_marked_row_after_its_last_view_expires() {
    let dir = tempfile::tempdir().expect("tempdir");
    let paths = InstancePaths::under(dir.path());
    let store = RetentionStore::new(paths.clone());
    let now = time("2026-12-15T12:00:00+08:00");
    let config = RetentionConfig {
        usage_ledger_days: Some(30),
        request_metadata_days: Some(30),
        ..RetentionConfig::default()
    };
    write(
        &paths.usage_log,
        &format!(
            "{}\n",
            serde_json::json!({
                "time":"2026-10-15T12:00:00+08:00",
                "input_tokens":4,
                "output_tokens":2,
                "model":"fixture",
                "status":"ok",
                "request_source":"daily",
                "request_id":"fixture"
            })
        ),
    );
    store
        .cleanup_at(
            now,
            &config,
            &[RetentionCategory::UsageLedger],
            false,
            false,
        )
        .expect("usage view expiry");
    let value: serde_json::Value =
        serde_json::from_str(read(&paths.usage_log).trim()).expect("ledger json");
    assert_eq!(value["desktop_retained"], "requests");

    store
        .cleanup_at(
            now,
            &config,
            &[RetentionCategory::RequestMetadata],
            false,
            false,
        )
        .expect("request view expiry");
    assert!(read(&paths.usage_log).is_empty(), "marked last view is deleted");
}

#[test]
fn automatic_cleanup_does_not_ask_to_stop_for_absent_empty_or_recent_stderr() {
    let dir = tempfile::tempdir().expect("tempdir");
    let paths = InstancePaths::under(dir.path());
    let store = RetentionStore::new(paths.clone());
    let now = time("2026-12-15T12:00:00+08:00");
    let cleanup = || {
        store
            .cleanup_at(
                now,
                &RetentionConfig::default(),
                &[RetentionCategory::RuntimeLogs],
                false,
                true,
            )
            .expect("runtime cleanup")
    };
    let recent = r#"{"time":"2026-12-15T02:10:00+08:00","event":"recent"}"#;
    for sample in [None, Some(""), Some(recent)] {
        if let Some(text) = sample {
            write(&paths.stderr_log, text);
        }
        let report = cleanup();
        let logs = report.completed(RetentionCategory::RuntimeLogs).unwrap();
        assert!(logs.error.is_none(), "没有到期日志，无需停网关：{logs:?}");
        assert_eq!(
            std::fs::read_to_string(&paths.stderr_log).ok().as_deref(),
            sample
        );
    }
    std::fs::remove_file(&paths.stderr_log).unwrap();
    std::fs::create_dir(&paths.stderr_log).unwrap();
    let report = cleanup();
    assert_eq!(report.items[0].status, CleanupStatus::Failed);
    assert!(report.items[0].error.is_some());
}

#[test]
fn undated_stderr_uses_the_file_time_and_keeps_post_confirmation_output() {
    let dir = tempfile::tempdir().expect("tempdir");
    let paths = InstancePaths::under(dir.path());
    let store = RetentionStore::new(paths.clone());
    let now = time("2026-12-15T12:00:00+08:00");
    let logs = [RetentionCategory::RuntimeLogs];
    let text = "fixture stderr line\n";
    let stamp = |at: i64| {
        let file = std::fs::OpenOptions::new()
            .write(true)
            .open(&paths.stderr_log)
            .unwrap();
        file.set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_millis(at as u64))
            .unwrap();
    };
    write(&paths.stderr_log, text);
    stamp(time("2026-10-01T00:00:00+08:00"));
    let running = store
        .cleanup_at(now, &RetentionConfig::default(), &logs, false, true)
        .unwrap();
    assert!(running.items[0].error.is_some(), "到期但正在写入时提示用户");
    assert_eq!(read(&paths.stderr_log), text);
    let stopped = store
        .cleanup_at(now, &RetentionConfig::default(), &logs, false, false)
        .unwrap();
    assert_eq!(stopped.items[0].removed_records, 1, "{:?}", stopped.items[0]);
    assert!(read(&paths.stderr_log).is_empty());
    write(&paths.stderr_log, text);
    stamp(now + 1000);
    let report = store.clear_at(now, &logs, false, false).unwrap();
    assert_eq!(report.items[0].removed_records, 0);
    assert_eq!(read(&paths.stderr_log), text);
    let report = store.clear_at(now + 2000, &logs, false, false).unwrap();
    assert_eq!(report.items[0].removed_records, 1);
}

#[cfg(windows)]
#[test]
fn stale_stopped_status_cannot_replace_a_live_stderr_writer() {
    let dir = tempfile::tempdir().expect("tempdir");
    let paths = InstancePaths::under(dir.path());
    let store = RetentionStore::new(paths.clone());
    let old = r#"{"time":"2026-10-01T00:00:00Z","event":"old"}"#;
    write(&paths.stderr_log, old);
    let _writer = std::fs::OpenOptions::new()
        .append(true)
        .open(&paths.stderr_log)
        .unwrap();
    let report = store
        .clear_at(
            time("2026-12-15T12:00:00+08:00"),
            &[RetentionCategory::RuntimeLogs],
            false,
            false,
        )
        .unwrap();
    assert_eq!(report.items[0].status, CleanupStatus::Failed);
    assert_eq!(read(&paths.stderr_log), old);
}

#[test]
fn gateway_running_cleans_cooperative_logs_and_reports_stderr_timing() {
    let dir = tempfile::tempdir().expect("tempdir");
    let paths = InstancePaths::under(dir.path());
    let store = RetentionStore::new(paths.clone());
    let now = time("2026-12-15T12:00:00+08:00");
    let old = "{\"time\":\"2026-11-01T00:00:00Z\",\"event\":\"old\"}\n";
    write(&paths.service_log, old);
    write(&paths.stderr_log, old);
    write(&paths.supervision_log, old);

    let report = store
        .cleanup_at(
            now,
            &RetentionConfig::default(),
            &[RetentionCategory::RuntimeLogs],
            false,
            true,
        )
        .expect("runtime cleanup");
    let item = report
        .completed(RetentionCategory::RuntimeLogs)
        .expect("logs item");
    assert!(item.removed_records >= 2);
    assert!(item.error.as_deref().unwrap_or_default().contains("停止网关后重试"));
    assert!(read(&paths.service_log).is_empty());
    assert!(read(&paths.supervision_log).is_empty());
    assert_eq!(read(&paths.stderr_log), old, "unsafe writer is untouched");
}

#[test]
fn running_model_tests_fail_without_stopping_or_changing_history() {
    let dir = tempfile::tempdir().expect("tempdir");
    let paths = InstancePaths::under(dir.path());
    let store = RetentionStore::new(paths.clone());
    let speed = paths.instance_dir.join("model-speed.jsonl");
    let text = "{\"time\":\"2026-01-01 00:00:00\",\"model\":\"fixture\"}\n";
    write(&speed, text);

    let report = store
        .clear_at(
            time("2026-12-15T12:00:00+08:00"),
            &[RetentionCategory::ModelTestHistory],
            true,
            false,
        )
        .expect("cleanup report");
    let item = &report.items[0];
    assert_eq!(item.status, CleanupStatus::Failed);
    assert!(item.error.as_deref().unwrap_or_default().contains("正在运行"));
    assert_eq!(read(&speed), text);
}

#[test]
fn sanitized_export_excludes_bodies_credentials_and_content_capture() {
    let dir = tempfile::tempdir().expect("tempdir");
    let paths = InstancePaths::under(dir.path());
    let store = RetentionStore::new(paths.clone());
    write(
        &paths.usage_log,
        "{\"time\":\"2026-12-15T00:00:00+08:00\",\"input_tokens\":1,\"request_body\":\"private\",\"password\":\"secret\",\"request_id\":\"ledger-once\",\"account\":\"someone@um.edu.mo\",\"unknown\":\"private\",\"nested\":{\"token\":\"secret\"}}\n",
    );
    write(
        &paths.service_log,
        "{\"time\":\"2026-12-15T00:00:00+08:00\",\"event\":\"ok\",\"reason\":\"synthetic-free-text\",\"authorization\":\"Bearer secret\",\"content\":\"private\"}\n",
    );
    let capture = paths.instance_dir.join("capture").join("records");
    write(
        &capture.join("0123456789abcdef0123456789abcdef.json"),
        &serde_json::json!({
            "version":1,
            "id":"0123456789abcdef0123456789abcdef",
            "created_at_ms":1,
            "finished_at_ms":2,
            "model":"fixture",
            "request_body":"private request",
            "response_body":"private response"
        })
        .to_string(),
    );
    let export = dir.path().join("export.json");
    write(&export, "existing");
    store
        .export_sanitized_at(
            time("2026-12-15T12:00:00+08:00"),
            &export,
        )
        .expect("sanitized export");
    assert_eq!(read(&export), "existing", "existing exports are not overwritten");
    let actual = dir.path().join("export-1.json");
    let text = read(&actual);
    for excluded in [
        "private request",
        "private response",
        "\"private\"",
        "Bearer secret",
        "secret",
        "request_body",
        "response_body",
        "password",
        "authorization",
        "someone@um.edu.mo",
        "account",
        "unknown",
        "nested",
        "desktop_trace",
    ] {
        assert!(!text.contains(excluded), "{excluded}: {text}");
    }
    assert_eq!(
        text.matches("\"request_id\": \"ledger-once\"").count(),
        1,
        "one ledger row is exported once: {text}"
    );
    assert!(text.contains("runtime_logs"), "{text}");
    assert!(!text.contains("synthetic-free-text"));
    assert!(capture.join("0123456789abcdef0123456789abcdef.json").exists());
}

#[test]
fn sanitized_export_rejects_empty_and_partial_sources_without_writing() {
    let dir = tempfile::tempdir().expect("tempdir");
    let paths = InstancePaths::under(dir.path());
    let store = RetentionStore::new(paths.clone());
    let now = time("2026-12-15T12:00:00+08:00");
    let empty = dir.path().join("empty.json");
    assert!(store.export_sanitized_at(now, &empty).is_err());
    assert!(!empty.exists());

    write(
        &paths.usage_log,
        "{\"time\":\"2026-12-15T00:00:00+08:00\",\"request_id\":\"safe\"}\n\
         not-json\n",
    );
    let partial = dir.path().join("partial.json");
    let reason = store.export_sanitized_at(now, &partial).unwrap_err();
    assert!(!reason.contains("not-json"),"导出失败不能回显原始故障行");
    assert!(!partial.exists(), "partial exports never create a file");
}

#[test]
fn partial_log_cleanup_reports_the_records_already_removed() {
    let dir = tempfile::tempdir().expect("tempdir");
    let paths = InstancePaths::under(dir.path());
    let store = RetentionStore::new(paths.clone());
    let now = time("2026-12-15T12:00:00+08:00");
    write(
        &paths.service_log,
        "{\"time\":\"2026-01-01T00:00:00Z\",\"event\":\"old\"}\n",
    );
    std::fs::create_dir_all(&paths.stderr_log).expect("blocking directory");

    let report = store
        .cleanup_at(
            now,
            &RetentionConfig::default(),
            &[RetentionCategory::RuntimeLogs],
            false,
            false,
        )
        .expect("cleanup report");
    let item = &report.items[0];
    assert_eq!(item.status, CleanupStatus::Failed);
    assert_eq!(item.removed_records, 1, "{item:?}");
    assert!(item.removed_bytes > 0);
}

#[test]
fn retention_lock_blocks_a_real_writer_until_cleanup_finishes() {
    use std::sync::mpsc;
    use std::time::Duration;

    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("shared.jsonl");
    write(&path, "before\n");
    let guard = RetentionLock::acquire(&path).expect("cleanup lock");
    let (tx, rx) = mpsc::channel();
    let writer = std::thread::spawn({
        let path = path.clone();
        move || {
            let _lock = RetentionLock::acquire(&path).expect("writer lock");
            tx.send(()).expect("writer signal");
        }
    });
    assert!(
        rx.recv_timeout(Duration::from_millis(100)).is_err(),
        "writer must wait while cleanup holds the same lock"
    );
    drop(guard);
    rx.recv_timeout(Duration::from_secs(2))
        .expect("writer proceeds after cleanup");
    writer.join().expect("writer thread");
}

#[test]
fn gateway_writers_and_login_rotation_use_the_same_cleanup_lock() {
    use std::sync::mpsc;
    use std::time::{Duration, Instant};

    let dir = tempfile::tempdir().expect("tempdir");
    let ledger_path = dir.path().join("usage.jsonl");
    let login_path = dir.path().join("login-history.jsonl");
    let ledger = std::sync::Arc::new(Ledger::for_gateway(
        Some(ledger_path.clone()),
        true,
    ));
    let login = std::sync::Arc::new(LoginHistory::open_desktop(
        Some(login_path.clone()),
        None,
        1_800_000_000.0,
    ));

    let guard = RetentionLock::acquire(&ledger_path).expect("cleanup lock");
    let (ledger_tx, ledger_rx) = mpsc::channel();
    let ledger_writer = std::thread::spawn({
        let ledger = std::sync::Arc::clone(&ledger);
        move || {
            ledger.record(UsageRecord {
                model: "fixture",
                stream: false,
                started_at: Instant::now(),
                usage: None,
                input_estimate: 1,
                output_estimate: 1,
                status: "ok",
                protocol: None,
                key_id: None,
                request_id: None,
                attribution: "absent",
                first_token_ms: None,
            });
            ledger_tx.send(()).expect("ledger write");
        }
    });
    assert!(
        ledger_rx.recv_timeout(Duration::from_millis(100)).is_err(),
        "the gateway ledger must wait for the cleanup lock"
    );
    drop(guard);
    ledger_rx
        .recv_timeout(Duration::from_secs(2))
        .expect("ledger write after cleanup");
    ledger_writer.join().expect("ledger writer");

    let guard = RetentionLock::acquire(&login_path).expect("rotation lock");
    let (login_tx, login_rx) = mpsc::channel();
    let login_writer = std::thread::spawn({
        let login = std::sync::Arc::clone(&login);
        move || {
            login.begin_at(1, None, false, 1_800_000_000.0);
            login_tx.send(()).expect("login write");
        }
    });
    assert!(
        login_rx.recv_timeout(Duration::from_millis(100)).is_err(),
        "login history rotation must wait for the cleanup lock"
    );
    drop(guard);
    login_rx
        .recv_timeout(Duration::from_secs(2))
        .expect("login write after cleanup");
    login_writer.join().expect("login writer");
}

#[test]
fn coordinator_bumps_only_after_a_real_change_and_exposes_last_report() {
    let dir = tempfile::tempdir().expect("tempdir");
    let paths = InstancePaths::under(dir.path());
    let coordinator = RetentionCoordinator::new(paths.clone());
    let now = time("2026-12-15T12:00:00+08:00");
    let unchanged = coordinator
        .cleanup_at(
            now,
            &RetentionConfig::default(),
            &[RetentionCategory::RuntimeLogs],
            false,
            false,
        )
        .expect("empty cleanup");
    assert_eq!(unchanged.generation, 0);
    write(
        &paths.service_log,
        "{\"time\":\"2026-01-01T00:00:00Z\",\"event\":\"old\"}\n",
    );
    let changed = coordinator
        .cleanup_at(
            now,
            &RetentionConfig::default(),
            &[RetentionCategory::RuntimeLogs],
            false,
            false,
        )
        .expect("changed cleanup");
    assert_eq!(changed.generation, 1);
    assert_eq!(coordinator.generation(), 1);
    assert_eq!(coordinator.last_report(), Some(changed.report));

    let failed = coordinator.record_failure(
        &[RetentionCategory::RuntimeLogs],
        "fixture failure",
    );
    assert_eq!(failed.generation, changed.generation);
    let report = coordinator.last_report().expect("failed report");
    assert_eq!(failed.report, report);
    assert_eq!(report.items[0].status, CleanupStatus::Failed);
    assert_eq!(report.items[0].error.as_deref(), Some("fixture failure"));
}

#[test]
fn inventory_after_one_view_is_cleared_counts_only_the_records_each_view_can_read() {
    let dir = tempfile::tempdir().unwrap();
    let paths = InstancePaths::under(dir.path());
    let store = RetentionStore::new(paths.clone());
    let now = time("2026-12-15T12:00:00+08:00");
    let usage = "{\"time\":\"2026-12-15T11:00:00+08:00\",\"input_tokens\":5,\"desktop_retained\":\"usage\"}\n";
    let req = "{\"time\":\"2026-12-15T11:00:00+08:00\",\"request_id\":\"req\",\"desktop_retained\":\"requests\"}\n";
    let both =
        "{\"time\":\"2026-12-15T11:45:00+08:00\",\"request_id\":\"both\",\"input_tokens\":9}\n";
    write(&paths.usage_log, &format!("{usage}{req}{both}"));
    let inventory = store
        .inventory_at(now, &RetentionConfig::default())
        .unwrap();
    let item = |cat| {
        inventory
            .categories
            .iter()
            .find(|i| i.category == cat)
            .unwrap()
    };
    assert_eq!(item(RetentionCategory::UsageLedger).records, 2);
    assert_eq!(item(RetentionCategory::RequestMetadata).records, 2);
    assert_eq!(
        item(RetentionCategory::UsageLedger).bytes,
        (usage.len() + both.len()) as u64
    );
    assert_eq!(
        item(RetentionCategory::RequestMetadata).bytes,
        (req.len() + both.len()) as u64
    );
    assert_eq!(
        inventory.total_bytes,
        (req.len() + usage.len() + both.len()) as u64
    );
}

#[test]
fn confirm_preserves_bodies_finished_after_the_prompt_and_continues_after_corruption() {
    let dir = tempfile::tempdir().unwrap();
    let paths = InstancePaths::under(dir.path());
    let store = RetentionStore::new(paths.clone());
    let now = time("2026-12-15T12:00:00+08:00");
    let files = paths.instance_dir.join("capture/records");
    let file = |id: &str| files.join(format!("{id}.json"));
    let late = "11111111111111111111111111111111";
    let corrupt = "22222222222222222222222222222222";
    let old = "33333333333333333333333333333333";
    for (id, finished) in [(late, now + 1), (old, now - 1)] {
        write(
            &file(id),
            &serde_json::json!({
                "version":1,"id":id,"created_at_ms":now-3000,"finished_at_ms":finished
            })
            .to_string(),
        );
    }
    write(&file(corrupt), "{");
    let report = store
        .clear_at(now, &[RetentionCategory::ContentCapture], false, false)
        .unwrap();
    assert!(file(late).exists());
    assert!(!file(old).exists());
    assert!(file(corrupt).exists());
    assert!(report.items[0].error.is_some());
    assert_eq!(report.items[0].removed_records, 1);
}

#[test]
fn clearing_one_ledger_view_counts_entries_and_only_the_bytes_actually_released() {
    let dir = tempfile::tempdir().unwrap();
    let paths = InstancePaths::under(dir.path());
    let store = RetentionStore::new(paths.clone());
    let now = time("2026-12-15T12:00:00+08:00");
    write(&paths.usage_log,"{\"time\":\"2026-12-15T10:00:00+08:00\",\"request_id\":\"kept\",\"input_tokens\":5,\"output_tokens\":32,\"duration_ms\":400}\n");
    let size = std::fs::metadata(&paths.usage_log).unwrap().len();
    let report = store
        .clear_at(now, &[RetentionCategory::UsageLedger], false, false)
        .unwrap();
    let remaining = std::fs::metadata(&paths.usage_log).unwrap().len();
    assert!(remaining > 0);
    assert_eq!(report.removed_bytes, size.saturating_sub(remaining));
    assert_eq!(report.removed_records, 1);
    assert!(report.changed());
}
