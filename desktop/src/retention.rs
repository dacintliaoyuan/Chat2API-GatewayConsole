//! Per-instance data retention configuration and storage operations (#197).

use std::collections::BTreeSet;
use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

use chrono::{DateTime, Days, FixedOffset, NaiveDateTime, TimeZone, Timelike, Utc};
use serde_json::{json, Value};
use um_gateway::retention_lock::RetentionLock;

use crate::gateway::InstancePaths;
use crate::usage::{write_export_with_cancel, ExportCancel, ExportError};

pub const MIN_RETENTION_DAYS: u32 = 1;
pub const MAX_RETENTION_DAYS: u32 = 3_650;
pub const MIN_CONTENT_CAPTURE_HOURS: u32 = 1;
pub const MAX_CONTENT_CAPTURE_HOURS: u32 = 720;

const USAGE_VIEW_KEYS: &[&str] = &[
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
];
const REQUEST_VIEW_KEYS: &[&str] = &[
    "protocol",
    "request_id",
    "stream",
    "key_id",
    "desktop_trace",
];
const RETENTION_MARKER: &str = "desktop_retained";
const RETENTION_USAGE: &str = "usage";
const RETENTION_REQUESTS: &str = "requests";
const EXPORT_KEYS: &[&str] = &[
    "time",
    "started_epoch",
    "ended_epoch",
    "created_at_ms",
    "finished_at_ms",
    "last_run",
    "observed_floor",
    "observed_ceiling",
    "service",
    "model",
    "status",
    "stream",
    "protocol",
    "request_id",
    "input_tokens",
    "output_tokens",
    "cached_input_tokens",
    "cache_report_status",
    "reasoning_tokens",
    "total_tokens",
    "estimated",
    "duration_ms",
    "first_token_ms",
    "usage_source",
    "request_source",
    "event",
    "level",
    "tries",
    "physical_attempts",
    "upstream_status",
    "run_id",
    "round",
    "state",
    "trigger_source",
    "driver",
    "visible",
    "submit_count",
    "outcome",
    "evidence_verdict",
    "rejected_before_expiry_status",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RetentionConfig {
    pub usage_ledger_days: Option<u32>,
    pub request_metadata_days: Option<u32>,
    pub model_test_history_days: Option<u32>,
    pub runtime_log_days: Option<u32>,
    pub login_round_days: Option<u32>,
    pub content_capture_hours: u32,
}

impl Default for RetentionConfig {
    fn default() -> Self {
        Self {
            usage_ledger_days: None,
            request_metadata_days: None,
            model_test_history_days: None,
            runtime_log_days: Some(30),
            login_round_days: Some(90),
            content_capture_hours: 24,
        }
    }
}

impl RetentionConfig {
    pub fn validate(&self) -> Result<(), String> {
        for (field, value) in [
            ("usage_ledger_days", self.usage_ledger_days),
            ("request_metadata_days", self.request_metadata_days),
            ("model_test_history_days", self.model_test_history_days),
            ("runtime_log_days", self.runtime_log_days),
            ("login_round_days", self.login_round_days),
        ] {
            if value.is_some_and(|value| !Self::is_valid_days(value)) {
                return Err(format!("保留期限 {field} 必须在 1-3650 天或为长期"));
            }
        }
        if !Self::is_valid_capture_hours(self.content_capture_hours) {
            return Err("临时正文保留期限必须在 1-720 小时".to_string());
        }
        Ok(())
    }

    pub fn is_valid_days(value: u32) -> bool {
        (MIN_RETENTION_DAYS..=MAX_RETENTION_DAYS).contains(&value)
    }

    pub fn is_valid_capture_hours(value: u32) -> bool {
        (MIN_CONTENT_CAPTURE_HOURS..=MAX_CONTENT_CAPTURE_HOURS).contains(&value)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, serde::Serialize)]
pub enum RetentionCategory {
    UsageLedger,
    RequestMetadata,
    ModelTestHistory,
    RuntimeLogs,
    LoginRounds,
    ContentCapture,
}

impl RetentionCategory {
    pub const ALL: [Self; 6] = [
        Self::UsageLedger,
        Self::RequestMetadata,
        Self::ModelTestHistory,
        Self::RuntimeLogs,
        Self::LoginRounds,
        Self::ContentCapture,
    ];

    pub fn key(self) -> &'static str {
        match self {
            Self::UsageLedger => "usage_ledger",
            Self::RequestMetadata => "request_metadata",
            Self::ModelTestHistory => "model_test_history",
            Self::RuntimeLogs => "runtime_logs",
            Self::LoginRounds => "login_rounds",
            Self::ContentCapture => "content_capture",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::UsageLedger => "用量账本",
            Self::RequestMetadata => "请求元数据",
            Self::ModelTestHistory => "模型测试历史",
            Self::RuntimeLogs => "运行日志",
            Self::LoginRounds => "登录轮次",
            Self::ContentCapture => "临时正文",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CleanupStatus {
    Completed,
    Failed,
    Skipped,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CleanupItem {
    pub category: RetentionCategory,
    pub status: CleanupStatus,
    pub removed_bytes: u64,
    pub removed_records: u64,
    pub preserved_records: u64,
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CleanupReport {
    pub items: Vec<CleanupItem>,
    pub removed_bytes: u64,
    pub removed_records: u64,
}

impl CleanupReport {
    pub fn completed(&self, category: RetentionCategory) -> Option<&CleanupItem> {
        self.items.iter().find(|item| {
            item.category == category && item.status == CleanupStatus::Completed
        })
    }

    pub fn changed(&self) -> bool {
        self.removed_bytes > 0 || self.removed_records > 0
    }
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct RetentionUsage {
    pub category: RetentionCategory,
    pub label: &'static str,
    pub bytes: u64,
    pub records: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RetentionInventory {
    pub categories: Vec<RetentionUsage>,
    pub total_bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExportReport {
    pub path: PathBuf,
    pub bytes: u64,
    pub records: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RetentionRun {
    pub report: CleanupReport,
    pub generation: u64,
}

pub trait DirectoryOpener {
    fn open(&self, path: &Path) -> Result<(), String>;
}

pub struct SystemDirectoryOpener;

impl DirectoryOpener for SystemDirectoryOpener {
    fn open(&self, path: &Path) -> Result<(), String> {
        #[cfg(windows)]
        let result = Command::new("explorer.exe").arg(path).spawn();
        #[cfg(target_os = "macos")]
        let result = Command::new("open").arg(path).spawn();
        #[cfg(all(unix, not(target_os = "macos")))]
        let result = Command::new("xdg-open").arg(path).spawn();
        result
            .map(|_| ())
            .map_err(|error| format!("无法打开目录 {}：{error}", path.display()))
    }
}

#[derive(Debug, Clone)]
pub struct RetentionStore {
    paths: InstancePaths,
}

impl RetentionStore {
    pub fn new(paths: InstancePaths) -> Self {
        Self { paths }
    }

    pub fn instance_dir(&self) -> &Path {
        &self.paths.instance_dir
    }

    pub fn open_instance_dir(
        &self,
        opener: &dyn DirectoryOpener,
    ) -> Result<PathBuf, String> {
        fs::create_dir_all(&self.paths.instance_dir).map_err(|error| {
            format!(
                "创建实例目录失败（{}）：{error}",
                self.paths.instance_dir.display()
            )
        })?;
        opener.open(&self.paths.instance_dir)?;
        Ok(self.paths.instance_dir.clone())
    }

    pub fn inventory_at(
        &self,
        now_ms: i64,
        _config: &RetentionConfig,
    ) -> Result<RetentionInventory, String> {
        let mut categories = Vec::new();
        let mut unique = BTreeSet::new();
        let (ledger, requests) = self.ledger_usage()?;
        unique.insert(self.paths.usage_log.clone());
        categories.push(RetentionUsage {
            category: RetentionCategory::UsageLedger,
            label: RetentionCategory::UsageLedger.label(),
            bytes: ledger.0,
            records: ledger.1,
        });
        categories.push(RetentionUsage {
            category: RetentionCategory::RequestMetadata,
            label: RetentionCategory::RequestMetadata.label(),
            bytes: requests.0,
            records: requests.1,
        });
        let speed_path = self.speed_path();
        let speed = self.line_usage(&speed_path)?;
        let probe_path = self.probe_path();
        let probe = self.probe_usage(&probe_path)?;
        unique.insert(speed_path);
        unique.insert(probe_path);
        categories.push(RetentionUsage {
            category: RetentionCategory::ModelTestHistory,
            label: RetentionCategory::ModelTestHistory.label(),
            bytes: speed.0 + probe.0,
            records: speed.1 + probe.1,
        });
        let logs = self.log_paths();
        let mut log_usage = (0_u64, 0_u64);
        for path in &logs {
            let usage = self.line_usage(path)?;
            unique.insert(path.clone());
            log_usage.0 += usage.0;
            log_usage.1 += usage.1;
        }
        categories.push(RetentionUsage {
            category: RetentionCategory::RuntimeLogs,
            label: RetentionCategory::RuntimeLogs.label(),
            bytes: log_usage.0,
            records: log_usage.1,
        });
        let login = self.login_usage()?;
        categories.push(RetentionUsage {
            category: RetentionCategory::LoginRounds,
            label: RetentionCategory::LoginRounds.label(),
            bytes: login.0,
            records: login.1,
        });
        let capture = self.capture_usage()?;
        categories.push(RetentionUsage {
            category: RetentionCategory::ContentCapture,
            label: RetentionCategory::ContentCapture.label(),
            bytes: capture.0,
            records: capture.1,
        });
        for path in self.login_paths() {
            unique.insert(path);
        }
        for path in self.capture_paths()? {
            unique.insert(path);
        }
        let total_bytes = unique
            .iter()
            .filter_map(|path| fs::metadata(path).ok())
            .map(|metadata| metadata.len())
            .sum();
        let _ = now_ms;
        Ok(RetentionInventory {
            categories,
            total_bytes,
        })
    }

    pub fn cleanup_at(
        &self,
        now_ms: i64,
        config: &RetentionConfig,
        categories: &[RetentionCategory],
        model_tests_running: bool,
        gateway_running: bool,
    ) -> Result<CleanupReport, String> {
        config.validate()?;
        self.run_categories(
            categories,
            model_tests_running,
            gateway_running,
            |category| automatic_cutoff(category, config, now_ms),
            false,
        )
    }

    pub fn clear_at(
        &self,
        cutoff_ms: i64,
        categories: &[RetentionCategory],
        model_tests_running: bool,
        gateway_running: bool,
    ) -> Result<CleanupReport, String> {
        self.run_categories(
            categories,
            model_tests_running,
            gateway_running,
            |_| Some(cutoff_ms),
            true,
        )
    }

    pub fn export_sanitized_at(
        &self,
        now_ms: i64,
        destination: &Path,
    ) -> Result<ExportReport, String> {
        self.export_sanitized_with_cancel(now_ms, destination, &ExportCancel::default())
            .map_err(|error| error.to_string())
    }

    pub fn export_sanitized_with_cancel(
        &self,
        now_ms: i64,
        destination: &Path,
        cancel: &ExportCancel,
    ) -> Result<ExportReport, ExportError> {
        if cancel.is_cancelled() {
            return Err(ExportError::Cancelled);
        }
        let capture_root = self.paths.instance_dir.join("capture");
        if destination.starts_with(&capture_root) {
            return Err(ExportError::Write("普通导出不能写入临时正文目录".to_string()));
        }
        let mut records = Vec::new();
        let mut push = |category: &'static str, value: Value| -> Result<(), ExportError> {
            if cancel.is_cancelled() {
                return Err(ExportError::Cancelled);
            }
            if let Some(value) = sanitize_export(value) {
                records.push(json!({ "category": category, "record": value }));
                cancel.report(records.len());
            }
            Ok(())
        };
        self.export_lines(&self.paths.usage_log, "用量账本", |v| push("ledger", v))?;
        self.export_lines(&self.speed_path(), "模型测速", |v| push("model_test_history", v))?;
        if let Some(value) = read_json_locked(&self.probe_path()).map_err(ExportError::Read)? {
            for value in probe_export_records(&value) {
                push("model_test_history", value)?;
            }
        }
        // 子进程的 stderr 是非结构化文本，不作为常规诊断元数据来源。
        for path in [&self.paths.service_log, &self.paths.supervision_log] {
            self.export_lines(path, "运行日志", |v| push("runtime_logs", v))?;
        }
        for path in self.login_paths() {
            self.export_lines(&path, "登录轮次", |v| push("login_rounds", v))?;
        }
        if cancel.is_cancelled() {
            return Err(ExportError::Cancelled);
        }
        if records.is_empty() {
            return Err(ExportError::Empty("没有可安全导出的诊断元数据".to_string()));
        }
        let count = records.len() as u64;
        let inventory = self.inventory_at(now_ms, &RetentionConfig::default()).map_err(ExportError::Read)?;
        if cancel.is_cancelled() {
            return Err(ExportError::Cancelled);
        }
        let body = json!({
            "version": 1,
            "exported_at_ms": now_ms,
            "inventory": inventory.categories,
            "records": records,
        });
        let text = serde_json::to_string_pretty(&body)
            .map_err(|error| ExportError::Write(format!("序列化普通导出失败：{error}")))?;
        let path = write_export_with_cancel(destination, format!("{text}\n").as_bytes(), cancel)?;
        Ok(ExportReport {
            path: path.clone(),
            bytes: fs::metadata(&path)
                .map(|metadata| metadata.len())
                .unwrap_or(0),
            records: count,
        })
    }

    fn run_categories<F>(
        &self,
        categories: &[RetentionCategory],
        model_tests_running: bool,
        gateway_running: bool,
        mut cutoff: F,
        manual: bool,
    ) -> Result<CleanupReport, String>
    where
        F: FnMut(RetentionCategory) -> Option<i64>,
    {
        let selected: BTreeSet<_> = categories.iter().copied().collect();
        if selected.is_empty() {
            return Err("没有选择清理类别".to_string());
        }
        let mut items = Vec::new();
        let mut duplicate_total = (0_u64, 0_u64);
        if selected.contains(&RetentionCategory::UsageLedger)
            || selected.contains(&RetentionCategory::RequestMetadata)
        {
            let item = self.cleanup_ledger(
                cutoff(RetentionCategory::UsageLedger),
                cutoff(RetentionCategory::RequestMetadata),
                selected.contains(&RetentionCategory::UsageLedger),
                selected.contains(&RetentionCategory::RequestMetadata),
                manual,
            );
            if selected.contains(&RetentionCategory::UsageLedger)
                && selected.contains(&RetentionCategory::RequestMetadata)
            {
                duplicate_total = (item.removed_bytes, item.removed_records);
                let mut request = item.clone();
                request.category = RetentionCategory::RequestMetadata;
                items.push(item);
                items.push(request);
            } else {
                items.push(item);
            }
        }
        if selected.contains(&RetentionCategory::ModelTestHistory) {
            items.push(if model_tests_running {
                failed(
                    RetentionCategory::ModelTestHistory,
                    "模型测试正在运行，未清理；请等待当前测试自行完成后再试",
                )
            } else {
                self.cleanup_model_tests(cutoff(RetentionCategory::ModelTestHistory), manual)
            });
        }
        if selected.contains(&RetentionCategory::RuntimeLogs) {
            items.push(self.cleanup_logs(
                cutoff(RetentionCategory::RuntimeLogs),
                manual,
                gateway_running,
            ));
        }
        if selected.contains(&RetentionCategory::LoginRounds) {
            items.push(self.cleanup_login(
                cutoff(RetentionCategory::LoginRounds),
                manual,
            ));
        }
        if selected.contains(&RetentionCategory::ContentCapture) {
            items.push(self.cleanup_capture(
                cutoff(RetentionCategory::ContentCapture),
                manual,
            ));
        }
        let removed_bytes = items
            .iter()
            .map(|item| item.removed_bytes)
            .sum::<u64>()
            .saturating_sub(duplicate_total.0);
        let removed_records = items
            .iter()
            .map(|item| item.removed_records)
            .sum::<u64>()
            .saturating_sub(duplicate_total.1);
        Ok(CleanupReport {
            items,
            removed_bytes,
            removed_records,
        })
    }

    fn cleanup_ledger(
        &self,
        usage_cutoff: Option<i64>,
        request_cutoff: Option<i64>,
        usage: bool,
        request: bool,
        manual: bool,
    ) -> CleanupItem {
        let category = if usage {
            RetentionCategory::UsageLedger
        } else {
            RetentionCategory::RequestMetadata
        };
        if !usage && !request {
            return skipped(category, "没有选择账本视图");
        }
        if usage_cutoff.is_none() && request_cutoff.is_none() {
            return skipped(category, "所选账本视图配置为长期保留");
        }
        match rewrite_lines(
            &self.paths.usage_log,
            |value, timestamp| {
                filter_ledger(
                    value,
                    timestamp,
                    usage_cutoff,
                    request_cutoff,
                    usage,
                    request,
                    manual,
                )
            },
        ) {
            Ok(outcome) => completed(category, outcome),
            Err(error) => failed(category, error),
        }
    }

    fn cleanup_model_tests(&self, cutoff: Option<i64>, manual: bool) -> CleanupItem {
        let category = RetentionCategory::ModelTestHistory;
        let Some(cutoff) = cutoff else {
            return skipped(category, "模型测试历史配置为长期保留");
        };
        let mut result = empty_outcome();
        match rewrite_lines(&self.speed_path(), |_, timestamp| {
            line_age(timestamp, cutoff, manual)
                .then(|| FilteredLine::Remove)
                .unwrap_or(FilteredLine::Keep)
                .into()
        }) {
            Ok(outcome) => merge_outcome(&mut result, outcome),
            Err(error) => return failed_with_outcome(category, result, error),
        }
        match rewrite_json(&self.probe_path(), |value| {
            filter_probe_state(value, cutoff, manual)
        }) {
            Ok(outcome) => {
                merge_outcome(&mut result, outcome);
                completed(category, result)
            }
            Err(error) => failed_with_outcome(category, result, error),
        }
    }

    fn cleanup_logs(
        &self,
        cutoff: Option<i64>,
        manual: bool,
        gateway_running: bool,
    ) -> CleanupItem {
        let category = RetentionCategory::RuntimeLogs;
        let Some(cutoff) = cutoff else {
            return skipped(category, "运行日志配置为长期保留");
        };
        let mut result = empty_outcome();
        let mut stderr_pending = false;
        for path in self.log_paths() {
            if path == self.paths.stderr_log {
                match cleanup_stderr(&path, cutoff, manual, gateway_running) {
                    Ok((outcome, pending)) => {
                        merge_outcome(&mut result, outcome);
                        stderr_pending = pending;
                    }
                    Err(error) => return failed_with_outcome(category, result, error),
                }
                continue;
            }
            match rewrite_lines(&path, |_, timestamp| {
                line_age(timestamp, cutoff, manual)
                    .then(|| FilteredLine::Remove)
                    .unwrap_or(FilteredLine::Keep)
                    .into()
            }) {
                Ok(outcome) => merge_outcome(&mut result, outcome),
                Err(error) => return failed_with_outcome(category, result, error),
            }
        }
        let mut item = completed(category, result);
        if stderr_pending {
            item.error = Some("网关正在使用错误日志，已保留该文件。请停止网关后重试".into());
        }
        item
    }

    fn cleanup_login(&self, cutoff: Option<i64>, manual: bool) -> CleanupItem {
        let category = RetentionCategory::LoginRounds;
        let Some(cutoff) = cutoff else {
            return skipped(category, "登录轮次配置为长期保留");
        };
        let mut result = empty_outcome();
        let _namespace = match RetentionLock::acquire(&self.paths.login_history) {
            Ok(lock) => lock,
            Err(error) => return failed(category, error),
        };
        for path in self.login_paths() {
            match rewrite_lines_unlocked(&path, |value, _| {
                let timestamp = login_timestamp(&value);
                line_age(timestamp, cutoff, manual)
                    .then(|| FilteredLine::Remove)
                    .unwrap_or(FilteredLine::Keep)
                    .into()
            }) {
                Ok(outcome) => merge_outcome(&mut result, outcome),
                Err(error) => return failed_with_outcome(category, result, error),
            }
        }
        completed(category, result)
    }

    fn cleanup_capture(&self, cutoff: Option<i64>, manual: bool) -> CleanupItem {
        let category = RetentionCategory::ContentCapture;
        let Some(cutoff) = cutoff else {
            return skipped(category, "临时正文不允许长期保留");
        };
        let _guard = match RetentionLock::acquire(&self.paths.capture_dir.join("records")) {
            Ok(guard) => guard,
            Err(error) => return failed(category, error),
        };
        let paths = match self.capture_paths() {
            Ok(paths) => paths,
            Err(error) => return failed(category, error),
        };
        let mut result = empty_outcome();
        let mut failures = Vec::new();
        for path in paths {
            match cleanup_record(&path, cutoff, manual) {
                Ok(Some(bytes)) => {
                    result.removed_bytes += bytes;
                    result.removed_records += 1;
                }
                Ok(None) => result.preserved_records += 1,
                Err(reason) => {
                    result.preserved_records += 1;
                    failures.push(reason);
                }
            }
        }
        if let Some(first) = failures.first() {
            return failed_with_outcome(
                category,
                result,
                format!("{} 条正文未清理。{first}", failures.len()),
            );
        }
        completed(category, result)
    }

    fn speed_path(&self) -> PathBuf {
        self.paths.instance_dir.join("model-speed.jsonl")
    }

    fn probe_path(&self) -> PathBuf {
        self.paths
            .instance_dir
            .join("model-context-probes.json")
    }

    fn log_paths(&self) -> Vec<PathBuf> {
        vec![
            self.paths.service_log.clone(),
            self.paths.stderr_log.clone(),
            self.paths.supervision_log.clone(),
        ]
    }

    fn login_paths(&self) -> Vec<PathBuf> {
        let parent = self
            .paths
            .login_history
            .parent()
            .unwrap_or_else(|| Path::new("."));
        let mut paths = vec![self.paths.login_history.clone()];
        for index in 1..=3 {
            paths.push(parent.join(format!("login-history.jsonl.{index}")));
        }
        paths
    }

    fn capture_paths(&self) -> Result<Vec<PathBuf>, String> {
        let directory = self.paths.instance_dir.join("capture").join("records");
        let entries = match fs::read_dir(&directory) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(Vec::new())
            }
            Err(error) => {
                return Err(format!("读取临时正文目录失败（{}）：{error}", directory.display()))
            }
        };
        let mut paths = Vec::new();
        for entry in entries {
            let entry = entry
                .map_err(|error| format!("读取临时正文目录项失败（{}）：{error}", directory.display()))?;
            let path = entry.path();
            if is_capture_record_path(&path) {
                paths.push(path);
            }
        }
        paths.sort();
        Ok(paths)
    }

    fn ledger_usage(&self) -> Result<((u64,u64),(u64,u64)),String> {
        let mut usage = (0,0);
        let mut requests = (0,0);
        let Some(text) = read_text_locked(&self.paths.usage_log)? else {
            return Ok((usage,requests));
        };
        // 未拆分的行两个视图都能读，合计仍只计算一份物理文件。
        for line in text.split_inclusive('\n').filter(|line| !line.trim().is_empty()) {
            let value = serde_json::from_str::<Value>(line)
                .map_err(|_| "用量账本存在无效记录，无法准确统计".to_string())?;
            let retained = value.get(RETENTION_MARKER).and_then(Value::as_str);
            if retained != Some(RETENTION_REQUESTS) {
                usage.0 += line.len() as u64;
                usage.1 += 1;
            }
            if retained != Some(RETENTION_USAGE) {
                requests.0 += line.len() as u64;
                requests.1 += 1;
            }
        }
        Ok((usage, requests))
    }

    fn line_usage(&self, path: &Path) -> Result<(u64, u64), String> {
        let Some(text) = read_text_locked(path)? else {
            return Ok((0, 0));
        };
        let records = text.lines().filter(|line| !line.trim().is_empty()).count() as u64;
        Ok((text.len() as u64, records))
    }

    fn export_lines(
        &self,
        path: &Path,
        category: &str,
        mut push: impl FnMut(Value) -> Result<(), ExportError>,
    ) -> Result<(), ExportError> {
        let Some(text) = read_text_locked(path).map_err(ExportError::Read)? else {
            return Ok(());
        };
        for (index, line) in text.lines().enumerate() {
            if line.trim().is_empty() {
                continue;
            }
            let value = serde_json::from_str::<Value>(line)
                .ok()
                .filter(Value::is_object)
                .ok_or_else(|| {
                    ExportError::Read(format!("{category}第 {} 行格式无效，未导出部分记录。", index + 1))
                })?;
            push(value)?;
        }
        Ok(())
    }

    fn probe_usage(&self, path: &Path) -> Result<(u64, u64), String> {
        let Some(value) = read_json_locked(path)? else {
            return Ok((0, 0));
        };
        let records = value
            .get("records")
            .and_then(Value::as_object)
            .map(|records| records.len() as u64)
            .unwrap_or(0);
        let bytes = fs::metadata(path)
            .map(|metadata| metadata.len())
            .unwrap_or(0);
        Ok((bytes, records))
    }

    fn login_usage(&self) -> Result<(u64, u64), String> {
        let mut total = (0_u64, 0_u64);
        for path in self.login_paths() {
            let usage = self.line_usage(&path)?;
            total.0 += usage.0;
            total.1 += usage.1;
        }
        Ok(total)
    }

    fn capture_usage(&self) -> Result<(u64, u64), String> {
        let paths = self.capture_paths()?;
        let bytes = paths
            .iter()
            .filter_map(|path| fs::metadata(path).ok())
            .map(|metadata| metadata.len())
            .sum();
        Ok((bytes, paths.len() as u64))
    }
}

fn is_capture_record_path(path: &Path) -> bool {
    if path.extension().and_then(|value| value.to_str()) != Some("json") || !path.is_file() || path.is_symlink() {
        return false;
    }
    path.file_stem()
        .and_then(|value| value.to_str())
        .is_some_and(|name| {
            name.len() == 32
                && name
                    .bytes()
                    .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        })
}

fn confirmed_capture_record(path: &Path, value: &Value) -> bool {
    let stem = path.file_stem().and_then(|value| value.to_str());
    value.get("version").and_then(Value::as_u64) == Some(1)
        && value.get("id").and_then(Value::as_str) == stem
        && value.get("created_at_ms").and_then(Value::as_i64).is_some()
        && value
            .as_object()
            .is_some_and(|object| object.contains_key("finished_at_ms"))
}

#[derive(Default)]
struct Outcome {
    removed_bytes: u64,
    removed_records: u64,
    preserved_records: u64,
}

#[derive(Clone, PartialEq, Eq)]
enum FilteredLine {
    Keep,
    Remove,
    Replace(Value),
}

impl From<bool> for FilteredLine {
    fn from(remove: bool) -> Self {
        if remove {
            Self::Remove
        } else {
            Self::Keep
        }
    }
}

#[derive(Debug)]
pub struct RetentionCoordinator {
    store: RetentionStore,
    generation: AtomicU64,
    serial: Mutex<()>,
    last_report: Mutex<Option<CleanupReport>>,
}

impl RetentionCoordinator {
    pub fn new(paths: InstancePaths) -> Self {
        Self {
            store: RetentionStore::new(paths),
            generation: AtomicU64::new(0),
            serial: Mutex::new(()),
            last_report: Mutex::new(None),
        }
    }

    pub fn generation(&self) -> u64 {
        self.generation.load(Ordering::SeqCst)
    }

    pub fn last_report(&self) -> Option<CleanupReport> {
        self.last_report
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .clone()
    }

    pub fn inventory_at(
        &self,
        now_ms: i64,
        config: &RetentionConfig,
    ) -> Result<RetentionInventory, String> {
        self.store.inventory_at(now_ms, config)
    }

    pub fn cleanup_at(
        &self,
        now_ms: i64,
        config: &RetentionConfig,
        categories: &[RetentionCategory],
        model_tests_running: bool,
        gateway_running: bool,
    ) -> Result<RetentionRun, String> {
        let _serial = self.serial.lock().unwrap_or_else(|error| error.into_inner());
        let report = self.store.cleanup_at(
            now_ms,
            config,
            categories,
            model_tests_running,
            gateway_running,
        )?;
        Ok(self.record(report))
    }

    pub fn clear_at(
        &self,
        cutoff_ms: i64,
        categories: &[RetentionCategory],
        model_tests_running: bool,
        gateway_running: bool,
    ) -> Result<RetentionRun, String> {
        let _serial = self.serial.lock().unwrap_or_else(|error| error.into_inner());
        let report = self.store.clear_at(
            cutoff_ms,
            categories,
            model_tests_running,
            gateway_running,
        )?;
        Ok(self.record(report))
    }

    pub fn record_failure(
        &self,
        categories: &[RetentionCategory],
        error: &str,
    ) -> RetentionRun {
        let items = categories
            .iter()
            .copied()
            .collect::<BTreeSet<_>>()
            .into_iter()
            .map(|category| failed(category, error.to_string()))
            .collect();
        self.record(CleanupReport {
            items,
            removed_bytes: 0,
            removed_records: 0,
        })
    }

    fn record(&self, report: CleanupReport) -> RetentionRun {
        let generation = if report.changed() {
            self.generation.fetch_add(1, Ordering::SeqCst) + 1
        } else {
            self.generation()
        };
        *self
            .last_report
            .lock()
            .unwrap_or_else(|error| error.into_inner()) = Some(report.clone());
        RetentionRun { report, generation }
    }
}

fn automatic_cutoff(
    category: RetentionCategory,
    config: &RetentionConfig,
    now_ms: i64,
) -> Option<i64> {
    match category {
        RetentionCategory::UsageLedger => {
            config.usage_ledger_days.map(|days| day_cutoff(now_ms, days))
        }
        RetentionCategory::RequestMetadata => config
            .request_metadata_days
            .map(|days| day_cutoff(now_ms, days)),
        RetentionCategory::ModelTestHistory => config
            .model_test_history_days
            .map(|days| day_cutoff(now_ms, days)),
        RetentionCategory::RuntimeLogs => {
            config.runtime_log_days.map(|days| day_cutoff(now_ms, days))
        }
        RetentionCategory::LoginRounds => {
            config.login_round_days.map(|days| day_cutoff(now_ms, days))
        }
        RetentionCategory::ContentCapture => {
            Some(hour_cutoff(now_ms, config.content_capture_hours))
        }
    }
}

fn day_cutoff(now_ms: i64, days: u32) -> i64 {
    let offset = FixedOffset::east_opt(8 * 3600).expect("Beijing offset");
    let now = DateTime::from_timestamp_millis(now_ms)
        .unwrap_or_else(|| Utc.timestamp_opt(0, 0).single().expect("epoch"))
        .with_timezone(&offset);
    let date = now.date_naive() - Days::new(days as u64);
    date.and_hms_opt(0, 0, 0)
        .expect("midnight")
        .and_local_timezone(offset)
        .single()
        .expect("valid Beijing midnight")
        .timestamp_millis()
}

fn hour_cutoff(now_ms: i64, hours: u32) -> i64 {
    let offset = FixedOffset::east_opt(8 * 3600).expect("Beijing offset");
    let now = DateTime::from_timestamp_millis(now_ms)
        .unwrap_or_else(|| Utc.timestamp_opt(0, 0).single().expect("epoch"))
        .with_timezone(&offset);
    let hour = now
        .date_naive()
        .and_hms_opt(now.hour(), 0, 0)
        .expect("hour");
    (hour - chrono::Duration::hours(hours as i64))
        .and_local_timezone(offset)
        .single()
        .expect("valid Beijing hour")
        .timestamp_millis()
}

fn line_age(timestamp: Option<i64>, cutoff: i64, manual: bool) -> bool {
    timestamp.is_some_and(|timestamp| {
        if manual {
            timestamp <= cutoff
        } else {
            timestamp < cutoff
        }
    })
}

fn filter_ledger(
    mut value: Value,
    timestamp: Option<i64>,
    usage_cutoff: Option<i64>,
    request_cutoff: Option<i64>,
    usage: bool,
    request: bool,
    manual: bool,
) -> FilteredLine {
    let usage_expired = usage
        && usage_cutoff.is_some_and(|cutoff| line_age(timestamp, cutoff, manual));
    let request_expired = request
        && request_cutoff.is_some_and(|cutoff| line_age(timestamp, cutoff, manual));
    if !usage_expired && !request_expired {
        return FilteredLine::Keep;
    }
    let Some(object) = value.as_object_mut() else {
        return FilteredLine::Keep;
    };
    let marker = object
        .get(RETENTION_MARKER)
        .and_then(Value::as_str)
        .map(str::to_string);
    let mut changed = false;
    if usage_expired {
        for key in USAGE_VIEW_KEYS {
            changed |= object.remove(*key).is_some();
        }
    }
    if request_expired {
        for key in REQUEST_VIEW_KEYS {
            changed |= object.remove(*key).is_some();
        }
    }
    if !changed {
        let marker_expired = marker.as_deref() == Some(RETENTION_USAGE) && usage_expired
            || marker.as_deref() == Some(RETENTION_REQUESTS) && request_expired;
        return if marker_expired {
            FilteredLine::Remove
        } else {
            FilteredLine::Keep
        };
    }
    object.remove(RETENTION_MARKER);
    let has_usage = USAGE_VIEW_KEYS
        .iter()
        .any(|key| object.contains_key(*key));
    let has_request = REQUEST_VIEW_KEYS
        .iter()
        .any(|key| object.contains_key(*key));
    if usage && request && usage_expired && request_expired {
        FilteredLine::Remove
    } else if has_usage && has_request {
        FilteredLine::Replace(value)
    } else if has_usage {
        object.insert(
            RETENTION_MARKER.to_string(),
            Value::String(RETENTION_USAGE.to_string()),
        );
        FilteredLine::Replace(value)
    } else if has_request {
        object.insert(
            RETENTION_MARKER.to_string(),
            Value::String(RETENTION_REQUESTS.to_string()),
        );
        FilteredLine::Replace(value)
    } else {
        FilteredLine::Remove
    }
}

fn filter_probe_state(
    mut value: Value,
    cutoff: i64,
    manual: bool,
) -> Result<(Value, Outcome), String> {
    let mut outcome = Outcome::default();
    let Some(records) = value.get_mut("records").and_then(Value::as_object_mut) else {
        return Ok((value, outcome));
    };
    let mut remove = Vec::new();
    for (model, record) in records.iter_mut() {
        let Some(object) = record.as_object_mut() else {
            continue;
        };
        if let Some(history) = object.get_mut("history").and_then(Value::as_array_mut) {
            let before = history.len();
            history.retain(|entry| {
                !line_age(
                    timestamp_value(entry.get("last_run")),
                    cutoff,
                    manual,
                )
            });
            outcome.removed_records += (before - history.len()) as u64;
        }
        if line_age(timestamp_value(object.get("last_run")), cutoff, manual) {
            remove.push(model.clone());
            outcome.removed_records += 1;
        }
    }
    for model in remove {
        records.remove(&model);
    }
    Ok((value, outcome))
}

/// 子进程直接写入 stderr，既有带时间的 JSON，也有无时间的纯文本。
/// 无时间的行以最后一次写入为准。确认后还有写入时，宁可留到下一轮。
fn cleanup_stderr(
    path: &Path,
    cutoff: i64,
    manual: bool,
    running: bool,
) -> Result<(Outcome, bool), String> {
    use std::io::Read;

    let _lock = RetentionLock::acquire(path)?;
    let mut options = fs::OpenOptions::new();
    options.read(true);
    #[cfg(windows)]
    if !running {
        use std::os::windows::fs::OpenOptionsExt;
        use windows::Win32::Storage::FileSystem::FILE_SHARE_READ;
        // 即使状态刚好过期，也不能替换已有写入句柄的文件。
        options.share_mode(FILE_SHARE_READ.0);
    }
    let mut file = match options.open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok((Outcome::default(), false));
        }
        Err(error) => return Err(format!("打开网关错误日志失败：{error}")),
    };
    let modified = file
        .metadata()
        .and_then(|meta| meta.modified())
        .map_err(|error| format!("读取网关错误日志写入时间失败：{error}"))?;
    let last_write = DateTime::<Utc>::from(modified).timestamp_millis();
    let mut text = String::new();
    file.read_to_string(&mut text)
        .map_err(|error| format!("读取网关错误日志失败：{error}"))?;
    let mut outcome = Outcome::default();
    let mut pending = false;
    let mut kept = String::new();
    for line in text.split_inclusive('\n') {
        let timestamp = serde_json::from_str::<Value>(line)
            .ok()
            .as_ref()
            .and_then(line_timestamp)
            .unwrap_or(last_write);
        let eligible = !line.trim().is_empty() && line_age(Some(timestamp), cutoff, manual);
        if running {
            pending |= eligible;
        } else if eligible {
            outcome.removed_records += 1;
            outcome.removed_bytes += line.len() as u64;
            continue;
        } else {
            kept.push_str(line);
        }
        outcome.preserved_records += u64::from(!line.trim().is_empty());
    }
    if outcome.removed_records > 0 {
        // Windows 不能原子替换仍由本进程打开的文件。启动网关也持有同一把保留锁。
        drop(file);
        write_file(path, kept.as_bytes())?;
    }
    Ok((outcome, pending))
}

fn rewrite_lines<F>(path: &Path, mut filter: F) -> Result<Outcome, String>
where
    F: FnMut(Value, Option<i64>) -> FilteredLine,
{
    let _lock = RetentionLock::acquire(path)?;
    rewrite_lines_unlocked(path, &mut filter)
}

fn rewrite_lines_unlocked<F>(path: &Path, mut filter: F) -> Result<Outcome, String>
where
    F: FnMut(Value, Option<i64>) -> FilteredLine,
{
    let text = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(Outcome::default())
        }
        Err(error) => return Err(format!("读取 {} 失败：{error}", path.display())),
    };
    let mut output = String::new();
    let mut outcome = Outcome::default();
    for line in text.lines() {
        if line.trim().is_empty() {
            continue;
        }
        let parsed = serde_json::from_str::<Value>(line).ok();
        let timestamp = parsed.as_ref().and_then(line_timestamp);
        let decision = match parsed {
            Some(value) => filter(value, timestamp),
            None => FilteredLine::Keep,
        };
        match decision {
            FilteredLine::Keep => {
                output.push_str(line);
                output.push('\n');
                outcome.preserved_records += 1;
            }
            FilteredLine::Remove => outcome.removed_records += 1,
            FilteredLine::Replace(value) => {
                let replacement = serde_json::to_string(&value)
                    .map_err(|error| format!("重写 {} 失败：{error}", path.display()))?;
                // 清掉一个视图也算一条。共享行的其余字段继续留在磁盘上。
                outcome.removed_records += 1;
                output.push_str(&replacement);
                output.push('\n');
                outcome.preserved_records += 1;
            }
        }
    }
    if outcome.removed_records == 0 && outcome.removed_bytes == 0 {
        return Ok(outcome);
    }
    outcome.removed_bytes = text.len().saturating_sub(output.len()) as u64;
    write_file(path, output.as_bytes())?;
    Ok(outcome)
}

fn rewrite_json<F>(path: &Path, filter: F) -> Result<Outcome, String>
where
    F: FnOnce(Value) -> Result<(Value, Outcome), String>,
{
    let _lock = RetentionLock::acquire(path)?;
    let text = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Outcome::default()),
        Err(error) => return Err(format!("读取 {} 失败：{error}", path.display())),
    };
    let value = serde_json::from_str::<Value>(&text)
        .map_err(|error| format!("{} 不是有效 JSON，已保留：{error}", path.display()))?;
    let (value, outcome) = filter(value)?;
    if outcome.removed_records == 0 {
        return Ok(outcome);
    }
    let text = serde_json::to_string_pretty(&value)
        .map_err(|error| format!("重写 {} 失败：{error}", path.display()))?;
    write_file(path, format!("{text}\n").as_bytes())?;
    Ok(outcome)
}

