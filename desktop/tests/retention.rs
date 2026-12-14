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
    write(
        &capture.join("old.json"),
        &serde_json::json!({
            "created_at_ms":time("2026-12-14T11:59:59+08:00"),
            "finished_at_ms":time("2026-12-14T12:00:01+08:00"),
            "request_body":"old body",
            "response_body":"old body"
        })
        .to_string(),
    );
    write(
        &capture.join("boundary.json"),
        &serde_json::json!({
            "created_at_ms":time("2026-12-14T12:00:00+08:00"),
            "finished_at_ms":time("2026-12-14T12:01:00+08:00")
        })
        .to_string(),
    );
    write(
        &capture.join("active.json"),
        &serde_json::json!({
            "created_at_ms":time("2026-12-13T00:00:00+08:00"),
            "finished_at_ms":null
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
    assert!(!capture.join("old.json").exists());
    assert!(capture.join("boundary.json").exists());
    assert!(capture.join("active.json").exists());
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
    assert!(lines[0].get("request_id").is_none());
    assert!(lines[0].get("input_tokens").is_none());
    assert_eq!(lines[0]["unknown"], "keep");
    assert_eq!(lines[0]["model"], "before");
    assert_eq!(lines[1]["model"], "after");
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
        "{\"time\":\"2026-12-15T00:00:00+08:00\",\"input_tokens\":1,\"request_body\":\"private\",\"password\":\"secret\",\"request_id\":\"fixture\"}\n",
    );
    write(
        &paths.service_log,
        "{\"time\":\"2026-12-15T00:00:00+08:00\",\"event\":\"ok\",\"authorization\":\"Bearer secret\",\"content\":\"private\"}\n",
    );
    let capture = paths.instance_dir.join("capture").join("records");
    write(
        &capture.join("0123456789abcdef0123456789abcdef.json"),
        &serde_json::json!({
            "created_at_ms":1,
            "finished_at_ms":2,
            "model":"fixture",
            "request_body":"private request",
            "response_body":"private response"
        })
        .to_string(),
    );
    let export = dir.path().join("export.json");
    store
        .export_sanitized_at(
            time("2026-12-15T12:00:00+08:00"),
            &export,
        )
        .expect("sanitized export");
    let text = read(&export);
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
    ] {
        assert!(!text.contains(excluded), "{excluded}: {text}");
    }
    assert!(text.contains("fixture"), "{text}");
    assert!(capture.join("0123456789abcdef0123456789abcdef.json").exists());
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
    let ledger = std::sync::Arc::new(Ledger::new(Some(ledger_path.clone())));
    let login = std::sync::Arc::new(LoginHistory::open_at(
        Some(login_path.clone()),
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
    assert_eq!(failed.generation, 1, "a failed pass must not bump generation");
    let report = coordinator.last_report().expect("failed report");
    assert_eq!(report.items[0].status, CleanupStatus::Failed);
    assert_eq!(
        report.items[0].error.as_deref(),
        Some("fixture failure")
    );
}