fn read_text_locked(path: &Path) -> Result<Option<String>, String> {
    let _lock = RetentionLock::acquire(path)?;
    match fs::read_to_string(path) {
        Ok(text) => Ok(Some(text)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(format!("读取 {} 失败：{error}", path.display())),
    }
}

fn read_json_locked(path: &Path) -> Result<Option<Value>, String> {
    let Some(text) = read_text_locked(path)? else {
        return Ok(None);
    };
    serde_json::from_str(&text)
        .map(Some)
        .map_err(|error| format!("{} 不是有效 JSON：{error}", path.display()))
}

fn write_file(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent)
        .map_err(|error| format!("创建目录 {} 失败：{error}", parent.display()))?;
    let mut temp = tempfile::NamedTempFile::new_in(parent)
        .map_err(|error| format!("创建临时文件失败（{}）：{error}", parent.display()))?;
    temp.write_all(bytes)
        .and_then(|_| temp.flush())
        .map_err(|error| format!("写入临时文件失败（{}）：{error}", parent.display()))?;
    temp.as_file()
        .sync_all()
        .map_err(|error| format!("同步临时文件失败（{}）：{error}", parent.display()))?;
    temp.persist(path)
        .map(|_| ())
        .map_err(|error| format!("原子替换 {} 失败：{}", path.display(), error.error))
}

/// 调用方持有与网关共用的目录锁，读取、核对和删除期间不可替换记录。
fn cleanup_record(path: &Path, cutoff: i64, manual: bool) -> Result<Option<u64>, String> {
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(format!("读取临时正文失败：{error}")),
    };
    let record: Value =
        serde_json::from_slice(&bytes).map_err(|_| "正文文件损坏，已保留".to_string())?;
    if !confirmed_capture_record(path, &record) {
        return Err("请求编号或版本不匹配，已保留".into());
    }
    let Some(finished) = record.get("finished_at_ms").and_then(Value::as_i64) else {
        return Ok(None);
    };
    let created = record.get("created_at_ms").and_then(Value::as_i64);
    if !line_age(created, cutoff, manual) || (manual && finished > cutoff) {
        return Ok(None);
    }
    fs::remove_file(path).map_err(|e| format!("删除临时正文失败：{e}"))?;
    Ok(Some(bytes.len() as u64))
}

fn line_timestamp(value: &Value) -> Option<i64> {
    match value.get("started_epoch") {
        Some(value) => timestamp_value(Some(value)),
        None => timestamp_value(value.get("time")),
    }
}

fn login_timestamp(value: &Value) -> Option<i64> {
    if value.get("state").and_then(Value::as_str) == Some("running") {
        return None;
    }
    timestamp_value(value.get("ended_epoch"))
        .or_else(|| timestamp_value(value.get("started_epoch")))
}

fn timestamp_value(value: Option<&Value>) -> Option<i64> {
    match value? {
        Value::Number(number) => {
            let number = number.as_f64()?;
            Some(if number.abs() >= 100_000_000_000. {
                number as i64
            } else {
                (number * 1000.) as i64
            })
        }
        Value::String(text) => parse_time(text),
        _ => None,
    }
}

fn parse_time(text: &str) -> Option<i64> {
    if let Ok(time) = DateTime::parse_from_rfc3339(text) {
        return Some(time.timestamp_millis());
    }
    let offset = FixedOffset::east_opt(8 * 3600)?;
    for format in [
        "%Y-%m-%d %H:%M:%S%.f",
        "%Y-%m-%d %H:%M:%S",
        "%Y-%m-%dT%H:%M:%S%.f",
        "%Y-%m-%dT%H:%M:%S",
    ] {
        if let Ok(time) = NaiveDateTime::parse_from_str(text, format) {
            return time
                .and_local_timezone(offset)
                .single()
                .map(|time| time.timestamp_millis());
        }
    }
    None
}

fn merge_outcome(target: &mut Outcome, source: Outcome) {
    target.removed_bytes += source.removed_bytes;
    target.removed_records += source.removed_records;
    target.preserved_records += source.preserved_records;
}

fn empty_outcome() -> Outcome {
    Outcome::default()
}

fn completed(category: RetentionCategory, outcome: Outcome) -> CleanupItem {
    CleanupItem {
        category,
        status: CleanupStatus::Completed,
        removed_bytes: outcome.removed_bytes,
        removed_records: outcome.removed_records,
        preserved_records: outcome.preserved_records,
        error: None,
    }
}

fn skipped(category: RetentionCategory, reason: impl Into<String>) -> CleanupItem {
    CleanupItem {
        category,
        status: CleanupStatus::Skipped,
        removed_bytes: 0,
        removed_records: 0,
        preserved_records: 0,
        error: Some(reason.into()),
    }
}

fn failed(category: RetentionCategory, error: impl Into<String>) -> CleanupItem {
    CleanupItem {
        category,
        status: CleanupStatus::Failed,
        removed_bytes: 0,
        removed_records: 0,
        preserved_records: 0,
        error: Some(error.into()),
    }
}

fn failed_with_outcome(
    category: RetentionCategory,
    outcome: Outcome,
    error: impl Into<String>,
) -> CleanupItem {
    CleanupItem {
        category,
        status: CleanupStatus::Failed,
        removed_bytes: outcome.removed_bytes,
        removed_records: outcome.removed_records,
        preserved_records: outcome.preserved_records,
        error: Some(error.into()),
    }
}

fn sanitize_export(value: Value) -> Option<Value> {
    let object = value.as_object()?;
    let mut safe = serde_json::Map::new();
    for key in EXPORT_KEYS {
        let Some(value) = object.get(*key) else {
            continue;
        };
        let value = match value {
            Value::Null | Value::Bool(_) | Value::Number(_) => value.clone(),
            Value::String(text) => match safe_export_text(key, text) {
                Some(text) => Value::String(text),
                None => continue,
            },
            Value::Array(_) | Value::Object(_) => continue,
        };
        safe.insert((*key).to_string(), value);
    }
    (!safe.is_empty()).then_some(Value::Object(safe))
}

fn safe_export_text(key: &str, text: &str) -> Option<String> {
    let lowered = key.to_ascii_lowercase();
    if matches!(
        lowered.as_str(),
        "account" | "username" | "user" | "login" | "email"
    ) {
        return None;
    }
    if text.contains('@') {
        return None;
    }
    let text = redact_text(text);
    if text.contains("://") || text.starts_with("sk-") || text.contains('=') {
        return None;
    }
    (!text.trim().is_empty()).then_some(text)
}

fn probe_export_records(value: &Value) -> Vec<Value> {
    value
        .get("records")
        .and_then(Value::as_object)
        .into_iter()
        .flat_map(|records| records.iter())
        .filter_map(|(model, record)| {
            let object = record.as_object()?;
            let mut safe = serde_json::Map::new();
            let Some(model) = safe_export_text("model", model) else {
                return None;
            };
            safe.insert("model".to_string(), Value::String(model));
            for key in ["status", "observed_floor", "observed_ceiling", "last_run"] {
                if let Some(value) = object.get(key) {
                    let value = match value {
                        Value::Null | Value::Bool(_) | Value::Number(_) => value.clone(),
                        Value::String(text) => match safe_export_text(key, text) {
                            Some(text) => Value::String(text),
                            None => continue,
                        },
                        Value::Array(_) | Value::Object(_) => continue,
                    };
                    safe.insert(key.to_string(), value);
                }
            }
            Some(Value::Object(safe))
        })
        .collect()
}

fn redact_text(text: &str) -> String {
    let lower = text.to_ascii_lowercase();
    if text.contains('@')
        || lower.contains("authorization")
        || lower.contains("cookie")
        || lower.contains("password")
        || lower.contains("token")
        || lower.contains("api_key")
        || lower.contains("api-key")
        || lower.contains("bearer ")
        || lower.contains("secret")
        || lower.contains("密码")
        || lower.contains("密钥")
    {
        return "[已排除敏感内容]".to_string();
    }
    text.chars()
        .filter(|character| !character.is_control())
        .take(512)
        .collect()
}
